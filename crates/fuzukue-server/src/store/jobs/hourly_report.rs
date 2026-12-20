//! One reporting clock per opted-in conversation. It observes worker state
//! and can only write reporting state and finished local replies.
use super::*;
use crate::{rate_limits::Usage, store};
use std::collections::BTreeSet;

mod evidence;

const HOUR: i64 = 3_600_000;

pub(crate) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS hourly_reports (
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            job_ids TEXT NOT NULL, since_ms INTEGER, next_ms INTEGER,
            after_cursor INTEGER NOT NULL, pending TEXT, reported_cursor INTEGER
         );
         CREATE TABLE IF NOT EXISTS hourly_todos (
            thread_id TEXT NOT NULL REFERENCES hourly_reports(thread_id) ON DELETE CASCADE,
            todo_id INTEGER NOT NULL REFERENCES thread_todos(id) ON DELETE CASCADE,
            PRIMARY KEY(thread_id,todo_id)
         );
         CREATE VIEW IF NOT EXISTS hourly_scope AS
            SELECT j.thread_id,j.id,j.outcome,j.cancelled,j.remote
            FROM hourly_reports r JOIN worker_jobs j ON j.thread_id=r.thread_id
            WHERE j.id IN (SELECT value FROM json_each(r.job_ids)) OR EXISTS(
                SELECT 1 FROM todo_worker_jobs l JOIN hourly_todos t USING(todo_id)
                WHERE l.job_id=j.id AND t.thread_id=j.thread_id);
         CREATE VIEW IF NOT EXISTS hourly_active AS
            SELECT j.thread_id, j.id, w.origin AS timed_origin
            FROM hourly_scope j
            LEFT JOIN worker_job_drafts d ON d.job_id=j.id
            LEFT JOIN timed_stages s ON s.job_id=j.id
            LEFT JOIN timed_work w ON w.thread_id=s.thread_id AND w.origin=s.origin
            WHERE j.outcome IS NULL AND NOT j.cancelled
              AND (d.job_id IS NULL OR d.start_origin IS NOT NULL)
              AND w.stopped IS NULL AND w.report IS NULL
              AND NOT EXISTS(SELECT 1 FROM thread_archives a WHERE a.thread_id=j.thread_id)
              AND json_extract(j.remote,'$.dependency_state') IS NULL;",
    )?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Setting {
    pub origin: i64,
    pub enabled: bool,
    #[serde(default)]
    pub job_ids: BTreeSet<String>,
    #[serde(default)]
    pub todo_ids: BTreeSet<i64>,
}

pub(crate) fn is_command(text: &str) -> bool {
    text.split_whitespace().next() == Some("/hourly-report")
}

pub(crate) fn command(db: &Store, turn: &Turn, now: i64) -> Result<String> {
    let mut words = turn.text.split_whitespace().skip(1);
    let action = words.next();
    let help =
        "書式は /hourly-report start #1 job-… 、/hourly-report status または /hourly-report stop";
    let result = match action {
        Some("status") if words.next().is_none() => db.hourly_report_status(&turn.thread_id)?,
        Some("start" | "stop") => {
            ensure!(
                turn.attachments.is_empty() && db.turn_selection(turn)?.is_none(),
                help
            );
            let mut setting = Setting {
                origin: turn.cursor,
                enabled: action == Some("start"),
                job_ids: BTreeSet::new(),
                todo_ids: BTreeSet::new(),
            };
            for id in words {
                if let Some(n) = id.strip_prefix('#') {
                    setting.todo_ids.insert(n.parse().context(help)?);
                } else {
                    ensure!(id.starts_with("job-"), help);
                    setting.job_ids.insert(id.to_owned());
                }
            }
            db.set_hourly_report(&turn.thread_id, setting, now)?
        }
        _ => anyhow::bail!(help),
    };
    if result["enabled"] == false {
        return Ok("この会話の Book 毎時報告はオフ。作業の状態や期限に変更はない。".into());
    }
    Ok(format!(
        "Book 毎時報告はオン。対象の TODO {}、ジョブ {}。現在 {} 件が対象。停止は /hourly-report stop。作業の状態や期限に変更はない。",
        result["todo_ids"], result["job_ids"], result["active_jobs"]
    ))
}

fn status(conn: &Connection, thread: &str) -> Result<Value> {
    let row = conn
        .query_row(
            "SELECT job_ids, next_ms, pending IS NOT NULL, reported_cursor,
            (SELECT json_group_array(todo_id) FROM hourly_todos WHERE thread_id=?1),
            (SELECT count(*) FROM hourly_active WHERE thread_id=?1)
         FROM hourly_reports WHERE thread_id=?1",
            [thread],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((jobs, next, pending, sent, todos, active)) = row else {
        return Ok(json!({"enabled":false}));
    };
    Ok(
        json!({"enabled":true, "job_ids":serde_json::from_str::<BTreeSet<String>>(&jobs)?,
        "todo_ids":serde_json::from_str::<BTreeSet<i64>>(&todos)?, "active_jobs":active,
        "next_ms":next,"pending":pending,"reported_cursor":sent}),
    )
}

fn live(conn: &Connection, thread: &str) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT id FROM hourly_active WHERE thread_id=?1 ORDER BY id LIMIT 1")?
        .query_row([thread], |r| r.get(0))
        .optional()?)
}

fn reset(tx: &Transaction<'_>, thread: &str, start: Option<i64>) -> Result<()> {
    tx.execute(
        "UPDATE hourly_reports SET since_ms=?2,next_ms=?3,after_cursor=?4,pending=NULL WHERE thread_id=?1",
        params![thread,start,start.map(|n| n.saturating_add(HOUR)),store::last_cursor(tx,thread)?],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn hourly_report_job(&self, thread: &str, job: &str) -> Result<bool> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM hourly_scope WHERE thread_id=?1 AND id=?2)",
                params![thread, job],
                |r| r.get(0),
            )?)
        })
    }

    pub(crate) fn hourly_report_status(&self, thread: &str) -> Result<Value> {
        self.read(|conn| status(conn, thread))
    }

    pub(crate) fn set_hourly_report(
        &self,
        thread: &str,
        setting: Setting,
        now: i64,
    ) -> Result<Value> {
        let Setting {
            origin,
            enabled,
            job_ids,
            todo_ids,
        } = setting;
        self.write(|tx| {
            let request: String = tx.query_row(
                "SELECT t.request_id FROM turns t JOIN events e USING(thread_id,cursor)
                 WHERE t.thread_id=?1 AND t.cursor=?2 AND NOT t.finished AND t.cancel_cursor IS NULL
                   AND t.pending IS NULL AND json_extract(e.body,'$.type')='user_message'
                   AND json_extract(e.body,'$.client_request_id')=t.request_id
                   AND json_extract(e.body,'$.text')=t.text
                   AND coalesce(json_array_length(e.body,'$.attachments'),0)=0
                   AND NOT EXISTS(SELECT 1 FROM turn_selections WHERE thread_id=?1 AND cursor=?2)
                   AND NOT EXISTS(SELECT 1 FROM thread_archives WHERE thread_id=?1)",
                params![thread,origin], |r| r.get(0),
            ).optional()?.context("今回の直接投稿が必要")?;
            ensure!(crate::service::valid_request_id(&request), "この投稿では報告を変更できない");
            if !enabled {
                ensure!(job_ids.is_empty() && todo_ids.is_empty(), "停止時は対象を省略する");
                tx.execute("DELETE FROM hourly_reports WHERE thread_id=?1", [thread])?;
                return status(tx, thread);
            }
            ensure!((1..=128).contains(&(job_ids.len()+todo_ids.len())), "対象のジョブまたは TODO を指定する");
            let previous = status(tx, thread)?;
            if previous["job_ids"] == json!(job_ids) && previous["todo_ids"] == json!(todo_ids) {
                return Ok(previous);
            }
            let previous_jobs = tx.prepare_cached("SELECT id FROM hourly_active WHERE thread_id=?1")?
                .query_map([thread], |r| r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            for id in &job_ids {
                ensure!(tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM worker_jobs j LEFT JOIN worker_job_drafts d ON d.job_id=j.id
                     WHERE j.thread_id=?1 AND j.id=?2 AND j.outcome IS NULL AND NOT j.cancelled
                     AND (d.job_id IS NULL OR d.start_origin IS NOT NULL))",
                    params![thread,id], |r| r.get::<_,bool>(0))?, "この会話の未終了ジョブを指定する");
            }
            tx.execute("INSERT INTO hourly_reports(thread_id,job_ids,after_cursor) VALUES(?1,?2,0)
                ON CONFLICT(thread_id) DO UPDATE SET job_ids=excluded.job_ids",
                params![thread,serde_json::to_string(&job_ids)?])?;
            tx.execute("DELETE FROM hourly_todos WHERE thread_id=?1",[thread])?;
            for id in todo_ids {
                ensure!(tx.execute(
                    "INSERT INTO hourly_todos SELECT thread_id,id FROM thread_todos WHERE thread_id=?1 AND id=?2",
                    params![thread,id])? == 1, "この会話の TODO を指定する");
            }
            // Adding concurrent jobs must not postpone an existing boundary.
            let overlap = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM hourly_active WHERE thread_id=?1 AND id IN (SELECT value FROM json_each(?2)))",
                params![thread,serde_json::to_string(&previous_jobs)?], |r| r.get::<_,bool>(0))?;
            if previous["next_ms"].is_null() || !overlap {
                reset(tx,thread,live(tx,thread)?.map(|_| now))?;
            } else {
                tx.execute("UPDATE hourly_reports SET pending=NULL WHERE thread_id=?1",[thread])?;
            }
            status(tx,thread)
        })
    }

    pub(super) fn tick_hourly_reports(&self, now: i64, usage: &Usage) -> Result<bool> {
        // No writes or notifications while idle or waiting for a free desk.
        let threads = self.read(|conn| Ok(conn.prepare_cached(
            "SELECT thread_id FROM hourly_reports r WHERE
                (next_ms IS NULL) = EXISTS(SELECT 1 FROM hourly_active WHERE thread_id=r.thread_id)
                OR next_ms<=?1
                OR (pending IS NOT NULL AND NOT EXISTS(
                    SELECT 1 FROM turns t WHERE t.thread_id=r.thread_id AND NOT t.finished)
                    AND NOT EXISTS(SELECT 1 FROM desk_compactions c WHERE c.thread_id=r.thread_id AND c.state='running'))"
        )?.query_map([now], |r| r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?))?;
        let mut sent = false;
        for thread in threads {
            sent |= self.write(|tx| {
                let Some(next) = tx
                    .query_row(
                        "SELECT next_ms FROM hourly_reports WHERE thread_id=?1",
                        [&thread],
                        |r| r.get::<_, Option<i64>>(0),
                    )
                    .optional()?
                else {
                    return Ok(false);
                };
                if live(tx, &thread)?.is_none() {
                    reset(tx, &thread, None)?;
                } else if let Some(next) = next {
                    if next <= now {
                        freeze(tx, &thread, now, usage)?;
                    }
                    return deliver(tx, &thread);
                } else {
                    reset(tx, &thread, Some(now))?;
                }
                Ok(false)
            })?;
        }
        Ok(sent)
    }
}

// Keep one pending snapshot. Until it is consumed, the next boundary
// includes the entire undelivered interval, even across a restart.
fn freeze(tx: &Transaction<'_>, thread: &str, now: i64, usage: &Usage) -> Result<()> {
    let (since, next, after) = tx.query_row(
        "SELECT since_ms,next_ms,after_cursor FROM hourly_reports WHERE thread_id=?1",
        [thread],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    let text = evidence::render(tx, thread, after, since, now, usage)?;
    let next = now.saturating_add(HOUR - (now - next) % HOUR);
    tx.execute(
        "UPDATE hourly_reports SET next_ms=?3,
        pending=json_object('time',?2,'cursor',?4,'text',?5) WHERE thread_id=?1",
        params![thread, now, next, store::last_cursor(tx, thread)?, text],
    )?;
    Ok(())
}

fn consume(tx: &Transaction<'_>, thread: &str, sent: Option<i64>) -> Result<()> {
    tx.execute(
        "UPDATE hourly_reports SET pending=NULL, since_ms=json_extract(pending,'$.time'),
        after_cursor=json_extract(pending,'$.cursor'), reported_cursor=coalesce(?2,reported_cursor)
        WHERE thread_id=?1",
        params![thread, sent],
    )?;
    Ok(())
}

pub(super) fn deadline(
    tx: &Transaction<'_>,
    thread: &str,
    origin: i64,
    now: i64,
    usage: &Usage,
) -> Result<Option<String>> {
    let Some(next) = tx
        .query_row(
            "SELECT next_ms FROM hourly_reports WHERE thread_id=?1 AND next_ms IS NOT NULL
         AND EXISTS(SELECT 1 FROM hourly_active WHERE thread_id=?1 AND timed_origin=?2)",
            params![thread, origin],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    if next <= now {
        freeze(tx, thread, now, usage)?;
    }
    let text = tx.query_row(
        "SELECT json_extract(pending,'$.text') FROM hourly_reports WHERE thread_id=?1",
        [thread],
        |r| r.get::<_, Option<String>>(0),
    )?;
    if text.is_some() {
        consume(tx, thread, None)?;
    }
    Ok(text)
}

pub(crate) fn deliver(tx: &Transaction<'_>, thread: &str) -> Result<bool> {
    let Some(report) = tx.prepare_cached(
        "SELECT json_extract(pending,'$.text') FROM hourly_reports WHERE thread_id=?1 AND pending IS NOT NULL"
    )?.query_row([thread], |r| r.get::<_,String>(0)).optional()? else {return Ok(false)};
    if store::desk_busy(tx, thread)? {
        return Ok(false);
    }
    let Some(job) = live(tx, thread)? else {
        reset(tx, thread, None)?;
        return Ok(false);
    };
    let request = format!(
        "worker:hourly-report-{}",
        store::last_cursor(tx, thread)? + 1
    );
    let sent = post_report(tx, thread, job, "hourly_report", &request, report)?;
    consume(tx, thread, Some(sent))?;
    Ok(true)
}
