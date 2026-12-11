//! submit_plan 编排：结构化方案提交 → Tech Lead 审查派发的一次性状态转换。
//!
//! 从 loop_runner 拆出：该处理器自成一条完整编排链（适用性预检 → 结构校验 →
//! 角色卡解析 → 证据包组装 → spawn → checkpoint 一致提交），与工具派发主链解耦。

use crate::agent::checkpoint::AgentCheckpoint;
use crate::agent::types::DispatchResult;
use crate::db::DbState;
use serde_json::json;
use std::path::Path;
use tauri::AppHandle;
use tokio::sync::watch;
mod team;

/// Requested versus effective policy is part of the plan under review, not a
/// hidden executor setting. A reviewer's approval does not grant self-waiver.
fn review_policy_inputs(
    cp: &AgentCheckpoint,
    sub: &crate::agent::types::PlanSubmission,
) -> serde_json::Value {
    let mut effective = cp.triage_verdict.clone();
    if let Some(v) = effective.as_mut() {
        v.apply_plan_review_overrides(&sub.final_review_mode, &sub.stage_review_mode);
    }
    json!({
        "requested": {
            "final_review_mode": sub.final_review_mode,
            "stage_review_mode": sub.stage_review_mode,
        },
        "before": cp.triage_verdict.as_ref().map(|v| json!({
            "final_review_mode": v.final_review_mode,
            "stage_review_mode": v.stage_review_mode,
        })),
        "effective": effective.as_ref().map(|v| json!({
            "final_review_mode": v.final_review_mode,
            "stage_review_mode": v.stage_review_mode,
        })),
        "stages": cp.stages,
        "plan_mode": cp.plan_mode,
        "entry_assessment": cp.triage_verdict.as_ref().map(|v| json!({
            "route": v.route,
            "quality_complexity": v.quality_complexity,
            "coordination_scope": v.coordination_scope,
            "evidence_policy": v.evidence_policy,
        })),
        "guidance": "请审查审查方式是否覆盖任务目标、实际验证与未覆盖项。模型提出的免终审/免阶段审查不自动生效；降低独立审查强度须由人类通过固定环节配置或已有仲裁入口决定，方案批准不代替该授权。",
    })
}

/// submit_plan 编排：校验 → 组装 Tech Lead 证据包 → spawn（唯一可失败的外部副作用）
/// → 成功后由 checkpoint.commit_plan_submission 一次合并全部状态。
/// 人工审批与审查同时开启时，派发失败会保存明确标记的未审方案，供人工仲裁；其他失败不改变方案状态。
#[allow(clippy::too_many_arguments)]
pub async fn handle_submit_plan(
    app: &AppHandle,
    db: &DbState,
    model_routing: &crate::agent::router::ModelRoutingConfig,
    parent_run_id: &str,
    workspace_dir: &Path,
    final_session_id: &String,
    step_id: usize,
    submission: &crate::agent::types::PlanSubmission,
    context: &mut crate::agent::context::SandwichContext,
    checkpoint: &mut AgentCheckpoint,
    interrupt_rx: watch::Receiver<u64>,
) -> DispatchResult {
    let reject = |stderr: String, route: &str| DispatchResult { view: None,
        success: false,
        stdout: String::new(),
        stderr,
        route: route.to_string(),
    };

    // ---- 适用性门禁（纯 checkpoint 判定）----
    let is_revision = checkpoint.plan_phase.is_approved();
    if let Some(reason) =
        crate::agent::plan_gate::submit_plan_rejection(checkpoint, submission)
    {
        let route = if reason.contains("审查轮数已达上限") {
            "plan_gatekeeper:reviewer_retry_limit"
        } else if reason.contains("在途") {
            "plan_liveness:submit_plan_in_flight"
        } else {
            "plan_liveness:submit_plan_not_applicable"
        };
        return reject(reason, route);
    }
    if checkpoint.stages.plan == Some(false) || checkpoint.stages.plan_review == Some(false)
        || (checkpoint.plan_mode == crate::agent::checkpoint::PlanExecutionMode::PlanApproval
            && checkpoint.stages.plan_review != Some(true)) {
        return record_plan_without_review(checkpoint, submission, step_id).unwrap_or_else(|error|reject(error,"plan_liveness:submit_plan_invalid"));
    }
    // DB 在途守卫：崩溃孤儿行（spawn 成功但批次未注册）也要挡住重复提交
    if crate::agent::child_reviewer::has_running_plan_children(db, parent_run_id) {
        // 披露可并行路径而非只指 wait_jobs：子任务结论产出后主循环自动注入，
        // 有未完成待办时干等是纯烧 token（实测单场 21 次串行轮询）。
        let open_todos = context
            .todo_list
            .iter()
            .filter(|t| t.status == "pending" || t.status == "in_progress")
            .count();
        let parallel_hint = if open_todos > 0 {
            format!("当前还有 {} 项未完成待办可并行推进；", open_todos)
        } else {
            String::new()
        };
        return reject(
            format!(
                "【⚠️ submit_plan 已拒绝】仍有子任务在后台运行。{}子任务结论产出后会自动注入上下文——可先推进独立工作，或调用 wait_jobs 挂起等待收取结论。",
                parallel_hint
            ),
            "plan_liveness:submit_plan_in_flight",
        );
    }

    let review_policy = review_policy_inputs(checkpoint, submission);

    // ---- Auto 模式策略预检：submit_plan 兼任「报方案拿判定」通道 ----
    // 判定前置为正常工具结果：FastPass 直接落账放行（不派审查——白名单文件
    // 烧一轮 tech_lead 是纯浪费）；Escalate 切换为交叉审查模式并落入下方既有
    // 派发链（自动开启审查）；Block 直接拒绝。写入处门禁仍兜底——此处只是把
    // 「撞上才知道要审查」换成「报方案时拿到判定回执」。
    if checkpoint.plan_mode == crate::agent::checkpoint::PlanExecutionMode::Auto {
        if let Some(verdict) = auto_policy_for_review_mode(checkpoint, submission, workspace_dir,
            step_id, model_routing.stage_review_committee) {
            return verdict;
        }
        // Escalate：auto_policy_verdict 已把模式切换为 CrossReview，
        // 落入下方既有校验与 Tech Lead 派发链。
    }

    // ---- 结构校验：方案必须带来源证据，防止空想方案进入审查 ----
    // 证据强度由任务入口分流判决驱动（evidence_policy=none/source_refs 时允许空证据），
    // 无判决默认要求证据（旧行为）。
    let evidence_required = checkpoint
        .triage_verdict
        .as_ref()
        .map_or(true, |v| v.evidence_required());
    let (target_files, evidence_refs) =
        match crate::agent::plan_gate::validate_plan_submission(submission, evidence_required) {
            Ok(validated) => validated,
            Err(reason) => return reject(reason, "plan_liveness:submit_plan_invalid"),
        };

    if let Some(v) = checkpoint.triage_verdict.as_mut() {
        v.apply_plan_review_overrides(&submission.final_review_mode, &submission.stage_review_mode);
    }
    if review_policy["requested"] != review_policy["effective"] {
        context.add_host_feedback(&format!("【审查配置】请求值与生效值见 {}。空值或非法值不覆盖，免审/减审申请不自动放宽已有配置；按生效值和固定开关执行，确需放宽时交人工决定。", review_policy));
    }
    // ---- 组装 Tech Lead 评审证据包 ----
    // 契约约束：child_reviewer.question 拒绝一切控制字符（含 \n），必须单行；
    // 多行证据包走 evidence_excerpt（仅长度校验，允许换行）。
    let flatten = |raw: &str| -> String {
        raw.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
    };
    let discussion_round = if is_revision { 1 } else { checkpoint.plan_reviewer_retry_count + 1 };
    let summary_flat: String = flatten(submission.plan_summary.trim())
        .chars()
        .take(400)
        .collect();
    // 修订轮上下文共享：被取代的已批准方案 + 前轮裁决一并交给 Tech Lead，
    // 审查者在既有讨论基础上裁决"变更是否成立"，而不是零起点重审。
    let superseded_summary: Option<String> = if is_revision {
        checkpoint.submitted_plan.as_ref().map(|p| {
            let s: String = p.plan_summary.trim().chars().take(800).collect();
            s
        })
    } else {
        None
    };
    let question: String = if is_revision {
        format!("【方案修订评审·第 {} 轮】{}", discussion_round, summary_flat)
    } else {
        format!("【方案评审·第 {} 轮】{}", discussion_round, summary_flat)
    }
    .chars()
    .take(1900)
    .collect();
    let questions: String = flatten(&submission.open_questions.join("；")).chars().take(600).collect();
    let verification: String = flatten(submission.intended_verification.trim()).chars().take(600).collect();
    let focus = format!("【审查重点（方案提出，可质疑或补充）】未决问题：{}；预期验证：{}；{}",
        if questions.is_empty() { "未提供" } else { &questions },
        if verification.is_empty() { "未提供" } else { &verification }, question);
    let question: String = focus.chars().take(1900).collect();

    let mut evidence_excerpt = format!("【宿主审查配置（完整）】{}\n", review_policy);
    evidence_excerpt.push_str(&format!(
        "方案摘要：{}\n根因假设：{}\n拟修改文件：{}",
        submission.plan_summary.trim(),
        if submission.root_cause.trim().is_empty() {
            "（未填写）"
        } else {
            submission.root_cause.trim()
        },
        if target_files.is_empty() {
            "（无：声明为纯分析/只读交付，不产生文件改动）".to_string()
        } else {
            target_files.join(", ")
        },
    ));
    if !submission.assumptions.is_empty() {
        evidence_excerpt.push_str(&format!("\n关键假设：{}", submission.assumptions.join("；")));
    }
    if !submission.open_questions.is_empty() {
        evidence_excerpt.push_str(&format!(
            "\n未决问题：{}",
            submission.open_questions.join("；")
        ));
    }
    if !submission.intended_verification.trim().is_empty() {
        evidence_excerpt.push_str(&format!(
            "\n预期验证方式：{}",
            submission.intended_verification.trim()
        ));
    }
    if !submission.risk_level.trim().is_empty() {
        evidence_excerpt.push_str(&format!("\n自评风险等级：{}", submission.risk_level.trim()));
    }
    if is_revision {
        let prev_verdict = checkpoint
            .plan_review_deliveries
            .values()
            .find_map(|d| d.get_extra_str("decision"))
            .map(|s| s.to_string())
            .unwrap_or_else(|| "（无前轮裁决记录）".to_string());
        evidence_excerpt.push_str(&format!(
            "\n\n【方案修订轮】本提交取代此前已批准方案。修订理由：{}\n被取代方案摘要：{}\n前轮审查裁决：{}",
            submission.revision_reason.trim(),
            superseded_summary.as_deref().unwrap_or("（无）"),
            prev_verdict,
        ));

        // 修订轮必须基于"现已落盘的状态"审：方案期本无 diff，但修订发生在已写了一部分之后，
        // 把已产生的产物清单与最近执行轨迹一并交给审查者，避免审查按"从零开始"的方案评估。
        let written = crate::agent::stage_review::stage_extra_sections(db, final_session_id).join("");
        if !written.trim().is_empty() {
            let clipped: String = written.chars().take(1800).collect();
            evidence_excerpt.push_str(&format!(
                "\n\n【已落盘的改动（修订必须在此基础上审：哪些保留、哪些需回退/重做）】{}",
                clipped
            ));
        }
    }
    // ---- 证据范围对账（机械差集，非语义判断）----
    // 「引为证据 ≠ 列入修改目标」：被引用文件可能依赖被改对象的语义——
    // workspace_leak 实测教训：方案引用 path_guard.rs 却未列入 target_files，
    // 而其判定顺序恰被 workspace_root 的新取值颠覆。差集只摆事实不判对错，
    // 逐项 HOLDS/BROKEN/NA 裁决义务由审查输出侧强制覆盖。
    let evidence_scope_refs = crate::agent::impact_pack::evidence_scope_refs(
        &target_files,
        &evidence_refs
            .iter()
            .map(|r| crate::agent::reviewer_gatekeeper::strip_ref_range(r).to_string())
            .collect::<Vec<_>>(),
        Some(workspace_dir),
    );
    let evidence_excerpt: String = evidence_excerpt.chars().take(5500).collect();
    let evidence_refs: Vec<String> = evidence_refs.iter().map(|r| flatten(r)).collect();

    let custom_inputs = json!({
        "plan_summary": submission.plan_summary.trim(),
        "target_files": target_files,
        "discussion_round": discussion_round,
        "user_goal": context.effective_goal(),
        "root_cause": submission.root_cause.trim(),
        "assumptions": submission.assumptions,
        "open_questions": submission.open_questions,
        "intended_verification": submission.intended_verification.trim(),
        "risk_level": submission.risk_level.trim(),
        "final_review_mode": submission.final_review_mode,
        "stage_review_mode": submission.stage_review_mode,
        "review_policy": review_policy,
        "is_plan_revision": is_revision,
        "revision_reason": submission.revision_reason.trim(),
        "superseded_plan_summary": superseded_summary,
    });
    let routing = crate::agent::router::AgentRouter::route_for_role(
        context, model_routing, step_id, crate::agent::router::roles::REVIEWER,
    );
    let (card, reviewer_model, default_model, models) = match select_plan_reviewer(
        db, final_session_id, context, model_routing, &routing.model_id,
        checkpoint.triage_verdict.as_ref().map(|v| v.pre_review_roles.as_slice()).unwrap_or(&[]),
        &target_files, &custom_inputs,
    ) {
        Ok(selection) => selection,
        Err(error) => {
            let notice = format!("方案审查未启动：{error}");
            let saved = record_human_review_dispatch_failure(checkpoint, submission, step_id, vec![notice.clone()]);
            return reject(format!("{notice}；{}",
                if saved { "方案已保存但未经审查，可重试或请求人工仲裁。" }
                else { "本次未批准方案；若无法派发审查，可请求人工方案审批。" }),
                "submit_plan:dispatch_failed");
        }
    };
    // ---- 角色卡 input_schema 必填校验（输入侧硬约束，与输出侧 custom_schema 对称）----
    if let Err(err) =
        crate::agent::tools::role_manager::validate_dispatch_inputs(&card, Some(&custom_inputs))
    {
        let notice = format!("方案审查角色未启动：{err}");
        if record_human_review_dispatch_failure(checkpoint, submission, step_id, vec![notice.clone()]) {
            return reject(format!("{notice}；方案已保存但未经审查，可重试或请求人工仲裁。"), "submit_plan:dispatch_failed");
        }
        return reject(err, "plan_liveness:submit_plan_invalid");
    }
    // 入口分流作为 triage_reference 附给子任务，不认证为事实或禁止事项
    let custom_inputs = match checkpoint.triage_verdict.as_ref() {
        Some(v) => crate::agent::triage::merge_brief_into_inputs(Some(&custom_inputs), v),
        None => custom_inputs,
    };
    let specialized_context = crate::agent::context_collector::assemble_focus_context(
        &card.parse_focus_domains(),
        workspace_dir,
        None,
        Some(&custom_inputs),
    )
    .await;
    // 只附加字段声明/既有写方线索；自动文字消费点清单已退出审查。
    let write_context = if crate::agent::impact_pack::write_context_enabled() {
        let plan_text = format!(
            "{}\n{}\n{}\n{}",
            submission.plan_summary,
            submission.root_cause,
            submission.assumptions.join("\n"),
            submission.open_questions.join("\n"),
        );
        crate::agent::impact_pack::build_write_context_for_plan(workspace_dir, &target_files, &plan_text)
    } else {
        String::new()
    };
    let mut effective_params = json!({
        "role": card.name,
        "role_label": card.label,
        "host_role_model_locked": card.locked_model().is_some(),
        "question": question,
        "evidence_excerpt": evidence_excerpt,
        "evidence_refs": evidence_refs,
        "custom_inputs": custom_inputs,
        "parent_workflow_context": crate::agent::review_team::parent_workflow_context(checkpoint),
        // 1v1 方案评审标记：授权审查输出 revised_* 定稿字段（见 child_reviewer 提示词条款）
        "plan_review": true,
    });
    if !evidence_scope_refs.is_empty() {
        effective_params["evidence_scope_refs"] = json!(evidence_scope_refs);
    }
    let specialized_context = match (specialized_context, write_context.is_empty()) {
        (Some(spec), false) => Some(format!("{}\n\n{}", spec, write_context)),
        (Some(spec), true) => Some(spec),
        (None, false) => Some(write_context),
        (None, true) => None,
    };
    // Keep the original dispatch input for incompatible members and resume.
    let parent_prefix = context.last_parent_request_prefix.as_deref()
        .ok_or("no_parent_candidate").and_then(|prefix| {
            prefix.plan_dispatch_check(context, final_session_id, workspace_dir)?;
            Ok(prefix)
        });
    crate::agent::telemetry::record_plan_prefix(
        db, final_session_id, Some(parent_run_id), Some(step_id), None, "dispatch",
        parent_prefix.as_ref().map_or_else(|reason| *reason, |_| "eligible"),
    );
    let parent_prefix = parent_prefix.ok();
    let (specialized_context, plan_reuse) = {
        let anchor_text = format!(
            "{}\n{}\n{}",
            submission.plan_summary,
            submission.root_cause,
            submission.assumptions.join("\n"),
        );
        let anchors = crate::agent::reviewer_gatekeeper::plan_evidence_anchors(
            &target_files,
            &evidence_refs,
            &anchor_text,
        );
        let digest = crate::agent::reviewer_gatekeeper::collect_investigation_digest(
            db,
            final_session_id,
            parent_run_id,
            &anchors,
            16_000,
            parent_prefix,
        );
        // 模型自选的引用（文件:行号）由宿主展开为原文，优先于猜测式的排查摘录
        let (full_refs, compact_refs) = crate::agent::reviewer_gatekeeper::resolve_evidence_refs_pair(
            workspace_dir,
            final_session_id,
            &evidence_refs,
            &anchors,
            8_000,
            parent_prefix,
        ).unwrap_or_default();
        let (full_digest, compact_digest) = digest.unwrap_or_default();
        let extra = format!("{full_refs}{full_digest}");
        let compact_extra = format!("{compact_refs}{compact_digest}");
        let reuse = parent_prefix.map(|prefix| std::sync::Arc::new(
            crate::agent::task_context::PlanReviewReuse {
                prefix: prefix.clone(),
                full_evidence: if specialized_context.is_none() { extra.trim_start().into() } else { extra.clone() },
                compact_evidence: if specialized_context.is_none() { compact_extra.trim_start().into() } else { compact_extra },
            }
        ));
        let context = match (specialized_context, extra.trim().is_empty()) {
            (Some(s), false) => Some(format!("{s}{extra}")),
            (None, false) => Some(extra.trim_start().to_string()),
            (s, true) => s,
        };
        (context, reuse)
    };
    if let Some(spec) = specialized_context {
        effective_params["specialized_context"] = json!(spec);
    }

    let persona = crate::agent::tools::role_manager::persona_block(&card)
        + &crate::agent::tools::role_manager::skills_block(db, &card, Some(workspace_dir));
    let mut snapshot = crate::agent::child_reviewer::PlanReviewerDispatchSnapshot::new(
        &reviewer_model,
        routing.tier.to_string(),
        model_routing.reasoning_effort_for(&routing.tier),
        persona,
        effective_params.clone(),
    )
    .with_purpose("plan_review")
    .with_batch_id(format!("batch-{}", uuid::Uuid::new_v4()));
    snapshot.plan_reuse = plan_reuse;
    if let Some(schema) = card.parse_custom_schema() {
        snapshot = snapshot.with_custom_schema(schema);
    }
    if let Some(spec) = effective_params
        .get("specialized_context")
        .and_then(|v| v.as_str())
    {
        snapshot = snapshot.with_specialized_context(spec);
    }

    let cards = crate::agent::review_team::review_team_where(
        db, context, &target_files, &model_routing.disabled_role_cards,
        model_routing.stage_review_committee, Some(card.clone()),
        |candidate| candidate.name == card.name || (
            models.model_for_role(Some(candidate), &default_model, model_routing).is_some()
                && crate::agent::tools::role_manager::validate_dispatch_inputs(
                    candidate, effective_params.get("custom_inputs"),
                ).is_ok()
        ),
    );
    let snapshots = team::prepare_snapshots(
        db, workspace_dir, snapshot, &cards,
        |card| models.model_for_role(Some(card), &default_model, model_routing).map(str::to_owned),
    ).await;
    team::dispatch_plan_team(Some(app.clone()), db, parent_run_id, final_session_id,
        workspace_dir, checkpoint, submission, step_id, discussion_round, is_revision,
        model_routing.stage_review_committee, snapshots, interrupt_rx).await

}

pub(crate) fn select_plan_reviewer(
    db: &DbState,
    session: &str,
    context: &crate::agent::context::SandwichContext,
    routing: &crate::agent::router::ModelRoutingConfig,
    base_model: &str,
    recommended: &[String],
    paths: &[String],
    inputs: &serde_json::Value,
) -> Result<(crate::agent::tools::role_manager::RoleCard, String, String, crate::agent::review_team::ReviewModels), String> {
    use crate::agent::review_team::{self, ReviewModels, NO_REVIEW_MODEL};
    use crate::agent::tools::role_manager::{resolve_plan_reviewer_card, validate_dispatch_inputs};

    let models = ReviewModels::load(db, session, &routing.disabled_role_cards)?;
    let (default_model, _) = models.default_model(db, routing, base_model)?;
    let disabled = &routing.disabled_role_cards;
    if !models.has_exclusions() {
        let primary = review_team::recommended_primary(db, recommended, disabled)
            .map(Ok).unwrap_or_else(|| resolve_plan_reviewer_card(db, disabled))?;
        if let Some(model) = models.model_for_role(Some(&primary), &default_model, routing).map(str::to_owned) {
            return Ok((primary, model, default_model, models));
        }
    }
    let accepts_inputs = |card: &crate::agent::tools::role_manager::RoleCard| {
        validate_dispatch_inputs(card, Some(inputs)).is_ok()
    };
    let eligible = |card: &crate::agent::tools::role_manager::RoleCard| {
        models.model_for_role(Some(card), &default_model, routing).is_some() && accepts_inputs(card)
    };
    let card = review_team::recommended_primary_where(db, recommended, disabled, &eligible)
        .or_else(|| resolve_plan_reviewer_card(db, disabled).ok().filter(&eligible))
        .or_else(|| review_team::select_review_cards(db, context, paths, disabled, false, eligible)
            .into_iter().next());
    let card = card.ok_or(NO_REVIEW_MODEL)?;
    let model = models.model_for_role(Some(&card), &default_model, routing)
        .ok_or(NO_REVIEW_MODEL)?.to_owned();
    Ok((card, model, default_model, models))
}

/// 仅组合审批保存未启动的方案：这是失败事实而非虚构批次或自动批准。
pub(super) fn record_human_review_dispatch_failure(
    checkpoint: &mut AgentCheckpoint,
    submission: &crate::agent::types::PlanSubmission,
    step: usize,
    failures: Vec<String>,
) -> bool {
    if !crate::agent::plan_gate::reviewed_human_plan(checkpoint) || failures.is_empty() {
        return false;
    }
    if checkpoint.plan_phase.is_approved() {
        checkpoint.plan_reviewer_retry_count = 0;
    }
    checkpoint.submitted_plan = Some(submission.clone());
    checkpoint.submitted_plan_step = Some(step);
    checkpoint.plan_phase = crate::agent::checkpoint::PlanPhase::Reviewing;
    checkpoint.approved_plan_summary = None;
    checkpoint.approved_target_files = None;
    checkpoint.plan_unreviewed_release = false;
    checkpoint.plan_finalized_by = None;
    checkpoint.plan_review_batch_id = None;
    checkpoint.plan_review_expected_count = 0;
    checkpoint.plan_reviewer_consumed = true; // 无已启动成员需要等待；不代表审查通过。
    checkpoint.plan_reviewer_last_dispatch = None;
    checkpoint.plan_review_dispatch_failures = failures;
    true
}

/// Auto 模式下 submit_plan 的策略预检：把「写入时才跑的判定」前置为正常工具结果。
/// - FastPass → 方案落账（审计母本）+ 核准范围登记（scope drift 对账基准），
///   返回就绪文案；不设 plan_phase=Approved——后续写入仍逐次过策略判定，
///   申报范围内放行、未申报的高危文件照常触发升级（比"一次直通永久放行"诚实）。
/// - Escalate → 模式切换为 CrossReview 并返回 None，由调用方落入既有校验与
///   Tech Lead 派发链（自动开启审查，复用整套批次台账/裁决/放行仪式）。
/// - Block   → 返回拒绝结果（危险命令黑名单级）。
/// 返回 Some = 终态答复；None = 继续走正常审查派发。
pub(crate) fn record_plan_without_review(checkpoint: &mut AgentCheckpoint, submission: &crate::agent::types::PlanSubmission, step_id: usize) -> Result<DispatchResult,String> {
    if checkpoint.plan_gate_projection().blocking_count > 0 {
        return Err("已有方案审查阻塞尚未核销；关闭后续自动审查不撤销该结论。".into());
    }
    let (targets, _) = crate::agent::plan_gate::validate_plan_submission(submission, false)?;
    if let Some(verdict) = checkpoint.triage_verdict.as_mut() {
        // Saving a plan without a plan reviewer can still enable stage review.
        verdict.apply_plan_review_overrides("", &submission.stage_review_mode);
    }
    checkpoint.submitted_plan=Some(submission.clone());
    checkpoint.submitted_plan_step=Some(step_id);
    if checkpoint.plan_mode == crate::agent::checkpoint::PlanExecutionMode::PlanApproval {
        // 只保存方案，不把“无需 Agent 审查”误记为人工批准。
        checkpoint.plan_phase=crate::agent::checkpoint::PlanPhase::Reviewing;
        checkpoint.approved_plan_summary=None;
        checkpoint.approved_target_files=None;
        checkpoint.plan_unreviewed_release=false;
        checkpoint.plan_review_batch_id=None;
        checkpoint.plan_review_expected_count=0;
        checkpoint.plan_review_dispatch_failures.clear();
        checkpoint.plan_reviewer_consumed=true;
    } else {
        checkpoint.plan_phase=crate::agent::checkpoint::PlanPhase::Approved;
        if !targets.is_empty() { checkpoint.approved_target_files=Some(targets); }
    }
    Ok(DispatchResult {view:None,success:true,stdout:"方案已保存；按配置不自动派发方案审查，未产生审查通过结论。".into(),stderr:String::new(),route:"plan:recorded_without_review".into()})
}

fn auto_policy_for_review_mode(
    checkpoint: &mut AgentCheckpoint, submission: &crate::agent::types::PlanSubmission,
    workspace: &Path, step: usize, committee: bool,
) -> Option<DispatchResult> {
    if crate::agent::plan_gate::plan_discussion_required(checkpoint) { return None; }
    let mut probe = checkpoint.clone();
    let verdict = auto_policy_verdict(&mut probe, submission, workspace, step);
    if committee && verdict.as_ref().is_some_and(|v|v.route == "plan_gatekeeper:auto_preflight_fast_pass") {
        return None;
    }
    *checkpoint = probe;
    verdict
}

fn auto_policy_verdict(
    checkpoint: &mut AgentCheckpoint,
    submission: &crate::agent::types::PlanSubmission,
    workspace_dir: &Path,
    step_id: usize,
) -> Option<DispatchResult> {
    let target_files: Vec<String> = submission
        .target_files
        .iter()
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty())
        .collect();
    let policy = crate::agent::agent_policy::PolicyConfig::load_from_workspace_or_default(
        Some(workspace_dir),
    );
    // 方案级判定只评文件——具体 shell 命令到写入那一步才出现，由写入门禁逐条评估。
    let decision = crate::agent::agent_policy::evaluate_plan_policy(
        &policy,
        &target_files,
        &[],
        &submission.plan_summary,
    );
    checkpoint.policy_decision_summary = Some(decision.summary());
    match decision {
        crate::agent::agent_policy::PolicyDecision::FastPass { reason } => {
            checkpoint.submitted_plan = Some(submission.clone());
            checkpoint.submitted_plan_step = Some(step_id);
            if !target_files.is_empty() && checkpoint.approved_target_files.is_none() {
                checkpoint.approved_target_files = Some(target_files);
            }
            Some(DispatchResult { view: None,
                success: true,
                stdout: format!(
                    "【✅ 方案预检通过：无需审查】\n判定: {}\n\
                     已申报文件可直接写入；写入超出申报范围的文件时门禁仍会重新判定。",
                    reason
                ),
                stderr: String::new(),
                route: "plan_gatekeeper:auto_preflight_fast_pass".to_string(),
            })
        }
        crate::agent::agent_policy::PolicyDecision::EscalateToReview {
            reason,
            matched_pattern,
            suggested_roles,
        } => {
            println!(
                "[plan_gate] auto submit_plan 升级审查: {} (规则 {}, 建议角色: {})",
                reason,
                matched_pattern,
                suggested_roles.join(", ")
            );
            checkpoint.set_execution_mode(
                crate::agent::checkpoint::PlanExecutionMode::CrossReview,
            );
            None
        }
        crate::agent::agent_policy::PolicyDecision::Block { reason } => {
            Some(DispatchResult { view: None,
                success: false,
                stdout: String::new(),
                stderr: format!("【安全策略强力阻断】\n{}", reason),
                route: "plan_gatekeeper:policy_blocked".to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::checkpoint::PlanExecutionMode;
    use crate::agent::types::PlanSubmission;

    fn auto_checkpoint() -> AgentCheckpoint {
        let context =
            crate::agent::context::SandwichContext::new("system".to_string(), "goal".to_string());
        let mut cp = AgentCheckpoint::new("run-auto-preflight".to_string(), &context);
        cp.plan_mode = PlanExecutionMode::Auto;
        cp
    }

    /// FastPass：白名单文件方案 → 返回"无需审查"就绪回执，方案与核准范围落账，
    /// 但不预支 plan_phase=Approved——后续写入仍逐次过策略判定。
    #[test]
    fn auto_submit_plan_fast_pass_returns_ready_verdict_without_review() {
        let mut cp = auto_checkpoint();
        let submission = PlanSubmission {
            plan_summary: "补充 README 的构建说明段落".to_string(),
            target_files: vec!["docs/README.md".to_string()],
            ..Default::default()
        };
        let res = auto_policy_verdict(&mut cp, &submission, Path::new("/tmp"), 7)
            .expect("whitelisted files must fast-pass");
        assert!(res.success, "{}", res.stderr);
        assert!(res.stdout.contains("无需审查"));
        assert!(cp.submitted_plan.is_some());
        assert_eq!(cp.submitted_plan_step, Some(7));
        assert_eq!(
            cp.approved_target_files.as_deref(),
            Some(&["docs/README.md".to_string()][..])
        );
        assert!(!cp.plan_phase.is_approved(), "直通判定不提前放行整轮写入");
    }

    /// Escalate：高危文件 → 返回 None 落入既有 Tech Lead 派发链，模式切换为审查。
    #[test]
    fn auto_submit_plan_escalate_flips_mode_to_cross_review() {
        let mut cp = auto_checkpoint();
        let submission = PlanSubmission {
            plan_summary: "重构 submit_plan 的提交判定流程".to_string(),
            target_files: vec!["src-tauri/src/agent/plan_submit.rs".to_string()],
            ..Default::default()
        };
        let res = auto_policy_verdict(&mut cp, &submission, Path::new("/tmp"), 7);
        assert!(res.is_none(), "src-tauri/** 高危文件必须落入审查派发链");
        assert_eq!(cp.plan_mode, PlanExecutionMode::CrossReview);
    }

    /// 空 target_files（只读交付方案）→ FastPass，但不登记核准范围。
    #[test]
    fn auto_submit_plan_empty_targets_fast_pass_without_scope() {
        let mut cp = auto_checkpoint();
        let submission = PlanSubmission {
            plan_summary: "纯只读分析报告，不改动任何文件".to_string(),
            target_files: vec![],
            ..Default::default()
        };
        let res = auto_policy_verdict(&mut cp, &submission, Path::new("/tmp"), 7)
            .expect("empty targets must fast-pass");
        assert!(res.success);
        assert!(cp.approved_target_files.is_none());
    }

    #[test]
    fn explicit_committee_cannot_fast_pass_a_formally_submitted_plan() {
        let mut cp = auto_checkpoint();
        let submission = PlanSubmission { plan_summary:"只读评估方案但用户明确要求多人审查".into(), ..Default::default() };
        assert!(auto_policy_for_review_mode(&mut cp,&submission,Path::new("/tmp"),3,true).is_none());
        assert!(cp.submitted_plan.is_none(),"进入派发前不能提前落免审状态");
        assert_eq!(cp.plan_mode,PlanExecutionMode::Auto,"人数选择不顺带改变阶段审查模式");
        assert!(auto_policy_for_review_mode(&mut cp,&submission,Path::new("/tmp"),3,false).is_some());
    }
    #[test]
    fn complex_readonly_submission_does_not_fast_pass_selected_discussion() {
        let mut cp = auto_checkpoint();
        let submission = PlanSubmission { plan_summary:"跨模块测试范围、步骤和验收标准".into(), ..Default::default() };
        let mut verdict = crate::agent::triage::TriageVerdict::fallback("offline");
        verdict.fallback=None;
        cp.triage_verdict=Some(verdict.clone());
        assert!(auto_policy_for_review_mode(&mut cp,&submission,Path::new("/tmp"),3,false).is_none());
        assert!(cp.submitted_plan.is_none(), "review dispatch owns the plan commit");
        assert_eq!(cp.plan_mode,PlanExecutionMode::Auto);
        verdict.route="direct".into();cp.triage_verdict=Some(verdict);
        assert!(auto_policy_for_review_mode(&mut cp,&submission,Path::new("/tmp"),3,false).is_some());
    }

}
