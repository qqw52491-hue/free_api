//! 主循环入口：run_agent_main_loop 包装、工作区锁定与方案审查员故障转移。

use crate::agent::events::EngineEmit;
use super::*;
use crate::agent::change_verification::{
    apply_change_verification_update, change_verification_blocker, ChangeVerification,
};
use crate::agent::checkpoint::{
    load_checkpoint, recovery_decision, save_checkpoint, AgentCheckpoint, AgentPhase,
    RecoveryDecision,
};
use crate::agent::context;
use crate::agent::control::{
    finish_interrupted_run, intervention_channels, stream_interrupt_channels,
    take_pending_interrupt, HumanControl,
};
use crate::agent::dispatcher::{is_finish_instruction, is_write_or_side_effect_tool};
use crate::agent::loop_runner::run_call_llm_and_run_tool_phases;
use crate::agent::mcp::{McpClient, PluginRegistry};
use crate::agent::review_contract::{apply_review_contract_update, ReviewContract};
use crate::agent::run_state::{AgentRunEvent, AgentRunMachine, AgentRunState};
use crate::agent::task_store;
use crate::agent::types::{AgentInstruction, DispatchResult, TodoItem, RUN_INTERRUPTED_ROUTE};
use crate::db::DbState;
use chrono::Utc;
use serde_json::json;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, Duration};
use crate::agent::finish_guard::{
    apply_instruction_state_updates, finish_blockers, finish_blockers_with_diff,
    review_contract_evidence_blockers, should_challenge_finish,
    should_challenge_finish_with_blockers, should_challenge_finish_with_unresolved, DiffContext,
};
use crate::agent::workspace_lock::{acquire_workspace_lock, ChildWorkspaceGuard};

fn reconcile_previous_runs(db: &DbState, session: &str, current: &str) -> Result<(), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE agent_run_traces SET status='cancelled', completed_at=?3, completion_json=json_object('summary','先前运行已退出，任务等待恢复') WHERE session_id=?1 AND id!=?2 AND status IN ('running','waiting_human')",
        rusqlite::params![session, current, chrono::Utc::now().to_rfc3339()],
    ).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn reconciliation_changes_only_old_active_runs_in_same_session() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE agent_run_traces(id TEXT, session_id TEXT, status TEXT, completed_at TEXT, completion_json TEXT);
            INSERT INTO agent_run_traces VALUES ('a','s','running',NULL,NULL),('b','s','running',NULL,NULL),('done','s','succeeded',NULL,NULL),('other','other','running',NULL,NULL);").unwrap();
        let db = DbState(Arc::new(std::sync::Mutex::new(conn)));
        reconcile_previous_runs(&db, "s", "b").unwrap();
        let conn = db.0.lock().unwrap();
        for (id, expected) in [("a", "cancelled"), ("b", "running"), ("done", "succeeded"), ("other", "running")] {
            let status: String = conn.query_row("SELECT status FROM agent_run_traces WHERE id=?1", [id], |row| row.get(0)).unwrap();
            assert_eq!(status, expected);
        }
    }
}

/// 推进后端运行状态，并向前端发送独立于旧进度事件的权威状态快照。
/// 旧的 agent-progress-* 事件保持不变，以便前端逐步迁移。
pub fn advance_run_state<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    run_id: &str,
    machine: &mut AgentRunMachine,
    event: AgentRunEvent,
) -> Result<(), String> {
    let snapshot = machine.transition(event).map_err(|err| err.to_string())?;
    let mut payload = serde_json::to_value(snapshot).map_err(|err| err.to_string())?;
    payload["run_id"] = serde_json::json!(run_id);
    app.emit_agent_run_state(session_id, payload)
        .map_err(|err| err.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn run_agent_main_loop(
    app: AppHandle,
    state: State<'_, DbState>,
    registry_state: State<'_, std::sync::Arc<tokio::sync::Mutex<PluginRegistry>>>,
    model_routing: crate::agent::router::ModelRoutingConfig,
    goal: String,
    auto_pilot: bool,
    session_id: Option<String>,
    log_context: Option<bool>,
    transient_llm_request_retries: Option<u32>,
    attachments: Option<Vec<crate::commands::chat::ParsedAttachmentResult>>,
    plan_mode: Option<String>,
    task_start_mode: Option<crate::agent::conversation::TaskStartMode>,
    waiting_checkpoint_version: Option<i64>,
    desktop_run_id: Option<String>,
) -> Result<(), String> {
    // 尽量早于模型校验（涉及 SQLite 全局锁）建立启动占位，避免锁竞争超过停止轮询窗口。
    let _entry_starting_guard = session_id
        .as_deref()
        .map(crate::agent::control::StartingSessionGuard::enter);
    {
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        model_routing.validate_desktop_start(&conn)?;
    }
    let mut task_start_mode = task_start_mode;
    let (run_id, admitted) = if desktop_run_id.is_some() || waiting_checkpoint_version.is_some() {
        let session = session_id.as_deref().ok_or("需要会话标识以登记本次运行")?;
        let run_id = desktop_run_id.map(|id| {
            uuid::Uuid::parse_str(&id).map(|uuid| uuid.to_string()).map_err(|error| error.to_string())
        }).transpose()?.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let admitted = crate::agent::control::SessionExecutionOwner::acquire(session, &run_id)?;
        if let Some(version) = waiting_checkpoint_version {
            if task_start_mode != Some(crate::agent::conversation::TaskStartMode::Resume) {
                return Err("已保存的人工确认只能用于续跑原任务".into());
            }
            let saved = crate::agent::checkpoint::load_waiting_checkpoint(state.inner(), session, version)?;
            if saved.waiting_for_gate_intervention() {
                task_start_mode = Some(crate::agent::conversation::TaskStartMode::GateReply(version));
            }
        }
        {
            let conn = state.0.lock().map_err(|error| error.to_string())?;
            let used: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_run_traces WHERE id=?1)",
                [&run_id], |row| row.get(0),
            ).map_err(|error| error.to_string())?;
            if used { return Err("该运行标识已使用。".into()); }
        }
        (Some(run_id), Some(admitted))
    } else {
        (None, None)
    };
    Box::pin(run_agent_main_loop_in_workspace(
        app,
        state,
        registry_state,
        model_routing,
        goal,
        auto_pilot,
        session_id,
        log_context,
        transient_llm_request_retries,
        attachments,
        None,
        run_id,
        plan_mode,
        None,
        task_start_mode,
        admitted,
    ))
    .await
}

/// 仅供受宿主校验的后台评测使用；普通会话始终沿用进程当前工作区。
pub(crate) async fn run_agent_main_loop_in_workspace(
    app: AppHandle,
    state: State<'_, DbState>,
    registry_state: State<'_, std::sync::Arc<tokio::sync::Mutex<PluginRegistry>>>,
    model_routing: crate::agent::router::ModelRoutingConfig,
    goal: String,
    auto_pilot: bool,
    session_id: Option<String>,
    log_context: Option<bool>,
    transient_llm_request_retries: Option<u32>,
    attachments: Option<Vec<crate::commands::chat::ParsedAttachmentResult>>,
    workspace_override: Option<std::path::PathBuf>,
    run_id_override: Option<String>,
    plan_mode: Option<String>,
    run_budget: Option<AgentRunBudget>,
    task_start_mode: Option<crate::agent::conversation::TaskStartMode>,
    admitted: Option<crate::agent::control::SessionExecutionOwner>,
) -> Result<(), String> {
    let final_session_id = session_id.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis().to_string())
            .unwrap_or_else(|_| "default".to_string())
    });
    if final_session_id == crate::agent::dot::SESSION {
        return Err("请从左侧 Dot 发送消息。项目操作在独立 Work 中执行。".into());
    }
    // 极早期启动占位：覆盖附件搬迁等前置 I/O，保证刚启动即点停止也不会漏掉取消信号。
    let _starting_guard = crate::agent::control::StartingSessionGuard::enter(&final_session_id);
    let run_id = run_id_override.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let owner = match admitted {
        Some(owner) => owner,
        None => crate::agent::control::SessionExecutionOwner::acquire(&final_session_id, &run_id)?,
    };
    reconcile_previous_runs(state.inner(), &final_session_id, &run_id)?;
    let (goal, attachments) = crate::commands::chat::attachment_storage::adopt_draft_attachments(
        &final_session_id, goal, attachments,
    )?;
    let retries = transient_llm_request_retries
        .unwrap_or(DEFAULT_TRANSIENT_LLM_REQUEST_RETRIES)
        .clamp(1, MAX_TRANSIENT_LLM_REQUEST_RETRIES);
    crate::agent::reviewer_gatekeeper::LLM_REQUEST_ATTEMPTS
        .store(retries, std::sync::atomic::Ordering::Relaxed);

    let run_guard = crate::agent::channel::SessionRunGuard::for_execution(
        &app,
        &final_session_id,
        &run_id,
        &goal,
        retries,
        matches!(task_start_mode, Some(crate::agent::conversation::TaskStartMode::Work { .. })),
    );

    let cleanup_db = DbState(state.0.clone());
    let result = Box::pin(run_agent_main_loop_in_workspace_inner(
        app,
        state,
        registry_state,
        model_routing,
        goal,
        auto_pilot,
        final_session_id,
        log_context,
        retries,
        attachments,
        workspace_override,
        run_id,
        plan_mode,
        run_budget,
        task_start_mode,
        None,
        None,
        None,
    ))
    .await;

    // 其他宿主错误经 ? 提前返回时也必须收停；已走失败出口的再次调用是幂等的。
    if result.is_err() {
        for warning in crate::agent::failure::stop_run_runtime(&cleanup_db, &run_guard.session_id, &run_guard.run_id).await {
            eprintln!("[failure-cleanup] {warning}");
        }
    }
    run_guard.finish(&result, Some(owner));
    result
}

/// 仅使用显式备用重派失败的同一道审查；按 child_run_id 取快照，避免联合会审串题。
pub(crate) async fn try_plan_reviewer_failover(
    app: Option<&AppHandle>, state: &DbState, run_id: &str, session_id: &str,
    workspace_dir: &std::path::Path, checkpoint: &mut AgentCheckpoint,
    interrupt_rx: watch::Receiver<u64>, backup_model: &str,
    _error_kind: &crate::agent::types::ChildErrorKind, failed_run_id: Option<&str>,
) -> Result<Option<String>, String> {
    if backup_model.trim().is_empty() { return Ok(None); }
    let Some(failed_id) = failed_run_id else { return Ok(None) };
    let mut dispatch = checkpoint.reviewer_dispatches.get(failed_id).cloned()
        .ok_or_else(|| format!("审查 {failed_id} 缺少原始派发快照，不能猜测或借用别人的审查题目"))?;
    if dispatch.params["host_role_model_locked"] == true {
        return Ok(None);
    }
    if let Some(role) = dispatch.params["role"].as_str() {
        if crate::agent::tools::role_manager::resolve_enabled_card(state, role)?
            .as_ref().and_then(|card| card.locked_model()).is_some() {
            return Ok(None);
        }
    }
    let selected = {
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        crate::agent::router::configured_reviewer_backup(&conn, &dispatch.model, backup_model)?
    };
    let Some((model, _)) = selected else { return Ok(None) };
    crate::agent::review_control::ensure_allowed(state, session_id, &model)?;
    dispatch.model = model;
    if let Some(obj) = dispatch.params.as_object_mut() {
        obj.insert("model".into(), json!(dispatch.model));
        obj.insert("model_selection".into(), json!({"model_id": dispatch.model, "source": "reviewer_backup"}));
    }
    // 继承 task_id/attempt/batch，spawn 内认养已经存在的更晚 attempt，崩溃重投不重复派发。
    let new_id = dispatch.spawn(app.cloned(), state, run_id, session_id, workspace_dir,
        interrupt_rx, Some(failed_id)).await?;
    checkpoint.plan_reviewer_failover_count += 1;
    if dispatch.purpose.as_deref() == Some("plan_review") {
        checkpoint.set_plan_reviewer_dispatch_snapshot(&dispatch);
    }
    checkpoint.reviewer_dispatches.insert(new_id.clone(), dispatch);
    Ok(Some(new_id))
}
