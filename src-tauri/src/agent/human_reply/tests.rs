use super::*;
use crate::agent::review_team::tests::TestDb;

fn fixture(reply: &str) -> (TestDb, SandwichContext, AgentCheckpoint) {
    let data = TestDb::new();
    let context = SandwichContext::new("sys".into(), "task".into());
    let mut cp = AgentCheckpoint::new("human-reply-fixture".into(), &context);
    let command = "git checkout -- config/";
    cp.block_git_destructive(command);
    cp.git_destructive_scopes
        .insert(command.into(), "scope-before-reply".into());
    cp.git_destructive_mark_asked("是否执行 `git checkout -- config/`？");
    cp.register_human_reply("是否执行 git checkout -- config/？", reply, false);
    (data, context, cp)
}

#[test]
fn free_text_never_approves_or_rejects_without_a_model_decision() {
    for reply in [
        "不可以",
        "我还没有同意",
        "请先解释怎么执行",
        "确认执行",
        "可以，先说明用途",
    ] {
        let (_, _, cp) = fixture(reply);
        assert!(cp.git_destructive_approved_scopes.is_empty());
        assert_eq!(cp.pending_human_reply.as_ref().unwrap().reply, reply);
        let card = cp.plan_gate_projection();
        let prompt = crate::agent::context::render::ContextRenderer::render_plan_gate(Some(&card));
        assert!(prompt.contains(reply) && prompt.contains("human_reply_decision"));
    }
}

#[test]
fn model_judgment_is_source_bound_atomic_and_survives_restore() {
    let (data, mut context, cp) = fixture("不用操作，先解释");
    let mut cp: AgentCheckpoint =
        serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
    let source = cp.pending_human_reply.clone().unwrap();
    let mut decision = HumanReplyDecision {
        reply_id: "old-reply".into(),
        git_decisions: vec![GitReplyDecision {
            command: "git checkout -- config/".into(),
            approved: true,
        }],
        plan_approved: None,
        reason: "model judgment".into(),
    };
    assert!(cp
        .apply_human_reply_decision(&data.db, &mut context, &decision)
        .is_err());
    assert!(cp.git_destructive_approved_scopes.is_empty());
    decision.reply_id = source.reply_id;
    decision.git_decisions.push(GitReplyDecision {
        command: "git reset --hard".into(),
        approved: true,
    });
    assert!(cp
        .apply_human_reply_decision(&data.db, &mut context, &decision)
        .is_err());
    assert!(cp.git_destructive_approved_scopes.is_empty());
    decision.git_decisions.truncate(1);
    decision.git_decisions[0].approved = false;
    cp.apply_human_reply_decision(&data.db, &mut context, &decision)
        .unwrap();
    assert!(cp.git_destructive_approved_scopes.is_empty());
    assert!(cp.pending_human_reply.is_none());
    assert_eq!(
        cp.last_human_reply_resolution
            .as_ref()
            .unwrap()
            .source
            .reply,
        "不用操作，先解释"
    );
    cp.apply_human_reply_decision(&data.db, &mut context, &decision)
        .unwrap();
    assert!(
        cp.git_destructive_approved_scopes.is_empty(),
        "恢复重放不能新发许可"
    );
}

#[test]
fn model_plan_approval_cannot_be_borrowed_from_an_unrelated_question() {
    let (data, mut context, mut cp) = fixture("确认执行");
    let id = cp.pending_human_reply.as_ref().unwrap().reply_id.clone();
    let decision = HumanReplyDecision {
        reply_id: id,
        git_decisions: vec![],
        plan_approved: Some(true),
        reason: "model judgment".into(),
    };
    assert!(cp
        .apply_human_reply_decision(&data.db, &mut context, &decision)
        .is_err());
    assert_ne!(cp.plan_phase, PlanPhase::Approved);
    cp.register_human_reply("批准这个完整方案吗？", "我还没有同意", true);
    assert_ne!(cp.plan_phase, PlanPhase::Approved);
    let mut decision = decision;
    decision.reply_id = cp.pending_human_reply.as_ref().unwrap().reply_id.clone();
    decision.plan_approved = Some(false);
    cp.apply_human_reply_decision(&data.db, &mut context, &decision)
        .unwrap();
    assert_eq!(cp.plan_phase, PlanPhase::Reviewing);
}

#[test]
fn approving_a_plan_preserves_open_stage_findings() {
    let (data, mut context, mut cp) = fixture("批准方案");
    cp.stage_review_blockers_open = 2;
    cp.apply_explicit_plan_decision(&data.db, &mut context, true, "批准当前方案？", "批准");
    assert_eq!(cp.plan_phase, PlanPhase::Approved);
    assert_eq!(cp.stage_review_blockers_open, 2);
}

#[test]
fn delayed_plan_decisions_are_bound_to_the_presented_version_after_restore() {
    use crate::agent::plan_submit::record_plan_without_review;
    use crate::agent::types::PlanSubmission;
    let (data, mut context, mut cp) = fixture("同意方案 A");
    cp.plan_mode = crate::agent::checkpoint::PlanExecutionMode::PlanApproval;
    let mut plan = PlanSubmission {
        plan_summary: "更新列表".into(),
        target_files: vec!["a.rs".into()],
        intended_verification: "检查列表".into(),
        ..Default::default()
    };
    record_plan_without_review(&mut cp, &plan, 1).unwrap();
    cp.register_human_reply("批准方案 A 吗？", "同意方案 A", true);
    let decision = HumanReplyDecision {
        reply_id: cp.pending_human_reply.as_ref().unwrap().reply_id.clone(),
        git_decisions: vec![], plan_approved: Some(true), reason: "同意 A".into(),
    };
    let saved = serde_json::to_value(&cp).unwrap();
    let mut original: AgentCheckpoint = serde_json::from_value(saved.clone()).unwrap();
    original.apply_human_reply_decision(&data.db, &mut context, &decision).unwrap();
    assert!(original.plan_phase.is_approved());

    for case in ["different_target", "resubmitted", "legacy"] {
        let mut snapshot = saved.clone();
        if case == "legacy" {
            snapshot["pending_human_reply"].as_object_mut().unwrap().remove("plan_version");
        }
        let mut restored: AgentCheckpoint = serde_json::from_value(snapshot).unwrap();
        if case != "legacy" {
            plan.target_files[0] = if case == "different_target" { "b.rs" } else { "a.rs" }.into();
            record_plan_without_review(&mut restored, &plan, if case == "resubmitted" { 2 } else { 1 }).unwrap();
        }
        assert!(!restored.plan_gate_projection().pending_human_reply.unwrap().plan_requested);
        for accepted in [true, false] {
            let mut stale = decision.clone();
            stale.plan_approved = Some(accepted);
            assert!(restored.apply_human_reply_decision(&data.db, &mut context, &stale).unwrap_err().contains("版本"));
            assert!(!restored.plan_phase.is_approved());
            assert!(restored.approved_plan_summary.is_none());
        }
    }
}
