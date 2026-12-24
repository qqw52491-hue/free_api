//! 预检与正式交付共用的唯一评估链。检查事实、执行验证、评审、生成收据；不提交终态。
use super::*;
use crate::agent::change_verification::ChangeVerification;
#[cfg(test)]
use crate::agent::change_verification::change_verification_blocker;
use crate::agent::reviewer_gatekeeper::{
    evaluate_finish_diff, task_review_snapshot, FinishReviewEvaluation, GitBaseline, ReviewResult,
};
use crate::agent::router::ModelRoutingConfig;
use crate::agent::types::{AgentInstruction, DispatchResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompletionMode {
    Prepare,
    Finish,
}

pub(crate) struct CompletionEvaluation {
    /// Advisory only. A wait must always be followed by fresh evaluation.
    pub stage_wait: Vec<String>,
    pub receipt: FinalizationReceipt,
    pub review_result: Option<ReviewResult>,
    /// 本次正式交付的方案拒绝，由当前检查生成，不从旧收据或提示文案推断。
    pub plan_rejection: Option<DispatchResult>,
}

/// 主循环和遥测共用同一终审分类，复用验收回执时也按原裁决处理。
pub(crate) fn review_route(review: &ReviewResult) -> &'static str {
    if review.is_service_failure() {
        "finish_review:service_failure"
    } else if review.is_passed() {
        "finish_review:passed"
    } else if review.blocking_issues.iter().all(|issue| issue.correction) {
        "finish_review:correction"
    } else {
        "finish_review:blocking"
    }
}

/// “检查过”与重试次数不是验收结果。重试预算只影响修复/仲裁指引。
pub(crate) fn review_acceptance(review: &ReviewResult) -> ReceiptReview {
    if review.is_passed() {
        ReceiptReview::Passed {
            score: review.score,
            model_id: review.model_id.clone(),
            summary: review.summary.clone(),
        }
    } else {
        ReceiptReview::Failed {
            score: review.score,
            model_id: review.model_id.clone(),
            blocking_count: review.blocking_issues.len(),
        }
    }
}

/// 只冻结会影响验收的状态，不把工具观测文本/产物登记混入变更版本。
/// 兼容旧检查点：缺失此指纹的旧收据必须重评，不能继承成“已通过”。
pub(crate) fn acceptance_fingerprint(
    context: &SandwichContext,
    checkpoint: &AgentCheckpoint,
    finish_payload: &Value,
) -> String {
    use sha2::{Digest, Sha256};
    let stage_findings = checkpoint.stage_handoff();
    let mut raw = json!({
        "version": 9,
        "current_goal": context.effective_goal(),
        "review_images": context.review_image_key(),
        "effects": context.side_effects,
        "inherited": context.inherited_side_effects_count,
        "verification": context.change_verification,
        "resource_scope_revision": context.resource_scope.revision,
        "contract": context.review_contract,
        "plan": checkpoint.submitted_plan,
        "approved_targets": checkpoint.approved_target_files,
        "human_waivers": checkpoint.human_waiver_text(),
        "stage_findings": stage_findings,
        "stage_blockers": checkpoint.stage_review_blockers_open,
        "plan_phase": checkpoint.plan_phase,
        "plan_mode": checkpoint.plan_mode,
        "stages": checkpoint.stages,
        "todos": context.todo_list.iter().map(|t| (&t.id, &t.status, &t.description)).collect::<Vec<_>>(),
        "active_scope": context.active_target_block().map(|b| (&b.id, &b.scope)),
        "summary": finish_payload.get("summary"),
        "details": finish_payload.get("details"),
        "delivery_files": (["artifacts", "files", "created_files", "paths"].map(|key| finish_payload.get(key))),
    });
    // 无附录的旧交付沿用原指纹。
    if let Some(items) = finish_payload.get("evidence_items") {
        raw["evidence_items"] = items.clone();
    }
    // 仅使带阶段问题的旧收据失效，避免恢复时直接复用含内部审查材料的披露。
    if !stage_findings.is_empty() {
        raw["stage_disclosure_version"] = json!(1);
    }
    if let Some(at) = &checkpoint.manual_final_review_at {
        raw["manual_final_review_at"] = json!(at);
        raw["manual_final_review_decisions"] = json!(checkpoint.manual_final_review_decisions);
    }
    if let Some(revision) = crate::agent::retriage::final_review_revision(checkpoint) {
        raw["retriage_final_review"] = json!(revision);
    }
    format!("{:x}", Sha256::digest(crate::agent::context::determinism::canonical_json(raw).as_bytes()))
}

/// 契约验证结果的输入身份不包含交付说明、证据索引或 Reviewer 判决。
/// 这些变更只应影响审查；实际工具副作用、既有验证状态及范围变化仍需重新核对。
fn verification_effects_fingerprint(context: &SandwichContext) -> String {
    use sha2::{Digest, Sha256};
    let raw = json!({
        "effects": context.side_effects,
        "inherited": context.inherited_side_effects_count,
        "change_verification": context.change_verification,
    });
    format!("{:x}", Sha256::digest(crate::agent::context::determinism::canonical_json(raw).as_bytes()))
}

/// 仅接受此前由宿主真正执行且全部通过的同运行当前命令。
/// 文件/契约/效果签名是必要的保守边界，不是验证适用性证明；
/// 后续 Reviewer 仍需看到旧命令的真实出处并决定是否需要补验。
fn reusable_frozen_verification<'a>(
    previous: Option<&'a FinalizationReceipt>,
    context: &SandwichContext,
    run_id: &str,
    workspace: &Path,
    current_material: &str,
    current_contract: &str,
    obligations: &[crate::agent::review_contract::ReviewObligation],
) -> Option<&'a FrozenVerificationRun> {
    let prior = previous?.frozen_verification_run.as_ref()?;
    let required: Vec<_> = obligations.iter().filter(|o| {
        o.verify_command.as_deref().is_some_and(|c| !c.trim().is_empty())
    }).collect();
    if prior.executor_version != crate::agent::host_verify::OBLIGATION_EXECUTOR_VERSION
        || required.is_empty() || required.len() != prior.results.len()
        || current_material.is_empty() || prior.material_fingerprint != current_material
        || prior.run_id != run_id
        || prior.workspace_root != workspace.canonicalize().ok()?.to_string_lossy()
        || prior.contract_fingerprint != current_contract
        || prior.scope_revision != context.resource_scope.revision
        || prior.effects_fingerprint != verification_effects_fingerprint(context)
        || !prior.results.iter().all(|result| result.passed && result.exit_code == "0")
    {
        return None;
    }
    // 不仅依赖哈希，还逐项匹配已冻结的命令和真实执行目录。
    required.iter().zip(&prior.results).all(|(ob, result)| {
        ob.id == result.obligation_id
            && ob.verify_command.as_deref() == Some(result.command.as_str())
    }).then_some(prior)
}

pub(crate) fn interrupted_since(receiver: &watch::Receiver<u64>, generation: u64) -> bool {
    *receiver.borrow() != generation
}

/// 所有未闭合项使用同一份清单；动态检查每次重跑。
/// 就绪交付收据与真实契约验证执行事实分别复用，不让说明修正无故重跑命令。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn evaluate_completion<R: tauri::Runtime>(
    app: &AppHandle<R>,
    db: &DbState,
    context: &mut SandwichContext,
    checkpoint: &mut AgentCheckpoint,
    run_id: &str,
    session_id: &str,
    step_id: usize,
    workspace: &Path,
    baseline: &GitBaseline,
    run_started_at: chrono::DateTime<Utc>,
    model_routing: &ModelRoutingConfig,
    interrupt_rx: &mut watch::Receiver<u64>,
    instruction: &AgentInstruction,
    mode: CompletionMode,
    scope_applicable: bool,
    contract_started: bool,
) -> CompletionEvaluation {
    let generation = *interrupt_rx.borrow();
    let request_payload = delivery_payload(instruction);
    let review_program=crate::agent::child_reviewer::main_executor::load(db,run_id);
    if !matches!(&review_program,Ok(None)) {
        let mut blockers=Vec::new();
        match review_program {
            Ok(Some(program))=>if let Err(error)=crate::agent::child_reviewer::main_executor::validate(db,run_id,&program,&request_payload,0) {blockers.push(error);},
            Err(error)=>blockers.push(format!("审查执行配置无法读取，未确认结果契约：{error}")),
            Ok(None)=>unreachable!(),
        }
        if interrupted_since(interrupt_rx,generation) {blockers.push("审查已收到停止信号，未提交有效结论。".into());}
        return CompletionEvaluation {
            stage_wait: Vec::new(),
            receipt:FinalizationReceipt {
                handoff:true,receipt_id:uuid::Uuid::new_v4().to_string(),diff_hash:String::new(),
                scope_revision:context.resource_scope.revision,contract_fingerprint:contract_fingerprint(context.review_contract.as_ref()),
                acceptance_fingerprint:acceptance_fingerprint(context,checkpoint,&request_payload),evidence_index_fingerprint:None,
                review_policy_fingerprint:String::new(),frozen_verification_run:None,step_id,
                verification:ReceiptVerification::NotRequired,review:ReceiptReview::NotRequired,
                final_review_role_outputs: vec![],
                material_notices:vec![],blockers,risk_flags:vec![],finish_payload:request_payload,created_at:Utc::now().to_rfc3339(),
            },review_result:None, plan_rejection:None,
        };
    }
    let body = review_submission(&request_payload);
    let delivery_paths = crate::agent::reviewer_gatekeeper::delivery_file_paths(db, session_id, &request_payload);
    let (mut blockers, mut notices, diff_context) = collect_checks(
        db,
        context,
        checkpoint,
        run_id,
        session_id,
        step_id,
        workspace,
        baseline,
        run_started_at,
        scope_applicable,
        contract_started,
    )
    .await;
    let initial_hash = crate::agent::reviewer_gatekeeper::task_review_snapshot(
        db, session_id, workspace, context, baseline, run_started_at, &delivery_paths).0.hash;
    if let Err(error)=crate::agent::execution::runtime::validate_output(db,run_id,&request_payload) {blockers.push(format!("角色交付契约未通过：{error}"));}
    let registered_evidence = crate::agent::evidence_store::review_digest(db, session_id, run_started_at);
    let mut plan_rejection = None;
    let mut reject_plan = |route: &str, message: String| {
        if mode == CompletionMode::Finish && plan_rejection.is_none() {
            plan_rejection = Some(DispatchResult {
                success: false, route: route.into(), stderr: message.clone(),
                stdout: String::new(), view: None,
            });
        }
        blockers.push(message);
    };
    let formal_plan_missing = crate::agent::plan_gate::configured_plan_missing(checkpoint);
    if formal_plan_missing {
        reject_plan("plan_gatekeeper:configured_plan_required", if checkpoint.plan_mode == crate::agent::checkpoint::PlanExecutionMode::PlanApproval {
            "当前配置要求正式方案，请先 submit_plan 提交；宿主自动调用 ask_human 呈报并取得人工批准。".into()
        } else {
            "当前配置要求正式方案；请先 submit_plan 保存方案。".into()
        });
    }
    // A selected discussion is a workflow fact, independent of writing files.
    // Reuse the existing batch/rebuttal/human arbitration instead of a new gate.
    if crate::agent::plan_gate::plan_discussion_required(checkpoint)
        || crate::agent::plan_gate::submitted_review_active(checkpoint)
    {
        if let Some(pending) = crate::agent::plan_gate::check_pre_write_gatekeeper(
            checkpoint, context, db, run_id, step_id, false,
        ) {
            if !formal_plan_missing || pending.route != "plan_gatekeeper:configured_plan_required" {
                reject_plan(&pending.route, pending.stderr);
            }
        }
    }
    if checkpoint.plan_mode == crate::agent::checkpoint::PlanExecutionMode::PlanApproval
        && (!checkpoint.plan_phase.is_approved() || checkpoint.approved_plan_summary.is_none()) {
        reject_plan("plan_gatekeeper:need_human_approval", "当前方案仍需人工批准；Agent 方案审查不能替代 ask_human(kind: plan_approval) 的批准。".into());
    }
    let handoff=match crate::agent::execution::runtime::config(db,run_id) {
        Ok(config)=>{if let Some(blocker)=crate::agent::execution::runtime::workflow_blocker(&config,checkpoint.plan_phase.is_approved()) {blockers.push(blocker);}config.workflow.completion.as_deref()==Some("handoff")},
        Err(error)=>{blockers.push(error);false}
    };
    let clear_before_coordination = blockers.is_empty();
    {
        crate::agent::agent_mailbox::coordination::kick(db);
        let conn=db.0.lock().map_err(|e|e.to_string());
        match conn.and_then(|conn|crate::agent::agent_mailbox::replies::pending_on(&conn,run_id)) {
            Ok(true)=>blockers.push("已有协作执行尚未结束、消息尚未接收或结果尚未回收；请等待并回收后再交付。".into()),
            Err(error)=>blockers.push(format!("协作状态读取失败：{error}")),
            Ok(false)=>{}
        }
    }
    match crate::agent::job_engine::running_job_finish_blockers(db, run_id) {
        Ok(running) => blockers.extend(running),
        Err(error) => blockers.push(format!(
            "无法读取后台任务状态，尚未确认任务已结束：{}。请恢复任务状态读取后再提交 finish。",
            error
        )),
    }
    let coordination_count = blockers.len();
    let stage_wait = if clear_before_coordination && !blockers.is_empty() {
        checkpoint.stage_review_batch_id.as_deref().and_then(|batch| {
            let conn = db.0.lock().ok()?;
            crate::agent::agent_mailbox::replies::only_stage_reviews(&conn, run_id, batch).ok()
        }).unwrap_or_default()
    } else { Vec::new() };
    let manual_review = checkpoint.manual_final_review_at.is_some();
    let review_enabled = !manual_review && checkpoint.stages.final_review.unwrap_or(!handoff);
    let review_focus = crate::agent::retriage::final_review_revision(checkpoint).map(|revision| {
        format!(
            "第 {} 步的重新分流依据\n{}\n\n终审核对问题\n{}",
            revision.at_step,
            revision.reason,
            revision.next_questions.join("\n"),
        )
    });
    let active_review_focus = review_focus.as_deref().filter(|_| review_enabled);
    let mut review_triage = checkpoint.triage_verdict.clone();
    if review_enabled && checkpoint.stages.final_review == Some(true) {
        if let Some(verdict) = review_triage.as_mut() {
            if verdict.final_review_mode.eq_ignore_ascii_case("mechanical_only") {
                verdict.final_review_mode = "code_review".into();
            }
        }
    }
    let mechanical_review = active_review_focus.is_none()
        && review_triage
            .as_ref()
            .is_some_and(|verdict| verdict.final_review_mode.eq_ignore_ascii_case("mechanical_only"));
    notices.push(crate::agent::task_context::final_review_plan_state_notice(&json!({
        "plan_mode":checkpoint.plan_mode,"plan_phase":checkpoint.plan_phase,
        "stages":checkpoint.stages,"submitted_plan":checkpoint.submitted_plan,
        "plan_review_expected_count":checkpoint.plan_review_expected_count,
        "plan_reviewer_consumed":checkpoint.plan_reviewer_consumed,
        "stage_review_budget_used":checkpoint.stage_review_budget_used,
        "pending_stage_milestones_count":checkpoint.stage_review_pending_milestones.len(),
        "pending_stage_milestones":checkpoint.stage_review_pending_milestones.iter().take(20)
            .map(|(step,todos)|json!({"step_id":step,"todo_ids":todos.iter().map(|t|t.id).collect::<Vec<_>>()})).collect::<Vec<_>>(),
        "pending_stage_milestones_has_more":checkpoint.stage_review_pending_milestones.len()>20,
    })));
    let state_fp = acceptance_fingerprint(context, checkpoint, &request_payload);
    let review_exclusions = crate::agent::review_control::excluded_models(db, session_id);
    let review_policy_fingerprint = crate::agent::review_team::final_review_policy_fingerprint(
        db, model_routing,
        review_triage.as_ref().map(|verdict| verdict.final_review_roles.as_slice()).unwrap_or(&[]),
        review_exclusions.as_ref().unwrap_or(&checkpoint.excluded_review_models),
    );
    let child_state = crate::agent::reviewer_gatekeeper::review_history_tool(
        db, run_id, "list_child_runs", &json!({"limit":1}),
    );
    let parent_receipts=crate::agent::reviewer_gatekeeper::execution_receipts(db,session_id,run_started_at);
    if let Err(error)=&parent_receipts {
        notices.push(format!("父任务回执指纹读取失败：{error}；本次不复用就绪收据，已有证据及未知范围交终审核对。"));
    }
    let evidence_index_fingerprint = match (&registered_evidence, &child_state, &parent_receipts) {
        (Ok(evidence), Ok(children), Ok(receipts)) => {
            use sha2::{Digest, Sha256};
            Some(format!("{:x}", Sha256::digest(crate::agent::context::determinism::canonical_json(json!([evidence, children, receipts.fingerprint])).as_bytes())))
        }
        _ => None,
    };
    let contract_fp = contract_fingerprint(context.review_contract.as_ref());
    // 新增证据后应重新审查；索引无法读取时回到评估链并披露，不沿用未知版本的就绪收据。
    if registered_evidence.is_ok() && child_state.is_ok() && parent_receipts.is_ok() && review_exclusions.is_ok() && !interrupted_since(interrupt_rx, generation) {
        if let Some(cached) = checkpoint.pending_finalization.as_ref().filter(|r| {
            let same_outcome = if r.is_ready() {
                blockers.is_empty()
            } else if !blockers.is_empty() {
                r.blockers == blockers
            } else {
                // A resolved precheck or a job that has now ended must be evaluated again.
                matches!(r.review, ReceiptReview::Failed { .. })
                    || matches!(r.verification, ReceiptVerification::Failed { .. })
            };
            same_outcome
                && r.finish_payload == request_payload
                && r.is_fresh(&initial_hash, context.resource_scope.revision, &contract_fp)
                && !r.acceptance_fingerprint.is_empty()
                && r.acceptance_fingerprint == state_fp
                && r.handoff==handoff
                && r.review_policy_fingerprint == review_policy_fingerprint
                && r.evidence_index_fingerprint == evidence_index_fingerprint
        }) {
            let mut receipt = cached.clone();
            receipt.finish_payload = request_payload;
            crate::agent::telemetry::record_gate_fire(
                db,
                &crate::agent::telemetry::GateFireRecord {
                    run_id,
                    session_id,
                    step_id: step_id as i64,
                    gate: "finalization",
                    route: if receipt.is_ready() {
                        "finalization:receipt_reused"
                    } else {
                        "finalization:blockers_reused"
                    },
                },
            );
            return CompletionEvaluation {
                plan_rejection,
                stage_wait,
                receipt,
                review_result: checkpoint.last_review_result.clone().filter(|_| checkpoint.manual_final_review_at.is_none()),
            };
        }
    }
    let new_effects = context.side_effects.len() > context.inherited_side_effects_count;
    let mut verification = if new_effects {
        ReceiptVerification::Pending
    } else {
        ReceiptVerification::NotRequired
    };
    let mut review = ReceiptReview::Pending;
    let mut review_result = None;
    let mut host_evidence = Vec::new();
    let obligations = context
        .review_contract
        .as_ref()
        .map(|c| c.obligations.clone())
        .unwrap_or_default();
    // 预检可能先因 TODO / 阶段 Blocking 打回；只要执行来源与输入身份仍有效，
    // 也应携带此前真实契约验证回执，不要让这个新收据抹去唯一的宿主执行事实。
    let prior = if new_effects && !mechanical_review {
        reusable_frozen_verification(
            checkpoint.pending_finalization.as_ref(), context, run_id, workspace,
            &initial_hash, &contract_fp, &obligations,
        ).cloned()
    } else { None };
    let mut frozen_verification_run = prior.clone();
    if blockers.is_empty() && !interrupted_since(interrupt_rx, generation) {
        // 仅有实际宿主旧回执才可能复用；无回执、命令失败、材料/契约/副作用变化，
        // 或 mechanical_only 模式无法进行语义审查时，仍按原路径执行契约验证。
        let reused_frozen = prior.is_some();
        let results = if let Some(ref previous) = prior {
            host_evidence.push(format!(
                "【旧契约验证宿主执行回执】执行于 {}（step {}）；本轮未自动重跑。\n相同验收契约与交付材料只是复用候选，可能存在未被文件变更反映的环境/依赖变化；Reviewer 应核查适用性，必要时使用 verify 请求补验。",
                previous.executed_at, previous.executed_step_id
            ));
            previous.results.clone()
        } else if new_effects {
            crate::agent::host_verify::run_obligation_verifications(workspace, &obligations).await
        } else {
            Vec::new()
        };
        blockers.extend(
            results
                .iter()
                .filter(|r| !r.passed)
                .map(crate::agent::host_verify::format_obligation_failure),
        );
        host_evidence.extend(results.iter().map(|r| {
            format!(
                "义务 [{}] `{}`（启动目录：{}）→ 退出码 {}\n{}",
                r.obligation_id, r.command, r.working_dir.display(), r.exit_code, r.output_tail
            )
        }));
        // 契约验证套件已实测通过，就保存宿主回执；不再要求模型另外抄一遍步骤号。
        if !reused_frozen && save_successful_obligation_receipt(context, step_id, &results) {
            // 捕获真实执行事实；material_fingerprint 在全部宿主验证结束后落定，
            // 避免命令本身产生构建产物导致误判为工作区发生了新的人工修改。
            frozen_verification_run = Some(FrozenVerificationRun {
                executor_version: crate::agent::host_verify::OBLIGATION_EXECUTOR_VERSION,
                run_id: run_id.to_owned(),
                workspace_root: workspace.canonicalize().unwrap_or_else(|_| workspace.to_path_buf())
                    .to_string_lossy().into_owned(),
                material_fingerprint: String::new(),
                contract_fingerprint: contract_fp.clone(),
                scope_revision: context.resource_scope.revision,
                effects_fingerprint: verification_effects_fingerprint(context),
                executed_at: chrono::Utc::now().to_rfc3339(),
                executed_step_id: step_id,
                results: results.clone(),
            });
        }
        if blockers.is_empty()
            && new_effects
            && context
                .change_verification
                .as_ref()
                .map_or(true, |v| !v.is_resolved())
            && !interrupted_since(interrupt_rx, generation)
        {
            // 不再因缺少手填验证状态而自动猜命令重跑；建议与缺口交给终审。
            let suggestion = crate::agent::change_verification::infer_adaptive_verification_command_in(
                workspace, &context.new_affected_paths(),
            ).map(|command| format!("可考虑的检查命令（未执行）：`{command}`。"))
                .unwrap_or_default();
            let reason = "本轮未自动追加验证；这不代表测试通过。已有检查及未核验范围交终审核对。".to_string();
            context.change_verification = Some(ChangeVerification {
                status: "waived".into(), evidence_refs: vec![], waived_reason: Some(reason.clone()),
            });
            notices.push(format!("{reason}{suggestion}"));
        }

        verification =
            verification_receipt(new_effects, context.change_verification.as_ref(), &blockers);
        if blockers.is_empty() && !interrupted_since(interrupt_rx, generation) {
            // 通道配置的额外测试保持原语义：完整回执交给终审，不擅自变更为新的硬门。
            if new_effects {
                if let Some(report) = crate::agent::host_verify::run(workspace).await {
                    host_evidence.push(report);
                }
            }
        }
    }
    // 测试允许生成构建产物；冻结评审前的材料，而非执行测试前的目录快照。
    let snapshot = task_review_snapshot(
        db, session_id, workspace, context, baseline, run_started_at, &delivery_paths,
    ).0;
    let review_hash = snapshot.hash;
    let mut review_files = snapshot.files;
    drop(snapshot.material);
    let mut receipt_hash = review_hash.clone();
    let mut material_notices = Vec::new();
    if let Some(ref mut frozen) = frozen_verification_run {
        if frozen.material_fingerprint.is_empty() {
            frozen.material_fingerprint = review_hash.clone();
        }
    }
    notices.push(crate::agent::review_team::parent_workflow_context(checkpoint));
    let previous_review = checkpoint.last_review_result.as_ref()
        .filter(|review| !review.is_service_failure());
    let previous_blockers = previous_review.map_or(
        checkpoint.last_final_review_blockers.as_slice(),
        |review| review.blocking_issues.as_slice(),
    );
    if !review_enabled {
        if manual_review {
            review = ReceiptReview::TakenOverByUser;
            blockers.extend(checkpoint.open_manual_final_review_findings().map(|(id, issue)| format!(
                "终审问题 FR-{id} 仍待人工复核：[{}] {}。修复要求：{}。提交证据时调用 ask_human(kind: manual_final_review_finding, finding_id: {id}, evidence: 修复和证据说明)。",
                issue.file, issue.issue, issue.requirement,
            )));
        } else {
            review = ReceiptReview::NotRequired;
            blockers.extend(previous_blockers.iter().map(|issue| {
                format!("已有审查阻塞未核销：{} [{}] {}", issue.label(), issue.file, issue.issue)
            }));
        }
        let (_, issues) = checkpoint.stage_issue_summaries();
        if !issues.is_empty() {
            material_notices.push(format!(
                "以下问题来自阶段审查，尚未经独立终审核验。\n- {}",
                issues.join("\n- ")
            ));
        } else if !manual_review {
            material_notices.push("按本轮配置未新增独立终审；实际验证及已有阻塞继续保留。".into());
        }
        if let Some(focus) = &review_focus {
            material_notices.push(format!("本轮按当前设置处理执行中的复核建议，未派发独立终审。\n{focus}"));
        }
    }
    if review_enabled && blockers.is_empty() && !interrupted_since(interrupt_rx, generation) {
        let stage_handoff = checkpoint.stage_handoff();
        if let Some(previous) = checkpoint.review_followup(context) {
            notices.push(previous);
        }
        let evidence = (!host_evidence.is_empty()).then(|| host_evidence.join("\n\n"));
        let human_waivers = checkpoint.human_waiver_text();
        if !previous_blockers.is_empty() {
            let findings = previous_blockers.iter().map(|issue| {
                format!("- {} [{}] {}。处理要求：{}", issue.label(), issue.file, issue.issue, issue.requirement)
            }).collect::<Vec<_>>().join("\n");
            notices.push(format!("【上次有效终审的阻塞意见】\n{findings}\n请结合当前材料核对这些问题是否已解决；仍成立的缺陷写入 blocking_issues，仅需更正说法的写入 correction_issues。"));
        }
        // Keep previous suggestions distinct from actionable findings. Reuse the
        // exact feedback lines so an inherited parent request needn't repeat them.
        if let Some(notes) = previous_review.filter(|r| !r.is_passed()).and_then(ReviewResult::optional_notes) {
            notices.push(format!("{}{notes}", ReviewResult::PREVIOUS_NOTES));
        }
        // 指纹也可能来自技术失败。延续独立审查须有有效裁决或此前保留的阻塞。
        let mut independent_required = !previous_blockers.is_empty()
            || previous_review.is_some_and(|review| !review.diff_hash.is_empty());
        let mut completed_review = None;
        // 稳定材料仍只审一次。观察到变化时补充一次现有审查，不把哈希变化判作缺陷；
        // 持续变化只披露覆盖边界，不无限追加审查或要求执行模型盲目重交。
        let outputs = parent_receipts.ok().map(|index| index.outputs);
        for refresh in [false, true] {
            let base_notices = notices.len();
            if let Some(draft) = &checkpoint.rejected_draft {
                notices.push(draft.notice(body.as_deref().unwrap_or_default(), &review_files, outputs.as_ref()));
            }
            let FinishReviewEvaluation {
                result,
                snapshot: reviewed,
                independent,
            } = crate::agent::child_reviewer::main_executor::in_parent_run(
                run_id,
                evaluate_finish_diff(
                    app,
                    db,
                    context,
                    model_routing,
                    step_id,
                    workspace,
                    baseline,
                    run_started_at,
                    session_id,
                    interrupt_rx,
                    if !refresh {
                        checkpoint.last_reviewed_diff_hash.as_deref()
                    } else {
                        None
                    },
                    if !refresh {
                        checkpoint.last_review_result.as_ref()
                    } else {
                        None
                    },
                    &stage_handoff,
                    evidence.as_deref(),
                    human_waivers.as_deref(),
                    &notices,
                    checkpoint.approved_target_files.as_deref(),
                    review_triage.as_ref(),
                    active_review_focus,
                    body.as_deref(),
                    &delivery_paths,
                    independent_required,
                ),
            )
            .await;
            notices.truncate(base_notices);
            #[cfg(test)]
            if !independent {
                material_change_tests::change_after_mechanical_review(workspace);
            }
            let after_review = task_review_snapshot(
                db, session_id, workspace, context, baseline, run_started_at, &delivery_paths,
            )
            .0;
            if reviewed.hash != after_review.hash {
                let paths = after_review.changed_paths_since(&reviewed);
                // 已有具体 blocking 或宿主复验失败继续按原路径处理，不能借材料变化
                // 重开一个空白审查环，把本轮真实失败的验证事实丢掉。
                if !refresh
                    && result.is_passed()
                    && !interrupted_since(interrupt_rx, generation)
                {
                    // 原先免审时按新材料重新判断；已经独立审过时延续同一审查方式。
                    independent_required = independent;
                    let mut notice = after_review.change_notice_since(&reviewed);
                    notice.push_str(&format!(
                        "\n此前终审判断针对变化前材料，其结论仅供重新判断参考：{}\n",
                        serde_json::to_string(&result).unwrap_or_default()
                    ));
                    notices.push(notice);
                    review_files = after_review.files;
                    material_notices.push(format!(
                        "终审期间材料发生变化，已按新材料重新评估是否需要独立审查。涉及路径：{}。",
                        if paths.is_empty() {
                            "未取得可归属路径".into()
                        } else {
                            paths
                                .iter()
                                .take(12)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("、")
                        }
                    ));
                    continue;
                }
                // 未审的最新状态不能冒充已经审查的版本；保留通过/阻塞的实际裁决。
                receipt_hash = format!("unsettled:{}", reviewed.hash);
                material_notices.push(format!("审查收口期间材料仍有变化（涉及 {} 个文件）；后续变化未取得独立审查结论，本次按已有审查结果处理，不保证持续变化的最终版本。", paths.len()));
            } else {
                receipt_hash = reviewed.hash;
            }
            review_files = reviewed.files;
            completed_review = Some(result);
            break;
        }
        let result = completed_review.expect("bounded review produces a result");
        if result.is_service_failure() {
            blockers.extend(previous_blockers.iter().map(|issue| {
                format!("已有审查阻塞未核销：[{}] {}", issue.file, issue.issue)
            }));
            if let Some(previous) = previous_review {
                checkpoint.last_final_review_blockers.clone_from(&previous.blocking_issues);
            }
        } else {
            checkpoint.last_final_review_blockers.clone_from(&result.blocking_issues);
            checkpoint.rejected_draft = (!result.is_passed()).then(|| RejectedDraft {
                output_id: None,
                body: body.unwrap_or_default(),
                files: review_files,
                outputs,
            });
        }
        // 审查服务不可用只表示本次尚未取得结论：保留未就绪收据与人工处理出口，
        // 不把通道故障升级成父任务失败。多人部分不可用已由委员会按有效结论汇总。
        review = review_acceptance(&result);
        if !review.is_accepted() {
            blockers.push(review_failure_report(&result, checkpoint.reviewer_retry_count));
            if mode == CompletionMode::Finish && !result.is_service_failure() {
                checkpoint.reviewer_retry_count =
                    checkpoint.reviewer_retry_count.saturating_add(1).min(3);
                if let Some(block) = context.active_target_block_mut() {
                    block.record_review_failure();
                }
            }
        }
        checkpoint.last_reviewed_diff_hash = Some(result.diff_hash.clone());
        checkpoint.last_review_result = Some(result.clone());
        crate::agent::telemetry::record_gate_fire(
            db,
            &crate::agent::telemetry::GateFireRecord {
                run_id,
                session_id,
                step_id: step_id as i64,
                gate: "finish_review",
                route: review_route(&result),
            },
        );
        review_result = Some(result);
    }
    if blockers.is_empty()
        && (crate::agent::child_reviewer::has_running_child_runs(db, run_id)
            || crate::agent::job_engine::has_running_jobs(db, run_id))
    {
        blockers.push("验收期间仍有后台任务在执行；请等待或停止后台任务后再提交。".into());
    }
    if interrupted_since(interrupt_rx, generation) {
        blockers.push("已收到停止或替换任务信号，本次不提交交付。".into());
    }
    let _ = diff_context; // 机械对账使用的同一份材料已在 collect_checks 中消费。
    CompletionEvaluation {
        plan_rejection,
        stage_wait: if blockers.len() == coordination_count { stage_wait } else { Vec::new() },
        receipt: FinalizationReceipt {
            handoff,
            receipt_id: format!("fr_{}_s{}", &run_id[..run_id.len().min(8)], step_id),
            diff_hash: receipt_hash,
            scope_revision: context.resource_scope.revision,
            contract_fingerprint: contract_fingerprint(context.review_contract.as_ref()),
            acceptance_fingerprint: acceptance_fingerprint(context, checkpoint, &request_payload),
            review_policy_fingerprint,
            evidence_index_fingerprint,
            frozen_verification_run,
            step_id,
            verification,
            review,
            final_review_role_outputs: review_result.as_ref()
                .map(|result| result.role_outputs.clone())
                .unwrap_or_default(),
            material_notices,
            blockers,
            risk_flags: detect_risk_flags(&context.new_affected_paths()),
            finish_payload: request_payload,
            created_at: Utc::now().to_rfc3339(),
        },
        review_result,
    }
}

pub(crate) fn verification_receipt(
    required: bool,
    current: Option<&ChangeVerification>,
    failures: &[String],
) -> ReceiptVerification {
    if !failures.is_empty() {
        return ReceiptVerification::Failed {
            details: failures.join("\n\n"),
        };
    }
    if !required {
        return ReceiptVerification::NotRequired;
    }
    match current {
        Some(v) if v.is_resolved() && v.status.eq_ignore_ascii_case("verified") => {
            ReceiptVerification::Verified {
                evidence: v.evidence_refs.join("；"),
            }
        }
        Some(v) if v.is_resolved() && v.status.eq_ignore_ascii_case("waived") => {
            ReceiptVerification::Waived {
                reason: v.waived_reason.clone().unwrap_or_default(),
            }
        }
        _ => ReceiptVerification::Pending,
    }
}

fn save_successful_obligation_receipt(
    context: &mut SandwichContext,
    step_id: usize,
    results: &[crate::agent::host_verify::ObligationVerifyResult],
) -> bool {
    if results.is_empty() || results.iter().any(|r| !r.passed) {
        return false;
    }
    context.change_verification = Some(ChangeVerification {
        status: "verified".into(),
        evidence_refs: vec![format!(
            "host_verify:step_{}：{} 项契约义务命令全部退出 0",
            step_id,
            results.len()
        )],
        waived_reason: None,
    });
    true
}

fn review_failure_report(result: &ReviewResult, retries: u32) -> String {
    if result.is_service_failure() {
        return format!("终审未完成，本次尚未取得有效结论，未提交交付。\n诊断：{}\n宿主可为本任务提供一次人工接管确认；已有决定时，请按该决定处理。审查条件或证据没有变化时，重复提交会返回原卡点。普通子 Agent 的审查意见不能代替正式终审。", result.summary);
    }
    let issues = result
        .blocking_issues
        .iter()
        .enumerate()
        .map(|(i, b)| {
            format!(
                "{}. 【{}】[{}] {}\n处理要求：{}",
                i + 1, b.label(),
                b.file,
                b.issue,
                b.requirement
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut report = format!(
        "终审未通过（{} 分），本次未提交交付。\n审查评价：{}\n{}\n{}",
        result.score,
        result.summary,
        issues,
        if result.blocking_issues.iter().all(|issue| issue.correction) {
            "请对照打回原稿，按最新有效证据局部纠正摘要、报告和相关产物中的同一说法，重新生成后核对引用的数值。无依据的说法可删除或收窄，保留已核实内容，避免扩写无关细节。无需为原说法扩展功能。有反证可随稿提交。"
        } else if retries >= 3 {
            "修复或补充反证后仍可重新核验。涉及需求取舍时可请用户澄清；方案批准和重试次数均不代替终审。"
        } else {
            "请补正上述缺陷或证据后重新预检/交付。"
        }
    );
    if let Some(notes) = result.optional_notes() {
        report.push_str("\n【普通建议，仅供参考，不阻断交付】\n");
        report.push_str(&notes);
    }
    report
}

#[allow(clippy::too_many_arguments)]
async fn collect_checks(
    db: &DbState,
    context: &SandwichContext,
    checkpoint: &AgentCheckpoint,
    run_id: &str,
    session_id: &str,
    step_id: usize,
    workspace: &Path,
    git_baseline: &GitBaseline,
    run_started_at: chrono::DateTime<Utc>,
    scope_applicable: bool,
    review_contract_started_this_turn: bool,
) -> (
    Vec<String>,
    Vec<String>,
    Option<crate::agent::finish_guard::DiffContext>,
) {
    let side_effect_count = context
        .side_effects
        .len()
        .saturating_sub(context.inherited_side_effects_count);
    let (task_snapshot, task_files) = crate::agent::reviewer_gatekeeper::task_review_snapshot(
        db, session_id, workspace, context, git_baseline, run_started_at, &[]);
    let diff_context = if side_effect_count > 0 || !task_files.paths.is_empty() {
        let mut affected_paths = context.new_affected_paths();
        affected_paths.extend(task_files.paths.iter().map(|p| p.to_string_lossy().into_owned()));
        let raw_diff = (!task_snapshot.material.is_empty()).then_some(task_snapshot.material);
        Some(
            crate::agent::finish_guard::DiffContext::from_diff_and_paths(
                raw_diff.as_deref(),
                &affected_paths,
            ),
        )
    } else {
        None
    };

    // 诊断义务（triage 取证单下发的问题）与修复义务分流：
    // 前者证据位于"读过的文件"，静态定位即可成立；
    // 后者维持 diff 对账。判别锚点是宿主持久化的判决原单，模型改不了。
    let diagnostic_questions: &[String] = checkpoint
        .triage_verdict
        .as_ref()
        .map(|v| v.investigation_questions.as_slice())
        .unwrap_or(&[]);
    let workflow_observations = crate::agent::finish_guard::completion_claim_blockers_with_diff(
        &context.todo_list,
        context.review_contract.as_ref(),
        review_contract_started_this_turn,
        side_effect_count,
        diff_context.as_ref(),
        Some(workspace),
        diagnostic_questions,
    );
    // 待办状态、契约申报与引用外观不是完成度判决；保留原观察供终审核实。
    let mut open_todos = Vec::new();
    let evidence_blockers = context
        .review_contract
        .as_ref()
        .map(|c| {
            crate::agent::finish_guard::review_contract_evidence_blockers(
                c,
                side_effect_count,
                diff_context.as_ref(),
                Some(workspace),
                diagnostic_questions,
            )
        })
        .unwrap_or_default();

    // 门禁触发遥测：义务证据二分法（diff 对账 / 诊断静态校验）的触发频率
    if !evidence_blockers.is_empty() {
        let route = if diff_context
            .as_ref()
            .map(|d| !d.changed_files.is_empty())
            .unwrap_or(false)
        {
            "finish_obligation_evidence:diff_not_matched"
        } else {
            "finish_obligation_evidence:static_check_failed"
        };
        crate::agent::telemetry::record_gate_fire(
            db,
            &crate::agent::telemetry::GateFireRecord {
                run_id: run_id,
                session_id: session_id,
                step_id: step_id as i64,
                gate: "finish_obligation_evidence",
                route,
            },
        );
    }
    // 门禁适用域交接：义务证据全部为非代码形态（命令输出/退出码/运维状态）时，
    // diff/静态定位对账无判据——机械门不适用，生成 Gate Notice 移交终审 + Skip 遥测。
    // Skip 绝不静默：审计侧靠 finish_obligation_evidence:noncode_refs:not_applicable
    // 的触发率发现"系统性钻空子"（如模型故意只填不可解析引用来逃对账）。
    let mut gate_notices: Vec<String> = context
        .review_contract
        .as_ref()
        .map(|c| {
            crate::agent::finish_guard::noncode_evidence_skip_reasons(
                c,
                side_effect_count,
                diff_context.as_ref(),
                Some(workspace),
            )
            .into_iter()
            .filter_map(|reason| {
                crate::agent::gate_applicability::GateApplicability::not_applicable_owned(reason)
                    .handoff_notice("契约义务证据对账门")
            })
            .collect()
        })
        .unwrap_or_default();
    gate_notices.extend(workflow_observations.into_iter().map(|observation| format!(
        "执行跟踪参考（不单独阻断交付）：{}。请结合原始回执判断实际完成情况，不因未填状态或引用未匹配 diff 要求重复填报。",
        observation
    )));
    if !gate_notices.is_empty() {
        crate::agent::telemetry::record_gate_fire(
            db,
            &crate::agent::telemetry::GateFireRecord {
                run_id: run_id,
                session_id: session_id,
                step_id: step_id as i64,
                gate: "finish_obligation_evidence",
                route: "finish_obligation_evidence:noncode_refs:not_applicable",
            },
        );
    }
    // 「可定位但未落 diff」披露：证据客观存在但不在改动区间——可能是诊断义务
    // （证据本就在只读文件）或陈旧行号。放行不拦截，移交终审做语义核验。
    let undiffed_notices: Vec<String> = context
        .review_contract
        .as_ref()
        .map(|c| {
            crate::agent::finish_guard::undiffed_locatable_notices(
                c,
                diff_context.as_ref(),
                Some(workspace),
            )
            .into_iter()
            .filter_map(|reason| {
                crate::agent::gate_applicability::GateApplicability::not_applicable_owned(reason)
                    .handoff_notice("契约义务证据对账门")
            })
            .collect()
        })
        .unwrap_or_default();
    if !undiffed_notices.is_empty() {
        crate::agent::telemetry::record_gate_fire(
            db,
            &crate::agent::telemetry::GateFireRecord {
                run_id: run_id,
                session_id: session_id,
                step_id: step_id as i64,
                gate: "finish_obligation_evidence",
                route: "finish_obligation_evidence:undiffed_refs:not_applicable",
            },
        );
        gate_notices.extend(undiffed_notices);
    }
    // 【廉价完成防线】评测 oracle 的判分进度是任务完成度的客观事实源：
    // 模型自declared的审查契约/TODO 只覆盖它自己申报的范围（实测：1/24 交付被判
    // succeeded）。oracle 未完成时把缺口作为持久 blocker——与契约证据未决同级，
    // 不因 finish_reviewed 置位或达到重试次数而失效。

    {
        if let Some((index, total, completed)) =
            crate::agent::eval_oracle::query_active_progress().await
        {
            if !completed && index < total {
                open_todos.push(format!(
                "宿主判分进度 {}/{} 未完成：本任务以宿主逐阶段判分为唯一完成标准，禁止以部分阶段通过为由交卷；请读取 CURRENT_STAGE.md 继续实现下一阶段并用 npm test 送验",
                index, total
            ));
            }
        }
    }
    collect_scope_and_targets(
        context,
        checkpoint,
        workspace,
        session_id,
        run_started_at,
        scope_applicable,
        diff_context.as_ref(),
        &mut open_todos,
        &mut gate_notices,
    );
    (open_todos, gate_notices, diff_context)
}

/// Scope 与方案目标对账必须对预检/正式交付采用同一适用域。
fn collect_scope_and_targets(
    context: &SandwichContext,
    checkpoint: &AgentCheckpoint,
    workspace: &Path,
    session_id: &str,
    started: chrono::DateTime<Utc>,
    scope_applicable: bool,
    diff: Option<&crate::agent::finish_guard::DiffContext>,
    blockers: &mut Vec<String>,
    notices: &mut Vec<String>,
) {
    if scope_applicable {
        blockers.extend(
            crate::agent::reviewer_gatekeeper::mechanical_precheck_violations(
                workspace,
                context.active_target_block(),
            )
            .into_iter()
            .map(|v| format!("scope 越界：{}；请补正改动或按已有流程申请扩展范围。", v)),
        );
    } else if context.active_target_block().is_some() {
        notices.push(
            "Scope 边界预检不适用：自由会话未绑定真实工作区，Git diff 判据缺失；移交终审。".into(),
        );
    }
    let targets = checkpoint
        .submitted_plan
        .as_ref()
        .map(|p| p.target_files.as_slice())
        .filter(|p| !p.is_empty())
        .or(checkpoint.approved_target_files.as_deref());
    let Some(targets) = targets else {
        return;
    };
    if !targets
        .iter()
        .any(|t| crate::agent::gate_applicability::is_workspace_target(t, workspace))
    {
        notices
            .push("零交集对账不适用：方案目标全部位于工作区外，Git diff 无判据；移交终审。".into());
        return;
    }
    let tmp = crate::agent::path_guard::get_session_tmp_dir(session_id);
    let mut touched = diff
        .map(|d| crate::agent::main_loop::build_touched_set(d, &tmp))
        .unwrap_or_default();
    crate::agent::main_loop::extend_touched_with_session_tmp(&mut touched, &tmp);
    if targets.iter().any(|t| {
        touched.iter().any(|p| {
            crate::agent::finish_guard::diff::file_paths_match(
                &crate::agent::main_loop::normalize_tmp_declared(t, &tmp),
                p,
            )
        }) || crate::agent::main_loop::declared_target_touched_on_fs(
            t,
            &tmp,
            workspace,
            started.timestamp_millis(),
        )
    }) {
        return;
    }
    let normalized: Vec<String> = targets
        .iter()
        .map(|t| crate::agent::main_loop::normalize_tmp_declared(t, &tmp))
        .collect();
    let near = crate::agent::main_loop::tmp_target_near_misses(&normalized, &touched);
    touched.sort();
    touched.dedup();
    let total = touched.len();
    touched.truncate(12);
    notices.push(format!("方案目标观察（移交终审，不单独阻断）：声明目标与实际改动/产物零交集。\n声明目标：{}\n已观测改动/产物（共 {} 项，最多显示 12 项）：{}\n{}\n请核对是否改用了其他真实路径或任务转为只读；方案目标是先验，路径未命中本身不证明未完成。终审结合用户要求与真实产物判断，不能仅为匹配早期文件名要求制造副本。",
        targets.join(", "), total, touched.join(", "),
        if near.is_empty() { String::new() } else { format!("同名但目录层级不同：{}", near.join("；")) }));
}

#[cfg(test)]
#[path = "evaluate_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "material_change_tests.rs"]
mod material_change_tests;
