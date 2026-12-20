use super::*;
use crate::settings::Toryo;
use crate::store::{Admission, PermissionMode};

const START: i64 = 4_000_000_000_000;
const END: i64 = START + 60_000;

mod continuation;
mod cancellation;
mod extension;
mod hourly_report_tests;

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
    admit_at(db, thread, "start", text, START)
}

fn admit_at(db: &Store, thread: &str, request: &str, text: &str, now: i64) -> Result<i64> {
    let Admission::New(cursor) = db.admit(thread, request, text)? else { panic!("new turn") };
    let cursor = i64::try_from(cursor)?;
    db.write(|tx| {
        tx.execute(
            "UPDATE turns SET started_at_ms=?3 WHERE thread_id=?1 AND cursor=?2",
            params![thread, cursor, now],
        )?;
        Ok(())
    })?;
    Ok(cursor)
}

fn integrated(db: &Store, job: &WorkerJob) -> Result<()> {
    let checkpoint = json!({"reported_outcome":"succeeded",
        "integration":{"status":"integrated","tests":"passed"}});
    db.checkpoint_worker(job, Some(&checkpoint.to_string()), &[])?;
    assert!(db.finish_worker(job, "completed", "Synthetic integration", None, None, None)?);
    Ok(())
}

#[test]
fn timed_work_120_minutes_integrated_at_64_accepts_60_and_preserves_both_reports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Early finish")?.id;
    for title in ["First", "Second", "Separate request"] {
        db.todo_add(&thread, title)?;
    }
    let first = admit(&db, &thread, "/timed-work 120 #1 #2")?;
    db.start_timed_work(&thread, first, &route()?, 1, START)?;
    finish_turn(&db, &thread)?;
    for _ in 0..2 {
        integrated(&db, &db.active_workers()?.pop().unwrap())?;
    }
    let now = START + 64 * 60_000;
    let second = admit_at(&db, &thread, "second", "/timed-work 60 #3", now)?;
    let status = db.start_timed_work(&thread, second, &route()?, 1, now)?;
    assert_eq!(status["origin"], second);
    assert_eq!(status["deadline_ms"], START + 124 * 60_000);
    finish_turn(&db, &thread)?;
    let job = db.active_workers()?.pop().unwrap();
    assert!(!db.tick_timed_work(START + 120 * 60_000 - 1)?);
    assert!(db.tick_timed_work(START + 120 * 60_000)?);
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["origin"], second);
    assert_eq!(db.active_workers()?.pop().unwrap().id, job.id);
    assert_eq!(reports(&db, &thread)?.len(), 1);
    integrated(&db, &job)?;
    assert!(db.tick_timed_work(START + 124 * 60_000)?);
    let sent = reports(&db, &thread)?;
    assert_eq!(sent.len(), 2);
    assert!(sent[0].contains("#1 ") && sent[0].contains("#2 ") && !sent[0].contains("#3 "));
    assert!(sent[1].contains("#3 ") && !sent[1].contains("#1 "));
    assert!(!db.tick_timed_work(START + 125 * 60_000)?);
    Ok(())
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

#[test]
fn timed_work_no_change_later_deadlines_drain_in_order_after_busy_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = db.create("Independent deadlines")?.id;
    let mut origins = Vec::new();
    // Three requests, with the last two deadlines tied ahead of the first.
    for (id, minutes) in [(1, 120), (2, 30), (3, 30)] {
        db.todo_add(&thread, &format!("Synthetic {id}"))?;
        let cursor = admit_at(
            &db,
            &thread,
            &format!("d{id}"),
            &format!("/timed-work {minutes} #{id}"),
            START,
        )?;
        origins.push(cursor);
        let status = db.start_timed_work(&thread, cursor, &route()?, 1, START)?;
        assert_eq!(status["origin"], cursor);
        assert_eq!(status["active"], true);
        finish_turn(&db, &thread)?;
        let job = db.active_workers()?.pop().unwrap();
        db.checkpoint_worker(&job, Some(r#"{"reported_outcome":"no_change"}"#), &[])?;
        db.finish_worker(&job, "completed", "Synthetic", None, None, None)?;
    }
    let idle = db.open_work(&thread)?["timed_work"].clone();
    assert_eq!(idle["active"], false);
    assert_eq!(idle["queued_reports"].as_array().unwrap().len(), 3);
    assert!(timed_work::render(&idle, false).contains("次の依頼"));
    db.admit(&thread, "busy", "Discussion")?;
    assert!(db.tick_timed_work(START + 30 * 60_000)?);
    assert!(!db.tick_timed_work(START + 31 * 60_000)?);
    assert!(reports(&db, &thread)?.is_empty());
    drop(db);
    let db = Store::open(&path)?;
    finish_turn(&db, &thread)?;
    let sent = reports(&db, &thread)?;
    assert_eq!(sent.len(), 2);
    assert!(sent[0].contains("#2 ") && sent[1].contains("#3 "));
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["origin"], origins[0]);
    db.admit(&thread, "idle-stop", "/timed-work stop")?;
    finish_turn(&db, &thread)?;
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["stopped"], false);
    assert!(db.tick_timed_work(START + 120 * 60_000)?);
    drop(db);
    let db = Store::open(&path)?;
    assert!(!db.tick_timed_work(START + 121 * 60_000)?);
    assert_eq!(reports(&db, &thread)?.len(), 3);
    assert!(reports(&db, &thread)?[2].contains("#1 "));
    assert!(db.timed_work_status(&thread)?.is_none());
    Ok(())
}

#[test]
fn timed_work_v28_finished_and_unreported_migrates_once_with_index() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = plan(&db)?;
    for _ in 0..2 {
        integrated(&db, &db.active_workers()?.pop().unwrap())?;
    }
    db.write(|tx| {
        Ok(tx.execute_batch(
            "DROP TABLE timed_authorizations;
         DROP INDEX timed_work_open;
         ALTER TABLE timed_work DROP COLUMN released;
         CREATE UNIQUE INDEX timed_work_open ON timed_work(thread_id) WHERE reported_cursor IS NULL;
         PRAGMA user_version=28;",
        )?)
    })?;
    drop(db);
    let db = Store::open(&path)?;
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], true);
    let cursor = admit_at(&db, &thread, "again", "/timed-work 3 ref:#1", START)?;
    db.start_timed_work(&thread, cursor, &route()?, 1, START)?;
    finish_turn(&db, &thread)?;
    db.write(|tx| {
        timed_work::migrate(tx)?;
        timed_work::migrate(tx)?;
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM timed_work WHERE thread_id=?1 AND released=0 AND reported_cursor IS NULL",
            [&thread],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
        let old: String = tx.query_row(
            "SELECT job_id FROM timed_stages WHERE thread_id=?1 AND origin<>?2 AND todo_id=1",
            params![thread, cursor],
            |r| r.get(0),
        )?;
        timed_work::stop_job(tx, &thread, &old, "Late stop")?;
        Ok(())
    })?;
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["active"], true);
    db.admit(&thread, "stop-latest", "/timed-work stop")?;
    finish_turn(&db, &thread)?;
    assert!(db.tick_timed_work(END)?);
    let status = db.timed_work_status(&thread)?.unwrap();
    assert_eq!(status["origin"], cursor);
    assert_eq!(status["stopped"], true);
    assert!(db.tick_timed_work(START + 180_000)?);
    assert_eq!(reports(&db, &thread)?.len(), 2);
    assert!(!reports(&db, &thread)?[0].contains("停止した"));
    assert_eq!(
        dir.path()
            .read_dir()?
            .filter(|item| item
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("db.pre-schema-28-"))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn timed_work_rejects_overlap_until_terminal_tested_integration() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Integration gate")?.id;
    db.todo_add(&thread, "A")?;
    db.todo_add(&thread, "B")?;
    let origin = admit(&db, &thread, "/timed-work 120 #1")?;
    db.start_timed_work(&thread, origin, &route()?, 3, START)?;
    finish_turn(&db, &thread)?;
    let job = db.active_workers()?.pop().unwrap();
    let request = admit_at(&db, &thread, "again", "/timed-work 60 #2", START)?;
    let start = || db.start_timed_work(&thread, request, &route()?, 3, START);
    assert!(start().is_err());
    let remote = json!({"reported_outcome":"succeeded","integration":{"status":"not_started","after":0}});
    db.checkpoint_worker(&job, Some(&remote.to_string()), &[])?;
    db.finish_worker(&job, "completed", "Not yet integrated", None, None, None)?;
    assert!(start().is_err());
    assert!(matches!(
        db.queue_integration_retry(&thread, &job.id, Some(0))?,
        Action::Accepted(_)
    ));
    assert!(start().is_err());
    let retry = db.active_workers()?.pop().unwrap();
    let mut checkpoint: Value = serde_json::from_str(retry.remote.as_ref().unwrap())?;
    checkpoint["integration"] = json!({"status":"integrated","reason":"Tested","tests":"passed"});
    checkpoint["integration_retry"] = false.into();
    db.finish_integration_retry(&retry, &checkpoint, None, false)?;
    assert_eq!(start()?["origin"], request);
    assert_eq!(db.active_workers()?.len(), 1);
    Ok(())
}

#[test]
fn timed_work_competing_direct_starts_and_clocks_have_one_winner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = db.create("Atomic grants")?.id;
    db.todo_add(&thread, "A")?;
    db.todo_add(&thread, "B")?;
    let other = Store::open(&path)?;
    let barrier = std::sync::Barrier::new(2);
    let compete = |db: &Store, id| -> Result<bool> {
        barrier.wait();
        let Admission::New(cursor) = db.admit(&thread, &format!("race{id}"), &format!("/timed-work 1 #{id}"))?
        else {
            return Ok(false);
        };
        let accepted = db
            .start_timed_work(
                &thread,
                cursor.try_into()?,
                &route()?,
                2,
                crate::jobs::overview::now_ms(),
            )
            .is_ok();
        finish_turn(db, &thread)?;
        Ok(accepted)
    };
    std::thread::scope(|s| -> Result<()> {
        let one = s.spawn(|| compete(&db, 1));
        let two = s.spawn(|| compete(&other, 2));
        assert_ne!(one.join().unwrap()?, two.join().unwrap()?);
        Ok(())
    })?;
    assert_eq!(db.active_workers()?.len(), 1);
    std::thread::scope(|s| -> Result<()> {
        let one = s.spawn(|| db.tick_timed_work(END));
        let two = s.spawn(|| other.tick_timed_work(END));
        assert_ne!(one.join().unwrap()?, two.join().unwrap()?);
        Ok(())
    })?;
    assert_eq!(reports(&db, &thread)?.len(), 1);
    Ok(())
}

fn allocate(db: &Store, thread: &str, args: Value, reserve: bool) -> Result<Value> {
    db.allocate_timed_work(thread, serde_json::from_value(args)?, &route()?, 3, START, reserve)
}

#[test]
fn timed_work_no_budget_from_estimates_quotes_plan_replay_or_untrusted_turns() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Direct only")?.id;
    db.todo_add(&thread, "Book Harness")?;
    let args = |origin| json!({"origin":origin,"minutes":60,"stages":[{"todo_id":1}]});
    for (n, text) in [
        "Book Harnessは1時間でできる？",
        "Book Harnessを1時間進めて？",
        "例：「Book Harnessを1時間進めて」",
        "Book Harnessを1時間で進める計画だけ",
        "Book Harnessを1時間くらい進めて",
        "Book Harnessを1時間または2時間進めて",
        "Book Harnessを1時間半進めて",
        "Book Harnessを進めて",
        "Otherを1時間進めて",
        "Book Harnessを1.5時間進めて",
        "Book Harnessを1時間後に開始して",
        "Book Harnessを1時間進めないで",
        "Book Harnessを0分進めて",
        "Book Harnessを25時間進めて",
    ]
    .into_iter()
    .enumerate()
    {
        let origin = admit_at(&db, &thread, &format!("case{n}"), text, START)?;
        assert!(
            db.timed_authorization(&db.active_turn(&thread)?.unwrap())?.is_none(),
            "{text}"
        );
        assert!(allocate(&db, &thread, args(origin), false).is_err(), "{text}");
        finish_turn(&db, &thread)?;
    }
    let text = "Book Harnessを1時間進めて";
    for id in [
        "scheduled:copy",
        "worker:copy",
        "external:copy",
        "regenerate:copy",
        "followups:copy",
    ] {
        let origin = admit_at(&db, &thread, id, text, START)?;
        assert!(allocate(&db, &thread, args(origin), true).is_err());
        finish_turn(&db, &thread)?;
    }
    db.admit_post(&thread, "nonchat", text, &[], None)?;
    let cursor = db.active_turn(&thread)?.unwrap().cursor;
    assert!(allocate(&db, &thread, args(cursor), true).is_err());
    finish_turn(&db, &thread)?;
    db.set_permission_mode(&thread, PermissionMode::Plan)?;
    let origin = admit_at(&db, &thread, "planning", text, START)?;
    assert!(allocate(&db, &thread, args(origin), false).is_err());
    finish_turn(&db, &thread)?;
    db.set_permission_mode(&thread, PermissionMode::AcceptEdits)?;
    let origin = admit_at(&db, &thread, "allowed", text, START)?;
    allocate(&db, &thread, args(origin), false)?;
    finish_turn(&db, &thread)?;
    assert!(matches!(db.admit(&thread, "allowed", text)?, Admission::Replay(_)));
    assert!(allocate(&db, &thread, args(origin), false).is_err());
    assert_eq!(db.worker_status(&thread, None)?.len(), 1);
    Ok(())
}

#[test]
fn timed_work_deferred_never_starts_on_failure_hold_cancel_permission_change_or_unverified_promotion() -> Result<()>
{
    for action in ["failure", "hold", "stop", "mode", "cancel", "integration", "unreported"] {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("db"))?;
        let thread = db.create("Wait")?.id;
        db.todo_add(&thread, "Book Harness")?;
        db.admit(&thread, "parent", "Fix scheduler")?;
        db.delegate(&thread, "local", &json!({"instruction":"Synthetic scheduler"}), 2)?;
        let parent = db.active_workers()?.pop().unwrap();
        finish_turn(&db, &thread)?;
        let origin = admit(&db, &thread, "Book Harnessを1時間進めて")?;
        let args = json!({"origin":origin,"minutes":30,"stages":[{"todo_id":1}],"after_job_id":parent.id});
        allocate(&db, &thread, args.clone(), false)?;
        if action == "cancel" {
            db.cancel_turn(&thread, None)?;
        }
        finish_turn(&db, &thread)?;
        match action {
            "hold" => {
                db.todo_spec(&thread, 1, "", true)?;
                db.todo_spec(&thread, 1, "", false)?;
            }
            "stop" => {
                db.admit(&thread, "stop", "/timed-work stop")?;
                finish_turn(&db, &thread)?;
            }
            "mode" => {
                db.set_permission_mode(&thread, PermissionMode::Plan)?;
            }
            "integration" => {
                db.checkpoint_worker(&parent,Some(r#"{"reported_outcome":"succeeded","integration":{"status":"integrated","tests":"failed"}}"#),&[])?;
            }
            _ => {}
        }
        match action {
            "failure" => {
                db.finish_worker(&parent, "failed", "Failure", None, None, None)?;
            }
            "unreported" | "integration" => {
                db.finish_worker(&parent, "completed", "Result", None, None, None)?;
            }
            _ => succeed(&db, &parent)?,
        }
        db.tick_timed_work(START)?;
        assert!(!db.tick_timed_work(END)?);
        assert!(db.active_workers()?.is_empty(), "{action}");
        assert_eq!(db.worker_status(&thread, None)?.len(), 1);
        assert!(db.timed_work_status(&thread)?.is_none(), "{action}");
        assert!(reports(&db, &thread)?.is_empty());
        assert!(allocate(&db, &thread, args, false).is_err());
    }
    Ok(())
}

#[test]
fn timed_work_saved_budget_is_single_use_scoped_and_does_not_require_a_new_time_phrase() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Budget")?.id;
    db.todo_add(&thread, "Book Harness の編集")?;
    db.todo_add(&thread, "Book Harness の検証")?;
    let original = admit(&db, &thread, "Book Harnessを１時間進めて")?;
    let mut grant = json!({"origin":original,"minutes":60,"stages":[{"todo_id":1,"partial":true}]});
    allocate(&db, &thread, grant.clone(), true)?;
    finish_turn(&db, &thread)?;
    for (key, text) in [
        ("worker:fake", "Book Harness"),
        ("scheduled:test", "Book Harness"),
        ("external:test", "Book Harness"),
        ("question", "Book Harnessの件は？"),
        ("other", "Otherを進めて"),
    ] {
        let cursor = admit_at(&db, &thread, key, text, START)?;
        grant["authorization_origin"] = json!(original);
        grant["origin"] = json!(cursor);
        assert!(db.timed_authorization(&db.active_turn(&thread)?.unwrap())?.is_none());
        assert!(allocate(&db, &thread, grant.clone(), false).is_err());
        finish_turn(&db, &thread)?;
    }
    let cursor = admit_at(&db, &thread, "continue", "Book Harness の配分はそっちに一任する", START)?;
    grant["origin"] = json!(cursor);
    grant["minutes"] = json!(15);
    for forbidden in [json!([{"todo_id":1}]), json!([{"todo_id":2}])] {
        let mut extended = grant.clone();
        extended["stages"] = forbidden;
        assert!(allocate(&db, &thread, extended, false).is_err());
    }
    let status = allocate(&db, &thread, grant.clone(), false)?;
    assert_eq!(status["deadline_ms"], START + 15 * 60_000);
    assert_eq!(status["origin"], original);
    succeed(&db, &db.active_workers()?.pop().unwrap())?;
    assert!(allocate(&db, &thread, grant.clone(), false).is_err());
    finish_turn(&db, &thread)?;
    grant["origin"] = json!(admit_at(&db, &thread, "again", "Book Harness の続きも任せた", START)?);
    assert!(allocate(&db, &thread, grant, false).is_err());
    assert_eq!(db.worker_status(&thread, None)?.len(), 1);
    Ok(())
}

#[test]
fn timed_work_released_slot_still_checks_prompts_and_rejects_wrong_job_origin() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = plan(&db)?;
    for _ in 0..2 {
        succeed(&db, &db.active_workers()?.pop().unwrap())?;
    }
    db.admit(&thread, "other", "Other job")?;
    db.delegate(&thread, "local", &json!({"instruction":"Unrelated"}), 3)?;
    let other = db.active_workers()?.pop().unwrap();
    db.checkpoint_worker(
        &other,
        Some(r#"{"job":"other","started":true}"#),
        &[EventBody::WorkerPrompt {
            job_id: other.id.clone(),
            prompt_id: "approval".into(),
            kind: PromptKind::Approval,
            text: "Other prompt".into(),
            approval_choices: None,
        }],
    )?;
    finish_turn(&db, &thread)?;
    let origin = admit_at(&db, &thread, "fresh", "/timed-work 1 ref:#1", START)?;
    assert!(db.start_timed_work(&thread, origin, &route()?, 3, START).is_err());
    assert!(matches!(db.approve(&thread, "approval", true)?, Action::Accepted(_)));
    db.start_timed_work(&thread, origin, &route()?, 3, START)?;
    let mut next = db
        .active_workers()?
        .into_iter()
        .find(|job| job.origin == origin)
        .unwrap();
    db.checkpoint_worker(&next, Some(&json!({"input":{"start_before_ms":END}}).to_string()), &[])?;
    next.origin = other.origin;
    assert!(db.timed_start_deadline(&next, &route()?, START).is_err());
    assert!(!db.claim_timed_submission(&next, END)?);
    assert_eq!(db.timed_attempt(&next.id)?, Some(false));
    Ok(())
}
