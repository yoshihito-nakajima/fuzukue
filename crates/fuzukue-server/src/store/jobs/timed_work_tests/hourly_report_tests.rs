use super::*;
use crate::rate_limits::Usage;
use fuzukue_server_protocol::{WorkerEvidence, WorkerReport, rate_limits::RateLimits};

const HOUR: i64 = 3_600_000;

fn configure(db: &Store, thread: &str, request: &str, text: &str, now: i64) -> Result<()> {
    admit_at(db, thread, request, text, now)?;
    let turn = db.active_turn(thread)?.unwrap();
    hourly_report::command(db, &turn, now)?;
    finish_turn(db, thread)
}

fn messages(db: &Store, thread: &str) -> Result<Vec<String>> {
    Ok(db
        .events_after(thread, 0)?
        .into_iter()
        .filter_map(|e| match e.body {
            EventBody::ReplyDelta { text, .. } if text.contains("Book 毎時報告") => Some(text),
            _ => None,
        })
        .collect())
}

fn ordinary(db: &Store, thread: &str, request: &str, spec: Value) -> Result<WorkerJob> {
    admit_at(db, thread, request, "Synthetic work", START)?;
    let (id, _) = db.delegate(thread, "local", &spec, 8)?;
    finish_turn(db, thread)?;
    Ok(db
        .active_workers()?
        .into_iter()
        .find(|j| j.id == id)
        .unwrap())
}

fn milestone(job: &WorkerJob, message: String) -> EventBody {
    EventBody::Progress {
        text: String::new(),
        worker_report: Some(WorkerReport::Milestone {
            job_id: job.id.clone(),
            event_id: message.clone(),
            message,
            step: Some(2),
            total: Some(5),
        }),
    }
}

#[test]
fn hourly_report_ordinary_scope_busy_restart_group_and_stop() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let t = db.create("Synthetic")?.id;
    let other = db.create("Other")?.id;
    let first = ordinary(&db, &t, "a", json!({"instruction":"A"}))?;
    let second = ordinary(&db, &t, "b", json!({"instruction":"B"}))?;
    let foreign = ordinary(&db, &other, "x", json!({"instruction":"X"}))?;
    assert!(!db.tick_timed_work(START)?);
    let command = format!("/hourly-report start {} {}", first.id, second.id);
    configure(&db, &t, "enable", &command, START)?;
    configure(&db, &t, "again", &command, START + 1)?;
    let due = START + HOUR;
    assert_eq!(db.hourly_report_status(&t)?["next_ms"], due);
    admit_at(&db, &t, "busy", "Synthetic post", due - 1)?;
    let turn = db.active_turn(&t)?.unwrap();
    assert!(
        db.set_hourly_report(
            &t,
            serde_json::from_value(json!({
        "origin":turn.cursor,"enabled":true,"job_ids":[foreign.id]}))?,
            due
        )
        .is_err()
    );
    assert!(!db.tick_timed_work(due - 1)?);
    assert!(!db.tick_timed_work(due)?);
    assert_eq!(db.hourly_report_status(&t)?["pending"], true);
    assert!(messages(&db, &t)?.is_empty());
    drop(db);
    let db = Store::open(&path)?;
    assert!(!db.tick_timed_work(due + 1)?);
    assert_eq!(db.active_turn(&t)?.unwrap().cursor, turn.cursor);
    finish_turn(&db, &t)?;
    let sent = messages(&db, &t)?;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("対象 2 件") && sent[0].contains("新規 不明、再確認 不明"));
    assert!(sent[0].contains("速度 不明") && sent[0].contains("利用枠消費は不明"));
    assert!(db.active_turn(&t)?.is_none());
    assert!(db.timed_work_status(&t)?.is_none());
    assert!(messages(&db, &other)?.is_empty());
    drop(db);
    let db = Store::open(&path)?;
    assert!(!db.tick_timed_work(due + 2)?);
    assert!(db.tick_timed_work(due + 4 * HOUR)?);
    assert!(!db.tick_timed_work(due + 4 * HOUR)?);
    assert_eq!(messages(&db, &t)?.len(), 2);
    configure(&db, &t, "stop", "/hourly-report stop", due + 4 * HOUR)?;
    assert!(!db.tick_timed_work(due + 5 * HOUR)?);
    assert_eq!(db.active_workers()?.len(), 3);
    Ok(())
}

#[test]
fn hourly_report_idle_todo_resume_cancel_and_complete() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let t = db.create("Synthetic")?.id;
    let id = db.todo_add(&t, "Synthetic reading")?;
    configure(&db, &t, "on", &format!("/hourly-report start #{id}"), START)?;
    ordinary(&db, &t, "unrelated", json!({"instruction":"Other"}))?;
    let now = START + 9 * HOUR;
    assert!(!db.tick_timed_work(now)?);
    assert!(db.hourly_report_status(&t)?["next_ms"].is_null());
    let spec = json!({"instruction":"Sample","refs":[id]});
    let selected = ordinary(&db, &t, "selected", spec.clone())?;
    assert!(!db.tick_timed_work(now)?);
    assert!(!db.tick_timed_work(now + HOUR - 1)?);
    admit_at(&db, &t, "cancel", "Cancel synthetic job", now + HOUR - 1)?;
    db.cancel_worker(&t, &selected.id)?;
    finish_turn(&db, &t)?;
    assert!(!db.tick_timed_work(now + HOUR)?);
    assert!(messages(&db, &t)?.is_empty());
    assert!(db.finish_worker(&selected, "cancelled", "Synthetic", None, None, None)?);
    let next = ordinary(&db, &t, "resume", spec)?;
    assert!(!db.tick_timed_work(now + 5 * HOUR)?);
    assert!(db.tick_timed_work(now + 6 * HOUR)?);
    assert!(messages(&db, &t)?[0].contains("対象 1 件"));
    succeed(&db, &next)?;
    assert!(!db.tick_timed_work(now + 7 * HOUR)?);
    assert!(db.hourly_report_status(&t)?["next_ms"].is_null());
    assert_eq!(messages(&db, &t)?.len(), 1);
    Ok(())
}

#[test]
fn hourly_report_period_evidence_unique_pages_quality_and_observed_usage() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let t = db.create("Synthetic")?.id;
    let a = ordinary(&db, &t, "a", json!({"instruction":"A"}))?;
    let b = ordinary(&db, &t, "b", json!({"instruction":"B"}))?;
    let ignore = ordinary(&db, &t, "x", json!({"instruction":"X"}))?;
    let hash = "a".repeat(64);
    let new = |j: &WorkerJob, span: &str| milestone(j, format!("book_verified_new {hash}:{span}"));
    db.checkpoint_worker(&a, None, &[new(&a, "1-10")])?;
    configure(
        &db,
        &t,
        "on",
        &format!("/hourly-report start {} {}", a.id, b.id),
        START,
    )?;
    db.checkpoint_worker(
        &a,
        Some(r#"{"host":"fixture","test_outcome":"passed","started":true}"#),
        &[
            new(&a, "1-80"),
            new(&a, "5-25"),
            new(&a, "0-500"),
            milestone(&a, "9999 pages, 100000 tokens".into()),
        ],
    )?;
    db.checkpoint_worker(&ignore, None, &[new(&ignore, "200-300")])?;
    db.checkpoint_worker(
        &b,
        Some(r#"{"test_outcome":{"failed":"Exit(1)"}}"#),
        &[EventBody::Progress {
            text: String::new(),
            worker_report: Some(WorkerReport::Outcome {
                job_id: b.id.clone(),
                outcome: "succeeded".into(),
                summary: String::new(),
                reason: None,
                evidence: vec![
                    WorkerEvidence {
                        kind: "book_verified_new".into(),
                        id: format!("{hash}:60-111"),
                    },
                    WorkerEvidence {
                        kind: "book_verified_reviewed".into(),
                        id: format!("{hash}:111-115"),
                    },
                ],
            }),
        }],
    )?;
    let usage = Usage::default();
    let now = (START + HOUR) / 1000;
    usage.record_at(
        Some("fixture"),
        RateLimits::codex_account(
            &json!({"rateLimits":{"primary":{
                "usedPercent":27,"windowDurationMins":300,"resetsAt":now+3600
            }}}),
            now,
        ),
        now,
    );
    assert!(db.tick_reports(START + HOUR, &usage)?);
    let s = &messages(&db, &t)?[0];
    for expected in [
        "新規 100 ページ",
        "再確認 5 ページ",
        "100.0 ページ/時",
        "成功 1 件、失敗 1 件",
        "テスト失敗",
        "残り73%",
        "利用枠消費は不明",
    ] {
        assert!(s.contains(expected), "{s}");
    }
    assert!(!s.contains("9999") && !s.contains("fixture") && !s.contains(&hash));
    db.checkpoint_worker(&a, None, &[new(&a, "101-120")])?;
    assert!(db.tick_reports(START + 3 * HOUR, &usage)?);
    let s = &messages(&db, &t)?[1];
    assert!(
        s.contains("新規 5 ページ") && s.contains("2.5 ページ/時") && s.contains("観測値 不明"),
        "{s}"
    );
    Ok(())
}

#[test]
fn hourly_report_v31_existing_work_off_by_default_competing_clocks_coalesce() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let t = db.create("Synthetic")?.id;
    let a = ordinary(&db, &t, "work", json!({"instruction":"Synthetic"}))?;
    db.write(|tx| {
        Ok(tx.execute_batch(
            "DROP VIEW hourly_active; DROP VIEW hourly_scope; DROP TABLE hourly_todos;
         DROP TABLE hourly_reports; PRAGMA user_version=31;",
        )?)
    })?;
    drop(db);
    let db = Store::open(&path)?;
    assert!(!db.tick_timed_work(START)?);
    assert_eq!(db.hourly_report_status(&t)?["enabled"], false);
    assert_eq!(db.active_workers()?.len(), 1);
    configure(
        &db,
        &t,
        "enable",
        &format!("/hourly-report start {}", a.id),
        START,
    )?;
    let other = Store::open(&path)?;
    let (one, two) = std::thread::scope(|s| {
        let one = s.spawn(|| db.tick_timed_work(START + HOUR));
        let two = s.spawn(|| other.tick_timed_work(START + HOUR));
        (one.join().unwrap(), two.join().unwrap())
    });
    assert_ne!(one?, two?);
    assert_eq!(messages(&db, &t)?.len(), 1);
    admit_at(&db, &t, "busy", "Synthetic", START + HOUR + 1)?;
    db.checkpoint_worker(&a, None, &[milestone(&a, "Synthetic first step".into())])?;
    assert!(!db.tick_timed_work(START + 2 * HOUR)?);
    db.checkpoint_worker(&a, None, &[milestone(&a, "Synthetic next step".into())])?;
    assert!(!db.tick_timed_work(START + 3 * HOUR)?);
    finish_turn(&db, &t)?;
    let sent = messages(&db, &t)?;
    assert_eq!(sent.len(), 2);
    assert!(sent[1].contains("120 分間") && sent[1].contains("進捗記録 2 件"));
    assert!(!other.tick_timed_work(START + 3 * HOUR)?);
    Ok(())
}

#[test]
fn hourly_report_compaction_defers_without_answering_or_dispatching() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let t = db.create("Synthetic")?.id;
    let a = ordinary(&db, &t, "a", json!({"instruction":"A"}))?;
    let b = ordinary(&db, &t, "b", json!({"instruction":"B"}))?;
    configure(
        &db,
        &t,
        "on",
        &format!("/hourly-report start {} {}", a.id, b.id),
        START,
    )?;
    db.checkpoint_worker(
        &a,
        None,
        &[EventBody::WorkerPrompt {
            job_id: a.id.clone(),
            prompt_id: "fixture".into(),
            kind: PromptKind::Approval,
            text: "Synthetic".into(),
            approval_choices: None,
        }],
    )?;
    integrated(&db, &b)?;
    db.write(|tx| {
        tx.execute(
            "UPDATE desk_compactions SET state='running' WHERE thread_id=?1",
            [&t],
        )?;
        Ok(())
    })?;
    assert!(!db.tick_timed_work(START + HOUR)?);
    assert!(messages(&db, &t)?.is_empty());
    db.recover_compactions()?;
    assert!(db.tick_timed_work(START + HOUR + 1)?);
    let msg = &messages(&db, &t)?[0];
    assert!(
        msg.contains("承認待ち") && msg.contains("期間内の完了 1 件") && msg.contains("成功 1 件"),
        "{msg}"
    );
    assert!(db.active_turn(&t)?.is_none());
    assert_eq!(db.active_workers()?.len(), 1);
    assert!(!db.worker_cancelled(&a.id)?);
    assert!(matches!(
        db.approve(&t, "fixture", true)?,
        Action::Accepted(_)
    ));
    Ok(())
}

#[test]
fn hourly_report_frequency_is_not_a_grant_and_notifications_cannot_opt_in() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let t = db.create("Synthetic")?.id;
    let todo = db.todo_add(&t, "Book")?;
    for (request, text) in [
        ("interval", "Bookを1時間ごとに報告しながら進めて"),
        ("worker:synthetic", "/hourly-report start #1"),
        ("external:synthetic", "/hourly-report start #1"),
        ("scheduled:synthetic", "/hourly-report start #1"),
    ] {
        let cursor = admit_at(&db, &t, request, text, START)?;
        let turn = db.active_turn(&t)?.unwrap();
        assert!(db.timed_authorization(&turn)?.is_none());
        if turn.source() != "user" {
            assert!(
                db.set_hourly_report(
                    &t,
                    serde_json::from_value(json!({
                "enabled":true,"origin":cursor,"todo_ids":[todo]}))?,
                    START
                )
                .is_err()
            );
        }
        finish_turn(&db, &t)?;
    }
    assert_eq!(db.hourly_report_status(&t)?["enabled"], false);
    assert!(db.active_workers()?.is_empty());
    Ok(())
}

#[test]
fn hourly_report_deadline_collision_is_one_final_and_does_not_extend() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let t = db.create("Synthetic")?.id;
    let id = db.todo_add(&t, "Sample")?;
    let origin = admit(&db, &t, &format!("/timed-work 120 #{id}"))?;
    db.start_timed_work(&t, origin, &route()?, 1, START)?;
    finish_turn(&db, &t)?;
    configure(&db, &t, "on", &format!("/hourly-report start #{id}"), START)?;
    assert!(db.tick_timed_work(START + HOUR)?);
    assert_eq!(messages(&db, &t)?.len(), 1);
    assert_eq!(
        db.timed_work_status(&t)?.unwrap()["deadline_ms"],
        START + 2 * HOUR
    );
    assert_eq!(db.active_workers()?.len(), 1);
    admit_at(&db, &t, "busy", "Synthetic", START + HOUR + 1)?;
    assert!(db.tick_timed_work(START + 2 * HOUR)?);
    finish_turn(&db, &t)?;
    let finals = reports(&db, &t)?;
    assert_eq!(finals.len(), 1);
    assert!(finals[0].contains("Book 毎時報告"));
    assert_eq!(messages(&db, &t)?.len(), 2);
    assert!(!db.tick_timed_work(START + 3 * HOUR)?);
    Ok(())
}
