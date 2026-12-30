//! The current attempt is the only source of status. UI dismissal and delivery
//! to the source agent are separate acknowledgements of the same event.
use super::*;
use crate::agent::{channel, context::SandwichContext};

const SELECT: &str = "SELECT w.id,w.session_id,w.run_id,s.title,w.project_id,t.status,t.updated_at,
    w.seen_event,w.dismissed_event,w.owner_session_id,
    CASE WHEN cp.phase='wait_user' AND json_valid(cp.snapshot_json) THEN
        CASE WHEN json_extract(cp.snapshot_json,'$.data.history_task_id')=w.id
               AND coalesce(json_extract(cp.snapshot_json,'$.workspace_moved'),0)=0
             THEN cp.version END
    END AS saved_wait, d.dot_activity,
    CASE WHEN w.owner_session_id='dot-home' AND json_valid(w.settings_json)
         THEN json_extract(w.settings_json,'$.handoff.work_model') END AS work_model
    FROM agent_works w JOIN chat_sessions s ON s.id=w.session_id
    JOIN agent_run_traces t ON t.id=w.run_id AND t.session_id=w.session_id
    LEFT JOIN agent_dot_subtasks d ON d.session_id=w.session_id
    LEFT JOIN agent_checkpoints cp ON cp.run_id=w.session_id AND cp.phase='wait_user'
        AND t.status IN ('cancelled','failed')";

#[derive(Serialize)]
struct Summary {
    work_id: String,
    session_id: String,
    run_id: String,
    title: String,
    project_id: Option<String>,
    status: String,
    updated_at: String,
    #[serde(skip)]
    seen: Option<String>,
    #[serde(skip)]
    dismissed: Option<String>,
    owner_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dot_activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_model: Option<crate::agent::dot::models::Receipt>,
    saved_wait: bool,
    #[serde(skip)]
    event_id: Option<String>,
}

fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<Summary> {
    let session: String = row.get(1)?;
    let run: String = row.get(2)?;
    let mut status: String = row.get(5)?;
    let saved: Option<i64> = row.get(10)?;
    let event_id = match status.as_str() {
        "running" | "waiting_human" => match control::current_human_wait(&session, &run) {
            Some(wait) => {
                status = "waiting_human".into();
                Some(format!("{run}:wait:{wait}"))
            }
            None => {
                status = "running".into();
                None
            }
        },
        _ if saved.is_some() => {
            status = "waiting_human".into();
            saved.map(|version| format!("{run}:saved:{version}"))
        }
        "succeeded" | "failed" | "cancelled" => Some(format!("{run}:{status}")),
        _ => None,
    };
    Ok(Summary {
        work_id: row.get(0)?,
        session_id: session,
        run_id: run,
        title: row.get(3)?,
        project_id: row.get(4)?,
        status,
        updated_at: row.get(6)?,
        seen: row.get(7)?,
        dismissed: row.get(8)?,
        owner_session_id: row.get(9)?,
        dot_activity: row.get(11)?,
        work_model: row
            .get::<_, Option<String>>(12)?
            .and_then(|s| serde_json::from_str(&s).ok()),
        saved_wait: saved.is_some(),
        event_id,
    })
}

/// Search only the project's registration table. The path helps distinguish
/// duplicate names, but it is never accepted as a dispatch target.
pub(super) fn projects(
    db: &DbState,
    query: &str,
    offset: u32,
    limit: u32,
) -> Result<Value, String> {
    let conn = db.reader()?;
    let mut stmt = conn
        .prepare(
            "SELECT id,name,root_path FROM agent_projects
         WHERE ?1='' OR id=?1 OR instr(lower(name),lower(?1))>0
         ORDER BY updated_at DESC,id LIMIT ?2 OFFSET ?3",
        )
        .map_err(|e| e.to_string())?;
    let mut projects = stmt
        .query_map(params![query, limit + 1, offset], |r| {
            Ok(
                json!({"project_id":r.get::<_,String>(0)?, "name":r.get::<_,String>(1)?,
                  "root_path":r.get::<_,String>(2)?}),
            )
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let more = projects.len() > limit as usize;
    projects.truncate(limit as usize);
    Ok(json!({"projects": projects, "next_offset": more.then(||offset.saturating_add(limit))}))
}

/// A chat page can reference old jobs outside the recent tray. Resolve the
/// live attempt by its registered owner, never by the displayed task title.
pub(super) fn dot_works(
    conn: &Connection,
    links: &[String],
    recent: usize,
) -> Result<Vec<Value>, String> {
    let mut stmt = conn.prepare(&format!("{SELECT}
        WHERE w.owner_session_id=?1 AND (
            t.status IN ('running','queued','waiting_human') OR saved_wait IS NOT NULL
            OR w.id IN (SELECT value FROM json_each(?2))
            OR w.id IN (SELECT id FROM agent_works WHERE owner_session_id=?1 ORDER BY created_at DESC,id DESC LIMIT ?3))
        ORDER BY t.updated_at DESC,w.id")).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(
            params![crate::agent::dot::SESSION, json!(links).to_string(), recent],
            summary,
        )
        .map_err(|e| e.to_string())?;
    rows.map(|r| {
        let mut item = json!(r.map_err(|e| e.to_string())?);
        receipts::project(conn, crate::agent::dot::SESSION, &mut item)?;
        Ok(item)
    })
    .collect()
}

pub(super) fn list(db: &DbState, owner: &str, offset: u32, limit: u32) -> Result<Value, String> {
    let conn = db.reader()?;
    let mut stmt=conn.prepare(&format!("{SELECT} WHERE w.owner_session_id=?1 ORDER BY w.created_at DESC,w.id DESC LIMIT ?2 OFFSET ?3"))
        .map_err(|e|e.to_string())?;
    let mut works = stmt
        .query_map(params![owner, limit + 1, offset], summary)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let more = works.len() > limit as usize;
    works.truncate(limit as usize);
    Ok(json!({"works":works,"next_offset":more.then(||offset.saturating_add(limit))}))
}

fn delivery(
    conn: &Connection,
    session: &str,
    run: &str,
    offset: u32,
    limit: Option<usize>,
) -> Result<(String, usize, Option<String>), String> {
    // Pages read a lookahead character. A Dot result is a complete Markdown
    // document and can only be paged between messages, never inside a table.
    // Bundled SQLite reads substr lengths as signed 32-bit values.
    let length = limit.map_or(i32::MAX as usize, |n| n + 1);
    conn.query_row(
            "SELECT substr(t.goal,1,360),(SELECT count(*) FROM agent_run_steps WHERE run_id=t.id),
                substr(CASE WHEN t.status='succeeded' THEN coalesce(
                    (SELECT content FROM chat_messages WHERE session_id=t.session_id AND run_id=t.id
                       AND role='assistant' ORDER BY rowid DESC LIMIT 1),
                    CASE WHEN json_valid(t.completion_json) THEN json_extract(t.completion_json,'$.summary') END)
                WHEN t.status IN ('cancelled','failed') AND json_valid(t.completion_json) THEN coalesce(
                    json_extract(t.completion_json,'$.reason'),json_extract(t.completion_json,'$.summary')) END,?3,?4)
             FROM agent_run_traces t WHERE t.id=?1 AND t.session_id=?2",
            params![run,session,i64::from(offset)+1,length],
            |r|Ok((r.get::<_,String>(0)?,r.get::<_,usize>(1)?,r.get::<_,Option<String>>(2)?))
        ).map_err(|e|e.to_string())
}

/// Old Dot cards may refer to an earlier run after a resume. Match that
/// precise task and attempt, never the current attempt by title or Work ID.
pub(super) fn prior_dot_item(conn: &Connection, link: &Value) -> Option<super::wake::Item> {
    let id = link["work_id"].as_str()?;
    let run = link["run_id"].as_str()?;
    let (session, title, status): (String, String, String) = conn
        .query_row(
            "SELECT w.session_id,s.title,t.status FROM agent_works w
         JOIN chat_sessions s ON s.id=w.session_id
         JOIN agent_run_traces t ON t.session_id=w.session_id AND t.history_task_id=w.id
         WHERE w.owner_session_id=?1 AND w.id=?2 AND t.id=?3
             AND t.status IN ('succeeded','cancelled','failed')",
            params![crate::agent::dot::SESSION, id, run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()?;
    let (goal, _, text) = delivery(conn, &session, run, 0, None).ok()?;
    Some(super::wake::Item {
        id: id.to_owned(),
        run: run.to_owned(),
        title,
        goal,
        status,
        model: None,
        body: text.unwrap_or_default(),
    })
}

/// Ordinary owners get bounded excerpts. Only Dot renders completed replies
/// directly, without sending them through the report model.
pub(super) fn reports(conn: &Connection, owner: &str) -> Result<Vec<super::wake::Item>, String> {
    let mut stmt = conn
        .prepare(&format!(
            "{SELECT} WHERE w.owner_session_id=?1
        AND w.reported_run_id IS NOT w.run_id AND t.status IN ('succeeded','failed','cancelled')
        ORDER BY t.updated_at,w.id"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([owner], summary)
        .map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    let mut bytes = 0;
    for row in rows {
        let item = row.map_err(|e| e.to_string())?;
        if item.saved_wait {
            continue;
        }
        // Give a conversational subtask its own result, even when multiple
        // runs finish in the same wake. Its progress line has a single owner.
        let subtask = item.dot_activity.is_some();
        if subtask && !items.is_empty() {
            break;
        }
        let full = owner == crate::agent::dot::SESSION && item.status == "succeeded";
        let (goal, _, text) = delivery(
            conn,
            &item.session_id,
            &item.run_id,
            0,
            (!full).then_some(1200),
        )?;
        bytes += text.as_ref().map_or(0, String::len);
        let model = conn
            .query_row(
                "SELECT CASE WHEN json_valid(settings_json) THEN
            json_extract(settings_json,'$.routing.flash') END FROM agent_works WHERE id=?1",
                [&item.work_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .map_err(|e| e.to_string())?;
        items.push(super::wake::Item {
            id: item.work_id,
            run: item.run_id,
            title: item.title,
            goal,
            status: item.status,
            model,
            body: text.unwrap_or_default(),
        });
        if subtask || items.len() == 6 || bytes >= 256 * 1024 {
            break;
        }
    }
    Ok(items)
}

fn status_page(
    conn: &Connection,
    owner: &str,
    id: &str,
    offset: u32,
    page: usize,
) -> Result<(Summary, Value), String> {
    let item = conn
        .query_row(
            &format!("{SELECT} WHERE w.owner_session_id=?1 AND w.id=?2"),
            params![owner, id],
            summary,
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or("当前对话找不到该 Work，请先用 work.list。")?;
    let mut value = json!(item);
    receipts::project(conn, owner, &mut value)?;
    let (goal, count, body) = delivery(conn, &item.session_id, &item.run_id, offset, Some(page))?;
    value["goal_preview"] = json!(goal);
    value["step_count"] = json!(count);
    if let Some(text) = body.filter(|_| !item.saved_wait) {
        let field = if item.status == "succeeded" {
            "result"
        } else {
            "reason"
        };
        let mut chars = text.chars();
        value[field] = json!(chars.by_ref().take(page).collect::<String>());
        value["next_offset"] = json!(chars.next().map(|_| u64::from(offset) + page as u64));
    }
    Ok((item, value))
}

/// A comparison reads all selected results in one database snapshot. Preserve
/// the last part of a long conclusion without breaking the result's page cursor.
pub(crate) fn dot_result(conn: &Connection, id: &str, limit: usize) -> Result<Value, String> {
    let (item, mut value) = status_page(conn, crate::agent::dot::SESSION, id, 0, limit)?;
    if item.status == "succeeded" {
        let next = value["next_offset"].as_u64().is_some();
        value["truncated"] = json!(next);
        let source=conn.query_row("SELECT id,CASE WHEN ?3 THEN substr(content,max(1+?4,length(content)-359)) END
            FROM chat_messages WHERE session_id=?1 AND run_id=?2 AND role='assistant' ORDER BY rowid DESC LIMIT 1",
            params![item.session_id,item.run_id,next,limit],|r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?)))
            .optional().map_err(|e|e.to_string())?;
        if let Some((message, tail)) = source {
            value["message_id"] = json!(message);
            if let Some(tail) = tail {
                value["result_tail"] = json!(tail);
            }
        }
    }
    Ok(value)
}

pub(super) fn status(db: &DbState, owner: &str, id: &str, offset: u32) -> Result<Value, String> {
    let (item, mut value) = {
        let conn = db.reader()?;
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        status_page(&tx, owner, id, offset, 4000)?
    };
    if item.saved_wait {
        value["active"] = json!(false);
        value["can_supplement"] = json!(false);
        value["note"] = json!("应用已保存人工问题，请用户打开 Work 原对话回答。");
    } else if matches!(item.status.as_str(), "queued" | "running" | "waiting_human") {
        value["active"] = json!(
            control::active_execution_run_id(&item.session_id)?.as_deref() == Some(&item.run_id)
        );
        value["can_supplement"] = json!(item.status == "queued" && value["active"] == true);
        // Do not hold SQLite while reading the shared channel store.
        let runs = channel::runs_store().lock().map_err(|e| e.to_string())?;
        if let Some(record) = runs
            .get(&item.run_id)
            .filter(|r| r.session_id == item.session_id)
        {
            value["last_progress"] = json!(record.last_progress);
            value["can_supplement"] = json!(
                value["active"] == true
                    && matches!(item.status.as_str(), "queued" | "running")
                    && channel::http::validate_supplement_target(record).is_ok()
            );
            if item.status == "waiting_human" {
                if record.paused_wait_id.is_some()
                    && record.paused_wait_id
                        == control::current_human_wait(&item.session_id, &item.run_id)
                {
                    value["question"] = json!(record.paused_reason);
                }
                value["note"] = json!("请用户打开对应 Work 回答原问题，不能替用户授权。");
            }
        }
    }
    Ok(value)
}

/// Terminal state is durable even if the app closed between SQLite commit and
/// UI emit. For live questions the exact wait identity is checked every time.
fn unacknowledged(conn: &Connection, owner: Option<&str>) -> Result<Vec<Summary>, String> {
    let filter = if owner.is_some() {
        "WHERE w.owner_session_id=?1 AND (cp.phase IS NOT NULL OR w.seen_event IS NOT (t.id||':'||t.status))"
    } else {
        // Successful Dot subtasks already post their result in chat. Preserve
        // questions and failures even when the user is outside Dot.
        "WHERE ?1 IS NULL AND (d.dot_activity IS NULL OR t.status<>'succeeded')
            AND (cp.phase IS NOT NULL OR w.dismissed_event IS NOT (t.id||':'||t.status))"
    };
    let mut stmt = conn
        .prepare(&format!(
            "{SELECT} {filter} AND t.status<>'queued'
             ORDER BY (t.status IN ('running','waiting_human') OR cp.phase IS NOT NULL) DESC,
                  t.updated_at DESC,w.id"
        ))
        .map_err(|e| e.to_string())?;
    let mut rows = stmt.query([owner]).map_err(|e| e.to_string())?;
    let mut results = Vec::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let item = summary(row).map_err(|e| e.to_string())?;
        let acknowledged = if owner.is_some() {
            &item.seen
        } else {
            &item.dismissed
        };
        if item.event_id.is_some() && item.event_id != *acknowledged {
            results.push(item);
            if results.len() == 8 {
                break;
            }
        }
    }
    Ok(results)
}

pub(crate) fn notices(db: &DbState) -> Result<Value, String> {
    let conn = db.reader()?;
    let pending = unacknowledged(&conn, None)?;
    // Event identities are used for acknowledging a particular UI notice.
    // The model only needs the task and attempt identifiers.
    Ok(Value::Array(
        pending
            .into_iter()
            .map(|item| {
                let mut data = json!(item);
                data["event_id"] = json!(item.event_id);
                data
            })
            .collect(),
    ))
}

pub(crate) fn dismiss_notice(db: &DbState, id: &str, event: &str) -> Result<(), String> {
    let conn = db.writer()?;
    let item = conn
        .query_row(&format!("{SELECT} WHERE w.id=?1"), [id], summary)
        .optional()
        .map_err(|e| e.to_string())?;
    if item
        .as_ref()
        .is_some_and(|s| s.event_id.as_deref() == Some(event))
    {
        conn.execute(
            "UPDATE agent_works SET dismissed_event=?2 WHERE id=?1",
            params![id, event],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Never append notifications to chat_messages (they would become new user
/// requirements). Only IDs and host states are appended to model history.
pub(crate) fn pending_updates(
    db: &DbState,
    session: &str,
    context: &mut SandwichContext,
) -> Result<Vec<(String, String)>, String> {
    let conn = db.reader()?;
    let mut receipts = Vec::new();
    let mut changes = Vec::new();
    for work in unacknowledged(&conn, Some(session))? {
        if let Some(event) = work.event_id {
            changes.push(json!({"work_id":work.work_id,"run_id":work.run_id,"status":work.status}));
            receipts.push((work.work_id, event));
        }
    }
    if !changes.is_empty() {
        context.add_host_feedback(&format!("本对话发起的独立 Work 有状态更新，可用 work.status 查看。仅供参考，不改变本轮目标。\n{}",json!(changes)));
    }
    Ok(receipts)
}

/// A user can resume the same logical task directly in the sidebar. Only that
/// identity follows to a new attempt. Later unrelated turns are never adopted.
pub(crate) fn record_entry(
    conn: &Connection,
    session: &str,
    run: &str,
    task: &str,
    acked: &[(String, String)],
) -> Result<(), String> {
    conn.execute(
        "UPDATE agent_works SET run_id=?2 WHERE session_id=?1 AND id=?3 AND run_id<>?2",
        params![session, run, task],
    )
    .map_err(|e| e.to_string())?;
    for (work, event) in acked {
        conn.execute(
            "UPDATE agent_works SET seen_event=?3 WHERE owner_session_id=?1 AND id=?2",
            params![session, work, event],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}
