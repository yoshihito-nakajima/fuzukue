use super::*;
use continuation::settings;

const FIVE: i64 = 5 * 60_000;

fn book(db: &Store) -> Result<String> {
    let thread = db.create("Synthetic Book Harness")?.id;
    let mut ids = Vec::new();
    for n in 1..=3 {
        let id = db.todo_add(&thread, &format!("Book Harness：第{n}章"))?;
        db.todo_spec(&thread, id, "Synthetic text only", false)?;
        ids.push(id);
    }
    let origin = admit(db, &thread, &format!("/timed-work 5 ref:#{} #{}", ids[0], ids[1]))?;
    db.start_timed_work(&thread, origin, &route()?, 1, START)?;
    finish_turn(db, &thread)?;
    Ok(thread)
}

fn extend(db: &Store, thread: &str, cursor: i64, now: i64) -> Result<Value> {
    db.extend_timed_work(thread, cursor, &settings()?, now)
}

#[test]
fn timed_work_extend_book_five_plus_five_survives_restart_append_and_both_boundaries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = book(&db)?;
    let append = admit_at(&db, &thread, "append", "/timed-work append #3", START)?;
    db.append_timed_work(&thread, append, &settings()?, START)?;
    finish_turn(&db, &thread)?;
    let old = START + FIVE;
    let new = old + FIVE;
    let first = db.active_workers()?.pop().unwrap();
    let checkpoint = json!({"input":{"start_before_ms":old,"workspace":"project"}});
    db.checkpoint_worker(&first, Some(&checkpoint.to_string()), &[])?;
    let before = db.timed_work_status(&thread)?.unwrap();
    let scope = |db: &Store| db.read(|conn| {
        Ok(conn.query_row("SELECT route FROM timed_work", [], |r| r.get::<_, String>(0))?)
    });
    let binding = scope(&db)?;
    let text = "今の時間枠を5分延長して";
    let cursor = admit_at(&db, &thread, "more", text, START + 120_000)?;
    assert_eq!(db.admit(&thread, "more", text)?, Admission::Replay(cursor as u64));
    assert_eq!(db.admit(&thread, "more", "/timed-work extend 6")?, Admission::Conflict);
    assert!(db.timed_authorization(&db.active_turn(&thread)?.unwrap())?.is_none());
    assert!(db.delegate(&thread, "local", &json!({"instruction":"unrelated"}), 4).is_err());
    drop(db);
    let db = Store::open(&path)?;
    let status = extend(&db, &thread, cursor, START + 120_000)?;
    assert_eq!(status["origin"], before["origin"]);
    assert_eq!(status["original_deadline_ms"], old);
    assert_eq!(status["deadline_ms"], new);
    assert_eq!(status["remaining_ms"], 480_000);
    assert_eq!(status["extended_minutes"], 5);
    assert_eq!(status["stages"], before["stages"]);
    assert_eq!(status["remaining_stage_slots"], 61);
    assert_eq!(status["pending_todo_ids"], json!([1,2,3]));
    assert_eq!(scope(&db)?, binding);
    assert!(extend(&db, &thread, cursor, old - 1).is_err());
    finish_turn(&db, &thread)?;
    drop(db);
    let db = Store::open(&path)?;
    assert_eq!(db.admit(&thread, "more", text)?, Admission::Replay(cursor as u64));
    assert!(!db.tick_timed_work(old - 1)?);
    assert!(!db.tick_timed_work(old)?);
    assert!(!db.tick_timed_work(old + 1)?);
    assert!(reports(&db, &thread)?.is_empty());
    let queued = db.dispatchable_workers(&Default::default(), 1)?.pop().unwrap();
    assert_eq!(queued.id, first.id);
    assert_eq!(queued.spec, first.spec);
    assert_eq!(db.timed_start_deadline(&queued, &route()?, old)?, Some(new));
    assert!(!db.checkpoint_preflight(&queued, &checkpoint.to_string(), None, Some(old))?);
    assert!(!db.claim_timed_submission(&queued, old)?);
    assert!(db.claim_timed_submission(&queued, new)?);
    succeed(&db, &queued)?;
    integrated(&db, &db.active_workers()?.pop().unwrap())?;
    let last = db.active_workers()?.pop().unwrap();
    assert_eq!(db.timed_start_deadline(&last, &route()?, new - 1)?, Some(new));
    assert!(db.timed_start_deadline(&last, &route()?, new).is_err());
    assert!(!db.tick_timed_work(new - 1)?);
    assert!(db.tick_timed_work(new)?);
    assert!(db.active_workers()?.is_empty());
    drop(db);
    let db = Store::open(&path)?;
    assert!(!db.tick_timed_work(new + 1)?);
    let sent = reports(&db, &thread)?;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("計 5 分延長") && sent[0].contains("#3 追加"));
    Ok(())
}

#[test]
fn timed_work_extension_rejects_non_grants_and_caps_total_duration() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = book(&db)?;
    for (i, text) in [
        "別件をあと30分延長して", "Bookをあと30分延長して", "Book Harnessを5分延長して？",
        "今の時間枠を5分または10分延長して", "今の時間枠を5分延長しないで",
        "「今の時間枠を5分延長して」", "例：/timed-work extend 5", "5分延長して",
        "/timed-work extend 0", "/timed-work extend -5", "/timed-work extend 5 #2",
        "/timed-work extend 1.5", "/timed-work extend 5\n#1", "/timed-work extend 1436",
        "今の時間枠を999999999999999999999分延長して", "Book Harnessを5分延長して進めて",
    ].into_iter().enumerate() {
        let post = admit_at(&db, &thread, &format!("no{i}"), text, START)?;
        assert!(extend(&db, &thread, post, START).is_err(), "{text}");
        assert!(db.timed_authorization(&db.active_turn(&thread)?.unwrap())?.is_none());
        finish_turn(&db, &thread)?;
    }
    let text = "/timed-work extend 5";
    for key in ["scheduled:fake", "worker:fake", "external:fake", "regenerate:fake"] {
        let post = admit_at(&db, &thread, key, text, START)?;
        assert!(extend(&db, &thread, post, START).is_err());
        finish_turn(&db, &thread)?;
    }
    db.admit_post(&thread, "research", text, &[], None)?;
    assert!(extend(&db, &thread, db.active_turn(&thread)?.unwrap().cursor, START).is_err());
    assert_eq!(db.admit_message(&thread, "busy", text, &[], true)?, Admission::Busy);
    finish_turn(&db, &thread)?;
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["deadline_ms"], START + FIVE);
    let first = admit_at(&db, &thread, "first", text, START)?;
    extend(&db, &thread, first, START)?;
    finish_turn(&db, &thread)?;
    let second = admit_at(&db, &thread, "second", "/timed-work extend 1430", START)?;
    let status = extend(&db, &thread, second, START)?;
    assert_eq!(status["deadline_ms"], START + 1440 * 60_000);
    assert_eq!(status["extension_count"], 2);
    finish_turn(&db, &thread)?;
    let over = admit_at(&db, &thread, "over", "/timed-work extend 1", START)?;
    assert!(extend(&db, &thread, over, START).is_err());
    Ok(())
}

#[test]
fn timed_work_extension_concurrent_consumers_commit_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = book(&db)?;
    let cursor = admit_at(&db, &thread, "extend", "Book Harnessをあと５分延長して", START)?;
    let other = Store::open(&path)?;
    let barrier = std::sync::Barrier::new(2);
    let compete = |db: &Store| {
        barrier.wait();
        extend(db, &thread, cursor, START + FIVE - 1)
    };
    std::thread::scope(|s| {
        let a = s.spawn(|| compete(&db));
        let b = s.spawn(|| compete(&other));
        assert_ne!(a.join().unwrap().is_ok(), b.join().unwrap().is_ok());
    });
    let status = db.timed_work_status(&thread)?.unwrap();
    assert_eq!(status["extension_count"], 1);
    assert_eq!(status["deadline_ms"], START + 2 * FIVE);
    Ok(())
}

#[test]
fn timed_work_extension_loses_to_stop_completion_and_expiry_without_holding_release() -> Result<()> {
    for race in ["stop", "complete", "expire", "freeze", "stale"] {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("db"))?;
        let thread = book(&db)?;
        let old = START + FIVE;
        let post = admit_at(&db, &thread, "extend", "/timed-work extend 5", START)?;
        match race {
            "stop" => db.write(|tx| timed_work::stop(tx, &thread, None, "stop", true).map(drop))?,
            "complete" => {
                for _ in 0..2 {
                    succeed(&db, &db.active_workers()?.pop().unwrap())?;
                }
                assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], true);
            }
            "freeze" => assert!(db.tick_timed_work(old)?),
            "stale" => db.write(|tx| {
                tx.execute("UPDATE timed_extensions SET deadline_ms=deadline_ms-1", [])?;
                Ok(())
            })?,
            _ => {}
        }
        assert!(extend(&db, &thread, post, if race == "expire" { old } else { old - 1 }).is_err(), "{race}");
        assert_eq!(db.timed_work_status(&thread)?.unwrap()["deadline_ms"], old);
        finish_turn(&db, &thread)?;
        db.tick_timed_work(old)?;
        assert_eq!(reports(&db, &thread)?.len(), 1);
        assert!(!db.tick_timed_work(old + FIVE)?);
    }
    Ok(())
}

#[test]
fn timed_work_extension_serializes_with_stop_last_completion_and_report_freeze() -> Result<()> {
    for race in ["stop", "complete", "freeze"] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("db");
        let db = Store::open(&path)?;
        let thread = book(&db)?;
        succeed(&db, &db.active_workers()?.pop().unwrap())?;
        let last = db.active_workers()?.pop().unwrap();
        let old = START + FIVE;
        let cursor = admit_at(&db, &thread, "extend", "今の時間枠を5分延長して", old - 1)?;
        let other = Store::open(&path)?;
        let barrier = std::sync::Barrier::new(2);
        let won = std::thread::scope(|s| -> Result<bool> {
            let contender = s.spawn(|| -> Result<()> {
                barrier.wait();
                match race {
                    "stop" => other.write(|tx| timed_work::stop(tx, &thread, None, "stop", true).map(drop)),
                    "complete" => succeed(&other, &last),
                    _ => other.tick_timed_work(old).map(drop),
                }
            });
            barrier.wait();
            let won = extend(&db, &thread, cursor, old - 1).is_ok();
            contender.join().unwrap()?;
            Ok(won)
        })?;
        let due = if won { old + FIVE } else { old };
        let status = db.timed_work_status(&thread)?.unwrap();
        assert_eq!(status["deadline_ms"], due);
        assert_eq!(status["extended_minutes"], if won { 5 } else { 0 });
        if race == "complete" {
            assert_eq!(status["released"], true);
        } else if race == "stop" {
            assert_eq!(status["stopped"], true);
        }
        assert!(reports(&db, &thread)?.is_empty());
        finish_turn(&db, &thread)?;
        db.tick_timed_work(old)?;
        assert_eq!(reports(&db, &thread)?.len(), usize::from(!won));
        other.tick_timed_work(old + FIVE)?;
        assert_eq!(reports(&db, &thread)?.len(), 1);
        assert!(!db.tick_timed_work(old + FIVE + 1)?);
    }
    Ok(())
}

#[test]
fn timed_work_extension_migrates_v30_without_authorizing_history_or_changing_scope() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = book(&db)?;
    let old_turn = admit_at(&db, &thread, "legacy", "/timed-work extend 5", START)?;
    db.write(|tx| Ok(tx.execute_batch("DROP TABLE timed_extensions; PRAGMA user_version=30;")?))?;
    drop(db);
    let db = Store::open(&path)?;
    assert!(extend(&db, &thread, old_turn, START).is_err());
    finish_turn(&db, &thread)?;
    let other = book(&db)?;
    let cursor = admit_at(&db, &thread, "fresh", "/timed-work extend 5", START)?;
    assert!(extend(&db, &other, cursor, START).is_err());
    let changed = toml::from_str(r#"
        [models]
        front = "fixture"
        [toryo]
        host = "local"
        project_workspace = "project"
        project_model = "worker"
        owner_key_file = "fixture"
        writable = true
        allow_network = true
    "#)?;
    assert!(db.extend_timed_work(&thread, cursor, &changed, START).is_err());
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["deadline_ms"], START + FIVE);
    db.cancel_turn(&thread, Some(cursor as u64))?;
    assert!(extend(&db, &thread, cursor, START).is_err());
    finish_turn(&db, &thread)?;
    let post = admit_at(&db, &thread, "now", "/timed-work extend 5", START)?;
    assert_eq!(extend(&db, &thread, post, START)?["deadline_ms"], START + 2 * FIVE);
    assert_eq!(db.timed_work_status(&other)?.unwrap()["deadline_ms"], START + FIVE);
    assert_eq!(db.worker_status(&thread, None)?.len(), 2);
    Ok(())
}
