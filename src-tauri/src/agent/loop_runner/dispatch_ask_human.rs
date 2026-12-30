//! 人工介入臂：ask_human 挂起、仲裁表单与人类回复裁决。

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

use super::*;


pub(super) async fn dispatch_ask_human(
    ctx: &mut DispatchCtx<'_>,
    inst: &AgentInstruction,
) -> Result<ArmOutcome, String> {
    Ok(ArmOutcome::Done({
        let params = inst.get_params();
        let form_val = params.get("form");
        let ask_kind = form_val
            .and_then(|f| f.get("kind"))
            .or_else(|| params.get("kind"))
            .or_else(|| params.get("command").and_then(|c| c.get("kind")))
            .and_then(|k| k.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        let is_stage_arbitration = ask_kind == "stage_review_arbitration";
        let is_manual_final_review = matches!(ask_kind.as_str(), "manual_final_review_finding" | "final_review_takeover");

        if ask_kind == "gate_intervention" {
            return Ok(ArmOutcome::Early(DispatchResult {
                view: None, success: false, stdout: String::new(),
                stderr: "门禁介入由宿主触发。普通询问请直接提供 message。".into(),
                route: "host_rejection:reserved_form".into(),
            }));
        }
        // 宿主登记的正式审批也会显式派发 plan_approval。审查历史不改变普通提问的用途。
        let is_plan_approval_kind = crate::agent::plan_gate::is_plan_approval_kind(&ask_kind);

        if is_plan_approval_kind {
            if let Some(notice) = ask_human_recent_gate_notice(ctx.checkpoint, ctx.step_id) {
                ctx.context.add_host_feedback(&notice);
            }
        }

        let mut ask_msg = params
            .get("message")
            .or_else(|| form_val.and_then(|f| f.get("title")))
            .or_else(|| form_val.and_then(|f| f.get("description")))
            .and_then(|v| v.as_str())
            .unwrap_or("AI 请求人类协助与指示")
            .to_string();
        // A Dot recommendation is a regular tool result. It must never enter
        // the channel that records human replies, waivers or command approvals.
        let ordinary = crate::agent::dot::delegate::Question::ordinary(
            ctx.checkpoint, &params, &ask_kind, &ask_msg,
        );
        if let Some(question) = &ordinary {
            let mut interrupt = ctx.interrupt_rx.clone();
            let answer = tokio::select! {
                biased;
                // Non-Dot tasks return synchronously without polling the interrupt receiver.
                answer = Box::pin(question.consult(ctx.state.inner(), ctx.final_session_id,
                    ctx.parent_run_id, ctx.context.effective_goal())) => answer,
                _ = interrupt.changed() => {
                    return Ok(ArmOutcome::Early(DispatchResult {
                        view: None, success: true, stderr: String::new(),
                        stdout: take_pending_interrupt(ctx.rx)
                            .unwrap_or_else(|| "执行中断，已停止等待 Dot 判断。".into()),
                        route: RUN_INTERRUPTED_ROUTE.into(),
                    }));
                }
            };
            if let Some(answer) = answer {
                ctx.app.emit_agent_log(ctx.final_session_id, "Dot 已代为回答当前工作中的普通问题。").ok();
                return Ok(ArmOutcome::Done(answer));
            }
        }
        // 人工特赦带上「当时问了什么」：只记「确认执行」这类回复，审查员看不出批准的是什么。
        let mut waiver_question: String = form_val
            .and_then(|f| f.get("description"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(ask_msg.as_str())
            .chars()
            .take(500)
            .collect();

        // 历史提问次数和文本相似度只作建议，不推断此前已有答案或本次不应询问。
        if !is_plan_approval_kind && !is_stage_arbitration && !is_manual_final_review {
            if !crate::agent::checkpoint::is_credential_inquiry_kind(&ask_kind) {
                let budget = crate::agent::channel::config::max_human_inquiry_budget();
                if let Some(notice) = ctx.checkpoint.inquiry_budget_notice(budget) {
                    ctx.context.add_host_feedback(&notice);
                }
            }
            if let Some(notice) = ctx.checkpoint.similar_question_notice(&ask_msg) {
                ctx.context.add_host_feedback(&notice);
            }
            ctx.checkpoint.record_asked_question(&ask_msg);
        }

        // 若处于仲裁/审批上下文但模型未提供 form，自动补齐 plan_approval 结构化表单，
        // 使得前端直接渲染【批准方案】【打回修改】等可点击卡片，提升人机协作效率。
        let mut final_form_val: Option<serde_json::Value> = if form_val.is_some() {
            form_val.cloned()
        } else if is_plan_approval_kind {
            Some(json!({
                "kind": "plan_approval",
                "title": "方案与安全审查人工仲裁",
                "description": params.get("message").and_then(Value::as_str).unwrap_or("")
            }))
        } else {
            None
        };

        if is_plan_approval_kind {
            match crate::agent::plan_gate::human_plan_review_material(ctx.checkpoint, ctx.state.inner()) {
                Err(result) => return Ok(ArmOutcome::Early(result)),
                Ok(Some(material)) => {
                    if let Some(object) = final_form_val.as_mut().and_then(Value::as_object_mut) {
                        object.insert("description".into(), json!(&material));
                    }
                    waiver_question = material;
                }
                Ok(None) => {}
            }
            if let Err(reject_msg) = normalize_approval_description(
                &mut final_form_val, params.get("message").and_then(Value::as_str),
            ) {
                emit_tool_event(ctx.app, ctx.final_session_id, ctx.parent_run_id, ctx.step_id, inst, "failed",
                    Some("plan_approval_content_missing".into()), Some(false), &reject_msg,
                    Some(ctx.tool_started_at.elapsed().as_millis()), None);
                return Ok(ArmOutcome::Early(DispatchResult { view: None, stdout: String::new(),
                    stderr: reject_msg, success: false,
                    route: "host_rejection:plan_approval_content_missing".into() }));
            }
        }

        if is_stage_arbitration {
            if ctx.checkpoint.stage_arbitration.is_none() {
                ctx.checkpoint.hydrate_stage_arbitration_findings(ctx.state.inner());
                let findings = ctx.checkpoint.stage_arbitration_findings();
                if findings.is_empty() {
                    return Ok(ArmOutcome::Early(DispatchResult {
                        view: None, success: false, stdout: String::new(),
                        stderr: "当前无可定位的阶段阻塞项，未发起仲裁。请核对阶段审查记录。".into(),
                        route: "stage_review:no_identified_blockers".into(),
                    }));
                }
                ctx.checkpoint.stage_arbitration = Some(crate::agent::checkpoint::stage_state::StageArbitration {
                    id: uuid::Uuid::new_v4().to_string(), findings,
                });
            }
            let request = ctx.checkpoint.stage_arbitration.as_ref().unwrap();
            final_form_val = Some(request.form(&ask_msg));
        }
        if is_manual_final_review {
            let form = if ask_kind == "final_review_takeover" {
                ctx.checkpoint.request_final_review_takeover()
            } else {
                let finding_id = params["finding_id"].as_u64().and_then(|id| usize::try_from(id).ok());
                finding_id.ok_or_else(|| "请提供数字 finding_id，例如 FR-1 对应 finding_id: 1。".to_string())
                    .and_then(|id| ctx.checkpoint.request_manual_final_review_finding(id, params["evidence"].as_str().unwrap_or_default()))
            };
            match form {
                Ok(form) => {
                    ask_msg = form["title"].as_str().unwrap_or_default().to_string();
                    final_form_val = Some(form);
                }
                Err(stderr) => return Ok(ArmOutcome::Early(DispatchResult {
                    view: None, success: false, stdout: String::new(), stderr,
                    route: "final_review:human_request_rejected".into(),
                })),
            }
        }

        println!("⏸️ [阻塞点] 模型触发 ask_human 挂起，正在死等前端人类唤醒...");

        // 方案审批与仲裁挂起时，将阶段设为 AwaitingApproval，供前端及 Checkpoint 呈现等待审批状态
        if is_plan_approval_kind {
            ctx.checkpoint.plan_phase = crate::agent::checkpoint::PlanPhase::AwaitingApproval;
        }

        // 真正的阻塞点：死等人类回复！
        // ctx.rx 被我们在外层定义过了，这里可以直接 `.recv().await`
        // git 破坏命令确认链路：若问题原文引用了挂起的命令指纹，标记为
        // 「本次所问即该命令」——回复回来后按指纹核销（语义上确认与否归人类，
        // 机械上只认命令原文在场）。
        if !is_stage_arbitration && !is_manual_final_review {
            ctx.checkpoint.git_destructive_mark_asked(&ask_msg);
        }
        ctx.checkpoint.wait_for_human(ask_msg.clone(), ctx.context);
        if let Some(form) = &final_form_val {
            // wait_for_human 会清空指令。保存实际展示的卡片，以便重启后仍能还原选项。
            let mut presented = inst.clone();
            let mut params = inst.get_params();
            params["form"] = form.clone();
            presented.params = Some(params);
            ctx.checkpoint.prepared_instruction = Some(presented);
        }
        save_checkpoint(ctx.state.inner(), ctx.checkpoint)?;
        crate::agent::advance_run_state(
            ctx.app,
            ctx.final_session_id,
            ctx.parent_run_id,
            ctx.run_machine,
            AgentRunEvent::WaitForHuman {
                question: ask_msg.clone(),
            },
        )?;
        let credential = [&params, &params["form"], &params["command"]].iter().any(|p| {
            p["kind"].as_str().is_some_and(crate::agent::checkpoint::is_credential_inquiry_kind)
        });
        let notice = if credential {
            "请在原任务里补充所需的凭据。"
        } else { &ask_msg };
        let wait = crate::agent::control::HumanWait::for_question(
            ctx.state.inner(), ctx.final_session_id, ctx.parent_run_id, notice, ordinary.as_ref(),
        );
        // 通知前端进入暂停状态
        ctx.app.emit_agent_log(
            &ctx.final_session_id,
            format!("⏸️ AI 已挂起，等待人类协助: {}", ask_msg),
        ).ok();
        ctx.app.emit_agent_progress(
            &ctx.final_session_id,
            json!({
                "run_id": ctx.parent_run_id,
                "type": "agent_paused",
                "wait_id": &wait.id,
                "message": ask_msg,
                "form": &final_form_val
            }),
        )
        .ok();

        crate::agent::control::mark_stage(ctx.final_session_id, "ask_human:waiting_reply");
        let mut reply_message_id = None;
        let (reply, received_human_reply) = match ctx.rx.recv().await {
            Some(HumanControl::Answer(reply, cursor)) => {
                reply_message_id = cursor.as_ref().map(|value| value.id.clone());
                ctx.context.acknowledge_chat(cursor);
                (reply, true)
            },
            Some(HumanControl::ReplaceGoal(goal)) => {
                return Ok(ArmOutcome::Early(DispatchResult { view: None,
                    success: true,
                    stdout: format!("用户提交了新的任务目标：{}", goal),
                    stderr: String::new(),
                    route: RUN_INTERRUPTED_ROUTE.to_string(),
                }))
            }
            Some(HumanControl::Cancel) => {
                return Ok(ArmOutcome::Early(DispatchResult { view: None,
                    success: true,
                    stdout: "用户请求停止当前任务。".to_string(),
                    stderr: String::new(),
                    route: RUN_INTERRUPTED_ROUTE.to_string(),
                }))
            }
            None if is_stage_arbitration || is_manual_final_review || ctx.checkpoint.auto_plan_approval_pending => {
                return Ok(ArmOutcome::Early(DispatchResult { view: None, success: true,
                    stdout: "人工确认通道已关闭，未记录批准或问题关闭。".into(), stderr: String::new(),
                    route: RUN_INTERRUPTED_ROUTE.to_string() }));
            }
            None => ("人类未回复，通道异常关闭".to_string(), false),
        };
        drop(wait);
        if is_stage_arbitration {
            let count = ctx.checkpoint.apply_stage_arbitration_reply(&reply).unwrap_or(0);
            ctx.checkpoint.stage_arbitration = None;
            ctx.context.add_host_feedback(&format!("人工阶段仲裁：{count} 条仍匹配卡片的问题移交终审。"));
        }
        let manual_review_outcome = if is_manual_final_review {
            ctx.checkpoint.apply_manual_final_review_reply(&reply)
        } else { None };
        if let Some(outcome) = &manual_review_outcome {
            ctx.context.add_host_feedback(outcome);
        }
        let reply_view = received_human_reply.then(|| {
            let id = crate::agent::human_reply::exchange::Question::new(&ask_msg, final_form_val.as_ref())
                .record(ctx.state.inner(), ctx.final_session_id, ctx.step_id, ctx.context, &inst.description, &reply);
            json!({ "kind": "human_reply", "message_id": reply_message_id, "output_id": id })
        });
        // 按钮是明确结构化操作；自由文本留给主模型正常下一轮理解。
        let explicit_plan = (received_human_reply && is_plan_approval_kind).then(|| parse_plan_approval_decision(&reply)).flatten();
        if let Some(approved) = explicit_plan {
            let clean_reply = strip_plan_decision_marker(&reply);
            ctx.checkpoint.apply_explicit_plan_decision(ctx.state.inner(), ctx.context, approved, &waiver_question, &clean_reply);
        }
        if received_human_reply && is_plan_approval_kind {
            // 自由文本仍由主模型判断；不重复弹出同一方案。
            ctx.checkpoint.auto_plan_approval_pending = false;
        }
        if received_human_reply && !is_manual_final_review && !is_stage_arbitration {
            ctx.checkpoint.register_human_reply(if is_plan_approval_kind {&waiver_question} else {&ask_msg}, &reply, is_plan_approval_kind && explicit_plan.is_none());
        }
        ctx.checkpoint.begin_planning(ctx.step_id, ctx.context);
        crate::agent::checkpoint::save_checkpoint_and_claim_chats(
            ctx.state.inner(),
            ctx.checkpoint,
            ctx.parent_run_id,
            ctx.context,
        )?;
        crate::agent::advance_run_state(
            ctx.app,
            ctx.final_session_id,
            ctx.parent_run_id,
            ctx.run_machine,
            AgentRunEvent::HumanReplyReceived,
        )?;

        ctx.app.emit_agent_log(
            &ctx.final_session_id,
            "▶️ AI 已结束等待人工回复。",
        )
        .ok();

        // 前端展示保留独立的回复气泡，问答已随检查点保存。
        crate::agent::types::DispatchResult { view: reply_view,
            success: true,
            stdout: if received_human_reply {
                manual_review_outcome.unwrap_or_else(|| format!("人类的回复是: {}", reply))
            } else {
                reply
            },
            stderr: String::new(),
            route: "ask_human_resolved".to_string(),
        }
    }))
}

/// 只保证审批正文可展示，不根据长度推断内容是否足够；标题不冒充方案正文。
fn normalize_approval_description(form: &mut Option<Value>, message: Option<&str>) -> Result<(), String> {
    let obj = form.as_mut().and_then(Value::as_object_mut)
        .ok_or("审批表单应为对象，本次尚未请求人工审批。")?;
    if obj.get("description").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
        return Ok(());
    }
    if let Some(text) = message.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("description".into(), json!(text));
        return Ok(());
    }
    Err("【方案审批内容缺失】审批卡片没有可展示的正文；请在 form.description 或 message 写明请求批准的操作。本次尚未请求人工审批。".into())
}

#[cfg(test)]
mod approval_content_tests {
    use super::*;
    #[test]
    fn short_real_body_is_displayed_but_title_and_missing_body_are_not_authorization() {
        let mut form = Some(json!({"kind":"plan_approval","title":"批准方案"}));
        assert!(normalize_approval_description(&mut form, None).is_err());
        assert!(normalize_approval_description(&mut form, Some("  ")).is_err());
        normalize_approval_description(&mut form, Some("修空值判断")).unwrap();
        assert_eq!(form.as_ref().unwrap()["description"], "修空值判断");
        normalize_approval_description(&mut form, Some("另一个请求")).unwrap();
        assert_eq!(form.as_ref().unwrap()["description"], "修空值判断", "已有正文不被覆盖");
        let mut invalid = Some(json!([]));
        assert!(normalize_approval_description(&mut invalid, Some("正文")).is_err());
    }
}
