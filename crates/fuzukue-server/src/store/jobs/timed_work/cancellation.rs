//! Release only a stopped, fully settled window. A cancellation creates no
//! budget and never changes the jobs, their receipts or the original report.
use super::*;
use regex::Regex;
use std::sync::LazyLock;

const NOT_STOPPED: &str = "指定した停止中の時間枠を確認できない。実行中の依頼や別の予約には影響しない";
const BUSY: &str = "作業の終了、送信結果、承認または統合が未確定のため枠を解放しなかった。状態が確定してから改めて取り消せる";

fn intent(text: &str) -> Option<Option<i64>> {
    static NATURAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:今の|今回の|この|失敗した|停止中の|停止した|止まった|止まっている)",
            r"(?:時間枠|時間指定作業|時間指定の作業|枠)(?:を|は)",
            r"(?:キャンセルして|キャンセルしろ|取り消して|解放して|解除して)(?:ね|くれ|ください)?[。！]?",
            r"|(?i:(?:please )?(?:release|cancel) the (?:stopped|failed|current) (?:timed )?window\.?))$"
        ))
        .unwrap()
    });
    if text.contains(['\r', '\n']) {
        return None;
    }
    let text = text.trim();
    if NATURAL.is_match(text) || text == "/timed-work cancel" {
        return Some(None);
    }
    let number = text.strip_prefix("/timed-work cancel ")?;
    number.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
    Some(Some(number.parse::<i64>().ok().filter(|n| *n > 0)?))
}

pub(crate) fn is_cancel(text: &str) -> bool {
    intent(text).is_some()
}

pub(crate) fn capture_cancel(tx: &Transaction<'_>, thread: &str, cursor: i64, text: &str) -> Result<()> {
    let expected = intent(text).context(NOT_STOPPED)?;
    if store::permission_mode(tx, thread)? != PermissionMode::Plan {
        tx.execute(
            "INSERT INTO timed_cancellations(thread_id,cursor,origin,deadline_ms)
             SELECT thread_id,?2,origin,deadline_ms FROM timed_work WHERE thread_id=?1
             AND (?3 IS NULL OR origin=?3) AND stopped IS NOT NULL AND NOT released
             AND report IS NULL AND reported_cursor IS NULL AND deadline_ms>?4",
            params![thread, cursor, expected, crate::jobs::overview::now_ms()],
        )?;
    }
    Ok(())
}

// A cancellation request or a lost submission reply is not terminal. A
// retained failed bundle is terminal, but check_target still fences its TODO.
fn quiescent(tx: &Transaction<'_>, thread: &str, origin: i64) -> Result<bool> {
    Ok(tx.query_row(
        "WITH members AS (
            SELECT job_id FROM timed_stages WHERE thread_id=?1 AND origin=?2
         ), related AS (
            SELECT j.* FROM worker_jobs j WHERE j.id IN members OR j.resolves_job IN members
         )
         SELECT EXISTS(SELECT 1 FROM members)
           AND (SELECT count(*) FROM members) =
               (SELECT count(*) FROM worker_jobs WHERE thread_id=?1 AND origin=?2 AND id IN members)
           AND (SELECT count(*) FROM members) =
               (SELECT count(*) FROM worker_jobs WHERE thread_id=?1 AND origin=?2)
           AND (SELECT count(*) FROM members) = (
               SELECT coalesce(json_array_length(route,'$.targets'),(SELECT count(*) FROM members))
                  + (SELECT coalesce(sum(json_array_length(targets)),0) FROM timed_appends
                     WHERE thread_id=?1 AND origin=?2 AND state='used')
               FROM timed_work WHERE thread_id=?1 AND origin=?2)
           AND NOT EXISTS(SELECT 1 FROM timed_appends WHERE thread_id=?1 AND origin=?2 AND state='pending')
           AND NOT EXISTS(SELECT 1 FROM related j WHERE j.thread_id!=?1 OR j.outcome IS NULL
             OR json_extract(j.remote,'$.input.start_before_ms') IS NOT NULL
             OR json_extract(j.remote,'$.dependency_state') IS NOT NULL
             OR json_extract(j.remote,'$.integration_retry') IS 1
             OR (json_type(j.remote,'$.integration')='object' AND
                 coalesce(json_extract(j.remote,'$.integration.status'),'') NOT IN
                   ('integrated','stopped','not_applicable'))
             OR EXISTS(SELECT 1 FROM worker_prompts p WHERE p.job_id=j.id AND NOT p.closed)
             OR EXISTS(SELECT 1 FROM worker_inputs i WHERE i.job_id=j.id AND i.state='unconfirmed'))",
        params![thread, origin],
        |r| r.get(0),
    )?)
}

impl Store {
    // A retry after committing the release may see a different window first
    // in status. Resolve only the admission bound to this exact user post.
    pub(crate) fn timed_cancel_target(&self, turn: &Turn) -> Result<i64> {
        self.read(|conn| {
            conn.query_row(
                "SELECT origin FROM timed_cancellations WHERE thread_id=?1 AND cursor=?2",
                params![turn.thread_id, turn.cursor],
                |r| r.get(0),
            )
            .optional()?
            .context(NOT_STOPPED)
        })
    }

    pub(crate) fn cancel_timed_work(
        &self,
        thread: &str,
        cursor: i64,
        origin: i64,
        now: i64,
    ) -> Result<Value> {
        self.write(|tx| {
            ensure!(live_origin(tx, thread)? == cursor, NOT_STOPPED);
            let (text, started) = authorization::direct(tx, thread, cursor)?;
            ensure!(
                intent(&text).is_some_and(|expected| expected.is_none_or(|v| v == origin)),
                NOT_STOPPED
            );
            let now = now.max(crate::jobs::overview::now_ms());
            // Original turns may themselves have been cancelled or their
            // permissions narrowed. Check identity without re-authorizing them.
            let (used, request): (bool, String) = tx
                .query_row(
                    "SELECT c.used,t.request_id FROM timed_cancellations c
                 JOIN timed_work w USING(thread_id,origin)
                 JOIN turns t ON t.thread_id=w.thread_id AND t.cursor=w.origin
                 JOIN events e ON e.thread_id=t.thread_id AND e.cursor=t.cursor
                 WHERE c.thread_id=?1 AND c.cursor=?2 AND c.origin=?3
                   AND c.deadline_ms=w.deadline_ms AND w.deadline_ms>?4
                   AND w.report IS NULL AND w.reported_cursor IS NULL AND w.stopped IS NOT NULL
                   AND w.released=c.used AND t.finished AND t.cursor<?2
                   AND json_extract(e.body,'$.type')='user_message'
                   AND json_extract(e.body,'$.client_request_id')=t.request_id
                   AND json_extract(e.body,'$.text')=t.text",
                    params![thread, cursor, origin, now],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .context(NOT_STOPPED)?;
            ensure!(
                started <= now && crate::service::valid_request_id(&request),
                NOT_STOPPED
            );
            if !used {
                ensure!(quiescent(tx, thread, origin)?, BUSY);
                ensure!(
                    tx.execute(
                        "UPDATE timed_work SET released=1 WHERE thread_id=?1 AND origin=?2
                     AND NOT released AND stopped IS NOT NULL AND deadline_ms>?3",
                        params![thread, origin, now.max(crate::jobs::overview::now_ms())],
                    )? == 1,
                    NOT_STOPPED
                );
                tx.execute(
                    "UPDATE timed_cancellations SET used=1 WHERE thread_id=?1 AND cursor=?2",
                    params![thread, cursor],
                )?;
            }
            let mut status = origin_snapshot(tx, thread, origin, now)?.context(NOT_STOPPED)?;
            add_reports(tx, thread, now, &mut status)?;
            Ok(status)
        })
    }
}
