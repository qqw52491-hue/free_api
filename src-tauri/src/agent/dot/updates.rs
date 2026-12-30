//! UI and on-demand status only. Keep complete Work replies in history and
//! never use a task title or a prior attempt to resolve a progress message.
use super::{handoff::Attempt, work, SESSION};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

/// Only host-published findings. The run prefix also works for records outside
/// the currently loaded chat page. No raw tool arguments or private reasoning.
pub(in crate::agent) fn recent_findings(
    conn: &Connection,
    work_id: &str,
    run: &str,
    count: usize,
) -> rusqlite::Result<Vec<Value>> {
    // Start with this run's indexed message-id range. SQLite otherwise
    // favours walking the entire permanent chat in reverse rowid order.
    let mut stmt = conn.prepare(
        "SELECT m.created_at,substr(m.content,1,361),json_extract(d.links_json,'$[0].finding_kind')
         FROM agent_works w CROSS JOIN agent_dot_metadata d
         CROSS JOIN chat_messages m ON m.id=d.message_id AND m.session_id=w.owner_session_id
         WHERE w.owner_session_id=?1 AND w.id=?2 AND w.run_id=?3 AND m.role='assistant'
           AND d.message_id GLOB ?4 AND json_valid(d.links_json)
           AND json_extract(d.links_json,'$[0].work_id')=w.id
           AND json_extract(d.links_json,'$[0].run_id')=w.run_id
           AND json_extract(d.links_json,'$[0].finding_kind') IN ('milestone','breakthrough','warning','blocker')
         ORDER BY m.rowid DESC LIMIT ?5",
    )?;
    let rows = stmt.query_map(
        params![SESSION, work_id, run, format!("dot-progress-{run}-*"), count],
        |r| {
            let mut text: String = r.get(1)?;
            if text.chars().count() > 360 {
                text.pop();
                text.push('…');
            }
            Ok(json!({"created_at":r.get::<_,String>(0)?, "text":text, "kind":r.get::<_,String>(2)?}))
        },
    )?;
    rows.collect()
}

/// The expanded drawer reads a bounded result in the same snapshot as its
/// list. A stale expansion must not switch silently to a replacement run.
pub(super) fn tray_detail(
    conn: &Connection,
    target: &Attempt,
    works: &[Value],
    subtasks: bool,
) -> Result<Value, String> {
    if !works.iter().any(|w| {
        w["work_id"] == target.work_id
            && w["run_id"] == target.run_id
            && w["dot_activity"].is_string() == subtasks
    }) {
        return Ok(Value::Null);
    }
    let item = work::dot_result(conn, &target.work_id, 480)?;
    if item["run_id"] != target.run_id {
        return Ok(Value::Null);
    }
    let findings =
        recent_findings(conn, &target.work_id, &target.run_id, 5).map_err(|e| e.to_string())?;
    Ok(json!({"work_id":target.work_id,"run_id":target.run_id,
        "findings":findings,"result":item["result"],"reason":item["reason"],
        "truncated":item["next_offset"].is_number(),"step_count":item["step_count"]}))
}

/// A compact display projection, never a replacement for the original report.
/// Limit the lookup to the current attempt and a single host-generated report.
pub(super) fn report_preview(conn: &Connection, links: &[Value]) -> Option<String> {
    let [link] = links else { return None };
    let id = link["work_id"].as_str()?;
    let run = link["run_id"].as_str()?;
    let (status, text): (String, Option<String>) = conn.query_row(
        "SELECT t.status,CASE WHEN json_valid(t.completion_json) THEN
            CASE WHEN t.status='succeeded' THEN substr(json_extract(t.completion_json,'$.summary'),1,2049)
                 WHEN t.status='failed' THEN substr(json_extract(t.completion_json,'$.reason'),1,1024)
            END END
         FROM agent_works w JOIN agent_run_traces t ON t.session_id=w.session_id AND t.id=w.run_id
         WHERE w.owner_session_id=?1 AND w.id=?2 AND w.run_id=?3",
        params![SESSION, id, run],|row| Ok((row.get(0)?,row.get(1)?))
    ).optional().ok()??;
    match status.as_str() {
        "succeeded" => text.filter(|s| !s.trim().is_empty() && s.chars().count() <= 2048),
        "failed" => {
            let reason = text.as_deref()?.trim();
            let message = if reason
                .find("API 错误")
                .is_some_and(|i| crate::llm::is_image_placeholder_rejection(&reason[i..]))
            {
                "模型接口拒绝了正文里的图片占位符，任务中断了。"
            } else if reason.contains("模型指令恢复已用完")
                && reason.ends_with(crate::agent::utils::llm_client::DSML_RESPONSE)
            {
                "模型返回的操作指令格式有误，任务中断了。"
            } else {
                // Keep an unrecognised failure's actual explanation.
                return None;
            };
            let recent = recent_findings(conn, id, run, 1).unwrap_or_default();
            // Warnings and breakthroughs still have their own chat bubbles.
            let last = recent
                .first()
                .filter(|item| item["kind"] == "milestone")
                .and_then(|item| item["text"].as_str());
            Some(match last {
                Some(text) => format!("{message}\n\n中断前的进展是「{text}」"),
                None => message.to_string(),
            })
        }
        _ => None,
    }
}
