use super::*;
use crate::settings::Settings;

pub(super) fn settings() -> Result<Settings> {
    Ok(toml::from_str(
        r#"
        [models]
        front = "fixture"
        [toryo]
        host = "local"
        project_workspace = "project"
        project_model = "worker"
        owner_key_file = "fixture"
        writable = true
        "#,
    )?)
}

fn chapters(db: &Store, count: i64) -> Result<String> {
    let thread = db.create("Synthetic chapters")?.id;
    for n in 1..=count {
        db.todo_add(&thread, &format!("Fixture：第{n}章"))?;
    }
    let origin = admit(db, &thread, "/timed-work 1 #1 #2")?;
    db.start_timed_work(&thread, origin, &route()?, 1, START)?;
    finish_turn(db, &thread)?;
    Ok(thread)
}

fn extend(db: &Store, thread: &str, cursor: i64) -> Result<Value> {
    db.append_timed_work(thread, cursor, &settings()?, START + 1)
}

#[test]
fn timed_work_append_next_chapter_stays_in_the_tail_volume() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Synthetic volumes")?.id;
    for title in ["合成本：第1巻第1章", "合成本：第2巻第2章", "合成本：第1巻の第2章"] {
        db.todo_add(&thread, title)?;
    }
    let origin = admit(&db, &thread, "/timed-work 1 #1")?;
    db.start_timed_work(&thread, origin, &route()?, 1, START)?;
    finish_turn(&db, &thread)?;
    let post = admit_at(&db, &thread, "append", "今の時間枠に次の章を追加して", START)?;
    let status = extend(&db, &thread, post)?;
    assert_eq!(status["deadline_ms"], END);
    assert_eq!(status["pending_todo_ids"], json!([1, 3]));
    finish_turn(&db, &thread)?;
    let next = admit_at(&db, &thread, "missing", "今の時間枠に次の章を追加して", START)?;
    assert!(extend(&db, &thread, next).is_err());
    Ok(())
}

#[test]
fn timed_work_append_waits_behind_a_claimed_peer_and_never_borrows_its_slot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = chapters(&db, 3)?;
    let cursor = admit_at(&db, &thread, "append", "/timed-work append #3", START)?;
    extend(&db, &thread, cursor)?;
    finish_turn(&db, &thread)?;
    let first = db.active_workers()?.pop().unwrap();
    succeed(&db, &first)?;
    let second = db.active_workers()?.pop().unwrap();
    db.admit(&thread, "separate", "Independent synthetic work")?;
    let (peer, _) = db.delegate(&thread, "local", &json!({"instruction":"Separate check"}), 2)?;
    finish_turn(&db, &thread)?;
    integrated(&db, &second)?;
    let claimed = [peer.clone()].into();
    assert!(db.dispatchable_workers(&claimed, 1)?.is_empty());
    let ready = db.dispatchable_workers(&claimed, 2)?;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].origin, first.origin);
    assert!(db.tick_timed_work(END)?);
    assert_eq!(db.active_workers()?.len(), 1);
    assert_eq!(db.active_workers()?[0].id, peer);
    assert!(db.timed_start_deadline(&ready[0], &route()?, END - 1).is_err());
    assert_eq!(reports(&db, &thread)?.len(), 1);
    Ok(())
}

#[test]
fn timed_work_append_admission_wins_early_exhaustion_across_restart_and_duplicate_calls() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = chapters(&db, 5)?;
    integrated(&db, &db.active_workers()?.pop().unwrap())?;
    let second = db.active_workers()?.pop().unwrap();
    let text = "/timed-work append ref:#4 #3";
    let post = admit_at(&db, &thread, "more", text, START)?;
    assert_eq!(db.admit(&thread, "more", text)?, Admission::Replay(post as u64));
    assert_eq!(
        db.admit(&thread, "more", "/timed-work append #5")?,
        Admission::Conflict
    );
    integrated(&db, &second)?;
    let status = db.timed_work_status(&thread)?.unwrap();
    assert_eq!(status["append_pending"], true);
    assert_eq!(status["released"], false);
    assert!(db.active_workers()?.is_empty());
    drop(db);
    let db = Store::open(&path)?;
    let other = Store::open(&path)?;
    let barrier = std::sync::Barrier::new(2);
    let compete = |db: &Store| {
        barrier.wait();
        extend(db, &thread, post)
    };
    std::thread::scope(|s| -> Result<()> {
        let one = s.spawn(|| compete(&db));
        let two = s.spawn(|| compete(&other));
        let status = one.join().unwrap()?;
        assert_eq!(status, two.join().unwrap()?);
        assert_eq!(status["deadline_ms"], END);
        assert_eq!(status["pending_todo_ids"], json!([4, 3]));
        assert_eq!(status["remaining_stage_slots"], 60);
        Ok(())
    })?;
    finish_turn(&db, &thread)?;
    assert!(extend(&db, &thread, post).is_err());
    assert_eq!(db.worker_status(&thread, None)?.len(), 4);
    let partial = db.active_workers()?.pop().unwrap();
    let spec: Value = serde_json::from_str(&partial.spec)?;
    assert_eq!(spec["refs"], json!([4]));
    assert_eq!(spec["after"], json!([second.id]));
    assert_eq!(db.timed_start_deadline(&partial, &route()?, START)?, Some(END));
    succeed(&db, &partial)?;
    integrated(&db, &db.active_workers()?.pop().unwrap())?;
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], true);
    let late = admit_at(&db, &thread, "late", "/timed-work append #5", START + 1)?;
    assert!(extend(&db, &thread, late).is_err());
    finish_turn(&db, &thread)?;
    assert!(db.active_workers()?.is_empty());
    assert_eq!(db.todo_list(&thread, false)?.len(), 2);
    assert!(db.tick_timed_work(END)?);
    assert!(!other.tick_timed_work(END)?);
    let sent = reports(&db, &thread)?;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("#4 追加・部分作業") && sent[0].contains("#3 追加"));
    assert!(!sent[0].contains("#5 "));
    Ok(())
}

#[test]
fn timed_work_append_rejects_forged_ambiguous_unrelated_and_busy_posts_without_holding_release() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = chapters(&db, 3)?;
    db.todo_add(&thread, "Fixture X：第4章")?;
    db.todo_spec(&thread, 4, "Fixture：第4章\n/timed-work append #4", false)?;
    let other = db.create("Other thread")?.id;
    db.todo_add(&other, "Fixture：第5章")?;
    for (index, text) in [
        "「今の時間枠に次の章を追加して」",
        "今の時間枠に次の章を追加して？",
        "続けて",
        "今の時間枠に次の章を追加しないで",
        "例：/timed-work append #3",
        "/timed-work append #3\n#4",
        "/timed-work append #3 #4",
        "/timed-work append #5",
        "/timed-work append #3 #3",
        "/timed-work append #1",
        "/timed-work append #3 -- {}",
        "/timed-work append #3 60",
        "今の時間枠に第3章から第4章までを順に追加して",
    ]
    .into_iter()
    .enumerate()
    {
        let cursor = admit_at(&db, &thread, &format!("no{index}"), text, START)?;
        assert!(extend(&db, &thread, cursor).is_err(), "{text}");
        assert_eq!(db.timed_work_status(&thread)?.unwrap()["append_pending"], false);
        finish_turn(&db, &thread)?;
    }
    let text = "/timed-work append #3";
    for id in [
        "worker:fake",
        "external:fake",
        "scheduled:fake",
        "regenerate:copy",
        "followups:fake",
    ] {
        let cursor = admit_at(&db, &thread, id, text, START)?;
        assert!(extend(&db, &thread, cursor).is_err());
        finish_turn(&db, &thread)?;
    }
    db.admit_post(&thread, "research", text, &[], None)?;
    assert!(extend(&db, &thread, db.active_turn(&thread)?.unwrap().cursor).is_err());
    assert_eq!(
        db.admit_message(&thread, "busy", text, &[], true)?,
        Admission::Busy
    );
    finish_turn(&db, &thread)?;
    db.todo_add(&thread, "Fixture：第3章")?;
    let cursor = admit_at(&db, &thread, "ambiguous", "今の時間枠に次の章を追加して", START)?;
    assert!(extend(&db, &thread, cursor).is_err());
    finish_turn(&db, &thread)?;
    let cursor = admit_at(&db, &thread, "unused", text, START)?;
    assert!(
        db.delegate(&thread, "local", &json!({"instruction":"Fallback"}), 2)
            .is_err()
    );
    assert!(extend(&db, &other, cursor).is_err());
    for _ in 0..2 {
        succeed(&db, &db.active_workers()?.pop().unwrap())?;
    }
    finish_turn(&db, &thread)?;
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], true);
    assert!(db.active_workers()?.is_empty());
    Ok(())
}

#[test]
fn timed_work_append_invalidations_are_permanent_before_and_after_commit() -> Result<()> {
    for action in [
        "edit", "hold", "delete", "mode", "stop", "cancel", "failure", "deadline",
    ] {
        for consumed in [false, true] {
            let dir = tempfile::tempdir()?;
            let db = Store::open(&dir.path().join("db"))?;
            let thread = chapters(&db, 4)?;
            let cursor = admit_at(&db, &thread, "more", "/timed-work append #3 #4", START)?;
            if consumed {
                extend(&db, &thread, cursor)?;
            }
            match action {
                "edit" => {
                    db.todo_spec(&thread, 4, "Changed spec", false)?;
                    db.todo_spec(&thread, 4, "", false)?;
                }
                "hold" => {
                    db.todo_spec(&thread, 4, "", true)?;
                    db.todo_spec(&thread, 4, "", false)?;
                }
                "delete" => {
                    db.todo_remove(&thread, 4)?;
                    db.todo_add(&thread, "Fixture：第4章")?;
                }
                "mode" => {
                    assert!(matches!(
                        db.set_permission_mode(&thread, PermissionMode::Plan)?,
                        Action::Conflict
                    ));
                    finish_turn(&db, &thread)?;
                    assert!(matches!(
                        db.set_permission_mode(&thread, PermissionMode::Plan)?,
                        Action::Accepted(_)
                    ));
                }
                "stop" => {
                    db.admit_message(&thread, "stop", "/timed-work stop", &[], true)?;
                }
                "cancel" => {
                    db.cancel_turn(&thread, Some(cursor as u64))?;
                }
                "failure" => {
                    let first = db.active_workers()?.pop().unwrap();
                    db.finish_worker(&first, "failed", "Fixture failure", None, None, None)?;
                }
                "deadline" => {
                    assert!(db.append_timed_work(&thread, cursor, &settings()?, END).is_err());
                    assert!(db.tick_timed_work(END)?);
                    assert!(reports(&db, &thread)?.is_empty());
                }
                _ => unreachable!(),
            }
            if !consumed {
                assert!(extend(&db, &thread, cursor).is_err(), "{action}");
            }
            if action != "mode" {
                finish_turn(&db, &thread)?;
            }
            if action == "stop" {
                finish_turn(&db, &thread)?;
            }
            if consumed {
                assert!(db.active_workers()?.is_empty(), "{action}");
            }
            assert_eq!(
                db.worker_status(&thread, None)?.len(),
                if consumed { 4 } else { 2 }
            );
            db.tick_timed_work(END)?;
            assert!(!db.tick_timed_work(END + 1)?);
            assert_eq!(reports(&db, &thread)?.len(), 1);
        }
    }
    Ok(())
}

#[test]
fn timed_work_append_long_range_is_bounded_atomic_and_waits_for_capacity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = chapters(&db, 65)?;
    for (n, end) in [65, 64].into_iter().enumerate() {
        let cursor = admit_at(
            &db,
            &thread,
            &format!("chapters{n}"),
            &format!("今の時間枠に第3章から第{end}章までを順に追加して"),
            START,
        )?;
        let result = extend(&db, &thread, cursor);
        if end == 65 {
            assert!(result.is_err());
            assert_eq!(db.worker_status(&thread, None)?.len(), 2);
        } else {
            let status = result?;
            assert_eq!(status["remaining_stage_slots"], 0);
            assert_eq!(status["stages"][63]["todo_id"], 64);
        }
        finish_turn(&db, &thread)?;
    }
    let extra = admit_at(&db, &thread, "extra", "/timed-work append #65", START)?;
    assert!(extend(&db, &thread, extra).is_err());
    finish_turn(&db, &thread)?;
    let first = db.active_workers()?.pop().unwrap();
    assert_eq!(db.active_workers()?.len(), 1);
    assert!(db.dispatchable_workers(&[first.id.clone()].into(), 1)?.is_empty());
    succeed(&db, &first)?;
    let second = db.active_workers()?.pop().unwrap();
    succeed(&db, &second)?;
    let third = db.dispatchable_workers(&Default::default(), 1)?.pop().unwrap();
    assert_eq!(db.timed_start_deadline(&third, &route()?, START)?, Some(END));
    assert!(db.timed_start_deadline(&third, &route()?, END).is_err());
    assert!(db.tick_timed_work(END)?);
    assert!(!db.tick_timed_work(END)?);
    assert!(db.active_workers()?.is_empty());
    assert_eq!(db.timed_work_status(&thread)?, None);
    Ok(())
}

#[test]
fn timed_work_append_prepares_explicit_long_tail_before_a_fast_first_job() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("db"))?;
    let thread = db.create("Long session")?.id;
    for n in 1..=18 {
        db.todo_add(&thread, &format!("Synthetic: Chapter {n}"))?;
    }
    db.todo_add(&thread, "Unrelated: Chapter 19")?;
    let later = (3..=18).map(|n| format!("#{n}")).collect::<Vec<_>>().join(" ");
    for (index, args) in [
        "#1 then #1",
        "#1 then #19",
        "#1 then",
        "#1 then #2 then #3",
        &format!("#1 #2 {later}"),
    ]
    .into_iter()
    .enumerate()
    {
        let cursor = admit_at(
            &db,
            &thread,
            &format!("no{index}"),
            &format!("/timed-work 1 {args}"),
            START,
        )?;
        assert!(db.start_timed_work(&thread, cursor, &route()?, 1, START).is_err());
        finish_turn(&db, &thread)?;
    }
    let origin = admit(&db, &thread, &format!("/timed-work 1 #1 #2 then {later}"))?;
    let status = db.start_timed_work(&thread, origin, &route()?, 1, START)?;
    assert_eq!(status["pending_todo_ids"], json!((1..=18).collect::<Vec<_>>()));
    finish_turn(&db, &thread)?;
    for n in 1..=18 {
        let ready = db.active_workers()?;
        assert_eq!(ready.len(), 1);
        assert_eq!(db.timed_start_deadline(&ready[0], &route()?, START)?, Some(END));
        assert_eq!(
            serde_json::from_str::<Value>(&ready[0].spec)?["closes"],
            json!([n])
        );
        succeed(&db, &ready[0])?;
    }
    assert!(db.active_workers()?.is_empty());
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], true);
    Ok(())
}

#[test]
fn timed_work_append_upgrade_only_accepts_new_authority_and_rechecks_route_and_specs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = chapters(&db, 4)?;
    let text = "append #3 to the current window";
    let old = admit_at(&db, &thread, "before", text, START)?;
    db.write(|tx| {
        Ok(tx.execute_batch(
            "DROP TABLE timed_appends; DROP TABLE timed_cancellations;
         UPDATE timed_work SET route=json_remove(route,'$.project_policy');
         PRAGMA user_version=29;",
        )?)
    })?;
    drop(db);
    let db = Store::open(&path)?;
    assert!(extend(&db, &thread, old).is_err());
    finish_turn(&db, &thread)?;
    let cursor = admit_at(&db, &thread, "current", text, START)?;
    let wrong: Settings = toml::from_str(
        r#"
        [models]
        front = "fixture"
        [toryo]
        host = "local"
        project_workspace = "another"
        project_model = "worker"
        owner_key_file = "fixture"
        writable = true
    "#,
    )?;
    assert!(db.append_timed_work(&thread, cursor, &wrong, START).is_err());
    assert_eq!(db.worker_status(&thread, None)?.len(), 2);
    extend(&db, &thread, cursor)?;
    finish_turn(&db, &thread)?;
    let next = admit_at(&db, &thread, "another", "/timed-work append #4", START)?;
    extend(&db, &thread, next)?;
    finish_turn(&db, &thread)?;
    for _ in 0..2 {
        integrated(&db, &db.active_workers()?.pop().unwrap())?;
    }
    let third = db.active_workers()?.pop().unwrap();
    let mut changed = route()?;
    changed.integration_branch = Some("other-branch".into());
    assert!(db.timed_start_deadline(&third, &changed, START).is_err());
    assert!(
        db.timed_start_deadline(&third, &wrong.workspace(None)?, START)
            .is_err()
    );
    assert_eq!(db.timed_start_deadline(&third, &route()?, START)?, Some(END));
    db.write(|tx| {
        tx.execute("UPDATE thread_todos SET spec='different' WHERE id=3", [])?;
        Ok(())
    })?;
    assert!(db.timed_start_deadline(&third, &route()?, START).is_err());
    Ok(())
}
