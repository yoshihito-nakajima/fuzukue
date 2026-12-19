use super::*;
use crate::settings::Toryo;
use crate::store::{Admission, PermissionMode};

const START: i64 = 4_000_000_000_000;
const END: i64 = START + 60_000;

fn route() -> Result<Toryo> {
    Ok(toml::from_str(
        r#"
        host = "local"
        project_workspace = "project"
        project_model = "worker"
        owner_key_file = "fixture"
        writable = true
    "#,
    )?)
}

fn admit(db: &Store, thread: &str, text: &str) -> Result<i64> {
    let Admission::New(cursor) = db.admit(thread, "start", text)? else { panic!("new turn") };
    let cursor = i64::try_from(cursor)?;
    db.write(|tx| {
        tx.execute(
            "UPDATE turns SET started_at_ms=?3 WHERE thread_id=?1 AND cursor=?2",
            params![thread, cursor, START],
        )?;
        Ok(())
    })?;
    Ok(cursor)
}

fn plan(db: &Store) -> Result<String> {
    let thread = db.create("Fixture")?.id;
    let first = db.todo_add(&thread, "First")?;
    let next = db.todo_add(&thread, "Next")?;
    db.todo_spec(&thread, next, "Only check synthetic data", false)?;
    let cursor = admit(db, &thread, &format!("/timed-work 1 ref:#{first} #{next}"))?;
    let status = db.start_timed_work(&thread, cursor, &route()?, 1, START)?;
    assert_eq!(db.start_timed_work(&thread, cursor, &route()?, 1, START)?, status);
    assert_eq!(status["remaining_ms"], 60000);
    assert_eq!(status["deadline_ms"], END);
    assert_eq!(status["pending_todo_ids"], json!([first, next]));
    assert_eq!(db.active_workers()?.len(), 1);
    assert_eq!(db.worker_status(&thread, None)?.len(), 2);
    finish_turn(db, &thread)?;
    Ok(thread)
}

fn reports(db: &Store, thread: &str) -> Result<Vec<String>> {
    Ok(db
        .events_after(thread, 0)?
        .into_iter()
        .filter_map(|event| match event.body {
            EventBody::ReplyDelta { text, .. } if text.contains("時間指定作業の最終報告") => Some(text),
            _ => None,
        })
        .collect())
}

#[test]
fn timed_work_success_idle_follow_on_survives_restart_and_reports_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = plan(&db)?;
    let first = db.active_workers()?.pop().unwrap();
    assert_eq!(db.timed_start_deadline(&first, &route()?, START)?, Some(END));
    succeed(&db, &first)?;
    assert!(db.active_turn(&thread)?.is_none());
    drop(db);
    let db = Store::open(&path)?;
    let next = db.dispatchable_workers(&Default::default(), 1)?.pop().unwrap();
    let spec: Value = serde_json::from_str(&next.spec)?;
    assert_eq!(spec["after"], json!([first.id]));
    assert!(spec["instruction"].as_str().unwrap().contains("Only check synthetic data"));
    assert_eq!(db.open_work(&thread)?["timed_work"]["next_runnable"], next.id);
    assert!(db.admit_external_events()?);
    assert!(db.delegate(&thread, "local", &json!({"instruction":"Forged","refs":[1]}), 3).is_err());
    assert!(db.delegate(&thread, "local", &json!({"instruction":"More"}), 3).is_err());
    finish_turn(&db, &thread)?;
    succeed(&db, &next)?;
    let status = db.timed_work_status(&thread)?.unwrap();
    assert!(status["next_runnable"].is_null());
    assert_eq!(status["pending_todo_ids"], json!([]));
    assert!(status["reason"].as_str().unwrap().contains("次の作業なし"));
    assert_eq!(db.todo_list(&thread, false)?.len(), 1);
    assert!(!db.tick_timed_work(END - 1)?);
    assert!(db.tick_timed_work(END)?);
    assert!(!db.tick_timed_work(END)?);
    let final_reports = reports(&db, &thread)?;
    assert_eq!(final_reports.len(), 1);
    assert!(final_reports[0].contains("部分作業"));
    drop(db);
    let db = Store::open(&path)?;
    assert!(!db.tick_timed_work(END + 1)?);
    assert_eq!(reports(&db, &thread)?, final_reports);
    assert_eq!(db.worker_status(&thread, None)?.len(), 2);
    assert!(db.active_workers()?.is_empty());
    Ok(())
}

#[test]
fn timed_work_busy_at_deadline_freezes_one_report_across_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = plan(&db)?;
    let other = db.create("Other")?.id;
    db.admit(&thread, "busy", "Separate discussion")?;
    assert!(db.tick_timed_work(END)?);
    assert!(db.active_workers()?.is_empty());
    assert_eq!(reports(&db, &thread)?.len(), 0);
    assert!(!db.tick_timed_work(END + 1)?);
    drop(db);
    let db = Store::open(&path)?;
    assert_eq!(db.active_turn(&thread)?.unwrap().text, "Separate discussion");
    finish_turn(&db, &thread)?;
    assert_eq!(reports(&db, &thread)?.len(), 1);
    assert!(reports(&db, &other)?.is_empty());
    assert!(!db.tick_timed_work(END + 1000)?);
    assert!(db.active_turns()?.is_empty());
    Ok(())
}

#[test]
fn timed_work_delayed_claim_and_late_dependency_never_start_at_expiry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = plan(&db)?;
    let first = db.active_workers()?.pop().unwrap();
    let mut changed = route()?;
    changed.allow_network = true;
    assert!(db.timed_start_deadline(&first, &changed, START).is_err());
    assert!(db.timed_start_deadline(&first, &route()?, END - 1)?.is_some());
    for time in [END, END + 1] {
        assert!(db.timed_start_deadline(&first, &route()?, time).is_err());
    }
    // The parent finishes after expiry but before the service clock ticks.
    db.write(|tx| {
        tx.execute("UPDATE timed_work SET deadline_ms=1", [])?;
        Ok(())
    })?;
    succeed(&db, &first)?;
    assert!(db.active_workers()?.is_empty());
    assert!(db.tick_timed_work(2)?);
    assert_eq!(reports(&db, &thread)?.len(), 1);
    assert!(db.active_workers()?.is_empty());
    assert!(db.timed_start_deadline(&first, &route()?, 0).is_err());
    Ok(())
}

#[test]
fn timed_work_stop_pause_denied_approval_and_failure_never_restart() -> Result<()> {
    for action in ["stop", "target", "pause", "approval", "failure", "mode", "cancel", "edit"] {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("db"))?;
        let thread = plan(&db)?;
        let first = db.active_workers()?.pop().unwrap();
        db.checkpoint_worker(&first, Some(r#"{"job":"fixture","started":true}"#), &[])?;
        match action {
            "stop" => {
                db.admit(&thread, "stop", "/timed-work stop")?;
                finish_turn(&db, &thread)?;
            }
            "target" => {
                db.admit(&thread, "stop", "/stop #2")?;
                finish_turn(&db, &thread)?;
            }
            "pause" => {
                db.todo_spec(&thread, 2, "Only check synthetic data", true)?;
                db.todo_spec(&thread, 2, "Only check synthetic data", false)?;
            }
            "approval" => {
                db.checkpoint_worker(
                    &first,
                    Some(r#"{"job":"fixture","started":true}"#),
                    &[EventBody::WorkerPrompt {
                        job_id: first.id.clone(),
                        prompt_id: "card".into(),
                        kind: PromptKind::Approval,
                        text: "Synthetic approval".into(),
                        approval_choices: None,
                    }],
                )?;
                let status = db.timed_work_status(&thread)?.unwrap();
                assert!(status["next_runnable"].is_null());
                assert!(status["reason"].as_str().unwrap().contains("承認待ち"));
                assert!(matches!(db.approve(&thread, "card", false)?, Action::Accepted(_)));
            }
            "failure" => {
                db.finish_worker(&first, "failed", "Stopped", None, None, None)?;
            }
            "mode" => {
                db.set_permission_mode(&thread, PermissionMode::Plan)?;
            }
            "edit" => {
                db.todo_edit(&thread, 2, "Different task")?;
            }
            "cancel" => {
                db.admit(&thread, "cancel", "Cancel")?;
                db.cancel_worker(&thread, &first.id)?;
                finish_turn(&db, &thread)?;
            }
            _ => unreachable!(),
        }
        if action != "failure" {
            succeed(&db, &first)?;
        }
        assert!(db.active_workers()?.is_empty(), "{action}");
        let status = db.timed_work_status(&thread)?.unwrap();
        assert!(status["next_runnable"].is_null(), "{action}");
        assert_eq!(status["stages"][1]["state"], "cancelled", "{action}");
        assert!(db.tick_timed_work(END)?);
        assert_eq!(reports(&db, &thread)?.len(), 1);
        assert!(!db.tick_timed_work(END + 1)?);
    }
    Ok(())
}

#[test]
fn timed_work_rejects_forged_unrelated_plan_only_invalid_and_duplicate_requests() -> Result<()> {
    for text in [
        "Please plan",
        "/timed-work 0 #1",
        "/timed-work 1441 #1",
        "/timed-work 1 #1 #1",
        "/timed-work 1 #1 ref:#1",
        "/timed-work 1 #1\n#2",
        "/timed-work 1 #1 later",
        "/timed-work 5 #1 #2",
        "quoted /timed-work 60 #1",
        "/timed-work 60 #1",
    ] {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("db"))?;
        let thread = db.create("Direct")?.id;
        let other = db.create("Unrelated")?.id;
        db.todo_add(&thread, "A")?;
        db.todo_add(&other, "B")?;
        if text == "/timed-work 60 #1" {
            db.set_permission_mode(&thread, PermissionMode::Plan)?;
        }
        let cursor = admit(&db, &thread, text)?;
        assert!(db.start_timed_work(&thread, cursor, &route()?, 1, START).is_err(), "{text}");
        assert!(db.worker_status(&thread, None)?.is_empty());
        finish_turn(&db, &thread)?;
        db.admit_post(&thread, "research", "/timed-work 1 #1", &[], None)?;
        let turn = db.active_turn(&thread)?.unwrap();
        assert!(db.start_timed_work(&thread, turn.cursor, &route()?, 1, crate::jobs::overview::now_ms()).is_err());
        assert!(db.timed_work_status(&thread)?.is_none());
    }
    Ok(())
}

#[test]
fn timed_work_rejects_automation_even_with_a_copied_grant_and_handles_busy_stop() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Direct")?.id;
    db.todo_add(&thread, "Task")?;
    let text = "/timed-work 1 #1";
    let cursor = admit(&db, &thread, text)?;
    let saved = db.active_turn(&thread)?.unwrap().work.unwrap();
    assert_eq!(db.admit_message(&thread, "busy", text, &[], true)?, Admission::Busy);
    assert_eq!(db.admit_message(&thread, "stop", "/timed-work stop", &[], true)?, Admission::Queued);
    assert!(db.start_timed_work(&thread, cursor, &route()?, 1, START).is_err());
    finish_turn(&db, &thread)?;
    finish_turn(&db, &thread)?;
    for request in ["worker:fake", "external:fake", "scheduled:fake", "regenerate:1", "followups:1"] {
        db.admit(&thread, request, text)?;
        let turn = db.active_turn(&thread)?.unwrap();
        db.checkpoint(&turn, Some(&saved), None, &[])?;
        assert!(db.start_timed_work(&thread, turn.cursor, &route()?, 1, crate::jobs::overview::now_ms()).is_err());
        finish_turn(&db, &thread)?;
    }
    assert!(db.timed_work_status(&thread)?.is_none());
    assert!(db.active_workers()?.is_empty());
    Ok(())
}

#[test]
fn timed_work_draft_or_busy_stage_rolls_back_entire_plan() -> Result<()> {
    for start in [false, true] {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("db"))?;
        let thread = db.create("Reservations")?.id;
        db.todo_add(&thread, "A")?;
        db.todo_add(&thread, "B")?;
        db.admit(&thread, "other", "Existing")?;
        db.delegate_with_start(&thread, "local", &json!({"instruction":"Reserved","refs":[2]}), 2, start, None)?;
        finish_turn(&db, &thread)?;
        let cursor = admit(&db, &thread, "/timed-work 1 #1 #2")?;
        assert!(db.start_timed_work(&thread, cursor, &route()?, 2, START).is_err());
        assert!(db.timed_work_status(&thread)?.is_none());
        assert_eq!(db.worker_status(&thread, None)?.len(), 1);
        assert!(db.start_timed_work(&thread, cursor + 1, &route()?, 2, START).is_err());
        assert!(db.start_timed_work(&thread, cursor, &route()?, 2, END).is_err());
    }
    Ok(())
}

fn finish_turn(db: &Store, thread: &str) -> Result<()> {
    let turn = db.active_turn(thread)?.unwrap();
    db.checkpoint(&turn, None, None, &[EventBody::TurnFinished { outcome: "completed".into() }])
}

#[test]
fn timed_work_submission_claim_is_single_use_across_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    plan(&db)?;
    let job = db.active_workers()?.pop().unwrap();
    assert_eq!(db.timed_attempt(&job.id)?, Some(false));
    assert!(!db.claim_timed_submission(&job, END)?);
    let checkpoint = json!({"input":{"start_before_ms":END}});
    db.checkpoint_worker(&job, Some(&checkpoint.to_string()), &[])?;
    assert!(!db.claim_timed_submission(&job, END + 1)?);
    assert!(db.claim_timed_submission(&job, END)?);
    drop(db);
    let db = Store::open(&path)?;
    assert_eq!(db.timed_attempt(&job.id)?, Some(true));
    assert!(!db.claim_timed_submission(&job, END)?);
    Ok(())
}

#[test]
fn timed_work_expiry_preserves_uncertain_submission_without_releasing_next_stage() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = plan(&db)?;
    let job = db.active_workers()?.pop().unwrap();
    let checkpoint = json!({"input":{"start_before_ms":END}});
    db.checkpoint_worker(&job, Some(&checkpoint.to_string()), &[])?;
    assert!(db.claim_timed_submission(&job, END)?);
    assert!(db.tick_timed_work(END)?);
    assert!(!db.worker_cancelled(&job.id)?);
    assert_eq!(db.active_workers()?.len(), 1);
    assert!(reports(&db, &thread)?[0].contains("ホストの受理を確認中"));
    assert!(!db.claim_timed_submission(&job, END)?);
    succeed(&db, &job)?;
    assert!(db.active_workers()?.is_empty());
    assert_eq!(reports(&db, &thread)?.len(), 1);
    Ok(())
}

#[test]
fn timed_work_open_approval_at_expiry_is_reported_and_never_auto_answered() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = plan(&db)?;
    let job = db.active_workers()?.pop().unwrap();
    db.checkpoint_worker(
        &job,
        Some(r#"{"job":"remote","started":true}"#),
        &[EventBody::WorkerPrompt {
            job_id: job.id.clone(),
            prompt_id: "approval".into(),
            kind: PromptKind::Approval,
            text: "Synthetic permission".into(),
            approval_choices: None,
        }],
    )?;
    assert!(db.tick_timed_work(END)?);
    assert!(reports(&db, &thread)?[0].contains("承認待ち"));
    assert!(!db.worker_cancelled(&job.id)?);
    assert!(matches!(db.approve(&thread, "approval", true)?, Action::Accepted(_)));
    succeed(&db, &job)?;
    assert!(db.active_workers()?.is_empty());
    assert!(!db.tick_timed_work(END + 1)?);
    assert_eq!(reports(&db, &thread)?.len(), 1);
    Ok(())
}

#[test]
fn timed_work_upgrade_preserves_legacy_turns_without_granting_them() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = db.create("Existing")?.id;
    db.todo_add(&thread, "Original")?;
    db.admit_post(&thread, "old", "/timed-work 1 #1", &[], None)?;
    db.write(|tx| Ok(tx.execute_batch("DROP TABLE timed_stages; DROP TABLE timed_work; PRAGMA user_version=27;")?))?;
    drop(db);
    let db = Store::open(&path)?;
    let turn = db.active_turn(&thread)?.unwrap();
    assert_eq!(turn.text, "/timed-work 1 #1");
    assert_eq!(db.todo_list(&thread, false)?[0].text, "Original");
    assert!(db.start_timed_work(&thread, turn.cursor, &route()?, 1, crate::jobs::overview::now_ms()).is_err());
    assert!(!db.tick_timed_work(END)?);
    assert!(db.active_workers()?.is_empty());
    assert!(dir.path().read_dir()?.any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("db.pre-schema-27-")));
    Ok(())
}

#[test]
fn timed_work_restart_after_deadline_reports_blocked_integration_without_a_new_turn() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = plan(&db)?;
    let first = db.active_workers()?.pop().unwrap();
    let checkpoint = json!({"host":"local","job":"remote","input":{"workspace":"project"},
        "reported_outcome":"succeeded","integration":{"status":"not_started","after":0}});
    db.checkpoint_worker(&first, Some(&checkpoint.to_string()), &[])?;
    db.finish_worker(&first, "completed", "Implementation", None, None, None)?;
    assert!(db.active_workers()?.is_empty());
    let status = db.timed_work_status(&thread)?.unwrap();
    assert!(status["reason"].as_str().unwrap().contains("統合未開始"));
    drop(db);
    let db = Store::open(&path)?;
    assert!(db.tick_timed_work(END + 1)?);
    assert!(db.active_turns()?.is_empty());
    assert!(db.active_workers()?.is_empty());
    assert!(reports(&db, &thread)?[0].contains("統合未開始"));
    assert!(!db.tick_timed_work(END + 2)?);
    assert_eq!(reports(&db, &thread)?.len(), 1);
    Ok(())
}

#[test]
fn timed_work_notifications_in_also_completed_cannot_dispatch_or_extend() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = plan(&db)?;
    let first = db.active_workers()?.pop().unwrap();
    db.admit(&thread, "independent", "Separate work")?;
    let id = db.delegate(&thread, "local", &json!({"instruction":"Other"}), 2)?.0;
    let other = db.active_workers()?.into_iter().find(|job| job.id == id).unwrap();
    finish_turn(&db, &thread)?;
    succeed(&db, &other)?;
    succeed(&db, &first)?;
    assert!(db.admit_external_events()?);
    let turn = db.active_turn(&thread)?.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&turn.text)?["also_completed"][0]["job_id"], first.id);
    for link in ["refs", "closes"] {
        let spec = json!({"instruction":"Part three", (link):[1]});
        let err = db.delegate(&thread, "local", &spec, 3).unwrap_err();
        assert!(err.to_string().contains("own worker notification"));
    }
    assert!(db.delegate(&thread, "local", &json!({"instruction":"Unrelated work"}), 3).is_err());
    let next = db.active_workers()?.pop().unwrap();
    assert!(db.message_worker(&thread, &next.id, "Change the scope").is_err());
    assert!(db.start_timed_work(&thread, turn.cursor, &route()?, 1, START).is_err());
    assert_eq!(db.active_workers()?.len(), 1);
    Ok(())
}

fn succeed(db: &Store, job: &WorkerJob) -> Result<()> {
    db.checkpoint_worker(job, Some(r#"{"reported_outcome":"succeeded"}"#), &[])?;
    assert!(db.finish_worker(job, "completed", "Synthetic partial result", None, None, None)?);
    Ok(())
}

#[test]
fn timed_work_partial_refs_own_notice_rejected_even_with_new_instruction() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Synthetic partial")?.id;
    db.admit(&thread, "request", "Do the first part")?;
    let report = db.todo_add(&thread, "Report")?;
    db.delegate(&thread, "local", &json!({"instruction":"Part one","refs":[report]}), 1)?;
    let job = db.active_workers()?.pop().unwrap();
    finish_turn(&db, &thread)?;
    succeed(&db, &job)?;
    assert!(db.admit_external_events()?);
    for link in ["refs", "closes"] {
        let spec = json!({"instruction":"Different part", (link):[report]});
        let err = db.delegate(&thread, "local", &spec, 1).unwrap_err();
        assert!(err.to_string().contains("own worker notification"));
    }
    finish_turn(&db, &thread)?;
    assert_eq!(db.todo_list(&thread, false)?[0].state, "todo");
    assert!(db.active_workers()?.is_empty());
    assert!(!db.admit_external_events()?);
    Ok(())
}
