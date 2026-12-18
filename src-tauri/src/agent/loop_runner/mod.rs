//! RunTool 阶段执行器：工具派发、子 Agent 调度与人工介入处理。
//! 既有外部引用路径 crate::agent::loop_runner::* 通过下方 re-export 全部维持不变。

use crate::agent::events::EngineEmit;
use crate::agent::checkpoint::{save_checkpoint, AgentCheckpoint};
use crate::agent::child_reviewer::result_as_dispatch_output;
use crate::agent::context::resource_scope::ResourceOperation;
use crate::agent::control::{take_pending_interrupt, HumanControl};
use crate::agent::dispatcher::{
    emit_tool_event, is_finish_instruction, is_write_or_side_effect_tool, run_agent_step,
};
use crate::agent::mcp::PluginRegistry;
use crate::agent::run_state::{AgentRunEvent, AgentRunMachine};
use crate::agent::types::{AgentInstruction, DispatchResult, RUN_INTERRUPTED_ROUTE};
use crate::agent::utils::call_llm;
use crate::db::DbState;
use crate::llm::ModelConfig;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, watch};

pub(crate) const REPEATED_FAILURE_BLOCKED_ROUTE: &str = "repeated_deterministic_failure";

#[derive(Debug, Clone)]
pub struct StepExecutionOutcome {
    pub instruction: AgentInstruction,
    pub result: DispatchResult,
    pub token_usage: Option<crate::agent::types::TokenUsage>,
    pub thinking_duration_ms: u64,
    pub tool_duration_ms: u64,
    /// 本步模型推理全文（reasoning stream）。只进复盘轨迹与落库，不回灌模型上下文。
    pub thinking_text: String,
}

/// 执行一个可恢复步骤的 CallLlm 与 RunTool 阶段。
///
/// 该 handler 封装模型规划、工具派发、人工等待、重试和救援；每个外部副作用
pub use crate::agent::call_llm_phase::run_call_llm_and_run_tool_phases;
pub(crate) use crate::agent::plan_gate::{
    check_pre_write_gatekeeper, extract_plan_decision, parse_plan_approval_decision,
    strip_plan_decision_marker,
};

/// 仅提示近期门禁事实，不以步骤间隔推断是否已经采取有效行动。
pub(crate) fn ask_human_recent_gate_notice(
    checkpoint: &mut AgentCheckpoint,
    step_id: usize,
) -> Option<String> {
    if checkpoint.gate_human_escape_directed {
        checkpoint.gate_human_escape_directed = false;
        return None;
    }
    let blocked_step = checkpoint.recent_gate_block_step?;
    if step_id.saturating_sub(blocked_step as usize) > 1 {
        checkpoint.recent_gate_block_step = None;
        return None;
    }
    checkpoint.recent_gate_block_step = None;
    Some(
        "【近期门禁提示】本步或上一步记录过门禁拒绝。建议向用户说明具体阻塞与已尝试动作；人工求助仍正常执行，不要求先凑一步工具调用。".to_string(),
    )
}

/// 只记录观察，返回类型不携带拒绝动作；当前工具的安全校验在后续执行路径进行。
fn record_dispatch_advice(
    context: &mut crate::agent::context::SandwichContext,
    instruction: &AgentInstruction,
    workspace_dir: &Path,
) {
    if let Some(notice) = context.repeated_failure_notice(
        &instruction.get_tool(), &instruction.get_action(), &instruction.get_params(),
    ) {
        context.add_host_feedback(&notice);
    }
    if let Some(notice) = context.check_repeat_read_dispatch(instruction, workspace_dir) {
        context.add_host_feedback(&notice);
    }
}

/// submit_plan 编排已拆至 crate::agent::plan_submit::handle_submit_plan（此处仅 re-export）。
use crate::agent::plan_submit::handle_submit_plan;

mod dispatch_ask_human;
mod dispatch_child_reviewer;
mod dispatch_child_worker;
mod dispatch_child_task;
mod dispatch_child_writer;
mod dispatch_jobs;
mod dispatch_local;
mod dispatch_resume_child;
mod dispatch_view_image;
mod dispatch_watch;

/// 派发臂共享上下文：run_tool_phase 的入参打包，供各 dispatch_* 子模块使用。
pub(super) struct DispatchCtx<'a> {
    pub app: &'a AppHandle,
    pub state: &'a State<'a, DbState>,
    pub registry_state: &'a State<'a, std::sync::Arc<tokio::sync::Mutex<PluginRegistry>>>,
    pub model_routing: &'a crate::agent::router::ModelRoutingConfig,
    pub parent_run_id: &'a str,
    pub workspace_dir: &'a Path,
    pub final_session_id: &'a String,
    pub step_id: usize,
    pub tool_started_at: Instant,
    pub context: &'a mut crate::agent::context::SandwichContext,
    pub checkpoint: &'a mut AgentCheckpoint,
    pub run_machine: &'a mut AgentRunMachine,
    pub rx: &'a mut mpsc::Receiver<HumanControl>,
    pub interrupt_rx: &'a mut watch::Receiver<u64>,
}

/// 派发臂结果：Early = 分支内已自行发射工具事件，主流程直接透传；
/// Done = 常规结果，由 run_tool_phase 尾部统一发射工具事件。
pub(super) enum ArmOutcome {
    Early(DispatchResult),
    Done(DispatchResult),
}

pub(super) fn current_model_result(context: &crate::agent::context::SandwichContext) -> DispatchResult {
    DispatchResult {
        view: None,
        success: true,
        stdout: crate::llm::current_model_receipt(
            context.last_execution_model.as_deref(), context.last_execution_model_name.as_deref(),
        ),
        stderr: String::new(),
        route: "runtime:current_model".into(),
    }
}

pub(super) fn request_metadata_result(tool: &str, context: &crate::agent::context::SandwichContext) -> Option<DispatchResult> {
    match tool.to_ascii_lowercase().as_str() {
        "current_model" => Some(current_model_result(context)),
        "context_usage" => Some(DispatchResult {
            view: None,
            success: true,
            stdout: json!(context.last_request_usage).to_string(),
            stderr: String::new(),
            route: "runtime:context_usage".into(),
        }),
        _ => None,
    }
}

/// 执行持久化状态机的 RunTool 阶段。
///
/// 调用前为未知或可能有副作用的操作创建 pending checkpoint；人工等待也以
/// WaitUser 阶段保存。所有旧进度事件仍由该处理器原样发送。
pub async fn run_tool_phase(
    app: &AppHandle,
    state: &State<'_, DbState>,
    registry_state: &State<'_, std::sync::Arc<tokio::sync::Mutex<PluginRegistry>>>,
    model_routing: &crate::agent::router::ModelRoutingConfig,
    parent_run_id: &str,
    workspace_dir: &Path,
    final_session_id: &String,
    step_id: usize,
    inst: &AgentInstruction,
    context: &mut crate::agent::context::SandwichContext,
    checkpoint: &mut AgentCheckpoint,
    run_machine: &mut AgentRunMachine,
    rx: &mut mpsc::Receiver<HumanControl>,
    interrupt_rx: &mut watch::Receiver<u64>,
) -> Result<DispatchResult, String> {
    // 顶层动作误写为工具调用的兼容解包：{"tool":"submit_plan","command":{...}}
    // 实测跨场复犯的格式摩擦，就地归一为独立动作（语义等价），免打回重学。
    let normalized_inst;
    let inst = match inst.unwrap_standalone_tool_alias() {
        Some(n) => {
            normalized_inst = n;
            &normalized_inst
        }
        None => inst,
    };
    let instruction_tool = inst.get_tool();
    let instruction_action = inst.get_action();
    crate::agent::control::mark_stage(
        final_session_id,
        &format!("dispatch:{}:{}", instruction_tool, instruction_action),
    );
    // submit_plan 优先裁决：它是探索期的合法收敛出口，独立于探索预算门禁与工具派发链。
    // 与工具调用混发属协议误用（提交语义含糊），直接拒绝让模型单独重提。
    let submit_plan_request = inst.submit_plan.clone();

    // 明确失败动作先于业务门禁和任何工具副作用；混发的工具及状态更新均不执行。
    if let Some(request) = &inst.fail_task {
        let result = crate::agent::failure::failure_action_result(request);
        if result.route == "task:failed" {
            checkpoint.pending_task_failure = Some(request.reason.trim().to_string());
        }
        emit_tool_event(app, final_session_id, parent_run_id, step_id, inst, "failed",
            Some(result.route.clone()), Some(false), &result.stderr, Some(0), None);
        return Ok(result);
    }

    // 参数错误不进入审查/冷却/读取台账：预检只读，不修改 checkpoint。
    if !is_finish_instruction(inst) && inst.prepare_finish.is_none() && inst.fail_task.is_none() {
        if let Some(program)=crate::agent::child_reviewer::main_executor::load(state.inner(),parent_run_id)? {
            app.emit_agent_progress(
                &final_session_id,
                json!({"run_id": parent_run_id, "type": "step_start", "step_id": step_id, "description": &inst.description}),
            ).map_err(|e| e.to_string())?;
            if let Some(result) = request_metadata_result(&instruction_tool, context) {
                return Ok(result);
            }
            if crate::agent::child_reviewer::main_executor::needs_mcp_operation_checkpoint(inst) {
                use crate::agent::checkpoint::{PendingToolCall, RecoveryPolicy};
                checkpoint.prepare_tool(inst.clone(), context);
                checkpoint.pending = Some(PendingToolCall::new(inst.clone(), RecoveryPolicy::HumanReview));
                save_checkpoint(state.inner(), checkpoint)?;
            }
            let pending = crate::agent::tools::view_image::PendingImageQueue::default();
            let result = crate::agent::child_reviewer::main_executor::tool(
                &pending, state.inner(), parent_run_id, &program, inst, registry_state.inner(), interrupt_rx,
            ).await;
            crate::agent::tools::view_image::transfer_pending_images(&pending, &mut context.pending_view_images)?;
            return Ok(result);
        }
    }
    if let Some(result) = crate::agent::tools::input_validation::instruction_rejection_for_run(
        state.inner(), inst, final_session_id, &context.history_task_id, step_id,
    ) {
        emit_tool_event(app, final_session_id, parent_run_id, step_id, inst, "failed",
            Some(result.route.clone()), Some(false), &result.stderr, Some(0), None);
        return Ok(result);
    }

    if let Some(report) = &inst.side_effect_report {
        match checkpoint.apply_side_effect_report(state.inner(), context, report) {
            Ok(true) => save_checkpoint(state.inner(), checkpoint)?,
            Ok(false) => {}
            Err(message) => context.add_host_feedback(&format!("副作用补报未登记：{message}")),
        }
    }

    if let Some(decision) = &inst.human_reply_decision {
        if let Err(error) = checkpoint.apply_human_reply_decision(state.inner(), context, decision) {
            return Ok(DispatchResult { view: None, success: false, stdout: String::new(), stderr: error, route: "human_reply:invalid_source".into() });
        }
        save_checkpoint(state.inner(), checkpoint)?;
        if !inst.has_executable_entry() {
            return Ok(DispatchResult { view: None, success: true, stdout: "已记录主模型对本次人类回复的判断。".into(), stderr: String::new(), route: "human_reply:resolved".into() });
        }
    }

    crate::agent::agent_mailbox::deliver_main(state.inner(),&crate::agent::agent_mailbox::Actor::new(parent_run_id,final_session_id),context,checkpoint)?;
    let entry=inst.get_tool();
    if !entry.is_empty() && inst.commands.is_empty() && inst.parallel.is_none() && inst.plan_tree.is_none() && !matches!(entry.as_str(),"parallel"|"sequential"|"pipeline"|"finish") {
        if !crate::agent::plan_gate::is_automatic_plan_wait(checkpoint, state.inner(), inst) {
            if let Err(error)=crate::agent::execution::runtime::authorize_call(state.inner(),parent_run_id,&entry,&inst.get_action(),&inst.get_params()) {
                return Ok(crate::agent::tools::input_validation::rejection(error));
            }
        }
    }
    record_dispatch_advice(context, inst, workspace_dir);

    app.emit_agent_log(
        &final_session_id,
        format!("▶ 步骤 {}: {}", step_id + 1, inst.description),
    )
    .map_err(|e| e.to_string())?;
    app.emit_agent_progress(
        &final_session_id,
        json!({
            "run_id": parent_run_id,
            "type": "step_start",
            "step_id": step_id,
            "description": &inst.description
        }),
    )
    .map_err(|e| e.to_string())?;
    let tool_started_at = Instant::now();
    emit_tool_event(
        app,
        final_session_id,
        parent_run_id,
        step_id,
        inst,
        "started",
        None,
        None,
        "",
        None,
        None,
    );

    let request_review = instruction_tool.eq_ignore_ascii_case("request_plan_review")
        && submit_plan_request.is_none();
    if request_review || submit_plan_request.is_some() {
        let params = inst.get_params();
        let question = request_review.then(|| params.get("question").and_then(|q| q.as_str()).unwrap_or(""));
        let submission = submit_plan_request.or_else(|| checkpoint.submitted_plan.clone());
        let result = if !request_review && inst.has_executable_entry() {
            DispatchResult { view: None,
                success: false,
                stdout: String::new(),
                stderr: "【⚠️ submit_plan 协议误用】方案提交是独立的状态转换动作，必须与工具调用分步提交。\n请单独输出 {\"submit_plan\": {...}}，不要附带 tool/action/params。".to_string(),
                route: "plan_liveness:submit_plan_mixed".to_string(),
            }
        } else if let Some(submission) = submission {
            handle_submit_plan(
                app,
                state.inner(),
                model_routing,
                parent_run_id,
                workspace_dir,
                final_session_id,
                step_id,
                &submission,
                question,
                context,
                checkpoint,
                interrupt_rx.clone(),
            )
            .await
        } else {
            DispatchResult { view: None, success: false, stdout: String::new(),
                stderr: "尚未登记方案，本次未派审。请先用 submit_plan 保存方案；只需核实具体问题可用 child_reviewer 的 ad_hoc。".into(),
                route: "plan:no_saved_plan".into() }
        };
        let mut result = result;
        // 只有本步确实落账了方案才启动自动审批；参数拒绝不触发。
        if checkpoint.plan_mode == crate::agent::checkpoint::PlanExecutionMode::PlanApproval
            && checkpoint.submitted_plan_step == Some(step_id)
            && checkpoint.submitted_plan.is_some()
            && (result.success || result.route == "submit_plan:dispatch_failed")
        {
            checkpoint.auto_plan_approval_pending = true;
            save_checkpoint(state.inner(), checkpoint)?;
        }
        if let Some(notice) = inst.ignored_mixed_entry_notice() {
            if result.success {
                result.stdout.push_str(&notice);
            } else {
                result.stderr.push_str(&notice);
            }
        }
        crate::agent::telemetry::record_gate_fire(
            state.inner(),
            &crate::agent::telemetry::GateFireRecord {
                run_id: parent_run_id,
                session_id: final_session_id,
                step_id: step_id as i64,
                gate: "plan_liveness",
                route: &result.route,
            },
        );
        emit_tool_event(
            app,
            final_session_id,
            parent_run_id,
            step_id,
            inst,
            if result.success { "completed" } else { "failed" },
            Some(result.route.clone()),
            Some(result.success),
            if result.success { &result.stdout } else { &result.stderr },
            Some(tool_started_at.elapsed().as_millis()),
            None,
        );
        return Ok(result);
    }

    // request_retriage 早路由：重新分流复核是独立的状态判断动作，必须与工具调用分步提交。
    // 宿主只裁决协议形状与配额，把证据包交给 supervisor 档模型复核，判决落地见
    // retriage::apply_retriage_revision（窄化/拆分/重规划/升维，绝不放宽任何门禁）。
    if let Some(request) = inst.request_retriage.clone() {
        let result = if inst.has_executable_entry() {
            DispatchResult { view: None,
                success: false,
                stdout: String::new(),
                stderr: "【⚠️ request_retriage 协议误用】重新分流申请是独立的状态判断动作，必须与工具调用分步提交。\n请单独输出 {\"request_retriage\": {\"reason\": \"...\", \"unresolved_questions\": [...]}}，不要附带 tool/action/params。".to_string(),
                route: "plan_liveness:retriage_mixed".to_string(),
            }
        } else if request.reason.trim().is_empty() {
            DispatchResult { view: None,
                success: false,
                stdout: String::new(),
                stderr: "【⚠️ request_retriage 已拒绝】必须填写 reason：发现了什么证据让原分流判决可能失效。".to_string(),
                route: "plan_liveness:retriage_rejected".to_string(),
            }
        } else if crate::agent::retriage::retriage_limit().is_some_and(|limit| checkpoint.retriage_used >= limit) {
            DispatchResult { view: None,
                success: false,
                stdout: String::new(),
                stderr: format!(
                    "【⚠️ request_retriage 已拒绝】本轮分流复核配额已用尽（{} 次）。请基于现有证据继续：证据成熟则 submit_plan，方向存疑则先收敛取证范围。",
                    checkpoint.retriage_used
                ),
                route: "plan_liveness:retriage_rejected".to_string(),
            }
        } else {
            let revision = crate::agent::retriage::run_retriage(
                app,
                state.inner(),
                model_routing,
                checkpoint,
                &context.user_goal,
                "agent_request",
                &request.reason,
                &request.unresolved_questions,
                final_session_id,
                interrupt_rx.clone(),
            )
            .await;
            let decision = revision.decision.clone();
            let feedback =
                crate::agent::retriage::apply_retriage_revision(context, checkpoint, &revision);
            let _ = app.emit_agent_log(
                &final_session_id,
                format!("🧭 分流复核: {} — {}", decision, revision.reason),
            );
            DispatchResult { view: None,
                success: true,
                stdout: feedback,
                stderr: String::new(),
                route: format!("retriage:{}", decision),
            }
        };
        crate::agent::telemetry::record_gate_fire(
            state.inner(),
            &crate::agent::telemetry::GateFireRecord {
                run_id: parent_run_id,
                session_id: final_session_id,
                step_id: step_id as i64,
                gate: "retriage",
                route: &result.route,
            },
        );
        emit_tool_event(
            app,
            final_session_id,
            parent_run_id,
            step_id,
            inst,
            if result.success { "completed" } else { "failed" },
            Some(result.route.clone()),
            Some(result.success),
            if result.success { &result.stdout } else { &result.stderr },
            Some(tool_started_at.elapsed().as_millis()),
            None,
        );
        return Ok(result);
    }

    // prepare_finish 早路由：它只是标记——真正的门禁评估在 main_loop 终态段执行
    // （那里才有 open_todos/义务验证/宿主验证/终审的完整上下文）。成功路径不在此处
    // emit 完成事件，避免与 main_loop 的权威收据事件重复。
    if inst.prepare_finish.is_some() {
        let result = if inst.has_executable_entry() {
            DispatchResult { view: None,
                success: false,
                stdout: String::new(),
                stderr: "【⚠️ prepare_finish 协议误用】终态预检是独立的评估动作，必须与工具调用分步提交。\n请单独输出 {\"prepare_finish\": {\"summary\": \"...\"}}，不要附带 tool/action/params。".to_string(),
                route: "finalization:prepare_mixed".to_string(),
            }
        } else {
            DispatchResult { view: None,
                success: true,
                stdout: inst
                    .prepare_finish
                    .as_ref()
                    .and_then(|req| req.summary.clone().or_else(|| req.details.clone()))
                    .unwrap_or_else(|| "终态预检".to_string()),
                stderr: String::new(),
                route: "prepare_finish".to_string(),
            }
        };
        crate::agent::telemetry::record_gate_fire(
            state.inner(),
            &crate::agent::telemetry::GateFireRecord {
                run_id: parent_run_id,
                session_id: final_session_id,
                step_id: step_id as i64,
                gate: "finalization",
                route: &result.route,
            },
        );
        if !result.success {
            emit_tool_event(
                app,
                final_session_id,
                parent_run_id,
                step_id,
                inst,
                "failed",
                Some(result.route.clone()),
                Some(false),
                &result.stderr,
                Some(tool_started_at.elapsed().as_millis()),
                None,
            );
        }
        return Ok(result);
    }

    // --- B1. 协议终态：finish 不创建 pending、不派发工具，由主循环在终态自检裁决后统一收敛状态与发送事件。 ---
    if is_finish_instruction(inst) {
        let result = DispatchResult { view: None,
            stdout: crate::agent::finalization::finish_output(inst),
            stderr: String::new(),
            success: true,
            route: "finish".to_string(),
        };
        // 不在此处盲目广播 "succeeded"，交由 main_loop 的 finish guard 判定是否为 finish_challenged 统一发射事件
        return Ok(result);
    }

    if let Some(notice) = context.batch_dispatch_notice(inst.has_dispatches()) {
        context.add_host_feedback(&notice);
    }

    // --- B1.8 前置方案门禁拦截：未获得方案审批前，禁止直接调用破坏性修改工具或派发写入类子 Agent ---
    let is_write_tool = is_write_or_side_effect_tool(inst)
        || inst.get_tool().eq_ignore_ascii_case("child_writer")
        || inst.get_action().eq_ignore_ascii_case("child_writer");

    if is_write_tool {
        // 入口复杂度是建议。显式流程、已派审查、破坏性动作与旧任务兜底单独处理。
        let floor_reason =
            crate::agent::triage::write_floor_violation(inst, context, final_session_id);
        let plan_needed = crate::agent::plan_gate::pre_write_plan_required(
            checkpoint, context, inst, final_session_id, workspace_dir,
        );
        // 记录机械信号；多文件只作提醒，不派审。
        if let Some(reason) = floor_reason.filter(|_| plan_needed) {
            if checkpoint
                .triage_verdict
                .as_ref()
                .is_some_and(|v| !v.is_complex_route())
            {
                crate::agent::telemetry::record_gate_fire(
                    state.inner(),
                    &crate::agent::telemetry::GateFireRecord {
                        run_id: parent_run_id,
                        session_id: &final_session_id,
                        step_id: step_id as i64,
                        gate: "triage",
                        route: &format!("triage_escalated:{}", reason),
                    },
                );
            }
        }
        // 普通委派子任务：上级方案未通过时暂停真实写入（调查不受限，通过后不再限制）。
        // 继续向下派发子任务不在这里拦，孙任务写入时会自行核对同一条委派链。
        let delegated_rejection = crate::agent::plan_gate::delegated_instruction_interception(
            state.inner(), final_session_id, inst,
        );
        let rejection = if delegated_rejection.is_some() {
            delegated_rejection
        } else if let Some(blocked) = crate::agent::plan_gate::command_policy_without_discussion(
            checkpoint, context, inst,
        ) {
            Some(blocked)
        } else if plan_needed {
            let previous = checkpoint.policy_decision_summary.clone();
            let decision = check_pre_write_gatekeeper(
                checkpoint, context, state.inner(), parent_run_id, step_id, false,
            );
            if decision.is_none() && previous != checkpoint.policy_decision_summary {
                if let Some(note) = &checkpoint.policy_decision_summary {
                    context.add_host_feedback(note);
                }
            }
            decision
        } else {
            None
        };
        if let Some(rejection) = rejection {
            crate::agent::telemetry::record_gate_fire(
                state.inner(),
                &crate::agent::telemetry::GateFireRecord {
                    run_id: parent_run_id,
                    session_id: &final_session_id,
                    step_id: step_id as i64,
                    gate: "pre_write",
                    route: &rejection.route,
                },
            );
            emit_tool_event(
                app,
                final_session_id,
                parent_run_id,
                step_id,
                inst,
                "failed",
                Some(rejection.route.clone()),
                Some(false),
                &rejection.stderr,
                Some(tool_started_at.elapsed().as_millis()),
                None,
            );
            return Ok(rejection);
        }
        if !plan_needed && context.side_effects.len() == context.inherited_side_effects_count {
            let route = checkpoint
                .triage_verdict
                .as_ref()
                .map(|v| if v.fallback.is_some() { "fallback_session_tmp" } else { v.route.as_str() })
                .unwrap_or("mechanical_fallback");
            let _ = app.emit_agent_log(
                &final_session_id,
                format!("🧭 本次写入不触发方案门：适用路径={}；后续操作仍逐步判定", route),
            );
        }
    }

    // --- B2. 受限 child reviewer：异步派发，不阻塞主循环。结果在后续 step 中由 main_loop 的 poll_completed_child_runs 注入。 ---
    let mut ctx = DispatchCtx {
        app,
        state,
        registry_state,
        model_routing,
        parent_run_id,
        workspace_dir,
        final_session_id,
        step_id,
        tool_started_at,
        context,
        checkpoint,
        run_machine,
        rx,
        interrupt_rx,
    };

    let dispatch_result = if let Some(result) = request_metadata_result(&instruction_tool, ctx.context) {
        result
    } else if instruction_tool.eq_ignore_ascii_case("request_stage_review") {
        Box::pin(crate::agent::stage_review::request(&mut ctx, inst)).await?
    } else if inst.get_tool().eq_ignore_ascii_case("child_task")
        || inst.get_action().eq_ignore_ascii_case("child_task")
    {
        dispatch_child_task::dispatch_child_task(&mut ctx, inst).await?
    } else if inst.get_tool().eq_ignore_ascii_case("child_reviewer") {
        match dispatch_child_reviewer::dispatch_child_reviewer(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("watch_start")
        || inst.get_action().eq_ignore_ascii_case("watch_start")
    {
        match dispatch_watch::dispatch_watch_start(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("watch_stop")
        || inst.get_action().eq_ignore_ascii_case("watch_stop")
    {
        match dispatch_watch::dispatch_watch_stop(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("child_writer")
        || inst.get_action().eq_ignore_ascii_case("child_writer")
    {
        match dispatch_child_writer::dispatch_child_writer(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("child_worker")
        || inst.get_action().eq_ignore_ascii_case("child_worker")
    {
        match dispatch_child_worker::dispatch_child_worker(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("wait_jobs")
        || inst.get_tool().eq_ignore_ascii_case("wait_job")
        || inst.get_action().eq_ignore_ascii_case("wait_jobs")
    {
        match dispatch_jobs::dispatch_wait_jobs(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("job_cancel")
        || inst.get_action().eq_ignore_ascii_case("job_cancel")
    {
        match dispatch_jobs::dispatch_job_cancel(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("resume_child")
        || inst.get_action().eq_ignore_ascii_case("resume_child")
    {
        match dispatch_resume_child::dispatch_resume_child(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("view_image")
        || inst.get_action().eq_ignore_ascii_case("view_image")
    {
        match dispatch_view_image::dispatch_view_image(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else if inst.get_tool().eq_ignore_ascii_case("ask_human") || inst.get_action().eq_ignore_ascii_case("ask") {
        match dispatch_ask_human::dispatch_ask_human(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    } else {
        match dispatch_local::dispatch_local_tool(&mut ctx, inst).await? {
            ArmOutcome::Early(r) => return Ok(r),
            ArmOutcome::Done(r) => r,
        }
    };

    let event_type = if dispatch_result.success {
        "succeeded"
    } else {
        "failed"
    };
    let result_text = if !dispatch_result.stdout.is_empty() {
        dispatch_result.stdout.as_str()
    } else {
        dispatch_result.stderr.as_str()
    };
    emit_tool_event(
        app,
        final_session_id,
        parent_run_id,
        step_id,
        inst,
        event_type,
        Some(dispatch_result.route.clone()),
        Some(dispatch_result.success),
        result_text,
        Some(tool_started_at.elapsed().as_millis()),
        dispatch_result.view.as_ref(),
    );

    Ok(dispatch_result)
}


#[cfg(test)]
mod flexibility_tests;
