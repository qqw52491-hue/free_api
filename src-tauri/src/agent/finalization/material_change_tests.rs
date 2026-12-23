//! 合成运行产物经真实终审入口交给审查员，不依赖供应商或真实会话。
use super::*;
use crate::agent::child_reviewer::retirement_tests::MockReviewer;
use std::cell::Cell;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

tokio::task_local! {
    static MATERIAL_AFTER_MECHANICAL_REVIEW: Cell<Option<&'static str>>;
}

pub(super) fn change_after_mechanical_review(workspace: &Path) {
    if let Ok(Some(body)) = MATERIAL_AFTER_MECHANICAL_REVIEW.try_with(Cell::take) {
        std::fs::write(workspace.join("runtime/status.json"), body).unwrap();
    }
}

fn pass() -> Value {
    json!({"verdict":"passed","score":90,"summary":"变化与本次结论无关，可以交付",
        "blocking_issues":[],"nit_issues":[]})
}

fn reject_changed_material() -> Value {
    json!({"verdict":"rejected","score":90,"summary":"新材料使报告断言失实",
        "blocking_issues":[{"file":"runtime/status.json","issue":"报告断言与当前结果矛盾","requirement":"纠正断言并补充证据"}],"nit_issues":[]})
}

fn mechanical_triage() -> crate::agent::triage::TriageVerdict {
    serde_json::from_value(json!({
        "route": "direct",
        "final_review_mode": "mechanical_only"
    }))
    .unwrap()
}

struct Scenario {
    mock: MockReviewer,
    workspace: std::path::PathBuf,
    baseline: GitBaseline,
    context: SandwichContext,
    checkpoint: AgentCheckpoint,
    routing: ModelRoutingConfig,
    start: chrono::DateTime<Utc>,
    session: String,
}

impl Drop for Scenario {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.workspace);
    }
}

impl Scenario {
    async fn new(
        responses: Vec<Value>,
        continuous: bool,
        stop: Option<watch::Sender<u64>>,
    ) -> Self {
        let workspace =
            std::env::temp_dir().join(format!("material-decision-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(workspace.join("runtime")).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        std::fs::write(workspace.join("runtime/status.json"), r#"{"count":0}"#).unwrap();
        let baseline = GitBaseline::non_git();
        let changed_workspace = workspace.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = MockReviewer::with_request_hook(responses, move || {
            let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
            if continuous || call == 1 {
                std::fs::write(
                    changed_workspace.join("runtime/status.json"),
                    format!("{{\"count\":{call}}}"),
                )
                .unwrap();
            }
            if let Some(tx) = &stop {
                let _ = tx.send(1);
            }
        })
        .await;
        let mut context =
            SandwichContext::new("system".into(), "只读分析运行状态，交付结论".into());
        context.record_side_effect(1, "local_shell".into(), "运行查询的保守台账".into());
        context.change_verification = Some(ChangeVerification {
            status: "waived".into(),
            evidence_refs: vec![],
            waived_reason: Some("只读报告，由终审核对".into()),
        });
        let checkpoint = AgentCheckpoint::new("session".into(), &context);
        let mut routing = ModelRoutingConfig::default();
        routing.role_models.insert("reviewer".into(), "mock".into());
        Self {
            mock,
            workspace,
            baseline,
            context,
            checkpoint,
            routing,
            start: Utc::now() - chrono::Duration::seconds(1),
            session: format!("material-{}", uuid::Uuid::new_v4()),
        }
    }

    async fn evaluate(&mut self, rx: &mut watch::Receiver<u64>) -> CompletionEvaluation {
        self.evaluate_details(rx, "").await
    }

    async fn evaluate_details(&mut self, rx: &mut watch::Receiver<u64>, details: &str) -> CompletionEvaluation {
        let instruction: AgentInstruction = serde_json::from_value(json!({"tool":"finish",
            "command":{"summary":"运行状态诊断报告", "details":details, "files":["runtime/status.json"]}}))
        .unwrap();
        self.evaluate_instruction(rx, &instruction).await
    }

    async fn evaluate_instruction(&mut self, rx: &mut watch::Receiver<u64>, instruction: &AgentInstruction) -> CompletionEvaluation {
        let app = tauri::test::mock_app();
        evaluate_completion(
            app.handle(),
            &self.mock.db,
            &mut self.context,
            &mut self.checkpoint,
            "material-run",
            &self.session,
            10,
            &self.workspace,
            &self.baseline,
            self.start,
            &self.routing,
            rx,
            instruction,
            CompletionMode::Finish,
            false,
            false,
        )
        .await
    }
}

#[tokio::test]
async fn finish_patch_rehydrates_only_the_current_session_draft_and_rechecks_it() {
    use crate::agent::checkpoint::{load_checkpoint, save_checkpoint};
    let mut s = Scenario::new(vec![reject_changed_material(), pass()], false, None).await;
    let (_tx, mut rx) = watch::channel(0);
    let original: AgentInstruction = serde_json::from_value(json!({"tool":"finish","params":{
        "summary":"原稿摘要","details":"错误说法，同名，同名。","artifacts":["runtime/status.json"],
        "evidence_items":[{"title":"状态","detail":"仅查状态文件"}]
    }})).unwrap();
    let rejected = s.evaluate_instruction(&mut rx, &original).await;
    assert!(!rejected.receipt.is_ready());
    s.checkpoint.pending_finalization = Some(rejected.receipt);
    let mut text = String::from("退回原因");
    assert!(archive_rejected(&s.checkpoint, &mut text));
    let id = crate::agent::run_trace::save_step_output_with_meta(
        &s.mock.db, &s.session, 10, "finish", "提交", "finish_challenged", &text,
    ).unwrap();
    s.checkpoint.rejected_draft.as_mut().unwrap().output_id = Some(id.clone());
    // Pending evaluation can be cleared by edits before a resubmission.
    s.checkpoint.pending_finalization = None;
    let run = s.checkpoint.run_id.clone();
    save_checkpoint(&s.mock.db, &mut s.checkpoint).unwrap();
    s.checkpoint = load_checkpoint(&s.mock.db, &run).unwrap().unwrap();
    let make = |base: &str, anchor: &str| -> AgentInstruction {
        serde_json::from_value(json!({"tool":"finish_patch","params":{"base_output_id":base,
            "summary":"新摘要","edits":[{"field":"details","target_content":anchor,"replacement_content":"已核实"}]
        }})).unwrap()
    };
    for (session, base, anchor) in [
        ("another", id.as_str(), "错误说法"),
        (s.session.as_str(), "older", "错误说法"),
        (&s.session, &id, "同名"),
        (&s.session, &id, "缺失")
    ] {
        let mut bad = make(base, anchor);
        let before = bad.get_params();
        assert!(expand_finish_patch(&s.mock.db, session, &s.checkpoint, &mut bad).is_err());
        assert_eq!(bad.get_tool(), "finish_patch");
        assert_eq!(bad.get_params(), before);
    }
    let mut patch = make(&id, "错误说法");
    expand_finish_patch(&s.mock.db, &s.session, &s.checkpoint, &mut patch).unwrap();
    assert_eq!(patch.get_action(), "finish");
    let mut expected = delivery_payload(&original);
    expected["summary"] = json!("新摘要");
    expected["details"] = json!("已核实，同名，同名。");
    assert_eq!(delivery_payload(&patch), expected);
    let accepted = s.evaluate_instruction(&mut rx, &patch).await;
    assert!(accepted.receipt.is_ready(), "{:?}", accepted.receipt);
    assert!(matches!(accepted.receipt.review, ReceiptReview::Passed { .. }));
    assert!(s.checkpoint.rejected_draft.is_none());
}

#[tokio::test]
async fn material_changes_are_reviewed_and_real_blockers_are_preserved() {
    for blocking in [false, true] {
        let verdict = if blocking {
            reject_changed_material()
        } else {
            pass()
        };
        let mut scenario = Scenario::new(vec![pass(), verdict], false, None).await;
        let (_tx, mut rx) = watch::channel(0);
        let evaluation = scenario.evaluate(&mut rx).await;
        assert_eq!(
            evaluation.receipt.is_ready(),
            !blocking,
            "{:?}",
            evaluation.receipt
        );
        assert_eq!(
            evaluation
                .review_result
                .as_ref()
                .unwrap()
                .blocking_issues
                .len(),
            usize::from(blocking)
        );
        let requests = scenario.mock.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "变化只补充一次现有审查");
        let refreshed = requests[1]["messages"].to_string();
        for text in [
            "审查期间材料变化",
            "runtime/status.json",
            "此前材料",
            "当前材料",
            "变化本身不构成 blocking",
            "不要求逐项填表",
        ] {
            assert!(refreshed.contains(text), "缺少变化事实或裁量边界：{text}");
        }
        drop(requests);
        assert!(evaluation
            .receipt
            .material_notices
            .iter()
            .any(|s| s.contains("runtime/status.json")));
        if !blocking {
            let current = crate::agent::reviewer_gatekeeper::task_review_snapshot(
                &scenario.mock.db, &scenario.session, &scenario.workspace,
                &scenario.context, &scenario.baseline, scenario.start,
                &["runtime/status.json".into()],
            ).0;
            assert_eq!(evaluation.receipt.diff_hash, current.hash);
            let mut final_check = evaluation.receipt.clone();
            final_check.note_later_material_change(&current.hash);
            assert!(!final_check.diff_hash.starts_with("unsettled:"));
            assert!(!final_check.material_notices.iter().any(|n| n.contains("审查结束后材料仍有变化")));
            std::fs::write(scenario.workspace.join("runtime/status.json"), r#"{"count":999}"#).unwrap();
            let changed = crate::agent::reviewer_gatekeeper::task_review_snapshot(
                &scenario.mock.db, &scenario.session, &scenario.workspace,
                &scenario.context, &scenario.baseline, scenario.start,
                &["runtime/status.json".into()],
            ).0;
            final_check.note_later_material_change(&changed.hash);
            assert!(final_check.diff_hash.starts_with("unsettled:"));
            std::fs::write(scenario.workspace.join("runtime/status.json"), r#"{"count":1}"#).unwrap();
            scenario.checkpoint.pending_finalization = Some(evaluation.receipt);
            let cached = scenario.evaluate(&mut rx).await;
            assert!(cached.receipt.is_ready());
            assert_eq!(
                scenario.mock.requests.lock().unwrap().len(),
                2,
                "已复核的稳定材料可以复用"
            );
        }
    }
}

#[tokio::test]
async fn stage_carry_over_reviews_changed_material_with_mechanical_triage() {
    let mut scenario = Scenario::new(vec![pass(), reject_changed_material()], false, None).await;
    scenario.checkpoint.triage_verdict = Some(mechanical_triage());
    let finding = "阶段移交 F1：核对当前运行状态";
    scenario.checkpoint.stage_review_final_only.push(finding.into());
    let (_tx, mut rx) = watch::channel(0);
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(!evaluation.receipt.is_ready(), "{:?}", evaluation.receipt);
    let requests = scenario.mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0]["messages"].to_string().contains(finding));
    let refreshed = requests[1]["messages"].to_string();
    assert!(refreshed.contains(finding));
    assert!(refreshed.contains("审查期间材料变化"));
    assert!(evaluation.receipt.blockers.iter().any(|s| s.contains("报告断言与当前结果矛盾")));
}

#[tokio::test]
async fn cleared_anomaly_keeps_review_of_new_material_and_its_blockers() {
    for committee in [false, true] {
        let members = if committee { 2 } else { 1 };
        let mut verdicts = vec![pass(); members];
        verdicts.extend(vec![reject_changed_material(); members]);
        let mut scenario = Scenario::new(verdicts, false, None).await;
        scenario.checkpoint.triage_verdict = Some(mechanical_triage());
        scenario.routing.stage_review_committee = committee;
        if committee {
            crate::agent::review_team::tests::seed_cards(&scenario.mock.db, members);
        }
        std::fs::write(scenario.workspace.join("runtime/status.json"), "").unwrap();
        let (_tx, mut rx) = watch::channel(0);
        let evaluation = scenario.evaluate(&mut rx).await;
        assert!(!evaluation.receipt.is_ready(), "{:?}", evaluation.receipt);
        assert!(evaluation.receipt.blockers.iter().any(|s| s.contains("报告断言与当前结果矛盾")));
        {
            let requests = scenario.mock.requests.lock().unwrap();
            assert_eq!(requests.len(), members * 2);
            for request in &requests[..members] {
                assert!(request["messages"].to_string().contains("0 字节空文件"));
            }
            for request in &requests[members..] {
                let refreshed = request["messages"][1]["content"].as_str().unwrap();
                assert!(refreshed.contains("审查期间材料变化"));
                assert!(refreshed.contains(r#"{"count":1}"#));
                assert!(!refreshed.contains("【⚠️ 机械嗅探异常】"));
            }
        }
        if !committee {
            use crate::agent::checkpoint::{load_checkpoint, save_checkpoint};
            let checkpoint_id = scenario.checkpoint.run_id.clone();
            scenario.checkpoint.pending_finalization = Some(evaluation.receipt);
            save_checkpoint(&scenario.mock.db, &mut scenario.checkpoint).unwrap();
            scenario.checkpoint = load_checkpoint(&scenario.mock.db, &checkpoint_id).unwrap().unwrap();
            let retried = scenario.evaluate(&mut rx).await;
            assert!(!retried.receipt.is_ready(), "{:?}", retried.receipt);
            assert!(retried.receipt.blockers.iter().any(|s| s.contains("报告断言与当前结果矛盾")));
            assert_eq!(scenario.mock.requests.lock().unwrap().len(), 2, "材料不变可沿用有效的阻塞结论");
        }
    }
}

#[tokio::test]
async fn finish_receipt_reports_both_primary_and_backup_failures() {
    let mut scenario = Scenario::new(vec![json!({"invalid":"missing verdict"}); 2], false, None).await;
    scenario.routing.reviewer_backup_model = "backup".into();
    {
        let conn = scenario.mock.db.0.lock().unwrap();
        conn.execute(
            "INSERT INTO models (id,platform_id,name,display_name,created_at) VALUES ('backup','mock','backup','backup','now')",
            [],
        ).unwrap();
    }
    let (_tx, mut rx) = watch::channel(0);
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(!evaluation.receipt.is_ready());
    let review = evaluation.review_result.unwrap();
    assert!(review.is_service_failure());
    assert_eq!(review.model_id, "backup");
    let diagnostic = evaluation.receipt.blockers.join("\n");
    assert!(diagnostic.contains("主 Reviewer（mock）"), "{diagnostic}");
    assert!(diagnostic.contains("备用 Reviewer（backup）"), "{diagnostic}");
    assert!(diagnostic.contains("Reviewer 判决格式错误"), "{diagnostic}");
    let requests = scenario.mock.requests.lock().unwrap();
    assert_eq!(requests.first().unwrap()["model"], "test-model");
    assert_eq!(requests.last().unwrap()["model"], "backup");
}

#[tokio::test]
async fn available_backup_completes_the_same_finish_without_a_takeover() {
    let mut scenario = Scenario::new(vec![json!({"invalid":"missing verdict"})], false, None).await;
    let backup = MockReviewer::new(vec![pass()]).await;
    let endpoint: String = backup.db.0.lock().unwrap().query_row(
        "SELECT base_url FROM platforms WHERE id='mock'", [], |row| row.get(0),
    ).unwrap();
    {
        let conn = scenario.mock.db.0.lock().unwrap();
        conn.execute(
            "INSERT INTO platforms (id,name,base_url,api_key,created_at) VALUES ('backup','backup',?1,'test-only','now')",
            params![endpoint],
        ).unwrap();
        conn.execute(
            "INSERT INTO models (id,platform_id,name,display_name,created_at) VALUES ('backup','backup','backup','backup','now')",
            [],
        ).unwrap();
    }
    scenario.routing.reviewer_backup_model = "backup".into();
    let (_tx, mut rx) = watch::channel(0);
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(evaluation.receipt.is_ready(), "{:?}", evaluation.receipt);
    assert_eq!(evaluation.review_result.as_ref().unwrap().model_id, "backup");
    assert!(!scenario.mock.requests.lock().unwrap().is_empty());
    assert!(!backup.requests.lock().unwrap().is_empty());
    scenario.checkpoint.record_final_review_finish(scenario.context.effective_goal(), &evaluation.receipt, evaluation.review_result.as_ref());
    assert!(scenario.checkpoint.final_review_followup(scenario.context.effective_goal()).is_none());
}

#[tokio::test]
async fn reviewer_failure_with_no_findings_uses_current_material_on_resubmit() {
    let mut scenario = Scenario::new(vec![pass()], false, None).await;
    scenario.checkpoint.triage_verdict = Some(mechanical_triage());
    let artifact = scenario.workspace.join("runtime/status.json");
    std::fs::write(&artifact, "").unwrap();
    scenario.mock.db.0.lock().unwrap().execute("DELETE FROM models WHERE id='mock'", []).unwrap();
    let (_tx, mut rx) = watch::channel(0);

    for _ in 0..2 {
        let failed = scenario.evaluate(&mut rx).await;
        let review = failed.review_result.as_ref().unwrap();
        assert!(review.is_service_failure());
        assert!(!review.diff_hash.is_empty());
        assert!(!failed.receipt.is_ready());
        assert!(scenario.checkpoint.last_final_review_blockers.is_empty());
        scenario.checkpoint.pending_finalization = Some(failed.receipt);
    }

    std::fs::write(artifact, r#"{"count":1}"#).unwrap();
    scenario.checkpoint.stage_review_final_only.push("阶段移交：核对状态报告".into());
    let stage_review_required = scenario.evaluate(&mut rx).await;
    assert!(stage_review_required.review_result.unwrap().is_service_failure());
    assert!(!stage_review_required.receipt.is_ready());
    scenario.checkpoint.pending_finalization = Some(stage_review_required.receipt);
    scenario.checkpoint.stage_review_final_only.clear();

    let resubmitted = scenario.evaluate(&mut rx).await;
    assert!(resubmitted.receipt.is_ready(), "{:?}", resubmitted.receipt);
    assert_eq!(resubmitted.review_result.unwrap().model_id, ReviewResult::MECHANICAL_MODEL_ID);
    assert!(scenario.mock.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejected_findings_survive_reviewer_outage_and_reach_the_next_review() {
    use crate::agent::checkpoint::{load_checkpoint, save_checkpoint};

    let mut scenario = Scenario::new(vec![reject_changed_material(), pass()], false, None).await;
    scenario.checkpoint.triage_verdict = Some(mechanical_triage());
    std::fs::write(scenario.workspace.join("runtime/status.json"), "").unwrap();
    let (_tx, mut rx) = watch::channel(0);
    let rejected = scenario.evaluate_details(&mut rx, "全部状态正常").await;
    let findings = rejected.review_result.unwrap().blocking_issues;
    assert_eq!(findings.len(), 1);
    assert!(!rejected.receipt.is_ready());
    scenario.checkpoint.pending_finalization = Some(rejected.receipt);

    scenario.mock.db.0.lock().unwrap().execute("DELETE FROM models WHERE id='mock'", []).unwrap();
    for _ in 0..2 {
        let unavailable = scenario.evaluate(&mut rx).await;
        assert!(unavailable.review_result.unwrap().is_service_failure());
        assert!(!unavailable.receipt.is_ready());
        assert!(unavailable.receipt.blockers.iter().any(|b| b.contains(&findings[0].issue)));
        assert_eq!(scenario.checkpoint.last_final_review_blockers, findings);
        scenario.checkpoint.pending_finalization = Some(unavailable.receipt);
    }

    let checkpoint_id = scenario.checkpoint.run_id.clone();
    save_checkpoint(&scenario.mock.db, &mut scenario.checkpoint).unwrap();
    scenario.checkpoint = load_checkpoint(&scenario.mock.db, &checkpoint_id).unwrap().unwrap();
    scenario.checkpoint.stages.final_review = Some(false);
    let disabled = scenario.evaluate(&mut rx).await;
    assert!(!disabled.receipt.is_ready());
    assert!(disabled.receipt.blockers.iter().any(|b| b.contains(&findings[0].issue)));
    scenario.checkpoint.stages.final_review = None;

    scenario.mock.db.0.lock().unwrap().execute(
        "INSERT INTO models (id,platform_id,name,display_name,created_at) VALUES ('mock','mock','test-model','mock','now')",
        [],
    ).unwrap();
    {
        let conn = scenario.mock.db.0.lock().unwrap();
        for (id, tool) in [("new-check", "local_shell"), ("process-only", "finish")] {
            conn.execute("INSERT INTO agent_step_logs(output_id,session_id,step_id,raw_output,created_at) VALUES (?1,?2,11,'checked',?3)",
                rusqlite::params![id, scenario.session, Utc::now().to_rfc3339()]).unwrap();
            crate::agent::retrieval::index_step_fts(&conn,id,&scenario.session,11,tool,"exec","succeeded","checked").unwrap();
        }
    }
    let reviewed = scenario.evaluate_details(&mut rx, "仅核对状态文件").await;
    assert!(scenario.checkpoint.rejected_draft.is_none());
    assert!(reviewed.receipt.is_ready(), "{:?}", reviewed.receipt);
    assert!(scenario.checkpoint.last_final_review_blockers.is_empty());
    let requests = scenario.mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let first = requests[0]["messages"].to_string();
    let second = requests[1]["messages"].to_string();
    assert!(!first.contains("复审与上次打回原稿的差异"));
    for fragment in [&findings[0].issue[..], "- 全部状态正常", "+ 仅核对状态文件",
        "新增父任务执行回执 1 条（output_id）：new-check", "指纹变化 1 项"] {
        assert!(second.contains(fragment), "missing: {fragment}");
    }
    assert_eq!(requests[0]["messages"][0], requests[1]["messages"][0]);
}

#[tokio::test]
async fn material_changed_after_mechanical_pass_rechecks_the_need_for_review() {
    for committee in [false, true] {
        for (new_content, anomaly) in [("", true), (r#"{"count":2}"#, false)] {
            let mut scenario = Scenario::new(vec![reject_changed_material()], false, None).await;
            scenario.checkpoint.triage_verdict = Some(mechanical_triage());
            scenario.routing.stage_review_committee = committee;
            let (_tx, mut rx) = watch::channel(0);
            let evaluation = MATERIAL_AFTER_MECHANICAL_REVIEW.scope(
                Cell::new(Some(new_content)),
                scenario.evaluate(&mut rx),
            ).await;
            assert_eq!(evaluation.receipt.is_ready(), !anomaly, "{:?}", evaluation.receipt);
            let requests = scenario.mock.requests.lock().unwrap();
            assert_eq!(requests.len(), usize::from(anomaly));
            if anomaly {
                assert!(requests[0]["messages"].to_string().contains("0 字节空文件"));
                assert!(evaluation.receipt.blockers.iter().any(|s| s.contains("报告断言与当前结果矛盾")));
            } else {
                assert_eq!(evaluation.review_result.unwrap().model_id, ReviewResult::MECHANICAL_MODEL_ID);
                let latest = task_review_snapshot(
                    &scenario.mock.db, &scenario.session, &scenario.workspace, &scenario.context,
                    &scenario.baseline, scenario.start, &["runtime/status.json".into()],
                ).0;
                assert_eq!(evaluation.receipt.diff_hash, latest.hash);
                assert!(!evaluation.receipt.needs_mechanical_recheck(&latest.hash));
                assert!(evaluation.receipt.needs_mechanical_recheck("newer-material"));
            }
        }
    }
}

#[tokio::test]
async fn continuously_changing_material_is_disclosed_without_an_endless_review_loop() {
    let mut scenario = Scenario::new(vec![pass()], true, None).await;
    let (_tx, mut rx) = watch::channel(0);
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(
        evaluation.receipt.is_ready(),
        "变化本身不合成 blocking finding"
    );
    assert_eq!(scenario.mock.requests.lock().unwrap().len(), 2);
    assert!(evaluation
        .receipt
        .material_notices
        .iter()
        .any(|s| s.contains("未取得独立审查结论")));
    let current = crate::agent::reviewer_gatekeeper::task_review_snapshot(
        &scenario.mock.db, &scenario.session, &scenario.workspace,
        &scenario.context, &scenario.baseline, scenario.start,
        &["runtime/status.json".into()],
    ).0;
    assert!(
        !evaluation
            .receipt
            .is_fresh(&current.hash, scenario.context.resource_scope.revision, ""),
        "不能把最后未审的版本登记为已审版本"
    );
    scenario.checkpoint.pending_finalization = Some(evaluation.receipt);
    let next = scenario.evaluate(&mut rx).await;
    assert!(next.receipt.is_ready());
    assert_eq!(
        scenario.mock.requests.lock().unwrap().len(),
        4,
        "旧的不稳定收据不能跳过审查"
    );
}

#[tokio::test]
async fn explicitly_delivered_ignored_runtime_output_has_exact_change_paths() {
    let mut scenario = Scenario::new(vec![pass()], false, None).await;
    std::fs::write(scenario.workspace.join(".gitignore"), "runtime/\n").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "baseline",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&scenario.workspace)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    scenario.baseline = GitBaseline::capture(&scenario.workspace);
    let (_tx, mut rx) = watch::channel(0);
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(evaluation.receipt.is_ready());
    let requests = scenario.mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let text = requests[1]["messages"].to_string();
    assert!(text.contains("runtime/status.json") && text.contains("1 个文件指纹变化"));
}

#[tokio::test]
async fn stop_during_material_change_does_not_launch_another_review() {
    let (tx, mut rx) = watch::channel(0);
    let mut scenario = Scenario::new(vec![pass()], false, Some(tx)).await;
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(!evaluation.receipt.is_ready());
    assert!(evaluation
        .receipt
        .blockers
        .iter()
        .any(|s| s.contains("停止或替换任务")));
    assert_eq!(scenario.mock.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn invalid_review_after_material_change_is_not_treated_as_approval() {
    let mut scenario = Scenario::new(
        vec![pass(), json!({"invalid":"missing verdict"})],
        false,
        None,
    )
    .await;
    let (_tx, mut rx) = watch::channel(0);
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(!evaluation.receipt.is_ready());
    assert!(evaluation
        .review_result
        .as_ref()
        .unwrap()
        .is_service_failure());
    assert!(scenario.checkpoint.pending_task_failure.is_none());
    scenario.checkpoint.record_final_review_finish(
        scenario.context.effective_goal(), &evaluation.receipt, evaluation.review_result.as_ref(),
    );
    let next = scenario.checkpoint.final_review_followup(scenario.context.effective_goal()).unwrap();
    assert_eq!(next.get_params()["kind"], "final_review_takeover");
}

#[tokio::test]
async fn failed_host_recheck_is_not_erased_by_a_changed_material_retry() {
    let mut scenario = Scenario::new(
        vec![json!({"tool":"verify","id":"check"}), pass(), pass()],
        false,
        None,
    )
    .await;
    scenario.context.review_contract = Some(serde_json::from_value(json!({
        "scope_statement":"验证诊断依据", "obligations":[{
            "id":"check", "question":"验证命令实际结果", "status":"evidenced", "evidence_refs":["step_1"],
            "closure_form":"command", "verify_command":"printf x >> verification-count; test $(wc -c < verification-count) -eq 1"
        }]
    })).unwrap());
    let (_tx, mut rx) = watch::channel(0);
    let evaluation = scenario.evaluate(&mut rx).await;
    assert!(!evaluation.receipt.is_ready());
    assert_eq!(
        std::fs::read_to_string(scenario.workspace.join("verification-count")).unwrap(),
        "xx",
        "初次宿主验证通过，审查员实际请求的第二次执行失败"
    );
    assert_eq!(
        scenario.mock.requests.lock().unwrap().len(),
        2,
        "失败不能被第三次空白审查抹掉"
    );
    assert!(evaluation
        .receipt
        .blockers
        .iter()
        .any(|s| s.contains("复验未通过")));
}
