//! Explicit, finite chat grants. A fresh direct post can add a bounded tail
//! under the same grant. All edges are committed before dispatch. Neither
//! notifications nor the deadline need a model to decide what to do next.
use super::*;
use crate::settings::{ProjectTest, Toryo};
use crate::store::{self, PermissionMode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod authorization;
mod cancellation;
mod continuation;
mod extension;
mod reservations;
pub(crate) use authorization::{Allocation, capture_budget, timed_message};
pub(crate) use cancellation::{capture_cancel, is_cancel};
pub(crate) use continuation::{capture_append, finish_append, is_append};
pub(crate) use extension::{capture_extension, is_extension};
pub(crate) use reservations::{cancel_allocation, check_ordinary};

pub(crate) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS timed_work (
            thread_id TEXT NOT NULL, origin INTEGER NOT NULL,
            deadline_ms INTEGER NOT NULL, route TEXT NOT NULL, stopped TEXT,
            report TEXT, reported_cursor INTEGER,
            PRIMARY KEY(thread_id, origin),
            FOREIGN KEY(thread_id, origin) REFERENCES turns(thread_id, cursor)
         );
         CREATE INDEX IF NOT EXISTS timed_work_due ON timed_work(deadline_ms)
            WHERE reported_cursor IS NULL;
         CREATE TABLE IF NOT EXISTS timed_stages (
            job_id TEXT PRIMARY KEY REFERENCES worker_jobs(id),
            thread_id TEXT NOT NULL, origin INTEGER NOT NULL, todo_id INTEGER NOT NULL,
            attempted INTEGER NOT NULL DEFAULT 0,
            UNIQUE(thread_id, origin, todo_id),
            FOREIGN KEY(thread_id, origin) REFERENCES timed_work(thread_id, origin)
         );
         CREATE TABLE IF NOT EXISTS timed_authorizations (
            thread_id TEXT NOT NULL, origin INTEGER NOT NULL,
            minutes INTEGER NOT NULL CHECK(minutes BETWEEN 1 AND 1440),
            targets TEXT NOT NULL, plan TEXT, state TEXT NOT NULL, eligible_cursor INTEGER,
            PRIMARY KEY(thread_id,origin),
            FOREIGN KEY(thread_id,origin) REFERENCES turns(thread_id,cursor)
         );
         CREATE UNIQUE INDEX IF NOT EXISTS timed_reservation ON timed_authorizations(thread_id)
            WHERE state IN ('reserved','waiting');
         CREATE INDEX IF NOT EXISTS timed_waiting ON timed_authorizations(thread_id)
            WHERE state='waiting';
         CREATE TABLE IF NOT EXISTS timed_appends (
            thread_id TEXT NOT NULL, cursor INTEGER NOT NULL, origin INTEGER NOT NULL,
            deadline_ms INTEGER NOT NULL, after_job_id TEXT NOT NULL REFERENCES worker_jobs(id),
            targets TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('pending','used','revoked')),
            PRIMARY KEY(thread_id,cursor),
            FOREIGN KEY(thread_id,cursor) REFERENCES turns(thread_id,cursor),
            FOREIGN KEY(thread_id,origin) REFERENCES timed_work(thread_id,origin)
         );
         CREATE INDEX IF NOT EXISTS timed_append_window ON timed_appends(thread_id,origin,state);
         CREATE UNIQUE INDEX IF NOT EXISTS timed_append_pending ON timed_appends(thread_id)
            WHERE state='pending';
         CREATE TABLE IF NOT EXISTS timed_cancellations (
            thread_id TEXT NOT NULL, cursor INTEGER NOT NULL, origin INTEGER NOT NULL,
            deadline_ms INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0 CHECK(used IN (0,1)),
            PRIMARY KEY(thread_id,cursor),
            FOREIGN KEY(thread_id,cursor) REFERENCES turns(thread_id,cursor),
            FOREIGN KEY(thread_id,origin) REFERENCES timed_work(thread_id,origin)
         );
         CREATE UNIQUE INDEX IF NOT EXISTS timed_cancel_once ON timed_cancellations(thread_id,origin)
            WHERE used=1;
         CREATE TABLE IF NOT EXISTS timed_extensions (
            thread_id TEXT NOT NULL, cursor INTEGER NOT NULL, origin INTEGER NOT NULL,
            deadline_ms INTEGER NOT NULL, minutes INTEGER NOT NULL CHECK(minutes BETWEEN 1 AND 1440),
            used INTEGER NOT NULL DEFAULT 0 CHECK(used IN (0,1)),
            PRIMARY KEY(thread_id,cursor),
            FOREIGN KEY(thread_id,cursor) REFERENCES turns(thread_id,cursor),
            FOREIGN KEY(thread_id,origin) REFERENCES timed_work(thread_id,origin)
         );
         CREATE UNIQUE INDEX IF NOT EXISTS timed_extension_once
            ON timed_extensions(thread_id,origin,deadline_ms) WHERE used=1;",
    )?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('timed_work') WHERE name='released')",
        [], |r| r.get::<_,bool>(0))? {
        tx.execute_batch("ALTER TABLE timed_work ADD COLUMN released INTEGER NOT NULL DEFAULT 0
                          CHECK(released IN (0,1));")?;
    }
    // Schema 28 used the report receipt as the sole lock. Retain every
    // original row, including frozen reports that still await a free desk.
    let open = tx.prepare("SELECT thread_id,origin FROM timed_work WHERE reported_cursor IS NULL AND released=0")?
        .query_map([], |r| Ok((r.get::<_,String>(0)?, r.get::<_,i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (thread, origin) in open {
        release_if_done(tx, &thread, origin)?;
    }
    tx.execute_batch("DROP INDEX IF EXISTS timed_work_open;
        CREATE UNIQUE INDEX timed_work_open ON timed_work(thread_id)
            WHERE reported_cursor IS NULL AND released=0;")?;
    Ok(())
}

pub(crate) fn is_start(text: &str) -> bool {
    text.split_whitespace().next() == Some("/timed-work")
        && !is_append(text) && !is_cancel(text) && !is_extension(text)
        && !matches!(text.trim(), "/timed-work status" | "/timed-work stop")
}

const USAGE: &str = "形式は /timed-work 30 #1 #2（1〜1440 分、異なる TODO を 1〜16 件。部分作業は ref:#1）";
const DIRECTORY_USAGE: &str = r#"作業先とテストは一行で指定する。例 /timed-work 30 #1 #2 -- {"working_directory":"/tmp/Example Project","test":{"argv":["make","test"],"timeout_ms":600000}}"#;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DirectoryGrant {
    workspace: Option<String>,
    working_directory: String,
    test: DirectoryTest,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DirectoryTest {
    argv: Vec<String>,
    timeout_ms: u64,
}

impl DirectoryGrant {
    fn test(&self) -> ProjectTest {
        ProjectTest { argv: self.test.argv.clone(), timeout: self.test.timeout_ms }
    }
}

struct Request {
    duration: i64,
    ids: Vec<(i64, bool)>,
    initial: usize,
    directory: Option<DirectoryGrant>,
}

pub(crate) fn requested_workspace(text: &str) -> Result<Option<String>> {
    Ok(parse(text)?.directory.and_then(|grant| grant.workspace))
}

fn validate_directory(grant: &DirectoryGrant) -> Result<()> {
    ensure!(fuzukue_server_protocol::is_environment_path(&grant.working_directory)
            && grant.working_directory.len() <= 4096
            && !grant.working_directory.chars().any(char::is_control), DIRECTORY_USAGE);
    ensure!(grant.workspace.as_ref().is_none_or(|name| !name.trim().is_empty()), DIRECTORY_USAGE);
    crate::jobs::tools::check_test(&grant.test()).with_context(|| DIRECTORY_USAGE)?;
    Ok(())
}

fn parse(text: &str) -> Result<Request> {
    ensure!(!text.contains(['\n', '\r']), USAGE);
    let (command, directory) = if let Some((command, suffix)) = text.split_once(" -- ") {
        let grant: DirectoryGrant = serde_json::from_str(suffix).context(DIRECTORY_USAGE)?;
        validate_directory(&grant)?;
        (command, Some(grant))
    } else {
        (text, None)
    };
    let mut words = command.split_ascii_whitespace();
    ensure!(words.next() == Some("/timed-work"), USAGE);
    let number = |s: &str| {
        ensure!(s.bytes().all(|b| b.is_ascii_digit()), USAGE);
        s.parse::<i64>().context(USAGE)
    };
    let minutes = number(words.next().context(USAGE)?)?;
    ensure!((1..=1440).contains(&minutes), USAGE);
    let split = words.clone().position(|word| word == "then");
    let mut ids = parse_ids(words.by_ref().take(split.unwrap_or(usize::MAX)), 16)?;
    let initial = ids.len();
    if split.is_some() {
        words.next();
        let later = parse_ids(words, continuation::MAX_STAGES - initial)
            .context("then の後に追加する段階を順に指定する（合計64件まで）")?;
        ensure!(!later.iter().any(|(id, _)| ids.iter().any(|(other, _)| id == other)), USAGE);
        ids.extend(later);
    }
    Ok(Request { duration: minutes * 60_000, ids, initial, directory })
}

fn parse_ids<'a>(words: impl Iterator<Item = &'a str>, max: usize) -> Result<Vec<(i64, bool)>> {
    let mut ids = Vec::new();
    for word in words {
        let partial = word.starts_with("ref:");
        let digits = word.strip_prefix("ref:").unwrap_or(word).strip_prefix('#').context(USAGE)?;
        ensure!(digits.bytes().all(|b| b.is_ascii_digit()), USAGE);
        let id = digits.parse::<i64>().context(USAGE)?;
        ensure!(id > 0 && ids.len() < max && !ids.iter().any(|&(other, _)| id == other), USAGE);
        ids.push((id, partial));
    }
    ensure!(!ids.is_empty(), USAGE);
    Ok(ids)
}

fn targets(conn: &Connection, thread: &str, ids: &[(i64, bool)]) -> Result<Value> {
    let mut stmt = conn.prepare_cached(
        "SELECT text, spec FROM thread_todos WHERE thread_id=?1 AND id=?2 AND state='todo' AND NOT waiting",
    )?;
    let mut targets = Vec::new();
    for &(id, partial) in ids {
        let (title, spec): (String, String) = stmt
            .query_row(params![thread, id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .with_context(|| format!("#{id} はこの会話の未完了・保留なしの TODO ではない"))?;
        targets.push(json!({"id":id, "partial":partial, "title":title, "spec":spec}));
    }
    Ok(Value::Array(targets))
}

fn stage_spec(item: &Value, directory: Option<&DirectoryGrant>, parent: Option<&str>) -> Result<Value> {
    let id = item["id"].as_i64().context(USAGE)?;
    let link = if item["partial"] == true { "refs" } else { "closes" };
    let instruction = format!("Work only on TODO #{id}. Verify the result and report any limits. Do not start other stages or schedule work.\n{}\n{}",
        item["title"].as_str().context(USAGE)?, item["spec"].as_str().context(USAGE)?);
    let mut spec = json!({"instruction":instruction,"role":fuzukue_server_protocol::WorkRole::default(),(link):[id]});
    if let Some(directory) = directory {
        spec["working_directory"] = json!(directory.working_directory);
        spec["test"] = json!(directory.test());
    }
    if let Some(parent) = parent {
        spec["after"] = json!([parent]);
    }
    Ok(spec)
}

// Capture at fresh chat admission only. A regenerate, queued steer, external
// event or research post can have identical text but never this checkpoint.
pub(crate) fn capture(tx: &Transaction<'_>, thread: &str, origin: i64, text: &str) -> Result<()> {
    let grant = match parse(text).and_then(|request| {
        let items = targets(tx, thread, &request.ids)?;
        if request.initial < request.ids.len() {
            continuation::common_label(&items)?;
        }
        Ok(items)
    }) {
        Ok(grant) => grant,
        Err(err) => json!({"error":err.to_string()}),
    };
    tx.execute(
        "UPDATE turns SET work=?3 WHERE thread_id=?1 AND cursor=?2",
        params![thread, origin, json!({"timed_work_request":grant}).to_string()],
    )?;
    Ok(())
}

fn route_scope(route: &Toryo) -> Value {
    json!({"workspace":route.name(), "host":route.host, "project":route.project_workspace,
        "writable":route.writable, "network":route.allow_network, "test":route.test,
        "project_policy":{"connection":route.connection,"distro":route.distro,"user":route.user,
            "bridge":route.bridge,"socket":route.socket,"protected_paths":route.protected_paths,
            "branch":route.integration_branch,"checkout_branch":route.integration_checkout_branch}})
}

fn directory_route_scope(route: &Toryo, grant: &DirectoryGrant) -> Value {
    json!({"workspace":route.name(), "host":route.host, "writable":route.writable,
        "network":route.allow_network, "directory":grant,
        "connection":route.connection, "distro":route.distro, "user":route.user,
        "bridge":route.bridge, "socket":route.socket, "protected_paths":route.protected_paths})
}

fn matches_scope(scope: &Value, expected: Value) -> bool {
    expected.as_object().unwrap().iter()
        .all(|(key, value)| {
            // Pre-30 default-project grants pinned workspace, host, project,
            // access and test. Enforce every field present in those grants.
            (key == "project_policy" && scope.get(key).is_none()) || scope.get(key) == Some(value)
        })
}

// Changing a live grant requires the same environment as its initial allocation.
fn check_route(
    tx: &Transaction<'_>, thread: &str, origin: i64, scope: &Value, settings: &crate::settings::Settings,
) -> Result<String> {
    let (original, _) = authorization::direct(tx, thread, origin)?;
    let directory = original_directory(tx, thread, origin, &original, scope)?;
    let route = settings.workspace(Some(scope["workspace"].as_str().context("作業環境が未指定")?))?;
    let expected = match directory.as_ref() {
        Some(grant) => directory_route_scope(&route, grant),
        None => route_scope(&route),
    };
    ensure!(matches_scope(scope, expected), "元の環境・作業先・テストが変更された");
    if directory.is_none() && scope.get("project_policy").is_none() {
        // Also fence subsequent changes on a still-active v29 project.
        tx.execute(
            "UPDATE timed_work SET route=json_set(route,'$.project_policy',json(?3))
             WHERE thread_id=?1 AND origin=?2",
            params![thread, origin, route_scope(&route)["project_policy"].to_string()],
        )?;
    }
    Ok(original)
}

fn binding(conn: &Connection, job: &WorkerJob) -> Result<Option<Value>> {
    let scope = conn.query_row(
        "SELECT w.route,w.thread_id=?2 AND w.origin=?3 FROM timed_stages s
         JOIN timed_work w USING(thread_id,origin) WHERE s.job_id=?1",
        params![job.id,job.thread_id,job.origin], |row| Ok((row.get::<_,String>(0)?,row.get::<_,bool>(1)?)),
    ).optional()?;
    let Some((scope, matches)) = scope else { return Ok(None) };
    ensure!(matches, "Timed job origin changed");
    Ok(Some(serde_json::from_str(&scope)?))
}

fn original_directory(
    conn: &Connection, thread: &str, origin: i64, text: &str, scope: &Value,
) -> Result<Option<DirectoryGrant>> {
    if is_start(text) {
        return Ok(parse(text)?.directory);
    }
    // The original prose stays in the event. Validate the stored allocation
    // independently of the mutable dispatch and receipt checkpoints.
    let saved: String = conn.query_row(
        "SELECT plan FROM timed_authorizations WHERE thread_id=?1 AND origin=?2 AND state='used'",
        params![thread,origin], |r| r.get(0),
    )?;
    let plan: Value = serde_json::from_str(&saved)?;
    for (key, value) in plan.as_object().context("Missing timed allocation")? {
        if !matches!(key.as_str(), "submissions" | "receipts") {
            ensure!(scope.get(key) == Some(value), "The timed allocation changed");
        }
    }
    Ok(serde_json::from_value(plan["directory"].clone())?)
}

fn submission_key(job: &WorkerJob) -> String {
    format!("$.submissions.\"{}\"", job.id)
}

fn submission_digest(submission: &Value) -> String {
    format!("{:x}", Sha256::digest(submission.to_string()))
}

pub(super) fn stop_job(tx: &Transaction<'_>, thread: &str, job: &str, reason: &str) -> Result<()> {
    if let Some((origin, todo)) = tx
        .prepare_cached(
            "SELECT s.origin,s.todo_id FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
         WHERE s.thread_id=?1 AND s.job_id=?2 AND w.reported_cursor IS NULL AND w.released=0",
        )?
        .query_row(params![thread, job], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .optional()?
    {
        stop_origin(tx, thread, origin, &format!("#{todo} {reason}"), false)?;
    }
    Ok(())
}

pub(super) fn expired(conn: &Connection, id: &str, now: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
         WHERE s.job_id=?1 AND (w.deadline_ms<=?2 OR w.stopped IS NOT NULL OR w.report IS NOT NULL OR w.released))",
        )?
        .query_row(params![id, now], |r| r.get(0))?)
}

impl Store {
    pub(crate) fn timed_attempt(&self, id: &str) -> Result<Option<bool>> {
        self.read(|conn| {
            Ok(conn
                .prepare_cached("SELECT attempted FROM timed_stages WHERE job_id=?1")?
                .query_row([id], |r| r.get(0))
                .optional()?)
        })
    }

    pub(crate) fn checkpoint_timed_submission(&self, job: &WorkerJob, checkpoint: &str) -> Result<bool> {
        self.write(|tx| Ok(tx.execute(
            "UPDATE worker_jobs SET remote=?2 WHERE id=?1 AND remote IS NULL AND outcome IS NULL AND NOT cancelled
             AND EXISTS(SELECT 1 FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
               WHERE s.job_id=?1 AND NOT s.attempted AND w.stopped IS NULL AND w.report IS NULL AND NOT w.released
               AND w.deadline_ms=json_extract(?2,'$.input.start_before_ms')
               AND w.deadline_ms>?3 AND w.thread_id=?4 AND w.origin=?5)
             AND thread_id=?4 AND origin=?5",
            params![job.id, checkpoint, crate::jobs::overview::now_ms(), job.thread_id, job.origin],
        )? == 1))
    }

    // The remote input has already been checkpointed. Once this bit commits,
    // recovery can only reconcile the pinned request, never submit it again.
    pub(crate) fn claim_timed_submission(&self, job: &WorkerJob, deadline: i64) -> Result<bool> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE timed_stages AS stage SET attempted=1 WHERE job_id=?1 AND NOT attempted
             AND stage.thread_id=?4 AND stage.origin=?5
             AND EXISTS(SELECT 1 FROM timed_work w JOIN worker_jobs j USING(thread_id,origin)
               WHERE j.id=stage.job_id AND stage.thread_id=w.thread_id AND stage.origin=w.origin
               AND j.outcome IS NULL AND NOT j.cancelled AND NOT w.released
               AND w.deadline_ms=?2 AND w.deadline_ms>?3 AND w.stopped IS NULL AND w.report IS NULL
               AND json_extract(j.remote,'$.input.start_before_ms')=w.deadline_ms)",
                params![job.id, deadline, crate::jobs::overview::now_ms(), job.thread_id, job.origin],
            )? == 1)
        })
    }

    pub(crate) fn claim_timed_directory_submission(
        &self, job: &WorkerJob, deadline: i64, checkpoint: &str, submission: &Value,
    ) -> Result<bool> {
        self.write(|tx| {
            if tx.execute(
                "UPDATE timed_stages AS s SET attempted=1 WHERE s.job_id=?1 AND NOT s.attempted
                 AND s.thread_id=?6 AND s.origin=?7
                 AND EXISTS(SELECT 1 FROM timed_work w JOIN worker_jobs j USING(thread_id,origin)
                   WHERE j.id=s.job_id AND s.thread_id=w.thread_id AND s.origin=w.origin
                   AND j.outcome IS NULL AND NOT j.cancelled AND NOT w.released
                   AND w.deadline_ms=?2 AND w.deadline_ms>?3 AND w.stopped IS NULL AND w.report IS NULL
                   AND j.remote=?4 AND j.spec=?5
                   AND json_extract(w.route,'$.selected_workspace')=json_extract(j.remote,'$.input.workspace')
                   AND json_extract(j.remote,'$.input.start_before_ms')=w.deadline_ms)",
                params![job.id, deadline, crate::jobs::overview::now_ms(), checkpoint, job.spec, job.thread_id, job.origin],
            )? == 0 {
                return Ok(false);
            }
            tx.execute(
                "UPDATE timed_work SET route=json_set(route,?3,?4) WHERE thread_id=?1 AND origin=?2",
                params![job.thread_id, job.origin, submission_key(job), submission_digest(submission)],
            )?;
            Ok(true)
        })
    }

    pub(crate) fn verify_timed_directory_submission(&self, job: &WorkerJob, submission: &Value) -> Result<()> {
        self.read(|conn| {
            let digest: Option<String> = conn.query_row(
                "SELECT json_extract(w.route,?2) FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
                 WHERE s.job_id=?1 AND s.attempted AND s.thread_id=?3 AND s.origin=?4",
                params![job.id, submission_key(job),job.thread_id,job.origin], |row| row.get(0),
            )?;
            ensure!(digest.as_deref() == Some(&submission_digest(submission)),
                "Saved timed directory submission changed. Original receipt cannot be reconciled safely.");
            Ok(())
        })
    }

    pub(crate) fn bind_timed_directory_receipt(&self, job: &WorkerJob, remote_id: &str, received: bool) -> Result<()> {
        let key = format!("$.receipts.\"{}\"", job.id);
        self.write(|tx| {
            let scope = binding(tx, job)?.context("Missing timed directory scope")?;
            if let Some(saved) = scope["receipts"][&job.id].as_str() {
                ensure!(saved == remote_id, "The saved timed directory receipt changed");
            } else {
                ensure!(received, "Missing original timed directory receipt");
                tx.execute("UPDATE timed_work SET route=json_set(route,?3,?4) WHERE thread_id=?1 AND origin=?2",
                    params![job.thread_id, job.origin, key, remote_id])?;
            }
            Ok(())
        })
    }

    // Pin the ID while reviewing the first directory, including across a
    // restart with an open card. Toryo allocates a different ID if the root
    // or its filesystem identity changes.
    pub(crate) fn bind_timed_directory(&self, job: &WorkerJob, workspace: &str) -> Result<()> {
        self.write(|tx| {
            let scope = binding(tx, job)?.context("Timed directory scope is missing")?;
            ensure!(scope["directory"].is_object(), "Timed directory grant is missing");
            if let Some(original) = scope["selected_workspace"].as_str() {
                ensure!(workspace == original, "The selected timed work directory changed.");
            } else {
                tx.execute(
                    "UPDATE timed_work SET route=json_set(route,'$.selected_workspace',?3) WHERE thread_id=?1 AND origin=?2",
                    params![job.thread_id, job.origin, workspace],
                )?;
            }
            Ok(())
        })
    }

    pub(crate) fn timed_directory_binding(
        &self, job: &WorkerJob, route: &Toryo,
    ) -> Result<Option<(String, ProjectTest, String)>> {
        self.read(|conn| {
            let Some(scope) = binding(conn, job)? else {
                return Ok(None);
            };
            let text: String = conn.query_row(
                "SELECT json_extract(body,'$.text') FROM events WHERE thread_id=?1 AND cursor=?2",
                params![job.thread_id, job.origin], |row| row.get(0),
            )?;
            let Some(grant) = original_directory(conn, &job.thread_id, job.origin, &text, &scope)? else { return Ok(None); };
            ensure!(matches_scope(&scope, directory_route_scope(route, &grant)), "The original timed directory environment changed");
            let test = grant.test();
            Ok(Some((grant.working_directory, test,
                scope["selected_workspace"].as_str().context("Missing selected timed directory")?.into())))
        })
    }

    pub(crate) fn note_timed_recovery_blocker(&self, job: &WorkerJob, reason: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE timed_work SET stopped=coalesce(stopped,?3)
                WHERE thread_id=?1 AND origin=?2 AND report IS NULL AND NOT released",
                params![job.thread_id, job.origin, reason])?;
            Ok(())
        })
    }

    pub(crate) fn timed_start_closed(&self, job: &WorkerJob) -> Result<bool> {
        self.read(|conn| expired(conn, &job.id, crate::jobs::overview::now_ms()))
    }

    pub(crate) fn timed_directory_parent(
        &self, job: &WorkerJob, host: &str, workspace: &str,
    ) -> Result<Option<(String, String)>> {
        self.read(|conn| {
            let parent: Option<String> = conn.query_row(
                "SELECT p.remote FROM timed_stages s JOIN worker_jobs p ON p.id=s.job_id
                 WHERE s.thread_id=?1 AND s.origin=?2 AND p.rowid<(SELECT rowid FROM worker_jobs WHERE id=?3)
                 AND json_extract(p.remote,'$.integration.status')='integrated' ORDER BY p.rowid DESC LIMIT 1",
                params![job.thread_id, job.origin, job.id], |row| row.get(0),
            ).optional()?;
            let Some(parent) = parent else { return Ok(None); };
            let parent: Value = serde_json::from_str(&parent)?;
            let scope = binding(conn, job)?.context("Timed directory scope is missing")?;
            ensure!(parent["host"] == host && parent["workspace"] == workspace
                && parent["integration"]["tests"] == "passed",
                "The timed dependency did not pass integration in the selected workspace.");
            let grant: DirectoryGrant = serde_json::from_value(scope["directory"].clone())?;
            ensure!(parent["integration"]["config"]["test"] == json!(grant.test()),
                "The timed dependency used a different integration test.");
            Ok(Some((
                parent["job"].as_str().context("Missing timed dependency job")?.into(),
                parent["integration"]["promoted_commit"].as_str().context("Missing tested promotion commit")?.into(),
            )))
        })
    }

    // Revalidate on a fresh claim and again after asynchronous preparation.
    // A saved remote job is followed normally, even after the report.
    pub(crate) fn timed_start_deadline(&self, job: &WorkerJob, route: &Toryo, now: i64) -> Result<Option<i64>> {
        self.read(|conn| {
            let Some((deadline, scope, ready, text, spec, parent, todo)) = conn
                .prepare_cached(
                    "SELECT w.deadline_ms,w.route,
                   w.stopped IS NULL AND w.report IS NULL AND NOT w.released AND t.cancel_cursor IS NULL
                   AND s.thread_id=?2 AND s.origin=?3 AND j.thread_id=s.thread_id AND j.origin=s.origin
                   AND t.permission_mode=th.permission_mode AND NOT j.cancelled AND j.outcome IS NULL
                   AND json_extract(j.remote,'$.dependency_state') IS NULL
                   AND EXISTS(SELECT 1 FROM todo_worker_jobs l JOIN thread_todos d ON l.todo_id=d.id
                        WHERE l.job_id=j.id AND l.eligible AND d.thread_id=j.thread_id
                        AND d.id=s.todo_id AND d.state='todo' AND NOT d.waiting),
                   json_extract(e.body,'$.text'), j.spec,
                   (SELECT p.id FROM timed_stages prior JOIN worker_jobs p ON p.id=prior.job_id
                    WHERE prior.thread_id=s.thread_id AND prior.origin=s.origin AND p.rowid<j.rowid
                    ORDER BY p.rowid DESC LIMIT 1), s.todo_id
                 FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
                 JOIN worker_jobs j ON j.id=s.job_id JOIN threads th ON th.id=s.thread_id
                 JOIN turns t ON t.thread_id=s.thread_id AND t.cursor=s.origin
                 JOIN events e ON e.thread_id=s.thread_id AND e.cursor=s.origin
                 WHERE s.job_id=?1",
                )?
                .query_row(params![job.id,job.thread_id,job.origin], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?,
                    r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?,
                    r.get::<_, i64>(6)?)))
                .optional()?
            else {
                return Ok(None);
            };
            ensure!(now < deadline, "The timed work deadline has passed");
            ensure!(ready && job.spec == spec && route.name() == job.workspace,
                "Timed stage stopped or its job specification or permissions changed");
            let spec: Value = serde_json::from_str(&spec)?;
            let scope: Value = serde_json::from_str(&scope)?;
            let directory = original_directory(conn, &job.thread_id, job.origin, &text, &scope)?;
            if let Some(initial) = scope["targets"].as_array() {
                let item = match initial.iter().find(|item| item["id"] == todo) {
                    Some(item) => item.clone(),
                    None => continuation::appended_target(conn, job, todo, deadline, parent.as_deref())?,
                };
                ensure!(targets(conn, &job.thread_id, &[(todo, item["partial"] == true)])?[0] == item
                    && spec == stage_spec(&item, directory.as_ref(), parent.as_deref())?,
                    "The timed stage's TODO, dependency, directory or test changed");
                if let Some(parent) = parent.as_deref() {
                    ensure!(verified_parent(conn, &job.thread_id, parent)?, "Unverified timed predecessor");
                }
            } else {
                ensure!(directory.is_none() && spec["after"] == parent.map_or(Value::Null, |parent| json!([parent])),
                    "The original timed stage's scope or dependency changed");
            }
            if let Some(directory) = directory {
                ensure!(matches_scope(&scope, directory_route_scope(route, &directory)), "The original timed directory environment changed");
            } else {
                ensure!(matches_scope(&scope, route_scope(route)) && spec["working_directory"].is_null() && spec["test"].is_null(),
                    "The timed project or integration test changed");
            }
            Ok(Some(deadline))
        })
    }
}

// Existing interactive actions may still be explicitly requested by the
// user. Never let an automatic turn add work to a reserved stage.
pub(super) fn check_action(tx: &Transaction<'_>, thread: &str, job: &str) -> Result<()> {
    let request = tx
        .prepare_cached(
            "SELECT t.request_id,t.text FROM timed_stages s LEFT JOIN turns t
         ON t.thread_id=s.thread_id AND NOT t.finished AND t.cancel_cursor IS NULL
         WHERE s.thread_id=?1 AND s.job_id=?2",
        )?
        .query_row(params![thread, job], |r| Ok((r.get::<_, Option<String>>(0)?,r.get::<_, Option<String>>(1)?)))
        .optional()?;
    if let Some((request, text)) = request {
        ensure!(
            request.as_deref().is_some_and(crate::service::valid_request_id)
                && !text.as_deref().is_some_and(|s| is_append(s) || is_cancel(s) || is_extension(s)),
            "Timed jobs require a direct user turn for additional work"
        );
    }
    Ok(())
}

pub(crate) fn is_origin(conn: &Connection, thread: &str, origin: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM timed_work WHERE thread_id=?1 AND origin=?2)")?
        .query_row(params![thread, origin], |r| r.get(0))?)
}

// A timed completion is informational, including after expiry and when grouped
// with other notices. In particular it cannot create a new, untimed delegate.
pub(super) fn check_dispatch(tx: &Transaction<'_>, turn: &Turn) -> Result<()> {
    if turn.source() == "worker_event" {
        let notice: Value = serde_json::from_str(&turn.text)?;
        for item in std::iter::once(&notice).chain(notice["also_completed"].as_array().into_iter().flatten()) {
            ensure!(
                !tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM timed_stages WHERE job_id=?1)")?
                    .query_row([item["job_id"].as_str()], |r| r.get::<_, bool>(0))?,
                "Timed worker notifications cannot authorize another job"
            );
        }
    }
    Ok(())
}

fn bind_route(route: &Toryo, directory: Option<&DirectoryGrant>) -> Result<Value> {
    let mut binding = route_scope(route);
    if let Some(directory) = directory {
        ensure!(directory.workspace.as_deref().is_none_or(|name| name == route.name()),
            "指定した環境と作業先が一致しない");
        ensure!(route.writable, "書き込み可能な作業環境が必要。{DIRECTORY_USAGE}");
        binding = directory_route_scope(route, directory);
        binding["submissions"] = json!({});
        binding["receipts"] = json!({});
    } else {
        ensure!(!route.project_workspace.is_empty(), "既定のプロジェクトが必要。{DIRECTORY_USAGE}");
    }
    Ok(binding)
}

fn check_target(tx: &Transaction<'_>, thread: &str, id: i64) -> Result<()> {
    // Reserve refs as strictly as closes, including drafts.
    todos::check_ready_to_close(tx, thread, &json!({"closes":[id]}), true)?;
    ensure!(!tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM todo_worker_jobs l JOIN worker_jobs j ON j.id=l.job_id
         WHERE j.thread_id=?1 AND l.todo_id=?2 AND l.eligible AND json_extract(j.remote,'$.integration.status')
         IN ('pending','stopped','not_started'))", params![thread,id], |r| r.get::<_,bool>(0))?,
        "#{id} の統合が未解決");
    Ok(())
}

fn register(tx: &Transaction<'_>, thread: &str, origin: i64, binding: &Value, limit: u32, deadline: i64) -> Result<()> {
    ensure!(!tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM timed_work WHERE thread_id=?1 AND reported_cursor IS NULL AND released=0)
         OR EXISTS(SELECT 1 FROM timed_authorizations WHERE thread_id=?1 AND state='waiting' AND origin!=?2)
         OR EXISTS(SELECT 1 FROM worker_jobs j JOIN worker_prompts p ON p.job_id=j.id
                   WHERE j.thread_id=?1 AND NOT p.closed)
         OR EXISTS(SELECT 1 FROM worker_jobs WHERE thread_id=?1 AND origin=?2)",
        params![thread, origin], |r| r.get::<_,bool>(0))?,
        "この会話には時間指定作業、未回答の確認、または同じターンのジョブがある");
    tx.execute("INSERT INTO timed_work(thread_id,origin,deadline_ms,route) VALUES(?1,?2,?3,?4)",
        params![thread,origin,deadline,binding.to_string()])?;
    enqueue_stages(tx, thread, origin, binding, &binding["targets"], None, limit)
}

fn enqueue_stages(
    tx: &Transaction<'_>, thread: &str, origin: i64, binding: &Value, items: &Value,
    mut previous: Option<String>, limit: u32,
) -> Result<()> {
    let workspace = binding["workspace"].as_str().context("作業環境が未指定")?;
    let directory: Option<DirectoryGrant> = serde_json::from_value(binding["directory"].clone())?;
    let has_dependencies = previous.is_some() || items.as_array().is_some_and(|items| items.len() > 1);
    ensure!(!tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM timed_authorizations a,json_each(a.targets) t
         WHERE a.thread_id=?1 AND a.origin!=?2 AND a.state IN ('reserved','waiting')
         AND json_extract(t.value,'$.id') IN (SELECT json_extract(value,'$.id') FROM json_each(?3)))",
        params![thread,origin,items.to_string()], |r| r.get::<_,bool>(0))?,
        "別の時間指定の予約と重複している");
    for item in items.as_array().context(USAGE)? {
        let id = item["id"].as_i64().context(USAGE)?;
        check_target(tx, thread, id)?;
        let spec = stage_spec(item, directory.as_ref(), previous.as_deref())?;
        let (job, created) = delegate_at(tx, thread, origin, workspace, &spec, limit, true, None)?;
        ensure!(created, "ジョブが重複している");
        tx.execute("INSERT INTO timed_stages(job_id,thread_id,origin,todo_id) VALUES(?1,?2,?3,?4)",
            params![job,thread,origin,id])?;
        previous = Some(job);
    }
    if has_dependencies {
        orchestration::refresh(tx, thread)?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn start_timed_work(
        &self,
        thread: &str,
        origin: i64,
        route: &Toryo,
        limit: u32,
        now: i64,
    ) -> Result<Value> {
        self.write(|tx| {
            ensure!(live_origin(tx, thread)? == origin, "開始を依頼したターンが終了した");
            let (text, started, grant, request): (String, i64, String, String) = tx.query_row(
                "SELECT t.text, t.started_at_ms, json_extract(t.work,'$.timed_work_request'),t.request_id
                 FROM turns t JOIN threads th ON th.id=t.thread_id
                 JOIN events e ON e.thread_id=t.thread_id AND e.cursor=t.cursor
                 WHERE t.thread_id=?1 AND t.cursor=?2 AND t.permission_mode=th.permission_mode
                 AND json_extract(e.body,'$.type')='user_message'
                 AND json_extract(e.body,'$.client_request_id')=t.request_id AND json_extract(e.body,'$.text')=t.text
                 AND t.pending IS NULL AND json_type(t.work,'$.timed_work_request') IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM thread_archives WHERE thread_id=?1)",
                params![thread, origin], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
            ).optional()?.context("添付なしの直接の開始指示が必要")?;
            ensure!(crate::service::valid_request_id(&request), "直接の開始指示が必要");
            ensure!(store::permission_mode(tx, thread)? != PermissionMode::Plan, "計画モードでは開始できない");
            let request = parse(&text)?;
            let mut binding = bind_route(route, request.directory.as_ref())?;
            let deadline = started.checked_add(request.duration).context(USAGE)?;
            ensure!(started <= now && now < deadline, "開始できる時間を過ぎた");
            if !is_origin(tx, thread, origin)? {
                let scope: Value = serde_json::from_str(&grant)?;
                if let Some(error) = scope["error"].as_str() {
                    anyhow::bail!("{error}");
                }
                ensure!(scope == targets(tx, thread, &request.ids)?, "依頼後に TODO が変更された");
                if request.initial < request.ids.len() {
                    continuation::common_label(&scope)?;
                }
                binding["targets"] = scope;
                register(tx, thread, origin, &binding, limit, deadline)?;
            }
            let mut status = origin_snapshot(tx, thread, origin, now)?.context("時間指定作業は報告済み")?;
            add_reports(tx, thread, now, &mut status)?;
            Ok(status)
        })
    }

    pub(crate) fn timed_work_status(&self, thread: &str) -> Result<Option<Value>> {
        self.read(|conn| snapshot(conn, thread, crate::jobs::overview::now_ms()))
    }
}

// A hold invalidates future starts permanently, even if a TODO is unpaused,
// edited back, deleted and recreated, or the permission is later restored.
// Never discard a remote checkpoint. Existing submissions must be reconciled.
pub(crate) fn stop(
    tx: &Transaction<'_>,
    thread: &str,
    todo: Option<i64>,
    reason: &str,
    cancel_running: bool,
) -> Result<Vec<String>> {
    tx.execute(
        "UPDATE turns SET work=json_remove(work,'$.timed_work_request')
         WHERE thread_id=?1 AND finished=0 AND json_type(work,'$.timed_work_request') IS NOT NULL
         AND (?2 IS NULL OR EXISTS (SELECT 1 FROM json_each(work,'$.timed_work_request')
             WHERE type='object' AND json_extract(value,'$.id')=?2))",
        params![thread, todo],
    )?;
    let origin = tx.query_row(
        "SELECT origin FROM timed_work WHERE thread_id=?1 AND reported_cursor IS NULL AND released=0
         AND (?2 IS NULL OR EXISTS(SELECT 1 FROM timed_stages s WHERE s.thread_id=?1
              AND s.origin=timed_work.origin AND s.todo_id=?2))",
        params![thread, todo], |r| r.get::<_,i64>(0),
    ).optional()?;
    // A direct stop addresses the current grant first. A mode or TODO
    // change also invalidates any reservation affected by that change.
    if origin.is_none() || !cancel_running {
        reservations::revoke(tx, thread, todo)?;
    }
    continuation::revoke_pending(tx, thread, todo)?;
    match origin {
        Some(origin) => stop_origin(tx, thread, origin, reason, cancel_running),
        None => Ok(Vec::new()),
    }
}

// A late result for an older job must never invalidate a later request,
// even when both requests use the same partial TODO.
pub(crate) fn stop_origin(
    tx: &Transaction<'_>, thread: &str, origin: i64, reason: &str, cancel_running: bool,
) -> Result<Vec<String>> {
    if tx.execute(
        "UPDATE timed_work SET stopped=coalesce(stopped,?3)
         WHERE thread_id=?1 AND origin=?2 AND released=0 AND reported_cursor IS NULL AND report IS NULL",
        params![thread, origin, reason],
    )? == 0 {
        return Ok(Vec::new());
    }
    retire_queued(tx, thread, origin, reason)?;
    let jobs = tx
        .prepare(
            "UPDATE worker_jobs SET cancelled=1 WHERE thread_id=?1 AND origin=?2 AND outcome IS NULL
         AND (?3 OR (json_extract(remote,'$.started') IS NOT 1
             AND json_extract(remote,'$.overview.queued') IS NOT 0
             AND json_extract(remote,'$.integration') IS NULL
             AND NOT EXISTS(SELECT 1 FROM worker_prompts p WHERE p.job_id=worker_jobs.id AND NOT p.closed)))
         AND id IN (SELECT job_id FROM timed_stages WHERE thread_id=?1 AND origin=?2) RETURNING id",
        )?
        .query_map(params![thread, origin, cancel_running], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    orchestration::refresh(tx, thread)?;
    Ok(jobs)
}

// The host enforces its own exclusive start deadline. A lost receipt or
// delayed Running event is not proof that the host hasn't started the job.
fn retire_queued(tx: &Transaction<'_>, thread: &str, origin: i64, reason: &str) -> Result<()> {
    let cancelled = tx
        .prepare(
            "UPDATE worker_jobs SET cancelled=1, outcome='cancelled', remote=json_object('cancellation_reason',?3)
         WHERE thread_id=?1 AND origin=?2 AND outcome IS NULL
         AND (remote IS NULL OR json_extract(remote,'$.dependency_state') IS NOT NULL
              OR (json_extract(remote,'$.input.start_before_ms') IS NOT NULL AND json_extract(remote,'$.job') IS NULL))
         AND id IN (SELECT job_id FROM timed_stages WHERE thread_id=?1 AND origin=?2 AND NOT attempted)
         RETURNING id,workspace",
        )?
        .query_map(params![thread, origin, reason], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (job, workspace) in cancelled {
        todos::finish_worker_links(tx, &job, false, &format!("{job}: {reason}"))?;
        let prompts = tx.prepare("UPDATE worker_prompts SET closed=1
            WHERE job_id=?1 AND NOT closed AND id LIKE 'directory-%' RETURNING id")?
            .query_map([&job], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for prompt_id in prompts {
            append_worker(tx, thread, &job, &EventBody::PromptClosed { prompt_id })?;
        }
        append_worker(
            tx,
            thread,
            &job,
            &EventBody::WorkerStatus {
                job_id: job.clone(),
                workspace,
                status: "cancelled".into(),
                title: None,
                model: None,
            },
        )?;
    }
    Ok(())
}

fn stages(conn: &Connection, thread: &str, origin: i64) -> Result<Vec<Value>> {
    Ok(conn
        .prepare_cached(&format!(
            "WITH appended AS MATERIALIZED (
                SELECT a.cursor,json_extract(t.value,'$.id') AS todo_id
                FROM timed_appends a,json_each(a.targets) t
                WHERE a.thread_id=?1 AND a.origin=?2 AND a.state='used'
             )
             SELECT s.todo_id, job.id, {JOB_STATE}, json_extract(job.remote,'$.integration.status'),
            json_extract(job.remote,'$.reported_outcome'), json_extract(job.spec,'$.refs') IS NOT NULL,
            json_extract(job.remote,'$.job') IS NOT NULL, s.attempted,
            json_extract(job.remote,'$.integration.tests'),
            job.cancelled OR json_extract(job.remote,'$.integration_retry') IS 1
                OR EXISTS(SELECT 1 FROM worker_prompts p WHERE p.job_id=job.id AND NOT p.closed),
            json_extract(job.spec,'$.working_directory') IS NULL OR
                (json_extract(job.remote,'$.integration.promoted_commit') IS NOT NULL
                 AND json_extract(job.remote,'$.integration.promoted_commit') IS json_extract(job.remote,'$.integration.tested_commit')),
            appended.cursor,
            s.attempted AND job.outcome IS NULL AND NOT job.cancelled AND w.stopped IS NULL
              AND w.report IS NULL AND NOT w.released AND json_extract(job.remote,'$.timed_command_started') IS NOT 1
              AND coalesce(json_extract(job.remote,'$.confirmed_start_before_ms'),
                           json_extract(job.remote,'$.input.start_before_ms')) < w.deadline_ms
         FROM timed_stages s JOIN worker_jobs job ON job.id=s.job_id AND job.thread_id=s.thread_id AND job.origin=s.origin
         JOIN timed_work w ON w.thread_id=s.thread_id AND w.origin=s.origin
         LEFT JOIN appended ON appended.todo_id=s.todo_id
         LEFT JOIN worker_job_drafts draft ON draft.job_id=job.id
         WHERE s.thread_id=?1 AND s.origin=?2 ORDER BY job.rowid"
        ))?
        .query_map(params![thread, origin], |r| {
            Ok(json!({"todo_id":r.get::<_,i64>(0)?, "job_id":r.get::<_,String>(1)?,
            "state":r.get::<_,String>(2)?, "integration":r.get::<_,Option<String>>(3)?,
            "outcome":r.get::<_,Option<String>>(4)?, "partial":r.get::<_,bool>(5)?,
            "submitted":r.get::<_,bool>(6)?, "attempted":r.get::<_,bool>(7)?,
            "tests":r.get::<_,Option<String>>(8)?, "blocked":r.get::<_,bool>(9)?,
            "promotion_verified":r.get::<_,bool>(10)?, "appended_by":r.get::<_,Option<i64>>(11)?,
            "host_extension_pending":r.get::<_,Option<bool>>(12)?.unwrap_or(false)}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(super) fn verified_parent(conn: &Connection, thread: &str, job: &str) -> Result<bool> {
    let origin = conn.query_row("SELECT origin FROM timed_stages WHERE thread_id=?1 AND job_id=?2",
        params![thread,job], |r| r.get::<_,i64>(0)).optional()?;
    let Some(origin) = origin else { return Ok(true) };
    Ok(stages(conn, thread, origin)?.iter().any(|s| s["job_id"] == job && successful(s)))
}

pub(super) fn release_for_job(tx: &Transaction<'_>, thread: &str, job: &str) -> Result<()> {
    if let Some(origin) = tx.query_row("SELECT origin FROM timed_stages WHERE thread_id=?1 AND job_id=?2",
        params![thread,job], |r| r.get::<_,i64>(0)).optional()? {
        release_if_done(tx, thread, origin)?;
    }
    Ok(())
}

pub(super) fn release_if_done(tx: &Transaction<'_>, thread: &str, origin: i64) -> Result<()> {
    let count = tx.query_row(
        "SELECT coalesce(json_array_length(route,'$.targets') +
            (SELECT coalesce(sum(json_array_length(a.targets)),0) FROM timed_appends a
             WHERE a.thread_id=?1 AND a.origin=?2 AND a.state='used'),
            (SELECT count(*) FROM timed_stages WHERE thread_id=?1 AND origin=?2))
         FROM timed_work WHERE thread_id=?1 AND origin=?2 AND released=0
         AND NOT EXISTS(SELECT 1 FROM timed_appends WHERE thread_id=?1 AND origin=?2 AND state='pending')
         AND reported_cursor IS NULL AND ((stopped IS NULL AND report IS NULL)
              OR (stopped='期限に到達' AND report IS NOT NULL))",
        params![thread, origin], |r| r.get::<_,i64>(0),
    ).optional()?;
    if let Some(count) = count {
        let rows = stages(tx, thread, origin)?;
        if !rows.is_empty() && i64::try_from(rows.len())? == count && rows.iter().all(successful) {
            tx.execute("UPDATE timed_work SET released=1,stopped=NULL WHERE thread_id=?1 AND origin=?2",
                params![thread,origin])?;
        }
    }
    Ok(())
}

pub(crate) fn snapshot(conn: &Connection, thread: &str, now: i64) -> Result<Option<Value>> {
    let origin = conn.prepare_cached(
        "SELECT origin FROM timed_work WHERE thread_id=?1 AND reported_cursor IS NULL
         ORDER BY released, deadline_ms, origin LIMIT 1",
    )?.query_row([thread], |r| r.get::<_,i64>(0)).optional()?;
    let mut status = match origin {
        Some(origin) => origin_snapshot(conn, thread, origin, now)?,
        None => None,
    };
    let waiting = reservations::waiting(conn, thread)?;
    if let Some(waiting) = waiting {
        if status.as_ref().is_none_or(|s| s["released"] == true) {
            status = Some(waiting);
        } else if let Some(status) = &mut status {
            status["waiting"] = waiting;
        }
    }
    if let Some(status) = &mut status {
        add_reports(conn, thread, now, status)?;
    }
    Ok(status)
}

fn add_reports(conn: &Connection, thread: &str, now: i64, status: &mut Value) -> Result<()> {
    let reports = conn.prepare_cached(
        "SELECT origin,deadline_ms,report IS NOT NULL,released AND stopped IS NOT NULL FROM timed_work
         WHERE thread_id=?1 AND reported_cursor IS NULL AND (released OR report IS NOT NULL)
         ORDER BY deadline_ms,origin",
    )?.query_map([thread], |r| {
        let deadline = r.get::<_,i64>(1)?;
        Ok(json!({"origin":r.get::<_,i64>(0)?, "deadline_ms":deadline,
            "remaining_ms":deadline.saturating_sub(now).max(0), "frozen":r.get::<_,bool>(2)?,
            "cancelled":r.get::<_,bool>(3)?}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    status["queued_reports"] = json!(reports);
    Ok(())
}

fn origin_snapshot(conn: &Connection, thread: &str, origin: i64, now: i64) -> Result<Option<Value>> {
    let Some((deadline, stopped, reporting, released)) = conn.prepare_cached(
        "SELECT deadline_ms, stopped, report IS NOT NULL, released FROM timed_work
         WHERE thread_id=?1 AND origin=?2 AND reported_cursor IS NULL",
    )?.query_row(params![thread,origin], |r| {
        Ok((r.get::<_,i64>(0)?, r.get::<_,Option<String>>(1)?, r.get::<_,bool>(2)?, r.get::<_,bool>(3)?))
    }).optional()? else { return Ok(None) };
    let stages = stages(conn, thread, origin)?;
    let active = !released && !reporting && stopped.is_none() && now < deadline;
    let append_pending = active && conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM timed_appends WHERE thread_id=?1 AND origin=?2 AND state='pending')",
        params![thread,origin], |r| r.get::<_,bool>(0),
    )?;
    let pending = stages.iter().filter(|s| !successful(s)).collect::<Vec<_>>();
    let next = pending.first().filter(|s| {
        !released && !reporting && stopped.is_none()
            && now < deadline
            && s["state"] == "queued"
            && s["submitted"] == false
            && s["attempted"] == false
    });
    let reason = if let Some(reason) = stopped.as_ref() {
        reason.clone()
    } else if let Some(s) = pending.first() {
        let state = label(s);
        format!("#{} {state}", s["todo_id"])
    } else if append_pending {
        "先行段階を確認済み、追加の登録待ち".into()
    } else {
        "全段階の結果を受領、次の作業なし".into()
    };
    let (extended, count) = extension::totals(conn, thread, origin)?;
    Ok(Some(json!({"origin":origin,"deadline_ms":deadline,
        "original_deadline_ms":deadline - extended * 60_000,
        "extended_minutes":extended, "extension_count":count,
        "remaining_ms":deadline.saturating_sub(now).max(0),
        "pending_todo_ids":pending.iter().map(|s| &s["todo_id"]).collect::<Vec<_>>(),
        "next_runnable":next.map(|s| &s["job_id"]), "reason":reason, "stopped":stopped.is_some(),
        "active":active, "append_pending":append_pending,
        "remaining_stage_slots":if active { continuation::MAX_STAGES.saturating_sub(stages.len()) } else { 0 },
        "released":released, "cancelled":released && stopped.is_some(), "report_pending":reporting,"stages":stages})))
}

fn successful(stage: &Value) -> bool {
    stage["state"] == "completed"
        && matches!(stage["outcome"].as_str(), Some("succeeded" | "no_change"))
        && stage["blocked"] == false
        && (matches!(stage["integration"].as_str(), None | Some("not_applicable"))
            || (stage["integration"] == "integrated" && stage["tests"] == "passed"
                && stage["promotion_verified"] == true))
}

fn label(stage: &Value) -> &'static str {
    match stage["state"].as_str() {
        Some("approval") => "承認待ち",
        Some("question") => "回答待ち",
        Some("waiting_dependency") => "先行作業待ち",
        Some("dependency_held") => "先行作業の問題で保留",
        _ if stage["integration"] == "stopped" => "統合停止",
        _ if stage["integration"] == "not_started" => "統合未開始",
        _ if stage["integration"] == "pending" => "統合待ち",
        _ if stage["integration"] == "integrated" && !successful(stage) => "統合のテスト結果または完了を確認中",
        Some("queued" | "running") if stage["host_extension_pending"] == true => "ホストの延長確認待ち（確認までは変更前の開始期限）",
        Some("queued") if stage["submitted"] == true => "ホスト開始待ち",
        Some("queued") if stage["attempted"] == true => "ホストの受理を確認中",
        Some("queued") => "開始待ち",
        Some("running") => "実行中",
        Some("cancelled" | "cancelling") => "停止",
        _ if successful(stage) && stage["partial"] == true && stage["integration"] == "integrated" =>
            "部分作業を統合済み（TODO は未完了）",
        _ if successful(stage) && stage["partial"] == true => "部分作業の結果を受領（TODO は未完了）",
        _ if successful(stage) && stage["outcome"] == "no_change" => "変更不要の報告を受領",
        _ if successful(stage) && stage["integration"] == "integrated" => "成功報告を受領、統合済み",
        _ if successful(stage) => "成功報告を受領",
        Some("failed") => "失敗",
        _ => "結果未確認または中断",
    }
}

pub(crate) fn render(status: &Value, final_report: bool) -> String {
    let heading = if final_report { "時間指定作業の最終報告" } else { "時間指定作業" };
    let seconds = status["remaining_ms"].as_i64().unwrap_or_default().saturating_add(999) / 1000;
    let mut text = if status["cancelled"] == true {
        format!("{heading}（依頼 {}）\n停止した時間枠を取り消して解放済み。残り時間は使わない。\n{}",
            status["origin"], status["reason"].as_str().unwrap_or_default())
    } else if !final_report && status["released"] == true {
        "実行中の時間指定作業はない。全段階が成功したので、次の依頼を受け付けられる。".into()
    } else if status["reserved"] == true && status["after_job_id"].is_null() {
        format!("時間指定作業は未開始。{} 分の許可を保存中。", status["minutes"])
    } else if status["after_job_id"].is_string() {
        format!("時間指定作業は先行ジョブ {} の成功待ち。時間の計測はまだ始まっていない。",
            status["after_job_id"].as_str().unwrap_or_default())
    } else {
        format!("{heading}（依頼 {}・残り {} 分 {} 秒）\n{}",
            status["origin"], seconds / 60, seconds % 60, status["reason"].as_str().unwrap_or_default())
    };
    if status["extended_minutes"].as_i64().unwrap_or(0) > 0 {
        text.push_str(&format!("\n依頼 {} は計 {} 分延長済み（{} 回）。",
            status["origin"], status["extended_minutes"], status["extension_count"]));
    }
    for stage in status["stages"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "\n- #{} {}{} ({})",
            stage["todo_id"],
            if stage["appended_by"].is_number() { "追加・" } else { "" },
            label(stage),
            stage["job_id"].as_str().unwrap_or_default()
        ));
    }
    if final_report {
        text.push_str("\n期限に到達したため、未着手の段階は開始しない。実行中の結果は別途届く。");
    } else {
        if status["active"] == true && status["stages"].as_array().is_some_and(|s| s.iter().any(|v| v["appended_by"].is_number())) {
            text.push_str(&format!("\n期限まで、確認できた順に後続へ進む。追加可能な段階数の上限はあと {} 件。", status["remaining_stage_slots"]));
        }
        if status["cancelled"] == true {
            text.push_str("\n新しい時間指定の依頼を受け付けられる。");
        } else if status["stopped"] == true {
            text.push_str("\n停止中。作業と確認が終了した後に「停止中の時間枠を取り消して」で枠を解放できる。");
        }
        if let Some(waiting) = status["waiting"]["after_job_id"].as_str() {
            text.push_str(&format!("\n次の依頼は {waiting} の成功待ち。"));
        }
        for report in status["queued_reports"].as_array().into_iter().flatten() {
            let minutes = report["remaining_ms"].as_i64().unwrap_or_default().saturating_add(59_999) / 60_000;
            let when = if minutes == 0 { "配信待ち".into() } else { format!("あと約 {minutes} 分") };
            text.push_str(&format!("\n報告待ち（依頼 {}・{when}）", report["origin"]));
        }
        text.push_str("\n各依頼の期限に、この会話に一度ずつ報告する。");
    }
    text
}

// Freeze the report independently of desk availability. Delivery is one
// completed local turn, committed with its cursor. It never asks a model to
// repeat the report or opens an authorization-bearing user turn.
pub(crate) fn deliver(tx: &Transaction<'_>, thread: &str) -> Result<bool> {
    let ready = tx.prepare_cached(
        "SELECT w.origin,w.report,
                (SELECT s.job_id FROM timed_stages s WHERE s.thread_id=w.thread_id AND s.origin=w.origin
                 ORDER BY s.rowid LIMIT 1)
         FROM timed_work w WHERE w.thread_id=?1 AND w.report IS NOT NULL AND w.reported_cursor IS NULL
         ORDER BY w.deadline_ms,w.origin",
    )?.query_map([thread], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if ready.is_empty() || store::desk_busy(tx, thread)? {
        return Ok(false);
    }
    for (origin, report, job) in ready {
        let sent = super::post_report(tx, thread, job, "timed_work_report",
            &format!("worker:timed-work-{origin}"), report)?;
        tx.execute(
            "UPDATE timed_work SET reported_cursor=?3 WHERE thread_id=?1 AND origin=?2",
            params![thread, origin, sent],
        )?;
    }
    Ok(true)
}

impl Store {
    #[cfg(test)]
    pub(crate) fn tick_timed_work(&self, now: i64) -> Result<bool> {
        self.tick_reports(now, &Default::default())
    }

    pub(crate) fn tick_reports(&self, now: i64, usage: &crate::rate_limits::Usage) -> Result<bool> {
        // A colliding final report has first claim on the same evidence.
        let finals = self.tick_deadlines(now, usage)?;
        Ok(self.tick_hourly_reports(now, usage)? || finals)
    }

    fn tick_deadlines(&self, now: i64, usage: &crate::rate_limits::Usage) -> Result<bool> {
        // The service already has a periodic clock. A busy desk with a frozen
        // report does not trigger writes or wake itself.
        let due = self.read(|conn| Ok(conn.prepare_cached(
            "SELECT thread_id,origin FROM timed_work WHERE deadline_ms<=?1 AND reported_cursor IS NULL
             AND (report IS NULL OR (NOT EXISTS(SELECT 1 FROM turns t WHERE t.thread_id=timed_work.thread_id AND NOT t.finished)
             AND NOT EXISTS(SELECT 1 FROM desk_compactions c WHERE c.thread_id=timed_work.thread_id AND c.state='running')))"
        )?.query_map([now], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?))?;
        let mut changed = self.advance_timed_reservations(now)?;
        if due.is_empty() {
            return Ok(changed);
        }
        self.write(|tx| {
            let mut threads = std::collections::BTreeSet::new();
            for (thread, origin) in due {
                let Some(status) = origin_snapshot(tx, &thread, origin, now)? else { continue };
                if status["deadline_ms"].as_i64().is_none_or(|d| d > now) {
                    continue;
                }
                if status["report_pending"] == false {
                    let mut report = render(&status, true);
                    if let Some(hourly) = hourly_report::deadline(tx, &thread, origin, now, usage)? {
                        report.push_str("\n\n");
                        report.push_str(&hourly);
                    }
                    if status["released"] == false {
                        retire_queued(tx, &thread, origin, "期限に到達")?;
                    }
                    tx.execute(
                        "UPDATE timed_work SET report=?3,
                         stopped=CASE WHEN released THEN stopped ELSE coalesce(stopped,'期限に到達') END
                         WHERE thread_id=?1 AND origin=?2 AND reported_cursor IS NULL AND report IS NULL",
                        params![thread, origin, report],
                    )?;
                    if status["released"] == false {
                        orchestration::refresh(tx, &thread)?;
                    }
                    changed = true;
                }
                threads.insert(thread);
            }
            for thread in threads {
                changed |= deliver(tx, &thread)?;
            }
            Ok(changed)
        })
    }
}
