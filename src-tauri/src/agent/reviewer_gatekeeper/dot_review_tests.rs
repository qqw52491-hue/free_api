//! Exercise the regular acceptance path with a temporary Work and local SSE model.
use super::*;
use crate::agent::{
    checkpoint::AgentCheckpoint,
    child_reviewer::retirement_tests::MockReviewer,
    finalization::{evaluate_completion, CompletionEvaluation, CompletionMode, ReceiptReview},
    review_team::tests::{save_review_exclusions, seed_cards, seed_review_model},
    types::AgentInstruction,
};
use serde_json::Value;

fn passed() -> Value {
    json!({"verdict":"passed","score":90,"summary":"核对完成","blocking_issues":[]})
}

fn rejected() -> Value {
    json!({"verdict":"rejected","score":52,"summary":"报告缺口",
        "blocking_issues":[{"file":"report.md","issue":"遗漏测试","requirement":"补上测试"}]})
}

/// The unavailable reviewer has no key, so it fails before making any request.
fn seed(mock: &MockReviewer, dot_model: &str) -> ModelRoutingConfig {
    let conn = mock.db.writer().unwrap();
    conn.execute_batch(
        "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
            VALUES ('dot-home','Dot','mock','now','now'),('session','Work','mock','now','now');
         INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,started_at,updated_at,history_task_id)
            VALUES ('run','session','核对报告','running','[]','now','now','fixture-task');
         INSERT INTO platforms(id,name,base_url,api_key,created_at)
            VALUES ('offline','offline','http://127.0.0.1:1/v1','','now');
         INSERT INTO models(id,platform_id,name,display_name,created_at)
            VALUES ('offline','offline','offline','offline','now');",
    ).unwrap();
    let settings = json!({"dot":{"model":dot_model,"effort":"custom"}});
    conn.execute(
        "INSERT INTO agent_works(id,session_id,owner_session_id,family_id,run_id,settings_json,created_at)
         VALUES ('fixture-task','session','dot-home','fixture-task','run',?1,'now')",
        [settings.to_string()],
    ).unwrap();
    conn.execute(
        "UPDATE models SET provider_capabilities=?1 WHERE id='mock'",
        [json!({"tiers":{"custom":{"reasoning_effort":"max"}}}).to_string()],
    )
    .unwrap();
    conn.execute("DELETE FROM agent_role_cards", []).unwrap();
    let mut routing = ModelRoutingConfig::default();
    routing
        .role_models
        .insert("reviewer".into(), "offline".into());
    routing
}

async fn finish(
    mock: &MockReviewer,
    routing: &ModelRoutingConfig,
    rx: &mut watch::Receiver<u64>,
) -> (CompletionEvaluation, AgentCheckpoint) {
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("report.md"), "需核验的报告").unwrap();
    let mut context = SandwichContext::new("system".into(), "核对报告".into());
    context.history_task_id = "fixture-task".into();
    context.record_side_effect(1, "local_file".into(), "report.md".into());
    let mut cp = AgentCheckpoint::new("session".into(), &context);
    cp.stages.final_review = Some(true);
    let app = tauri::test::mock_app();
    let instruction = AgentInstruction {
        tool: Some("finish".into()),
        params: Some(json!({"summary":"报告已核对","files":["report.md"]})),
        ..Default::default()
    };
    let outcome = evaluate_completion(
        app.handle(),
        &mock.db,
        &mut context,
        &mut cp,
        "run",
        "session",
        10,
        &workspace,
        &GitBaseline::non_git(),
        chrono::Utc::now() - chrono::Duration::seconds(2),
        routing,
        rx,
        &instruction,
        CompletionMode::Finish,
        false,
        false,
    )
    .await;
    cp.record_final_review_finish(
        context.effective_goal(),
        &outcome.receipt,
        outcome.review_result.as_ref(),
    );
    assert!(cp.manual_final_review_at.is_none());
    assert!(cp.manual_final_review_decisions.is_empty());
    (outcome, cp)
}

#[tokio::test]
async fn independent_dot_recheck_uses_its_tier_and_can_collect_evidence_even_on_the_same_model() {
    let mut replies = vec![json!({"bad_output":"first-attempt-only"}); 6];
    replies.extend([json!({"tool":"current_model","params":{}}), passed()]);
    let mock = MockReviewer::new(replies).await;
    let mut routing = seed(&mock, "mock");
    routing.role_models.insert("reviewer".into(), "mock".into());
    let (_tx, mut rx) = watch::channel(0);
    let (outcome, cp) = finish(&mock, &routing, &mut rx).await;
    assert!(outcome.receipt.is_ready(), "{:?}", outcome.receipt);
    assert!(
        matches!(outcome.receipt.review, ReceiptReview::Passed { ref summary, .. } if summary.contains("Dot 独立复核"))
    );
    assert!(cp.final_review_followup("核对报告").is_none());
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 8);
    assert!(requests[..6]
        .iter()
        .all(|r| r.get("reasoning_effort").is_none()));
    assert!(requests[6..].iter().all(|r| r["reasoning_effort"] == "max"));
    let fresh = requests[6]["messages"].to_string();
    assert!(fresh.contains("报告已核对") && !fresh.contains("first-attempt-only"));
    assert!(requests[7]["messages"].to_string().contains("test-model"));
}

#[tokio::test]
async fn verdict_from_primary_backup_or_dot_remains_binding() {
    for (primary, backup, expected) in [
        ("mock", "", "mock"),
        ("offline", "backup", "backup"),
        ("offline", "", "mock"),
    ] {
        let mock = MockReviewer::new(vec![rejected(), passed()]).await;
        let mut routing = seed(&mock, "mock");
        seed_review_model(&mock.db, "backup", "fallback-model", true);
        routing
            .role_models
            .insert("reviewer".into(), primary.into());
        routing.reviewer_backup_model = backup.into();
        let (_tx, mut rx) = watch::channel(0);
        let (outcome, cp) = finish(&mock, &routing, &mut rx).await;
        assert!(!outcome.receipt.is_ready());
        let review = outcome.review_result.unwrap();
        assert_eq!(review.verdict, "rejected");
        assert_eq!(review.model_id, expected);
        assert_eq!(
            review.summary.contains("Dot 独立复核"),
            primary == "offline" && backup.is_empty()
        );
        assert_eq!(cp.last_final_review_blockers[0].issue, "遗漏测试");
        assert!(cp.final_review_followup("核对报告").is_none());
        assert_eq!(mock.requests.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn dot_recheck_starts_only_after_the_configured_backup_also_fails() {
    let mut replies = vec![json!({"broken": true}); 6];
    replies.push(passed());
    let mock = MockReviewer::new(replies).await;
    let mut routing = seed(&mock, "mock");
    seed_review_model(&mock.db, "backup", "fallback-model", true);
    routing.reviewer_backup_model = "backup".into();
    let (_tx, mut rx) = watch::channel(0);
    let (outcome, _) = finish(&mock, &routing, &mut rx).await;
    assert!(outcome.receipt.is_ready(), "{:?}", outcome.receipt);
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    assert!(requests[..6].iter().all(|r| r["model"] == "fallback-model"));
    assert_eq!(requests[6]["reasoning_effort"], "max");
}

#[tokio::test]
async fn interrupted_review_cannot_start_a_dot_recheck() {
    let (tx, mut rx) = watch::channel(0);
    let mock = MockReviewer::with_request_hook(vec![json!({"broken": true})], move || {
        tx.send_modify(|generation| *generation += 1);
    })
    .await;
    let mut routing = seed(&mock, "mock");
    routing.role_models.insert("reviewer".into(), "mock".into());
    let (outcome, _) = finish(&mock, &routing, &mut rx).await;
    assert!(!outcome.receipt.is_ready());
    assert!(!outcome
        .review_result
        .unwrap()
        .summary
        .contains("Dot 独立复核"));
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn failed_dot_recheck_is_bounded_and_still_offers_manual_takeover() {
    let mock = MockReviewer::new(vec![json!({"broken": true})]).await;
    let routing = seed(&mock, "mock");
    let (_tx, mut rx) = watch::channel(0);
    let (outcome, cp) = finish(&mock, &routing, &mut rx).await;
    assert!(!outcome.receipt.is_ready());
    let review = outcome.review_result.unwrap();
    assert_eq!(review.verdict, "failed_open");
    assert!(review.summary.contains("Dot 独立复核"));
    assert_eq!(mock.requests.lock().unwrap().len(), 6);
    assert_eq!(
        cp.final_review_followup("核对报告").unwrap().get_params()["kind"],
        "final_review_takeover"
    );
}

#[tokio::test]
async fn no_dot_override_after_exclusion_role_lock_or_loss_of_ownership() {
    for condition in ["excluded", "locked", "different owner", "stale attempt"] {
        let mock = MockReviewer::new(vec![passed()]).await;
        let routing = seed(&mock, "mock");
        match condition {
            "excluded" => save_review_exclusions(&mock.db, "session", &["mock"]),
            "locked" => {
                crate::agent::tools::role_manager::upsert_card(&mock.db,
                    &json!({"name":"reviewer","allowed_kinds":"reviewer","model_id":"offline","model_locked":true})
                ).unwrap();
            }
            "different owner" => {
                mock.db
                    .writer()
                    .unwrap()
                    .execute("UPDATE agent_works SET owner_session_id=NULL", [])
                    .unwrap();
            }
            _ => {
                mock.db
                    .writer()
                    .unwrap()
                    .execute("UPDATE agent_works SET run_id='later'", [])
                    .unwrap();
            }
        }
        let (_tx, mut rx) = watch::channel(0);
        let (outcome, _) = finish(&mock, &routing, &mut rx).await;
        assert!(
            outcome.review_result.unwrap().is_service_failure(),
            "{condition}"
        );
        assert!(mock.requests.lock().unwrap().is_empty(), "{condition}");
    }
}

#[tokio::test]
async fn committee_replaces_only_the_unavailable_seat_and_keeps_both_roles() {
    let mock = MockReviewer::new(vec![rejected(), passed()]).await;
    let mut routing = seed(&mock, "mock");
    routing.stage_review_committee = true;
    seed_cards(&mock.db, 2);
    mock.db
        .writer()
        .unwrap()
        .execute(
            "UPDATE agent_role_cards SET model_id='offline' WHERE name='review_0'",
            [],
        )
        .unwrap();
    let (_tx, mut rx) = watch::channel(0);
    let (outcome, _) = finish(&mock, &routing, &mut rx).await;
    let review = outcome.review_result.unwrap();
    assert_eq!(review.verdict, "rejected");
    assert_eq!(review.blocking_issues.len(), 1);
    assert!(
        review.summary.contains("有效结论 2 位"),
        "{}",
        review.summary
    );
    assert_eq!(review.summary.matches("Dot 独立复核").count(), 1);
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests
        .iter()
        .any(|r| r["reasoning_effort"] == "max"
            && r["messages"].to_string().contains("REVIEW_MEMBER_0")));
    assert!(requests.iter().any(|r| r.get("reasoning_effort").is_none()
        && r["messages"].to_string().contains("REVIEW_MEMBER_1")));
}
