//! User messages addressed to a live root execution. The durable chat cursor
//! consumes them once. No control signal, new goal, or answer to a HumanWait.
use super::{channel, control};
use crate::db::DbState;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use uuid::Uuid;

pub(crate) const PENDING_MESSAGE: &str = "agent_inbox:pending";

#[tauri::command]
pub(crate) fn submit_agent_message(
    state: tauri::State<'_, DbState>,
    session_id: String,
    run_id: String,
    message_id: String,
    message: String,
) -> Result<Value, String> {
    send(state.inner(), &session_id, &run_id, &message_id, &message)
}

/// Serialize acceptance with the transition to delivery. During startup and
/// verification the same receipt is durable, but cannot overtake the opening
/// goal or be lost between the last import and the success transaction.
pub(crate) fn send(
    db: &DbState,
    session: &str,
    run: &str,
    message_id: &str,
    body: &str,
) -> Result<Value, String> {
    send_registered(db, session, run, message_id, body, |tx, id, replay| {
        // Direct messages from the Work window or mobile belong to the same
        // Work. Its ordinary children may need the confirmed supplement too.
        if !replay {
            tx.execute(
                "INSERT INTO agent_work_inputs(message_id,work_id,run_id,author)
                SELECT ?1,id,run_id,'user' FROM agent_works
                WHERE session_id=?2 AND run_id=?3 AND owner_session_id=?4",
                params![id, session, run, crate::agent::dot::SESSION],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

/// A Work attaches its receipt and upload handles to the same transaction.
pub(super) fn send_registered(
    db: &DbState,
    session: &str,
    run: &str,
    message_id: &str,
    body: &str,
    register: impl FnOnce(&Connection, &str, bool) -> Result<(), String>,
) -> Result<Value, String> {
    let message = body.trim();
    if message.is_empty() {
        return Err("补充消息不能为空。".into());
    }
    let key = Uuid::parse_str(message_id).map_err(|_| "消息标识无效，未发送。")?;
    // Distinct namespace from opening, answer and assistant message IDs.
    let id = format!("inbox-{key}");
    let staged = {
        let runs = channel::runs_store().lock().map_err(|e| e.to_string())?;
        let mut conn = db.writer()?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let prior = tx.query_row(
            "SELECT session_id,run_id,content,1 FROM agent_inbox_pending WHERE id=?1
             UNION ALL SELECT session_id,run_id,content,0 FROM chat_messages WHERE id=?1 AND role='user'",
            [&id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,String>(2)?,r.get::<_,bool>(3)?))
        ).optional().map_err(|e|e.to_string())?;
        if let Some((s, r, text, pending)) = prior {
            if s != session || r.as_deref() != Some(run) || text != message {
                return Err("消息标识已用于不同的会话、任务或正文，未重复发送。".into());
            }
            register(&tx, &id, true)?;
            return Ok(
                json!({"ok":true,"id":id,"session_id":session,"run_id":run,"message_id":message_id,"pending":pending,"replayed":true}),
            );
        }
        let staged = insert_on(&tx, runs.get(run), session, run, &id, message)?;
        register(&tx, &id, false)?;
        tx.commit().map_err(|e| e.to_string())?;
        staged
    };
    channel::notify_session_event(session, "message");
    Ok(
        json!({"ok":true,"id":id,"session_id":session,"run_id":run,"message_id":message_id,"pending":staged,"replayed":false}),
    )
}

/// Shared by desktop, channel and Work. Caller holds runs_store followed by
/// the DB writer; a Work's tool receipt must be committed in the same transaction.
pub(crate) fn insert_on(
    conn: &Connection,
    record: Option<&channel::RunRecord>,
    session: &str,
    run: &str,
    id: &str,
    message: &str,
) -> Result<bool, String> {
    if control::current_human_wait(session, run).is_some() {
        return Err("正在等待人工回答。普通消息没有提交，请在原问题上回答。".into());
    }
    if control::active_execution_run_id(session)?.as_deref() != Some(run) {
        return Err("当前任务已结束或已切换，消息未发送。".into());
    }
    let status: Option<(String, String)> = conn
        .query_row(
            "SELECT session_id,status FROM agent_run_traces WHERE id=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    // A newly admitted desktop run may not have written its first trace yet.
    if status
        .as_ref()
        .is_some_and(|(s, t)| s != session || !matches!(t.as_str(), "queued" | "running"))
    {
        return Err("该任务已结束或不在当前会话，消息未发送。".into());
    }
    let staged = match record {
        Some(record) if record.session_id == session => {
            channel::http::validate_supplement_target(record)?;
            record.supplements_closed
        }
        None if status.as_ref().is_some_and(|(_, s)| s == "queued") => true,
        _ => return Err("当前任务已变化，消息未发送。".into()),
    };
    let now = chrono::Utc::now().to_rfc3339();
    if staged {
        conn.execute(
            "INSERT INTO agent_inbox_pending(id,session_id,run_id,content,created_at)
                VALUES(?1,?2,?3,?4,?5)",
            params![id, session, run, message, now],
        )
        .map_err(|e| e.to_string())?;
    } else {
        conn.execute(
            "INSERT INTO chat_messages(id,session_id,run_id,role,content,created_at)
                VALUES(?1,?2,?3,'user',?4,?5)",
            params![id, session, run, message, now],
        )
        .map_err(|e| e.to_string())?;
        bump_count(conn, session, 1)?;
    }

    Ok(staged)
}

pub(crate) fn pending_on(conn: &Connection, session: &str, run: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_inbox_pending WHERE session_id=?1 AND run_id=?2)",
        params![session, run],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

fn bump_count(conn: &Connection, session: &str, count: usize) -> Result<(), String> {
    conn.execute(
        "UPDATE chat_sessions SET updated_at=?1,message_count=message_count+?2 WHERE id=?3",
        params![chrono::Utc::now().to_rfc3339(), count, session],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn drain(conn: &Connection, session: &str, run: &str) -> Result<bool, String> {
    if !pending_on(conn, session, run)? {
        return Ok(false);
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let count = tx
        .execute(
            "INSERT INTO chat_messages(id,session_id,run_id,role,content,created_at)
        SELECT id,session_id,run_id,'user',content,created_at FROM agent_inbox_pending
        WHERE session_id=?1 AND run_id=?2 ORDER BY rowid",
            params![session, run],
        )
        .map_err(|e| e.to_string())?;
    bump_count(&tx, session, count)?;
    tx.execute(
        "DELETE FROM agent_inbox_pending WHERE session_id=?1 AND run_id=?2",
        params![session, run],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(count > 0)
}

/// Open only after the initial history snapshot. Serializing the move with
/// send() keeps an immediate follow-up behind messages sent during startup.
pub(crate) fn open(db: &DbState, session: &str, run: &str) -> Result<(), String> {
    let changed = {
        let mut runs = channel::runs_store().lock().map_err(|e| e.to_string())?;
        let Some(record) = runs
            .get_mut(run)
            .filter(|r| r.session_id == session && r.supplements_closed)
        else {
            return Ok(());
        };
        let conn = db.writer()?;
        let changed = drain(&conn, session, run)?;
        record.supplements_closed = false;
        changed
    };
    if changed {
        channel::notify_session_event(session, "message");
    }
    Ok(())
}

/// A stopped or failed attempt never consumes pending input on the user's
/// behalf. Leave it in chat for explicit continuation, including after restart.
pub(crate) fn on_exit(db: &DbState, session: &str, run: &str) -> Result<(), String> {
    let changed = {
        let conn = db.writer()?;
        drain(&conn, session, run)?
    };
    if changed {
        channel::notify_session_event(session, "message");
    }
    Ok(())
}

pub(crate) fn recover_pending(conn: &Connection) -> Result<(), String> {
    let groups = {
        let mut stmt = conn
            .prepare("SELECT DISTINCT session_id,run_id FROM agent_inbox_pending ORDER BY rowid")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    for (session, run) in groups {
        drain(conn, &session, &run)?;
    }
    Ok(())
}
