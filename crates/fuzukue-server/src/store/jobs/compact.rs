use super::{integration_summary, worker_title, Store, JOB_STATE};
use anyhow::Result;
use serde_json::{json, Value};

impl Store {
    // Read all summaries in one snapshot. Don't fetch full instructions,
    // worker reports, saved results or prompt bodies for a status check.
    pub(crate) fn compact_jobs(&self, thread: &str) -> Result<Vec<Value>> {
        self.read(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT job.id, job.workspace, {JOB_STATE},
                        substr(trim(json_extract(job.spec, '$.instruction')), 1, 96),
                        json_extract(job.spec, '$.closes'), json_extract(job.spec, '$.refs'),
                        json_extract(job.spec, '$.after'), json_extract(job.remote, '$.blocked_by'),
                        (SELECT json_group_array(json_object('prompt_id', p.id, 'kind', p.kind) ORDER BY p.rowid)
                         FROM worker_prompts p WHERE p.job_id = job.id AND p.closed = 0),
                        EXISTS(SELECT 1 FROM external_events e WHERE e.thread_id = job.thread_id
                               AND e.event_key = char(0) || 'worker:overlap_warning-' || job.id),
                        job.resolves_job, json_extract(job.remote, '$.reported_outcome'),
                        CASE WHEN json_type(job.remote, '$.integration') = 'object' THEN
                            json_object('status', json_extract(job.remote, '$.integration.status'),
                                        'needs_rebase', job.remote -> '$.integration.needs_rebase',
                                        'after', json_extract(job.remote, '$.integration.after'),
                                        'worker_tests', json_extract(job.remote, '$.integration.worker_tests'),
                                        'tests', json_extract(job.remote, '$.integration.tests'))
                        WHEN json_type(job.remote, '$.preflight') = 'object' THEN
                            json_object('status', json_extract(job.remote, '$.preflight.status')) END,
                        json_extract(job.remote, '$.cancellation_reason') IS NOT NULL
                 FROM worker_jobs job LEFT JOIN worker_job_drafts draft ON draft.job_id = job.id
                 WHERE job.thread_id = ?1 ORDER BY job.rowid DESC"
            ))?;
            let mut rows = stmt.query([thread])?;
            let mut jobs = Vec::new();
            while let Some(row) = rows.next()? {
                let mut job = json!({
                    "job_id": row.get::<_, String>(0)?,
                    "workspace": row.get::<_, String>(1)?,
                    "status": row.get::<_, String>(2)?,
                });
                if let Some(title) = row.get::<_, Option<String>>(3)?.as_deref().and_then(worker_title) {
                    job["title"] = title.into();
                }
                for (index, key) in [(4, "closes"), (5, "refs"), (6, "after"), (7, "blocked_by"), (8, "prompts")] {
                    if let Some(encoded) = row.get::<_, Option<String>>(index)?.filter(|s| s != "[]") {
                        job[key] = serde_json::from_str(&encoded)?;
                    }
                }
                if row.get::<_, bool>(9)? {
                    job["overlap_warning"] = true.into();
                }
                if let Some(original) = row.get::<_, Option<String>>(10)? {
                    job["resolves_job"] = original.into();
                }
                if let Some(outcome) = row.get::<_, Option<String>>(11)? {
                    job["implementation"] = outcome.into();
                }
                if let Some(encoded) = row.get::<_, Option<String>>(12)? {
                    let mut state = integration_summary(&serde_json::from_str(&encoded)?);
                    state.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                    if state["after"].is_u64() && job["implementation"] == "succeeded" {
                        job["implementation"] = "implemented".into();
                    }
                    job["integration"] = state;
                }
                if row.get::<_, bool>(13)? {
                    job["has_cancellation_reason"] = true.into();
                }
                jobs.push(job);
            }
            Ok(jobs)
        })
    }
}
