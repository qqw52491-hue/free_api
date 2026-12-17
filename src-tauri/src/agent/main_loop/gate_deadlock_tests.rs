    use super::is_gate_block_route;

    #[test]
    fn deadlock_routes_count_toward_escape_hatch() {
        // P3 三锁推诿循环的全部组成路由都应计入
        for route in [
            "plan_gatekeeper:reviewer_retry_limit",
            "plan_gatekeeper:need_human_approval",
            "plan_liveness:submit_plan_in_flight",
            "plan_gatekeeper:review_revisions_required",
            "host_rejection:plan_approval_content_missing",
            "finish_review:blocking",
            "parallel_contract_rejected",
            "plan_tree_parallel_rejected",
            "scope_guard:outside",
            "watch:rejected",
        ] {
            assert!(is_gate_block_route(route), "应计入死锁: {route}");
        }
    }

    #[test]
    fn real_work_and_real_failures_reset_counter() {
        // 成功产出与"模型尝试过但失败"的工具错误都不计入——后者由失败重试/无进展兜底
        for route in [
            "local_file:read:success",
            "local_file:edit:target_not_found",
            "local_file:missing_workspace",
            "tool_input:invalid_parameters",
            "child_worker:spawned",
            "child_reviewer:rejected_or_failed",
            "wait_jobs:resolved",
            "finish",
            "retrieval",
            "web_search_failed",
            "host_rejection:missing_child_run_id",
            "stage_review:blocking_open",
            "plan_gatekeeper:need_plan",
            "plan_gatekeeper:escalated_to_cross_review",
            "host_rejection:ask_human_quota_exhausted",
            "host_rejection:repeat_read",
            "finish_review:passed",
            "unknown",
        ] {
            assert!(!is_gate_block_route(route), "不应计入死锁: {route}");
        }
    }

#[test]
fn gate_wait_survives_restart_and_continue_grants_nothing() {
    use super::*;
    let mut context = context::SandwichContext::new("system".into(), "goal".into());
    let mut cp = AgentCheckpoint::new("mixed".into(), &context);
    cp.set_execution_mode(crate::agent::checkpoint::PlanExecutionMode::PlanApproval);
    cp.stage_review_blockers_open = 2;
    for step in 0..8 {
        let rejection = DispatchResult {
            view: None, success: false, stdout: String::new(), stderr: format!("reason {step}"),
            route: if step % 2 == 0 { "scope_guard:outside" } else { "plan_gatekeeper:need_human_approval" }.into(),
        };
        cp.complete_step(step, &context);
        cp.record_gate_result(&rejection, None, &context);
        assert_eq!(cp.waiting_for_gate_intervention(), step == 7);
    }
    let db = DbState(Arc::new(std::sync::Mutex::new(crate::db::init_db(&":memory:".into()).unwrap())));
    save_checkpoint(&db, &mut cp).unwrap();
    let mut cp = load_checkpoint(&db, "mixed").unwrap().unwrap();
    cp.restore_task_for_entry(&mut context, "继续");
    assert!(cp.waiting_for_gate_intervention());
    assert!(cp.last_error.as_ref().unwrap().contains("reason 7"));
    assert!(cp.last_error.as_ref().unwrap().contains("scope_guard:outside"));
    use crate::agent::conversation::{should_start_new_turn, TaskStartMode};
    let summary = crate::agent::checkpoint::AgentCheckpointSummary::from_checkpoint(cp.clone());
    let form = summary.form.unwrap();
    assert_eq!(form["kind"], "gate_intervention");
    assert_eq!(form["description"], summary.last_error.unwrap());
    let reply = Some(TaskStartMode::GateReply(summary.version));
    assert!(!should_start_new_turn(Some(&cp), reply).unwrap());
    assert!(should_start_new_turn(Some(&cp), Some(TaskStartMode::GateReply(summary.version - 1))).is_err());
    assert!(serde_json::from_value::<TaskStartMode>(json!({"gate_reply":summary.version})).is_err());
    assert!(cp.apply_gate_reply(&db, "run", &mut context, "【门禁介入】结束任务。").unwrap().is_some());
    assert!(cp.apply_gate_reply(&db, "run", &mut context, "只读调查，先核对范围").unwrap().is_none());
    assert!(should_start_new_turn(Some(&cp), reply).is_err());
    assert!(cp.gate_intervention_form().is_none());
    let cp = load_checkpoint(&db, "mixed").unwrap().unwrap();
    assert_eq!(cp.phase, AgentPhase::CallLlm);
    assert_eq!(cp.step_id, 8);
    assert!(!cp.waiting_for_gate_intervention());
    assert_eq!(cp.stage_review_blockers_open, 2);
    assert!(cp.git_destructive_approved_scopes.is_empty());
    assert!(!cp.plan_phase.is_approved());
    assert!(cp.gate_rejections.is_empty());
}

#[tokio::test]
async fn repeated_finish_rejections_pause_even_when_dispatch_succeeds_and_receipt_is_reused() {
    use super::*;
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    use crate::agent::finalization::{evaluate_completion, CompletionMode, ReceiptReview};
    use crate::agent::reviewer_gatekeeper::{GitBaseline, ReviewResult};

    let mock = MockReviewer::new(vec![
        json!({"verdict":"rejected","score":70,"summary":"纠正摘要","blocking_issues":[],
            "correction_issues":[{"file":"摘要","issue":"声称支持姓名过滤","requirement":"纠正摘要"}]}),
        json!({"verdict":"rejected","score":40,"summary":"分页缺陷",
            "blocking_issues":[{"file":"列表页","issue":"第二页重复首行","requirement":"修复分页"}]}),
    ]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::capture(&workspace);
    std::fs::write(workspace.join("report.md"), "过滤结果").unwrap();
    let mut c = context::SandwichContext::new("system".into(), "goal".into());
    c.record_side_effect(1, "local_file".into(), "report.md".into());
    c.change_verification = Some(ChangeVerification {
        status: "waived".into(), evidence_refs: vec![], waived_reason: Some("静态报告".into()),
    });
    let mut cp = AgentCheckpoint::new("session".into(), &c);
    let mut routing = crate::agent::router::ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let start = Utc::now() - chrono::Duration::seconds(1);
    for step in 1..=8 {
        let summary = if step == 1 { "交付草稿一" } else { "交付草稿二" };
        let inst = serde_json::from_value(json!({"tool":"finish","params":{"summary":summary}})).unwrap();
        let dispatched = crate::agent::dispatcher::run_agent_step(
            &mock.db, "session", &inst, &PluginRegistry::new(), Some(&workspace),
        );
        assert!(dispatched.success && dispatched.route == "finish");
        let evaluation = evaluate_completion(
            app.handle(), &mock.db, &mut c, &mut cp, "run", "session", step, &workspace,
            &baseline, start, &routing, &mut rx, &inst, CompletionMode::Finish, false, false,
        ).await;
        assert!(matches!(evaluation.receipt.review, ReceiptReview::Failed { blocking_count: 1, .. }));
        cp.pending_finalization = Some(evaluation.receipt);
        cp.complete_step(step, &c);
        cp.record_gate_result(&dispatched, evaluation.review_result.as_ref(), &c);
        assert_eq!(cp.consecutive_gate_blocked, step as u32);
        assert_eq!(cp.waiting_for_gate_intervention(), step == 8);
    }
    assert_eq!(mock.requests.lock().unwrap().len(), 2);
    let reason = cp.last_error.as_deref().unwrap();
    assert!(reason.contains("finish_review:correction · 声称支持姓名过滤"));
    assert!(reason.contains("finish_review:blocking · 第二页重复首行"));
    assert!(!reason.contains("交付草稿"));
    cp.continue_after_gate(&mut c, "继续修复");
    assert!(!cp.last_final_review_blockers.is_empty());

    // 旧裁决不能影响新工具，服务故障也不能冒充质量拒绝。
    let success = DispatchResult {
        view: None, success: true, stdout: String::new(), stderr: String::new(), route: "finish".into(),
    };
    let old = cp.last_review_result.clone().unwrap();
    for next in [None, Some(ReviewResult::failed_open("超时", "mock", "")), Some(ReviewResult::skipped_empty())] {
        cp.record_gate_result(&success, Some(&old), &c);
        assert_eq!(cp.consecutive_gate_blocked, 1);
        cp.record_gate_result(&success, next.as_ref(), &c);
        assert!(cp.gate_rejections.is_empty());
        assert_eq!(cp.consecutive_gate_blocked, 0);
    }
}

#[tokio::test]
async fn pending_approval_counts_once_per_finish_even_with_cached_blockers() {
    use super::*;
    use crate::agent::checkpoint::PlanExecutionMode;
    use crate::agent::finalization::{evaluate_completion, CompletionMode};
    let data = crate::agent::review_team::tests::TestDb::new();
    let mut c = context::SandwichContext::new("system".into(), "goal".into());
    let mut cp = AgentCheckpoint::new("session".into(), &c);
    cp.plan_mode = PlanExecutionMode::PlanApproval;
    cp.submitted_plan = Some(crate::agent::types::PlanSubmission {
        plan_summary: "列表".into(), ..Default::default()
    });
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let start = Utc::now();
    let mut first_receipt = None;
    for step in 0..=8 {
        let prepare = step == 0;
        let inst = serde_json::from_value(if prepare {
            json!({"prepare_finish":{"summary":"列表已更新"}})
        } else {
            json!({"tool":"finish","params":{"summary":"列表已更新"}})
        }).unwrap();
        let evaluation = evaluate_completion(
            app.handle(), &data.db, &mut c, &mut cp, "run", "session", step, &data.root,
            &crate::agent::reviewer_gatekeeper::GitBaseline::non_git(), start,
            &crate::agent::router::ModelRoutingConfig::default(), &mut rx, &inst,
            if prepare { CompletionMode::Prepare } else { CompletionMode::Finish }, false, false,
        ).await;
        assert!(evaluation.review_result.is_none());
        assert!(!evaluation.receipt.is_ready());
        if prepare {
            assert!(evaluation.plan_rejection.is_none());
            cp.pending_finalization = Some(evaluation.receipt);
            continue;
        }
        let rejected = evaluation.plan_rejection.unwrap();
        assert_eq!(rejected.route, "plan_gatekeeper:need_human_approval");
        let id = evaluation.receipt.receipt_id.clone();
        assert_eq!(first_receipt.get_or_insert(id.clone()), &id);
        cp.pending_finalization = Some(evaluation.receipt);
        cp.complete_step(step, &c);
        cp.record_gate_result(&rejected, None, &c);
        assert_eq!(cp.consecutive_gate_blocked, step as u32);
        assert_eq!(cp.waiting_for_gate_intervention(), step == 8);
    }
    assert!(cp.last_error.as_ref().unwrap().contains("当前方案仍需人工批准"));
    cp.continue_after_gate(&mut c, "继续");
    assert!(!cp.plan_phase.is_approved());
}
