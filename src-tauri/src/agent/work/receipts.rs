//! Durable, factual receipts. An inbox row already carries the destination
//! run ID at *send* time. Only a committed context cursor proves delivery
//! to the executor, which can be a later attempt of the same Work.
use super::*;
use crate::agent::{
    channel,
    dot::files::{self, Upload},
};

pub(super) fn record(
    conn: &Connection,
    work: &str,
    run: &str,
    id: &str,
    author: &str,
    files: &[Upload],
    replay: bool,
) -> Result<(), String> {
    let uploads = serde_json::to_string(files).map_err(|e| e.to_string())?;
    if replay {
        let matches: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_work_inputs
            WHERE message_id=?1 AND work_id=?2 AND run_id=?3 AND author=?4 AND uploads_json=?5)",
                params![id, work, run, author, uploads],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !matches {
            return Err("补充编号与原接收记录不一致，未重复发送。".into());
        }
    } else {
        conn.execute(
            "INSERT INTO agent_work_inputs(message_id,work_id,run_id,author,uploads_json)
            VALUES(?1,?2,?3,?4,?5)",
            params![id, work, run, author, uploads],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Only explicit handles from this session's registered inbox are eligible.
/// Never interpret links, paths or file names embedded in model output.
pub(crate) fn inject(
    db: &DbState,
    session: &str,
    ids: &[String],
    ctx: &mut crate::agent::context::SandwichContext,
) -> Result<(), String> {
    if !ids.iter().any(|id| id.starts_with("inbox-")) {
        return Ok(());
    }
    let mut uploads = vec![];
    {
        let conn = db.reader()?;
        let mut stmt=conn.prepare("SELECT i.uploads_json,substr(m.content,1,240) FROM agent_work_inputs i
            JOIN agent_works w ON w.id=i.work_id JOIN chat_messages m ON m.id=i.message_id
            WHERE i.message_id=?1 AND w.session_id=?2 AND m.session_id=w.session_id AND m.role='user'
            AND m.run_id=i.run_id AND i.consumed_by IS NULL AND i.author='user' AND i.uploads_json!='[]'")
            .map_err(|e|e.to_string())?;
        for id in ids {
            let row: Option<(String, String)> = stmt
                .query_row(params![id, session], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((raw, text)) = row {
                uploads.push((
                    id,
                    text,
                    serde_json::from_str::<Vec<Upload>>(&raw).map_err(|e| e.to_string())?,
                ));
            }
        }
    }
    let mut inlined = 0;
    for (id, text, files) in uploads {
        ctx.add_host_feedback(&format!(
            "以下附件属于用户补充 {id}，原话开头为「{text}」。"
        ));
        files::inject(ctx, session, &files, &mut inlined)?;
    }
    Ok(())
}

pub(crate) fn claim(
    conn: &Connection,
    session: &str,
    run: &str,
    ids: &[String],
) -> Result<(), String> {
    if !ids.iter().any(|id| id.starts_with("inbox-")) {
        return Ok(());
    }
    let mut stmt = conn
        .prepare(
            "UPDATE agent_work_inputs SET consumed_by=?1 WHERE message_id=?2
        AND consumed_by IS NULL AND work_id=(SELECT id FROM agent_works WHERE session_id=?3)
        AND EXISTS(SELECT 1 FROM chat_messages m WHERE m.id=?2 AND m.session_id=?3
            AND m.role='user' AND m.run_id=agent_work_inputs.run_id)",
        )
        .map_err(|e| e.to_string())?;
    for id in ids.iter().filter(|id| id.starts_with("inbox-")) {
        stmt.execute(params![run, id, session])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn notify(session: &str, ids: &[String]) {
    if ids.iter().any(|id| id.starts_with("inbox-")) {
        channel::notify_session_event(session, "work_input");
    }
}

const INPUTS:&str="SELECT i.message_id,i.run_id,i.author,i.consumed_by,
    CASE WHEN i.consumed_by IS NOT NULL THEN 'context'
    WHEN w.run_id<>i.run_id OR t.status IN ('succeeded','failed','cancelled','interrupted') THEN 'ended'
    WHEN EXISTS(SELECT 1 FROM agent_inbox_pending WHERE id=i.message_id AND session_id=w.session_id AND run_id=i.run_id) THEN 'queued'
    WHEN EXISTS(SELECT 1 FROM chat_messages WHERE id=i.message_id AND session_id=w.session_id AND run_id=i.run_id AND role='user') THEN 'delivered'
    ELSE 'unavailable' END FROM agent_work_inputs i JOIN agent_works w ON w.id=i.work_id
    LEFT JOIN agent_run_traces t ON t.id=i.run_id AND t.session_id=w.session_id
    WHERE w.owner_session_id=?1 AND i.work_id=?2";

fn receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(
        json!({"input_id":row.get::<_,String>(0)?,"run_id":row.get::<_,String>(1)?,
        "author":row.get::<_,String>(2)?,"consumed_by":row.get::<_,Option<String>>(3)?,
        "state":row.get::<_,String>(4)?}),
    )
}

pub(crate) fn state(
    conn: &Connection,
    owner: &str,
    work: &str,
    run: &str,
    id: &str,
) -> Result<Option<Value>, String> {
    conn.query_row(
        &format!("{INPUTS} AND i.run_id=?3 AND i.message_id=?4"),
        params![owner, work, run, id],
        receipt,
    )
    .optional()
    .map_err(|e| e.to_string())
}

pub(super) fn project(conn: &Connection, owner: &str, item: &mut Value) -> Result<(), String> {
    let mut stmt = conn
        .prepare_cached(&format!("{INPUTS} ORDER BY i.rowid DESC LIMIT 4"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![owner, item["work_id"].as_str()], receipt)
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    if !rows.is_empty() {
        item["recent_inputs"] = json!(rows);
    }
    Ok(())
}

/// A delegated question can be asked by a child whose own goal lacks the
/// parent supplements. Do not import future or unrelated Dot conversation.
pub(crate) fn consumed(conn: &Connection, session: &str, run: &str) -> Result<Vec<Value>, String> {
    let mut stmt=conn.prepare("SELECT m.id,i.author,substr(m.content,1,1000),length(m.content)>1000,
        (SELECT json_group_array(json_extract(value,'$.name')) FROM json_each(i.uploads_json))
        FROM agent_work_inputs i JOIN agent_works w ON w.id=i.work_id
        JOIN chat_messages m ON m.id=i.message_id AND m.session_id=w.session_id
        WHERE w.session_id=?1 AND w.run_id=?2 AND w.owner_session_id=?3 AND i.consumed_by IS NOT NULL
        ORDER BY m.rowid DESC LIMIT 8").map_err(|e|e.to_string())?;
    let mut rows=stmt.query_map(params![session,run,crate::agent::dot::SESSION],|r|Ok(json!({
        "message_id":r.get::<_,String>(0)?,"author":r.get::<_,String>(1)?,
        "attachments":serde_json::from_str::<Vec<String>>(&r.get::<_,String>(4)?).unwrap_or_default(),
        "text":r.get::<_,String>(2)?,"truncated":r.get::<_,bool>(3)?
    }))).map_err(|e|e.to_string())?.collect::<rusqlite::Result<Vec<_>>>().map_err(|e|e.to_string())?;
    rows.reverse();
    Ok(rows)
}
