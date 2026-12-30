//! Work reports immediately. While a Dot-owned attempt is alive, also check
//! its append-only public findings and terminal receipt in case an edge was
//! lost. No model, new dispatch, or replay of tool output.
use super::{wake, DbState};
use crate::agent::{channel, dot};
use rusqlite::{params, OptionalExtension};
use std::time::Duration;

pub(super) async fn monitor(db: DbState, session: String, run: String) {
    let mut cursor = -1;
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        match check(&db, &session, &run, &mut cursor).await {
            Ok(false) => break,
            Ok(true) => {}
            Err(error) => eprintln!("[dot] 后台进展补查失败 {error}"),
        }
    }
}

pub(super) async fn check(
    db: &DbState,
    session: &str,
    run: &str,
    cursor: &mut i64,
) -> Result<bool, String> {
    let state = db
        .reader()?
        .query_row(
            "SELECT t.status,w.reported_run_id IS w.run_id
         FROM agent_works w JOIN agent_run_traces t ON w.session_id=t.session_id AND w.run_id=t.id
         WHERE w.owner_session_id=?1 AND w.session_id=?2 AND w.run_id=?3",
            params![dot::SESSION, session, run],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((status, reported)) = state else {
        return Ok(false);
    };
    match status.as_str() {
        "queued" | "waiting_human" => return Ok(true),
        "succeeded" | "failed" | "cancelled" => {
            // Go through the same atomic delivery path, including the idle
            // and saved-question checks. Never start another Work here.
            if !reported {
                wake::deliver(db, dot::SESSION, false).await?;
            }
            // A lost WebView event can also leave a persisted result unseen.
            // This invalidation never turns the unread badge on by itself.
            channel::notify_session_event(dot::SESSION, "dot_sync");
            return Ok(false);
        }
        "running" => {}
        _ => return Ok(false),
    }

    let steps = {
        let conn = db.reader()?;
        let mut stmt = conn.prepare(
            "SELECT seq, json_extract(step_json,'$.id'),
                    CASE WHEN json_type(step_json,'$.finding_kind')='text' THEN json_extract(step_json,'$.finding_kind') END,
                    CASE WHEN json_type(step_json,'$.finding')='text' THEN json_extract(step_json,'$.finding') END,
                    EXISTS(SELECT 1 FROM chat_messages WHERE id='dot-progress-'||?1||'-'||json_extract(step_json,'$.id'))
             FROM agent_run_steps WHERE run_id=?1 AND seq>?2 AND json_valid(step_json)
               AND json_type(step_json,'$.id')='integer' AND json_extract(step_json,'$.id')>=0
               AND json_extract(step_json,'$.status') IN ('succeeded','failed','finish_challenged')
               AND json_extract(step_json,'$.tool') IS NOT 'finish'
             ORDER BY seq"
        ).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![run, *cursor], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, usize>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let mut sync = false;
    for (seq, step, kind, text, sent) in steps {
        if sent {
            sync = true;
        } else {
            // Rechecks ownership and running state in the write transaction.
            // Advance only after a successful write (or an idempotent no-op).
            dot::progress(db, session, run, step, kind.as_deref(), text.as_deref())?;
        }
        *cursor = seq;
    }
    if sync {
        channel::notify_session_event(dot::SESSION, "dot_sync");
    }
    Ok(true)
}
