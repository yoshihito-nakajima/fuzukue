use super::authorization::direct;
use super::*;

pub(super) fn pending_parent(tx: &Transaction<'_>, thread: &str, job: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM worker_jobs j WHERE j.thread_id=?1 AND j.id=?2
         AND NOT j.cancelled AND (j.outcome IS NULL OR json_extract(j.remote,'$.integration_retry')=1)
         AND NOT EXISTS(SELECT 1 FROM worker_job_drafts d WHERE d.job_id=j.id AND d.start_origin IS NULL)
         AND NOT EXISTS(SELECT 1 FROM timed_work w WHERE w.thread_id=?1 AND w.released=0
             AND w.reported_cursor IS NULL AND (w.origin!=j.origin OR w.stopped IS NOT NULL)))",
        params![thread, job],
        |r| r.get(0),
    )?)
}

pub(super) fn waiting(conn: &Connection, thread: &str) -> Result<Option<Value>> {
    let row = conn
        .query_row(
            "SELECT origin,minutes,targets,json_extract(plan,'$.after_job_id') FROM timed_authorizations
         WHERE thread_id=?1 AND state IN ('reserved','waiting')",
            [thread],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((origin, minutes, items, parent)) = row else {
        return Ok(None);
    };
    let items: Value = serde_json::from_str(&items)?;
    Ok(Some(
        json!({"origin":origin,"active":false,"released":false,"reserved":true,"minutes":minutes,
        "after_job_id":parent, "stopped":false,"next_runnable":null,"deadline_ms":null,
        "reason":if parent.is_some() {"先行ジョブの成功待ち"} else {"時間枠を確保、未開始"},
        "pending_todo_ids":items.as_array().context(USAGE)?.iter().map(|t| &t["id"]).collect::<Vec<_>>()}),
    ))
}

pub(super) fn revoke(tx: &Transaction<'_>, thread: &str, todo: Option<i64>) -> Result<()> {
    tx.execute(
        "UPDATE timed_authorizations SET state='revoked'
         WHERE thread_id=?1 AND state IN ('offered','ordered','reserved','waiting')
           AND (?2 IS NULL OR EXISTS(SELECT 1 FROM json_each(targets) WHERE json_extract(value,'$.id')=?2))",
        params![thread, todo],
    )?;
    Ok(())
}

pub(crate) fn cancel_allocation(tx: &Transaction<'_>, thread: &str, cursor: i64) -> Result<()> {
    continuation::cancel(tx, thread, cursor)?;
    if let Some(origin) = tx.query_row(
        "SELECT origin FROM timed_extensions WHERE thread_id=?1 AND cursor=?2 AND used",
        params![thread, cursor], |r| r.get::<_, i64>(0),
    ).optional()? {
        stop_origin(tx, thread, origin, "延長の依頼が取り消された", true)?;
    }
    tx.execute(
        "UPDATE timed_authorizations SET state='revoked'
                WHERE thread_id=?1 AND state IN ('offered','ordered','reserved','waiting')
                AND (origin=?2 OR json_extract(plan,'$.scheduled_by')=?2)",
        params![thread, cursor],
    )?;
    let origin = tx
        .query_row(
            "SELECT origin FROM timed_authorizations WHERE thread_id=?1 AND state='used'
                AND origin!=?2 AND json_extract(plan,'$.scheduled_by')=?2",
            params![thread, cursor],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    if let Some(origin) = origin {
        stop_origin(tx, thread, origin, "開始の依頼が取り消された", true)?;
    }
    Ok(())
}

pub(crate) fn check_ordinary(tx: &Transaction<'_>, thread: &str, cursor: i64, spec: &Value) -> Result<()> {
    let (text, request): (String, String) = tx.query_row(
        "SELECT text,request_id FROM turns WHERE thread_id=?1 AND cursor=?2",
        params![thread, cursor],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(
        !is_start(&text) && !is_append(&text) && !is_cancel(&text) && !is_extension(&text)
            && (!crate::service::valid_request_id(&request) || !timed_message(&text)),
        "時間指定の依頼には start_timed_work を使う"
    );
    ensure!(
        !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM timed_authorizations a, json_each(a.targets) target
         WHERE a.thread_id=?1 AND a.state IN ('reserved','waiting')
         AND json_extract(target.value,'$.id') IN
            (SELECT value FROM json_each(?2,'$.refs') UNION SELECT value FROM json_each(?2,'$.closes')))",
            params![thread, spec.to_string()],
            |r| r.get::<_, bool>(0)
        )?,
        "時間指定の予約がある TODO"
    );
    Ok(())
}

enum Readiness {
    Wait,
    Failed,
    Ready,
}

fn readiness(conn: &Connection, thread: &str, parent: &str, limit: u32) -> Result<Readiness> {
    let row = conn
        .query_row(
            "SELECT j.cancelled,j.outcome,json_extract(j.remote,'$.reported_outcome'),
          json_extract(j.remote,'$.integration.status'),json_extract(j.remote,'$.integration.tests'),
          json_extract(j.remote,'$.integration_retry') IS 1,
          json_extract(j.remote,'$.dependency_state') IS 'dependency_held',
          EXISTS(SELECT 1 FROM timed_work w WHERE w.thread_id=?1 AND w.origin=j.origin AND w.stopped IS NOT NULL)
         FROM worker_jobs j WHERE j.thread_id=?1 AND j.id=?2",
            params![thread, parent],
            |r| {
                Ok((
                    r.get::<_, bool>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, bool>(6)?,
                    r.get::<_, bool>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((cancelled, status, outcome, integration, tests, retry, held, stopped)) = row else {
        return Ok(Readiness::Failed);
    };
    if cancelled || held || stopped {
        return Ok(Readiness::Failed);
    }
    if retry || status.is_none() {
        return Ok(Readiness::Wait);
    }
    if status.as_deref() != Some("completed") || !matches!(outcome.as_deref(), Some("succeeded" | "no_change")) {
        return Ok(Readiness::Failed);
    }
    match integration.as_deref() {
        Some("pending" | "not_started") => return Ok(Readiness::Wait),
        Some("integrated") if tests.as_deref() == Some("passed") && verified_parent(conn, thread, parent)? => {}
        Some("not_applicable") => {}
        _ => return Ok(Readiness::Failed),
    }
    let busy: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM timed_work WHERE thread_id=?1 AND reported_cursor IS NULL AND released=0)
          OR EXISTS(SELECT 1 FROM worker_prompts p JOIN worker_jobs j ON p.job_id=j.id WHERE j.thread_id=?1 AND NOT p.closed)
          OR (?2>0 AND (SELECT count(*) FROM worker_jobs WHERE thread_id=?1 AND outcome IS NULL
                        AND json_extract(remote,'$.dependency_state') IS NULL)>=?2)",
        params![thread,limit], |r| r.get(0),
    )?;
    Ok(if busy { Readiness::Wait } else { Readiness::Ready })
}

// A queued allocation has no deadline or dispatchable jobs. Readiness is
// rechecked under the same write reservation as creating all stages. No
// external notice, current model turn or new instruction is involved.
impl Store {
    pub(super) fn advance_timed_reservations(&self, now: i64) -> Result<bool> {
        let due = self.read(|conn| {
            let rows = conn
                .prepare_cached(
                    "SELECT thread_id,origin,json_extract(plan,'$.after_job_id'),json_extract(plan,'$.limit')
                 FROM timed_authorizations WHERE state='waiting'",
                )?
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, u32>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut due = Vec::new();
            for (thread, origin, parent, limit) in rows {
                if !matches!(readiness(conn, &thread, &parent, limit)?, Readiness::Wait) {
                    due.push((thread, origin, parent, limit));
                }
            }
            Ok(due)
        })?;
        let mut changed = false;
        for (thread, origin, parent, limit) in due {
            let result = self.write(|tx| {
                let plan = tx.query_row(
                    "SELECT plan FROM timed_authorizations WHERE thread_id=?1 AND origin=?2 AND state='waiting'",
                    params![thread,origin], |r| r.get::<_,String>(0),
                ).optional()?;
                let Some(plan) = plan else { return Ok(false) };
                let plan: Value = serde_json::from_str(&plan)?;
                match readiness(tx, &thread, &parent, limit)? {
                    Readiness::Wait => return Ok(false),
                    Readiness::Failed => anyhow::bail!("先行ジョブが成功しなかった"),
                    Readiness::Ready => {}
                }
                direct(tx, &thread, origin)?;
                direct(tx, &thread, plan["scheduled_by"].as_i64().context(USAGE)?)?;
                let items = &plan["targets"];
                let ids = items
                    .as_array()
                    .context(USAGE)?
                    .iter()
                    .map(|i| Ok((i["id"].as_i64().context(USAGE)?, i["partial"] == true)))
                    .collect::<Result<Vec<_>>>()?;
                ensure!(targets(tx, &thread, &ids)? == *items, "予約した TODO が変更された");
                let deadline = now
                    .checked_add(plan["duration_ms"].as_i64().context(USAGE)?)
                    .context(USAGE)?;
                register(tx, &thread, origin, &plan, limit, deadline)?;
                tx.execute(
                    "UPDATE timed_authorizations SET state='used' WHERE thread_id=?1 AND origin=?2",
                    params![thread, origin],
                )?;
                Ok(true)
            });
            match result {
                Ok(started) => changed |= started,
                Err(error) if error.is::<rusqlite::Error>() => return Err(error),
                Err(error) => {
                    // Registration rolled back. A blocked prerequisite or
                    // invalidated selection cannot silently resume later.
                    changed |= self.write(|tx| {
                        if tx.execute(
                            "UPDATE timed_authorizations SET state='revoked'
                            WHERE thread_id=?1 AND origin=?2 AND state='waiting'",
                            params![thread, origin],
                        )? == 0
                        {
                            return Ok(false);
                        }
                        append(
                            tx,
                            &thread,
                            &EventBody::Progress {
                                text: format!("時間指定作業（依頼 {origin}）を開始しなかった。{error}"),
                                worker_report: None,
                            },
                        )?;
                        Ok(true)
                    })?;
                }
            }
        }
        Ok(changed)
    }
}
