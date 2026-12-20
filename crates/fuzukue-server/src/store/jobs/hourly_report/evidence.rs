//! Treat worker evidence as attributed observations. Never interpret free
//! prose, plan fractions, PDF size or citation coverage as pages read.
use super::*;
use fuzukue_server_protocol::WorkerReport;

type Page = (String, u32);

#[derive(Default)]
struct Pages {
    prior: BTreeSet<Page>,
    new: BTreeSet<Page>,
    reviewed: BTreeSet<Page>,
    saw_new: bool,
    saw_review: bool,
    overflow: bool,
}

impl Pages {
    fn observe(&mut self, kind: &str, id: &str, prior: bool) {
        let new = match kind {
            "book_verified_new" => true,
            "book_verified_reviewed" => false,
            _ => return,
        };
        let Some((hash, span)) = id.split_once(':') else {
            return;
        };
        if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
            return;
        }
        let (start, end) = span.split_once('-').unwrap_or((span, span));
        let (Ok(start), Ok(end)) = (start.parse::<u32>(), end.parse::<u32>()) else {
            return;
        };
        if start == 0 || end < start || end - start >= 10_000 {
            return;
        }
        if !prior {
            self.saw_new |= new;
            self.saw_review |= !new;
        }
        for n in start..=end {
            if self.prior.len() + self.new.len() + self.reviewed.len() >= 100_000 {
                self.overflow = true;
                return;
            }
            let page = (hash.to_ascii_lowercase(), n);
            if prior {
                self.prior.insert(page);
            } else if new {
                if !self.prior.contains(&page) && !self.reviewed.contains(&page) {
                    self.new.insert(page);
                }
            } else {
                // A conflicting classification cannot inflate the new-page rate.
                self.new.remove(&page);
                self.reviewed.insert(page);
            }
        }
    }

    fn summary(&self, elapsed: i64) -> String {
        let count = |known: bool, n: usize| {
            if known && !self.overflow {
                format!("{n} ページ")
            } else {
                "不明".into()
            }
        };
        let rate = if self.saw_new && !self.overflow && elapsed > 0 {
            let speed = self.new.len() as f64 * HOUR as f64 / elapsed as f64;
            let comparison = if speed >= 100.0 {
                "目安以上"
            } else {
                "目安未満"
            };
            format!("{speed:.1} ページ/時（{comparison}）")
        } else {
            "不明".into()
        };
        format!(
            "作業役の検証記録（重複除外） 新規 {}、再確認 {}\n新規の速度 {rate}、目安 100 ページ/時",
            count(self.saw_new, self.new.len()),
            count(self.saw_review, self.reviewed.len())
        )
    }
}

fn windows(usage: &Usage, hosts: &BTreeSet<String>, now: i64) -> String {
    let mut observations = Vec::new();
    for provider in usage.worker_windows(hosts, now) {
        for window in provider.windows {
            if window.observed_at <= 0 || window.observed_at > now || window.remaining_percent > 100
            {
                continue;
            }
            let duration = window
                .minutes
                .map_or_else(|| "期間不明".to_owned(), |m| format!("{m}分"));
            let scoped = if window.scope.is_some() { "限定" } else { "" };
            observations.push(format!(
                "{} {duration}{scoped}枠 残り{}%（集計の{}分前）",
                provider.provider.as_str(),
                window.remaining_percent,
                (now - window.observed_at) / 60
            ));
        }
    }
    if observations.is_empty() {
        "不明".into()
    } else {
        observations.sort();
        observations.truncate(8);
        observations.join("、")
    }
}

pub(super) fn render(
    conn: &Connection,
    thread: &str,
    after: i64,
    since: i64,
    now: i64,
    usage: &Usage,
) -> Result<String> {
    let mut hosts = BTreeSet::new();
    let mut active = 0;
    let mut completed = 0;
    let mut queued = 0;
    let mut passed = 0;
    let mut failed = 0;
    let mut blocked = Vec::new();
    let mut jobs = conn.prepare_cached(&format!(
        "WITH observed AS (
            SELECT id FROM hourly_active WHERE thread_id=?1
            UNION SELECT json_extract(body,'$.job_id') FROM events
            WHERE thread_id=?1 AND cursor>?2 AND json_extract(body,'$.type')='worker_status'
            AND json_extract(body,'$.status') NOT IN ('queued','draft','running')
        )
         SELECT {JOB_STATE},json_extract(job.remote,'$.host'),
            CASE WHEN json_type(job.remote,'$.test_outcome.failed') IS NOT NULL THEN 'failed'
                 ELSE coalesce(json_extract(job.remote,'$.test_outcome'),json_extract(job.remote,'$.integration.worker_tests')) END,
            json_extract(job.remote,'$.integration.tests'),json_extract(job.remote,'$.integration.status'),
            job.outcome IS NULL
         FROM observed a JOIN hourly_scope job ON job.id=a.id
         LEFT JOIN worker_job_drafts draft ON draft.job_id=job.id
         WHERE job.thread_id=?1 AND NOT job.cancelled AND coalesce(job.outcome,'')!='cancelled'"
    ))?;
    let mut rows = jobs.query(params![thread, after])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, bool>(5)? {
            active += 1;
        }
        if let Some(host) = row.get::<_, Option<String>>(1)? {
            hosts.insert(host);
        }
        match row.get::<_, String>(0)?.as_str() {
            "approval" => blocked.push("承認待ち"),
            "question" => blocked.push("回答待ち"),
            "queued" => queued += 1,
            "completed" => completed += 1,
            "failed" | "interrupted" | "stale" => blocked.push("失敗・中断"),
            "unreported" | "undelivered" => blocked.push("結果未確認"),
            _ => (),
        }
        for col in [2, 3] {
            match row.get::<_, Option<String>>(col)?.as_deref() {
                Some("passed") => passed += 1,
                Some("failed") => failed += 1,
                _ => (),
            }
        }
        if matches!(
            row.get::<_, Option<String>>(4)?.as_deref(),
            Some("stopped" | "not_started")
        ) {
            blocked.push("統合待ち");
        }
    }

    let mut pages = Pages::default();
    let mut milestones = 0;
    let mut outcomes = 0;
    let mut edits = 0;
    let mut step = None;
    // Earlier references form the baseline, including for jobs already
    // running at opt-in. A checkpoint or restart cannot count them again.
    let mut query = conn.prepare_cached(
        "SELECT e.cursor,json_extract(e.body,'$.worker_report') FROM events e
         JOIN hourly_scope s ON s.thread_id=e.thread_id AND s.id=json_extract(e.body,'$.worker_report.job_id')
         WHERE e.thread_id=?1 AND json_extract(e.body,'$.type')='progress'
         AND (json_extract(e.body,'$.worker_report.kind') IN ('milestone','outcome')
              OR (e.cursor>?2 AND json_extract(e.body,'$.worker_report.kind')='file_edits'))
         AND NOT s.cancelled AND coalesce(s.outcome,'completed')='completed'
         ORDER BY e.cursor")?;
    let mut rows = query.query(params![thread, after])?;
    while let Some(row) = rows.next()? {
        let prior = row.get::<_, i64>(0)? <= after;
        let Ok(event) = serde_json::from_str::<WorkerReport>(&row.get::<_, String>(1)?) else {
            continue;
        };
        match event {
            WorkerReport::FileEdits { .. } => edits += 1,
            WorkerReport::Milestone {
                message,
                step: n,
                total,
                ..
            } => {
                if !prior {
                    milestones += 1;
                    if let Some((n, total)) = n.zip(total) {
                        step = Some(format!("（直近の段階 {n}/{total}）"));
                    }
                }
                if let Some((kind, id)) = message.split_once(' ') {
                    pages.observe(kind, id, prior);
                }
            }
            WorkerReport::Outcome {
                outcome, evidence, ..
            } if matches!(outcome.as_str(), "succeeded" | "no_change") => {
                if !prior {
                    outcomes += 1;
                }
                for reference in evidence {
                    pages.observe(&reference.kind, &reference.id, prior);
                }
            }
            _ => (),
        }
    }
    let quality = if passed + failed == 0 {
        "不明".into()
    } else {
        format!("成功 {passed} 件、失敗 {failed} 件")
    };
    if failed > 0 {
        blocked.push("テスト失敗");
    }
    blocked.sort_unstable();
    blocked.dedup();
    let blockers = if blocked.is_empty() {
        "不明".into()
    } else {
        blocked.join("、")
    };
    let elapsed = now.saturating_sub(since);
    Ok(format!(
        "Book 毎時報告（{} 分間）\n対象 {active} 件（うち待機 {queued} 件）、期間内の完了 {completed} 件\n進捗記録 {milestones} 件{}、成功・変更なしの申告 {outcomes} 件\n{}\n品質検査（対象のテスト） {quality}。編集記録 {edits} 件、改善の効果は不明。阻害要因 {blockers}\n作業環境の観測値 {}。この作業単独の利用枠消費は不明。",
        elapsed / 60_000,
        step.unwrap_or_default(),
        pages.summary(elapsed),
        windows(usage, &hosts, now / 1000)
    ))
}
