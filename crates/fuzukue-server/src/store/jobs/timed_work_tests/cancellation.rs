use super::*;

const CANCEL: &str = "停止中の時間枠を取り消して";

#[test]
fn timed_work_cancel_replay_after_restart_uses_the_captured_window_over_an_older_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = plan(&db)?;
    let older = db.timed_work_status(&thread)?.unwrap()["origin"].clone();
    for _ in 0..2 {
        succeed(&db, &db.active_workers()?.pop().unwrap())?;
    }
    let origin = admit_at(&db, &thread, "later", "/timed-work 2 #1", START)?;
    db.start_timed_work(&thread, origin, &route()?, 1, START)?;
    finish_turn(&db, &thread)?;
    let job = db.active_workers()?.pop().unwrap();
    db.finish_worker(&job, "failed", "Synthetic failure", None, None, None)?;
    let cursor = admit_at(&db, &thread, "cancel", "/timed-work cancel", START)?;
    // Even if the terminal record arrives first, a remaining approval
    // independently prevents release. The tool never answers the card.
    db.write(|tx| {
        tx.execute(
            "INSERT INTO worker_prompts(id,job_id,kind,text,closed)
                    VALUES('open',?1,'approval','Synthetic',0)",
            [&job.id],
        )?;
        Ok(())
    })?;
    assert!(db.cancel_timed_work(&thread, cursor, origin, START).is_err());
    db.write(|tx| {
        assert_eq!(
            tx.execute(
                "UPDATE worker_prompts SET closed=1 WHERE id='open' AND NOT closed",
                []
            )?,
            1
        );
        Ok(())
    })?;
    let released = db.cancel_timed_work(&thread, cursor, origin, START)?;
    assert_eq!(released["queued_reports"].as_array().unwrap().len(), 2);
    drop(db);
    let db = Store::open(&path)?;
    let turn = db.active_turn(&thread)?.unwrap();
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["origin"], older);
    assert_eq!(db.timed_cancel_target(&turn)?, origin);
    assert_eq!(db.cancel_timed_work(&thread, cursor, origin, START)?, released);
    assert!(db.tick_timed_work(START + 120_000)?);
    assert!(reports(&db, &thread)?.is_empty());
    finish_turn(&db, &thread)?;
    assert!(!db.tick_timed_work(START + 120_001)?);
    let sent = reports(&db, &thread)?;
    assert_eq!(sent.len(), 2);
    assert!(!sent[0].contains("解放済み"));
    assert!(sent[1].contains("解放済み"));
    Ok(())
}

#[test]
fn timed_work_cancel_existing_failure_is_scoped_persistent_and_single_use() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Store::open(&path)?;
    let thread = plan(&db)?;
    let first = db.active_workers()?.pop().unwrap();
    let origin = first.origin;
    db.admit(&thread, "other", "Unrelated synthetic work")?;
    let (peer, _) = db.delegate(&thread, "local", &json!({"instruction":"Separate work"}), 2)?;
    finish_turn(&db, &thread)?;
    db.finish_worker(&first, "failed", "Original synthetic failure", None, None, None)?;
    db.write(|tx| {
        Ok(tx.execute_batch(
            "DROP TABLE timed_appends; DROP TABLE timed_cancellations; PRAGMA user_version=29;",
        )?)
    })?;
    drop(db);
    let db = Store::open(&path)?;
    let call = |cursor| db.cancel_timed_work(&thread, cursor, origin, START);
    for (key, text) in [
        ("quote", "「停止中の時間枠を取り消して」"),
        ("question", "停止中の時間枠を取り消して？"),
        ("wrong", "/timed-work cancel 999"),
        ("worker:copy", CANCEL),
        ("external:copy", CANCEL),
        ("regenerate:copy", CANCEL),
        ("scheduled:copy", CANCEL),
    ] {
        let cursor = admit_at(&db, &thread, key, text, START)?;
        assert!(call(cursor).is_err());
        finish_turn(&db, &thread)?;
    }
    db.admit_post(&thread, "research", CANCEL, &[], None)?;
    assert!(call(db.active_turn(&thread)?.unwrap().cursor).is_err());
    assert_eq!(
        db.admit_message(&thread, "busy", CANCEL, &[], true)?,
        Admission::Busy
    );
    finish_turn(&db, &thread)?;
    let old = db.timed_work_status(&thread)?.unwrap();
    assert_eq!(old["stages"][0]["state"], "failed");
    assert_eq!(old["stages"][1]["state"], "cancelled");
    let cursor = admit_at(&db, &thread, "cancel", CANCEL, START)?;
    assert!(db.cancel_timed_work(&thread, cursor, origin + 1, START).is_err());
    assert!(db.cancel_timed_work(&thread, cursor, origin, END).is_err());
    let second = Store::open(&path)?;
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| -> Result<()> {
        let concurrent = s.spawn(|| {
            barrier.wait();
            second.cancel_timed_work(&thread, cursor, origin, START)
        });
        barrier.wait();
        let released = call(cursor)?;
        assert_eq!(released, concurrent.join().unwrap()?);
        assert_eq!(released["cancelled"], true);
        assert_eq!(released["released"], true);
        assert_eq!(released["reason"], old["reason"]);
        assert_eq!(released["stages"], old["stages"]);
        Ok(())
    })?;
    assert_eq!(db.active_workers()?[0].id, peer);
    assert!(!db.worker_cancelled(&peer)?);
    assert!(
        db.timed_authorization(&db.active_turn(&thread)?.unwrap())?
            .is_none()
    );
    assert!(
        db.delegate(&thread, "local", &json!({"instruction":"Retry"}), 3)
            .is_err()
    );
    finish_turn(&db, &thread)?;
    drop(second);
    drop(db);
    let db = Store::open(&path)?;
    let replacement = admit_at(&db, &thread, "replace", "/timed-work 2 #1 #2", START + 1)?;
    db.start_timed_work(&thread, replacement, &route()?, 2, START + 1)?;
    finish_turn(&db, &thread)?;
    assert_eq!(
        db.admit(&thread, "cancel", CANCEL)?,
        Admission::Replay(cursor as u64)
    );
    assert!(db.cancel_timed_work(&thread, cursor, origin, START + 1).is_err());
    let stale = admit_at(
        &db,
        &thread,
        "stale",
        &format!("/timed-work cancel {origin}"),
        START + 1,
    )?;
    assert!(
        db.cancel_timed_work(&thread, stale, replacement, START + 1)
            .is_err()
    );
    finish_turn(&db, &thread)?;
    assert!(db.tick_timed_work(END)?);
    assert_eq!(db.timed_work_status(&thread)?.unwrap()["origin"], replacement);
    let sent = reports(&db, &thread)?;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("解放済み") && sent[0].contains("失敗"));
    assert_eq!(db.active_workers()?.len(), 2);
    assert!(db.tick_timed_work(START + 120_001)?);
    assert_eq!(reports(&db, &thread)?.len(), 2);
    Ok(())
}

#[test]
fn timed_work_cancel_waits_for_dispatch_approval_and_integration_and_never_follows_a_new_window() -> Result<()>
{
    for case in ["submission", "approval", "running", "integration", "retry"] {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("db"))?;
        let thread = plan(&db)?;
        let job = db.active_workers()?.pop().unwrap();
        let early = admit_at(&db, &thread, "early", CANCEL, START)?;
        let call = |cursor| db.cancel_timed_work(&thread, cursor, job.origin, START);
        assert!(call(early).is_err());
        let checkpoint = match case {
            "submission" => json!({"input":{"start_before_ms":END}}),
            "integration" => json!({"reported_outcome":"succeeded","integration":{"status":"pending"}}),
            "retry" => json!({"reported_outcome":"succeeded","integration":{"status":"stopped","after":1}}),
            _ => json!({"job":"remote","started":true}),
        };
        let prompts = if case == "approval" {
            vec![EventBody::WorkerPrompt {
                job_id: job.id.clone(),
                prompt_id: "card".into(),
                kind: PromptKind::Approval,
                text: "Synthetic permission".into(),
                approval_choices: None,
            }]
        } else {
            vec![]
        };
        db.checkpoint_worker(&job, Some(&checkpoint.to_string()), &prompts)?;
        if case == "submission" {
            assert!(db.claim_timed_submission(&job, END)?);
        }
        if matches!(case, "integration" | "retry") {
            db.finish_worker(&job, "failed", "Retained", None, None, None)?;
            if case == "retry" {
                assert!(matches!(
                    db.queue_integration_retry(&thread, &job.id, Some(1))?,
                    Action::Accepted(_)
                ));
            }
        } else {
            db.write(|tx| {
                timed_work::stop_origin(tx, &thread, job.origin, "Fixture stop", true)?;
                Ok(())
            })?;
        }
        assert!(call(early).is_err());
        finish_turn(&db, &thread)?;
        let cursor = admit_at(&db, &thread, "now", CANCEL, START)?;
        assert!(call(cursor).is_err(), "{case}");
        assert_eq!(db.timed_work_status(&thread)?.unwrap()["released"], false);
        finish_turn(&db, &thread)?;
        if !matches!(case, "integration" | "retry") {
            db.finish_worker(&job, "cancelled", "Host confirmed", None, None, None)?;
            assert!(call(cursor).is_err());
            let after = admit_at(&db, &thread, "after", CANCEL, START)?;
            assert_eq!(call(after)?["cancelled"], true);
            finish_turn(&db, &thread)?;
        }
        assert!(db.tick_timed_work(END)?);
        assert!(!db.tick_timed_work(END)?);
        assert_eq!(reports(&db, &thread)?.len(), 1);
    }
    Ok(())
}

#[test]
fn timed_work_volume_route_denies_partial_ambiguous_held_and_over_limit_selections() -> Result<()> {
    for case in [
        "duplicate",
        "gap",
        "missing",
        "hold",
        "edit",
        "overflow",
        "outside",
    ] {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("db"))?;
        let thread = db.create("Volumes")?.id;
        db.todo_add(&thread, "合成本：第1巻第1章")?;
        if case != "missing" {
            db.todo_add(
                &thread,
                if case == "gap" {
                    "合成本：第2巻第2章"
                } else {
                    "合成本：第2巻第1章"
                },
            )?;
        }
        if case == "duplicate" {
            db.todo_add(&thread, "合成本：第2巻の第1章")?;
        }
        if case == "overflow" {
            for n in 2..=64 {
                db.todo_add(&thread, &format!("合成本：第2巻第{n}章"))?;
            }
        }
        if case == "hold" {
            db.todo_spec(&thread, 2, "", true)?;
        }
        let text = if case == "outside" {
            "合成本を1時間、第1巻から第3巻まで順に進めて"
        } else {
            "合成本を1時間、第1巻から次巻まで順に進めて"
        };
        let cursor = admit(&db, &thread, text)?;
        if case == "edit" {
            assert!(
                db.timed_authorization(&db.active_turn(&thread)?.unwrap())?
                    .is_some()
            );
            db.todo_spec(&thread, 2, "changed", false)?;
        }
        for args in [
            json!({"origin":cursor,"minutes":60,"use_authorized_route":true}),
            json!({"origin":cursor,"minutes":60,"stages":[{"todo_id":1}]}),
        ] {
            assert!(allocate(&db, &thread, args, false).is_err(), "{case}");
        }
        assert!(db.active_workers()?.is_empty());
    }
    Ok(())
}
