//! Join by the session's saved output and job identities, never by timestamp,
//! step number, user-supplied command text or the current plan.
use super::{link, Connection, Value};
use serde_json::json;
use std::collections::HashMap;

struct Call {
    run: String,
    params: bool,
    jobs: Vec<String>,
}

fn register<T>(map: &mut HashMap<String, Option<T>>, key: String, value: T) {
    map.entry(key)
        .and_modify(|v| *v = None)
        .or_insert(Some(value));
}

fn output(row: &Value) -> Option<&str> {
    row["output_ref"]
        .as_str()
        .or_else(|| row["ref"].as_str())?
        .strip_prefix("output:")
}

// One lookup per returned page, no per-hit scans of the execution history.
// Missing optional indices never prevent reading the original receipt.
pub(super) fn attach(conn: &Connection, session: &str, rows: &mut [Value]) -> rusqlite::Result<()> {
    if !rows.iter().any(|r| output(r).is_some()) {
        return Ok(());
    }
    let mut calls = HashMap::new();
    let mut dispatch = HashMap::new();
    let mut steps = conn.prepare(
        "SELECT s.run_id,json_extract(s.step_json,'$.output_id'),
                json_type(s.step_json,'$.params') IS NOT NULL,
                json_extract(s.step_json,'$.view.completed_shell_job_id'),
                json_extract(s.step_json,'$.view.completed_shell_job_ids')
         FROM agent_run_traces t JOIN agent_run_steps s ON t.id=s.run_id
         JOIN agent_step_logs l ON l.session_id=t.session_id
           AND l.output_id=json_extract(s.step_json,'$.output_id')
         WHERE t.session_id=?1 AND json_valid(s.step_json)",
    )?;
    let mut step_rows = steps.query([session])?;
    while let Some(r) = step_rows.next()? {
        let Ok(oid) = r.get::<_, String>(1) else {
            continue;
        };
        let mut jobs: Vec<String> = r
            .get::<_, String>(4)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if let Ok(job) = r.get::<_, String>(3) {
            jobs.push(job)
        }
        register(
            &mut calls,
            oid,
            Call {
                run: r.get(0)?,
                params: r.get(2)?,
                jobs,
            },
        );
    }
    let mut results = HashMap::new();
    let mut by_output = HashMap::new();
    let mut origins = HashMap::new();
    let mut pending = Vec::new();
    let mut events = conn.prepare(
        "SELECT l.output_id,json_extract(m.metadata_json,'$.async_result_id'),
                json_extract(m.metadata_json,'$.work_group.dispatch_id')
         FROM agent_memory_nodes m JOIN agent_step_logs l ON l.session_id=m.session_id
              AND l.output_id=json_extract(m.metadata_json,'$.output_id')
         WHERE m.session_id=?1 AND m.level=0 AND json_valid(m.metadata_json)",
    )?;
    let mut event_rows = events.query([session])?;
    while let Some(r) = event_rows.next()? {
        let oid: String = r.get(0)?;
        let key: Option<String> = r.get(2)?;
        if let Some(job) = r.get::<_, Option<String>>(1)? {
            register(&mut results, job.clone(), oid.clone());
            if let Some(key) = key {
                pending.push((key, job.clone()));
            }
            by_output.insert(oid, job);
        } else if let Some(key) = key {
            register(&mut origins, key, oid);
        }
    }
    // New events have an immutable dispatch ID. Older completed shell receipts
    // can still use the host's explicit single/batch job IDs in the step view.
    for (key, job) in pending {
        if let Some(Some(parent)) = origins.get(&key) {
            if let Some(Some(call)) = calls.get_mut(parent) {
                call.jobs.push(job);
            }
        }
    }
    for (oid, call) in &mut calls {
        let Some(call) = call else { continue };
        call.jobs.sort();
        call.jobs.dedup();
        for job in &call.jobs {
            register(&mut dispatch, job.clone(), oid.clone());
        }
    }
    for row in rows {
        let Some(oid) = output(row).map(str::to_owned) else {
            continue;
        };
        if let Some(job) = by_output.get(&oid) {
            row["async_id"] = json!(job);
            let Some(Some(parent)) = dispatch.get(job) else {
                continue;
            };
            let Some(Some(call)) = calls.get(parent) else {
                continue;
            };
            if results.get(job).and_then(Option::as_ref) != Some(&oid) {
                continue;
            }
            row["dispatch_ref"] = json!(format!("output:{parent}"));
            link(row, "task", Some(&call.run));
            if call.params {
                link(row, "params", Some(parent));
            }
        } else if let Some(Some(call)) = calls.get(&oid) {
            link(row, "task", Some(&call.run));
            if call.params {
                link(row, "params", Some(&oid));
            }
            let refs: Vec<_> = call
                .jobs
                .iter()
                .filter(|job| matches!(dispatch.get(*job),Some(Some(id)) if id==&oid))
                .filter_map(|job| results.get(job)?.as_ref().map(|id| format!("output:{id}")))
                .collect();
            if !refs.is_empty() {
                row["background_refs"] = json!(refs);
            }
        }
    }
    Ok(())
}
