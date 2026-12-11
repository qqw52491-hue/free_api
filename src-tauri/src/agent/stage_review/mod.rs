//! 阶段级写入审查：补齐「方案批准后 → 收尾审查前」中段零独立审查的缺口。
//!
//! 自动阶段审查按实际写入阈值触发，分别追踪工具写入及 Shell 探针发现的变更。
//!
//! 拦截语义：blocking_regardless（中间态即错）未解决时拦截写入，解套唯一路径是
//! resume_child 对质撤回；blocking_if_final 只记账带入收尾审查。
//! 基础设施失败（超时/取消）不烧预算且该阶段视为「未审」——计数不清零，会重新触发。

use crate::agent::events::EngineEmit;
use crate::agent::checkpoint::{AgentCheckpoint, PlanExecutionMode, MAX_STAGE_REVIEWS};
use crate::agent::context::SandwichContext;
use crate::agent::router::{self, AgentRouter, ModelRoutingConfig};
use crate::agent::types::AgentInstruction;
use crate::db::DbState;
use serde_json::json;
use std::path::Path;
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

fn stage_review_enabled() -> bool {
    let config_enabled = crate::agent::channel::channel_config_shared()
        .read()
        .ok()
        .and_then(|c| c.stage_review_enabled);
    crate::agent::channel::profile_stage_review_enabled(
        crate::agent::channel::active_gate_profile(),
        config_enabled,
    )
}

/// 阶段审查预算上限：默认常量 5；长任务可通过 FREE_API_STAGE_REVIEW_MAX_ROUNDS 放宽（上限 40）
fn stage_review_budget_max() -> u32 {
    std::env::var("FREE_API_STAGE_REVIEW_MAX_ROUNDS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map(|v| v.clamp(1, 40))
        .unwrap_or(MAX_STAGE_REVIEWS)
}

fn stage_review_max_files() -> u32 {
    let config_max = crate::agent::channel::channel_config_shared()
        .read()
        .ok()
        .and_then(|c| c.stage_review_max_files);
    crate::agent::channel::profile_stage_review_max_files(
        crate::agent::channel::active_gate_profile(),
        config_max,
    )
}

/// Project milestone transitions before applying todo_update. Repeating an
/// already-completed item does not schedule another read-only stage review.
pub(crate) fn milestone_instruction(context: &SandwichContext, instruction: &AgentInstruction) -> AgentInstruction {
    AgentInstruction {
        tool: Some(instruction.get_tool()),
        todo_update: instruction.todo_update.iter().filter(|incoming| {
            !context.todo_list.iter().any(|old| old.id == incoming.id
                && matches!(old.status.trim().to_ascii_lowercase().as_str(), "done" | "completed"))
        }).cloned().collect(),
        ..Default::default()
    }
}

/// Record the transition, rather than consuming it just because a todo is done.
#[cfg(test)]
pub(crate) fn record_milestones(cp: &mut AgentCheckpoint, step: usize, inst: &AgentInstruction) -> bool {
    if cp.stages.stage_review == Some(false) { return false; }
    if cp.stages.stage_review != Some(true) {
        if cp.triage_verdict.as_ref().is_some_and(|v| !v.needs_stage_review()) || !stage_review_enabled() { return false; }
        if cp.plan_mode == PlanExecutionMode::Auto && !crate::agent::plan_gate::formal_plan_required(cp) { return false; }
    }
    let done: Vec<_> = inst.todo_update.iter().filter(|t| matches!(t.status.trim().to_ascii_lowercase().as_str(), "done" | "completed")).cloned().collect();
    if done.is_empty() || cp.stage_review_pending_milestones.iter().any(|(s,_)| *s==step) { return false; }
    cp.stage_review_pending_milestones.push((step, done));
    true
}

pub(crate) fn settle_milestones(cp: &mut AgentCheckpoint, db: &DbState) -> bool {
    let (Some(batch), Some(cutoff)) = (&cp.stage_review_batch_id, cp.stage_review_milestone_cutoff) else { return false; };
    let complete = db.reader().ok().and_then(|c| c.query_row(
        // One logical member can have failed attempts and a successful backup.
        // Wait for all in-flight/unconsumed attempts, then require a valid result
        // for each member. A later technical failure does not revoke an old result.
        // Legacy rows without task_id remain separate; never guess their owner.
        "SELECT COUNT(*)>0 AND SUM(CASE WHEN pending>0 OR delivered=0 THEN 1 ELSE 0 END)=0
         FROM (SELECT COALESCE(task_id,id) AS member,
               SUM(CASE WHEN consumed_at IS NULL OR status IN ('queued','running') THEN 1 ELSE 0 END) AS pending,
               SUM(CASE WHEN status='succeeded' AND consumed_at IS NOT NULL AND error_kind IS NULL THEN 1 ELSE 0 END) AS delivered
               FROM agent_child_runs WHERE batch_id=?1 GROUP BY COALESCE(task_id,id))",
        [batch], |r|r.get::<_,bool>(0)).ok()).unwrap_or(false);
    if complete {
        cp.stage_review_pending_milestones.retain(|(step,_)| *step>cutoff);
        cp.stage_review_milestone_cutoff=None;
    }
    complete
}

/// 返回达到自动阶段审查阈值的原因。
pub fn should_fire(
    checkpoint: &AgentCheckpoint,
    db: &DbState,
    context: &SandwichContext,
    instruction: &AgentInstruction,
    model_routing: &ModelRoutingConfig,
) -> Option<String> {
    if checkpoint.stages.stage_review == Some(false) { return None; }
    let explicitly_enabled = checkpoint.stages.stage_review == Some(true);
    // 任务入口分流判决 stage_review_mode="none" → 阶段审查整体关闭；
    // 注意这只关闭"中段复审"，已判出的 stage blockers 拦截在写入门禁处仍生效。
    if !explicitly_enabled && checkpoint
        .triage_verdict
        .as_ref()
        .is_some_and(|v| !v.needs_stage_review())
    {
        return None;
    }
    // 0. 会话级阶段审查门禁覆盖检查（若为 disabled/none 则直通免审）
    if let Some(ref ovr) = model_routing.stage_reviewer_override.as_ref().filter(|_| !explicitly_enabled) {
        let clean = ovr.trim();
        if clean.eq_ignore_ascii_case("disabled") || clean.eq_ignore_ascii_case("none") {
            return None;
        }
    }
    // 任务正在调用 finish 交付结果时绝不触发异步阶段审查（防止与终态门禁冲突导致自己拦截自己）
    if instruction.get_tool().eq_ignore_ascii_case("finish") {
        return None;
    }
    // 方案批准后介入；Auto 仅对已选方案讨论的复杂任务开放自动里程碑审查
    if !explicitly_enabled && !checkpoint.plan_phase.is_approved() {
        return None;
    }
    if !explicitly_enabled && checkpoint.plan_mode == PlanExecutionMode::Auto
        && !crate::agent::plan_gate::formal_plan_required(checkpoint) {
        return None;
    }
    if !explicitly_enabled && !stage_review_enabled() {
        return None;
    }
    // 已有在途审查或尚有未解决的拦截时，不重复派发（等消费或对质收敛）
    if checkpoint.stage_review_in_flight(db) {
        return None;
    }
    if checkpoint.stage_review_blockers_open > 0 {
        return None;
    }
    if checkpoint.stage_review_budget_used >= stage_review_budget_max() {
        return None;
    }

    // 触发 3（先于 writes_since 早退判定）：shell 批量修改兜底——shell_exec 一条命令可改
    // N 个文件并绕过 write_file 门禁，以 git 探针实测的未覆盖变更数独立兜底
    //（非 git 环境按每次调用计 1，阈值语义不变）。
    let shell_uncovered = checkpoint
        .uncovered_shell_mutations
        .saturating_sub(checkpoint.stage_review_shell_baseline);
    if shell_uncovered >= stage_review_max_files() {
        return Some(format!(
            "自上次阶段审查以来 shell 类工具修改了约 {} 个文件（阈值 {}）",
            shell_uncovered,
            stage_review_max_files()
        ));
    }

    let writes_since = context
        .side_effects
        .len()
        .saturating_sub(checkpoint.stage_review_baseline_side_effects as usize) as u32;

    if writes_since == 0 { return None; }

    // 触发 2：行为兜底——累计写入达到阈值
    if writes_since >= stage_review_max_files() {
        return Some(format!(
            "距上次阶段审查已累计写入 {} 个文件（阈值 {}）",
            writes_since,
            stage_review_max_files()
        ));
    }
    None
}

/// 自动自适应优选审查专家：
/// 1. 若为单审模式（is_committee = false）：
///    - 若启用的审查专家只有 1 位，自动挂载该专家；
///    - 若有多位，根据改动文件类型（前端 vs 后端）匹配对应 1 位专家；
///    - 若无审查专家，返回空 Vec 走系统默认异构对抗模型兜底。
/// 2. 若为联合会审模式（is_committee = true）：
///    - 根据改动文件类型挑选匹配专家并发派发，硬性上限 3 位（防 Token 爆炸）。
fn resolve_adaptive_reviewer_cards(
    db: &DbState,
    context: &SandwichContext,
    disabled_cards: &[String],
    is_committee: bool,
    recommended: &[String],
    allowed: impl Fn(&crate::agent::tools::role_manager::RoleCard) -> bool,
) -> Vec<crate::agent::tools::role_manager::RoleCard> {
    let review_inputs_available = |card: &crate::agent::tools::role_manager::RoleCard| {
        allowed(card) && crate::agent::review_team::review_inputs_available(card)
    };
    if let Some(primary) =
        crate::agent::review_team::recommended_primary_where(db, recommended, disabled_cards, review_inputs_available)
    {
        crate::agent::review_team::review_team_where(
            db,
            context,
            &[],
            disabled_cards,
            is_committee,
            Some(primary),
            review_inputs_available,
        )
    } else {
        crate::agent::review_team::select_review_cards(
            db,
            context,
            &[],
            disabled_cards,
            is_committee,
            review_inputs_available,
        )
    }
}

fn select_stage_cards(
    db: &DbState,
    context: &SandwichContext,
    checkpoint: &AgentCheckpoint,
    model_routing: &ModelRoutingConfig,
    allowed: impl Fn(&crate::agent::tools::role_manager::RoleCard) -> bool,
) -> Option<Vec<crate::agent::tools::role_manager::RoleCard>> {
    if checkpoint.stages.stage_review == Some(false) {
        return None;
    }
    // 1. 检查会话级是否有指定的审查官角色卡，未硬性指定时自适应从启用专家中匹配
    let (is_explicit_override, explicit_card) =
        if let Some(ref ovr) = model_routing.stage_reviewer_override {
            let clean = ovr.trim();
            if clean.eq_ignore_ascii_case("disabled") || clean.eq_ignore_ascii_case("none") {
                if checkpoint.stages.stage_review == Some(true) {
                    (false, None)
                } else {
                    return None;
                }
            } else if !clean.is_empty()
                && !clean.eq_ignore_ascii_case("default")
                && !clean.eq_ignore_ascii_case("follow_global")
                && !clean.eq_ignore_ascii_case("auto")
            {
                if crate::agent::tools::role_manager::is_card_disabled_for(
                    &model_routing.disabled_role_cards,
                    clean,
                    "reviewer",
                ) {
                    (false, None)
                } else {
                    match crate::agent::tools::role_manager::resolve_enabled_card(db, clean) {
                        Ok(Some(card)) if card.allows_kind("reviewer") => (true, Some(card)),
                        _ => (false, None),
                    }
                }
            } else {
                (false, None)
            }
        } else {
            (false, None)
        };

    // 会话级硬性指定单张卡片时：指定单人优先，committee 自动失效
    let role_cards = if is_explicit_override {
        explicit_card.into_iter().collect()
    } else {
        resolve_adaptive_reviewer_cards(
            db,
            context,
            &model_routing.disabled_role_cards,
            model_routing.stage_review_committee,
            checkpoint
                .triage_verdict
                .as_ref()
                .map(|v| v.stage_review_roles.as_slice())
                .unwrap_or(&[]),
            allowed,
        )
    };

    Some(role_cards)
}

fn stage_cards_with_available_inputs(
    cards: Vec<crate::agent::tools::role_manager::RoleCard>,
    explicit: Option<&str>,
) -> Result<(Vec<crate::agent::tools::role_manager::RoleCard>, Vec<String>), String> {
    let mut available = Vec::new();
    let mut notices = Vec::new();
    for card in cards {
        if let Err(error) = crate::agent::tools::role_manager::validate_dispatch_inputs(&card, None) {
            if explicit.is_some_and(|name| name.trim() == card.name) {
                return Err(format!("阶段审查缺少指定角色所需输入：{error}"));
            }
            notices.push(format!("阶段审查跳过角色 {}：{error}", card.name));
        } else {
            available.push(card);
        }
    }
    Ok((available, notices))
}

fn record_stage_dispatch(
    checkpoint: &mut AgentCheckpoint,
    context: &SandwichContext,
    batch_id: &str,
    child_run_id: &str,
    envelope: &crate::agent::protocol::DispatchEnvelope,
) {
    checkpoint.reviewer_dispatches.insert(
        child_run_id.to_owned(),
        crate::agent::child_reviewer::PlanReviewerDispatchSnapshot::from_envelope(envelope),
    );
    if checkpoint.stage_review_batch_id.as_deref() == Some(batch_id) {
        return;
    }
    checkpoint.stage_review_batch_id = Some(batch_id.to_owned());
    checkpoint.stage_review_milestone_cutoff = checkpoint.stage_review_pending_milestones
        .last().map(|(step, _)| *step);
    checkpoint.stage_review_budget_used += 1;
    checkpoint.stage_review_shell_baseline = checkpoint.uncovered_shell_mutations;
    checkpoint.stage_review_baseline_side_effects = context.side_effects.len() as u32;
}

/// 派发一次阶段审查。宿主分别提供完整父任务目标和阶段证据包，
/// reviewer 走自适应专家挂载或跨家族异构模型优选。在联合会审模式下，并发唤起多位专家。
pub async fn dispatch(
    app: &AppHandle,
    db: &DbState,
    parent_run_id: &str,
    session_id: &str,
    workspace: &Path,
    checkpoint: &mut AgentCheckpoint,
    context: &SandwichContext,
    model_routing: &ModelRoutingConfig,
    step_id: usize,
    inherit_parent_context: bool,
    interrupt_rx: watch::Receiver<u64>,
) -> Result<(), String> {
    use crate::agent::review_team::{ReviewModels, NO_REVIEW_MODEL};
    let routing = AgentRouter::route_for_role(
        context, model_routing, step_id, router::roles::REVIEWER,
    );
    let models = ReviewModels::load(db, session_id, &model_routing.disabled_role_cards)?;
    let (default_model, cross_family_note) = models.default_model(db, model_routing, &routing.model_id)?;
    let Some(role_cards) = select_stage_cards(db, context, checkpoint, model_routing,
        |card| models.model_for_role(Some(card), &default_model, model_routing).is_some()) else {
        return Ok(());
    };
    let (role_cards, notices) = stage_cards_with_available_inputs(
        role_cards, model_routing.stage_reviewer_override.as_deref(),
    )?;
    for notice in notices {
        let _ = app.emit_agent_log(&session_id, notice);
    }
    let role_models = role_cards.iter().map(|card| {
        models.model_for_role(Some(card), &default_model, model_routing).ok_or(NO_REVIEW_MODEL)
    }).collect::<Result<Vec<_>, _>>()?;
    let base_reviewer = if role_cards.is_empty() {
        let model = models.model_for_role(None, &default_model, model_routing).ok_or(NO_REVIEW_MODEL)?;
        crate::agent::review_control::ensure_allowed(db, session_id, model)?;
        Some(model)
    } else {
        None
    };

    // 新一轮阶段审查重置拦截状态（final_only 跨阶段累加 carry-over 到收尾审查，不可清空）
    checkpoint.clear_stage_review_blockers();

    // 保留写方线索，不生成自动消费点清单或裁决 refs。
    let write_context = if crate::agent::impact_pack::write_context_enabled() {
        crate::agent::reviewer_gatekeeper::GitBaseline::capture(workspace)
            .collect_git_diff(workspace)
            .map(|(d, _)| crate::agent::impact_pack::build_write_context_from_diff(workspace, &d))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut extras = stage_extra_sections(db, session_id);
    if !write_context.is_empty() {
        extras.push(write_context.clone());
    }

    let stage_prefix = context.last_parent_request_prefix.as_deref()
        .filter(|prefix| inherit_parent_context && prefix.belongs_to(context))
        .map(|prefix| prefix.clone().record_plan_scope(context, session_id).for_stage_review())
        .filter(|prefix| prefix.for_plan(context, session_id, workspace));
    let source_pair = crate::agent::reviewer_gatekeeper::explicit_review_source_pair(
        context, workspace, session_id, stage_prefix.as_ref(),
    );
    let stage_reuse = stage_prefix.as_ref().map(|prefix| {
        let (full, compact) = source_pair.clone().unwrap_or_default();
        crate::agent::task_context::PlanReviewReuse {
            prefix: prefix.clone(), full_evidence: full, compact_evidence: compact,
        }
    });
    let source_context = source_pair.as_ref().map(|(full, _)| full.as_str()).unwrap_or("");

    if let Some(model_to_use) = base_reviewer {
        let evidence = build_stage_evidence(context, workspace, None, &extras);
        let question = "阶段级写入审查：审查当前阶段变更是否满足阶段目标且无 blocking 缺陷".to_string();
        let params = json!({
            "role": "stage_reviewer",
            "role_label": "🛡️ 阶段综合审查官",
            "model": &model_to_use,
            "question": question,
            "evidence_excerpt": evidence,
            "specialized_context": source_context,
            "parent_workflow_context": crate::agent::review_team::parent_workflow_context(checkpoint),
            "parent_task_goal": context.effective_goal(),
        });

        let stage_batch_id = format!("stage-batch-{}-{}", checkpoint.step_id, uuid::Uuid::new_v4());
        let envelope = crate::agent::protocol::DispatchEnvelope::reviewer(
            parent_run_id,
            session_id,
            model_to_use,
            params,
        )
        .with_task_id(format!("stage_review_{}", checkpoint.step_id))
        .with_purpose("stage_review")
        .with_batch_id(stage_batch_id.clone())
        .with_tier(&routing.tier.to_string())
        .with_effort(model_routing.reasoning_effort_for(&routing.tier));

        let child_run_id = envelope
            .dispatch_with_plan_reuse(Some(app.clone()), db, workspace, interrupt_rx, stage_reuse.as_ref())
            .await?;

        record_stage_dispatch(checkpoint, context, &stage_batch_id, &child_run_id, &envelope);

        let note_text = cross_family_note.filter(|_| model_to_use == default_model)
            .map(|note| format!("：{note}")).unwrap_or_default();
        let _ = app.emit_agent_log(
            &session_id,
            format!("📋 阶段审查已派发 ({}){}", child_run_id, note_text),
        );
        return Ok(());
    }

    // 挂载专家审查（单审或多专家联合会审并发派发）
    // 同批专家共享 batch_id：台账可按批联查这批审查的全部成本与交付
    let stage_batch_id = format!("stage-batch-{}-{}", checkpoint.step_id, uuid::Uuid::new_v4());
    let mut dispatched_run_ids = Vec::new();
    let mut launch_failures = Vec::new();
    for (card, model_to_use) in role_cards.iter().zip(role_models) {
        let focus_context = {
            let domains = card.parse_focus_domains();
            if !domains.is_empty() {
                crate::agent::context_collector::assemble_focus_context(
                    &domains,
                    workspace,
                    None,
                    None,
                )
                .await
            } else {
                None
            }
        };

        let evidence = build_stage_evidence(context, workspace, focus_context.as_deref(), &extras);
        let question = format!(
            "阶段级写入审查（专家角色：{}）：审查当前阶段变更是否满足阶段目标、无 blocking 缺陷并符合角色规范",
            card.label
        );
        let params = json!({
            "role": card.name,
            "role_label": card.label,
            "host_role_model_locked": card.locked_model().is_some(),
            "model": &model_to_use,
            "question": question,
            "evidence_excerpt": evidence,
            "specialized_context": source_context,
            "parent_workflow_context": crate::agent::review_team::parent_workflow_context(checkpoint),
            "parent_task_goal": context.effective_goal(),
        });

        let params = match crate::agent::tools::role_manager::merge_execution_defaults_for_card(&params, Some("reviewer"), card) {
            Ok(params) => params,
            Err(error) => {
                let _ = app.emit_agent_log(&session_id, format!("{} 的角色配置无效：{error}", card.label));
                continue;
            }
        };

        let mut envelope = crate::agent::protocol::DispatchEnvelope::reviewer(
            parent_run_id,
            session_id,
            model_to_use,
            params,
        )
        .with_task_id(format!("stage_review_{}_{}", checkpoint.step_id, card.name))
        .with_purpose("stage_review")
        .with_batch_id(stage_batch_id.clone())
        .with_tier(&routing.tier.to_string())
        .with_effort(model_routing.reasoning_effort_for(&routing.tier));

        let persona = crate::agent::tools::role_manager::persona_block(card)
            + &crate::agent::tools::role_manager::skills_block(db, card, Some(workspace));
        if !persona.is_empty() {
            envelope = envelope.with_persona(persona);
        }
        if let Some(schema) = card.parse_custom_schema() {
            envelope = envelope.with_custom_schema(schema);
        }

        let child_run_id = match envelope.dispatch_with_plan_reuse(Some(app.clone()), db, workspace, interrupt_rx.clone(), stage_reuse.as_ref()).await {
            Ok(id) => id,
            Err(error) => {
                let notice = format!("{} 未启动：{error}", card.label);
                let _ = app.emit_agent_log(&session_id, &notice);
                launch_failures.push(notice);
                continue;
            }
        };
        record_stage_dispatch(checkpoint, context, &stage_batch_id, &child_run_id, &envelope);
        dispatched_run_ids.push(child_run_id.clone());

        let _ = app.emit_agent_log(
            &session_id,
            format!("📋 阶段审查已派发 ({}) (挂载专家: {})", child_run_id, card.label),
        );
    }
    if dispatched_run_ids.is_empty() {
        if !launch_failures.is_empty() {
            return Err(launch_failures.join("；"));
        }
        return Err("本轮阶段审查没有启动可用成员；用户排除的模型未重新派发，尚无新的阶段审查结论。".into());
    }

    if dispatched_run_ids.len() > 1 {
        let _ = app.emit_agent_log(
            &session_id,
            format!("👥 联合会审已启动：共唤起 {} 位审查专家并发把关", dispatched_run_ids.len()),
        );
    }

    Ok(())
}

/// 阶段审查补充材料：会话 tmp 产物清单 + 执行轨迹摘要（与终审同源复用）。
/// 阶段审查不止看 diff——中途产物存在性、"声称跑过的验证"是否真跑过，
/// 在阶段层就该进审查视野；拿不到则略过（非致命材料）。
/// 产物清单起点取本会话创建后的第一次 LLM 调用时间：fork/新会话的 tmp 会带着源会话遗留的产物
/// （实测混入 deep_space_beacon 等旧目录，导致审查员审错对象），这些文件的修改时间
/// 都早于首次调用，只列其后产生/修改的文件；查不到则退回全量。
pub(crate) fn stage_extra_sections(db: &DbState, session_id: &str) -> Vec<String> {
    let mut extras = Vec::new();
    // created_at 是 RFC3339 文本；只取"会话创建之后"的首次调用——fork 会把源会话的
    // 历史调用连同 tmp 一起复制过来，那些旧调用时间早于新会话创建时间，不能当起点。
    let first_call: Option<String> = db.0.lock().ok().and_then(|conn| {
        conn.query_row(
            "SELECT MIN(c.created_at) FROM agent_llm_calls c WHERE c.session_id = ?1 \
             AND c.created_at > COALESCE((SELECT created_at FROM chat_sessions WHERE id = ?1), '')",
            rusqlite::params![session_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
    });
    let epoch = first_call
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
        .map(|d| d.with_timezone(&chrono::Utc))
        .unwrap_or_else(|| chrono::DateTime::<chrono::Utc>::from(std::time::UNIX_EPOCH));
    if let Some(m) =
        crate::agent::reviewer_gatekeeper::collect_session_tmp_manifest(session_id, epoch)
    {
        extras.push(m);
    }
    if let Some(t) = crate::agent::reviewer_gatekeeper::collect_step_trace_digest(db, session_id) {
        extras.push(t);
    }
    extras
}

/// Collect production materials, then delegate budgeting to task_context.
/// Stage plan, each evidence index and diff have independent allocations within
/// the existing 6000-character transport. Full parent goal is a separate message;
/// raw logs and diffs remain available through scoped read-only evidence tools.
fn build_stage_evidence(
    context: &SandwichContext,
    workspace: &Path,
    focus_context: Option<&str>,
    extra_sections: &[String],
) -> String {
    let todos = context.todo_list.iter().map(|t|format!("- [{}] {} ({})",t.status,t.description,t.id)).collect::<Vec<_>>().join("\n");
    let diff = crate::agent::reviewer_gatekeeper::GitBaseline::capture(workspace)
        .collect_git_diff(workspace).map(|(diff,_)|diff).unwrap_or_else(||"（无法获取 git diff）".into());
    let reports: Vec<_> = context.side_effects.iter().skip(context.inherited_side_effects_count)
        .rev().filter_map(|effect| effect.model_report.as_ref()).take(4).collect();
    if reports.is_empty() {
        return crate::agent::task_context::stage(&todos, extra_sections, focus_context, &diff);
    }
    let mut lines = vec!["执行模型补报的 Shell 变更，请核对引用回执。".to_owned()];
    lines.extend(reports.into_iter().map(|report| format!(
        "- 原回执 {}{} · {}",
        report.output_id,
        report.verification_output_id.as_ref().map(|id| format!("，核对回执 {id}")).unwrap_or_default(),
        report.description.chars().take(80).collect::<String>(),
    )));
    let mut extras = vec![lines.join("\n")];
    extras.extend_from_slice(extra_sections);
    crate::agent::task_context::stage(&todos, &extras, focus_context, &diff)
}

/// 阶段审查回执处理结果：模型可见摘要 + 待结算退款标记。
/// refund_pending 的语义见 settle_stage_review_refund：退款必须在批循环
/// 结束后统一结算，循环内逐条结算会因后续专家的 run_ids 尚未移除而误判在途。
pub struct StageReceiptOutcome {
    pub note: String,
    pub refund_pending: bool,
}

/// 模型可见的审查正文：统计只说明数量，不能替代缺陷证据和对质裁决。
/// 直接投影已接收字段，不推断缺失内容、不改裁决或截掉修复依据。
fn append_stage_review_details(
    text: &mut String,
    receipt: &crate::agent::protocol::DeliveryReceipt,
) {
    text.push_str(&format!("\n【本次审查正文】\n置信度: {}", receipt.confidence()));
    if let Some(routing) = receipt.routing() {
        text.push_str(&format!("\n建议路由: {}", routing));
    }
    let delivery = receipt.as_reviewer_delivery();
    let findings = receipt.findings();
    if findings.is_empty() {
        text.push_str("\n本次未附具体发现（不代表此前异议已撤回）。");
    }
    for finding in &findings {
        text.push_str(&format!("\n- [{}] severity={} finality={}",
            finding.id, finding.severity,
            if finding.finality.is_empty() { "regardless（缺省）" } else { &finding.finality }));
        if delivery.as_ref().is_some_and(|d| d.withdrawn_findings.contains(&finding.id)) {
            text.push_str("（本次已撤回）");
        }
        for (label, value) in [
            ("位置", &finding.location),
            ("当前实现", &finding.current),
            ("问题与依据", &finding.why),
            ("修改建议", &finding.suggestion),
            ("证据强度", &finding.evidence_strength),
        ] {
            if !value.is_empty() {
                text.push_str(&format!("\n  {}: {}", label, value));
            }
        }
    }
    if let Some(delivery) = &delivery {
        if !delivery.withdrawn_findings.is_empty() {
            text.push_str(&format!("\n本次撤回异议: {}", delivery.withdrawn_findings.join(", ")));
        }
        if !delivery.objection_verdicts.is_empty() {
            text.push_str("\n【对质逐项裁决】");
            for verdict in &delivery.objection_verdicts {
                text.push_str(&format!("\n- [{}] {}\n  裁决理由: {}",
                    verdict.finding_id, verdict.verdict, verdict.reason));
            }
        }
        if !delivery.evidence_refs.is_empty() {
            text.push_str("\n【审查证据引用】");
            for reference in &delivery.evidence_refs {
                text.push_str(&format!("\n- {}", reference));
            }
        }
    }
    let missing = receipt.missing_evidence();
    if !missing.is_empty() {
        text.push_str("\n【审查披露的证据缺口】");
        for item in &missing {
            text.push_str(&format!("\n- {}", item));
        }
    }
}

/// 消费阶段审查交付回执（成功或基础设施失败均走这里）。
/// oracle_index：宿主判分「下一未解阶段」索引（None = 无 oracle 场景）。
/// blockers>0 时记录出生索引，供僵尸 blocker 清账判定。
/// 单一事实源：主循环自动注入与 wait_jobs 手动收取都经 reducer 汇聚到本函数。
pub fn apply_stage_receipt(
    checkpoint: &mut AgentCheckpoint,
    db: &DbState,
    receipt: &crate::agent::protocol::DeliveryReceipt,
    oracle_index: Option<u32>,
) -> StageReceiptOutcome {
    let source = crate::agent::checkpoint::ReviewDeliverySource::from_run(db, &receipt.child_run_id);
    if source.batch_id.is_some() && checkpoint.stage_review_batch_id != source.batch_id {
        return StageReceiptOutcome { note: "该回执属于旧阶段批次，保留历史，不更新当前阶段阻塞。".into(), refund_pending: false };
    }
    // 对质判定由台账 purpose='rebuttal' 盖章承担（resume 落库时盖戳），
    // 不再需要 checkpoint 维护"当前对质指针"
    let was_rebuttal = checkpoint.is_rebuttal_run(db, &receipt.child_run_id);
    let parsed_kind = receipt
        .error_kind
        .as_deref()
        .map(crate::agent::types::ChildErrorKind::parse);

    // 对质子任务技术性失败特判（须先于通用 infra 分支与完成登记）：
    // 审查员输出非法 = 未产生有效裁决。原 blocking 异议必须保留——不能因
    // 空 findings 误清账（那会把"审查员失联"当成"异议撤回"）；不计对质拒
    // 撤回次数、不退还阶段次数；允许重新 resume_child 对质，或等宿主判分
    // 越过该阶段自动清账。
    if was_rebuttal
        && parsed_kind == Some(crate::agent::types::ChildErrorKind::InvalidOutput)
    {
        return StageReceiptOutcome {
            note: "⚖️ 对质子任务技术性失败（审查员输出非法，未产生有效裁决）：原 blocking 异议保留，可重新 resume_child 对质，或等宿主判分越过该阶段自动清账。".to_string(),
            refund_pending: false,
        };
    }

    // 基础设施失败：该阶段视为「未审」，会重新触发。
    // 退款不在此内联结算——标记 refund_pending 由调用方批后统一 settle。
    if !receipt.is_success() {
        return StageReceiptOutcome {
            note: "⚠️ 阶段审查任务未正常完成。该阶段视为未审，累计写入达到阈值后将自动重审。".to_string(),
            refund_pending: true,
        };
    }

    // 基线已在派发时记录（见 dispatch）；此处不得用当前台账长度覆盖，
    // 否则派发后、消费前的写入会被错误标记为已覆盖。派发后的新写入计入
    // writes_since，由下一次触发（todo 推进/文件数阈值）安排复检。
    let new_blockers = receipt.stage_blocking_open();
    let ownership_note = checkpoint.record_stage_review_receipt(db, receipt, was_rebuttal);

    // 僵尸 blocker 治理：记录出生阶段索引（无 blocker 时清空，避免陈旧索引干扰）
    if checkpoint.stage_review_blockers_open > 0 {
        checkpoint.stage_review_blocker_stage = oracle_index;
    } else if !checkpoint.stage_review_in_flight(db) {
        checkpoint.stage_review_blocker_stage = None;
    }

    // 当前移交项由带来源的观察视图更新，不能再次把本次原始文字累加回去。
    checkpoint.stage_review_final_only.sort();
    checkpoint.stage_review_final_only.dedup();

    let (added, withdrawn, maintained) = receipt.objection_stats();
    checkpoint.review_total_withdrawn += withdrawn;
    checkpoint.review_total_maintained += maintained;

    let in_flight_remaining = checkpoint.stage_review_in_flight_remaining(db);
    let committee_suffix = if in_flight_remaining > 0 {
        format!("（联合会审仍在途，剩余 {} 位专家）", in_flight_remaining)
    } else {
        String::new()
    };

    let mut text = format!(
        "📊 阶段审查完成: 本次 blocking {} 条 / 累计 blocking_regardless 未解决 {} 条 / final_only 记账 {} 条；异议动态: 新增 {} / 撤回 {} / 维持 {}；成本: 输入 {} / 输出 {} tokens, 耗时 {}ms。{}",
        new_blockers,
        checkpoint.stage_review_blockers_open,
        checkpoint.stage_review_final_only.len(),
        added,
        withdrawn,
        maintained,
        receipt.prompt_tokens,
        receipt.completion_tokens,
        receipt.duration_ms,
        committee_suffix
    );
    if was_rebuttal {
        text.push_str("（对质复检结论）");
    }
    text.push_str(&ownership_note);
    append_stage_review_details(&mut text, receipt);
    if checkpoint.stage_review_blockers_open > 0 {
        text.push_str(&format!(
            "\n🚨 后续写入已被拦截。已有新证据可用 resume_child 逐项复核；认可问题但修复写入也受阻时，可通过 ask_human（kind: stage_review_arbitration）说明情况请求裁决（child_run_id 见门禁提示）。"
        ));
    }
    if !checkpoint.stage_review_final_only.is_empty() {
        text.push_str("\n【final_only 记账（最终交付前必须解决）】");
        for line in &checkpoint.stage_review_final_only {
            text.push_str(&format!("\n- {}", line));
        }
    }
    StageReceiptOutcome {
        note: text,
        refund_pending: false,
    }
}

/// 兼容老接口：将 ChildReviewResult 转换为 DeliveryReceipt 交付回执后处理
pub fn apply_stage_result(
    checkpoint: &mut AgentCheckpoint,
    db: &DbState,
    result: &crate::agent::child_reviewer::ChildReviewResult,
    oracle_index: Option<u32>,
) -> StageReceiptOutcome {
    let receipt: crate::agent::protocol::DeliveryReceipt = result.clone().into();
    apply_stage_receipt(checkpoint, db, &receipt, oracle_index)
}

#[cfg(test)]
mod tests;
