//! child_reviewer 派发臂：受限审查子 Agent 的异步派发。

//! 子 Agent 派发臂：child_reviewer / child_writer / child_worker / resume_child。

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

pub(super) async fn dispatch_child_reviewer(
    ctx: &mut DispatchCtx<'_>,
    inst: &AgentInstruction,
) -> Result<ArmOutcome, String> {
    Ok(ArmOutcome::Done({
        let items = inst.get_dispatch_items();
        let mut purpose = None;
        for item in &items {
            let requested = match item.get("review_purpose") {
                None => "plan_review",
                Some(Value::String(value)) if value == "ad_hoc" => "ad_hoc",
                _ => return Ok(ArmOutcome::Early(DispatchResult {
                    view: None, stdout: String::new(), success: false,
                    stderr: "review_purpose 仅允许 ad_hoc 或省略；本次未派发。".into(),
                    route: "child_reviewer:invalid_purpose".into(),
                })),
            };
            if purpose.is_some_and(|previous| previous != requested) {
                return Ok(ArmOutcome::Early(DispatchResult {
                    view: None, stdout: String::new(), success: false,
                    stderr: "同一批次不能混合主动审查与方案审查；本次未派发。".into(),
                    route: "child_reviewer:invalid_purpose".into(),
                }));
            }
            purpose = Some(requested);
        }
        let ad_hoc = purpose == Some("ad_hoc");
        if !ad_hoc && items.iter().any(|item| item.get("model_id").is_some()) {
            return Ok(ArmOutcome::Early(DispatchResult {
                view: None, stdout: String::new(), success: false,
                stderr: "正式方案审查由宿主选用允许的模型；model_id 仅用于主动专项审查。本次未派发。".into(),
                route: "child_reviewer:invalid_model_override".into(),
            }));
        }
        if !ad_hoc && (ctx.checkpoint.stages.plan == Some(false)
            || ctx.checkpoint.stages.plan_review == Some(false)) {
            return Ok(ArmOutcome::Early(DispatchResult {
                view: None, stdout: String::new(), success: false,
                stderr: "本任务已关闭正式方案或方案审查。仅核实具体疑问可用 review_purpose=ad_hoc。本次未派发。".into(),
                route: "plan:review_disabled".into(),
            }));
        }
        if !ad_hoc && (ctx.checkpoint.plan_review_pending_count(ctx.state.inner()) > 0
            || crate::agent::child_reviewer::has_running_plan_children(ctx.state.inner(), ctx.parent_run_id))
        {
            return Ok(ArmOutcome::Early(DispatchResult {
                view: None, success: false, stdout: String::new(),
                stderr: "已有正式方案审查在途或尚未回收，请先用 wait_jobs 取得本批结论。".into(),
                route: "plan_gatekeeper:need_wait_reviewer_jobs".into(),
            }));
        }
        let review_models = crate::agent::review_team::ReviewModels::load(
            ctx.state.inner(), ctx.final_session_id, &ctx.model_routing.disabled_role_cards,
        )?;
        // 方案审查轮数上限只约束批准前的方案审查讨论；
        // 已批准后的 child_reviewer 属于交付验证等其他用途，不消耗该预算、也不改变方案阶段。
        let formal = !ad_hoc && !ctx.checkpoint.plan_phase.is_approved();
        if formal && ctx.checkpoint.plan_review_limit_reached() {
            let limit_msg = crate::agent::gate_messages::reviewer_retry_limit();
            let result = DispatchResult { view: None,
                stdout: String::new(),
                stderr: limit_msg,
                success: false,
                route: "plan_gatekeeper:reviewer_retry_limit".to_string(),
            };
            crate::agent::telemetry::record_gate_fire(
                ctx.state.inner(),
                &crate::agent::telemetry::GateFireRecord {
                    run_id: ctx.parent_run_id,
                    session_id: ctx.final_session_id,
                    step_id: ctx.step_id as i64,
                    gate: "pre_write",
                    route: &result.route,
                },
            );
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

        let routing = crate::agent::router::AgentRouter::route_for_role(
            ctx.context,
            ctx.model_routing,
            ctx.step_id,
            crate::agent::router::roles::REVIEWER,
        );
        let model_tier = routing.tier.to_string();
        let reasoning_effort = ctx.model_routing.reasoning_effort_for(&routing.tier).to_string();
        let slot_model = ctx.model_routing.role_override("reviewer").map(|slot| slot.model_id);
        let total = items.len();
        let is_batch = total > 1;
        // 同批联合会审归组：全部成员共享 batch_id，台账可按批联查
        let batch_id = format!("batch-{}", uuid::Uuid::new_v4());

        let mut item_reports = Vec::new();
        let mut spawned_ids = Vec::new();
        let mut success_count = 0;
        let mut fail_count = 0;
        // 单发场景标记：唯一派发项因角色卡必填入参缺失被拒时，route 透出 input_incomplete 便于门禁归因
        let mut dispatch_input_incomplete = false;

        for (idx, child_params) in items.iter().enumerate() {
            if let Err(error)=crate::agent::tools::input_validation::validate_child_item(ctx.state.inner(),"child_reviewer",child_params) {item_reports.push(format!("[{}/{}] {error}",idx+1,total));fail_count+=1;dispatch_input_incomplete=true;continue;}
            let explicit_card = if let Some(name) = child_params.get("role").and_then(Value::as_str) {
                match crate::agent::tools::role_manager::resolve_enabled_card(ctx.state.inner(), name) {
                    Ok(Some(card)) => Some(card),
                    Ok(None) => { item_reports.push(format!("[{}/{}] 角色不存在或已禁用：{name}",idx+1,total)); fail_count+=1; continue; }
                    Err(error) => { item_reports.push(format!("[{}/{}] {error}",idx+1,total)); fail_count+=1; continue; }
                }
            } else { None };
            let merged=match &explicit_card {
                Some(card) => crate::agent::tools::role_manager::merge_execution_defaults_for_card(child_params,Some("reviewer"),card),
                None => Ok(child_params.clone()),
            };
            let child_params=match merged {Ok(value)=>value,Err(error)=>{item_reports.push(format!("[{}/{}] {error}",idx+1,total));fail_count+=1;continue;}};
            let child_params=&child_params;
            let item_num = idx + 1;
            if let Err(error) = crate::agent::tools::input_validation::validate_child_item(ctx.state.inner(), "child_reviewer", child_params) {
                item_reports.push(format!("[{}/{}] ❌ {}", item_num, total, error));
                fail_count += 1;
                dispatch_input_incomplete = true;
                continue;
            }
            let mut reviewer_persona;
            let mut effective_params = child_params.clone();
            if let Some(obj) = effective_params.as_object_mut() {
                obj.remove("max_concurrency");
            }

            let mut reviewer_custom_schema = None;
            let selected_card;
            if let Some(role_name) = child_params.get("role").and_then(|v| v.as_str()) {
                if crate::agent::tools::role_manager::is_card_disabled_for(&ctx.model_routing.disabled_role_cards, role_name, "reviewer") {
                    item_reports.push(format!(
                        "[{}/{}] ⏸️ 角色卡「{}」在当前会话的 reviewer 工位已被用户排除/休眠；请改用其他角色或直接以默认身份派发。",
                        item_num, total, role_name
                    ));
                    fail_count += 1;
                    continue;
                }
                match explicit_card {
                    Some(card) => {
                        if !card.allows_kind("reviewer") {
                            item_reports.push(format!(
                                "[{}/{}] ❌ 角色卡「{}」未授权挂载为 reviewer（允许类型: {}）。",
                                item_num, total, role_name, card.allowed_kinds
                            ));
                            fail_count += 1;
                            continue;
                        }
                        reviewer_persona = crate::agent::tools::role_manager::persona_block(&card);
                        reviewer_persona += &crate::agent::tools::role_manager::skills_block(ctx.state.inner(), &card, Some(ctx.workspace_dir));
                        effective_params["role"] = json!(card.name);
                        effective_params["role_label"] = json!(card.label);
                        if let Some(schema) = card.parse_custom_schema() {
                            reviewer_custom_schema = Some(schema);
                        }
                        if card.max_concurrency > 0 {
                            effective_params["max_concurrency"] = json!(card.max_concurrency.min(crate::agent::child_reviewer::MAX_TOTAL_CHILDREN_PER_RUN as i64));
                        }
                        let focus_domains = card.parse_focus_domains();
                        let custom_inputs = child_params.get("custom_inputs");
                        // 角色卡 input_schema 必填校验（输入侧硬约束）：必填入参未供给按项拒绝派发
                        if let Err(err) = crate::agent::tools::role_manager::validate_dispatch_inputs(&card, custom_inputs) {
                            item_reports.push(format!("[{}/{}] ❌ {}", item_num, total, err));
                            fail_count += 1;
                            dispatch_input_incomplete = true;
                            continue;
                        }
                        // 入口分流作为 triage_reference 附给子任务，不认证为事实或禁止事项
                        let merged_inputs = ctx.checkpoint
                            .triage_verdict
                            .as_ref()
                            .map(|v| crate::agent::triage::merge_brief_into_inputs(custom_inputs, v));
                        let custom_inputs = merged_inputs.as_ref().or(custom_inputs);
                        let last_verify_log = child_params
                            .get("last_verify_log")
                            .or_else(|| child_params.get("verify_log"))
                            .and_then(|v| v.as_str());
                        crate::agent::control::mark_stage(
                            ctx.final_session_id,
                            "child_reviewer:focus_context",
                        );
                        // 派发材料装配硬封顶：上下文采集内部含 git 子进程/文件遍历，
                        // 实弹中曾在此相位冻死整场会话——封顶后降级为无专项材料继续派发。
                        let focus_fut = crate::agent::context_collector::assemble_focus_context(
                            &focus_domains,
                            ctx.workspace_dir,
                            last_verify_log,
                            custom_inputs,
                        );
                        if let Ok(Some(spec_ctx)) = tokio::time::timeout(
                            std::time::Duration::from_secs(45),
                            focus_fut,
                        ).await {
                            effective_params["specialized_context"] = json!(spec_ctx);
                        }
                        if let Some(merged) = merged_inputs {
                            effective_params["custom_inputs"] = merged;
                        }
                        selected_card = card;
                    }
                    None => {
                        item_reports.push(format!(
                            "[{}/{}] ❌ 角色卡不存在或已禁用：{}；可用角色见角色池菜单，或先用 role_manager.upsert 创建。",
                            item_num, total, role_name
                        ));
                        fail_count += 1;
                        continue;
                    }
                }
            } else {
                // 模型未显式指定 role：根据任务问题与证据包智能匹配专精角色卡（如运维/技术文档自动匹配 doc_writer）
                let auto_card = {
                    let cards = crate::agent::tools::role_manager::list_cards(ctx.state.inner(), false).unwrap_or_default();
                    let active: Vec<_> = cards.into_iter().filter(|c| {
                        eligible_auto_reviewer(c, &ctx.model_routing.disabled_role_cards, child_params.get("custom_inputs"))
                    }).collect();

                    let q_text = child_params.get("question").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                    let ev_text = child_params.get("evidence_excerpt").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                    let corpus = format!("{} {}", q_text, ev_text);

                    let is_doc = corpus.contains("文档") || corpus.contains("手册") || corpus.contains("规范") || corpus.contains("markdown") || corpus.contains(".md") || corpus.contains("doc");
                    let is_fe = corpus.contains("前端") || corpus.contains("ui") || corpus.contains("vue") || corpus.contains("react") || corpus.contains("css") || corpus.contains("html");
                    let is_be = corpus.contains("后端") || corpus.contains("架构") || corpus.contains("api") || corpus.contains("rust") || corpus.contains("sql") || corpus.contains("数据库");

                    let matched = if is_doc {
                        active.iter().find(|c| c.name.contains("doc") || c.label.contains("文档")).cloned()
                    } else if is_fe {
                        active.iter().find(|c| c.name.contains("frontend") || c.name.contains("ui") || c.label.contains("前端")).cloned()
                    } else if is_be {
                        active.iter().find(|c| c.name.contains("arch") || c.name.contains("backend") || c.label.contains("架构")).cloned()
                    } else {
                        None
                    };
                    matched.or_else(|| if active.len() == 1 { active.into_iter().next() } else { None })
                };

                let auto_card = match auto_card {
                    Some(card) => Some(card),
                    None => crate::agent::tools::role_manager::resolve_enabled_card(
                        ctx.state.inner(), crate::agent::tools::role_manager::SYSTEM_REVIEWER,
                    )?,
                };
                if let Some(card) = auto_card {
                    if let Err(error) = crate::agent::tools::role_manager::validate_dispatch_inputs(&card, child_params.get("custom_inputs")) {
                        item_reports.push(format!("[{}/{}] ❌ {}", item_num, total, error));
                        fail_count += 1;
                        dispatch_input_incomplete = true;
                        continue;
                    }
                    effective_params = match crate::agent::tools::role_manager::merge_execution_defaults_for_card(&effective_params, Some("reviewer"), &card) {
                        Ok(params) => params,
                        Err(error) => { item_reports.push(format!("[{}/{}] ❌ {}", item_num, total, error)); fail_count+=1; continue; }
                    };
                    reviewer_persona = crate::agent::tools::role_manager::persona_block(&card);
                    reviewer_persona += &crate::agent::tools::role_manager::skills_block(ctx.state.inner(), &card, Some(ctx.workspace_dir));
                    effective_params["role"] = json!(card.name);
                    effective_params["role_label"] = json!(card.label);
                    if let Some(schema) = card.parse_custom_schema() {
                        reviewer_custom_schema = Some(schema);
                    }
                    if card.max_concurrency > 0 {
                        effective_params["max_concurrency"] = json!(card.max_concurrency.min(crate::agent::child_reviewer::MAX_TOTAL_CHILDREN_PER_RUN as i64));
                    }
                    selected_card = card;
                } else {
                    item_reports.push(format!("[{}/{}] ❌ 系统基础 reviewer 尚未初始化，请重启应用。", item_num, total));
                    fail_count += 1;
                    continue;
                }
            }

            crate::agent::control::mark_stage(
                ctx.final_session_id,
                "child_reviewer:cross_family_check",
            );
            let parent_model = ctx.context.last_execution_model.as_deref().unwrap_or(&routing.model_id);
            let mut default_model = parent_model.to_owned();
            if ctx.model_routing.auto_cross_family_reviewer && slot_model.is_none()
                && effective_params.get("model_id").is_none() && selected_card.model_id.is_empty() {
                // 有界锁：实弹中派发曾在 DB 取用处冻死（无界 lock 在持锁者冻结时焊死 tokio 任务）
                let conn = ctx
                    .state
                    .inner()
                    .writer_bounded(std::time::Duration::from_secs(15))
                    .await
                    .map_err(|e| format!("派发审查官时获取写锁失败: {e}"))?;
                let (preferred, note) = crate::agent::router::prefer_available_cross_family_reviewer(
                    &conn,
                    parent_model,
                    |id| review_models.allows(id),
                );
                drop(conn);
                default_model = preferred;
                if let Some(note) = note {
                    item_reports.push(format!("[{}/{}]{}", item_num, total, note));
                }
            }

            // 不凭历史健康记录擅自改派：实际失败后仅使用显式配置的备用。

            // ---- 证据范围对账（investigate 通道）----
            // submit_plan 通道在 handle_submit_plan 已做同样计算；investigate 直连
            // Tech Lead 的派发若缺这一步，模型就能用自定义 custom_inputs 绕过证据
            // 校验——实弹实测（workspace_leak）正是此路径漏掉了「引而未改」的文件。
            // 未批准阶段的方案审查才计算；diff 只认声明字段的集合差，不判语义对错。
            crate::agent::control::mark_stage(
                ctx.final_session_id,
                "child_reviewer:evidence_scope",
            );
            apply_plan_evidence_scope(
                &mut effective_params,
                ad_hoc,
                ctx.checkpoint.plan_phase.is_approved(),
                ctx.workspace_dir,
            );

            let selection=crate::agent::child_task::models::select_for_role(
                &effective_params, &default_model, Some(&selected_card), slot_model.as_deref(),
            );
            let mut selection=match selection {Ok(s)=>s,Err(e)=>{item_reports.push(format!("[{}/{}] {e}",item_num,total));fail_count+=1;continue;}};
            if selection.source == "parent_execution" && default_model != parent_model {
                selection.source = "configured_cross_family".into();
            }
            if !review_models.allows(&selection.model_id) {
                if selection.source == "dispatch_override" {
                    item_reports.push(format!("[{item_num}/{total}] 审查模型 {} 未启用或已被本任务排除；本次未派发。请选择其他已启用模型。", selection.model_id));
                    fail_count += 1;
                    continue;
                }
                let (review_default, _) = review_models.default_model(ctx.state.inner(), ctx.model_routing, &routing.model_id)?;
                match review_models.model_for_role(Some(&selected_card), &review_default, ctx.model_routing) {
                    Some(replacement) => {
                        let _ = ctx.app.emit_agent_log(ctx.final_session_id,
                            format!("当前审查模型不可用，角色 {} 改用模型 {replacement}。", selected_card.name));
                        selection.model_id = replacement.to_owned();
                        selection.source = "review_model_fallback".into();
                    }
                    None => {
                        let follow_up = if ad_hoc { "" } else { " 可请求人工方案审批。" };
                        item_reports.push(format!("[{item_num}/{total}] {}{follow_up}", crate::agent::review_team::NO_REVIEW_MODEL));
                        fail_count += 1;
                        continue;
                    }
                }
            }
            if let Err(error) = crate::agent::child_task::models::validate(ctx.state.inner(), &selection) {
                item_reports.push(format!("[{item_num}/{total}] {error}"));
                fail_count += 1;
                continue;
            }
            let reviewer_model = selection.model_id.clone();
            effective_params["host_role_model_locked"] = json!(selected_card.locked_model().is_some());
            effective_params["model_selection"]=json!(selection);

            if ad_hoc {
                effective_params["plan_review_can_finalize"] = json!(false);
                effective_params["plan_review"] = json!(false);
            }
            if is_batch {
                // 与正式方案多人入口一致：成员审同一版本，不按到达先后独立定稿。
                effective_params["plan_review_can_finalize"] = json!(false);
            }
            let mut snapshot = crate::agent::child_reviewer::PlanReviewerDispatchSnapshot::new(
                &reviewer_model,
                &model_tier,
                &reasoning_effort,
                &reviewer_persona,
                effective_params.clone(),
            )
            .with_purpose(if ad_hoc { "ad_hoc" } else { "plan_review" })
            .with_batch_id(batch_id.clone());
            crate::agent::control::mark_stage(
                ctx.final_session_id,
                "child_reviewer:scope_done",
            );
            let preference = effective_params.get("inherit_parent_context");
            let reuse = if !crate::agent::task_context::prefer_parent_context(preference) {
                Err(if preference == Some(&Value::Bool(false)) { "explicit_opt_out" } else { "invalid_preference" })
            } else {
                ctx.context.last_parent_request_prefix.as_deref()
                    .ok_or("no_parent_candidate")
                    .and_then(|prefix| {
                        let execution = crate::agent::execution::runtime::ExecutionConfig::parse(&effective_params, "reviewer")
                            .map_err(|_| "member_execution_config_invalid")?;
                        if execution.allowed_tools.is_some() || execution.workspace.is_some() {
                            return Err("member_isolated_execution");
                        }
                        prefix.for_direct_review_dispatch(
                            ctx.context, ctx.final_session_id, ctx.workspace_dir, &execution, ad_hoc,
                        ).ok_or("parent_workspace_or_history_mismatch")
                    })
            };
            if !ad_hoc {
                crate::agent::telemetry::record_plan_prefix(
                    ctx.state.inner(), ctx.final_session_id, Some(ctx.parent_run_id),
                    Some(ctx.step_id), None, "dispatch_direct",
                    reuse.as_ref().map_or_else(|reason| *reason, |_| "eligible"),
                );
            }
            snapshot.plan_reuse = reuse.ok().map(std::sync::Arc::new);
            if let Some(schema) = reviewer_custom_schema {
                snapshot = snapshot.with_custom_schema(schema);
            }
            if let Some(spec) = effective_params.get("specialized_context").and_then(|v| v.as_str()) {
                snapshot = snapshot.with_specialized_context(spec);
            }

            crate::agent::control::mark_stage(
                ctx.final_session_id,
                "child_reviewer:envelope_spawn",
            );
            match snapshot
                .spawn(
                    Some(ctx.app.clone()),
                    ctx.state.inner(),
                    ctx.parent_run_id,
                    ctx.final_session_id,
                    ctx.workspace_dir,
                    ctx.interrupt_rx.clone(),
                    None,
                )
                .await
            {
                Ok(child_run_id) => {
                    crate::agent::control::mark_stage(
                        ctx.final_session_id,
                        "child_reviewer:spawn_returned",
                    );
                    ctx.checkpoint.reviewer_dispatches.insert(child_run_id.clone(), snapshot.clone());
                    // 派发快照：供消费端在 reviewer 故障（invalid_output/超时）时自动故障转移重派
                    if formal {
                        ctx.checkpoint.record_direct_plan_member(&batch_id);
                        ctx.checkpoint.set_plan_reviewer_dispatch_snapshot(&snapshot);
                    }
                    let question_str = effective_params.get("question").and_then(|v| v.as_str()).unwrap_or("");
                    let question_brief = if question_str.chars().count() > 40 {
                        format!("{}...", question_str.chars().take(40).collect::<String>())
                    } else {
                        question_str.to_string()
                    };
                    item_reports.push(format!(
                        "[{}/{}] ✅ 已派发 child_run_id={} 审查任务: {}",
                        item_num, total, child_run_id, question_brief
                    ));
                    spawned_ids.push(child_run_id);
                    success_count += 1;
                }
                Err(error) => {
                    item_reports.push(format!(
                        "[{}/{}] ❌ 派发失败：{}",
                        item_num, total, error
                    ));
                    fail_count += 1;
                }
            }
        }

        let plan_notice = if !formal {
            ""
        } else if success_count == 0 {
            "\n本次未启动正式审查，原方案状态保持不变。"
        } else if ctx.checkpoint.submitted_plan.is_none() {
            "\n已启动正式审查。回收意见后用 submit_plan 登记方案，专项咨询可单独用 review_purpose=ad_hoc。"
        } else {
            ""
        };

        if !is_batch {
            if success_count == 1 {
                let child_run_id = &spawned_ids[0];
                let mut stdout = format!(
                    "子审查任务已异步派发，child_run_id: {}。需要结论时调用 wait_jobs(job_ids:[\"{}\"]) 挂起等待，返回值中将直接给出完整审查结论；若先执行其他独立操作，结果也会在后续步骤自动注入。",
                    child_run_id, child_run_id
                );
                if inst.is_mixed_dispatch_format() {
                    stdout = format!("⚠️ 检测到混合格式（同时包含 dispatches 与单发字段），系统已优先采用 dispatches。\n\n{}", stdout);
                }
                DispatchResult { view: None,
                    stdout: format!("{stdout}{plan_notice}"),
                    stderr: String::new(),
                    success: true,
                    route: "child_reviewer:spawned".to_string(),
                }
            } else {
                let err_msg = item_reports.into_iter().next().unwrap_or_else(|| "派发失败".to_string());
                let route = if dispatch_input_incomplete {
                    "child_dispatch:input_incomplete"
                } else {
                    "child_reviewer:rejected_or_failed"
                };
                DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("{err_msg}{plan_notice}"),
                    success: false,
                    route: route.to_string(),
                }
            }
        } else {
            let mut summary = format!(
                "已批量处理 {} 个审查任务派发请求（{} 成功，{} 失败）：\n{}",
                total, success_count, fail_count, item_reports.join("\n")
            );
            if !spawned_ids.is_empty() {
                let ids_formatted: Vec<String> = spawned_ids.iter().map(|id| format!("\"{}\"", id)).collect();
                summary.push_str(&format!(
                    "\n\n已成功派发的审查任务均在后台异步执行；需要结论时调用 wait_jobs(job_ids:[{}]) 挂起等待，或先推进其他独立操作。",
                    ids_formatted.join(", ")
                ));
            }
            if inst.is_mixed_dispatch_format() {
                summary = format!("⚠️ 检测到混合格式（同时包含 dispatches 与单发字段），系统已优先采用 dispatches 批量派发。\n\n{}", summary);
            }
            let breaker_alert = ctx.context.record_batch_dispatch_outcome(success_count > 0);
            if success_count > 0 {
                DispatchResult { view: None,
                    stdout: format!("{summary}{plan_notice}"),
                    stderr: String::new(),
                    success: true,
                    route: format!("child_reviewer:batch:{}ok{}fail", success_count, fail_count),
                }
            } else {
                let mut err = format!("批量审查派发全部失败（共 {} 项）：\n{}", total, item_reports.join("\n"));
                if let Some(alert) = breaker_alert {
                    err = format!("{}\n\n{}", err, alert);
                }
                DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("{err}{plan_notice}"),
                    success: false,
                    route: "child_reviewer:rejected_or_failed".to_string(),
                }
            }
        }
    // --- B2.6 持续监听：注册周期巡检，外部变化以 watch_event 经 durable inbox 自动注入 ---
    }))
}

fn eligible_auto_reviewer(card: &crate::agent::tools::role_manager::RoleCard, disabled: &[String], inputs: Option<&Value>) -> bool {
    !card.is_system && card.enabled && card.allows_kind("reviewer")
        && !crate::agent::tools::role_manager::is_card_disabled_for(disabled, &card.name, "reviewer")
        && crate::agent::tools::role_manager::validate_dispatch_inputs(card, inputs).is_ok()
}

fn apply_plan_evidence_scope(params: &mut Value, ad_hoc: bool, plan_approved: bool, workspace: &Path) {
    let Some(params) = params.as_object_mut() else { return };
    if ad_hoc {
        params.remove("evidence_scope_refs");
        return;
    }
    if plan_approved || params.contains_key("evidence_scope_refs") {
        return;
    }

    let targets = params.get("custom_inputs").and_then(|inputs| inputs.get("target_files"));
    let file_refs = |value: Option<&Value>| {
        value.and_then(Value::as_array).into_iter().flatten()
            .filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()
    };
    let scope = crate::agent::impact_pack::evidence_scope_refs(
        &file_refs(targets), &file_refs(params.get("evidence_refs")), Some(workspace),
    );
    if scope.is_empty() {
        return;
    }
    let scope_str = scope.join(", ");
    let excerpt = params.get("evidence_excerpt").and_then(Value::as_str).unwrap_or_default();
    let excerpt = format!("{excerpt}\n\n【📎 证据范围对账】以下文件被方案引为证据但未列入拟修改目标：{scope_str}");
    params.insert("evidence_excerpt".to_string(), json!(excerpt));
    params.insert("evidence_scope_refs".to_string(), json!(scope));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
    fn failed_direct_dispatch_preserves_the_registered_plan_and_existing_review() {
        use crate::agent::checkpoint::PlanPhase;
        use crate::agent::context::SandwichContext;
        use std::sync::Arc;
        let data = crate::agent::review_team::tests::TestDb::new();
        let app: tauri::App = tauri::Builder::default().any_thread()
            .manage(data.db.clone())
            .manage(Arc::new(tokio::sync::Mutex::new(PluginRegistry::new())))
            .build(tauri::test::mock_context(tauri::test::noop_assets())).unwrap();
        let session = uuid::Uuid::new_v4().to_string();
        let mut context = SandwichContext::new("system".into(), "goal".into());
        let mut cp = AgentCheckpoint::new(session.clone(), &context);
        let plan = crate::agent::types::PlanSubmission {
            plan_summary: "列表更新".into(), target_files: vec!["a.rs".into()],
            intended_verification: "检查列表".into(), ..Default::default()
        };
        crate::agent::plan_submit::record_plan_without_review(&mut cp, &plan, 1).unwrap();
        let (_stop, mut interrupt_rx) = watch::channel(0);
        let (_tx, mut rx) = mpsc::channel(2);
        for phase in [PlanPhase::Exploring, PlanPhase::Reviewing] {
            cp.plan_phase = phase;
            cp.plan_reviewer_consumed = true;
            let item = json!({"role":"missing-role","question":"核对列表","evidence_excerpt":"a.rs"});
            let inst = serde_json::from_value(json!({"tool":"child_reviewer",
                "dispatches":[item, item]})).unwrap();
            let outcome = tauri::async_runtime::block_on(dispatch_child_reviewer(&mut DispatchCtx {
                app: app.handle(), state: &app.state(), registry_state: &app.state(),
                model_routing: &Default::default(), parent_run_id: "run", workspace_dir: &data.root,
                final_session_id: &session, step_id: 2, tool_started_at: Instant::now(),
                context: &mut context, checkpoint: &mut cp, run_machine: &mut AgentRunMachine::new(),
                rx: &mut rx, interrupt_rx: &mut interrupt_rx,
            }, &inst)).unwrap();
            let ArmOutcome::Done(result) = outcome else { panic!("未到达正式派发") };
            assert!(!result.success && result.stderr.contains("原方案状态保持不变"), "{}", result.stderr);
            assert_eq!(cp.plan_phase, phase);
            assert_eq!(cp.plan_reviewer_retry_count, 0);
            assert!(cp.plan_reviewer_consumed && cp.plan_review_batch_id.is_none());
            assert_eq!(crate::agent::plan_gate::submitted_review_active(&cp), phase == PlanPhase::Reviewing);
        }
    }

    #[test]
    fn automatic_reviewer_respects_role_inputs_and_tool_limits() {
        let card = crate::agent::tools::role_manager::RoleCard {
            name: "expert".into(), enabled: true, allowed_kinds: "reviewer".into(),
            input_schema: json!({"fields":[{"name":"scope","field_type":"string","required":true,"description":"review scope"}]}).to_string(),
            execution_defaults: json!({"profile":"reviewer","execution":{"allowed_tools":["read_file"]}}).to_string(),
            ..Default::default()
        };
        assert!(!eligible_auto_reviewer(&card, &[], None));
        let inputs = json!({"scope":"api"});
        assert!(eligible_auto_reviewer(&card, &[], Some(&inputs)));
        let params = crate::agent::tools::role_manager::merge_execution_defaults_for_card(
            &json!({"question":"check","execution":{"allowed_tools":["read_file","write_file"]}}),
            Some("reviewer"), &card,
        ).unwrap();
        assert_eq!(params["execution"]["allowed_tools"], json!(["read_file"]));
    }

    #[test]
    fn ad_hoc_keeps_file_evidence_without_plan_scope_verdicts() {
        let workspace = Path::new("/tmp");
        let original = json!({"evidence_refs":["src/state.rs:42"], "evidence_excerpt":"现场回执"});
        let mut ad_hoc = original.clone();
        apply_plan_evidence_scope(&mut ad_hoc, true, false, workspace);
        assert_eq!(ad_hoc, original);
        ad_hoc["evidence_scope_refs"] = json!(["src/state.rs"]);
        apply_plan_evidence_scope(&mut ad_hoc, true, false, workspace);
        assert_eq!(ad_hoc, original);

        let mut formal = original;
        apply_plan_evidence_scope(&mut formal, false, false, workspace);
        assert_eq!(formal["evidence_scope_refs"], json!(["src/state.rs"]));
        assert!(formal["evidence_excerpt"].as_str().unwrap().contains("证据范围对账"));
    }
}
