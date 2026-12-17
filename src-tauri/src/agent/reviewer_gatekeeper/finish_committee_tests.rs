use super::*;
use crate::agent::child_reviewer::retirement_tests::MockReviewer;

fn passed() -> serde_json::Value {
    json!({"verdict":"passed","score":85,"summary":"独立核对完成","blocking_issues":[],"nit_issues":[]})
}

#[test]
fn individually_cancelled_member_neither_approves_nor_erases_other_members_blockers() {
    let cancelled = ReviewResult::cancelled("人工停止，本任务排除", "slow", "hash");
    let mut approved = ReviewResult::skipped_empty();
    approved.model_id = "fast".into();
    let merged = aggregate_committee_results(vec![("slow".into(), cancelled.clone()), ("fast".into(), approved.clone())]);
    assert!(merged.is_passed());
    assert!(merged.summary.contains("有效结论 1 位"));
    assert!(merged.summary.contains("通道失败 0 位"));
    assert!(merged.summary.contains("人工停止或本任务排除 1 位"));
    approved.verdict = "rejected".into();
    approved.blocking_issues.push(BlockingIssue { correction: false, file:"src/a.rs".into(), issue:"真实权限缺口".into(), requirement:"修复".into() });
    let rejected = aggregate_committee_results(vec![("slow".into(),cancelled.clone()),("fast".into(),approved)]);
    assert!(!rejected.is_passed());
    assert_eq!(rejected.blocking_issues.len(), 1);
    let all_cancelled = aggregate_committee_results(vec![
        ("slow".into(), cancelled),
        ("other".into(), ReviewResult::cancelled("本任务排除", "other", "hash")),
    ]);
    assert_eq!(all_cancelled.verdict, "cancelled");
    assert_eq!(all_cancelled.model_id, "slow,other");
    assert!(!all_cancelled.is_passed(), "全取消不能当批准");
}

async fn review(
    mock: &MockReviewer,
    committee: bool,
    rx: &mut watch::Receiver<u64>,
) -> ReviewResult {
    review_task(mock, committee, rx, true, false, true).await.0
}

async fn review_task(
    mock: &MockReviewer,
    committee: bool,
    rx: &mut watch::Receiver<u64>,
    writes: bool,
    mechanical_only: bool,
    complex: bool,
) -> (ReviewResult, Vec<serde_json::Value>) {
    let session = format!("committee-session-{}", uuid::Uuid::new_v4());
    review_task_in_session(mock, committee, rx, writes, mechanical_only, complex, &session).await
}

async fn review_task_in_session(
    mock: &MockReviewer,
    committee: bool,
    rx: &mut watch::Receiver<u64>,
    writes: bool,
    mechanical_only: bool,
    complex: bool,
    session_id: &str,
) -> (ReviewResult, Vec<serde_json::Value>) {
    let mut context = SandwichContext::new("sys".into(), "完成当前任务".into());
    let baseline = GitBaseline::capture(&mock.root);
    if writes {
        std::fs::write(mock.root.join("report.md"), "本轮生成的待审查报告").unwrap();
        context.record_side_effect(1, "write_file".into(), "report.md".into());
    }
    let mut routing = ModelRoutingConfig::default();
    routing.stage_review_committee = committee;
    routing.role_models.insert("reviewer".into(), "mock".into());
    let mut triage = crate::agent::triage::TriageVerdict::fallback("fixture");
    if !complex { triage.route = "direct".into(); }
    triage.final_review_mode = if mechanical_only { "mechanical_only" } else { "artifact_quality" }.into();
    triage.final_review_roles = vec!["missing_candidate".into(), "review_0".into()];
    let app = tauri::test::mock_app();
    use tauri::Listener;
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    for channel in [format!("agent-progress-{session_id}"), format!("agent-log-{session_id}")] {
        let out = events.clone();
        app.listen(channel, move |event| {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(event.payload()) {
                out.lock().unwrap().push(value);
            }
        });
    }
    let result = super::super::evaluate_finish_diff(
        app.handle(),
        &mock.db,
        &context,
        &routing,
        1,
        &mock.root,
        &baseline,
        chrono::Utc::now(),
        session_id,
        rx,
        None,
        None,
        &[],
        None,
        None,
        &[],
        None,
        Some(&triage),
        None,
        Some("这是需要核对的完整分析报告"),
        &[],
        false,
    )
    .await;
    let recorded = events.lock().unwrap().clone();
    (result.result, recorded)
}

#[tokio::test]
async fn final_review_keeps_roles_on_an_allowed_model_and_leaves_all_excluded_unreviewed() {
    use crate::agent::review_team::tests::{save_review_exclusions, seed_cards, seed_review_model};
    let mock = MockReviewer::new(vec![passed(); 4]).await;
    seed_cards(&mock.db, 4);
    seed_review_model(&mock.db, "excluded", "must-not-be-called", true);
    for name in ["review_0", "review_1", "review_2"] {
        crate::agent::tools::role_manager::upsert_card(
            &mock.db, &json!({"name":name,"model_id":"excluded","allowed_kinds":"reviewer",
                "persona_prompt":format!("PRESERVE_ROLE_{name}")}),
        ).unwrap();
    }
    let session = "final-exclusion";
    save_review_exclusions(&mock.db, session, &["excluded"]);
    let (_tx, mut rx) = watch::channel(0);
    for committee in [false, true] {
        let (result, _) = review_task_in_session(&mock, committee, &mut rx, true, false, true, session).await;
        assert!(result.is_passed(), "{result:?}");
    }
    {
        let requests = mock.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[0].to_string().contains("PRESERVE_ROLE_review_0"));
        assert!(requests[1..].iter().any(|request| request.to_string().contains("PRESERVE_ROLE_review_0")));
        for request in requests.iter() {
            assert_eq!(request["model"], "test-model");
        }
    }
    save_review_exclusions(&mock.db, session, &["excluded", "mock"]);
    let (result, _) = review_task_in_session(&mock, true, &mut rx, true, false, true, session).await;
    assert!(result.is_service_failure());
    assert!(result.summary.contains(crate::agent::review_team::NO_REVIEW_MODEL));
    assert_eq!(mock.requests.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn committee_choice_does_not_trigger_reviews_or_member_progress_for_exempt_tasks() {
    let mock = MockReviewer::new(vec![passed()]).await;
    crate::agent::review_team::tests::seed_cards(&mock.db, 3);
    let (_tx, mut rx) = watch::channel(0);
    for committee in [false, true] {
        // 包含已有工作区改动时的只读新问答；mechanical_only 则即使有本轮写入仍走既有机械核验。
        for (writes, mechanical) in [(false, false), (false, true), (true, true)] {
            let (result, events) = review_task(&mock, committee, &mut rx, writes, mechanical, false).await;
            assert!(result.is_passed(), "{result:?}");
            assert!(result.summary.contains("已跳过"));
            assert_eq!(mock.requests.lock().unwrap().len(), 0, "人数开关不能新增审查请求");
            assert!(!events.iter().any(|v| v["type"] == "finish_review_progress"), "免审不能生成成员面板");
            assert!(!events.iter().any(|v| v.as_str().is_some_and(|s| s.contains("多人终审本轮选择"))));
        }
    }
}

#[tokio::test]
async fn required_committee_reviews_have_three_independent_contexts() {
    let mock = MockReviewer::concurrent(vec![passed()], 3).await;
    crate::agent::review_team::tests::seed_cards(&mock.db, 3);
    let (_tx, mut rx) = watch::channel(0);
    let result = review(&mock, true, &mut rx).await;
    assert!(result.is_passed(), "{result:?}");
    assert!(result.summary.contains("有效结论 3 位"));
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for i in 0..3 {
        assert!(requests.iter().any(|r| r["messages"]
            .to_string()
            .contains(&format!("REVIEW_MEMBER_{i}"))));
    }
    drop(requests);
    // 单人夹具不复用三路齐套屏障；相同任务选择单人时只调用一位。
    let single_mock = MockReviewer::new(vec![passed()]).await;
    crate::agent::review_team::tests::seed_cards(&single_mock.db, 3);
    let result = review(&single_mock, false, &mut rx).await;
    assert!(result.is_passed());
    let requests = single_mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let input = requests[0]["messages"].to_string();
    assert!(input.contains("REVIEW_MEMBER_0"), "must try the next available recommended role");
    assert!(input.contains(crate::agent::review_tools::TEST_EVIDENCE_GUIDANCE.trim()), "final reviewer must receive evidence-target advice");
}

#[tokio::test]
async fn committee_preserves_one_members_real_blocker_without_score_voting() {
    let mut blocked = passed();
    blocked["score"] = json!(100);
    blocked["verdict"] = json!("rejected");
    blocked["blocking_issues"] =
        json!([{"file":"report.md","issue":"报告断言与实际输出矛盾","requirement":"纠正结论"}]);
    let mock = MockReviewer::new(vec![passed(), blocked, passed()]).await;
    crate::agent::review_team::tests::seed_cards(&mock.db, 3);
    let (_tx, mut rx) = watch::channel(0);
    let result = review(&mock, true, &mut rx).await;
    assert!(!result.is_passed());
    assert!(!result.is_service_failure());
    assert_eq!(result.blocking_issues.len(), 1);
    assert!(result.blocking_issues[0]
        .issue
        .contains("报告断言与实际输出矛盾"));
    assert_eq!(mock.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn committee_replaces_an_unavailable_default_model_without_losing_the_role() {
    let mock = MockReviewer::new(vec![passed()]).await;
    crate::agent::review_team::tests::seed_cards(&mock.db, 1);
    let (_tx, mut rx) = watch::channel(0);
    let single = review(&mock, true, &mut rx).await;
    assert!(single.is_passed());
    assert!(single.summary.contains("实际为单人"));
    crate::agent::review_team::tests::seed_cards(&mock.db, 3);
    crate::agent::tools::role_manager::upsert_card(
        &mock.db,
        &json!({"name":"review_1","model_id":"missing-model","persona_prompt":"PRESERVE_UNAVAILABLE_DEFAULT_ROLE"}),
    )
    .unwrap();
    let partial = review(&mock, true, &mut rx).await;
    assert!(partial.is_passed(), "{partial:?}");
    assert!(!partial.is_service_failure());
    assert!(partial.summary.contains("通道失败 0 位"));
    assert!(partial.summary.contains("有效结论 3 位"));
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests[1..].iter().any(|request| request.to_string().contains("PRESERVE_UNAVAILABLE_DEFAULT_ROLE")));
}

#[tokio::test]
async fn committee_one_valid_member_can_pass_but_all_unavailable_cannot() {
    let mock = MockReviewer::new(vec![passed()]).await;
    crate::agent::review_team::tests::seed_cards(&mock.db, 3);
    for i in [1, 2] {
        crate::agent::tools::role_manager::upsert_card(&mock.db,
            &json!({"name":format!("review_{i}"),"model_id":"missing-model","model_locked":true})).unwrap();
    }
    let (_tx, mut rx) = watch::channel(0);
    let out = review(&mock, true, &mut rx).await;
    assert!(out.is_passed(), "{out:?}");
    assert_eq!(out.score, 85);
    assert!(out.summary.contains("有效结论 1 位"));
    assert!(out.summary.contains("实际为单人"));
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
    crate::agent::tools::role_manager::upsert_card(&mock.db,
        &json!({"name":"review_0","model_id":"missing-model","model_locked":true})).unwrap();
    let out = review(&mock, true, &mut rx).await;
    assert!(!out.is_passed());
    assert!(out.is_service_failure());
    assert!(out.summary.contains(crate::agent::review_team::NO_REVIEW_MODEL));
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
}

#[test]
fn committee_skipped_and_unavailable_are_not_effective_reviews() {
    // skipped_empty 是既有“无修改直通批准”，不是 skipped 枚举。
    let mut skipped = ReviewResult::skipped_empty();
    skipped.verdict = "skipped".into();
    let out = aggregate_committee_results(vec![
        ("A".into(), skipped),
        ("B".into(), ReviewResult::failed_open("timeout", "m", "hash")),
    ]);
    assert!(!out.is_passed());
    assert!(out.is_service_failure());
    assert_eq!(out.score, 0);
}

#[test]
fn committee_fills_slots_after_filtering_unavailable_role_inputs() {
    let fixture = crate::agent::review_team::tests::TestDb::new();
    crate::agent::review_team::tests::seed_cards(&fixture.db, 6);
    let schema = json!({"fields":[{
        "name":"scope", "field_type":"string", "required":true, "description":"Scope",
    }]}).to_string();
    for name in ["review_0", "review_1", "review_2"] {
        crate::agent::tools::role_manager::upsert_card(&fixture.db, &json!({
            "name":name, "input_schema":schema,
        })).unwrap();
    }
    let context = SandwichContext::new("sys".into(), "goal".into());
    let cards = crate::agent::review_team::review_team_where(
        &fixture.db, &context, &[], &[], true, None,
        crate::agent::review_team::review_inputs_available,
    );
    assert_eq!(cards.iter().map(|card| card.name.as_str()).collect::<Vec<_>>(),
        ["review_3", "review_4", "review_5"]);
}

#[test]
fn committee_preserves_each_roles_custom_output() {
    let make_result = |role: &str, value: &str| {
        let mut result = super::super::parse_reviewer_json(&passed().to_string(), "m", "hash", 1).unwrap();
        result.role_outputs.push(crate::agent::reviewer_gatekeeper::FinalReviewRoleOutput {
            role: role.into(),
            fields: [("scope".into(), json!(value))].into_iter().collect(),
        });
        ("Same display label".into(), result)
    };
    let result = aggregate_committee_results(vec![
        make_result("api", "backend"),
        make_result("ui", "frontend"),
    ]);
    assert_eq!(result.role_outputs[0].role, "api");
    assert_eq!(result.role_outputs[0].fields["scope"], json!("backend"));
    assert_eq!(result.role_outputs[1].role, "ui");
    assert_eq!(result.role_outputs[1].fields["scope"], json!("frontend"));
}

#[test]
fn committee_partial_pass_is_overridden_by_explicit_stop() {
    let pass = super::super::parse_reviewer_json(&passed().to_string(), "m", "hash", 1).unwrap();
    let out = settle_committee_results(vec![
        ("A".into(), pass),
        ("B".into(), ReviewResult::failed_open("cancelled", "m", "hash")),
    ], true);
    assert!(!out.is_passed());
    assert!(out.is_service_failure());
    assert!(out.summary.contains("已停止"));
}

#[tokio::test]
async fn committee_stop_cannot_turn_into_a_pass() {
    let (tx, mut rx) = watch::channel(0);
    let mock = MockReviewer::with_request_hook(vec![passed()], move || {
        tx.send_replace(1);
    })
    .await;
    crate::agent::review_team::tests::seed_cards(&mock.db, 3);
    let result = review(&mock, true, &mut rx).await;
    assert!(!result.is_passed());
}

#[test]
fn unit_committee_aggregation_preserves_blocker_and_service_failure() {
    let pass = super::super::parse_reviewer_json(&passed().to_string(), "m", "hash", 1).unwrap();
    let mut block = pass.clone();
    block.verdict = "rejected".into();
    block.blocking_issues.push(BlockingIssue {
        correction: false,
        file: "a.rs".into(),
        issue: "真实阻塞".into(),
        requirement: "修复".into(),
    });
    let mut out = aggregate_committee_results(vec![
        ("A".into(), pass.clone()),
        ("B".into(), block.clone()),
    ]);
    assert!(!out.is_passed());
    assert!(!out.is_service_failure());
    assert_eq!(out.blocking_issues.len(), 1);
    assert!(out.blocking_issues[0].issue.contains("B"));
    out = aggregate_committee_results(vec![
        ("B".into(), block),
        (
            "C".into(),
            ReviewResult::failed_open("timeout", "m", "hash"),
        ),
    ]);
    assert!(!out.is_service_failure());
    assert_eq!(out.verdict, "rejected");
    assert_eq!(out.blocking_issues.len(), 1);
    assert!(out.summary.contains("通道失败 1 位"));
    out = aggregate_committee_results(vec![("A".into(), pass)]);
    assert!(out.is_passed());
    assert!(out.summary.contains("实际为单人"));
}

#[tokio::test]
async fn complex_readonly_task_starts_independent_final_review() {
    for committee in [false, true] {
        let mock = MockReviewer::new(vec![passed()]).await;
        crate::agent::review_team::tests::seed_cards(&mock.db, 3);
        let (_tx, mut rx) = watch::channel(0);
        let (result, _) = review_task(&mock, committee, &mut rx, false, false, true).await;
        assert!(result.is_passed(), "{result:?}");
        assert!(!result.summary.contains("已跳过"));
        assert_eq!(
            mock.requests.lock().unwrap().len(),
            if committee { 3 } else { 1 }
        );
    }
}
