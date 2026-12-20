//! A direct extension is a single-use delta against one live deadline.
//! Admission never holds the window open. A completion, stop or expiry
//! before consumption invalidates the offer, even across a desk restart.
use super::*;
use authorization::direct;
use regex::Regex;
use std::sync::LazyLock;

const CLOSED: &str = "延長できる実行中の時間枠がない。停止・終了した依頼は再開できない";
const USAGE_EXTEND: &str = "実行中の時間枠と追加する分数を一つ指定する（例 /timed-work extend 5、開始から合計1440分まで）";

// Route malformed and quoted extension attempts away from budget allocation,
// reservation activation and ordinary delegation. Only parse_extension grants time.
pub(crate) fn is_extension(text: &str) -> bool {
    let mut words = text.split_whitespace();
    if words.next() == Some("/timed-work") {
        return words.next() == Some("extend");
    }
    text.contains("/timed-work extend")
        || (text.contains("延長")
            && (timed_message(text) || text.contains("時間枠") || text.contains("延長して")))
}

fn parse_extension(text: &str) -> Option<(Option<&str>, i64)> {
    static NATURAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^([^を、。!?！？:：]+?)\s*を\s*(?:あと|もう|さらに)?\s*([0-9０-９]+)\s*分\s*",
            r"延長して(?:ね|くれ|ください|ほしい|欲しい)?[。！!]?$"
        )).unwrap()
    });
    if authorization::ambiguous(text) {
        return None;
    }
    let text = text.trim();
    let (target, digits) = if text.starts_with('/') {
        let mut words = text.split_ascii_whitespace();
        if words.next()? != "/timed-work" || words.next()? != "extend" {
            return None;
        }
        let digits = words.next()?;
        if words.next().is_some() || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        (None, digits)
    } else {
        let found = NATURAL.captures(text)?;
        let name = found.get(1)?.as_str().trim();
        if name.is_empty() || timed_message(name) || name.contains("延長") {
            return None;
        }
        let current = matches!(name, "今の時間枠" | "現在の時間枠" | "この時間枠");
        ((!current).then_some(name), found.get(2)?.as_str())
    };
    let minutes = authorization::normalize(digits).parse::<i64>().ok()?;
    (1..=1440).contains(&minutes).then_some((target, minutes))
}

fn matches_target(title: &str, target: &str) -> bool {
    let Some(rest) = title.trim().strip_prefix(target) else { return false };
    rest.is_empty() || ["：", ": ", " / ", " - ", "の", " の", " 第", " Chapter "].iter()
        .any(|sep| rest.strip_prefix(sep)
            .is_some_and(|task| !task.trim().is_empty()))
}

pub(super) fn totals(conn: &Connection, thread: &str, origin: i64) -> Result<(i64, i64)> {
    Ok(conn.prepare_cached(
        "SELECT coalesce(sum(minutes),0),count(*) FROM timed_extensions
         WHERE thread_id=?1 AND origin=?2 AND used=1",
    )?.query_row(params![thread, origin], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

pub(crate) fn capture_extension(tx: &Transaction<'_>, thread: &str, cursor: i64, text: &str) -> Result<()> {
    let Some((_, minutes)) = parse_extension(text) else { return Ok(()) };
    if store::permission_mode(tx, thread)? != PermissionMode::Plan {
        tx.execute(
            "INSERT INTO timed_extensions(thread_id,cursor,origin,deadline_ms,minutes)
             SELECT thread_id,?2,origin,deadline_ms,?3 FROM timed_work
             WHERE thread_id=?1 AND origin<?2 AND stopped IS NULL AND NOT released
               AND report IS NULL AND reported_cursor IS NULL AND deadline_ms>?4",
            params![thread, cursor, minutes, crate::jobs::overview::now_ms()],
        )?;
    }
    Ok(())
}

impl Store {
    // The desk may restart after committing a delta but before posting the
    // reply. A receipt can explain that outcome without spending it again.
    pub(crate) fn extension_receipt(&self, turn: &Turn) -> Result<Option<String>> {
        self.read(|conn| Ok(conn.query_row(
            "SELECT origin,minutes FROM timed_extensions WHERE thread_id=?1 AND cursor=?2 AND used",
            params![turn.thread_id, turn.cursor],
            |r| Ok(format!("この投稿で依頼 {} の時間枠を {} 分延長済み。", r.get::<_,i64>(0)?, r.get::<_,i64>(1)?)),
        ).optional()?))
    }

    // The submitted request may have missed several extensions. Require a
    // committed delta from its exact fence before advancing it to the latest.
    pub(crate) fn extended_deadline(&self, job: &WorkerJob, original: i64) -> Result<Option<i64>> {
        self.read(|conn| Ok(conn.prepare_cached(
            "SELECT w.deadline_ms FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
             JOIN timed_extensions x USING(thread_id,origin)
             WHERE s.job_id=?1 AND s.thread_id=?2 AND s.origin=?3 AND x.used AND x.deadline_ms=?4
               AND w.deadline_ms>?4 AND w.deadline_ms>?5 AND w.stopped IS NULL AND w.report IS NULL
               AND NOT w.released AND w.reported_cursor IS NULL",
        )?.query_row(params![job.id, job.thread_id, job.origin, original, crate::jobs::overview::now_ms()],
            |r| r.get(0)).optional()?))
    }

    pub(crate) fn extend_timed_work(
        &self, thread: &str, cursor: i64, settings: &crate::settings::Settings, now: i64,
    ) -> Result<Value> {
        let status = self.write(|tx| {
            ensure!(live_origin(tx, thread)? == cursor, "延長を依頼したターンが終了した");
            let (text, started) = direct(tx, thread, cursor)?;
            let (target, minutes) = parse_extension(&text).context(USAGE_EXTEND)?;
            let now = now.max(crate::jobs::overview::now_ms());
            ensure!(started <= now, CLOSED);
            let (origin, old, route): (i64, i64, String) = tx.query_row(
                "SELECT w.origin,w.deadline_ms,w.route FROM timed_extensions x
                 JOIN timed_work w USING(thread_id,origin)
                 WHERE x.thread_id=?1 AND x.cursor=?2 AND x.minutes=?3 AND NOT x.used
                   AND x.deadline_ms=w.deadline_ms AND w.deadline_ms>?4
                   AND NOT w.released AND w.stopped IS NULL AND w.report IS NULL AND w.reported_cursor IS NULL
                   AND NOT EXISTS(SELECT 1 FROM timed_appends WHERE thread_id=?1 AND state='pending')",
                params![thread, cursor, minutes, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            ).optional()?.context(CLOSED)?;
            let scope: Value = serde_json::from_str(&route)?;
            let original = check_route(tx, thread, origin, &scope, settings)?;
            // Dependency reservations start at readiness, not at the original
            // post. Use the actual allocation, never the offered ceiling.
            let initial = if is_start(&original) {
                parse(&original)?.duration
            } else {
                scope["duration_ms"].as_i64().context(CLOSED)?
            };
            let (extended, _) = totals(tx, thread, origin)?;
            ensure!(initial > 0 && initial <= (1440 - extended - minutes) * 60_000, USAGE_EXTEND);
            let deadline = old.checked_add(minutes * 60_000).context(USAGE_EXTEND)?;
            let stages = stages(tx, thread, origin)?;
            ensure!(stages.iter().any(|s| !successful(s)) && stages.iter().all(|s|
                !matches!(s["state"].as_str(), Some("failed" | "cancelling" | "cancelled" | "dependency_held"))
                    && s["integration"] != "stopped"), CLOSED);
            if let Some(name) = target {
                let titles = tx.prepare(
                    "SELECT d.text FROM timed_stages s JOIN thread_todos d
                     ON d.thread_id=s.thread_id AND d.id=s.todo_id WHERE s.thread_id=?1 AND s.origin=?2",
                )?.query_map(params![thread, origin], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                ensure!(titles.len() == stages.len() && titles.iter().all(|t| matches_target(t, name)),
                    "指定された対象が実行中の時間枠と一致しない");
            }
            // Only unclaimed checkpoints are mutable. A submitted input (also
            // the lost-receipt lookup key) and its digest must remain identical.
            tx.execute(
                "UPDATE worker_jobs SET remote=json_set(remote,'$.input.start_before_ms',?4)
                 WHERE thread_id=?1 AND origin=?2 AND outcome IS NULL AND NOT cancelled
                   AND json_extract(remote,'$.input.start_before_ms')=?3 AND json_extract(remote,'$.job') IS NULL
                   AND id IN (SELECT job_id FROM timed_stages WHERE thread_id=?1 AND origin=?2 AND NOT attempted)",
                params![thread, origin, old, deadline],
            )?;
            tx.execute(
                "UPDATE timed_appends SET deadline_ms=?4
                 WHERE thread_id=?1 AND origin=?2 AND state='used' AND deadline_ms=?3",
                params![thread, origin, old, deadline],
            )?;
            tx.execute("UPDATE timed_extensions SET used=1 WHERE thread_id=?1 AND cursor=?2",
                params![thread, cursor])?;
            ensure!(tx.execute(
                "UPDATE timed_work SET deadline_ms=?4 WHERE thread_id=?1 AND origin=?2
                 AND deadline_ms=?3 AND deadline_ms>?5 AND stopped IS NULL AND NOT released
                 AND report IS NULL AND reported_cursor IS NULL",
                params![thread, origin, old, deadline, now.max(crate::jobs::overview::now_ms())],
            )? == 1, CLOSED);
            let mut status = origin_snapshot(tx, thread, origin, now)?.context(CLOSED)?;
            add_reports(tx, thread, now, &mut status)?;
            ensure!(crate::jobs::overview::now_ms() < old, CLOSED);
            Ok(status)
        })?;
        for stage in status["stages"].as_array().into_iter().flatten() {
            if stage["host_extension_pending"] == true {
                if let Some(job) = stage["job_id"].as_str() {
                    let _ = self.3.send(job.to_owned());
                }
            }
        }
        Ok(status)
    }
}
