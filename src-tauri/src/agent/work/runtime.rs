use super::{
    admission::{self, Launch, Settings},
    *,
};
use crate::agent::{
    channel,
    control::HumanControl,
    conversation::{ConversationCursor, TaskStartMode},
    main_loop::run_agent_main_loop_in_workspace,
    mcp::PluginRegistry,
    workspace_lock::{self, WorkspaceRunGuard},
};
use std::{path::Path, sync::Arc};
use tauri::{AppHandle, Manager};
use tokio::sync::{mpsc, Mutex};

/// No join handle on the foreground task, no child run or wait_jobs record.
/// The new session owns its own cancellation channel, review and checkpoint.
pub(super) fn spawn(app: AppHandle, launch: Launch) {
    let Launch {
        session,
        run,
        goal,
        mut settings,
        resume,
        owner,
        starting,
    } = launch;
    // Reconstruct on resume from the original receipt, never the current menu.
    settings.routing.triage_effort_session = settings
        .handoff
        .as_ref()
        .and_then(|brief| brief.work_model.as_ref())
        .map(|_| session.clone());
    channel::notify_session_event(&session, "created");
    tauri::async_runtime::spawn(async move {
        let _starting = starting;
        let db = app.state::<DbState>();
        let registry = app.state::<Arc<Mutex<PluginRegistry>>>();
        let outcome = Box::pin(run_agent_main_loop_in_workspace(
            app.clone(),
            app.state::<DbState>(),
            registry,
            settings.routing,
            goal,
            settings.auto_pilot,
            Some(session.clone()),
            None,
            Some(settings.retries),
            None,
            None,
            Some(run.clone()),
            Some(settings.plan_mode.as_str().to_string()),
            None,
            Some(TaskStartMode::Work { resume }),
            Some(owner),
        ))
        .await;
        // Setup can fail before the normal SessionRunGuard exists. Never
        // override a terminal decision that the main loop already committed.
        if let Err(error) = outcome {
            match fail_unfinished(db.inner(), &session, &run, &error) {
                Ok(true) => {
                    if let Err(e) = crate::agent::inbox::on_exit(db.inner(), &session, &run) {
                        eprintln!("[work] 保留待收消息失败 {e}");
                    }
                    channel::notify_session_event(&session, "failed");
                    super::wake::on_idle(db.inner(), &session);
                }
                Ok(false) => {}
                Err(e) => eprintln!("[work] 保存启动失败状态出错 {run} {e}"),
            }
        }
    });
}

pub(super) fn fail_unfinished(
    db: &DbState,
    session: &str,
    run: &str,
    error: &str,
) -> Result<bool, String> {
    let conn = db.writer()?;
    conn.execute(
        "UPDATE agent_run_traces SET status='failed', updated_at=?3, completed_at=?3,
        completion_json=json_object('reason',?4)
        WHERE session_id=?1 AND id=?2 AND status IN ('queued','running')",
        params![session, run, chrono::Utc::now().to_rfc3339(), error],
    )
    .map(|count| count == 1)
    .map_err(|e| e.to_string())
}

pub(crate) struct Opening {
    pub task_id: String,
    pub cursor: ConversationCursor,
    pub owner: Option<String>,
}

pub(crate) fn opening_message(db: &DbState, session: &str, run: &str) -> Result<Opening, String> {
    let conn = db.reader()?;
    conn.query_row(
        "SELECT w.id,m.id,m.created_at,w.owner_session_id FROM agent_run_traces t
         JOIN agent_works w ON w.session_id=t.session_id AND w.run_id=t.id
         JOIN chat_messages m ON m.session_id=t.session_id AND m.id=t.goal_message_id AND m.role='user'
         WHERE t.session_id=?1 AND t.id=?2",
        params![session, run],
        |r| Ok(Opening {
            task_id: r.get(0)?,
            cursor: ConversationCursor { id: r.get(1)?, created_at: r.get(2)? },
            owner: r.get(3)?,
        }),
    ).map_err(|e|format!("Work 开场消息不可用。{e}"))
}

pub(crate) async fn enter_workspace(
    db: &DbState,
    path: &Path,
    session: &str,
    run: &str,
    goal: &str,
    rx: &mut mpsc::Receiver<HumanControl>,
) -> Result<Option<WorkspaceRunGuard>, String> {
    control::mark_stage(session, "work:queued");
    channel::notify_session_event(session, "work_queued");
    let guard = tokio::select! {
        biased;
        _ = rx.recv() => {
            // No model, tool, or task checkpoint was touched. In particular
            // preserve a cancelled resume's earlier checkpoint for another try.
            control::release_run_channels(session,run,false).await;
            control::clear_stage(session);
            crate::agent::run_trace::upsert_snapshot(db,run,session,goal,"cancelled",&[],
                Some(&json!({"summary":"后台任务已在进入工作区前停止。"})))?;
            return Ok(None);
        }
        guard = workspace_lock::acquire_work_lock(path,session,run,goal) => guard?,
    };
    {
        let conn = db.writer()?;
        admission::verify_project(&conn, session, run)?;
        let raw: String = conn
            .query_row(
                "SELECT settings_json FROM agent_works WHERE session_id=?1 AND run_id=?2",
                params![session, run],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let mut settings: Settings = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        settings.validate(&conn)?;
        let changed = conn
            .execute(
                "UPDATE agent_run_traces SET status='running',updated_at=?3
            WHERE session_id=?1 AND id=?2 AND status='queued'",
                params![session, run, chrono::Utc::now().to_rfc3339()],
            )
            .map_err(|e| e.to_string())?;
        if changed != 1 {
            return Err("Work 排队记录已变化，未执行。".into());
        }
    }
    control::mark_stage(session, "work:starting");
    channel::notify_session_event(session, "work_started");
    Ok(Some(guard))
}
