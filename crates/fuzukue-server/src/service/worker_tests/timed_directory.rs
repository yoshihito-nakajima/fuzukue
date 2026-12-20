use super::*;
use fuzukue_server_protocol::negotiation::{
    AGENT_START_DEADLINE, DIRECTORY_JOB, DIRECTORY_MODE, Hello, INTEGRATION_PREFLIGHT,
    INTEGRATION_QUEUE, JOB_ORCHESTRATION,
};

const WORKSPACE: &str = "workspace-0000000000000001";
const PROMOTED: &str = "tested-commit";
const CAPS: &[&str] = &[
    DIRECTORY_JOB,
    DIRECTORY_MODE,
    AGENT_START_DEADLINE,
    fuzukue_server_protocol::negotiation::AGENT_DEADLINE_EXTENSION,
    toryo_core::local::TIMED_DIRECTORY_DEVELOPMENT,
    INTEGRATION_PREFLIGHT,
    INTEGRATION_QUEUE,
    JOB_ORCHESTRATION,
];

fn test_spec() -> Value {
    json!({"argv":["fixture-check", "file with spaces", "$literal"],"timeout":1234})
}

struct Fixture {
    home: tempfile::TempDir,
    path: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("Synthetic Project");
        fs::create_dir(&path)?;
        let fixture = Self { home, path };
        fs::write(fixture.file("workspace"), WORKSPACE)?;
        fs::write(fixture.file("parent-workspace"), WORKSPACE)?;
        fs::write(fixture.file("parent-commit"), PROMOTED)?;
        fixture.reply(
            "review-workspace",
            "workspace_info",
            json!(toryo_core::Workspace {
                id: toryo_core::WorkspaceId(WORKSPACE.into()),
                repo: toryo_core::RepoId("fixture".into()),
                root: fixture.path.clone(),
                settings: toryo_core::RunSettings::default(),
                state: toryo_core::WorkspaceState::Closed,
            }),
        )?;
        fixture.reply(
            "policy",
            "workspace_execution",
            json!({
                "policy":{"workspace":WORKSPACE, "host":"developer", "backend":"fixture",
                    "runner":"macos-seatbelt", "revision":1, "mode":"Writable",
                    "capabilities":toryo_core::IsolationCapabilities::default(),
                    "controls":[], "unavailable":null},
                "approval_required":true, "approved":false,
            }),
        )?;
        let event = |cursor, outcome: &str, result| {
            json!({
                "type":"integration.outcome", "event_id":format!("fixture-{cursor}"), "cursor":cursor,
                "integration_id":"fixture-integration", "job_id":"remote-1", "attempt":1,
                "outcome":outcome, "summary":outcome, "result":result,
            })
        };
        fixture.reply(
            "promoted",
            "integration",
            json!({
                "id":"fixture-integration", "state":"promoted", "bundle":null,
                "events":[event(1, "tests_passed", PROMOTED), event(2, "promoted", PROMOTED)],
            }),
        )?;
        fixture.reply(
            "failed-integration",
            "integration",
            json!({
                "id":"fixture-integration", "state":"tests_failed", "bundle":null,
                "events":[event(1, "tests_failed", PROMOTED)],
            }),
        )?;
        fixture.reply("changed-result", "agent_result", json!({
            "job":{"job":"remote-1","end":{"Exit":0},"changed":true,
                "worker_reports":{"outcome":{"outcome":"succeeded","summary":"Synthetic edit"}}},
            "configured_test":{"outcome":"Exit(0)","passed":true,"started":1,"finished":2,
                "log_directory":"synthetic","stdout":"","stderr":""},
        }))?;
        Ok(fixture)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.home.path().join(format!("calls.{name}"))
    }

    fn flag(&self, name: &str, value: &str) -> Result<()> {
        Ok(fs::write(self.file(name), value)?)
    }

    fn reply(&self, name: &str, kind: &str, value: Value) -> Result<()> {
        self.flag(name, &format!("{}\n", json!({"type":kind,"value":value})))
    }

    fn server(&self, caps: &[&str], defaults: &str) -> Result<Arc<Server>> {
        let offer = Hello::local(caps);
        let ack = offer.negotiate(&offer).unwrap();
        let greeting = format!(
            "printf '%s\\n' '{}'\nIFS= read -r hello || exit 1\nprintf '%s\\n' '{}'",
            json!({"type":"authenticated","hello":offer}),
            json!({"type":"hello_ack","value":ack}),
        );
        let mut server = fake_server_with_config(
            self.home.path(),
            r#"
printf '%s\n' "$request" >> "$2.frames"
case "$request" in
    *'"op":"open_directory"'*)
        ws=$(cat "$2.workspace")
        if [ -f "$2.review" ] && [ ! -f "$2.approved" ]; then
            printf '{"type":"error","value":{"WorkspaceApprovalRequired":"%s"}}\n' "$ws"
        else
            printf '{"type":"workspace_info","value":{"id":"%s"}}\n' "$ws"
        fi ;;
    *'"op":"get_workspace"'*) cat "$2.review-workspace" ;;
    *'"op":"workspace_execution"'*) cat "$2.policy" ;;
    *'"op":"approve_weak_isolation"'*) touch "$2.approved"; cat "$2.review-workspace" | sed 's/"workspace_info"/"workspace"/' ;;
    *'"op":"observe_workspace"'*)
        printf '{"type":"version","value":{"id":"snapshot","ws":"%s","base_commit":"base"}}\n' "$(cat "$2.workspace")" ;;
    *'"op":"observe_promotion"'*)
        printf '{"type":"version","value":{"id":"promoted-snapshot","ws":"%s","base_commit":"%s"}}\n' "$(cat "$2.parent-workspace")" "$(cat "$2.parent-commit")" ;;
    *'"op":"integration_preflight"'*) echo '{"type":"integration_preflight","value":null}' ;;
    *'"op":"develop_directory"'*)
        printf '%s\n' "$request" >> "$2.submissions"
        id=$(wc -l < "$2.submissions" | tr -d ' ')
        if [ -f "$2.lose-receipt" ]; then exit 0; fi
        printf '{"type":"accepted","value":{"accepted":{"id":"remote-%s"}}}\n' "$id" ;;
    *'"op":"reconcile_development"'*)
        echo '{"type":"agent_submission","value":{"accepted":{"id":"remote-1"}}}' ;;
    *'"op":"extend_agent_deadline"'*) echo '{"type":"agent_deadline_extended"}' ;;
    *'"op":"submit_directory_job"'*) echo '{"type":"accepted","value":{}}' ;;
    *'"op":"events"'*) echo '{"type":"end"}' ;;
    *'"op":"status"'*) echo '{"type":"agent_status","value":{}}' ;;
    *'"op":"result"'*)
        if [ -f "$2.no-change-failed-test" ]; then cat "$2.no-change-failed-test"; exit 0; fi
        case "$request" in
            *'"job":"remote-1"'*)
                if [ -f "$2.changed" ]; then cat "$2.changed-result"; exit 0; fi
                if [ -f "$2.worker-failed" ]; then
                    echo '{"type":"agent_result","value":{"job":{"job":"remote-1","changed":false,"end":{"Exit":1},"worker_reports":{"outcome":{"outcome":"failed"}}}}}'
                    exit 0
                fi
                id=remote-1 ;;
            *) id=remote-$(wc -l < "$2.submissions" | tr -d ' ') ;;
        esac
        printf '{"type":"agent_result","value":{"job":{"job":"%s","changed":false,"end":{"Exit":0},"worker_reports":{"outcome":{"outcome":"no_change","summary":"Synthetic check"}}}}}\n' "$id" ;;
    *'"op":"git_result"'*) echo '{"type":"error","value":"NotFound"}' ;;
    *'"op":"integration"'*)
        if [ -f "$2.disconnect-integration" ]; then exit 0; fi
        if [ -f "$2.fail-test" ]; then cat "$2.failed-integration"; else cat "$2.promoted"; fi ;;
    *) exit 4 ;;
esac"#,
            "",
            &greeting,
        )?;
        let route = server.settings.workspace(None)?;
        server.settings = toml::from_str(&format!(
            "[models]\nfront='fixture'\n[toryo]\nhost='developer'\nbridge={:?}\nsocket={:?}\nowner_key_file={:?}\nproject_model='fixture'\nwritable=true\n{defaults}",
            route.bridge, route.socket, route.owner_key_file,
        ))?;
        Ok(Arc::new(server))
    }

    fn calls(&self, op: &str) -> Result<Vec<Value>> {
        if !self.file("frames").exists() {
            return Ok(Vec::new());
        }
        let frames = fs::read_to_string(self.file("frames"))?;
        let frames = frames
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        Ok(frames
            .into_iter()
            .map(|frame| frame.get("call").unwrap_or(&frame["command"]).clone())
            .filter(|call| call["op"] == op)
            .collect())
    }

    fn grant(&self) -> Value {
        json!({"working_directory":self.path, "workspace":"developer",
            "test":{"argv":test_spec()["argv"],"timeout_ms":1234}})
    }

    async fn post(
        &self,
        server: &Arc<Server>,
        mode: PermissionMode,
        suffix: &str,
    ) -> Result<String> {
        let thread = server
            .store
            .create_with_permission("Synthetic timed directory", mode)?
            .id;
        let first = server.store.todo_add(&thread, "First fixture")?;
        let second = server.store.todo_add(&thread, "Second fixture")?;
        let request = Request::PostMessage {
            thread_id: thread.clone(),
            client_request_id: "direct".into(),
            text: format!("/timed-work 60 ref:#{first} #{second}{suffix}"),
            attachment_ids: Vec::new(),
            queue_if_busy: false,
        };
        assert!(matches!(
            server.dispatch(request)?,
            Response::Accepted { .. }
        ));
        jobs::run_desk(server, server.store.active_turn(&thread)?.unwrap()).await?;
        Ok(thread)
    }

    async fn start(&self, server: &Arc<Server>, mode: PermissionMode) -> Result<String> {
        let thread = self
            .post(server, mode, &format!(" -- {}", self.grant()))
            .await?;
        assert!(
            server.store.timed_work_status(&thread)?.is_some(),
            "{:?}",
            replies(server, &thread)?
        );
        Ok(thread)
    }
}

fn next(server: &Server) -> Result<crate::store::WorkerJob> {
    let ready = server.store.dispatchable_workers(&Default::default(), 1)?;
    assert_eq!(ready.len(), 1);
    Ok(ready.into_iter().next().unwrap())
}

async fn dispatch(server: &Arc<Server>) -> Result<()> {
    let mut workers = WorkerAttempts::default();
    let job = next(server)?;
    workers.start(server, job, &watch::channel(false).0);
    let (_, retry) = tokio::time::timeout(Duration::from_secs(10), workers.tasks.join_next())
        .await?
        .unwrap()?;
    assert!(!retry);
    Ok(())
}

async fn await_review(
    server: &Server,
    thread: &str,
    job: &str,
    task: &mut tokio::task::JoinHandle<Result<()>>,
) -> Result<String> {
    let mut changes = server.subscribe_changes();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(id) = server.store.pending_directory_card(job)? {
                return Ok(id);
            }
            tokio::select! {
                _ = changes.changed() => (),
                result = &mut *task => panic!("directory review did not open: {result:?}\n{}",
                    server.store.timed_work_status(thread)?.unwrap()),
            }
        }
    })
    .await?
}

fn replies(server: &Server, thread: &str) -> Result<Vec<String>> {
    Ok(server
        .store
        .events_after(thread, 0)?
        .into_iter()
        .filter_map(|event| match event.body {
            EventBody::ReplyDelta { text, .. } => Some(text),
            _ => None,
        })
        .collect())
}

fn deadline(server: &Server, thread: &str) -> Result<i64> {
    Ok(
        server.store.timed_work_status(thread)?.unwrap()["deadline_ms"]
            .as_i64()
            .unwrap(),
    )
}

fn report_once(server: &Server, thread: &str, end: i64) -> Result<String> {
    server.store.tick_timed_work(end)?;
    assert!(!server.store.tick_timed_work(end + 1)?);
    let reports: Vec<_> = replies(server, thread)?
        .into_iter()
        .filter(|reply| reply.contains("時間指定作業の最終報告"))
        .collect();
    assert_eq!(reports.len(), 1);
    Ok(reports.into_iter().next().unwrap())
}

#[tokio::test]
async fn timed_work_directory_runs_changed_refs_tested_integration_and_idle_successor_after_restart()
-> Result<()> {
    let fixture = Fixture::new()?;
    fixture.flag("changed", "")?;
    fixture.flag("disconnect-integration", "")?;
    let server = fixture.server(CAPS, "")?;
    assert!(
        server
            .settings
            .workspace(None)?
            .project_workspace
            .is_empty()
    );
    assert!(server.settings.workspace(None)?.test.is_none());
    let thread = fixture.start(&server, PermissionMode::AcceptEdits).await?;
    let end = deadline(&server, &thread)?;
    let first = next(&server)?;
    let error = jobs::run_worker(&server, &first, watch::channel(false).1)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("bridge closed"), "{error:#}");
    assert_eq!(
        server.store.timed_work_status(&thread)?.unwrap()["stages"][1]["state"],
        "waiting_dependency"
    );
    drop(server);

    fs::remove_file(fixture.file("disconnect-integration"))?;
    let server = fixture.server(CAPS, "")?;
    assert_eq!(next(&server)?.id, first.id);
    dispatch(&server).await?;
    assert!(server.store.active_turn(&thread)?.is_none());
    assert_eq!(
        server.store.timed_work_status(&thread)?.unwrap()["stages"][0]["integration"],
        "integrated"
    );
    dispatch(&server).await?;
    assert!(server.store.active_workers()?.is_empty());
    let submissions = fixture.calls("develop_directory")?;
    assert_eq!(submissions.len(), 2);
    for call in &submissions {
        assert_eq!(call["path"], json!(fixture.path));
        assert_eq!(call["test"], test_spec());
        assert_eq!(call["input"]["workspace"], WORKSPACE);
        assert_eq!(call["input"]["start_before_ms"], end);
        let input: toryo_core::AgentRequest = serde_json::from_value(call["input"].clone())?;
        assert!(!input.start_expired_at(toryo_core::Time(end as u64 - 1)));
        assert!(input.start_expired_at(toryo_core::Time(end as u64)));
    }
    assert_eq!(submissions[1]["parent"], "remote-1");
    assert_eq!(submissions[1]["input"]["snapshot"], "promoted-snapshot");
    assert_eq!(
        fixture.calls("integration")?[1]["config"]["test"],
        test_spec()
    );
    assert!(fixture.calls("integration")?[1]["config"]["branch"].is_null());
    assert_eq!(server.store.todo_list(&thread, false)?[0].id, 1);
    assert!(report_once(&server, &thread, end)?.contains("部分作業"));
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_no_change_advances_with_its_own_test_and_no_default_fallback()
-> Result<()> {
    let fixture = Fixture::new()?;
    let server = fixture.server(
        CAPS,
        r#"
project_workspace = "unrelated"
test = { argv = ["unrelated-test"], timeout_ms = 999 }
integration_branch = "unrelated-branch"
"#,
    )?;
    let thread = fixture.start(&server, PermissionMode::AcceptEdits).await?;
    dispatch(&server).await?;
    dispatch(&server).await?;
    assert!(fixture.calls("integration")?.is_empty());
    assert!(fixture.calls("observe_promotion")?.is_empty());
    assert!(
        fixture
            .calls("open_directory")?
            .iter()
            .all(|call| call["approval_workspace"].is_null())
    );
    assert!(
        fixture
            .calls("develop_directory")?
            .iter()
            .all(|call| call["test"] == test_spec() && call["input"]["workspace"] == WORKSPACE)
    );
    assert_eq!(
        server.store.timed_work_status(&thread)?.unwrap()["pending_todo_ids"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_rejects_incomplete_and_ambiguous_grants_before_dispatch() -> Result<()>
{
    let fixture = Fixture::new()?;
    let server = fixture.server(
        CAPS,
        "project_workspace='unrelated'\ntest={argv=['unrelated'],timeout=99}\n",
    )?;
    let cases = [
        r#"{"working_directory":"/tmp/Synthetic Project"}"#,
        r#"{"test":{"argv":["fixture"],"timeout_ms":1000}}"#,
        r#"{"working_directory":"relative","test":{"argv":["fixture"],"timeout_ms":1000}}"#,
        r#"{"working_directory":"/tmp/a","working_directory":"/tmp/b","test":{"argv":["fixture"],"timeout_ms":1000}}"#,
        r#"{"working_directory":"/tmp/a","test":{"argv":[],"timeout_ms":1000}}"#,
        r#"{"working_directory":"/tmp/a","test":{"argv":["fixture"],"timeout_ms":0}}"#,
        r#"{"working_directory":"/tmp/a","test":{"argv":["fixture"],"timeout":1000}}"#,
        r#"{"working_directory":"/tmp/a","test":{"argv":["fixture"],"timeout_ms":1000,"timeout_ms":2}}"#,
        r#"{"working_directory":"/tmp/a","test":{"argv":["fixture"],"timeout_ms":1000}} #3"#,
    ];
    for grant in cases {
        let thread = fixture
            .post(
                &server,
                PermissionMode::AcceptEdits,
                &format!(" -- {grant}"),
            )
            .await?;
        assert!(
            server.store.worker_status(&thread, None)?.is_empty(),
            "{grant}"
        );
        assert!(
            server.store.timed_work_status(&thread)?.is_none(),
            "{grant}"
        );
        assert!(
            replies(&server, &thread)?[0].contains("working_directory"),
            "{grant}"
        );
    }
    assert!(!fixture.file("frames").exists());
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_does_not_advance_after_worker_or_integration_failure_or_hold()
-> Result<()> {
    for failure in ["worker-failed", "fail-test", "hold", "stop"] {
        let fixture = Fixture::new()?;
        let server = fixture.server(CAPS, "")?;
        let thread = fixture.start(&server, PermissionMode::AcceptEdits).await?;
        if failure == "hold" {
            server.store.todo_spec(&thread, 1, "", true)?;
            server.store.todo_spec(&thread, 1, "", false)?;
        } else if failure == "stop" {
            assert!(matches!(
                server.dispatch(Request::PostMessage {
                    thread_id: thread.clone(),
                    client_request_id: "stop".into(),
                    text: "/timed-work stop".into(),
                    attachment_ids: Vec::new(),
                    queue_if_busy: false,
                })?,
                Response::Accepted { .. }
            ));
            jobs::run_desk(&server, server.store.active_turn(&thread)?.unwrap()).await?;
        } else {
            fixture.flag(failure, "")?;
            if failure == "fail-test" {
                fixture.flag("changed", "")?;
            }
            dispatch(&server).await?;
        }
        assert!(server.store.active_workers()?.is_empty(), "{failure}");
        assert_eq!(
            fixture.calls("develop_directory")?.len(),
            usize::from(failure.ends_with("failed") || failure == "fail-test")
        );
        let status = server.store.timed_work_status(&thread)?.unwrap();
        assert!(status["next_runnable"].is_null(), "{failure}: {status}");
        assert_eq!(status["stopped"], true, "{failure}: {status}");
        if failure == "fail-test" {
            assert_eq!(status["stages"][0]["integration"], "stopped");
            assert_eq!(server.store.todo_list(&thread, false)?.len(), 2);
            let cancel = user_turn(
                &server, &thread, "release-failed-test", "失敗した時間枠をキャンセルして",
            )?;
            jobs::run_desk(&server, cancel).await?;
            let released = server.store.timed_work_status(&thread)?.unwrap();
            assert_eq!(released["cancelled"], true);
            assert_eq!(released["stages"], status["stages"]);
        }
        report_once(&server, &thread, deadline(&server, &thread)?)?;
    }
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_rejects_path_test_workspace_and_parent_changes() -> Result<()> {
    for changed in [
        "spec-path",
        "spec-test",
        "workspace",
        "parent-workspace",
        "parent-commit",
    ] {
        let fixture = Fixture::new()?;
        fixture.flag("changed", "")?;
        let server = fixture.server(CAPS, "")?;
        let thread = fixture.start(&server, PermissionMode::AcceptEdits).await?;
        dispatch(&server).await?;
        let successor = next(&server)?;
        match changed {
            "spec-path" | "spec-test" => {
                let (field, value) = if changed == "spec-path" {
                    ("$.working_directory", json!("/tmp/Different Project"))
                } else {
                    ("$.test.timeout", json!(7))
                };
                server.store.write(|tx| {
                    tx.execute(
                        "UPDATE worker_jobs SET spec=json_set(spec,?2,json(?3)) WHERE id=?1",
                        rusqlite::params![successor.id, field, value.to_string()],
                    )?;
                    Ok(())
                })?;
            }
            "workspace" | "parent-workspace" => {
                fixture.flag(changed, "workspace-0000000000000002")?
            }
            _ => fixture.flag(changed, "unrelated-commit")?,
        }
        dispatch(&server).await?;
        assert_eq!(fixture.calls("develop_directory")?.len(), 1, "{changed}");
        assert!(server.store.active_workers()?.is_empty());
        assert_eq!(
            server.store.timed_work_status(&thread)?.unwrap()["stopped"],
            true
        );
    }
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_lost_receipt_reconciles_once_and_rejects_checkpoint_tampering()
-> Result<()> {
    for tamper in [None, Some("$.timed_directory.path"), Some("$.test.argv[0]")] {
        let fixture = Fixture::new()?;
        fixture.flag("lose-receipt", "")?;
        let server = fixture.server(CAPS, "")?;
        let thread = fixture.start(&server, PermissionMode::AcceptEdits).await?;
        let job = next(&server)?;
        assert!(
            jobs::run_worker(&server, &job, watch::channel(false).1)
                .await
                .is_err()
        );
        assert_eq!(fixture.calls("develop_directory")?.len(), 1);
        if let Some(key) = tamper {
            server.store.write(|tx| {
                tx.execute(
                    "UPDATE worker_jobs SET remote=json_set(remote,?2,'tampered') WHERE id=?1",
                    rusqlite::params![job.id, key],
                )?;
                Ok(())
            })?;
        }
        drop(server);
        fs::remove_file(fixture.file("lose-receipt"))?;

        // The older Bridge cannot safely look up a request that includes a
        // start deadline. The original checkpoint stays available for recovery.
        let server = fixture.server(&[DIRECTORY_JOB, DIRECTORY_MODE], "")?;
        let recovered = next(&server)?;
        let error = jobs::run_worker(&server, &recovered, watch::channel(false).1)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(if tamper.is_some() {
            "changed"
        } else {
            AGENT_START_DEADLINE
        }));
        assert_eq!(next(&server)?.remote, recovered.remote);
        assert!(fixture.calls("reconcile_development")?.is_empty());
        drop(server);

        let server = fixture.server(CAPS, "")?;
        let end = deadline(&server, &thread)?;
        if tamper.is_some() {
            assert!(
                jobs::run_worker(&server, &next(&server)?, watch::channel(false).1)
                    .await
                    .is_err()
            );
            assert!(fixture.calls("reconcile_development")?.is_empty());
            assert!(report_once(&server, &thread, end)?.contains("ホストの受理を確認中"));
        } else {
            dispatch(&server).await?;
            let reconciled = fixture.calls("reconcile_development")?;
            assert_eq!(reconciled.len(), 1);
            assert_eq!(
                reconciled[0]["input"],
                fixture.calls("develop_directory")?[0]["input"]
            );
            assert_eq!(reconciled[0]["test"], test_spec());
            assert_eq!(reconciled[0]["cancel_pending"], true);
            assert!(server.store.timed_work_status(&thread)?.unwrap()["next_runnable"].is_null());
            report_once(&server, &thread, end)?;
        }
        assert_eq!(fixture.calls("develop_directory")?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_requires_both_capabilities_before_sending() -> Result<()> {
    for caps in [
        &[DIRECTORY_MODE, DIRECTORY_JOB][..],
        &[DIRECTORY_MODE, AGENT_START_DEADLINE][..],
        &[],
    ] {
        let fixture = Fixture::new()?;
        let server = fixture.server(caps, "")?;
        let thread = fixture.start(&server, PermissionMode::AcceptEdits).await?;
        dispatch(&server).await?;
        assert_eq!(
            server.store.timed_work_status(&thread)?.unwrap()["stages"][0]["state"],
            "failed"
        );
        assert!(!fixture.file("frames").exists());
        let route = server.settings.workspace(None)?;
        let error = route
            .agent(
                json!({
                    "op":"submit_directory_job", "input":{"start_before_ms":1},
                }),
                "accepted",
            )
            .await
            .unwrap_err();
        assert!(error.is::<crate::bridge::MissingCapability>());
        let error = route.agent(json!({
            "op":"extend_agent_deadline","request":"fixture","job":"remote-1",
            "original_ms":1,"deadline_ms":300001,
        }), "agent_deadline_extended").await.unwrap_err();
        assert!(error.is::<crate::bridge::MissingCapability>());
        assert!(!fixture.file("frames").exists());
    }
    let fixture = Fixture::new()?;
    let old_caps: Vec<_> = CAPS
        .iter()
        .copied()
        .filter(|cap| *cap != toryo_core::local::TIMED_DIRECTORY_DEVELOPMENT)
        .collect();
    let server = fixture.server(&old_caps, "")?;
    let thread = fixture.start(&server, PermissionMode::Confirm).await?;
    dispatch(&server).await?;
    assert!(
        server.store.timed_work_status(&thread)?.unwrap()["reason"]
            .as_str()
            .unwrap()
            .contains(toryo_core::local::TIMED_DIRECTORY_DEVELOPMENT)
    );
    assert!(!fixture.file("frames").exists());
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_deadline_during_approval_or_dependency_wait_reports_once()
-> Result<()> {
    for review in [true, false] {
        let fixture = Fixture::new()?;
        let server = fixture.server(CAPS, "")?;
        if review {
            fixture.flag("review", "")?;
        } else {
            fixture.flag("changed", "")?;
            fixture.flag("disconnect-integration", "")?;
        }
        let thread = fixture.start(&server, PermissionMode::Confirm).await?;
        let job = next(&server)?;
        let job_id = job.id.clone();
        let end = deadline(&server, &thread)?;
        let (pause, receiver) = watch::channel(false);
        let mut task = tokio::spawn({
            let server = server.clone();
            async move { jobs::run_worker(&server, &job, receiver).await }
        });
        let prompt = if review {
            Some(await_review(&server, &thread, &job_id, &mut task).await?)
        } else {
            assert!(
                (&mut task)
                    .await?
                    .unwrap_err()
                    .to_string()
                    .contains("bridge closed")
            );
            assert_eq!(
                server.store.timed_work_status(&thread)?.unwrap()["stages"][1]["state"],
                "waiting_dependency"
            );
            None
        };
        server
            .store
            .admit(&thread, "busy", "Separate synthetic turn")?;
        assert!(server.store.tick_timed_work(end)?);
        assert!(!server.store.tick_timed_work(end + 1)?);
        if let Some(prompt) = prompt {
            assert!(!matches!(
                server.store.approve(&thread, &prompt, true)?,
                Action::Accepted(_)
            ));
            pause.send_replace(true);
            tokio::time::timeout(Duration::from_secs(5), task).await???;
            assert!(!fixture.file("approved").exists());
        }
        drop(server);

        let server = fixture.server(CAPS, "")?;
        if !review {
            fs::remove_file(fixture.file("disconnect-integration"))?;
            assert_eq!(next(&server)?.id, job_id);
            dispatch(&server).await?;
        }
        assert!(server.store.active_workers()?.is_empty());
        let turn = server.store.active_turn(&thread)?.unwrap();
        server.store.checkpoint(
            &turn,
            None,
            None,
            &[EventBody::TurnFinished {
                outcome: "completed".into(),
            }],
        )?;
        let report = report_once(&server, &thread, end)?;
        assert!(
            report.contains(if review {
                "承認待ち"
            } else {
                "先行作業待ち"
            }),
            "{report}"
        );
        assert_eq!(
            fixture.calls("develop_directory")?.len(),
            usize::from(!review)
        );
    }
    Ok(())
}

#[tokio::test]
async fn timed_work_directory_approval_survives_restart_only_for_the_reviewed_directory()
-> Result<()> {
    for approval in ["approved", "denied", "changed"] {
        let fixture = Fixture::new()?;
        fixture.flag("review", "")?;
        let server = fixture.server(CAPS, "")?;
        let thread = fixture.start(&server, PermissionMode::Confirm).await?;
        let job = next(&server)?;
        let id = job.id.clone();
        let (pause, receiver) = watch::channel(false);
        let mut task = tokio::spawn({
            let server = server.clone();
            async move { jobs::run_worker(&server, &job, receiver).await }
        });
        let card = await_review(&server, &thread, &id, &mut task).await?;
        assert!(fixture.calls("develop_directory")?.is_empty());
        pause.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), task).await???;
        drop(server);

        let server = fixture.server(CAPS, "")?;
        assert!(matches!(
            server.store.approve(&thread, &card, approval != "denied")?,
            Action::Accepted(_)
        ));
        if approval == "changed" {
            fixture.flag("workspace", "workspace-0000000000000002")?;
        }
        if approval != "denied" {
            dispatch(&server).await?;
        }
        if approval == "approved" {
            assert_eq!(fixture.calls("approve_weak_isolation")?.len(), 1);
            assert_eq!(fixture.calls("develop_directory")?.len(), 1);
            dispatch(&server).await?;
            assert_eq!(fixture.calls("develop_directory")?.len(), 2);
        } else {
            assert!(!fixture.file("approved").exists());
            assert!(fixture.calls("develop_directory")?.is_empty());
            assert_eq!(
                server.store.timed_work_status(&thread)?.unwrap()["stopped"],
                true
            );
        }
        assert!(server.store.active_workers()?.is_empty());
    }
    Ok(())
}

fn user_turn(server: &Server, thread: &str, request: &str, text: &str) -> Result<crate::store::Turn> {
    assert!(matches!(
        server.dispatch(Request::PostMessage {
            thread_id: thread.into(),
            client_request_id: request.into(),
            text: text.into(),
            attachment_ids: Vec::new(),
            queue_if_busy: false,
        })?,
        Response::Accepted { .. }
    ));
    Ok(server.store.active_turn(thread)?.unwrap())
}

fn close_desk(server: &Server, turn: &crate::store::Turn) -> Result<()> {
    server.store.checkpoint(
        turn,
        None,
        None,
        &[EventBody::TurnFinished {
            outcome: "completed".into(),
        }],
    )
}

fn allocation(fixture: &Fixture, cursor: i64, minutes: i64, todo: i64) -> Value {
    let mut request = fixture.grant();
    request["origin"] = json!(cursor);
    request["minutes"] = json!(minutes);
    request["stages"] = json!([{"todo_id":todo}]);
    request
}

#[tokio::test]
async fn hourly_report_desk_mcp_and_local_stop_do_not_require_timed_work() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut server = fixture.server(CAPS, "")?;
    Arc::get_mut(&mut server).unwrap().memory_mcp.bearer = "fixture".into();
    let db = &server.store;
    let thread = db.create_with_permission("Synthetic", PermissionMode::AcceptEdits)?.id;
    let original = user_turn(&server, &thread, "work", "Synthetic job")?;
    let (job, _) = db.delegate(&thread, "local", &json!({"instruction":"Synthetic"}), 1)?;
    close_desk(&server, &original)?;
    let turn = user_turn(&server, &thread, "reports", "Book の進捗を1時間ごとに報告して")?;
    assert!(db.timed_authorization(&turn)?.is_none());
    let mcp = |method, params| memory::test_request(&server, &thread, method, params);
    let list = mcp("tools/list", json!({})).await?;
    for name in ["set_hourly_report", "hourly_report_status"] {
        assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == name));
    }
    let call = |args| mcp("tools/call", json!({"name":"set_hourly_report","arguments":args}));
    for args in [
        json!({"origin":original.cursor,"enabled":true,"job_ids":[job]}),
        json!({"origin":turn.cursor,"enabled":true,"thread_id":"other","job_ids":[job]}),
        json!({"origin":turn.cursor,"enabled":true}),
        json!({"origin":turn.cursor,"enabled":true,"job_ids":[job],"minutes":60}),
    ] {
        assert_eq!(call(args).await?["result"]["isError"], true);
    }
    let reply = call(json!({"origin": turn.cursor,"enabled":true,"job_ids":[job]})).await?;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let due = db.hourly_report_status(&thread)?["next_ms"].as_i64().unwrap();
    close_desk(&server, &turn)?;
    let stop = user_turn(&server, &thread, "stop", "/hourly-report stop")?;
    assert!(!db.tick_timed_work(due)?);
    assert_eq!(db.hourly_report_status(&thread)?["pending"], true);
    jobs::run_desk(&server, stop).await?;
    assert_eq!(db.hourly_report_status(&thread)?["enabled"], false);
    assert!(!db.tick_timed_work(due + 3_600_000)?);
    assert_eq!(next(&server)?.id, job);
    assert!(db.timed_work_status(&thread)?.is_none());
    assert_eq!(replies(&server, &thread)?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn timed_work_extend_japanese_desk_and_mcp_preserve_directory_grant_and_recover_receipt() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.flag("lose-receipt", "")?;
    let mut server = fixture.server(CAPS, "")?;
    Arc::get_mut(&mut server).unwrap().memory_mcp.bearer = "fixture".into();
    let db = &server.store;
    let thread = db.create_with_permission("Synthetic book", PermissionMode::AcceptEdits)?.id;
    db.todo_add(&thread, "Book Harness の編集")?;
    db.todo_add(&thread, "Book Harness の検証")?;
    let start = user_turn(&server, &thread, "book", "Book Harnessを5分進めて")?;
    let mut request = allocation(&fixture, start.cursor, 5, 1);
    request["stages"] = json!([{"todo_id":1,"partial":true},{"todo_id":2}]);
    jobs::tools::call(&server, &thread, "start_timed_work", request, None)?;
    close_desk(&server, &start)?;
    let old = deadline(&server, &thread)?;
    let initial = next(&server)?;
    for (i, text) in ["「今の時間枠を5分延長して」", "別件をあと30分延長して",
        "今の時間枠を5分延長して？", "/timed-work extend 0"].into_iter().enumerate() {
        let turn = user_turn(&server, &thread, &format!("invalid{i}"), text)?;
        jobs::run_desk(&server, turn).await?;
        assert!(replies(&server, &thread)?.last().unwrap().contains("延長しなかった"));
        assert_eq!(deadline(&server, &thread)?, old);
    }
    let direct = user_turn(&server, &thread, "more", "今の時間枠を5分延長して")?;
    jobs::run_desk(&server, direct).await?;
    assert!(replies(&server, &thread)?.last().unwrap().contains("計 5 分延長"));
    assert_eq!(deadline(&server, &thread)?, old + 300_000);
    assert_eq!(next(&server)?.spec, initial.spec);
    assert!(jobs::run_worker(&server, &initial, watch::channel(false).1).await.is_err());
    let sent = fixture.calls("develop_directory")?.pop().unwrap();
    assert_eq!(sent["input"]["start_before_ms"], old + 300_000);
    assert_eq!(sent["test"], test_spec());
    let grant = user_turn(&server, &thread, "extra", "Book Harnessをあと30分延長して")?;
    assert!(db.timed_authorization(&grant)?.is_none());
    let mcp = |method, params| memory::test_request(&server, &thread, method, params);
    let list = mcp("tools/list", json!({})).await?;
    let tool = list["result"]["tools"].as_array().unwrap().iter()
        .find(|tool| tool["name"] == "extend_timed_work").unwrap();
    assert_eq!(tool["inputSchema"]["required"], json!(["origin"]));
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    let call = |args| mcp("tools/call", json!({"name":"extend_timed_work","arguments":args}));
    for args in [json!({"origin":start.cursor}), json!({"origin":grant.cursor,"minutes":31}),
        json!({"origin":grant.cursor,"window_origin":start.cursor}), json!({"origin":grant.cursor,"test":test_spec()}),
        json!({"origin":grant.cursor,"workspace":"other"}), json!({"origin":grant.cursor,"stages":[3]})] {
        assert_eq!(call(args).await?["result"]["isError"], true);
    }
    let args = json!({"origin":grant.cursor});
    let reply = call(args.clone()).await?;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let status: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap())?;
    let end = old + 35 * 60_000;
    assert_eq!(status["origin"], start.cursor);
    assert_eq!(status["deadline_ms"], end);
    assert_eq!(status["stages"][0]["host_extension_pending"], true);
    assert_eq!(status["pending_todo_ids"], json!([1,2]));
    assert_eq!(call(args).await?["result"]["isError"], true);
    drop(server);
    fs::remove_file(fixture.file("lose-receipt"))?;
    let server = fixture.server(CAPS, "")?;
    jobs::run_desk(&server, server.store.active_turn(&thread)?.unwrap()).await?;
    assert!(replies(&server, &thread)?.last().unwrap().contains("30 分延長済み"));
    assert!(!server.store.tick_timed_work(old + 300_000)?);
    dispatch(&server).await?;
    assert_eq!(fixture.calls("develop_directory")?.len(), 1);
    assert_eq!(fixture.calls("reconcile_development")?[0]["input"], sent["input"]);
    assert_eq!(fixture.calls("extend_agent_deadline")?, vec![json!({
        "op":"extend_agent_deadline","job":"remote-1","request":initial.id,
        "original_ms":old + 300_000,"deadline_ms":end
    })]);
    dispatch(&server).await?;
    let calls = fixture.calls("develop_directory")?;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1]["input"]["start_before_ms"], end);
    for field in ["path", "test"] {
        assert_eq!(calls[1][field], sent[field]);
    }
    for field in ["permissions", "workspace"] {
        assert_eq!(calls[1]["input"][field], sent["input"][field]);
    }
    let released = server.store.timed_work_status(&thread)?.unwrap();
    assert_eq!(released["released"], true);
    assert_eq!(released["queued_reports"][0]["deadline_ms"], end);
    assert!(report_once(&server, &thread, end)?.contains("計 35 分延長"));
    Ok(())
}

#[tokio::test]
async fn timed_work_cancel_failed_window_and_restart_full_route_through_next_volume() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.flag("changed", "")?;
    fixture.reply(
        "changed-result",
        "agent_result",
        json!({
            "job":{"job":"remote-1","end":{"Exit":0},"changed":true,
                "worker_reports":{"outcome":{"outcome":"succeeded","summary":"Synthetic edit"}}},
            "configured_test":{"outcome":"Exit(1)","passed":false,"started":1,"finished":2,
                "log_directory":"synthetic","stdout":"","stderr":""},
        }),
    )?;
    let mut server = fixture.server(CAPS, "")?;
    Arc::get_mut(&mut server).unwrap().memory_mcp.bearer = "fixture".into();
    let db = &server.store;
    let thread = db
        .create_with_permission("Synthetic volumes", PermissionMode::AcceptEdits)?
        .id;
    // IDs deliberately run backwards. Only a bounded direct scope determines the order.
    let mut route = Vec::new();
    for volume in [2, 1] {
        for chapter in (1..=10).rev() {
            route.push(db.todo_add(&thread, &format!("合成本：第{volume}巻第{chapter}章"))?);
        }
    }
    route.reverse();
    db.todo_add(&thread, "合成本：第3巻第1章")?;
    db.todo_add(&thread, "別件：第2巻第1章")?;
    let mut wrong = fixture.grant();
    wrong["test"]["argv"] = json!(["incorrect-fixture-test"]);
    let start = user_turn(
        &server,
        &thread,
        "first",
        &format!("/timed-work 60 #20 #19 -- {wrong}"),
    )?;
    let origin = start.cursor;
    jobs::run_desk(&server, start).await?;
    let original_end = deadline(&server, &thread)?;
    dispatch(&server).await?;
    let failed = db.timed_work_status(&thread)?.unwrap();
    assert_eq!(failed["stages"][0]["state"], "failed");
    assert_eq!(failed["stages"][1]["state"], "cancelled");
    assert_eq!(failed["released"], false);
    assert!(db.active_workers()?.is_empty());
    assert!(fixture.calls("integration")?.is_empty());
    let cancel = user_turn(&server, &thread, "release", "失敗した時間枠をキャンセルして")?;
    let request = |args| {
        memory::test_request(
            &server,
            &thread,
            "tools/call",
            json!({"name":"cancel_timed_work","arguments":args}),
        )
    };
    for bad in [
        json!({"origin":cancel.cursor,"window_origin":origin+1}),
        json!({"origin":cancel.cursor,"window_origin":origin,"minutes":10}),
    ] {
        assert_eq!(request(bad).await?["result"]["isError"], true);
    }
    jobs::run_desk(&server, cancel).await?;
    let released = db.timed_work_status(&thread)?.unwrap();
    assert_eq!(released["cancelled"], true);
    assert_eq!(released["reason"], failed["reason"]);
    assert_eq!(released["stages"], failed["stages"]);
    assert!(replies(&server, &thread)?.last().unwrap().contains("解放済み"));
    assert_eq!(fixture.calls("develop_directory")?.len(), 1);
    drop(server);

    let mut server = fixture.server(CAPS, "")?;
    Arc::get_mut(&mut server).unwrap().memory_mcp.bearer = "fixture".into();
    let db = &server.store;
    let no_budget = user_turn(
        &server, &thread, "no-budget", "合成本を第1巻から次の巻まで順に再開して",
    )?;
    assert!(db.timed_authorization(&no_budget)?.is_none());
    let mut stale = allocation(&fixture, no_budget.cursor, 60, route[0]);
    stale["authorization_origin"] = json!(origin);
    assert!(jobs::tools::call(&server, &thread, "start_timed_work", stale, None).is_err());
    assert!(db.active_workers()?.is_empty());
    close_desk(&server, &no_budget)?;
    let restart = user_turn(
        &server,
        &thread,
        "new",
        "合成本を2時間、第1巻から次の巻まで順に再開して",
    )?;
    let grant = db.timed_authorization(&restart)?.context("Missing fresh route")?;
    assert_eq!(grant["use_authorized_route"], true);
    assert_eq!(grant["stages"].as_array().unwrap().len(), 20);
    let mut args = fixture.grant();
    args["minutes"] = json!(120);
    args["origin"] = grant["origin"].clone();
    args["authorization_origin"] = grant["authorization_origin"].clone();
    args["use_authorized_route"] = true.into();
    let call = |args| jobs::tools::call(&server, &thread, "start_timed_work", args, None);
    for (field, value) in [
        ("minutes", json!(121)),
        ("authorization_origin", json!(origin)),
        ("stages", json!([{"todo_id":20}])),
        ("use_authorized_route", json!(false)),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        assert!(call(bad).is_err());
    }
    assert!(db.active_workers()?.is_empty());
    let receipt = memory::test_request(
        &server,
        &thread,
        "tools/call",
        json!({"name":"start_timed_work","arguments":args.clone()}),
    )
    .await?;
    assert_eq!(receipt["result"]["isError"], false);
    let status: Value = serde_json::from_str(receipt["result"]["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(status["pending_todo_ids"], json!(route));
    assert!(call(args).is_err());
    assert_eq!(status["origin"], restart.cursor);
    assert_eq!(status["queued_reports"][0]["origin"], origin);
    assert_eq!(status["queued_reports"][0]["cancelled"], true);
    let end = deadline(&server, &thread)?;
    assert!(end > original_end);
    close_desk(&server, &restart)?;
    for (index, id) in route.iter().enumerate() {
        let job = next(&server)?;
        assert!(db.active_turn(&thread)?.is_none());
        assert_eq!(job.origin, restart.cursor);
        assert_eq!(serde_json::from_str::<Value>(&job.spec)?["closes"], json!([id]));
        if index == 10 {
            assert!(db.tick_timed_work(original_end)?);
            assert_eq!(db.timed_work_status(&thread)?.unwrap()["origin"], restart.cursor);
        }
        dispatch(&server).await?;
    }
    assert!(db.active_workers()?.is_empty());
    assert_eq!(db.todo_list(&thread, false)?.len(), 2);
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], true);
    let sent = fixture.calls("develop_directory")?;
    assert_eq!(sent.len(), 21);
    assert_eq!(sent[0]["test"]["argv"], wrong["test"]["argv"]);
    for frame in &sent[1..] {
        assert_eq!(frame["input"]["start_before_ms"], end);
        assert_eq!(frame["test"], test_spec());
        assert_eq!(frame["path"], json!(fixture.path));
    }
    assert!(!db.tick_timed_work(end - 1)?);
    assert!(db.tick_timed_work(end)?);
    assert!(!db.tick_timed_work(end + 1)?);
    let reports = db
        .get(&thread)?
        .unwrap()
        .events
        .into_iter()
        .filter_map(|event| match event.body {
            EventBody::ReplyDelta { text, .. } if text.contains("時間指定作業の最終報告") => {
                Some(text)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(reports.len(), 2);
    assert!(reports[0].contains("失敗") && reports[0].contains("解放済み"));
    assert!(reports[1].contains("#1 ") && reports[1].contains("#20 ") && !reports[1].contains("#21 "));
    Ok(())
}

#[tokio::test]
async fn timed_work_append_local_desk_stops_on_no_change_with_failed_test() -> Result<()> {
    let fixture = Fixture::new()?;
    let server = fixture.server(CAPS, "")?;
    let thread = server
        .store
        .create_with_permission("Synthetic", PermissionMode::AcceptEdits)?
        .id;
    for title in ["Fixture: Draft", "Fixture: Proof", "Other: Extra"] {
        server.store.todo_add(&thread, title)?;
    }
    let start = user_turn(
        &server,
        &thread,
        "initial",
        &format!("/timed-work 30 #1 -- {}", fixture.grant()),
    )?;
    jobs::run_desk(&server, start).await?;
    let end = deadline(&server, &thread)?;
    let invalid = user_turn(&server, &thread, "no", "/timed-work append #2 #3")?;
    jobs::run_desk(&server, invalid).await?;
    assert!(
        replies(&server, &thread)?
            .last()
            .unwrap()
            .contains("追加しなかった")
    );
    assert_eq!(server.store.worker_status(&thread, None)?.len(), 1);
    let valid = user_turn(&server, &thread, "yes", "/timed-work append #2")?;
    jobs::run_desk(&server, valid).await?;
    assert_eq!(server.store.worker_status(&thread, None)?.len(), 2);
    fixture.reply(
        "no-change-failed-test",
        "agent_result",
        json!({
            "job":{"job":"remote-1","end":{"Exit":0},"changed":false,
                "worker_reports":{"outcome":{"outcome":"no_change","summary":"Synthetic check"}}},
            "configured_test":{"outcome":"Exit(1)","passed":false,"started":1,"finished":2,
                "log_directory":"synthetic","stdout":"","stderr":""},
        }),
    )?;
    dispatch(&server).await?;
    let status = server.store.timed_work_status(&thread)?.unwrap();
    assert_eq!(status["stopped"], true);
    assert_eq!(status["stages"][1]["state"], "cancelled");
    assert_eq!(fixture.calls("develop_directory")?.len(), 1);
    assert!(server.store.active_workers()?.is_empty());
    assert!(report_once(&server, &thread, end)?.contains("#2 追加・停止"));
    Ok(())
}

#[tokio::test]
async fn timed_work_append_next_chapter_through_mcp_survives_restart_and_integrates_in_order() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.flag("changed", "")?;
    fixture.flag("disconnect-integration", "")?;
    let mut server = fixture.server(CAPS, "")?;
    Arc::get_mut(&mut server).unwrap().memory_mcp.bearer = "fixture".into();
    let thread = server
        .store
        .create_with_permission("Synthetic", PermissionMode::AcceptEdits)?
        .id;
    for title in [
        "合成本：第1章",
        "合成本：第2章",
        "合成本：第3章",
        "合成本：第4章",
        "別件：第3章",
    ] {
        server.store.todo_add(&thread, title)?;
    }
    let start = user_turn(&server, &thread, "budget", "合成本を2時間進めて")?;
    let mut allocation = allocation(&fixture, start.cursor, 120, 1);
    allocation["stages"] = json!([{"todo_id":1,"partial":true},{"todo_id":2}]);
    jobs::tools::call(&server, &thread, "start_timed_work", allocation, None)?;
    close_desk(&server, &start)?;
    let end = deadline(&server, &thread)?;
    let first = next(&server)?;
    assert!(
        jobs::run_worker(&server, &first, watch::channel(false).1)
            .await
            .is_err()
    );
    let append = user_turn(&server, &thread, "more", "今の時間枠に次の章を追加して")?;
    let mcp = |method, params| memory::test_request(&server, &thread, method, params);
    let list = mcp("tools/list", json!({})).await?;
    let tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "append_timed_work")
        .unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool["inputSchema"]["required"], json!(["origin"]));
    let call = |args| mcp("tools/call", json!({"name":"append_timed_work","arguments":args}));
    for args in [
        json!({"origin":start.cursor}),
        json!({"origin":append.cursor,"minutes":120}),
        json!({"origin":append.cursor,"deadline_ms":end+1}),
        json!({"origin":append.cursor,"workspace":"other"}),
        json!({"origin":append.cursor,"stages":[{"todo_id":5}]}),
        json!({"origin":append.cursor,"test":test_spec()}),
        json!({"origin":append.cursor,"working_directory":"/tmp"}),
    ] {
        assert_eq!(call(args).await?["result"]["isError"], true);
    }
    for _ in 0..2 {
        let reply = call(json!({"origin":append.cursor})).await?;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let status: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap())?;
        assert_eq!(status["origin"], start.cursor);
        assert_eq!(status["deadline_ms"], end);
        assert_eq!(status["pending_todo_ids"], json!([1, 2, 3]));
        assert_eq!(status["stages"][2]["appended_by"], append.cursor);
        assert_eq!(status["stages"][2]["state"], "waiting_dependency");
    }
    // A local desk retry consumes the same receipt. No model, worker event
    // or separate user turn is needed to run the third chapter.
    let cursor = append.cursor;
    jobs::run_desk(&server, append).await?;
    assert!(replies(&server, &thread)?.last().unwrap().contains("#3 追加"));
    assert_eq!(call(json!({"origin":cursor})).await?["result"]["isError"], true);
    drop(server);
    fs::remove_file(fixture.file("disconnect-integration"))?;
    let server = fixture.server(CAPS, "")?;
    assert_eq!(next(&server)?.id, first.id);
    dispatch(&server).await?;
    let second = next(&server)?;
    dispatch(&server).await?;
    let third = next(&server)?;
    assert_eq!(third.origin, start.cursor);
    assert_eq!(
        serde_json::from_str::<Value>(&third.spec)?["after"],
        json!([second.id])
    );
    assert_eq!(
        server.store.timed_work_status(&thread)?.unwrap()["released"],
        false
    );
    assert!(server.store.active_turn(&thread)?.is_none());
    dispatch(&server).await?;
    let sent = fixture.calls("develop_directory")?;
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2]["parent"], "remote-1");
    assert_eq!(sent[2]["input"]["snapshot"], "promoted-snapshot");
    for frame in sent {
        assert_eq!(frame["path"], json!(fixture.path));
        assert_eq!(frame["test"], test_spec());
        assert_eq!(frame["input"]["workspace"], WORKSPACE);
        assert_eq!(frame["input"]["start_before_ms"], end);
    }
    let status = server.store.timed_work_status(&thread)?.unwrap();
    assert_eq!(status["released"], true);
    assert_eq!(status["stages"][0]["integration"], "integrated");
    assert_eq!(status["stages"][1]["outcome"], "no_change");
    assert_eq!(status["stages"][2]["outcome"], "no_change");
    assert!(server.store.active_workers()?.is_empty());
    assert!(!server.store.tick_timed_work(end - 1)?);
    let report = report_once(&server, &thread, end)?;
    assert!(report.contains("#1 ") && report.contains("#2 ") && report.contains("#3 追加"));
    assert!(!report.contains("#4 ") && !report.contains("#5 "));
    Ok(())
}

#[tokio::test]
async fn timed_work_japanese_desk_selects_stages_without_default_project_and_reports() -> Result<()> {
    for message in [
        "Book Harnessを1時間進めて",
        "1時間渡すから、また改善しながら進めて欲しい",
    ] {
        let fixture = Fixture::new()?;
        let server = fixture.server(CAPS, "")?;
        let db = &server.store;
        let thread = db.create_with_permission("Synthetic", PermissionMode::AcceptEdits)?.id;
        let first = db.todo_add(&thread, "Book Harness の合成テスト")?;
        let named = message.starts_with("Book");
        if named {
            db.todo_add(&thread, "Book Harness の検証")?;
            db.todo_add(&thread, "Other project")?;
            fixture.flag("changed", "")?;
        }
        let turn = user_turn(&server, &thread, "jp", message)?;
        let context = db.timed_authorization(&turn)?.unwrap();
        assert_eq!(context["origin"], turn.cursor);
        assert_eq!(context["max_minutes"], 60);
        let call = |name, args| jobs::tools::call(&server, &thread, name, args, None);
        let mut request = allocation(&fixture, turn.cursor, 60, first);
        for (key, invalid) in [
            ("origin", json!(turn.cursor + 1)),
            ("minutes", json!(61)),
            ("minutes", json!(0)),
            ("stages", json!([{"todo_id":3}])),
            ("stages", json!([{"todo_id":1},{"todo_id":1}])),
            ("test", json!({"argv":[],"timeout_ms":10})),
            ("working_directory", json!("relative")),
            ("deadline_ms", json!(42)),
            ("workspace", json!("unknown")),
        ] {
            let mut forged = request.clone();
            forged[key] = invalid;
            assert!(call("start_timed_work", forged).is_err(), "{key}");
        }
        assert!(call("todo_add", json!({"text":"Extra work"})).is_err());
        assert!(
            db.delegate(&thread, "developer", &json!({"instruction":"Fallback"}), 2)
                .is_err()
        );
        if named {
            request["stages"] = json!([{"todo_id":2,"partial":true},{"todo_id":first}]);
        }
        let result = call("start_timed_work", request.clone())?;
        assert!(call("start_timed_work", request).is_err());
        assert_eq!(result["active"], true);
        assert_eq!(db.worker_origin(&next(&server)?)?.text, message);
        close_desk(&server, &turn)?;
        let end = deadline(&server, &thread)?;
        assert_eq!(next(&server)?.origin, turn.cursor);
        if named {
            assert_eq!(result["pending_todo_ids"], json!([2, 1]));
            dispatch(&server).await?;
        }
        dispatch(&server).await?;
        assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], true);
        assert_eq!(db.todo_list(&thread, true)?.len(), if named { 3 } else { 1 });
        for sent in fixture.calls("develop_directory")? {
            assert_eq!(sent["path"], json!(fixture.path));
            assert_eq!(sent["test"], test_spec());
            assert_eq!(sent["input"]["start_before_ms"], end);
        }
        assert!(!db.tick_timed_work(end - 1)?);
        assert!(report_once(&server, &thread, end)?.contains("#1 "));
    }
    Ok(())
}

#[tokio::test]
async fn timed_work_previously_authorized_book_waits_for_scheduler_then_gets_its_own_clock() -> Result<()> {
    for minutes in [60, 20] {
        let fixture = Fixture::new()?;
        let server = fixture.server(CAPS, "")?;
        let db = &server.store;
        let thread = db.create_with_permission("Synthetic", PermissionMode::AcceptEdits)?.id;
        let book = db.todo_add(&thread, "Book Harness の改善（合成）")?;
        let scheduler = db.todo_add(&thread, "Scheduler fixture")?;
        let original = user_turn(&server, &thread, "budget", "Book Harnessを1時間進めて")?;
        let grant = allocation(&fixture, original.cursor, 60, book);
        jobs::tools::call(&server, &thread, "reserve_timed_work", grant, None)?;
        close_desk(&server, &original)?;
        assert!(db.active_workers()?.is_empty());
        drop(server);
        let server = fixture.server(CAPS, "")?;
        let db = &server.store;
        let turn = user_turn(
            &server,
            &thread,
            "order",
            "まずスケジューラを直して、それが終わったら Book Harness に取りかかれ",
        )?;
        let context = db.timed_authorization(&turn)?.unwrap();
        assert_eq!(context["authorization_origin"], original.cursor);
        let (parent, _) = db.delegate(
            &thread,
            "developer",
            &json!({"instruction":"Fix scheduler fixture","closes":[scheduler]}),
            1,
        )?;
        let mut request = allocation(&fixture, turn.cursor, minutes, book);
        request["authorization_origin"] = json!(original.cursor);
        request["after_job_id"] = json!(parent);
        let start = |args| jobs::tools::call(&server, &thread, "start_timed_work", args, None);
        for (key, value) in [
            ("minutes", json!(61)),
            ("working_directory", json!("/tmp/another")),
            ("test", json!({"argv":["wrong"],"timeout_ms":1234})),
            ("after_job_id", json!("unknown")),
            ("stages", json!([{"todo_id":scheduler}])),
        ] {
            let mut bad = request.clone();
            bad[key] = value;
            assert!(start(bad).is_err(), "{key}");
        }
        let waiting = start(request.clone())?;
        assert!(waiting["deadline_ms"].is_null());
        assert_eq!(waiting["after_job_id"], parent);
        assert!(start(request).is_err());
        close_desk(&server, &turn)?;
        let ready = jobs::overview::now_ms() + 64 * 60_000;
        let job = next(&server)?;
        assert_eq!(job.id, parent);
        let mut saved = json!({"reported_outcome":"succeeded","integration":{"status":"pending"}});
        db.checkpoint_worker(&job, Some(&saved.to_string()), &[])?;
        assert!(!db.tick_timed_work(ready - 1)?);
        saved["integration"] = json!({"status":"integrated","tests":"passed"});
        db.checkpoint_worker(&job, Some(&saved.to_string()), &[])?;
        db.finish_worker(&job, "completed", "Synthetic fix", None, None, None)?;
        drop(server);
        let server = fixture.server(CAPS, "")?;
        let db = &server.store;
        assert!(db.tick_timed_work(ready)?);
        assert!(!db.tick_timed_work(ready + 1)?);
        assert_eq!(deadline(&server, &thread)?, ready + minutes * 60_000);
        assert!(db.active_turn(&thread)?.is_none());
        let next_job = next(&server)?;
        assert_eq!(next_job.origin, original.cursor);
        assert_eq!(db.worker_origin(&next_job)?.text, original.text);
        dispatch(&server).await?;
        assert_eq!(fixture.calls("develop_directory")?.len(), 1);
        assert!(report_once(&server, &thread, ready + minutes * 60_000)?.contains("#1 "));
        assert!(db.active_workers()?.is_empty());
    }
    Ok(())
}
