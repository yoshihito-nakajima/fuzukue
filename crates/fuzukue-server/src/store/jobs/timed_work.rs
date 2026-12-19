//! Explicit, finite chat grants. Only the original direct post can create the
//! grant. Jobs and their edges exist before the first worker can run. Neither
//! notifications nor the deadline need a model to decide what to do next.
use super::*;
use crate::settings::{ProjectTest, Toryo};
use crate::store::{self, PermissionMode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS timed_work (
            thread_id TEXT NOT NULL, origin INTEGER NOT NULL,
            deadline_ms INTEGER NOT NULL, route TEXT NOT NULL, stopped TEXT,
            report TEXT, reported_cursor INTEGER,
            PRIMARY KEY(thread_id, origin),
            FOREIGN KEY(thread_id, origin) REFERENCES turns(thread_id, cursor)
         );
         CREATE UNIQUE INDEX IF NOT EXISTS timed_work_open ON timed_work(thread_id)
            WHERE reported_cursor IS NULL;
         CREATE INDEX IF NOT EXISTS timed_work_due ON timed_work(deadline_ms)
            WHERE reported_cursor IS NULL;
         CREATE TABLE IF NOT EXISTS timed_stages (
            job_id TEXT PRIMARY KEY REFERENCES worker_jobs(id),
            thread_id TEXT NOT NULL, origin INTEGER NOT NULL, todo_id INTEGER NOT NULL,
            attempted INTEGER NOT NULL DEFAULT 0,
            UNIQUE(thread_id, origin, todo_id),
            FOREIGN KEY(thread_id, origin) REFERENCES timed_work(thread_id, origin)
         );",
    )?;
    Ok(())
}

pub(crate) fn is_start(text: &str) -> bool {
    text.split_whitespace().next() == Some("/timed-work")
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
    directory: Option<DirectoryGrant>,
}

pub(crate) fn requested_workspace(text: &str) -> Result<Option<String>> {
    Ok(parse(text)?.directory.and_then(|grant| grant.workspace))
}

fn parse(text: &str) -> Result<Request> {
    ensure!(!text.contains(['\n', '\r']), USAGE);
    let (command, directory) = if let Some((command, suffix)) = text.split_once(" -- ") {
        let grant: DirectoryGrant = serde_json::from_str(suffix).context(DIRECTORY_USAGE)?;
        ensure!(fuzukue_server_protocol::is_environment_path(&grant.working_directory)
            && grant.working_directory.len() <= 4096
            && !grant.working_directory.chars().any(char::is_control), DIRECTORY_USAGE);
        ensure!(grant.workspace.as_ref().is_none_or(|name| !name.trim().is_empty()), DIRECTORY_USAGE);
        crate::jobs::tools::check_test(&grant.test()).with_context(|| DIRECTORY_USAGE)?;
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
    let mut ids = Vec::new();
    for word in words {
        let partial = word.starts_with("ref:");
        let id = number(word.strip_prefix("ref:").unwrap_or(word).strip_prefix('#').context(USAGE)?)?;
        ensure!(id > 0 && ids.len() < 16 && !ids.iter().any(|&(other, _)| id == other), USAGE);
        ids.push((id, partial));
    }
    ensure!(!ids.is_empty(), USAGE);
    Ok(Request { duration: minutes * 60_000, ids, directory })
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
    let grant = match parse(text).and_then(|request| targets(tx, thread, &request.ids)) {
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
        "writable":route.writable, "network":route.allow_network, "test":route.test})
}

fn directory_route_scope(route: &Toryo, grant: &DirectoryGrant) -> Value {
    json!({"workspace":route.name(), "host":route.host, "writable":route.writable,
        "network":route.allow_network, "directory":grant,
        "connection":route.connection, "distro":route.distro, "user":route.user,
        "bridge":route.bridge, "socket":route.socket, "protected_paths":route.protected_paths})
}

fn matches_scope(scope: &Value, expected: Value) -> bool {
    expected.as_object().unwrap().iter()
        .all(|(key, value)| scope.get(key) == Some(value))
}

fn binding(conn: &Connection, job: &WorkerJob) -> Result<Option<Value>> {
    let scope: Option<String> = conn.query_row(
        "SELECT w.route FROM timed_stages s JOIN timed_work w USING(thread_id,origin) WHERE s.job_id=?1",
        [&job.id], |row| row.get(0),
    ).optional()?;
    Ok(scope.as_deref().map(serde_json::from_str).transpose()?)
}

fn submission_key(job: &WorkerJob) -> String {
    format!("$.submissions.\"{}\"", job.id)
}

fn submission_digest(submission: &Value) -> String {
    format!("{:x}", Sha256::digest(submission.to_string()))
}

pub(super) fn stop_job(tx: &Transaction<'_>, thread: &str, job: &str, reason: &str) -> Result<()> {
    if let Some(todo) = tx
        .prepare_cached(
            "SELECT s.todo_id FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
         WHERE s.thread_id=?1 AND s.job_id=?2 AND w.reported_cursor IS NULL",
        )?
        .query_row(params![thread, job], |r| r.get::<_, i64>(0))
        .optional()?
    {
        stop(tx, thread, Some(todo), &format!("#{todo} {reason}"), false)?;
    }
    Ok(())
}

pub(super) fn expired(conn: &Connection, id: &str, now: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
         WHERE s.job_id=?1 AND (w.deadline_ms<=?2 OR w.stopped IS NOT NULL OR w.report IS NOT NULL))",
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

    pub(crate) fn checkpoint_timed_directory(&self, job: &WorkerJob, checkpoint: &str) -> Result<bool> {
        self.write(|tx| Ok(tx.execute(
            "UPDATE worker_jobs SET remote=?2 WHERE id=?1 AND remote IS NULL AND outcome IS NULL AND NOT cancelled
             AND EXISTS(SELECT 1 FROM timed_stages s JOIN timed_work w USING(thread_id,origin)
               WHERE s.job_id=?1 AND NOT s.attempted AND w.stopped IS NULL AND w.report IS NULL
               AND w.deadline_ms>?3)",
            params![job.id, checkpoint, crate::jobs::overview::now_ms()],
        )? == 1))
    }

    // The remote input has already been checkpointed. Once this bit commits,
    // recovery can only reconcile the pinned request, never submit it again.
    pub(crate) fn claim_timed_submission(&self, job: &WorkerJob, deadline: i64) -> Result<bool> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE timed_stages AS stage SET attempted=1 WHERE job_id=?1 AND NOT attempted
             AND EXISTS(SELECT 1 FROM timed_work w JOIN worker_jobs j USING(thread_id,origin)
               WHERE j.id=stage.job_id AND j.outcome IS NULL AND NOT j.cancelled
               AND w.deadline_ms=?2 AND w.deadline_ms>?3 AND w.stopped IS NULL AND w.report IS NULL
               AND json_extract(j.remote,'$.input.start_before_ms')=w.deadline_ms)",
                params![job.id, deadline, crate::jobs::overview::now_ms()],
            )? == 1)
        })
    }

    pub(crate) fn claim_timed_directory_submission(
        &self, job: &WorkerJob, deadline: i64, checkpoint: &str, submission: &Value,
    ) -> Result<bool> {
        self.write(|tx| {
            if tx.execute(
                "UPDATE timed_stages AS s SET attempted=1 WHERE s.job_id=?1 AND NOT s.attempted
                 AND EXISTS(SELECT 1 FROM timed_work w JOIN worker_jobs j USING(thread_id,origin)
                   WHERE j.id=s.job_id AND j.outcome IS NULL AND NOT j.cancelled
                   AND w.deadline_ms=?2 AND w.deadline_ms>?3 AND w.stopped IS NULL AND w.report IS NULL
                   AND j.remote=?4 AND j.spec=?5
                   AND json_extract(w.route,'$.selected_workspace')=json_extract(j.remote,'$.input.workspace')
                   AND json_extract(j.remote,'$.input.start_before_ms')=w.deadline_ms)",
                params![job.id, deadline, crate::jobs::overview::now_ms(), checkpoint, job.spec],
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
                 WHERE s.job_id=?1 AND s.attempted",
                params![job.id, submission_key(job)], |row| row.get(0),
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
            let Some(grant) = parse(&text)?.directory else { return Ok(None); };
            ensure!(matches_scope(&scope, directory_route_scope(route, &grant)), "The original timed directory environment changed");
            let test = grant.test();
            Ok(Some((grant.working_directory, test,
                scope["selected_workspace"].as_str().context("Missing selected timed directory")?.into())))
        })
    }

    pub(crate) fn note_timed_recovery_blocker(&self, job: &WorkerJob, reason: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE timed_work SET stopped=coalesce(stopped,?3)
                WHERE thread_id=?1 AND origin=?2 AND report IS NULL",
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
                   w.stopped IS NULL AND w.report IS NULL AND t.cancel_cursor IS NULL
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
                .query_row([&job.id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?,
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
            let directory = parse(&text)?.directory;
            if let Some(targets) = scope["targets"].as_array() {
                let item = targets.iter().find(|item| item["id"] == todo).context("The timed TODO changed")?;
                ensure!(spec == stage_spec(item, directory.as_ref(), parent.as_deref())?,
                    "The timed stage's TODO, dependency, directory or test changed");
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
            "SELECT t.request_id FROM timed_stages s LEFT JOIN turns t
         ON t.thread_id=s.thread_id AND NOT t.finished AND t.cancel_cursor IS NULL
         WHERE s.thread_id=?1 AND s.job_id=?2",
        )?
        .query_row(params![thread, job], |r| r.get::<_, Option<String>>(0))
        .optional()?;
    if let Some(request) = request {
        ensure!(
            request.as_deref().is_some_and(crate::service::valid_request_id),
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
    } else {
        ensure!(!is_start(&turn.text), "Use start_timed_work for a direct timed request");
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
            let mut binding = route_scope(route);
            if let Some(directory) = &request.directory {
                ensure!(directory.workspace.as_deref().is_none_or(|name| name == route.name()),
                    "指定した環境と作業先が一致しない");
                ensure!(route.writable, "書き込み可能な作業環境が必要。{DIRECTORY_USAGE}");
                binding = directory_route_scope(route, directory);
                binding["submissions"] = json!({});
                binding["receipts"] = json!({});
            } else {
                ensure!(!route.project_workspace.is_empty(), "既定のプロジェクトが必要。{DIRECTORY_USAGE}");
            }
            let deadline = started.checked_add(request.duration).context(USAGE)?;
            ensure!(started <= now && now < deadline, "開始できる時間を過ぎた");
            if !is_origin(tx, thread, origin)? {
                let scope: Value = serde_json::from_str(&grant)?;
                if let Some(error) = scope["error"].as_str() {
                    anyhow::bail!("{error}");
                }
                ensure!(scope == targets(tx, thread, &request.ids)?, "依頼後に TODO が変更された");
                binding["targets"] = scope.clone();
                ensure!(!tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM timed_work WHERE thread_id=?1 AND reported_cursor IS NULL)
                     OR EXISTS(SELECT 1 FROM worker_jobs j JOIN worker_prompts p ON p.job_id=j.id
                               WHERE j.thread_id=?1 AND NOT p.closed)
                     OR EXISTS(SELECT 1 FROM worker_jobs WHERE thread_id=?1 AND origin=?2)",
                    params![thread, origin], |r| r.get::<_,bool>(0))?,
                    "この会話には時間指定作業、未回答の確認、または同じターンのジョブがある");
                tx.execute("INSERT INTO timed_work(thread_id,origin,deadline_ms,route) VALUES(?1,?2,?3,?4)",
                    params![thread,origin,deadline,binding.to_string()])?;
                let mut previous = None;
                for item in scope.as_array().context(USAGE)? {
                    let id = item["id"].as_i64().context(USAGE)?;
                    // Reserve refs as strictly as closes, including drafts.
                    todos::check_ready_to_close(tx, thread, &json!({"closes":[id]}), true)?;
                    ensure!(!tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM todo_worker_jobs l JOIN worker_jobs j ON j.id=l.job_id
                         WHERE l.todo_id=?1 AND l.eligible AND json_extract(j.remote,'$.integration.status')
                         IN ('pending','stopped','not_started'))", [id], |r| r.get::<_,bool>(0))?,
                        "#{id} の統合が未解決");
                    let spec = stage_spec(item, request.directory.as_ref(), previous.as_deref())?;
                    let (job, created) = delegate_tx(tx, thread, route.name(), &spec, limit, true, None)?;
                    ensure!(created, "ジョブが重複している");
                    tx.execute("INSERT INTO timed_stages(job_id,thread_id,origin,todo_id) VALUES(?1,?2,?3,?4)",
                        params![job,thread,origin,id])?;
                    previous = Some(job);
                }
            }
            snapshot(tx, thread, now)?.context("時間指定作業は報告済み")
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
    let Some(origin) = tx
        .query_row(
            "UPDATE timed_work SET stopped=coalesce(stopped, ?3)
         WHERE thread_id=?1 AND reported_cursor IS NULL AND report IS NULL
         AND (?2 IS NULL OR EXISTS(SELECT 1 FROM timed_stages s WHERE s.thread_id=?1
              AND s.origin=timed_work.origin AND s.todo_id=?2)) RETURNING origin",
            params![thread, todo, reason],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(Vec::new());
    };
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

pub(crate) fn snapshot(conn: &Connection, thread: &str, now: i64) -> Result<Option<Value>> {
    let Some((origin, deadline, stopped, reporting)) = conn
        .prepare_cached(
            "SELECT origin, deadline_ms, stopped, report IS NOT NULL FROM timed_work
         WHERE thread_id=?1 AND reported_cursor IS NULL",
        )?
        .query_row([thread], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, bool>(3)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let stages = conn
        .prepare_cached(&format!(
            "SELECT s.todo_id, job.id, {JOB_STATE}, json_extract(job.remote,'$.integration.status'),
            json_extract(job.remote,'$.reported_outcome'), json_extract(job.spec,'$.refs') IS NOT NULL,
            json_extract(job.remote,'$.job') IS NOT NULL, s.attempted
         FROM timed_stages s JOIN worker_jobs job ON job.id=s.job_id
         LEFT JOIN worker_job_drafts draft ON draft.job_id=job.id
         WHERE s.thread_id=?1 AND s.origin=?2 ORDER BY job.rowid"
        ))?
        .query_map(params![thread, origin], |r| {
            Ok(json!({"todo_id":r.get::<_,i64>(0)?, "job_id":r.get::<_,String>(1)?,
            "state":r.get::<_,String>(2)?, "integration":r.get::<_,Option<String>>(3)?,
            "outcome":r.get::<_,Option<String>>(4)?, "partial":r.get::<_,bool>(5)?,
            "submitted":r.get::<_,bool>(6)?, "attempted":r.get::<_,bool>(7)?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let pending = stages.iter().filter(|s| !successful(s)).collect::<Vec<_>>();
    let next = pending.first().filter(|s| {
        stopped.is_none()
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
    } else {
        "全段階の結果を受領、次の作業なし".into()
    };
    Ok(Some(json!({"origin":origin,"deadline_ms":deadline,
        "remaining_ms":deadline.saturating_sub(now).max(0),
        "pending_todo_ids":pending.iter().map(|s| &s["todo_id"]).collect::<Vec<_>>(),
        "next_runnable":next.map(|s| &s["job_id"]), "reason":reason, "stopped":stopped.is_some(),
        "report_pending":reporting,"stages":stages})))
}

fn successful(stage: &Value) -> bool {
    stage["state"] == "completed"
        && matches!(stage["outcome"].as_str(), Some("succeeded" | "no_change"))
        && matches!(stage["integration"].as_str(), None | Some("integrated" | "not_applicable"))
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
    let seconds = (status["remaining_ms"].as_i64().unwrap_or_default() + 999) / 1000;
    let mut text = format!(
        "{heading}（残り {} 分 {} 秒）\n{}",
        seconds / 60,
        seconds % 60,
        status["reason"].as_str().unwrap_or_default()
    );
    for stage in status["stages"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "\n- #{} {} ({})",
            stage["todo_id"],
            label(stage),
            stage["job_id"].as_str().unwrap_or_default()
        ));
    }
    if final_report {
        text.push_str("\n期限に到達したため、未着手の段階は開始しない。実行中の結果は別途届く。");
    } else {
        if status["next_runnable"].is_null() {
            text.push_str("\n現在、新たに開始できる段階はない。");
        }
        text.push_str("\n期限の報告はこの会話に一度だけ届く。");
    }
    text
}

// Freeze the report independently of desk availability. Delivery is one
// completed local turn, committed with its cursor. It never asks a model to
// repeat the report or opens an authorization-bearing user turn.
pub(crate) fn deliver(tx: &Transaction<'_>, thread: &str) -> Result<bool> {
    let Some((origin, report, job)) = tx
        .prepare_cached(
            "SELECT w.origin,w.report,s.job_id FROM timed_work w JOIN timed_stages s USING(thread_id,origin)
         WHERE w.thread_id=?1 AND w.report IS NOT NULL AND w.reported_cursor IS NULL LIMIT 1",
        )?
        .query_row([thread], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
        .optional()?
    else {
        return Ok(false);
    };
    if store::desk_busy(tx, thread)? {
        return Ok(false);
    }
    let body = EventBody::WorkerEvent {
        job_id: job,
        status: "timed_work_report".into(),
        text: String::new(),
        prompt_id: None,
    };
    let cursor = append(tx, thread, &body)?;
    store::record_turn(tx, thread, cursor, &format!("worker:timed-work-{origin}"), &serde_json::to_string(&body)?)?;
    tx.execute("UPDATE turns SET finished=1 WHERE thread_id=?1 AND cursor=?2", params![thread, cursor])?;
    let sent = append(tx, thread, &EventBody::ReplyDelta { text: report, document_edit: None })?;
    append(tx, thread, &EventBody::TurnFinished { outcome: "completed".into() })?;
    tx.execute(
        "UPDATE timed_work SET reported_cursor=?3 WHERE thread_id=?1 AND origin=?2",
        params![thread, origin, sent],
    )?;
    Ok(true)
}

impl Store {
    pub(crate) fn tick_timed_work(&self, now: i64) -> Result<bool> {
        // The service already has a periodic clock. A busy desk with a frozen
        // report does not trigger writes or wake itself.
        let due = self.read(|conn| Ok(conn.prepare_cached(
            "SELECT thread_id FROM timed_work WHERE deadline_ms<=?1 AND reported_cursor IS NULL
             AND (report IS NULL OR (NOT EXISTS(SELECT 1 FROM turns t WHERE t.thread_id=timed_work.thread_id AND NOT t.finished)
             AND NOT EXISTS(SELECT 1 FROM desk_compactions c WHERE c.thread_id=timed_work.thread_id AND c.state='running')))"
        )?.query_map([now], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?))?;
        if due.is_empty() {
            return Ok(false);
        }
        self.write(|tx| {
            for thread in due {
                if let Some(status) = snapshot(tx, &thread, now)? {
                    if status["deadline_ms"].as_i64().is_some_and(|d| d <= now) && status["report_pending"] == false {
                        let report = render(&status, true);
                        retire_queued(
                            tx,
                            &thread,
                            status["origin"].as_i64().context("Missing timed origin")?,
                            "期限に到達",
                        )?;
                        tx.execute(
                            "UPDATE timed_work SET report=?2, stopped=coalesce(stopped,'期限に到達')
                             WHERE thread_id=?1 AND reported_cursor IS NULL",
                            params![thread, report],
                        )?;
                        orchestration::refresh(tx, &thread)?;
                    }
                    deliver(tx, &thread)?;
                }
            }
            Ok(true)
        })
    }
}
