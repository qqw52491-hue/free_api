//! 通用本地工具臂：spawn_blocking 执行、可中断等待与结果观测注入。

use crate::agent::events::EngineEmit;
use crate::agent::checkpoint::{save_checkpoint, AgentCheckpoint};
use crate::agent::child_reviewer::result_as_dispatch_output;
use crate::agent::context::resource_scope::ResourceOperation;
use crate::agent::control::{take_pending_interrupt, HumanControl};
use crate::agent::dispatcher::{
    emit_tool_event, is_finish_instruction, is_write_or_side_effect_tool, run_agent_step_internal,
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

use super::*;


pub(super) async fn dispatch_local_tool(
    ctx: &mut DispatchCtx<'_>,
    inst: &AgentInstruction,
) -> Result<ArmOutcome, String> {
    // 用户可能在 LLM 请求等待期间更新目录授权，执行前刷新作用域而不改审查状态。
    crate::agent::workspace_access::sync_context(ctx.final_session_id, ctx.workspace_dir, ctx.context);
    {
        let conn = ctx.state.0.lock().map_err(|e| e.to_string())?;
        crate::agent::reviewer_gatekeeper::merge_task_baselines_on(&conn, ctx.checkpoint)?;
    }
    Ok(ArmOutcome::Done({
        let is_write_tool = is_write_or_side_effect_tool(inst);

        // 敏感访问门：命令连数据库或把凭证/密钥文件内容读进上下文——暂不执行，告诉模型“这条路不走”，
        // 确需执行则用 ask_human 问主人（复用 git 破坏命令的“指纹核销”确认链路：原样引用命令 + 明确同意→重发放行）。
        // 只覆盖顶层 local_shell（parallel 分支不经过此处）。
        if inst.get_tool() == "local_shell" {
            if let Some(cmd_str) = crate::agent::dispatcher::extract_shell_command_string(inst) {
                if let Some(reason) = crate::agent::dispatcher::sensitive_shell_access_review(&cmd_str) {
                    let fp = crate::agent::dispatcher::git_cmd_fingerprint(&cmd_str);
                    let params = inst.get_params();
                    let cwd = params.get("cwd").and_then(|v| v.as_str()).map(PathBuf::from).unwrap_or_else(|| ctx.workspace_dir.to_path_buf());
                    let cwd = if cwd.is_absolute() { cwd } else { ctx.workspace_dir.join(cwd) };
                    let scope = crate::agent::dispatcher::git_operation_scope(&cmd_str, &cwd)
                        .unwrap_or_else(|_| format!("cwd:{}", cwd.to_string_lossy()));
                    if ctx.checkpoint.git_destructive_approved_scopes.get(&fp) != Some(&scope) {
                        ctx.checkpoint.git_destructive_approved_scopes.remove(&fp);
                        ctx.checkpoint.git_destructive_scopes.insert(fp.clone(), scope);
                        ctx.checkpoint.block_git_destructive(&fp);
                        save_checkpoint(ctx.state.inner(), ctx.checkpoint)
                            .map_err(|error| format!("敏感访问确认状态保存失败；命令未执行：{error}"))?;
                        let stderr = format!(
                            "【敏感访问待确认】{reason}，已暂停，未执行。\n这条路不该自己走：凭证会明文进入上下文和日志，连库也可能碰到真实数据。\n建议改用不需要凭证的验证方式（编译/语法检查、单元测试、静态读代码）；无法验证的部分在报告里如实标「未验证」即可。\n确需执行：用 ask_human 询问主人，message 中原样包含完整命令 `{fp}`；主人明确同意（确认/可以/批准/执行）后原样重发本命令即可；拒绝或未表态均不放行。"
                        );
                        emit_tool_event(
                            ctx.app,
                            ctx.final_session_id,
                            ctx.parent_run_id,
                            ctx.step_id,
                            inst,
                            "failed",
                            Some("sensitive_access_needs_confirm".to_string()),
                            Some(false),
                            &stderr,
                            Some(ctx.tool_started_at.elapsed().as_millis()),
                            None,
                        );
                        return Ok(ArmOutcome::Early(DispatchResult {
                            view: None,
                            success: false,
                            stdout: String::new(),
                            stderr,
                            route: "sensitive_access_needs_confirm".to_string(),
                        }));
                    }
                }
            }
        }
        if is_write_tool {

            if let Some(scope_guard) = ctx.context
                .resource_scope
                .guard_known_outside_write(&inst.get_tool(), &inst.get_params())
            {
                let result = DispatchResult { view: None,
                    success: false,
                    stdout: String::new(),
                    stderr: format!(
                        "{}\nNo tool call was issued; original parameters were not changed.",
                        scope_guard.render()
                    ),
                    route: "scope_guard:outside".to_string(),
                };
                emit_tool_event(
                    ctx.app,
                    ctx.final_session_id,
                    ctx.parent_run_id,
                    ctx.step_id,
                    inst,
                    "failed",
                    Some(result.route.clone()),
                    Some(false),
                    &result.stderr,
                    Some(ctx.tool_started_at.elapsed().as_millis()),
                    None,
                );
                return Ok(ArmOutcome::Early(result));
            }
        }

        // 外部副作用前先持久化 pending；未知/写操作默认 HumanReview。
        let recovery_policy = ctx.checkpoint.prepare_tool(inst.clone(), ctx.context);
        if recovery_policy.requires_pending() {
            save_checkpoint(ctx.state.inner(), ctx.checkpoint)?;
        }

        // 具体和本地工具交互 (非 ask_human 走普通逻辑)
        let inst_c = inst.clone();
        let registry_arc = ctx.registry_state.inner().clone();
        let db = ctx.state.inner().clone();
        let sid = ctx.final_session_id.clone();
        let run_id = ctx.parent_run_id.to_string();
        let ws_root = ctx.workspace_dir.to_path_buf();
        let registry = {
            let guard = registry_arc.lock().await;
            (*guard).clone()
        };

        let pending_images = crate::agent::tools::view_image::PendingImageQueue::default();
        let tool_images = pending_images.clone();
        let shell_guard = std::sync::Arc::new(
            crate::agent::dispatcher::ShellExecutionGuard::capture(
                ctx.context, ctx.checkpoint, ctx.workspace_dir,
            ),
        );
        let execution_guard = shell_guard.clone();
        let work_group = crate::agent::work_history::current_group();
        let queue = (inst.parallel.is_some() || inst.plan_tree.is_some()).then(|| {
            use crate::agent::plan_tree::scheduler::{slots, QueueGuard};
            QueueGuard(slots())
        });
        let slots = queue.as_ref().map(|q| q.0.clone());
        let mut tool_task = tokio::task::spawn_blocking(move || {
            println!("执行动作: {:?}", inst_c);
            crate::agent::work_history::in_blocking_group(work_group, ||
                run_agent_step_internal(&db, &sid, &inst_c, &registry, Some(&ws_root), Some(&tool_images), Some(&run_id), Some(&execution_guard), slots))
        });

        let mut dispatch_result = tokio::select! {
            res = &mut tool_task => {
                res.map_err(|e| e.to_string())?
            }
            Some(control) = ctx.rx.recv() => {
                drop(queue);
                let interrupt_reason = match control {
                    HumanControl::Cancel => "用户请求停止当前任务。".to_string(),
                    HumanControl::ReplaceGoal(goal) => format!("用户提交了新的任务目标：{}（已中断前序工具）", goal),
                    HumanControl::Answer(..) => "用户请求中断当前任务。".to_string(),
                };

                if is_write_tool {
                    // 写盘/事务类工具：给予最多 1.5 秒安全落盘缓冲期，避免破坏正在保存的文件
                    ctx.app.emit_agent_log(
                        &ctx.final_session_id,
                        "⏳ 收到停止指令，正在给予写盘/事务操作 1.5s 安全保存缓冲期...".to_string(),
                    ).ok();

                    tokio::select! {
                        res = &mut tool_task => {
                            ctx.app.emit_agent_log(
                                &ctx.final_session_id,
                                "✅ 写盘操作已安全完成，任务即将终止。".to_string(),
                            ).ok();
                            res.map_err(|e| e.to_string())?
                        }
                        _ = tokio::time::sleep(tokio::time::Duration::from_millis(1500)) => {
                            ctx.app.emit_agent_log(
                                &ctx.final_session_id,
                                "⚠️ 写盘操作耗时超 1.5s，已强制安全终止。".to_string(),
                            ).ok();
                            DispatchResult { view: None,
                                success: false,
                                stdout: interrupt_reason,
                                stderr: String::new(),
                                route: RUN_INTERRUPTED_ROUTE.to_string(),
                            }
                        }
                    }
                } else {
                    // 只读/网络/查询类工具：0 毫秒立刻中断退出
                    DispatchResult { view: None,
                        success: false,
                        stdout: interrupt_reason,
                        stderr: String::new(),
                        route: RUN_INTERRUPTED_ROUTE.to_string(),
                    }
                }
            }
        };


        if dispatch_result.route == RUN_INTERRUPTED_ROUTE {
            return Ok(ArmOutcome::Early(dispatch_result));
        }
        if shell_guard.record_pending(ctx.checkpoint) {
            save_checkpoint(ctx.state.inner(), ctx.checkpoint)?;
        }

        crate::agent::tools::view_image::transfer_pending_images(
            &pending_images, &mut ctx.context.pending_view_images,
        )?;
        let output = if dispatch_result.success {
            dispatch_result.stdout.clone()
        } else {
            dispatch_result.stderr.clone()
        };
        if let Some(scope_observation) = ctx.context.resource_scope.observe_tool_result(
            &inst.get_tool(),
            &inst.get_params(),
            &output,
            if is_write_tool {
                ResourceOperation::Write
            } else {
                ResourceOperation::Read
            },
        ) {
            // 只有 outside（越界/写守卫）才值得贴给模型——inside 是默认预期、
            // unknown 是零信息量，两者每步都贴纯属噪音（实测 19 条/场）。
            // 内部记账（mismatch/revision）不受影响。
            if scope_observation.relation
                == crate::agent::context::resource_scope::ResourceRelation::Outside
            {
                let annotation = scope_observation.render();
                if dispatch_result.success {
                    dispatch_result.stdout =
                        format!("{}\n\n{}", dispatch_result.stdout, annotation);
                } else {
                    dispatch_result.stderr =
                        format!("{}\n\n{}", dispatch_result.stderr, annotation);
                }
            }
        }
        // 无进展重复检测：只在"相同工具+相同参数+相同输出/失败"反复发生时注入
        // 策略级提示；不修改、不补全、不拒绝模型提交的参数。
        if let Some(no_progress_notice) = ctx.context.no_progress.record(
            &inst.get_tool(),
            &inst.get_params(),
            dispatch_result.success,
            &output,
        ) {
            ctx.context
                .turns_history
                .push(crate::agent::context::types::ChatMessage {
                    role: "user".to_string(),
                    content: serde_json::json!(no_progress_notice),
                });
            println!("🔁 [No-Progress] 注入无进展提示: {}", inst.get_tool());
        }
        // 检索零命中偏航：换措辞换关键词连续零命中不会触发上面的重复检测
        // （签名各不相同）；这里按（工具族×作用域）组计数，只提示一次，
        // 同样只注入事实提示，不修改、不拒绝、不强制 finish。
        if let Some(zero_hit_notice) = ctx.context.zero_hit.record(
            &inst.get_tool(),
            &inst.get_params(),
            dispatch_result.success,
            &output,
        ) {
            ctx.context
                .turns_history
                .push(crate::agent::context::types::ChatMessage {
                    role: "user".to_string(),
                    content: serde_json::json!(zero_hit_notice),
                });
            println!("🎯 [Zero-Hit] 注入检索零命中偏航提示: {}", inst.get_tool());
        }

        dispatch_result
    }))
}
