//! Job-scoped worker reports and optional owner-selected tests.
#[cfg(all(windows, test))]
mod windows_tests;

use crate::agent::{AgentCommand, AgentRun};
use crate::store::JobEntry;
use crate::*;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use rand::Rng;
use serde_json::{json, Value};
use tokio::net::TcpListener;

pub(crate) const REPORT_INSTRUCTIONS: &str = "Call report_milestone at meaningful milestones. \
Call report_outcome exactly once when you finish the job, before your final response, including \
when no changes were needed (no_change) or work failed (failed, with a reason). Use a unique \
request_id for each report and reuse it if you retry that report. Give a short summary and an \
evidence list of {kind, id} references, or an empty list when no evidence is available. \
For a follow-up instruction, report a fresh outcome with a new request_id covering the updated job.";

#[derive(Clone)]
struct BuildTool {
    // Cloned by every request for one job attempt. Other jobs keep their
    // independent build slots and candidate verification is never skipped.
    running: Arc<tokio::sync::Mutex<TestSession>>,
    inner: Arc<Inner>,
    entry: JobEntry,
    test: TestSpec,
    stop: StopToken,
    allow_network: bool,
}

#[derive(Debug, Default)]
struct TestSession {
    receipt: Option<TestReceipt>,
    #[cfg(target_os = "macos")]
    cargo: macos::cargo_reuse::Session,
}

/// One acknowledgement per worker turn. Retrying a lost response refers to
/// the original execution, never a new assessment of external dependencies.
#[derive(Debug)]
struct TestReceipt {
    id: String,
    attempt: (AgentInputId, AgentPermissionRevision),
    test: TestSpec,
    digest: [u8; 32],
    execution: WorkspaceExecution,
    environment: [u8; 32],
    started: Time,
    finished: Time,
}

// Only the runner's path/toolchain selectors enter the digest. Never store
// credentials, inherited environment strings or the command's output here.
fn test_environment() -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for key in [
        "PATH",
        "HOME",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "TORYO_RUST_TOOLCHAIN",
        "TORYO_LEAN_TOOLCHAIN",
    ] {
        if let Some(value) = std::env::var_os(key) {
            let bytes = value.as_encoded_bytes();
            hash.update(key);
            hash.update(bytes.len().to_le_bytes());
            hash.update(bytes);
        }
    }
    hash.finalize().into()
}

impl BuildTool {
    fn attempt(&self) -> Option<(AgentInputId, AgentPermissionRevision)> {
        let runtime = self.inner.lock().ok()?;
        let job = &self.entry.job;
        let saved = runtime.state.job(&job.actor, &job.id).ok()?;
        let agent = saved.agent.as_ref()?;
        if !cfg!(unix)
            || self.allow_network
            || self.stop.reason().is_some()
            || saved.job.state != JobState::Running
            || saved.job.input != job.input
            || agent.shared_test.as_ref() != Some(&self.test)
        {
            return None;
        }
        agent
            .current_test_attempt()
            .filter(|(_, grant)| !grant.permissions.allow_network)
    }
}

impl TestReceipt {
    fn matches(&self, tool: &BuildTool, id: &str, work: &std::path::Path) -> bool {
        self.id == id
            && self.test == tool.test
            && self.environment == test_environment()
            && Some(self.attempt) == tool.attempt()
            && tool
                .inner
                .runner
                .configured_test_start_error(&self.test.argv[0])
                .is_none()
            && build_copies::worker_digest(work).is_ok_and(|digest| digest == self.digest)
            && tool
                .inner
                .test_execution(&tool.entry, &tool.test, &tool.stop)
                .is_ok_and(|execution| execution == self.execution)
            && Some(self.attempt) == tool.attempt()
    }
}

#[derive(Clone)]
struct WorkerTools {
    inner: Arc<Inner>,
    job: JobId,
    command: AgentInputId,
    build: Option<BuildTool>,
    bearer: String,
}

pub(crate) struct Server {
    pub connection: AgentMcpConnection,
    pub tools: Vec<String>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    pub(crate) async fn bind(
        run: &AgentRun<'_>,
        command: &AgentCommand,
        test: Option<&TestSpec>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| e.to_string())?;
        let url = format!(
            "http://{}/mcp",
            listener.local_addr().map_err(|e| e.to_string())?
        );
        let bearer = format!(
            "{:032x}{:032x}",
            rand::thread_rng().gen::<u128>(),
            rand::thread_rng().gen::<u128>()
        );
        let build = test.map(|test| BuildTool {
            running: Arc::default(),
            inner: run.inner.clone(),
            entry: run.entry.clone(),
            test: test.clone(),
            stop: run.stop.clone(),
            allow_network: command.grant.permissions.allow_network,
        });
        let tools = tool_catalog(test)
            .into_iter()
            .map(|tool| tool["name"].as_str().expect("tool name").to_owned())
            .collect();
        let state = WorkerTools {
            inner: run.inner.clone(),
            job: run.entry.job.id.clone(),
            command: command.id,
            build,
            bearer: bearer.clone(),
        };
        let app = Router::new().route("/mcp", post(handle)).with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            connection: AgentMcpConnection { url, bearer },
            tools,
            task,
        })
    }
}

fn tool_catalog(test: Option<&TestSpec>) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name":"report_milestone",
            "description":"Record a meaningful milestone for this job attempt. Supply both step and total or omit both.",
            "inputSchema":{"type":"object","additionalProperties":false,
                "required":["request_id","message"],"properties":{
                    "request_id":{"type":"string","minLength":1},"message":{"type":"string","minLength":1},
                    "step":{"type":"integer","minimum":0},"total":{"type":"integer","minimum":0}
                }}
        }),
        json!({
            "name":"report_outcome",
            "description":"Record the final outcome for this job attempt. Failed requires a reason.",
            "inputSchema":{"type":"object","additionalProperties":false,
                "required":["request_id","outcome","summary","evidence"],"properties":{
                    "request_id":{"type":"string","minLength":1},
                    "outcome":{"type":"string","enum":["succeeded","failed","no_change","cancelled"]},
                    "summary":{"type":"string","minLength":1},"reason":{"type":"string"},
                    "commit_subject":{"type":"string","description":"For saved changes, propose a concise English Git commit subject in the imperative, up to 72 characters. An explicit delegated commit message takes precedence."},
                    "evidence":{"type":"array","items":{"type":"object","additionalProperties":false,
                        "required":["kind","id"],"properties":{"kind":{"type":"string","minLength":1},"id":{"type":"string","minLength":1}}}}
                }}
        }),
    ];
    if let Some(test) = test {
        tools.push(json!({"name":"run_tests",
            "description":format!(
                "Run the owner-selected tests on a copy of this job's current files in the shared build environment. \
                 Command timeout is {} ms, excluding the build queue and source copy. \
                 Use a unique request_id to retry a lost response for the same offline check. \
                 Omit it or change it to force a fresh run, including after any environment change.", test.timeout
            ),
            "inputSchema":{"type":"object","properties":{
                "request_id":{"type":"string","minLength":1,"maxLength":128}
            },"additionalProperties":false}}));
    }
    tools
}

#[test]
fn run_tests_discloses_the_pinned_timeout_without_an_override() {
    let test = TestSpec {
        argv: vec!["check".into()],
        timeout: 600,
    };
    assert!(!tool_catalog(None)
        .iter()
        .any(|tool| tool["name"] == "run_tests"));
    let tools = tool_catalog(Some(&test));
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "run_tests")
        .unwrap();
    assert!(tool["description"].as_str().unwrap().contains("600 ms"));
    assert_eq!(
        tool["inputSchema"]["properties"],
        json!({
            "request_id":{"type":"string","minLength":1,"maxLength":128}
        })
    );
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
}

async fn handle(
    State(tools): State<WorkerTools>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Response {
    if headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        != Some(&tools.bearer)
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(id) = input.get("id") else {
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match (input["method"].as_str(), input["params"]["name"].as_str()) {
        (Some("initialize"), _) => json!({
            "protocolVersion":input["params"]["protocolVersion"], "capabilities":{"tools":{}},
            "serverInfo":{"name":"toryo","version":env!("CARGO_PKG_VERSION")}
        }),
        (Some("ping"), _) => json!({}),
        (Some("tools/list"), _) => {
            json!({"tools":tool_catalog(tools.build.as_ref().map(|build| &build.test))})
        }
        (Some("tools/call"), Some(name @ ("report_milestone" | "report_outcome"))) => {
            let name = name.to_owned();
            let args = input["params"]["arguments"].clone();
            let report = tokio::task::spawn_blocking(move || {
                tools.inner.record_worker_report(&tools.job, tools.command, &name, &args)
            })
            .await
            .unwrap_or_else(|_| Err(Error::Unavailable.into()));
            let (failed, content) = match report {
                Ok(()) => (false, json!({"accepted":true})),
                Err(error) => (true, json!({"code":error.code(),"message":error.to_string()})),
            };
            json!({"content":[{"type":"text","text":content.to_string()}],"isError":failed})
        }
        (Some("tools/call"), Some("run_tests")) if tools.build.is_some() => {
            let request = input["params"]["arguments"].as_object()
                .filter(|args| args.len() == 1)
                .and_then(|args| args.get("request_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty() && id.chars().count() <= 128)
                .map(str::to_owned);
            run_tests(tools.build.expect("run_tests is enabled"), request).await
        }
        _ => return Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown MCP operation"}})).into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}

fn admit_test(
    running: Arc<tokio::sync::Mutex<TestSession>>,
) -> Result<tokio::sync::OwnedMutexGuard<TestSession>, Value> {
    // Do not enqueue another copy while the first call is running.
    running.try_lock_owned().map_err(|_| json!({"isError":true, "content":[{"type":"text","text":
        "Tests are already running for this job. Wait for that result. If files changed, run tests again afterwards."}]}))
}

#[test]
fn duplicate_test_skips_only_the_same_inflight_job() {
    let running: Arc<tokio::sync::Mutex<TestSession>> = Arc::default();
    let guard = admit_test(running.clone()).unwrap();
    let duplicate = admit_test(running.clone()).unwrap_err();
    assert_eq!(duplicate["isError"], true);
    assert!(admit_test(Arc::default()).is_ok());
    drop(guard);
    assert!(admit_test(running).is_ok());
}

#[cfg(all(test, unix))]
fn offline_worker(core: &ToryoCore, mut entry: JobEntry, test: TestSpec) -> BuildTool {
    let request: AgentRequest = serde_json::from_value(json!({
        "workspace":entry.job.ws, "snapshot":entry.job.input.id, "adapter":"codex",
        "model":"ordinary", "instruction":"fixture", "permissions":{"mode":"Writable"}
    }))
    .unwrap();
    let mut agent = agent::AgentEntry::new(request.clone(), request.model.clone());
    agent.shared_test = Some(test.clone());
    agent.active = Some((
        AgentInputId(1),
        AgentPermissionRevision {
            revision: 1,
            permissions: request.permissions,
        },
    ));
    entry.agent = Some(agent);
    core.inner
        .lock()
        .unwrap()
        .state
        .jobs
        .insert(entry.job.id.clone(), entry.clone());
    BuildTool {
        running: Arc::default(),
        inner: core.inner.clone(),
        entry,
        test,
        stop: StopToken::default(),
        allow_network: false,
    }
}

#[cfg(all(test, target_os = "macos"))]
#[tokio::test]
async fn cargo_reuse_fresh_mcp_requests_run_tests_and_new_attempt_starts_cold() {
    use macos::cargo_reuse::tests::{check, Fixture};
    let fixture = Fixture::new();
    let worker = || offline_worker(&fixture.core, fixture.entry.clone(), fixture.test.clone());
    let tool = worker();
    for (id, worker, fresh) in [
        ("one", tool.clone(), 0),
        ("two", tool.clone(), 4),
        ("three", worker(), 0),
    ] {
        let result = run_tests(worker, Some(id.into())).await;
        assert_eq!(result["isError"], false, "{result}");
        let report = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        check(&report, fresh, true);
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn run_tests_retries_one_success_only_for_the_same_offline_attempt() {
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (core, entry, mut test, _) = shared_build::timeout_tests::setup(&root);
    test.argv[0] = "receipt".into();
    let dir = core.inner.store.job(&entry);
    let work = dir.join("work");
    fs::create_dir_all(&work).unwrap();
    let source = work.join("source");
    fs::write(&source, "pass").unwrap();
    let tool = offline_worker(&core, entry, test);
    let count = || fs::read_dir(dir.join("tests")).unwrap().count();
    let retry = || run_tests(tool.clone(), Some("same".into()));
    assert_eq!(retry().await["isError"], false);
    let repeated = retry().await;
    assert_eq!(repeated["isError"], false);
    let message = repeated["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(message).unwrap()["reused"],
        true
    );
    assert!(!message.contains("private output"));
    assert_eq!(count(), 1);

    {
        let mut guard = tool.running.lock().await;
        let receipt = guard.receipt.as_mut().unwrap();
        assert!(!receipt.matches(&tool, "other", &work));
        receipt.environment[0] ^= 1;
        assert!(!receipt.matches(&tool, "same", &work));
        receipt.environment[0] ^= 1;
        receipt.attempt.1.revision += 1;
        assert!(!receipt.matches(&tool, "same", &work));
        receipt.attempt.1.revision -= 1;
        let mut changed = tool.clone();
        changed.test.timeout += 1;
        assert!(!receipt.matches(&changed, "same", &work));
        let dependency = work.join("Cargo.lock");
        fs::write(&dependency, "changed dependency").unwrap();
        assert!(!receipt.matches(&tool, "same", &work));
        fs::remove_file(dependency).unwrap();
        assert!(receipt.matches(&tool, "same", &work));
    }

    fs::write(&source, "fail").unwrap();
    assert_eq!(retry().await["isError"], true);
    assert_eq!(retry().await["isError"], true);
    assert_eq!(count(), 3);
    fs::write(&source, "pass").unwrap();
    assert_eq!(retry().await["isError"], false);
    assert_eq!(run_tests(tool.clone(), None).await["isError"], false);
    assert_eq!(count(), 5);
    assert_eq!(retry().await["isError"], false);
    tool.stop.request(StopReason::Cancel);
    assert_eq!(retry().await["isError"], true);
    assert_eq!(count(), 6);
    core.shutdown().unwrap();
}

async fn run_tests(tool: BuildTool, request: Option<String>) -> Value {
    let guard = match admit_test(tool.running.clone()) {
        Ok(guard) => guard,
        Err(message) => return message,
    };
    let inner = tool.inner.clone();
    let job = tool.entry.job.id.clone();
    let task = tokio::task::spawn_blocking(move || {
        // A disconnected client must not release the slot mid-build.
        let mut guard = guard;
        let dir = tool.inner.store.job(&tool.entry);
        let work = dir.join("work");
        if let (Some(id), Some(receipt)) = (&request, &guard.receipt) {
            if receipt.matches(&tool, id, &work) {
                return Ok((
                    false,
                    json!({
                        "passed":true, "outcome":"Exit(0)", "reused":true,
                        "started":receipt.started, "finished":receipt.finished
                    })
                    .to_string(),
                ));
            }
        }
        guard.receipt = None;
        let attempt = request
            .as_ref()
            .and_then(|_| tool.attempt())
            .map(|a| (a, test_environment()));
        let mut next = None;
        // Move the one-shot seed out before even preflight. An error, stop
        // or failed result must not leave a previous success available.
        #[cfg(target_os = "macos")]
        let mut cargo = std::mem::take(&mut guard.cargo);
        let report = tool
            .inner
            .test_tree(
                &tool.entry,
                &work,
                &dir.join("tests"),
                &tool.test,
                &tool.stop,
                tool.allow_network,
                #[cfg(target_os = "macos")]
                (!tool.allow_network).then_some(&mut cargo),
            )
            .map(|(report, copy)| {
                if let (true, Some(id), Some((attempt, environment)), Some(copy)) =
                    (report.passed, request, attempt, copy)
                {
                    if !copy.execution.policy.allow_network
                        && !copy.execution.policy.allow_local_connections
                    {
                        next = Some(TestReceipt {
                            id,
                            attempt,
                            environment,
                            test: tool.test.clone(),
                            digest: copy.digest,
                            execution: copy.execution,
                            started: report.started,
                            finished: report.finished,
                        });
                    }
                }
                report
            });
        let result = match &report {
            Ok(report) => (!report.passed, json!(report).to_string()),
            Err(error) => (true, error.to_string()),
        };
        tool.inner
            .record_configured_test(&tool.entry.job.id, report.ok())?;
        guard.receipt = next;
        #[cfg(target_os = "macos")]
        if !result.0 && tool.stop.reason().is_none() {
            guard.cargo = cargo;
        }
        Ok::<_, Error>(result)
    })
    .await;
    let (failed, message) = match task {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => (true, error.to_string()),
        Err(error) => {
            let _ =
                tokio::task::spawn_blocking(move || inner.record_configured_test(&job, None)).await;
            (true, error.to_string())
        }
    };
    json!({"content":[{"type":"text","text":message}],"isError":failed})
}
