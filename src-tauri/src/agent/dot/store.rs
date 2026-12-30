//! Persist chat messages in the normal store. Intent and Work references are
//! separate from displayed Markdown. Neither a title nor a model can forge a link.
use super::{reply::ChatReply, Input, SESSION};
use crate::agent::protocol::dsml;
use crate::{agent::work, db::DbState};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

fn bump(conn: &Connection, now: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE chat_sessions SET updated_at=?2,message_count=message_count+1 WHERE id=?1",
        params![SESSION, now],
    )?;
    Ok(())
}

/// Publish only the existing user-facing findings. No tool output, private
/// thoughts or synthetic "still working" traffic. A retry of the same step
/// and a repeated finding in the same execution both produce a single bubble.
pub(crate) fn progress(
    db: &DbState,
    session: &str,
    run: &str,
    step: usize,
    kind: Option<&str>,
    finding: Option<&str>,
) -> Result<bool, String> {
    let Some(kind @ ("breakthrough" | "milestone" | "warning" | "blocker")) = kind else {
        return Ok(false);
    };
    let Some(text) = finding.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(false);
    };
    let id = format!("dot-progress-{run}-{step}");
    let now = Utc::now().to_rfc3339();
    {
        let mut conn = db.writer()?;
        let tx = conn.transaction().map_err(err)?;
        // Restrict the deduplication lookup to this run's indexed metadata.
        // A delayed check must not replace a more recent milestone.
        let work:Option<String>=tx.query_row("SELECT w.id FROM agent_works w JOIN agent_run_traces t
            ON t.session_id=w.session_id AND t.id=w.run_id
            WHERE w.owner_session_id=?1 AND w.session_id=?2 AND w.run_id=?3 AND t.status='running'
            AND NOT EXISTS(SELECT 1 FROM agent_dot_metadata d CROSS JOIN chat_messages m ON d.message_id=m.id
            WHERE m.session_id=?1 AND d.message_id GLOB ?6 AND json_valid(d.links_json)
            AND json_extract(d.links_json,'$[0].run_id')=?3 AND json_extract(d.links_json,'$[0].finding_kind')=?5
            AND (m.content=?4 OR (?5='milestone' AND json_extract(d.links_json,'$[0].step_id')>?7)))",
            params![SESSION,session,run,text,kind,format!("dot-progress-{run}-*"),step],|r|r.get(0)).optional().map_err(err)?;
        let Some(work) = work else { return Ok(false) };
        if tx
            .execute(
                "INSERT INTO chat_messages(id,session_id,role,content,created_at)
            VALUES(?1,?2,'assistant',?3,?4) ON CONFLICT(id) DO NOTHING",
                params![id, SESSION, text, now],
            )
            .map_err(err)?
            == 0
        {
            return Ok(false);
        }
        link(
            &tx,
            &id,
            &[json!({"work_id":work,"run_id":run,"finding_kind":kind,"step_id":step})],
        )?;
        bump(&tx, &now).map_err(err)?;
        tx.commit().map_err(err)?;
    }
    crate::agent::channel::notify_session_event(SESSION, "message");
    Ok(true)
}

/// Replay checks happen before any new run, request or dispatch. A client
/// retrying after a lost IPC response gets the existing bubble.
pub(super) fn accept(db: &DbState, input: &Input) -> Result<bool, String> {
    let mut conn = db.writer()?;
    let tx = conn.transaction().map_err(err)?;
    let id = input.message_id();
    let action = if input.options == Default::default() {
        serde_json::to_string(&input.action).map_err(err)?
    } else {
        let mut value = json!(input.action);
        value["options"] = json!(input.options);
        value.to_string()
    };
    let prior = tx
        .query_row(
            "SELECT m.content,d.action_json FROM chat_messages m
        JOIN agent_dot_metadata d ON d.message_id=m.id
        WHERE m.id=?1 AND m.session_id=?2 AND m.role='user'",
            params![id, SESSION],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(err)?;
    if let Some(prior) = prior {
        return if prior.0 == input.text && prior.1 == action {
            Ok(false)
        } else {
            Err("这条消息的编号已用于不同的内容或任务。".into())
        };
    }
    let now = Utc::now().to_rfc3339();
    tx.execute(
        "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
        VALUES(?1,'Dot',?2,?3,?3) ON CONFLICT(id) DO UPDATE SET model_id=excluded.model_id",
        params![SESSION, input.model, now],
    )
    .map_err(err)?;
    tx.execute(
        "INSERT INTO chat_messages(id,session_id,role,content,created_at)
        VALUES(?1,?2,'user',?3,?4)",
        params![id, SESSION, input.text, now],
    )
    .map_err(err)?;
    tx.execute(
        "INSERT INTO agent_dot_metadata(message_id,action_json) VALUES(?1,?2)",
        params![id, action],
    )
    .map_err(err)?;
    bump(&tx, &now).map_err(err)?;
    tx.commit().map_err(err)?;
    Ok(true)
}

pub(super) fn begin(db: &DbState, run: &str, input: &Input) -> Result<(), String> {
    let mut conn = db.writer()?;
    let tx = conn.transaction().map_err(err)?;
    let now = Utc::now().to_rfc3339();
    tx.execute(
        "INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,
            started_at,updated_at,goal_message_id,history_task_id)
        VALUES(?1,?2,?3,'running','[]',?4,?4,?5,?1)",
        params![run, SESSION, input.text, now, input.message_id()],
    )
    .map_err(err)?;
    assign(&tx, run, input)?;
    tx.commit().map_err(err)
}

fn assign(conn: &Connection, run: &str, input: &Input) -> Result<(), String> {
    let n = conn
        .execute(
            "UPDATE chat_messages SET run_id=?1 WHERE id=?2 AND session_id=?3
        AND role='user' AND run_id IS NULL",
            params![run, input.message_id(), SESSION],
        )
        .map_err(err)?;
    if n != 1 {
        return Err("消息已被处理或已删除。".into());
    }
    Ok(())
}

pub(super) fn extend(db: &DbState, run: &str, inputs: &[Input]) -> Result<(), String> {
    if inputs.is_empty() {
        return Ok(());
    }
    let mut conn = db.writer()?;
    let tx = conn.transaction().map_err(err)?;
    for input in inputs {
        assign(&tx, run, input)?;
    }
    tx.commit().map_err(err)
}

pub(crate) fn link(conn: &Connection, id: &str, links: &[Value]) -> Result<(), String> {
    if !links.is_empty() {
        conn.execute(
            "INSERT INTO agent_dot_metadata(message_id,links_json) VALUES(?1,?2)",
            params![id, json!(links).to_string()],
        )
        .map_err(err)?;
    }
    Ok(())
}

pub(super) fn finish(
    db: &DbState,
    run: &str,
    reply: &str,
    links: &[Value],
    model: Option<&str>,
    failed: bool,
) -> Result<(), String> {
    let mut conn = db.writer()?;
    let tx = conn.transaction().map_err(err)?;
    let now = Utc::now().to_rfc3339();
    let n = tx
        .execute(
            "UPDATE agent_run_traces SET status=?3,updated_at=?4,completed_at=?4,completion_json=?5
        WHERE id=?1 AND session_id=?2 AND status='running'",
            params![
                run,
                SESSION,
                if failed { "failed" } else { "succeeded" },
                now,
                json!({"summary":reply}).to_string()
            ],
        )
        .map_err(err)?;
    if n != 1 {
        return Err("本轮 Dot 会话已结束，未重复保存。".into());
    }
    // New model messages already contain decoded text, which may itself
    // be a literal JSON example. Keep their IDs distinct from old envelopes.
    let id = if model.is_some() {
        format!("dot-body-{run}")
    } else {
        format!("dot-reply-{run}")
    };
    tx.execute(
        "INSERT INTO chat_messages(id,session_id,role,content,created_at,model_id,run_id)
        VALUES(?1,?2,'assistant',?3,?4,?5,?6)",
        params![id, SESSION, reply, now, model, run],
    )
    .map_err(err)?;
    link(&tx, &id, links)?;
    bump(&tx, &now).map_err(err)?;
    tx.commit().map_err(err)
}

/// Use the stored message type and receipt, not the words generated by the
/// model or the subset of Work records currently visible in the drawer.
pub(super) fn chat_only(id: &str, role: &str, has_model: bool, links: &[Value]) -> bool {
    role == "assistant"
        && links.is_empty()
        && (id.starts_with("dot-body-")
            || id.starts_with("dot-text-")
            || (has_model && id.starts_with("dot-reply-")))
}

/// Read old Dot model responses without rewriting the original record.
/// User messages, Work reports and host receipts are never model envelopes.
pub(super) fn stored_text(
    id: &str,
    role: &str,
    has_model: bool,
    content: String,
) -> Option<String> {
    if role != "assistant" {
        return Some(content);
    }
    let decoded = if has_model && id.starts_with("dot-reply-") {
        ChatReply::parse(&content)
    } else if id.starts_with("dot-text-") {
        ChatReply::with_raw_whitespace(&content)
    } else {
        return Some(content);
    };
    let body = match decoded {
        Some(reply) => reply.into_text()?,
        None => content,
    };
    if dsml::starts_call(&body) {
        return Some("当时收到的是工具标签，这一轮没有执行后台操作。".into());
    }
    Some(body)
}

/// Projection shared by chat, lookup and handoff. Never expose a staging
/// path, attachment handle or digest in the model's readable history.
pub(super) fn project_action(item: &mut Value, raw: Option<String>) {
    let Some(action) = raw.and_then(|s| serde_json::from_str::<Value>(&s).ok()) else {
        return;
    };
    // The user's selected recipient is intent. Only the separate host link
    // and its inbox record can establish delivery, even for identical titles.
    if action["kind"] == "supplement" {
        item["supplement_to"] = json!({
            "work_id": action["work_id"], "run_id": action["run_id"]
        });
    }
    let options = &action["options"];
    if let Some(files) = options["attachments"].as_array().filter(|a| !a.is_empty()) {
        item["attachments"] = json!(files
            .iter()
            .map(|f| json!({"name":f["name"],"size_bytes":f["size_bytes"]}))
            .collect::<Vec<_>>());
    }
    for key in ["quote", "based_on", "compare"] {
        let value = &options[key];
        if !value.is_null() && !value.as_array().is_some_and(Vec::is_empty) {
            item[key] = value.clone();
        }
    }
}

pub(super) fn promote(db: &DbState, work: &str, run: &str) -> Result<String, String> {
    let mut conn = db.writer()?;
    let tx = conn.transaction().map_err(err)?;
    let session: String = tx
        .query_row(
            "UPDATE agent_works SET dot_activity=NULL,
           dismissed_event=CASE WHEN EXISTS(
             SELECT 1 FROM agent_run_traces t WHERE t.id=?3 AND t.session_id=agent_works.session_id
             AND t.status='succeeded') THEN ?3||':succeeded' ELSE dismissed_event END
         WHERE owner_session_id=?1 AND id=?2 AND run_id=?3 AND project_id IS NULL
           AND dot_activity IN ('search','task')
         RETURNING session_id",
            params![SESSION, work, run],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?
        .ok_or("这项子任务已变化，请刷新后再试。")?;
    // An old subtask can be outside the sidebar's most recent 1,000 sessions.
    // Mark the user's move as a session update, preserving all run/message times.
    tx.execute(
        "UPDATE chat_sessions SET updated_at=?1 WHERE id=?2",
        params![Utc::now().to_rfc3339(), session],
    )
    .map_err(err)?;
    tx.commit().map_err(err)?;
    Ok(session)
}

// Browse either group without expanding the model's recent_work or loading
// all earlier chat pages. Resolve every selected ID in the same snapshot.
fn tray_window(
    conn: &Connection,
    tray: super::Tray,
    refs: &mut Vec<String>,
) -> Result<Value, String> {
    let mut stmt = conn
        .prepare(
            "SELECT w.id FROM agent_works w JOIN chat_sessions s ON s.id=w.session_id
         JOIN agent_run_traces t ON t.id=w.run_id AND t.session_id=w.session_id
         LEFT JOIN agent_dot_subtasks d ON d.session_id=w.session_id
         WHERE w.owner_session_id=?1 AND (d.dot_activity IS NOT NULL)=?2
         ORDER BY s.updated_at DESC,w.created_at DESC,w.id DESC LIMIT ?3",
        )
        .map_err(err)?;
    let limit = tray.limit.max(1);
    let mut ids = stmt
        .query_map(params![SESSION, tray.subtasks, i64::from(limit) + 1], |r| {
            r.get::<_, String>(0)
        })
        .map_err(err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(err)?;
    let more = ids.len() > limit as usize;
    ids.truncate(limit as usize);
    refs.extend(ids.iter().cloned());
    Ok(json!({"subtasks":tray.subtasks,"ids":ids,"more":more}))
}

pub(super) fn snapshot(
    db: &DbState,
    before: Option<&str>,
    busy: bool,
    mut refs: Vec<String>,
    tray: Option<super::Tray>,
) -> Result<Value, String> {
    let reader = db.reader()?;
    let tx = reader.unchecked_transaction().map_err(err)?;
    let bound = before
        .map(|id| {
            tx.query_row(
                "SELECT rowid FROM chat_messages WHERE session_id=?1 AND id=?2",
                params![SESSION, id],
                |r| r.get::<_, i64>(0),
            )
        })
        .transpose()
        .map_err(err)?;
    let mut stmt = tx
        .prepare(
            "SELECT m.id,m.role,m.content,m.created_at,d.links_json,t.status,m.model_id IS NOT NULL,d.action_json
        FROM chat_messages m LEFT JOIN agent_dot_metadata d ON d.message_id=m.id
        LEFT JOIN agent_run_traces t ON t.id=m.run_id AND t.session_id=m.session_id
        WHERE m.session_id=?1 AND m.rowid<=coalesce(?2-1,9223372036854775807)
        ORDER BY m.rowid DESC LIMIT 61",
        )
        .map_err(err)?;
    let mut messages = stmt.query(params![SESSION, bound]).map_err(err)?;
    let mut rows = Vec::new();
    let mut bytes = 0;
    let mut more = false;
    while let Some(row) = messages.next().map_err(err)? {
        // Complete Work documents may be large. Finish the current bubble
        // and start a new page rather than splitting a table or code block.
        if rows.len() == 60 || bytes >= 512 * 1024 {
            more = true;
            break;
        }
        let links: Vec<Value> = row
            .get::<_, Option<String>>(4)
            .map_err(err)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let role: String = row.get(1).map_err(err)?;
        let id: String = row.get(0).map_err(err)?;
        let has_model = row.get(6).map_err(err)?;
        let mut content = stored_text(&id, &role, has_model, row.get(2).map_err(err)?)
            .unwrap_or_else(|| "这条历史回复没有正文。".into());
        let is_report = !has_model && role == "assistant" && id.starts_with("work-report-");
        if is_report {
            if let Some(full) = work::wake::restore_dot_excerpt(&tx, &links, &content) {
                content = full;
            }
        }
        bytes += content.len();
        let state: Option<String> = row.get(5).map_err(err)?;
        let interrupted = role == "user"
            && (state.as_deref() == Some("cancelled")
                || (!busy && matches!(state.as_deref(), None | Some("running" | "queued"))));
        let chat_only = chat_only(&id, &role, has_model, &links);
        let mut bubble = json!({"id":id,"role":role,"content":content,"chat_only":chat_only,
            "created_at":row.get::<_,String>(3).map_err(err)?,"links":links,"interrupted":interrupted});
        if is_report {
            if let Some(preview) = super::updates::report_preview(&tx, &links) {
                bubble["report_preview"] = json!(preview);
            }
        }
        project_action(&mut bubble, row.get(7).map_err(err)?);
        refs.extend(super::recall::row_links(&bubble));
        for link in &links {
            if let (Some(work), Some(run), Some(input)) = (
                link["work_id"].as_str(),
                link["run_id"].as_str(),
                link["input_id"].as_str(),
            ) {
                bubble["supplement"] =
                    json!(work::receipts::state(&tx, SESSION, work, run, input)?);
            }
        }
        rows.push(bubble);
    }
    rows.reverse();
    let next = more.then(|| rows[0]["id"].clone());
    let expanded = tray.as_ref().and_then(|window| window.expanded.clone());
    let mut tray = tray
        .map(|window| tray_window(&tx, window, &mut refs))
        .transpose()?;
    let works = work::dot_works(&tx, &refs)?;
    if let (Some(page), Some(attempt)) = (&mut tray, expanded) {
        let subtasks = page["subtasks"] == true;
        page["detail"] = super::updates::tray_detail(&tx, &attempt, &works, subtasks)?;
    }
    Ok(
        json!({"messages":rows,"works":works,"next_before_id":next,"busy":busy,
        "subtasks_supported":true,"work_models_supported":true,"tray":tray}),
    )
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
