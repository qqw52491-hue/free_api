//! 会话 CRUD 命令。

use crate::db::{ChatMessage, ChatSession, DbState};
use crate::llm::{self, ModelConfig, StreamEvent};
use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;

use super::*;

// ==================== SESSION COMMANDS ====================

#[derive(Serialize)]
pub struct SessionListEntry {
    #[serde(flatten)]
    pub session: ChatSession,
    pub project_id: Option<String>,
}

#[tauri::command]
pub async fn get_sessions(state: State<'_, DbState>) -> Result<Vec<SessionListEntry>, String> {
    let conn = state.reader()?;
    // Shared executors store an internal session for any registered child,
    // including Reviewers. Match the registered identity, regardless of kind.
    let mut stmt = conn.prepare(
        "SELECT s.id, s.title, s.model_id, s.created_at, s.updated_at, s.message_count, ps.project_id
         FROM chat_sessions s LEFT JOIN agent_project_sessions ps ON ps.session_id = s.id
         WHERE s.id<>?1
         AND NOT EXISTS (SELECT 1 FROM agent_dot_subtasks d WHERE d.session_id=s.id)
         AND NOT EXISTS (
             SELECT 1 FROM agent_child_runs c
             WHERE c.id = substr(s.id, 6) AND s.id = 'task-' || c.id
         )
         ORDER BY s.updated_at DESC LIMIT 1000",
    ).map_err(|e| e.to_string())?;
    let list = stmt
        .query_map([crate::agent::dot::SESSION], |row| {
            Ok(SessionListEntry {
                session: ChatSession {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    model_id: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                    message_count: row.get(5)?,
                },
                project_id: row.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(list)
}

#[tauri::command]
pub async fn create_session(
    state: State<'_, DbState>,
    title: String,
    model_id: String,
) -> Result<ChatSession, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO chat_sessions (id, title, model_id, created_at, updated_at, message_count) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
        params![id, title, model_id, now, now],
    ).map_err(|e| e.to_string())?;
    Ok(ChatSession {
        id,
        title,
        model_id,
        created_at: now.clone(),
        updated_at: now,
        message_count: 0,
    })
}

/// 会话分叉：整会话克隆（均不传）或从某条消息/时间点分叉。
/// 复制消息历史 + checkpoint（分叉点取回合历史快照）+ 全部会话级 Agent
/// 表（id 全量重映射）+ 会话 tmp 目录物理拷贝。
#[tauri::command]
pub async fn fork_agent_session(
    state: State<'_, DbState>,
    session_id: String,
    before_message_id: Option<String>,
    before_timestamp_ms: Option<i64>,
    up_to_message_id: Option<String>,
    up_to_timestamp_ms: Option<i64>,
    prompt_seed: Option<String>,
) -> Result<crate::agent::session_fork::ForkReport, String> {
    let mut conn = state.0.lock().map_err(|e| e.to_string())?;
    let message_exists = |conn: &rusqlite::Connection, sid: &str, mid: &str| -> bool {
        conn.query_row(
            "SELECT 1 FROM chat_messages WHERE session_id=?1 AND id=?2 LIMIT 1",
            rusqlite::params![sid, mid],
            |_| Ok(()),
        )
        .is_ok()
    };

    let fork_point = if let Some(ts) = before_timestamp_ms {
        // 时间戳分叉：直接根据时间戳截断，prompt_seed 直接由前端传递的用户原话回填
        crate::agent::session_fork::ForkPoint::BeforeTimestamp {
            timestamp_ms: ts,
            prompt_seed,
        }
    } else if let Some(id) = before_message_id {
        if message_exists(&conn, &session_id, &id) {
            crate::agent::session_fork::ForkPoint::BeforeMessage(id)
        } else {
            crate::agent::session_fork::ForkPoint::Full
        }
    } else if let Some(id) = up_to_message_id {
        if message_exists(&conn, &session_id, &id) {
            crate::agent::session_fork::ForkPoint::UpToMessage(id)
        } else if let Some(ts) = up_to_timestamp_ms {
            let resolved = crate::agent::session_fork::resolve_boundary_message(&conn, &session_id, ts)?;
            match resolved {
                Some(i) => crate::agent::session_fork::ForkPoint::UpToMessage(i),
                None => crate::agent::session_fork::ForkPoint::Full,
            }
        } else {
            crate::agent::session_fork::ForkPoint::UpToMessage(id)
        }
    } else if let Some(ts) = up_to_timestamp_ms {
        let id = crate::agent::session_fork::resolve_boundary_message(&conn, &session_id, ts)?;
        match id {
            Some(i) => crate::agent::session_fork::ForkPoint::UpToMessage(i),
            None => crate::agent::session_fork::ForkPoint::Full,
        }
    } else {
        crate::agent::session_fork::ForkPoint::Full
    };
    crate::agent::session_fork::fork_session(&mut conn, &session_id, fork_point)
}

#[tauri::command]
pub async fn delete_session(
    app: AppHandle,
    state: State<'_, DbState>,
    id: String,
) -> Result<(), String> {
    let app_dir = app.path().app_data_dir().ok();
    delete_idle_session(state.inner(), &id, app_dir.as_deref()).map_err(|error| match error {
        DeleteSessionError::InUse => SESSION_DELETE_IN_USE.to_owned(),
        DeleteSessionError::Storage(error) => error,
    })
}

pub(crate) const SESSION_DELETE_IN_USE: &str = "这个会话还有任务在启动、运行或收尾，请先停止或等它结束。";

#[derive(Debug)]
pub(crate) enum DeleteSessionError {
    InUse,
    Storage(String),
}

pub(crate) fn delete_idle_session(
    db: &DbState,
    session_id: &str,
    app_dir: Option<&std::path::Path>,
) -> Result<(), DeleteSessionError> {
    let id = session_id.trim();
    if id.is_empty() {
        return Err(DeleteSessionError::Storage("缺少会话 ID".into()));
    }
    // Reserve the same session slot as the executor before touching persisted history.
    let operation_id = format!("delete-{}", Uuid::new_v4());
    let _owner = crate::agent::control::SessionExecutionOwner::acquire(id, &operation_id)
        .map_err(|_| DeleteSessionError::InUse)?;
    if crate::agent::control::is_session_starting(id) {
        return Err(DeleteSessionError::InUse);
    }
    let conn = db.0.lock().map_err(|error| DeleteSessionError::Storage(error.to_string()))?;
    crate::db::delete_session_completely(&conn, id, app_dir).map_err(DeleteSessionError::Storage)?;
    drop(conn);
    crate::agent::retrieval::clear_session_search_index(id);
    Ok(())
}

#[tauri::command]
pub async fn vacuum_database(state: State<'_, DbState>) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    crate::db::vacuum_database(&conn)
}

#[tauri::command]
pub async fn rename_session(
    state: State<'_, DbState>,
    id: String,
    title: String,
) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE chat_sessions SET title=?1 WHERE id=?2",
        params![title, id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn explicit_session_deletion_waits_for_the_execution_owner() {
        let base = std::env::temp_dir().join(format!("delete-idle-session-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let conn = crate::db::init_db(&base.join("test.db")).unwrap();
        let id = format!("session-{}", Uuid::new_v4());
        conn.execute(
            "INSERT INTO chat_sessions (id,title,model_id,created_at,updated_at)
             VALUES (?1,'test','','2026-01-01','2026-01-01')", [&id],
        ).unwrap();
        let db = DbState(Arc::new(Mutex::new(conn)));
        let owner = crate::agent::control::SessionExecutionOwner::acquire(&id, "active-run").unwrap();
        assert!(matches!(delete_idle_session(&db, &id, Some(&base)), Err(DeleteSessionError::InUse)));
        let exists = || db.0.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM chat_sessions WHERE id=?1)", [&id], |row| row.get::<_, bool>(0),
        ).unwrap();
        assert!(exists());
        drop(owner);
        let starting = crate::agent::control::StartingSessionGuard::enter(&id);
        assert!(matches!(delete_idle_session(&db, &id, Some(&base)), Err(DeleteSessionError::InUse)));
        assert!(exists());
        drop(starting);
        delete_idle_session(&db, &id, Some(&base)).unwrap();
        assert!(!exists());
        drop(db);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn session_list_hides_internal_review_and_task_sessions_by_registration() {
        let conn = crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap();
        conn.execute_batch(
            "INSERT INTO chat_sessions (id, title, model_id, created_at, updated_at) VALUES
                ('parent', '用户任务', 'model', 'now', '1'),
                ('task-review-run', '【审查材料/历史：user】 审查目标', 'model', 'now', '5'),
                ('task-worker-run', '内部子任务', 'model', 'now', '4'),
                ('task-unregistered', '【审查材料/历史：user】 用户标题', 'model', 'now', '3'),
                ('chat-review-run', '普通对话', 'model', 'now', '2');
             INSERT INTO agent_child_runs
                (id, parent_run_id, parent_session_id, workspace_root, model_id, status, started_at, kind)
             VALUES
                ('review-run', 'run', 'parent', '/tmp', 'model', 'succeeded', 'now', 'review'),
                ('worker-run', 'run', 'parent', '/tmp', 'model', 'succeeded', 'now', 'task');",
        )
        .unwrap();
        let db = DbState(Arc::new(Mutex::new(conn)));
        let app = tauri::test::mock_app();
        app.manage(db.clone());

        let sessions = get_sessions(app.state::<DbState>()).await.unwrap();
        let visible_ids: Vec<_> = sessions.iter().map(|entry| entry.session.id.as_str()).collect();
        assert_eq!(visible_ids, ["task-unregistered", "chat-review-run", "parent"]);

        let page = crate::commands::browse_agent_sessions(
            app.state::<DbState>(), "parent".into(), json!({}),
        ).await.unwrap();
        let references: Vec<_> = page["sessions"].as_array().unwrap().iter()
            .map(|item| item["session_id"].as_str().unwrap()).collect();
        assert_eq!(references, visible_ids[..2]);
        assert!(crate::commands::browse_agent_sessions(
            app.state::<DbState>(), "parent".into(), json!({"session_id":"task-review-run"}),
        ).await.is_err());

        let conn = db.0.lock().unwrap();
        let internal_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM chat_sessions s JOIN agent_child_runs c ON s.id = 'task-' || c.id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(internal_count, 2);
    }
}
