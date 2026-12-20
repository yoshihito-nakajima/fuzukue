use super::{Delegate, catalog};
use crate::bridge::RemoteError;
use crate::service::Server;
use crate::store::Turn;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobId {
    job_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobDetail {
    job_id: String,
    since: Option<String>,
}

fn revision(thread: &str, value: &impl serde::Serialize) -> Result<String> {
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &(thread, value))?;
    Ok(format!("{:x}", digest.finalize())[..32].to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobList {
    #[serde(default)]
    compact: bool,
    since: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntegrationRetry {
    job_id: String,
    #[serde(default)]
    rebase: bool,
    test: Option<super::ProjectTest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    job_id: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    prompt_id: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoId { id: i64 }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoText { text: String }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoEdit { id: i64, text: String }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoState { id: i64, state: String, evidence: Option<String> }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoList {
    #[serde(default)]
    include_done: bool,
    ids: Option<Vec<i64>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoSpec { id: i64, spec: String, waiting: bool }

#[derive(Deserialize)]
pub(crate) struct CompletionNotice {
    job_id: String,
    #[serde(default)]
    completed_todo_ids: Vec<i64>,
    #[serde(default)]
    also_completed: Vec<CompletionNotice>,
}

impl CompletionNotice {
    pub(crate) fn from_turn(turn: &Turn) -> Option<Self> {
        if turn.source() != "worker_event" {
            return None;
        }
        let notice: Self = serde_json::from_str(&turn.text).ok()?;
        let has_ids = notice.reports().any(|item| !item.completed_todo_ids.is_empty());
        has_ids.then_some(notice)
    }

    fn reports(&self) -> impl Iterator<Item = &Self> {
        std::iter::once(self).chain(&self.also_completed)
    }

    pub(crate) fn rollback_job(&self, args: &Value) -> Option<&str> {
        let id = args["id"].as_i64()?;
        self.reports().find(|item| args["state"] == "todo" && item.completed_todo_ids.contains(&id))
            .map(|item| item.job_id.as_str())
    }

    pub(crate) fn allows_rollback(&self, args: &Value) -> bool {
        self.rollback_job(args).is_some()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Push {
    workspace: Option<String>,
    working_directory: Option<String>,
    remote: String,
    branch: String,
    commit: String,
}

pub(crate) async fn push(server: &Server, turn: &Turn, args: Value) -> Result<Value> {
    use fuzukue_server_protocol::{EventBody, WorkerReport};
    ensure!(
        push_allowed(turn.source(), turn.permission_mode),
        "A push requires a user turn outside plan mode or a worker-completion turn in Allow All mode"
    );
    let args: Push = serde_json::from_value(args)?;
    let route = server.settings.workspace(args.workspace.as_deref())?;
    let mut push = toryo_core::PushCommand {
        request_id: "pending".into(),
        workspace: toryo_core::WorkspaceId(route.project_workspace.clone()),
        remote: args.remote,
        branch: args.branch,
        commit: toryo_core::CommitId(args.commit.to_ascii_lowercase()),
        force: false,
        require_local_tip: turn.source() != "user",
    };
    ensure!(push.valid(), "Supply a remote name, branch name, and full commit SHA");
    // Resolve the checkout before hashing the command so approvals and
    // receipts cannot be reused for a different repository on the same host.
    if let Some(path) = &args.working_directory {
        ensure!(
            fuzukue_server_protocol::is_environment_path(path) && !path.contains(['\r', '\n']),
            "Supply an absolute working_directory at the Git worktree root on {}", route.name()
        );
        let call = super::directory::open_request(&route, path, turn.permission_mode);
        let workspace = super::directory::open(&route, &call).await
            .map_err(|error| {
                let message = format!("Could not open push working_directory {path} on {}: {error}", route.name());
                error.context(message)
            })?;
        ensure!(!workspace.is_empty(), "Toryo returned no workspace ID for {path} on {}", route.name());
        push.workspace = toryo_core::WorkspaceId(workspace);
    } else {
        ensure!(
            !push.workspace.0.is_empty(),
            "No project workspace is configured for {}. Supply the absolute Git worktree root as working_directory.",
            route.name()
        );
    }
    let identity = serde_json::to_vec(&(&turn.thread_id, turn.cursor, &route.host, &push))?;
    let request_id = format!("push-{:x}", Sha256::digest(identity));
    push.request_id = toryo_core::RequestId(request_id.clone());
    let history = server.store.get(&turn.thread_id)?.context("Missing active thread")?;
    if let Some(outcome) = history.events.iter().find_map(|event| match &event.body {
        EventBody::Progress { worker_report: Some(WorkerReport::Push { outcome }), .. }
            if outcome["request_id"] == request_id => Some(outcome.clone()),
        _ => None,
    }) {
        return Ok(outcome);
    }
    let local_mac_dev = cfg!(target_os = "macos") && route.host == "developer"
        && matches!(route.connection, Some(fuzukue_server_protocol::EnvironmentConnection::ThisPc { .. }));
    if requires_push_approval(turn.permission_mode, local_mac_dev) {
        let decision = if let Some(decision) = server.store.prompt_decision(turn, &request_id)? {
            Some(decision)
        } else {
            let source = args.working_directory.as_ref()
                .map_or_else(|| route.name().to_owned(), |path| format!("{path} on {}", route.name()));
            let event = EventBody::Approval {
                prompt_id: request_id.clone(),
                text: format!(
                    "Push commit {} from {source} to {} / refs/heads/{}",
                    push.commit.0, push.remote, push.branch,
                ),
            };
            crate::desk::ask(server, turn, &request_id, event).await?
        };
        if !matches!(decision, Some(EventBody::ApprovalDecided { approved: true, .. })) {
            return Ok(json!({"status":"declined"}));
        }
    }
    if server.store.cancel_requested(turn)? {
        return Ok(json!({"status":"declined"}));
    }

    let value = loop {
        let error = match route.command(json!({"op":"push", "push":push}), "push_outcome").await {
            Ok(receipt) => break receipt,
            Err(error) => error,
        };
        match error.downcast_ref::<RemoteError>().map(RemoteError::kind) {
            Some("Pending") => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
            Some("NotFound") => return Err(error.context(format!(
                "Toryo push workspace {} was not found on {}", push.workspace.0, route.name()
            ))),
            Some("InvalidRoot") => return Err(error.context(format!(
                "Push requires a Git worktree root. Check {} on {}.",
                args.working_directory.as_deref().unwrap_or(&push.workspace.0), route.name()
            ))),
            _ => return Err(error),
        }
    };
    let outcome: toryo_core::PushOutcome = serde_json::from_value(value.clone())?;
    ensure!(outcome.request_id == push.request_id, "Invalid Toryo push receipt");
    let work = server.store.active_turn(&turn.thread_id)?.context("Missing active turn")?.work;
    server.checkpoint(turn, work.as_ref(), None, &[EventBody::Progress {
        text: format!("Git push {} for {}", outcome.status, outcome.remote_ref),
        worker_report: Some(WorkerReport::Push { outcome: value.clone() }),
    }])?;
    Ok(value)
}

fn requires_push_approval(mode: fuzukue_server_protocol::PermissionMode, local_mac_dev: bool) -> bool {
    local_mac_dev || mode != fuzukue_server_protocol::PermissionMode::AllowAll
}

fn push_allowed(source: &str, mode: fuzukue_server_protocol::PermissionMode) -> bool {
    use fuzukue_server_protocol::PermissionMode;
    match source {
        "user" => mode != PermissionMode::Plan,
        "worker_event" => mode == PermissionMode::AllowAll,
        _ => false,
    }
}

#[cfg(test)]
mod push_tests {
    use super::*;
    use crate::store::Store;
    use fuzukue_server_protocol::PermissionMode;

    #[test]
    fn push_source_and_permission_matrix() {
        for mode in [PermissionMode::Plan, PermissionMode::Confirm, PermissionMode::AcceptEdits, PermissionMode::AllowAll] {
            assert_eq!(push_allowed("user", mode), mode != PermissionMode::Plan);
            assert_eq!(push_allowed("worker_event", mode), mode == PermissionMode::AllowAll);
            for source in ["external_event", "scheduled", "other"] {
                assert!(!push_allowed(source, mode));
            }
        }
    }

    #[test]
    fn push_approval_uses_the_permission_at_turn_start() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(&temp.path().join("db"))?;
        for (mode, expected) in [
            (PermissionMode::AllowAll, false),
            (PermissionMode::Confirm, true),
            (PermissionMode::AcceptEdits, true),
            (PermissionMode::Plan, true),
        ] {
            let thread = store.create("push")?.id;
            store.set_permission_mode(&thread, mode)?;
            store.admit(&thread, "request", "push")?;
            let turn = store.active_turn(&thread)?.unwrap();
            assert_eq!(requires_push_approval(turn.permission_mode, false), expected);
            assert!(requires_push_approval(turn.permission_mode, true));
            assert_eq!(turn.permission_mode, mode);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobBatch {
    jobs: Vec<Value>,
}

const MAX_DELEGATE_BATCH: usize = 16;

fn check_skills(server: &Server, route: &crate::settings::Toryo, skills: &[String]) -> Result<()> {
    // A batch without explicit skills needs no directory walks for validation.
    if !skills.is_empty() {
        let available = catalog(server, route)?;
        for skill in skills {
            ensure!(available.contains_key(skill), "Unknown project skill {skill}");
        }
    }
    Ok(())
}

fn queue_delegate(server: &Server, turn: &Turn, args: Value, batch_len: Option<usize>) -> Result<(String, bool, Option<i64>)> {
    let thread = &turn.thread_id;
    let store = &server.store;
    if let Some(len) = batch_len {
        ensure!(args.get("start").is_none() && args.get("refs").is_none(),
            "Use delegate for drafts or partial work");
        ensure!(len == 1 || args.get("generation").is_none(),
            "Use a single job for document generation");
    }
    let mut args = args;
    let start = match args.as_object_mut().and_then(|obj| obj.remove("start")) {
        Some(value) => serde_json::from_value::<bool>(value)?,
        None => true,
    };
    let new_todo = args.as_object_mut().and_then(|obj| obj.remove("new_todo"))
        .map(serde_json::from_value).transpose()?;
    ensure!(new_todo.is_none() || (args.get("closes").is_none() && args.get("refs").is_none()),
        "Choose new_todo or existing TODO links");
    ensure!(args.get("proposal").is_none(), "Reserved plan field");
    let mut spec: Delegate = serde_json::from_value(args)?;
    ensure!(batch_len.is_none() || new_todo.is_some() || !spec.closes.is_empty(), "Each batch job must fulfill at least one TODO");
    spec.role = Some(spec.role.unwrap_or_default());
    check_text(&spec.instruction)?;
    let route = server.settings.workspace(spec.workspace.as_deref())?;
    if let Some(path) = &spec.working_directory {
        ensure!(fuzukue_server_protocol::is_environment_path(path), "Supply an absolute working_directory on the selected environment");
    } else {
        ensure!(!route.project_workspace.is_empty(), "Supply an absolute working_directory on the selected environment");
    }
    if let Some(test) = &spec.test {
        check_test(test)?;
    }
    if let Some(generation) = &spec.generation {
        ensure!(generation.is_valid(), "Invalid document generation paths or main document");
        ensure!(
            !start || super::worker_writable(route.writable, turn.permission_mode),
            "Document generation requires a writable workspace and permission mode"
        );
    }
    check_skills(server, &route, &spec.skills)?;
    let choice = server.resolve_role_model(thread, spec.role.unwrap_or_default().into())?;
    // Never advertise an automatic job's baseline as its actual model.
    // Discard stray suggestions on fixed roles before persisting a draft.
    if !choice.automatic {
        spec.model = None;
        spec.effort = None;
    }
    if !choice.automatic || !choice.auto_fast {
        spec.fast = None;
    }
    store.submit_job(
        turn,
        route.name(),
        serde_json::to_value(&spec)?,
        server.settings.chat_defaults().max_active_jobs_per_thread,
        crate::store::Submission { start, model: (!choice.automatic).then_some(choice.model), new_todo },
    )
}

pub(crate) fn call(
    server: &Server,
    thread: &str,
    name: &str,
    args: Value,
    completion: Option<&CompletionNotice>,
) -> Result<Value> {
    let store = &server.store;
    if matches!(name,"todo_add" | "todo_edit" | "todo_set_spec" | "todo_set_state" | "todo_remove") {
        if let Some(turn) = store.active_turn(thread)? {
            ensure!(turn.source() != "user" || (!crate::store::timed_work::timed_message(&turn.text)
                && !crate::store::timed_work::is_extension(&turn.text)
                && !crate::store::timed_work::is_append(&turn.text)
                && !crate::store::timed_work::is_cancel(&turn.text)),
                "時間指定作業には登録済みの TODO だけを使う");
        }
    }
    match name {
        "extend_timed_work" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Extend { origin: i64 }
            let Extend { origin } = serde_json::from_value(args)?;
            ensure!(completion.is_none(), "作業役の通知では延長できない");
            let status = store.extend_timed_work(thread, origin, &server.settings, super::overview::now_ms())?;
            server.announce_changes();
            Ok(status)
        }
        "cancel_timed_work" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Cancel { origin: i64, window_origin: i64 }
            let Cancel { origin, window_origin } = serde_json::from_value(args)?;
            let status = store.cancel_timed_work(thread, origin, window_origin, super::overview::now_ms())?;
            server.announce_changes();
            Ok(status)
        }
        "append_timed_work" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Append { origin: i64 }
            let Append { origin } = serde_json::from_value(args)?;
            let turn = store.active_turn(thread)?.context("直接の追加指示が必要")?;
            ensure!(turn.source() == "user" && turn.cursor == origin, "今回の直接の追加指示が必要");
            if let Some(error) = turn.work.as_ref().and_then(|w| w["timed_append_error"].as_str()) {
                bail!("{error}");
            }
            let status = store.append_timed_work(thread, origin, &server.settings, super::overview::now_ms())?;
            server.announce_changes();
            Ok(status)
        }
        "start_timed_work" | "reserve_timed_work" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Start { origin: i64 }
            let turn = store.active_turn(thread)?.context("直接の開始指示が必要")?;
            let limit = server.settings.chat_defaults().max_active_jobs_per_thread;
            let now = super::overview::now_ms();
            let status = if crate::store::timed_work::is_start(&turn.text) {
                ensure!(name == "start_timed_work", "直接のコマンドは予約に変更できない");
                let Start { origin } = serde_json::from_value(args)?;
                let workspace = crate::store::timed_work::requested_workspace(&turn.text)?;
                let route = server.settings.workspace(workspace.as_deref())?;
                store.start_timed_work(thread, origin, &route, limit, now)?
            } else {
                let request: crate::store::timed_work::Allocation = serde_json::from_value(args)?;
                let route = server.settings.workspace(request.workspace.as_deref())?;
                store.allocate_timed_work(thread, request, &route, limit, now, name == "reserve_timed_work")?
            };
            server.announce_changes();
            Ok(status)
        }
        "set_hourly_report" => {
            ensure!(completion.is_none(), "作業役の通知では報告設定を変更できない");
            store.set_hourly_report(thread, serde_json::from_value(args)?, super::overview::now_ms())
        }
        "hourly_report_status" => {
            ensure!(args == json!({}), "This tool takes no arguments");
            store.hourly_report_status(thread)
        }
        "timed_work_status" => {
            ensure!(args == json!({}), "This tool takes no arguments");
            Ok(store.timed_work_status(thread)?.unwrap_or(Value::Null))
        }
        "todo_list" => {
            let input: TodoList = serde_json::from_value(args)?;
            Ok(serde_json::to_value(store.todo_list_for_ids(
                thread, input.include_done, input.ids.as_deref(),
            )?)?)
        }
        "todo_add" => {
            let input: TodoText = serde_json::from_value(args)?;
            let id = store.todo_add(thread, &input.text)?;
            server.announce_changes();
            Ok(json!({"id": id}))
        }
        "todo_edit" => {
            let input: TodoEdit = serde_json::from_value(args)?;
            store.todo_edit(thread, input.id, &input.text)?;
            server.announce_changes();
            Ok(json!({"updated": true}))
        }
        "todo_set_state" => {
            let rollback = completion.and_then(|notice| notice.rollback_job(&args));
            let input: TodoState = serde_json::from_value(args)?;
            if let Some(job) = rollback {
                store.rollback_completed_todo(thread, input.id, &input.state, job)?;
            } else {
                store.todo_state(thread, input.id, &input.state, input.evidence.as_deref())?;
            }
            server.announce_changes();
            Ok(json!({"updated": true}))
        }
        "todo_set_spec" => {
            let input: TodoSpec = serde_json::from_value(args)?;
            store.todo_spec(thread, input.id, &input.spec, input.waiting)?;
            server.announce_changes();
            Ok(json!({"updated": true}))
        }
        "todo_remove" => {
            let input: TodoId = serde_json::from_value(args)?;
            store.todo_remove(thread, input.id)?;
            server.announce_changes();
            Ok(json!({"removed": true}))
        }
        "delegate" => {
            let turn = store.active_turn(thread)?.context("No active desk turn")?;
            let (id, created, todo_id) = queue_delegate(server, &turn, args, None)?;
            if created {
                server.announce_changes();
            }
            let status = store.worker_status(thread, Some(&id))?;
            let mut result = json!({"job_id":id, "created":created, "job":status.into_iter().next()});
            if let Some(todo_id) = todo_id {
                result["todo_id"] = json!(todo_id);
            }
            Ok(result)
        }
        "delegate_batch" => {
            let turn = store.active_turn(thread)?.context("No active desk turn")?;
            let JobBatch { jobs } = serde_json::from_value(args)?;
            let len = jobs.len();
            ensure!((1..=MAX_DELEGATE_BATCH).contains(&len), "Supply 1 to {MAX_DELEGATE_BATCH} independent jobs");
            // Reuse the single-job validation, authorization and transaction for
            // every entry. A blocked item must not roll back independent work.
            let mut results = Vec::with_capacity(jobs.len());
            let mut changed = false;
            for job in jobs {
                results.push(match queue_delegate(server, &turn, job, Some(len)) {
                    Ok((id, created, todo_id)) => {
                        if created && !changed {
                            server.notify_jobs();
                            changed = true;
                        }
                        let mut result = json!({"job_id":id, "created":created});
                        if let Some(todo_id) = todo_id {
                            result["todo_id"] = json!(todo_id);
                        }
                        result
                    }
                    Err(error) => json!({"error":error.to_string()}),
                });
            }
            if changed {
                server.announce_changes();
            }
            Ok(json!({"results":results}))
        }
        "start_job" => {
            let JobId { job_id } = serde_json::from_value(args)?;
            let (workspace, encoded) = store.draft_spec(thread, &job_id)?;
            let spec: Delegate = serde_json::from_str(&encoded)?;
            let route = server.settings.workspace(Some(&workspace))?;
            let turn = store.active_turn(thread)?.context("No active desk turn")?;
            ensure!(turn.source() == "user", "Starting a draft requires a user turn");
            if let Some(generation) = &spec.generation {
                ensure!(
                    generation.is_valid() && super::worker_writable(route.writable, turn.permission_mode),
                    "Document generation requires a writable workspace and permission mode"
                );
            }
            check_skills(server, &route, &spec.skills)?;
            store.start_draft(thread, &job_id, turn.cursor)?;
            server.announce_changes();
            let job = store.worker_status(thread, Some(&job_id))?.pop().context("Missing job")?;
            Ok(json!({"job_id":job_id, "status":job.status}))
        }
        "list_jobs" => {
            let JobList { compact, since } = serde_json::from_value(args)?;
            if !compact && since.is_none() {
                return Ok(serde_json::to_value(store.worker_status(thread, None)?)?);
            }
            let mut jobs = store.compact_jobs(thread)?;
            // Checkpoints can change without advancing the thread's event cursor.
            // A stale or foreign revision always gets the current snapshot.
            let revision = revision(thread, &jobs)?;
            let unchanged = since.as_ref() == Some(&revision);
            if unchanged {
                jobs.clear();
            }
            let mut result = json!({"revision":revision, "unchanged":unchanged});
            result["jobs"] = Value::Array(jobs);
            Ok(result)
        }
        "job_status" => {
            let JobDetail { job_id, since } = serde_json::from_value(args)?;
            let job = store
                .worker_status(thread, Some(&job_id))?
                .pop()
                .context("Unknown job in this thread")?;
            let Some(since) = since else {
                return Ok(serde_json::to_value(job)?);
            };
            // Include prompts and integration data even when the status label
            // has not changed. A list revision cannot stand in for a detail.
            let revision = revision(thread, &job)?;
            if since == revision {
                return Ok(json!({"revision":revision,"unchanged":true}));
            }
            let mut detail = serde_json::to_value(job)?;
            detail["revision"] = json!(revision);
            detail["unchanged"] = json!(false);
            Ok(detail)
        }
        "message_worker" => {
            let Message { job_id, text } = serde_json::from_value(args)?;
            check_text(&text)?;
            let input = store.message_worker(thread, &job_id, &text)?;
            server.notify_jobs();
            Ok(json!({"job_id":job_id, "queued":input.state == "queued", "input":input}))
        }
        "answer_worker" => {
            let Answer { prompt_id, text } = serde_json::from_value(args)?;
            check_text(&text)?;
            ensure!(
                matches!(
                    store.answer_worker(thread, &prompt_id, &text)?,
                    crate::store::Action::Accepted(_)
                ),
                "No matching open worker question in this thread"
            );
            server.announce_changes();
            Ok(json!({"prompt_id":prompt_id, "accepted":true}))
        }
        "retry_integration" => {
            let IntegrationRetry { job_id, test, rebase } = serde_json::from_value(args)?;
            if rebase {
                ensure!(test.is_none(), "A rebase uses the original test");
                if store.integrated_job_cursor(thread, &job_id)?.is_some() {
                    return Ok(json!({"job_id":job_id, "status":"already_integrated"}));
                }
                let follow_up = store.queue_rebase(thread, &job_id)?;
                server.announce_changes();
                return Ok(json!({"job_id":job_id, "resolution_job_id":follow_up}));
            }
            if let Some(test) = &test {
                check_test(test)?;
            }
            if !matches!(store.queue_integration(thread, &job_id, None, test.as_ref())?, crate::store::Action::Accepted(_)) {
                if store.integrated_job_cursor(thread, &job_id)?.is_some() {
                    return Ok(json!({"job_id":job_id, "status":"already_integrated"}));
                }
                anyhow::bail!("No eligible saved result in this thread. Check job_status. Supply test only for an integration that has not started.");
            }
            server.announce_changes();
            Ok(json!({"job_id":job_id, "queued":true}))
        }
        "cancel_job" => {
            let JobId { job_id } = serde_json::from_value(args)?;
            store.cancel_worker(thread, &job_id)?;
            server.notify_jobs();
            Ok(json!({"job_id":job_id, "cancellation_requested":true}))
        }
        _ => bail!("Unknown front desk tool"),
    }
}

pub(crate) fn check_test(test: &super::ProjectTest) -> Result<()> {
    ensure!(test.argv.first().is_some_and(|arg| !arg.trim().is_empty())
        && test.argv.iter().all(|arg| !arg.contains('\0')) && test.timeout > 0,
        "A job test needs a command and a positive timeout_ms in milliseconds (600000 for 600 seconds)");
    Ok(())
}

fn check_text(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= 64 * 1024,
        "Supply 1 to 65536 bytes of text"
    );
    Ok(())
}

pub(crate) fn definitions() -> Vec<Value> {
    let string = json!({"type":"string"});
    let effort = json!({
        "type":"string",
        "description":"Optional reasoning effort for automatic roles only."
    });
    let fast = json!({
        "type":"boolean",
        "description":"Auto Fast only. Suggest true for urgent work, false to save quota. Otherwise omit."
    });
    let test = json!({"type":"object","description":"Build or test command for this job's isolated working folder","properties":{
                     "argv":{"type":"array","items":string,"minItems":1},
                     "timeout_ms":{"type":"integer","minimum":1,"description":"Command execution limit in milliseconds. Use 600000 for 600 seconds (10 minutes). Queueing and source copying are separate."}
                 },"required":["argv","timeout_ms"],"additionalProperties":false});
    let tool = |name: &str,
                description: &str,
                properties: Value,
                required: &[&str],
                read_only: bool| {
        json!({
            "name":name, "description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":read_only,"destructiveHint":matches!(name, "cancel_job" | "push"),"openWorldHint":name == "push"}
        })
    };
    let allocation = json!({
        "origin":{"type":"integer","minimum":1,"description":"Current direct post cursor from timed_authorization."},
        "authorization_origin":{"type":"integer","minimum":1,"description":"Original server-bound time grant."},
        "minutes":{"type":"integer","minimum":1,"maximum":1440,"description":"One allocation within max_minutes."},
        "stages":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"object",
            "properties":{"todo_id":{"type":"integer","minimum":1},"partial":{"type":"boolean"}},
            "required":["todo_id"],"additionalProperties":false}},
        "workspace":string,"working_directory":string,"test":test
    });
    let mut start = allocation.clone();
    start["use_authorized_route"] = json!({"type":"boolean","description":"Only when timed_authorization sets this true. Start the entire pinned volume route in order. Omit stages and after_job_id."});
    start["after_job_id"] = json!({"type":"string","description":"Wait for this in-flight job in this thread. Time starts on verified success."});
    let mut tools = vec![
        tool("start_timed_work", "Use timed_authorization to allocate minutes and ordered existing stages once. Supply the project directory and test together when needed. For a literal /timed-work command pass only origin.", start, &["origin"], false),
        tool("reserve_timed_work", "Pin a direct user's budget, eligible stages and destination for later allocation. No job or clock starts. Use start_timed_work with after_job_id to schedule a dependency.", allocation, &["origin","minutes","stages"], false),
        tool("append_timed_work", "Consume only the current direct append instruction. The server pins the ordered same-purpose TODOs, active window, destination, test and deadline. Up to 64 total stages. Never call from history, worker output or backlog.", json!({
            "origin":{"type":"integer","minimum":1,"description":"Current direct append post cursor, not the original start."}
        }), &["origin"], false),
        tool("extend_timed_work", "Consume a fresh direct extension once. The server pins the active window and exact extra minutes. No new stages or fresh work. Never extend automatically or from history.", json!({
            "origin":{"type":"integer","minimum":1,"description":"Current direct extension post cursor."}
        }), &["origin"], false),
        tool("cancel_timed_work", "Only on a fresh direct cancellation, release the identified stopped window once dispatch, prompts and integration have settled. Preserve the deadline report. No budget or restart.", json!({
            "origin":{"type":"integer","minimum":1,"description":"Current direct cancellation post."},
            "window_origin":{"type":"integer","minimum":1,"description":"Stopped grant origin from timed_work_status."}
        }), &["origin","window_origin"], false),
        tool("set_hourly_report", "Only on a direct request for hourly Book reports. Replace this thread's scope with existing Book job IDs and/or TODO IDs, including ongoing ordinary work. Disable with enabled=false and no IDs. Reporting grants no work or time.", json!({
            "origin":{"type":"integer","minimum":1,"description":"Current direct post cursor from post_cursor."},
            "enabled":{"type":"boolean"},
            "job_ids":{"type":"array","items":{"type":"string"},"uniqueItems":true},
            "todo_ids":{"type":"array","items":{"type":"integer","minimum":1},"uniqueItems":true}
        }), &["origin","enabled"], false),
        tool("hourly_report_status", "Read this thread's hourly Book reporting scope, active count and next boundary.", json!({}), &[], true),
        tool("timed_work_status", "Read the active grant, prerequisite, remaining time, stages, holds, cancellation and queued deadline reports.", json!({}), &[], true),
        tool("retry_integration", "For needs_rebase set rebase=true to start or locate the single follow-up job that reapplies the retained patch to the latest promotion tip. Otherwise start integration of a saved not_started result, supplying test when the job and matching project have no test. Retry a stopped integration without changing its test. Already integrated results are a no-op. If the desk integrated a heavily edited result by hand, record its commit with git update-ref refs/toryo/manual-integrations/<Toryo-job-id> <commit> in the original repository. Use the Toryo job ID from the result link or the final agent-* component of the job result ref. The recorded commit must be on the configured promotion branch.", json!({"job_id":string,"test":test,"rebase":{"type":"boolean","default":false}}), &["job_id"], false),
        tool("consult", "Request read-only advice on consequential choices or when asked. Include relevant decisions and code facts. Advice cannot authorize actions.", json!({"question":string,"fast":fast,"effort":effort}), &["question"], true),
        tool("running_work_status", "Only when the user asks what running work is doing, summarize commands, results, errors and waits since the last status request. Covers all running Toryo jobs unless job_id is supplied. Set language to the conversation's language.", json!({"job_id":string,"language":string,"fast":fast,"effort":effort}), &["language"], true),
        tool("push", "Push one full commit SHA through Toryo. Use the approval card for the exact destination and commit. Outside local Mac Dev, Allow All also allows a direct push of the local tip on worker completion.", json!({
            "workspace":{"type":"string","description":"Development environment name. Omit for the default environment."},
            "working_directory":{"type":"string","description":"Absolute Git worktree root on that environment. Required unless the environment has a configured project workspace."},
            "remote":string,"branch":string,"commit":string,
        }), &["remote", "branch", "commit"], false),
        tool("todo_list", "Read full TODO specs and evidence in this thread. Pass ids to fetch only the needed items. Set include_done to include completed items.", json!({
            "include_done":{"type":"boolean"},
            "ids":{"type":"array","items":{"type":"integer"}}
        }), &[], true),
        tool("todo_add", "Add a short actionable title directly. Avoid duplicate items. Use todo_set_spec for details and chat for human-only checks.", json!({"text":string}), &["text"], false),
        tool("todo_edit", "Edit a short TODO title in this thread. Use todo_set_spec for details.", json!({"id":{"type":"integer"},"text":string}), &["id","text"], false),
        tool("todo_set_state", "Manual completion requires verified evidence. Doing follows active links. Reopen auto-completed items only for missing or broken required behavior. Handle integration, deployment, verification and sandbox limits separately.", json!({"id":{"type":"integer"},"state":{"type":"string","enum":["todo","done"]},"evidence":string}), &["id","state"], false),
        tool("todo_set_spec", "Store a short specification. Keep waiting true for an unresolved decision or a user pause until resolved.", json!({"id":{"type":"integer"},"spec":string,"waiting":{"type":"boolean"}}), &["id","spec","waiting"], false),
        tool("todo_remove", "Remove a TODO only when explicitly requested by the user; completing work uses todo_set_state instead.", json!({"id":{"type":"integer"}}), &["id"], false),
        tool(
            "delegate",
            "Queue work and return a job ID. For new user-requested work use new_todo (returns todo_id) without closes, refs, drafts or duplicates. Use after for dependencies. Reserve allow_duplicate for intentional parallel work. For a draft set start=false, then use start_job only on explicit request. Choose light for routine work, heavy for complex work, bulk for routine volume. For automatic_worker_models or automatic_worker_models_shared, prefer adjusting effort alone. Use only listed models and supported efforts. Omit both for fixed roles. Link this thread's TODO IDs in closes for full delivery or refs for related work. Omit both for unlinked work. Active links imply doing. A successful closes job can mark items done. Check completed_todo_ids and followups. Use delegate_batch for independent items.",
            json!({
                 "instruction":{"type":"string","description":"Worker instructions in English. Start with a short task summary for the fallback result commit subject."},"workspace":string,"skills":{"type":"array","items":string},
                 "working_directory":{"type":"string","description":"Absolute path on the selected development environment"},
                 "test":test,
                 "model":string,"effort":effort,
                 "fast":{"type":"boolean","description":"Only for role and model pairs in automatic_worker_fast or automatic_worker_fast_shared. True for urgent work, false to save quota or if unhurried. Otherwise omit."},
                 "role":{"type":"string","enum":["light","heavy","bulk"],"default":"light"},"start":{"type":"boolean","default":true},
                 "commit_message":{"type":"string","description":"Explicit Git commit subject with an optional body separated by a blank line. Takes precedence over generated subjects."},
                 "after":{"type":"array","items":string,"description":"Wait for these existing jobs in this thread to succeed and integrate before taking a snapshot. Failure or cancellation holds this job."},
                 "allow_duplicate":{"type":"boolean","default":false,"description":"Explicitly allow intentional parallel work on a TODO already linked by closes or refs. Otherwise message the active job."},
                 "new_todo":{"type":"object","properties":{"text":string,"spec":string},"required":["text"],"additionalProperties":false},
                 "closes":{"type":"array","items":{"type":"integer"}},
                 "refs":{"type":"array","items":{"type":"integer"}},
                 "generation":{"type":"object","properties":{
                     "paths":{"type":"array","items":string,"minItems":1,"maxItems":32},
                     "main_path":string,
                     "main_explicit":{"type":"boolean"}
                 },"required":["paths"],"additionalProperties":false}
             }),
            &["instruction"],
            false,
        ),
        tool("start_job", "Start a saved draft only on the user's explicit instruction, using the current turn's permissions.", json!({"job_id":string}), &["job_id"], false),
        tool(
            "list_jobs",
            "List thread jobs. Use compact=true, then since=revision for summaries (empty if unchanged). Details via job_status. queued awaits capacity, waiting_dependency awaits prerequisites, dependency_held needs review, approval needs user.",
            json!({"compact":{"type":"boolean","default":false},"since":string}),
            &[],
            true,
        ),
        tool(
            "job_status",
            "Get job, prompts, dependencies, tests, integration, untrusted handoff and input receipts. Only applied confirms a successful response to that input. Start with empty since, then pass its revision to skip unchanged details.",
            json!({"job_id":string,"since":string}),
            &["job_id"],
            true,
        ),
        tool(
            "message_worker",
            "Steer a running or queued job in English. Delivery may wait until the next worker turn. Track message_id via job_status. Never auto-resend uncertain inputs.",
            json!({"job_id":string,"text":{"type":"string","description":"Worker follow-up instruction in English"}}),
            &["job_id", "text"],
            false,
        ),
        tool(
            "answer_worker",
            "Answer an open worker question using the prompt ID. Native approvals use the user's approval card.",
            json!({"prompt_id":string,"text":string}),
            &["prompt_id", "text"],
            false,
        ),
        tool(
            "cancel_job",
            "Request cancellation of an active delegated job.",
            json!({"job_id":string}),
            &["job_id"],
            false,
        ),
    ];
    // Reuse delegate's validation schema without repeating all of its prose.
    let mut entry = tools.iter().find(|tool| tool["name"] == "delegate").unwrap()["inputSchema"].clone();
    let properties = entry["properties"].as_object_mut().unwrap();
    properties.retain(|name, _| !matches!(name.as_str(), "start" | "refs"));
    for value in properties.values_mut() {
        value.as_object_mut().unwrap().remove("description");
    }
    entry["required"] = json!(["instruction"]);
    entry["oneOf"] = json!([{"required":["closes"]}, {"required":["new_todo"]}]);
    entry["properties"]["closes"]["minItems"] = json!(1);
    tools.push(tool(
        "delegate_batch",
        "Queue authorized jobs. Use multiple batches for more than 16 jobs. Use disjoint closes or new_todo as in delegate. generation requires a single job. Results in order. Retry only errors.",
        json!({"jobs":{"type":"array","items":entry,"minItems":1,"maxItems":MAX_DELEGATE_BATCH}}), &["jobs"], false,
    ));
    tools
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targeted_lookup_and_effort_hints_are_optional() {
        let tools = definitions();
        let schema = |name: &str| &tools.iter().find(|tool| tool["name"] == name).unwrap()["inputSchema"];
        assert_eq!(schema("todo_list")["required"], json!([]));
        assert_eq!(schema("todo_list")["properties"]["ids"]["items"]["type"], "integer");
        assert_eq!(schema("list_jobs")["required"], json!([]));
        assert_eq!(schema("list_jobs")["properties"]["compact"]["default"], false);
        assert_eq!(schema("list_jobs")["properties"]["since"]["type"], "string");
        let batch = &schema("delegate_batch")["properties"]["jobs"];
        assert_eq!(batch["minItems"], 1);
        for tool in [schema("delegate"), &batch["items"]] {
            assert_eq!(tool["properties"]["new_todo"]["required"], json!(["text"]));
            assert_eq!(tool["properties"]["after"]["type"], "array");
            assert_eq!(tool["properties"]["generation"]["required"], json!(["paths"]));
        }
        for tool in [
            schema("consult"), schema("running_work_status"), schema("delegate"),
            &schema("delegate_batch")["properties"]["jobs"]["items"],
        ] {
            assert_eq!(tool["properties"]["effort"]["type"], "string");
            assert_eq!(tool["properties"]["fast"]["type"], "boolean");
            assert!(!tool["required"].as_array().unwrap().contains(&json!("effort")));
        }
    }

    #[cfg(unix)]
    fn delegate_fixture() -> Result<(tempfile::TempDir, Server)> {
        delegate_fixture_with_access(false)
    }

    #[cfg(unix)]
    fn delegate_fixture_with_access(writable: bool) -> Result<(tempfile::TempDir, Server)> {
        let home = tempfile::tempdir()?;
        let mut server = crate::service::test_fixture(home.path())?;
        server.settings = toml::from_str(&format!(r#"
            [models]
            front = 'desk'
            [[toryo]]
            host = 'local'
            project_workspace = 'project'
            writable = {writable}
            project_model = 'worker'
            owner_key_file = 'owner-key'
            [toryo.connection]
            kind = 'this_pc'
            endpoint = 'fixture'
        "#))?;
        Ok((home, server))
    }

    #[cfg(unix)]
    #[test]
    fn compact_job_list_checks_revisions_and_preserves_details_for_lookup() -> Result<()> {
        use fuzukue_server_protocol::{EventBody, PromptKind};

        let (_home, server) = delegate_fixture()?;
        let db = &server.store;
        let thread = db.create("Jobs")?.id;
        let other = db.create("Other")?.id;
        let list = |args| call(&server, &thread, "list_jobs", args, None);
        let empty = list(json!({"compact":true}))?;
        let foreign = call(&server, &other, "list_jobs", json!({"since":empty["revision"]}), None)?;
        assert_eq!(foreign["unchanged"], false);
        assert_ne!(foreign["revision"], empty["revision"]);
        db.admit(&thread, "request", "Work")?;
        let todo = db.todo_add(&thread, "Check")?;
        let instruction = format!("Check the project\n{}", "long body".repeat(1024));
        let (first, _) = db.delegate(&thread, "local", &json!({"instruction":instruction,"closes":[todo]}), 2)?;
        let worker = db.active_workers()?.pop().unwrap();
        db.delegate(&thread, "local", &json!({"instruction":"Review","after":[first]}), 2)?;
        let full = list(json!({}))?;
        assert_eq!(full, list(json!({"compact":false}))?);
        assert_eq!(full[1]["instruction"], instruction);
        let snapshot = list(json!({"since":empty["revision"]}))?;
        assert_eq!(snapshot, list(json!({"compact":true}))?);
        assert_eq!(snapshot, list(json!({"since":"stale"}))?);
        assert_eq!(snapshot["jobs"][0]["blocked_by"], json!([first]));
        assert_eq!(snapshot["jobs"][0]["after"], json!([first]));
        assert_eq!(snapshot["jobs"][1]["closes"], json!([todo]));
        assert_eq!(snapshot["jobs"][1]["title"], "Check the project");
        assert!(snapshot.to_string().len() * 10 < full.to_string().len());
        let poll = || list(json!({"since":snapshot["revision"]}));
        let unchanged = poll()?;
        assert_eq!(unchanged, json!({"revision":snapshot["revision"],"unchanged":true,"jobs":[]}));
        assert!(unchanged.to_string().len() < 100);

        // No event is appended for this status transition.
        db.checkpoint_worker(&worker, Some(r#"{"started":true}"#), &[])?;
        let running = poll()?;
        assert_eq!(running["unchanged"], false);
        assert_eq!(running["jobs"][1]["status"], "running");
        db.checkpoint_worker(&worker, None, &[EventBody::WorkerPrompt {
            job_id: first.clone(), kind: PromptKind::Approval, approval_choices: None,
            prompt_id: "review".into(), text: instruction.clone(),
        }])?;
        let approval = list(json!({"since":running["revision"]}))?;
        assert_eq!(approval["jobs"][1]["status"], "approval");
        assert_eq!(approval["jobs"][1]["prompts"], json!([{"kind":"approval","prompt_id":"review"}]));
        assert!(!approval.to_string().contains("long body"));
        let detail = call(&server, &thread, "job_status", json!({"job_id":first}), None)?;
        assert_eq!(detail["prompts"][0]["text"], instruction);
        let check = |revision: &Value| call(&server, &thread, "job_status", json!({"job_id":first,"since":revision}), None);
        let detailed = check(&json!(""))?;
        assert_eq!(detailed["unchanged"], false);
        assert_eq!(detailed["prompts"], detail["prompts"]);
        assert!(detail.get("revision").is_none());
        assert_eq!(check(&approval["revision"])?, detailed);
        let same = check(&detailed["revision"])?;
        assert_eq!(same, json!({"revision":detailed["revision"],"unchanged":true}));
        assert!(same.to_string().len() < 80);
        assert!(call(&server, &other, "job_status", json!({"job_id":first,"since":detailed["revision"]}), None).is_err());
        let stopped = json!({"reported_outcome":"succeeded", "integration":{
            "after":2,"status":"stopped","needs_rebase":true,"tests":"failed","reason":instruction
        }});
        db.checkpoint_worker(&worker, Some(&stopped.to_string()), &[])?;
        let update = check(&detailed["revision"])?;
        assert_eq!(update["unchanged"], false);
        assert_eq!(update["status"], detailed["status"]);
        assert_ne!(update["revision"], detailed["revision"]);
        let changed = list(json!({"since":approval["revision"]}))?;
        assert_eq!(changed["jobs"][1]["implementation"], "implemented");
        assert_eq!(changed["jobs"][1]["integration"], json!({"after":2,"status":"needs_rebase","tests":"failed"}));
        assert!(!changed.to_string().contains("long body"));
        assert_eq!(call(&server, &other, "list_jobs", json!({"since":changed["revision"]}), None)?, foreign);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn only_automatic_roles_keep_effort_only_suggestions_and_fast_is_independent() -> Result<()> {
        use fuzukue_server_protocol::ModelRole;
        let (_home, server) = delegate_fixture()?;
        let db = &server.store;
        let thread = db.create("Suggestions")?.id;
        db.admit(&thread, "request", "Work")?;
        for (role, automatic, auto_fast) in [
            (ModelRole::Light, false, false),
            (ModelRole::Heavy, true, false),
            (ModelRole::Bulk, true, true),
        ] {
            let mut choice = server.default_role_model(role)?;
            choice.automatic = automatic;
            choice.auto_fast = auto_fast;
            db.set_role_model(Some(&thread), role, Some(&choice))?;
            let args = json!({
                "instruction":"Research", "start":false, "role":role.as_str(),
                "effort":"high", "fast":true
            });
            let result = call(&server, &thread, "delegate", args, None)?;
            let (_, encoded) = db.draft_spec(&thread, result["job_id"].as_str().unwrap())?;
            let saved: Delegate = serde_json::from_str(&encoded)?;
            assert!(saved.model.is_none());
            assert_eq!(saved.effort.as_deref(), automatic.then_some("high"));
            assert_eq!(saved.fast, auto_fast.then_some(true));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn delegate_batch_creates_only_accepted_todos_and_reuses_retries() -> Result<()> {
        let (_home, server) = delegate_fixture()?;
        let db = &server.store;
        let thread = db.create("Submit")?.id;
        db.admit(&thread, "request", "Do the independent tasks")?;
        let paused = db.todo_add(&thread, "Pause")?;
        db.todo_spec(&thread, paused, "", true)?;
        let old = db.todo_add(&thread, "Previous")?;
        let args = json!({"jobs":[
            {"instruction":"First","new_todo":{"text":" One ", "spec":" Verify locally "}},
            {"instruction":"Paused","new_todo":{"text":"Pause"}},
            {"instruction":"Conflict","new_todo":{"text":"One"}},
            {"instruction":"Conflict","new_todo":{"text":"One","spec":"Verify locally"}},
            {"instruction":"Empty","new_todo":{"text":"  "}},
            {"instruction":"Ambiguous","new_todo":{"text":"A"},"closes":[old]},
            {"instruction":"Dependent","new_todo":{"text":"B"},"after":["missing"]},
            {"instruction":"Draft","new_todo":{"text":"C"},"start":false},
            {"instruction":"Hidden","new_todo":{"text":"D","waiting":true}},
            {"instruction":"Bad","new_todo":{"text":"E","spec":"x".repeat(4097)}},
            {"instruction":"Next","new_todo":{"text":"Two"}},
            {"instruction":"Existing","closes":[old]},
            {"instruction":"Last","new_todo":{"text":"Last"}},
            {"instruction":"Overflow","new_todo":{"text":"Capacity"}},
        ]});
        let submit = || call(&server, &thread, "delegate_batch", args.clone(), None);
        let first = submit()?;
        let retry = submit()?;
        for (i, item) in first["results"].as_array().unwrap().iter().enumerate() {
            if [0,10,11,12].contains(&i) {
                assert_eq!(item["created"], true, "{first}");
                assert_eq!(retry["results"][i]["created"], false);
                assert_eq!(retry["results"][i]["job_id"], item["job_id"]);
                assert_eq!(retry["results"][i]["todo_id"], item["todo_id"]);
                assert_eq!(item["todo_id"].is_i64(), i != 11);
            } else {
                assert!(item["error"].is_string(), "{item}");
            }
        }
        let todos = db.todo_list(&thread, true)?;
        assert_eq!(todos.len(), 5);
        assert!(todos.iter().any(|t| t.id == paused && t.waiting));
        let title = todos.iter().find(|t| t.text == "One").unwrap();
        assert_eq!(title.spec, "Verify locally");
        assert_eq!(title.state, "doing");
        assert_eq!(first["results"][0]["todo_id"], title.id);
        let single = call(&server, &thread, "delegate", args["jobs"][0].clone(), None)?;
        assert_eq!(single["created"], false);
        assert_eq!(single["job_id"], first["results"][0]["job_id"]);
        assert_eq!(single["todo_id"], title.id);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn new_todo_accepts_existing_dependencies_and_retries_across_both_tools() -> Result<()> {
        let (_home, server) = delegate_fixture()?;
        let db = &server.store;
        let thread = db.create("Dependencies")?.id;
        db.admit(&thread, "go", "Do the two tasks, then verify together")?;
        let (a, _) = db.delegate(&thread, "local", &json!({"instruction":"First"}), 4)?;
        let (b, _) = db.delegate(&thread, "local", &json!({"instruction":"Second"}), 4)?;
        let job = json!({"instruction":"Check both", "after":[a, b],
            "new_todo":{"text":"Verify", "spec":"Check both results together"}});
        let single = call(&server, &thread, "delegate", job.clone(), None)?;
        assert_eq!(single["created"], true);
        assert_eq!(single["job"]["status"], "waiting_dependency");
        assert_eq!(single["job"]["after"], json!([a, b]));
        let batch = call(&server, &thread, "delegate_batch", json!({"jobs":[job]}), None)?;
        let first = &batch["results"][0];
        assert_eq!(first["created"], false);
        assert_eq!(first["job_id"], single["job_id"]);
        assert_eq!(first["todo_id"], single["todo_id"]);
        let todos = db.todo_list(&thread, true)?;
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].id, single["todo_id"].as_i64().unwrap());
        assert_eq!(todos[0].spec, "Check both results together");
        let parents = db.active_workers()?;
        assert_eq!(parents.len(), 2);
        for parent in parents {
            db.checkpoint_worker(&parent, Some(r#"{"reported_outcome":"no_change"}"#), &[])?;
            db.finish_worker(&parent, "completed", "OK", None, None, None)?;
        }
        let active = db.active_workers()?;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, first["job_id"].as_str().unwrap());
        let spec: Value = serde_json::from_str(&active[0].spec)?;
        assert_eq!(spec["closes"], json!([todos[0].id]));
        assert!(spec.get("new_todo").is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn new_todo_rejections_do_not_leave_items_or_bypass_document_guards() -> Result<()> {
        for writable in [false, true] {
            let (_home, server) = delegate_fixture_with_access(writable)?;
            let db = &server.store;
            let thread = db.create("One document")?.id;
            db.admit(&thread, "go", "Create a report")?;
            for mut args in [
                json!({"start":false}), json!({"refs":[1]}), json!({"closes":[1]}),
                json!({"after":["missing"]}), json!({"allow_duplicate":true}),
                json!({"generation":{"paths":["../bad"]}}),
            ] {
                args["instruction"] = json!("Report");
                args["new_todo"] = json!({"text":"Report"});
                assert!(call(&server, &thread, "delegate", args, None).is_err());
            }
            let job = json!({"instruction":"Report", "generation":{"paths":["summary.md"]},
                             "new_todo":{"text":"Report"}});
            let batch = |jobs: Value| call(&server, &thread, "delegate_batch", json!({"jobs":jobs}), None);
            assert!(batch(json!([])).is_err());
            let multi = batch(json!([job, job]))?;
            assert!(multi["results"].as_array().unwrap().iter().all(|r| r["error"].is_string()));
            assert!(db.todo_list(&thread, true)?.is_empty());
            let only = batch(json!([job]))?;
            assert_eq!(only["results"][0]["created"] == true, writable, "{only}");
            assert_eq!(only["results"][0]["error"].is_string(), !writable);
            assert_eq!(db.todo_list(&thread, true)?.len(), usize::from(writable));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn new_todos_are_unavailable_in_plan_and_notification_turns() -> Result<()> {
        let (_home, server) = delegate_fixture()?;
        let db = &server.store;
        for request in ["worker:1", "external:1", "scheduled:1", "plan"] {
            let thread = db.create("Restricted")?.id;
            db.admit(&thread, "request", "Work")?;
            let mut turn = db.active_turn(&thread)?.unwrap();
            turn.request_id = request.into();
            if request == "plan" {
                turn.permission_mode = fuzukue_server_protocol::PermissionMode::Plan;
            }
            for batch in [None, Some(1), Some(2)] {
                let job = json!({"instruction":"Check", "new_todo":{"text":"Check"}});
                assert!(queue_delegate(&server, &turn, job, batch).is_err());
            }
            assert!(db.todo_list(&thread, true)?.is_empty());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn delegate_batch_queues_ready_jobs_once_and_keeps_capacity_limits_separate() -> Result<()> {
        let (_home, server) = delegate_fixture()?;
        let db = &server.store;
        let thread = db.create("Batch")?.id;
        db.admit(&thread, "request", "Start independent work")?;
        let running = db.todo_add(&thread, "References")?;
        let draft = db.todo_add(&thread, "Draft")?;
        let waiting = db.todo_add(&thread, "Needs input")?;
        let done = db.todo_add(&thread, "Verified")?;
        let first = db.todo_add(&thread, "Examples")?;
        let second = db.todo_add(&thread, "Parser")?;
        let overflow = db.todo_add(&thread, "Next")?;
        db.todo_state(&thread, done, "done", Some("Checked"))?;
        db.todo_spec(&thread, waiting, "Choose format", true)?;
        db.delegate(&thread, "local", &json!({"instruction":"Research","refs":[running]}), 4)?;
        let current = db.active_workers()?.pop().unwrap();
        db.checkpoint_worker(&current, Some(r#"{"overview":{"queued":false}}"#), &[])?;
        db.delegate_with_start(&thread, "local", &json!({
            "instruction":"Draft", "closes":[draft]
        }), 4, false, None)?;
        let defaults = server.settings.chat_defaults();
        let context = db.dispatch_context(&thread, &defaults)?;
        assert_eq!(context["thread_queue_free"], 2);
        assert_eq!(context["workspace_concurrency_limit"], 3);
        assert_eq!(context["jobs"][0]["state"], "running");
        assert_eq!(context["jobs"][0]["refs"], json!([running]));
        assert_eq!(context["jobs"][1]["state"], "draft");
        let args = json!({"jobs":[
            {"instruction":"Cover active item","closes":[running]},
            {"instruction":"Duplicate draft","closes":[draft]},
            {"instruction":"Still waiting","closes":[waiting]},
            {"instruction":"Already done","closes":[done]},
            {"instruction":"Examples","closes":[first],"fast":true},
            {"instruction":"Duplicate assignment","closes":[first]},
            {"instruction":"Invalid test","closes":[second],"test":{"argv":[],"timeout_ms":0}},
            {"instruction":"Parser","closes":[second]},
            {"instruction":"Above limit","closes":[overflow]},
        ]});
        let reply = call(&server, &thread, "delegate_batch", args.clone(), None)?;
        let retry = call(&server, &thread, "delegate_batch", args, None)?;
        for index in [0, 1, 2, 3, 5, 6, 8] {
            assert!(reply["results"][index]["error"].is_string(), "{reply}");
        }
        for index in [4, 7] {
            assert_eq!(reply["results"][index]["created"], true, "{reply}");
            assert_eq!(retry["results"][index]["created"], false);
            assert_eq!(retry["results"][index]["job_id"], reply["results"][index]["job_id"]);
        }
        assert_eq!(db.dispatch_context(&thread, &defaults)?["thread_queue_free"], 0);
        assert_eq!(db.active_workers()?.len(), 3);
        assert!(db.active_workers()?.iter().all(|job| !job.spec.contains("\"fast\"")));
        db.cancel_worker(&thread, &current.id)?;
        assert_eq!(db.dispatch_context(&thread, &defaults)?["thread_queue_free"], 0);
        db.finish_worker(&current, "cancelled", "", None, None, None)?;
        assert_eq!(db.dispatch_context(&thread, &defaults)?["thread_queue_free"], 1);
        assert_eq!(db.todo_list(&thread, true)?.iter().find(|t| t.id == done).unwrap().evidence.as_deref(), Some("Checked"));
        assert_eq!(db.todo_list(&thread, true)?.iter().find(|t| t.id == overflow).unwrap().state, "todo");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unlimited_admission_dispatches_multiple_batches_and_respects_dependencies() -> Result<()> {
        use std::collections::HashSet;

        let (home, server) = delegate_fixture()?;
        server.settings.save_chat_defaults(home.path(), None, Some(0), None)?;
        let db = &server.store;
        let thread = db.create("Independent work")?.id;
        db.admit(&thread, "request", "Start independent work")?;
        let call_tool = |name, args| call(&server, &thread, name, args, None);
        let batch = |jobs: &[Value]| call_tool("delegate_batch", json!({"jobs":jobs}));
        let jobs: Vec<_> = (1..=21).map(|index| {
            let text = format!("Independent task {index}");
            json!({"instruction":text,"new_todo":{"text":text}})
        }).collect();
        let context = || db.dispatch_context(&thread, &server.settings.chat_defaults());

        assert_eq!(context()?["thread_queue_free"], Value::Null);
        assert_eq!(context()?["workspace_concurrency_limit"], 3);
        assert!(batch(&jobs).is_err());
        assert!(db.todo_list(&thread, true)?.is_empty());
        let first = batch(&jobs[..16])?;
        assert!(first["results"].as_array().unwrap().iter().all(|job| job["created"] == true));
        let mut claimed = HashSet::new();
        let first_ready = db.dispatchable_workers(&claimed, 0)?;
        assert_eq!(first_ready.len(), 16);
        claimed.extend(first_ready.iter().map(|job| job.id.clone()));

        let second = batch(&jobs[16..])?;
        assert!(second["results"].as_array().unwrap().iter().all(|job| job["created"] == true));
        let second_ready = db.dispatchable_workers(&claimed, 0)?;
        assert_eq!(second_ready.len(), 5);
        claimed.extend(second_ready.into_iter().map(|job| job.id));
        assert_eq!(claimed.len(), 21);
        assert!(db.dispatchable_workers(&claimed, 0)?.is_empty());
        assert!(batch(&jobs[16..])?["results"].as_array().unwrap().iter()
            .all(|job| job["created"] == false));

        let parent = &first_ready[0];
        let failed_parent = &first_ready[1];
        let child = call_tool("delegate", json!({"instruction":"After success","after":[parent.id]}))?;
        let held = call_tool("delegate", json!({"instruction":"After failure","after":[failed_parent.id]}))?;
        let draft = call_tool("delegate", json!({"instruction":"Draft work","start":false}))?;
        assert_eq!(child["job"]["status"], "waiting_dependency");
        assert_eq!(held["job"]["status"], "waiting_dependency");
        assert_eq!(draft["job"]["status"], "draft");
        assert!(db.dispatchable_workers(&claimed, 0)?.is_empty());

        server.settings.save_chat_defaults(home.path(), None, Some(2), Some(0))?;
        assert_eq!(context()?["thread_queue_free"], 0);
        assert_eq!(context()?["workspace_concurrency_limit"], Value::Null);
        assert!(call_tool("delegate", json!({"instruction":"Beyond the restored finite limit"})).is_err());
        db.checkpoint_worker(parent, Some(r#"{"reported_outcome":"no_change"}"#), &[])?;
        db.finish_worker(parent, "completed", "", None, None, None)?;
        db.finish_worker(failed_parent, "failed", "", None, None, None)?;
        let held_id = held["job_id"].as_str().unwrap();
        assert_eq!(db.worker_status(&thread, Some(held_id))?[0].status, "dependency_held");
        assert!(db.dispatchable_workers(&claimed, 2)?.is_empty());

        server.settings.save_chat_defaults(home.path(), None, Some(0), None)?;
        call_tool("start_job", json!({"job_id":draft["job_id"]}))?;
        let ready = db.dispatchable_workers(&claimed, 0)?;
        assert_eq!(ready.iter().map(|job| job.id.as_str()).collect::<Vec<_>>(),
            [child["job_id"].as_str().unwrap(), draft["job_id"].as_str().unwrap()]);
        let snapshot = context()?;
        assert_eq!(snapshot["thread_queue_free"], Value::Null);
        assert_eq!(snapshot["workspace_concurrency_limit"], Value::Null);
        assert_eq!(snapshot["jobs"].as_array().unwrap().len(), 22);
        assert!(snapshot["jobs"].as_array().unwrap().iter()
            .any(|job| job["id"] == held_id && job["state"] == "dependency_held"));
        Ok(())
    }

    #[test]
    fn delegate_preserves_optional_fast_suggestions() -> Result<()> {
        let tools = definitions();
        let schema = &tools.iter().find(|tool| tool["name"] == "delegate").unwrap()["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["fast"]["type"], "boolean");
        let legacy: Delegate = serde_json::from_value(json!({"instruction":"Check"}))?;
        assert!(serde_json::to_value(legacy)?.get("fast").is_none());
        for fast in [true, false] {
            let spec: Delegate = serde_json::from_value(json!({
                "instruction":"Check", "role":"bulk", "model":"worker", "fast":fast
            }))?;
            let saved: Delegate = serde_json::from_str(&serde_json::to_string(&spec)?)?;
            assert_eq!(saved.fast, Some(fast));
        }
        assert!(serde_json::from_value::<Delegate>(json!({"instruction":"Check","fast":"yes"})).is_err());
        Ok(())
    }

    #[test]
    fn delegate_test_timeout_is_explicit_and_preserves_millisecond_limits() -> Result<()> {
        let tools = definitions();
        let schema = &tools.iter().find(|tool| tool["name"] == "delegate").unwrap()["inputSchema"];
        let test = &schema["properties"]["test"];
        assert_eq!(test["required"], json!(["argv", "timeout_ms"]));
        assert_eq!(test["properties"]["timeout_ms"]["minimum"], 1);
        assert!(test["properties"]["timeout_ms"]["description"].as_str().unwrap()
            .contains("600000 for 600 seconds"));

        for (field, millis) in [("timeout_ms", 600_000), ("timeout_ms", 1), ("timeout", 600)] {
            let mut args = json!({"instruction":"Check", "test":{"argv":["cargo","check"]}});
            args["test"][field] = json!(millis);
            let spec: Delegate = serde_json::from_value(args)?;
            let saved = serde_json::to_value(&spec)?;
            assert_eq!(saved["test"], json!({"argv":["cargo","check"], "timeout":millis}));
            let remote: super::super::Remote = serde_json::from_value(json!({
                "host":"h", "request":"r", "input":{}, "job":"j", "after":null, "output":"",
                "test":saved["test"]
            }))?;
            for reconcile in [None, Some(false), Some(true)] {
                let call = remote.submission(reconcile);
                let pinned: toryo_core::TestSpec = serde_json::from_value(call["test"].clone())?;
                assert_eq!(pinned.timeout, millis);
            }
        }
        assert!(serde_json::from_value::<Delegate>(json!({
            "instruction":"Check", "test":{"argv":["check"],"timeout":600,"timeout_ms":600000}
        })).is_err());
        Ok(())
    }

    #[test]
    fn delegate_accepts_legacy_calls_and_lists_optional_todo_ids() -> Result<()> {
        let tools = definitions();
        let schema = &tools.iter().find(|tool| tool["name"] == "delegate").unwrap()["inputSchema"];
        assert_eq!(schema["required"], json!(["instruction"]));
        let legacy: Delegate = serde_json::from_value(json!({"instruction":"Existing call"}))?;
        let legacy = serde_json::to_value(legacy)?;
        assert!(legacy.get("commit_message").is_none());
        assert!(legacy.get("after").is_none() && legacy.get("allow_duplicate").is_none());
        assert_eq!(schema["properties"]["after"]["items"]["type"], "string");
        assert_eq!(schema["properties"]["allow_duplicate"]["default"], false);
        assert_eq!(schema["properties"]["commit_message"]["type"], "string");
        for link in ["closes", "refs"] {
            assert!(legacy.get(link).is_none());
            assert_eq!(schema["properties"][link], json!({"type":"array","items":{"type":"integer"}}));
        }
        let linked: Delegate = serde_json::from_value(
            json!({"instruction":"Linked call", "closes":[1, 2], "refs":[3], "commit_message":"Subject\n\nBody"}),
        )?;
        assert_eq!(linked.commit_message.as_deref(), Some("Subject\n\nBody"));
        assert_eq!(linked.closes, [1, 2]);
        assert_eq!(linked.refs, [3]);
        Ok(())
    }
}
