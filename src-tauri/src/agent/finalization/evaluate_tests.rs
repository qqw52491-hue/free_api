use super::*;
use crate::agent::change_verification::ChangeVerification;
use crate::agent::reviewer_gatekeeper::BlockingIssue;

fn context() -> SandwichContext {
    SandwichContext::new("system".into(), "goal".into())
}

#[test]
fn complete_delivery_body_preserves_markdown_and_versions_both_fields() {
    let c = context();
    let cp = checkpoint(&c);
    for (payload, expected) in [
        (json!({"summary":"摘要","details":"# 正文\n\n**结论**"}), "摘要\n\n# 正文\n\n**结论**"),
        (json!({"details":"# 只有正文"}), "# 只有正文"),
        (json!({"summary":"相同","details":"相同"}), "相同"),
        (json!({"summary":"仅摘要"}), "仅摘要"),
    ] {
        assert_eq!(delivery_body(&payload).as_deref(), Some(expected));
    }
    let a = json!({"summary":"检查完成","details":"发现问题 A"});
    let b = json!({"summary":"检查完成","details":"未发现问题"});
    assert_ne!(acceptance_fingerprint(&c, &cp, &a), acceptance_fingerprint(&c, &cp, &b));
}

#[tokio::test]
async fn changed_details_and_evidence_reach_review_and_only_unchanged_submission_reuses_receipt() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    let pass = json!({"verdict":"passed","score":90,"blocking_issues":[],"nit_issues":[],"summary":"ok"});
    let mock = MockReviewer::new(vec![pass]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::capture(&workspace);
    std::fs::write(workspace.join("report.md"), "报告实物").unwrap();
    let mut c = context();
    c.record_side_effect(1, "local_file".into(), "report.md".into());
    c.change_verification = Some(ChangeVerification { status:"waived".into(),
        evidence_refs:vec![], waived_reason:Some("静态报告，终审核对内容".into()) });
    let mut cp = checkpoint(&c);
    let mut routing = ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let session = format!("details-review-{}", uuid::Uuid::new_v4());
    let start = Utc::now() - chrono::Duration::seconds(1);
    let old = "# 原结论\n\n发现问题 A";
    let new = "# 新结论\n\n问题 A 已解决，外部访问未测";
    let tail = format!("{}附录末尾", "依据".repeat(3500));
    for (index, (details, source)) in [(old, "first"), (new, "first"), (new, "second"), (new, "second")].into_iter().enumerate() {
        let payload = json!({"summary":"检查完成","details":details,"evidence_items":[
            {"title":"检查结果","detail":"查询成功","output_ids":[source,"other"]},
            {"title":"补充说明","detail":tail}
        ]});
        let instruction: AgentInstruction = serde_json::from_value(if index == 0 || index == 2 {
            json!({"prepare_finish":payload})
        } else {
            json!({"tool":"finish","command":"","params":payload})
        }).unwrap();
        let mode = if instruction.prepare_finish.is_some() { CompletionMode::Prepare } else { CompletionMode::Finish };
        let evaluation = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
            "details-run", &session, 10+index, &workspace, &baseline, start, &routing, &mut rx,
            &instruction, mode, false, false).await;
        assert!(evaluation.receipt.is_ready(), "{:?}", evaluation.receipt);
        assert_eq!(evaluation.receipt.finish_payload, payload);
        let visible = format!("检查完成\n\n{details}");
        assert_eq!(delivery_body(&payload), Some(visible.clone()));
        let mut archived = visible;
        append_delivery_evidence(&mut archived, &payload);
        assert!(archived.contains(&tail));
        if index == 3 {
            use crate::agent::run_trace::{save_step_output_with_meta, get_step_output};
            let id = save_step_output_with_meta(&mock.db, &session, 13, "finish", "交付", "succeeded", &archived).unwrap();
            assert_eq!(get_step_output(&mock.db, &session, &id).unwrap(), archived);
            assert!(get_step_output(&mock.db, "another-session", &id).is_err());
        }
        if index == 2 {
            assert_ne!(cp.pending_finalization.as_ref().unwrap().acceptance_fingerprint, evaluation.receipt.acceptance_fingerprint);
        }
        cp.pending_finalization = Some(evaluation.receipt);
        assert_eq!(mock.requests.lock().unwrap().len(), (index+1).min(3));
    }
    let requests = mock.requests.lock().unwrap();
    for (request, (text, id)) in requests.iter().zip([(old, "first"), (new, "first"), (new, "second")]) {
        let messages = request["messages"].as_array().unwrap();
        assert!(messages.iter().any(|m| m["content"].as_str().is_some_and(|s|
            s.contains(&format!("检查完成\n\n{text}")) && s.contains(&tail)
                && s.contains(&format!(r#""output_ids":["{id}","other"]"#)))));
    }
}
fn checkpoint(c: &SandwichContext) -> AgentCheckpoint {
    AgentCheckpoint::new("session".into(), c)
}

#[tokio::test]
async fn human_approved_plan_satisfies_fixed_plan_requirement_across_restore_and_mode_switch() {
    use crate::agent::checkpoint::{PlanExecutionMode, PlanPhase, load_checkpoint, save_checkpoint};
    use crate::agent::plan_gate::{check_pre_write_gatekeeper, configured_plan_missing, submit_plan_rejection};
    use std::sync::{Arc, Mutex};
    let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap())));
    let workspace = std::env::temp_dir().join(format!("human-plan-delivery-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::non_git();
    let mut c = context();
    let mut cp = checkpoint(&c);
    cp.stages.plan = Some(false);
    cp.set_execution_mode(PlanExecutionMode::PlanApproval);
    cp.stages.plan = Some(true); // The UI turns it back on when selecting approval.
    cp.stages.plan_review = Some(false);
    cp.stages.final_review = Some(false);
    let plan = serde_json::from_value(json!({"plan_summary":"read existing evidence"})).unwrap();
    assert!(submit_plan_rejection(&cp, &plan).is_none());
    assert!(configured_plan_missing(&cp));
    assert!(check_pre_write_gatekeeper(&mut cp,&c,&db,"run",1,false).is_some());
    // Approved alone (e.g. automatic release) is not an approval record.
    cp.plan_phase = PlanPhase::Approved;
    assert!(configured_plan_missing(&cp));
    cp.plan_phase = PlanPhase::Reviewing;
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let instruction = serde_json::from_value(json!({"tool":"finish","params":{"summary":"evidence reviewed"}})).unwrap();
    let pending = evaluate_completion(app.handle(),&db,&mut c,&mut cp,"run","session",1,&workspace,&baseline,Utc::now(),&ModelRoutingConfig::default(),&mut rx,&instruction,CompletionMode::Finish,false,false).await;
    assert!(!pending.receipt.is_ready());
    assert!(pending.receipt.blockers.iter().any(|s|s.contains("ask_human")));
    cp.apply_explicit_plan_decision(&db,&mut c,true,"请批准上述方案","批准方案");
    assert!(cp.submitted_plan.is_none());
    save_checkpoint(&db,&mut cp).unwrap();
    let mut cp = load_checkpoint(&db,"session").unwrap().unwrap();
    for mode in [PlanExecutionMode::PlanApproval, PlanExecutionMode::Auto] {
        cp.set_execution_mode(mode);
        assert!(!configured_plan_missing(&cp));
        assert!(check_pre_write_gatekeeper(&mut cp,&c,&db,"run",2,false).is_none());
        let result = evaluate_completion(app.handle(),&db,&mut c,&mut cp,"run","session",2,&workspace,&baseline,Utc::now(),&ModelRoutingConfig::default(),&mut rx,&instruction,CompletionMode::Finish,false,false).await;
        assert!(result.receipt.is_ready(),"{:?}",result.receipt.blockers);
    }
    cp.apply_explicit_plan_decision(&db,&mut c,false,"修订后再批准","先不批准");
    assert!(configured_plan_missing(&cp),"reopened approval must not reuse the old marker");
    let _ = std::fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn enabled_final_review_keeps_the_existing_no_material_exemption() {
    use std::sync::{Arc, Mutex};
    let db=DbState(Arc::new(Mutex::new(crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap())));
    let workspace=std::env::temp_dir().join(format!("readonly-final-on-{}",uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let mut c=context();let mut cp=checkpoint(&c);cp.stages.final_review=Some(true);
    let app=tauri::test::mock_app();let (_tx,mut rx)=watch::channel(0);
    let inst=serde_json::from_value(json!({"tool":"finish","params":{"summary":"a plain text answer"}})).unwrap();
    let result=evaluate_completion(app.handle(),&db,&mut c,&mut cp,"run","session",1,&workspace,&GitBaseline::non_git(),Utc::now(),&ModelRoutingConfig::default(),&mut rx,&inst,CompletionMode::Finish,false,false).await;
    assert!(result.receipt.is_ready(),"{:?}",result.receipt.blockers);
    let review=result.review_result.expect("the original mechanical exemption returns a host result");
    assert_eq!(review.model_id,"triage:mechanical_only");
    assert!(review.summary.contains("已跳过终审"));
    let _=std::fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn retriage_review_survives_restore_and_invalidates_mechanical_receipt() {
    use crate::agent::checkpoint::{load_checkpoint, save_checkpoint};
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    use crate::agent::retriage::{apply_retriage_revision, REVIEW_AT_FINISH};
    use crate::agent::types::TriageRevision;

    let mock = MockReviewer::new(vec![json!({
        "verdict": "passed", "score": 90, "blocking_issues": [], "nit_issues": [], "summary": "旧会话恢复核对通过"
    })]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::non_git();
    let mut c = context();
    let mut cp = checkpoint(&c);
    cp.triage_verdict = Some(serde_json::from_value(json!({
        "route": "direct", "final_review_mode": "mechanical_only",
    })).unwrap());
    let mut routing = ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let session = cp.run_id.clone();
    let start = Utc::now();
    let prepare = serde_json::from_value(json!({
        "prepare_finish": {"summary": "旧会话恢复调查"}
    })).unwrap();
    let finish = serde_json::from_value(json!({
        "tool": "finish", "params": {"summary": "旧会话恢复调查"}
    })).unwrap();
    assert_eq!(delivery_payload(&prepare), delivery_payload(&finish));
    let initial = evaluate_completion(
        app.handle(), &mock.db, &mut c, &mut cp, "retriage-run", &session, 10, &workspace,
        &baseline, start, &routing, &mut rx, &prepare, CompletionMode::Prepare, false, false,
    ).await;
    assert!(initial.receipt.is_ready(), "{:?}", initial.receipt);
    assert_eq!(initial.review_result.unwrap().model_id, "triage:mechanical_only");
    assert!(mock.requests.lock().unwrap().is_empty());
    let initial_fingerprint = initial.receipt.acceptance_fingerprint.clone();
    cp.pending_finalization = Some(initial.receipt);

    let question = "历史会话的数据能否经实际入口恢复？";
    let revision = TriageRevision {
        at_step: 11,
        trigger: "agent_request".into(),
        decision: REVIEW_AT_FINISH.into(),
        reason: "第 9 步查到了写入持久化数据的调用".into(),
        next_questions: vec![question.into()],
        ..Default::default()
    };
    apply_retriage_revision(&mut c, &mut cp, &revision);
    save_checkpoint(&mock.db, &mut cp).unwrap();
    let mut resumed = load_checkpoint(&mock.db, &session).unwrap().unwrap();
    assert_eq!(
        resumed.pending_finalization.as_ref().unwrap().acceptance_fingerprint,
        initial_fingerprint,
    );
    assert_eq!(
        resumed.triage_verdict.as_ref().unwrap().final_review_mode,
        "mechanical_only",
    );
    let reviewed = evaluate_completion(
        app.handle(), &mock.db, &mut c, &mut resumed, "retriage-run", &session, 12, &workspace,
        &baseline, start, &routing, &mut rx, &finish, CompletionMode::Finish, false, false,
    ).await;
    assert!(reviewed.receipt.is_ready(), "{:?}", reviewed.receipt);
    assert_ne!(reviewed.receipt.acceptance_fingerprint, initial_fingerprint);
    assert_eq!(reviewed.review_result.unwrap().model_id, "mock");
    {
        let requests = mock.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0]["messages"].to_string().contains(question));
    }

    resumed.pending_finalization = Some(reviewed.receipt);
    let reused = evaluate_completion(
        app.handle(), &mock.db, &mut c, &mut resumed, "retriage-run", &session, 13, &workspace,
        &baseline, start, &routing, &mut rx, &finish, CompletionMode::Finish, false, false,
    ).await;
    assert!(reused.receipt.is_ready(), "{:?}", reused.receipt);
    assert_eq!(mock.requests.lock().unwrap().len(), 1);

    resumed.pending_finalization = Some(reused.receipt);
    resumed.stages.final_review = Some(false);
    let disabled = evaluate_completion(
        app.handle(), &mock.db, &mut c, &mut resumed, "retriage-run", &session, 14, &workspace,
        &baseline, start, &routing, &mut rx, &finish, CompletionMode::Finish, false, false,
    ).await;
    assert_eq!(disabled.receipt.review, ReceiptReview::NotRequired);
    assert!(disabled.receipt.material_notices.iter().any(|notice| notice.contains(question)));
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn review_logging_during_finish_keeps_receipt_valid_and_real_changes_reach_reviewer() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    for (change_real_file, override_mechanical) in [(false, false), (true, false), (true, true)] {
        let workspace = std::env::temp_dir().join(format!("finish-runtime-{}", uuid::Uuid::new_v4()));
        for dir in ["agent_logs", "src-tauri/agent_logs", "config"] {
            std::fs::create_dir_all(workspace.join(dir)).unwrap();
        }
        let workspace = workspace.canonicalize().unwrap();
        std::fs::write(workspace.join(".gitignore"), "agent_logs/\n").unwrap();
        std::fs::write(workspace.join("config/settings.json"), r#"{"enabled":true}"#).unwrap();
        for args in [
            vec!["init", "-q"], vec!["add", "."],
            vec!["-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "-qm", "baseline"],
        ] {
            assert!(std::process::Command::new("git").current_dir(&workspace).args(args).status().unwrap().success());
        }
        let baseline = GitBaseline::capture(&workspace);
        let changed_workspace = workspace.clone();
        let mock = MockReviewer::with_request_hook(vec![json!({"verdict":"passed","score":90,
            "summary":"核查报告与证据后通过","blocking_issues":[],"nit_issues":[]})], move || {
            // 在真实终审请求进行中合成宿主写日志；不改变 cwd、不写真实会话日志。
            for path in ["agent_logs/review.json", "src-tauri/agent_logs/review.json"] {
                std::fs::write(changed_workspace.join(path), r#"[{"content":"终审记录"}]"#).unwrap();
            }
            if change_real_file {
                std::fs::write(changed_workspace.join("config/settings.json"), r#"{"enabled":false}"#).unwrap();
            }
        }).await;
        let mut c = context();
        c.record_side_effect(1, "local_shell".into(), "SQLite SELECT 查询的保守台账".into());
        c.change_verification = Some(ChangeVerification {status:"waived".into(),
            evidence_refs:vec![], waived_reason:Some("只读诊断，终审核对报告".into())});
        let mut cp = checkpoint(&c);
        if override_mechanical {
            cp.stages.final_review = Some(true);
            cp.triage_verdict = Some(serde_json::from_value(json!({
                "route": "direct",
                "final_review_mode": "mechanical_only",
            })).unwrap());
        }
        let mut routing = ModelRoutingConfig::default();
        routing.role_models.insert("reviewer".into(), "mock".into());
        let app = tauri::test::mock_app();
        let (_tx, mut rx) = watch::channel(0);
        let session = format!("runtime-review-{}", uuid::Uuid::new_v4());
        let start = Utc::now() - chrono::Duration::seconds(1);
        let instruction: AgentInstruction = serde_json::from_value(json!({"tool":"finish",
            "command":{"summary":"只读诊断报告：核对数据库和源码后给出结论"}})).unwrap();
        let result = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
            "runtime-run", &session, 10, &workspace, &baseline, start, &routing, &mut rx,
            &instruction, CompletionMode::Finish, false, false).await;
        assert!(result.receipt.review.is_accepted(), "本地审查员确实通过");
        assert!(result.receipt.is_ready(), "审查员可认可变化：{:?}", result.receipt);
        assert_eq!(mock.requests.lock().unwrap().len(), if change_real_file { 2 } else { 1 });
        if change_real_file {
            let requests = mock.requests.lock().unwrap();
            let refreshed = requests[1]["messages"].as_array().unwrap().iter()
                .filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n");
            assert!(refreshed.contains("审查期间材料变化"));
            assert!(refreshed.contains("config/settings.json"));
            assert!(refreshed.contains("\"enabled\":true") && refreshed.contains("\"enabled\":false"));
        }
        if !change_real_file {
            cp.pending_finalization = Some(result.receipt);
            std::fs::write(workspace.join("agent_logs/review.json"), "追加一条运行记录").unwrap();
            let reused = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
                "runtime-run", &session, 11, &workspace, &baseline, start, &routing, &mut rx,
                &instruction, CompletionMode::Finish, false, false).await;
            assert!(reused.receipt.is_ready(), "写日志后仍可复用就绪收据");
            assert_eq!(mock.requests.lock().unwrap().len(), 1, "不能因日志变化再次调用终审");
        }
        let requests = mock.requests.lock().unwrap();
        assert!(!requests[0]["messages"].to_string().contains("--- 文件内容: agent_logs/"));
        assert!(!requests[0]["messages"].to_string().contains("--- 文件内容: src-tauri/agent_logs/"));
        drop(requests);
        std::fs::remove_dir_all(workspace).unwrap();
    }
}

#[tokio::test]
async fn existing_evidence_reaches_finish_without_reexecuting_its_command() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    for changed in [false, true] {
        let session = format!("verification-reuse-{}", uuid::Uuid::new_v4());
        let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID,
            json!(["verification-evidence-v2", session, "first-capture"]).to_string().as_bytes()).to_string();
        let mock = MockReviewer::new(vec![
            json!({"tool":"evidence_find", "query":"产物"}),
            json!({"tool":"evidence_inspect", "evidence_id":id}),
            json!({"tool":"read_step_output", "output_id":"prior-validation"}),
            json!({"tool":"evidence_compare", "evidence_id":id}),
            json!({"verdict":if changed {"rejected"} else {"passed"}, "score":85,
                "summary":"依据原始回执和当前对比结果裁决", "nit_issues":[],
                "blocking_issues":if changed {vec![json!({"file":"artifact.txt", "issue":"验证后的文件发生变化", "requirement":"针对当前版本补验"})]} else {vec![]}}),
        ]).await;
        let workspace = mock.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let baseline = GitBaseline::capture(&workspace);
        let start = Utc::now() - chrono::Duration::seconds(1);
        std::fs::write(workspace.join("artifact.txt"), b"original artifact").unwrap();
        let command = "printf x >> validation-count; test -s artifact.txt";
        let verified = crate::agent::host_verify::run_command(&workspace, command, 10).await;
        assert!(verified.passed);
        {
            let conn = mock.db.0.lock().unwrap();
            let raw = format!("command={command}\nexit={}\n{}", verified.exit_code, verified.output_tail);
            conn.execute("INSERT INTO agent_step_logs(output_id,session_id,step_id,raw_output,created_at) VALUES ('prior-validation',?1,2,?2,?3)",
                rusqlite::params![session,raw,Utc::now().to_rfc3339()]).unwrap();
            crate::agent::retrieval::index_step_fts(&conn,"prior-validation",&session,2,"local_shell","exec","succeeded",&raw).unwrap();
        }
        let recorded = crate::agent::task_store::dispatch_in_workspace(&mock.db, &session, "evidence_record",
            &json!({"purpose":"产物完整性验证", "file_path":"artifact.txt", "command":command,
                "output_id":"prior-validation", "idempotency_key":"first-capture"}), Some(&workspace));
        assert!(recorded.success, "{}", recorded.stderr);
        let record: Value = serde_json::from_str(&recorded.stdout).unwrap();
        assert_eq!(record["evidence"]["evidence_id"], id);
        if changed { std::fs::write(workspace.join("artifact.txt"), b"changed after validation").unwrap(); }
        let mut c = context();
        c.record_side_effect(1, "local_file".into(), "artifact.txt".into());
        c.change_verification = Some(ChangeVerification {status:"verified".into(),
            evidence_refs:vec!["output_id:prior-validation".into()], waived_reason:None});
        let mut cp = checkpoint(&c);
        let mut routing = ModelRoutingConfig::default();
        routing.role_models.insert("reviewer".into(), "mock".into());
        let app = tauri::test::mock_app();
        let (_tx, mut rx) = watch::channel(0);
        let instruction: AgentInstruction = serde_json::from_value(json!({"tool":"finish", "command":{
            "summary":"交付产物，引用已有验证并核对其适用性"
        }})).unwrap();
        let evaluation = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp, "reuse-run", &session,
            10, &workspace, &baseline, start, &routing, &mut rx, &instruction, CompletionMode::Finish, false, false).await;
        assert_eq!(evaluation.receipt.is_ready(), !changed, "{:?}", evaluation.receipt);
        assert_eq!(std::fs::read_to_string(workspace.join("validation-count")).unwrap(), "x",
            "登记、终审取证与对比不应重新执行旧命令");
        let requests = mock.requests.lock().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[0]["messages"][1]["content"].as_str().unwrap().contains("可选证据登记索引"));
        let observation = |index: usize| requests[index]["messages"].as_array().unwrap()
            .last().unwrap()["content"].as_str().unwrap().to_string();
        assert!(observation(1).contains(&id));
        assert!(observation(2).contains("current_task"));
        assert!(observation(3).contains("exit=0"));
        assert!(observation(4).contains(if changed {"change_detected"} else {"no_change_detected"}));
        drop(requests);
        if !changed {
            cp.pending_finalization = Some(evaluation.receipt);
            let cached = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp, "reuse-run", &session,
                11, &workspace, &baseline, start, &routing, &mut rx, &instruction, CompletionMode::Finish, false, false).await;
            assert!(cached.receipt.is_ready());
            assert_eq!(mock.requests.lock().unwrap().len(), 5, "相同材料可复用就绪收据");
            crate::agent::task_store::dispatch(&mock.db, &session, "evidence_record", &json!({
                "subject":"产物", "purpose":"补充新证据", "reported_outcome":"failed"
            }));
            let refreshed = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp, "reuse-run", &session,
                12, &workspace, &baseline, start, &routing, &mut rx, &instruction, CompletionMode::Finish, false, false).await;
            assert!(refreshed.receipt.is_ready());
            let requests = mock.requests.lock().unwrap();
            assert_eq!(requests.len(), 6, "新证据必须进入审查，不能在就绪收据处被跳过");
            assert!(requests[5]["messages"][1]["content"].as_str().unwrap().contains("补充新证据"));
            assert_eq!(std::fs::read_to_string(workspace.join("validation-count")).unwrap(), "x");
        }
    }
}

#[tokio::test]
async fn rejected_review_reuses_real_frozen_execution_but_changed_artifact_runs_again() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    let rejection = json!({"verdict":"rejected", "score":60, "summary":"交付说明不清晰",
        "blocking_issues":[{"file":"artifact.txt","issue":"声称做过的专项验证缺少执行回执","requirement":"补充执行回执"}],
        "nit_issues":[], "missing_evidence":["字体", "网络", "运行环境", "旧版本"]});
    let accepted = json!({"verdict":"passed", "score":93, "summary":"已核对旧执行证据和新说明",
        "blocking_issues":[], "nit_issues":[]});
    let mock = MockReviewer::new(vec![rejection, accepted.clone(), accepted.clone(), accepted]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::capture(&workspace);
    let start = Utc::now() - chrono::Duration::seconds(1);
    std::fs::write(workspace.join("artifact.txt"), b"version-one").unwrap();
    let command = "printf x >> frozen-count; test -s artifact.txt";
    let mut c = context();
    c.record_side_effect_with_paths(1, "local_file".into(), "artifact.txt".into(), vec!["artifact.txt".into()]);
    c.change_verification = Some(ChangeVerification {
        status:"verified".into(), evidence_refs:vec!["step_1".into()], waived_reason:None,
    });
    c.review_contract = Some(serde_json::from_value(json!({
        "scope_statement":"交付安装包",
        "obligations":[{
            "id":"frozen", "question":"当前产物完整性",
            "status":"evidenced", "evidence_refs":["step_1"], "closure_form":"command",
            "verify_command":command
        }]
    })).unwrap());
    let mut cp = checkpoint(&c);
    let mut routing = ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let finish = |summary: &str| -> AgentInstruction {
        serde_json::from_value(json!({"tool":"finish","command":{"summary":summary}})).unwrap()
    };
    let first = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
        "frozen-run", "frozen-session", 10, &workspace, &baseline, start, &routing,
        &mut rx, &finish("初稿"), CompletionMode::Finish, false, false).await;
    assert!(!first.receipt.is_ready(), "Reviewer 阻塞应保留");
    assert!(matches!(&first.receipt.review, ReceiptReview::Failed { blocking_count: 1, .. }));
    assert!(first.receipt.blockers.iter().any(|blocker| blocker.contains("专项验证缺少执行回执")));
    assert_eq!(cp.last_review_result.as_ref().unwrap().missing_evidence.len(), 4);
    assert!(first.receipt.frozen_verification_run.is_some(),
        "打回也必须保留真实宿主冻结验证回执");
    assert_eq!(std::fs::read_to_string(workspace.join("frozen-count")).unwrap(), "x");
    cp.pending_finalization = Some(first.receipt);
    cp.stage_review_blockers_open = 1;
    // 新登记的审查证据只会刷新 Reviewer，不应无故使真实冻结验证重跑。
    let registered = crate::agent::task_store::dispatch(&mock.db, "frozen-session", "evidence_record",
        &json!({"subject":"交付说明", "purpose":"补充说明依据"}));
    assert!(registered.success, "{}", registered.stderr);
    let second = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
        "frozen-run", "frozen-session", 11, &workspace, &baseline, start, &routing,
        &mut rx, &finish("补充交付说明"), CompletionMode::Finish, false, false).await;
    assert!(second.receipt.is_ready(), "{:?}", second.receipt);
    assert_eq!(std::fs::read_to_string(workspace.join("frozen-count")).unwrap(), "x",
        "只补说明或登记证据后须重新审查，而非无故重跑已通过的冻结命令");
    let second_prompt = mock.requests.lock().unwrap()[1]["messages"][1]["content"]
        .as_str().unwrap().to_string();
    assert!(second_prompt.contains("旧契约验证宿主执行回执"));
    assert!(second_prompt.contains("补充说明依据"));
    assert!(second_prompt.contains("1 项重大问题待核验"));
    assert!(second.receipt.frozen_verification_run.is_some());
    cp.pending_finalization = Some(second.receipt);

    std::fs::write(workspace.join("artifact.txt"), b"version-two-different").unwrap();
    let third = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
        "frozen-run", "frozen-session", 12, &workspace, &baseline, start, &routing,
        &mut rx, &finish("修改产物后重新交付"), CompletionMode::Finish, false, false).await;
    assert!(third.receipt.is_ready(), "{:?}", third.receipt);
    assert_eq!(std::fs::read_to_string(workspace.join("frozen-count")).unwrap(), "xx",
        "产物变更不得机械沿用旧验证");
    cp.pending_finalization = Some(third.receipt);
    c.review_contract.as_mut().unwrap().scope_statement = "修改后的验收范围".into();
    let fourth = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
        "frozen-run", "frozen-session", 13, &workspace, &baseline, start, &routing,
        &mut rx, &finish("验收契约变化后重新交付"), CompletionMode::Finish, false, false).await;
    assert!(fourth.receipt.is_ready(), "{:?}", fourth.receipt);
    assert_eq!(std::fs::read_to_string(workspace.join("frozen-count")).unwrap(), "xxx",
        "验收契约变化不得复用之前的冻结验证");
    assert_eq!(mock.requests.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn unchanged_verification_failure_stays_blocked_and_changed_material_is_rechecked() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    let mock = MockReviewer::new(vec![]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::capture(&workspace);
    let start = Utc::now() - chrono::Duration::seconds(1);
    std::fs::write(workspace.join("artifact.txt"), b"artifact").unwrap();
    let mut c = context();
    c.record_side_effect(1, "local_file".into(), "artifact.txt".into());
    c.change_verification = Some(ChangeVerification {
        status:"verified".into(), evidence_refs:vec!["step_1".into()], waived_reason:None
    });
    c.review_contract = Some(serde_json::from_value(json!({
        "scope_statement":"验收安装包",
        "obligations":[{
            "id":"frozen", "question":"命令必须通过", "status":"evidenced",
            "evidence_refs":["step_1"], "closure_form":"command",
            "verify_command":"printf x >> frozen-count; false"
        }]
    })).unwrap());
    let mut cp = checkpoint(&c);
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let instruction: AgentInstruction = serde_json::from_value(json!({
        "tool":"finish","command":{"summary":"自述已验证","files":["artifact.txt"]}
    })).unwrap();
    for (step, count) in [(10, "x"), (11, "x"), (12, "xx")] {
        if step == 12 {
            std::fs::write(workspace.join("artifact.txt"), b"changed artifact").unwrap();
        }
        let evaluation = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
            "frozen-run", "frozen-session", step, &workspace, &baseline, start,
            &ModelRoutingConfig::default(), &mut rx, &instruction,
            CompletionMode::Finish, false, false).await;
        assert!(!evaluation.receipt.is_ready());
        assert!(evaluation.receipt.frozen_verification_run.is_none(),
            "失败的冻结命令不应产生可复用的宿主通过收据");
        assert!(matches!(evaluation.receipt.verification, ReceiptVerification::Failed { .. }));
        if step == 11 {
            assert_eq!(Some(&evaluation.receipt), cp.pending_finalization.as_ref());
        }
        assert_eq!(std::fs::read_to_string(workspace.join("frozen-count")).unwrap(), count);
        cp.pending_finalization = Some(evaluation.receipt);
    }
    assert!(mock.requests.lock().unwrap().is_empty(),
        "宿主冻结命令失败不得由 Reviewer 自述覆盖");
}

#[tokio::test]
async fn evidence_registration_does_not_bypass_frozen_verification() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    let mock = MockReviewer::new(vec![json!({})]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::capture(&workspace);
    let start = Utc::now() - chrono::Duration::seconds(1);
    std::fs::write(workspace.join("artifact.txt"), "artifact").unwrap();
    let recorded = crate::agent::task_store::dispatch(&mock.db, "frozen-session", "evidence_record", &json!({
        "purpose":"自述旧验证通过", "subject":"产物", "reported_outcome":"passed"
    }));
    assert!(recorded.success);
    let mut c = context();
    c.record_side_effect(1, "local_file".into(), "artifact.txt".into());
    c.change_verification = Some(ChangeVerification {status:"verified".into(),
        evidence_refs:vec!["step_2".into()], waived_reason:None});
    c.review_contract = Some(serde_json::from_value(json!({"scope_statement":"验证交付产物", "obligations":[{
        "id":"frozen", "question":"当前产物通过冻结检查", "status":"evidenced",
        "evidence_refs":["step_2"], "closure_form":"command",
        "verify_command":"printf x >> frozen-checks; false"
    }]})).unwrap());
    let mut cp = checkpoint(&c);
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let instruction: AgentInstruction = serde_json::from_value(json!({"tool":"finish", "command":{"summary":"交付产物"}})).unwrap();
    let evaluation = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp, "frozen-run", "frozen-session",
        10, &workspace, &baseline, start, &ModelRoutingConfig::default(), &mut rx,
        &instruction, CompletionMode::Finish, false, false).await;
    assert!(!evaluation.receipt.is_ready());
    assert_eq!(std::fs::read_to_string(workspace.join("frozen-checks"))
        .unwrap_or_else(|error| panic!("{error}; {:?}", evaluation.receipt)), "x");
    assert!(mock.requests.lock().unwrap().is_empty(), "冻结验证失败不能被自述证据或模型判决覆盖");
}
fn review(blocking: bool) -> ReviewResult {
    let mut r = ReviewResult::skipped_empty();
    r.model_id = "reviewer".into();
    r.diff_hash = "same-material".into();
    if blocking {
        r.blocking_issues.push(BlockingIssue {
            correction: false,
            file: "src/a.rs".into(),
            issue: "真实缺陷".into(),
            requirement: "修复后重新验证".into(),
        });
    }
    r
}
#[test]
fn reviewed_flag_and_retry_count_never_erase_remaining_facts() {
    let mut c = context();
    for step in 1..=39 {
        c.record_side_effect(step, "local_shell".into(), "write or unknown shell".into());
    }
    let mut cp = checkpoint(&c);
    cp.finish_reviewed = true;
    cp.finish_challenge_count = 100;
    assert!(
        change_verification_blocker(c.side_effects.len(), c.change_verification.as_ref()).is_some()
    );
    assert_eq!(
        verification_receipt(true, c.change_verification.as_ref(), &[]),
        ReceiptVerification::Pending
    );
    assert!(!review_acceptance(&review(true)).is_accepted());
}
#[test]
fn acceptance_depends_on_the_verdict_alone() {
    assert!(!review_acceptance(&review(true)).is_accepted());
    assert!(review_acceptance(&review(false)).is_accepted());
    let failed = ReviewResult::failed_open("401 / timeout", "model", "hash");
    assert!(!review_acceptance(&failed).is_accepted());
}
#[test]
fn verifier_failure_is_not_overridden_by_an_older_verified_claim() {
    let verified = ChangeVerification {
        status: "verified".into(),
        evidence_refs: vec!["step_40".into()],
        waived_reason: None,
    };
    let failures =
        vec!["宿主命令 mvn test 在 /tmp/ws 退出 1：[ERROR] No tests matching pattern".into()];
    assert!(matches!(
        verification_receipt(true, Some(&verified), &failures),
        ReceiptVerification::Failed { .. }
    ));
    assert!(matches!(
        verification_receipt(true, Some(&verified), &[]),
        ReceiptVerification::Verified { .. }
    ));
    assert_eq!(
        verification_receipt(false, None, &[]),
        ReceiptVerification::NotRequired
    );
}
#[test]
fn acceptance_version_ignores_display_bookkeeping_but_tracks_new_writes_and_claim_corrections() {
    use crate::agent::target_block::TargetBlock;
    let mut c = context();
    c.block_manager
        .set_blocks(vec![TargetBlock::new("b1", "repair")]);
    let cp = checkpoint(&c);
    let fp = acceptance_fingerprint(&c, &cp, &json!({"summary":"交付"}));
    c.current_observation = "new output / artifact registration".into();
    c.add_host_feedback("display-only");
    c.active_target_block_mut().unwrap().on_step_finish();
    assert_eq!(fp, acceptance_fingerprint(&c, &cp, &json!({"summary":"交付"})));
    c.record_side_effect(40, "local_file".into(), "source changed".into());
    assert_ne!(fp, acceptance_fingerprint(&c, &cp, &json!({"summary":"交付"})));
    let written = acceptance_fingerprint(&c, &cp, &json!({"summary":"交付"}));
    c.change_verification = Some(ChangeVerification {
        status: "waived".into(),
        evidence_refs: vec![],
        waived_reason: Some("无测试工具，由终审核对".into()),
    });
    assert_ne!(written, acceptance_fingerprint(&c, &cp, &json!({"summary":"交付"})));
}
#[test]
fn acceptance_version_tracks_stage_defects_scope_and_summary() {
    use crate::agent::target_block::TargetBlock;
    let mut c = context();
    c.block_manager
        .set_blocks(vec![TargetBlock::new("b1", "repair")]);
    let mut cp = checkpoint(&c);
    let fp = acceptance_fingerprint(&c, &cp, &json!({"summary":"summary"}));
    assert_ne!(
        fp,
        acceptance_fingerprint(&c, &cp, &json!({"summary":"different result"}))
    );
    cp.stage_review_blockers_open = 1;
    assert_ne!(fp, acceptance_fingerprint(&c, &cp, &json!({"summary":"summary"})));
    cp.stage_review_blockers_open = 0;
    c.active_target_block_mut()
        .unwrap()
        .scope
        .push("another.rs".into());
    assert_ne!(fp, acceptance_fingerprint(&c, &cp, &json!({"summary":"summary"})));
}
#[test]
fn successful_review_does_not_consume_a_stop_signal_as_completion() {
    let (tx, rx) = watch::channel(0);
    let generation = *rx.borrow();
    assert!(!interrupted_since(&rx, generation));
    let accepted = review_acceptance(&review(false));
    assert!(accepted.is_accepted());
    tx.send(1).unwrap();
    assert!(interrupted_since(&rx, generation));
    tx.send(2).unwrap();
    assert!(interrupted_since(&rx, generation));
}
#[test]
fn pending_or_failed_verification_never_produces_a_ready_receipt() {
    let mut receipt:FinalizationReceipt=serde_json::from_value(json!({
        "receipt_id":"test","diff_hash":"h","scope_revision":0,"contract_fingerprint":"",
        "step_id":42,"verification":{"status":"pending"},"review":{"status":"passed","score":84,"model_id":"m","summary":"ok"},
        "blockers":[],"risk_flags":[],"created_at":"now"
    })).unwrap();
    assert!(!receipt.is_ready());
    receipt.verification = ReceiptVerification::Failed {
        details: "exit 1".into(),
    };
    assert!(!receipt.is_ready());
    receipt.verification = ReceiptVerification::Verified {
        evidence: "host exit 0".into(),
    };
    assert!(receipt.is_ready());
    receipt.review = ReceiptReview::Pending;
    assert!(!receipt.is_ready());
}
#[test]
fn inferred_verification_is_scoped_to_the_task_repository_and_subproject() {
    use crate::agent::change_verification::infer_adaptive_verification_command_in;
    let dir = std::env::temp_dir().join(format!("finish-scope-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("module/src")).unwrap();
    std::fs::write(
        dir.join("module/Cargo.toml"),
        "[package]\nname='module'\nversion='0.1.0'\n",
    )
    .unwrap();
    let cmd = infer_adaptive_verification_command_in(&dir, &["module/src/main.rs".into()]).unwrap();
    assert!(cmd.contains("/module' && cargo check"), "{cmd}");
    assert!(infer_adaptive_verification_command_in(&dir, &["../outside/a.rs".into()]).is_none());
    assert!(infer_adaptive_verification_command_in(&dir, &["/outside/a.rs".into()]).is_none());
    assert!(infer_adaptive_verification_command_in(&dir, &["README.md".into()]).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn frozen_suite_success_saves_real_receipt_without_model_recopy_and_failure_does_not() {
    let mut c = context();
    c.record_side_effect(39, "local_file".into(), "write".into());
    let mut result = crate::agent::host_verify::ObligationVerifyResult {
        obligation_id: "package".into(),
        command: "unzip -l package.zip | grep lic".into(),
        working_dir: "/tmp/ws".into(),
        exit_code: "1".into(),
        output_tail: "not found".into(),
        passed: false,
    };
    assert!(!save_successful_obligation_receipt(&mut c, 42, &[]));
    assert!(c.change_verification.is_none());
    assert!(!save_successful_obligation_receipt(
        &mut c,
        42,
        std::slice::from_ref(&result)
    ));
    assert!(c.change_verification.is_none());
    result.passed = true;
    result.exit_code = "0".into();
    assert!(save_successful_obligation_receipt(&mut c, 43, &[result]));
    assert!(c.change_verification.as_ref().unwrap().is_resolved());
    c.record_side_effect(44, "local_file".into(), "new write".into());
    assert!(c.change_verification.is_none());
}

#[test]
fn evaluation_payload_recovers_only_the_known_finish_frame_and_preserves_the_instruction() {
    let fixtures: Vec<Value> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../test/fixtures/finish-summary-fragments.json"
    )))
    .unwrap();
    for fixture in fixtures {
        let raw = fixture["raw"].as_str().unwrap();
        let expected = fixture["expected"].as_str().unwrap();
        for prepare in [false, true] {
            let instruction: AgentInstruction = serde_json::from_value(if prepare {
                json!({"prepare_finish":{"summary":raw}})
            } else {
                json!({"tool":"finish","command":{"summary":raw}})
            })
            .unwrap();
            let original = serde_json::to_value(&instruction).unwrap();
            let result = delivery_payload(&instruction);
            assert_eq!(result["summary"], expected, "{}", fixture["name"]);
            assert_eq!(serde_json::to_value(&instruction).unwrap(), original);
        }
    }
}

#[tokio::test]
async fn completed_report_todos_do_not_infer_a_requirement_to_write_code() {
    use crate::agent::child_reviewer::{retirement_tests::MockReviewer, ReviewScorecard};
    use crate::agent::types::TodoItem;
    let mock = MockReviewer::new(vec![json!({})]).await;
    for description in [
        "检查修复方案，不修改项目",
        "解释实现原理",
        "review fix proposal",
        "compare refactor options",
    ] {
        let mut c = context();
        c.todo_list.push(TodoItem {
            id: 1,
            status: "done".into(),
            description: description.into(),
            evidence_output_id: None,
        });
        let mut cp = checkpoint(&c);
        cp.plan_phase = crate::agent::checkpoint::PlanPhase::Reviewing;
        cp.last_review_scorecard = Some(ReviewScorecard::new(80, 48, 85, Some(75)));
        let baseline = GitBaseline::capture(&mock.root);
        let (blockers, _, _) = collect_checks(
            &mock.db,
            &c,
            &cp,
            "report-run",
            "report-session",
            1,
            &mock.root,
            &baseline,
            Utc::now(),
            false,
            false,
        )
        .await;
        assert!(blockers.is_empty(), "{description}: {blockers:?}");
        cp.stage_review_blockers_open = 1;
        let (blockers, _, _) = collect_checks(
            &mock.db,
            &c,
            &cp,
            "report-run",
            "report-session",
            1,
            &mock.root,
            &baseline,
            Utc::now(),
            false,
            false,
        )
        .await;
        assert!(blockers.is_empty(), "{blockers:?}");
        assert!(!cp.stage_handoff().is_empty());
    }
}

#[test]
fn new_current_requirements_change_acceptance_identity_without_changing_frozen_anchor() {
    let mut context = SandwichContext::new("sys".into(), "original".into());
    let checkpoint = AgentCheckpoint::new("s".into(), &context);
    let payload = json!({"summary":"done"});
    let before = acceptance_fingerprint(&context, &checkpoint, &payload);
    crate::agent::conversation::append_live_goal(&mut context, "also export a PDF");
    assert_eq!(context.user_goal, "original");
    assert_ne!(before, acceptance_fingerprint(&context, &checkpoint, &payload));
}

mod advisory_workflow_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Fixture {
        root: std::path::PathBuf,
        db: DbState,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("advisory-workflow-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(root.join("workspace")).unwrap();
            let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&root.join("test.db")).unwrap())));
            Self { root, db }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.root); }
    }

    #[tokio::test]
    async fn pending_tracking_and_unmatched_evidence_reach_review_without_a_form_gate() {
        let f = Fixture::new();
        let workspace = f.root.join("workspace");
        let mut c = context();
        c.todo_list = serde_json::from_value(json!([
            {"id":1,"status":"pending","description":"总结调查结论"}
        ])).unwrap();
        c.record_side_effect(1, "local_file".into(), "report".into());
        c.review_contract = Some(serde_json::from_value(json!({"scope_statement":"报告", "obligations":[
            {"id":"ui","question":"真人操作是否核验？","status":"open","closure_form":"human"},
            {"id":"refs","question":"引用核对","status":"evidenced","evidence_refs":["missing.rs:9-10"]}
        ]})).unwrap());
        let mut cp = checkpoint(&c);
        let baseline = GitBaseline::capture(&workspace);
        let (blockers, notices, _) = collect_checks(&f.db, &c, &cp, "run", "session", 2,
            &workspace, &baseline, Utc::now(), false, true).await;
        assert!(blockers.is_empty(), "{blockers:?}");
        let text = notices.join("\n");
        assert!(text.contains("总结调查结论") && text.contains("真人操作是否核验") && text.contains("missing.rs"), "{text}");
        assert_eq!(c.todo_list[0].status, "pending");
        assert_eq!(c.review_contract.as_ref().unwrap().obligations[0].status, "open");
        cp.stage_review_blockers_open = 1;
        let (blockers, _, _) = collect_checks(&f.db, &c, &cp, "run", "session", 2,
            &workspace, &baseline, Utc::now(), false, false).await;
        assert!(blockers.is_empty(), "{blockers:?}");
    }

    #[tokio::test]
    async fn absent_declaration_does_not_run_inferred_checks_but_explicit_failure_still_blocks() {
        let f = Fixture::new();
        let workspace = f.root.join("workspace");
        // 若自动执行推导的 cargo check，此 manifest 会失败；本例只检验宿主行为，免模型调用。
        std::fs::write(workspace.join("Cargo.toml"), "invalid manifest").unwrap();
        let baseline = GitBaseline::capture(&workspace);
        let mut c = context();
        c.record_side_effect_with_paths(1, "local_file".into(), "write".into(), vec!["src/lib.rs".into()]);
        assert!(crate::agent::change_verification::infer_adaptive_verification_command_in(
            &workspace, &c.new_affected_paths()).is_some());
        let mut cp = checkpoint(&c);
        let mut triage = crate::agent::triage::TriageVerdict::fallback("fixture");
        triage.final_review_mode = "mechanical_only".into();
        cp.triage_verdict = Some(triage);
        let app = tauri::test::mock_app();
        let (_tx, mut rx) = watch::channel(0);
        let instruction: AgentInstruction = serde_json::from_value(json!({"tool":"finish","params":{"summary":"本例未测试"}})).unwrap();
        let session = format!("advisory-{}", uuid::Uuid::new_v4());
        let result = evaluate_completion(app.handle(), &f.db, &mut c, &mut cp, "run", &session,
            2, &workspace, &baseline, Utc::now(), &ModelRoutingConfig::default(), &mut rx,
            &instruction, CompletionMode::Finish, false, false).await;
        assert!(result.receipt.is_ready(), "{:?}", result.receipt);
        assert!(matches!(result.receipt.verification, ReceiptVerification::Waived { .. }));
        assert!(result.receipt.frozen_verification_run.is_none(), "无真实执行不得生成通过回执");
        c.review_contract = Some(serde_json::from_value(json!({"scope_statement":"实际检查", "obligations":[
            {"id":"explicit","question":"命令通过？","status":"open","verify_command":"printf explicit-failure; exit 1"}
        ]})).unwrap());
        let failed = evaluate_completion(app.handle(), &f.db, &mut c, &mut cp, "run", &session,
            3, &workspace, &baseline, Utc::now(), &ModelRoutingConfig::default(), &mut rx,
            &instruction, CompletionMode::Finish, false, false).await;
        assert!(!failed.receipt.is_ready());
        assert!(failed.receipt.blockers.join("\n").contains("explicit-failure"));
    }

    #[test]
    fn early_filename_is_a_review_observation_not_an_instruction_to_create_a_copy() {
        let f = Fixture::new();
        let c = context();
        let mut cp = checkpoint(&c);
        cp.approved_target_files = Some(vec!["early-name.xlsx".into()]);
        let mut blockers = vec![];
        let mut notices = vec![];
        collect_scope_and_targets(&c, &cp, &f.root.join("workspace"), "session", Utc::now(),
            false, None, &mut blockers, &mut notices);
        assert!(blockers.is_empty());
        assert!(notices.join("\n").contains("early-name.xlsx"));
        assert!(notices.join("\n").contains("不证明未完成"));
    }
}

#[tokio::test]
async fn snapshot_executor_version_prevents_reusing_old_success_but_keeps_current_receipts() {
    let workspace = std::env::temp_dir().join(format!("verify-version-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&workspace).unwrap();
    let c = context();
    let command = "sh \"$FREE_API_VERIFY_SCRIPT\"";
    let obligations: Vec<crate::agent::review_contract::ReviewObligation> = serde_json::from_value(json!([
        {"id":"v", "question":"verify", "verify_command":command, "verify_script":"exit 0"}
    ])).unwrap();
    let results = crate::agent::host_verify::run_obligation_verifications(&workspace, &obligations).await;
    assert!(results[0].passed);
    let frozen = FrozenVerificationRun {
        executor_version: crate::agent::host_verify::OBLIGATION_EXECUTOR_VERSION,
        run_id:"run".into(), workspace_root:workspace.canonicalize().unwrap().to_string_lossy().into_owned(),
        material_fingerprint:"material".into(), contract_fingerprint:"contract".into(),
        scope_revision:c.resource_scope.revision, effects_fingerprint:verification_effects_fingerprint(&c),
        executed_at:Utc::now().to_rfc3339(), executed_step_id:1, results,
    };
    let mut prior: FinalizationReceipt = serde_json::from_value(json!({
        "receipt_id":"prior", "diff_hash":"material", "scope_revision":c.resource_scope.revision,
        "contract_fingerprint":"contract", "step_id":1, "verification":{"status":"pending"},
        "review":{"status":"pending"}, "blockers":[], "risk_flags":[], "finish_payload":{},
        "created_at":Utc::now().to_rfc3339(), "frozen_verification_run":frozen
    })).unwrap();
    assert!(reusable_frozen_verification(Some(&prior), &c, "run", &workspace,
        "material", "contract", &obligations).is_some());
    let mut legacy = serde_json::to_value(prior.frozen_verification_run.as_ref().unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("executor_version");
    prior.frozen_verification_run = Some(serde_json::from_value(legacy).unwrap());
    assert!(reusable_frozen_verification(Some(&prior), &c, "run", &workspace,
        "material", "contract", &obligations).is_none(), "旧错误执行器的成功不能沿用");
    std::fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn explicit_handoff_keeps_real_verification_and_does_not_claim_independent_delivery_review() {
    use std::sync::{Arc,Mutex};
    let workspace=std::env::temp_dir().join(format!("handoff-evaluation-{}",uuid::Uuid::new_v4()));std::fs::create_dir_all(&workspace).unwrap();
    for fails in [false,true] {
        let db=DbState(Arc::new(Mutex::new(crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap())));
        db.0.lock().unwrap().execute("INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind,execution_config_json) VALUES ('handoff','parent','session',?1,'mock','running','now','task','{\"workflow\":{\"completion\":\"handoff\"}}')",[workspace.to_string_lossy()]).unwrap();
        let baseline=GitBaseline::capture(&workspace);let mut c=context();
        c.record_side_effect(1,"local_file".into(),"artifact.txt".into());
        c.change_verification=Some(ChangeVerification{status:"verified".into(),evidence_refs:vec!["step_1".into()],waived_reason:None});
        c.review_contract=Some(serde_json::from_value(json!({"scope_statement":"subtask","obligations":[{"id":"check","question":"explicit command must pass","status":"evidenced","evidence_refs":["step_1"],"closure_form":"command","verify_command":if fails{"false"}else{"true"}}]})).unwrap());
        let mut cp=checkpoint(&c);let app=tauri::test::mock_app();let (_tx,mut rx)=watch::channel(0);
        let instruction=serde_json::from_value(json!({"tool":"finish","params":{"summary":"handoff"}})).unwrap();
        let evaluation=evaluate_completion(app.handle(),&db,&mut c,&mut cp,"handoff","session",3,&workspace,&baseline,Utc::now()-chrono::Duration::seconds(1),&ModelRoutingConfig::default(),&mut rx,&instruction,CompletionMode::Finish,false,false).await;
        assert!(evaluation.receipt.handoff);assert!(evaluation.review_result.is_none());assert_eq!(evaluation.receipt.is_ready(),!fails,"{:?}",evaluation.receipt);
        assert!(matches!(evaluation.receipt.review,ReceiptReview::NotRequired));
    }
    let _=std::fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn disabled_final_review_still_executes_verification_for_full_delivery() {
    use std::sync::{Arc,Mutex};
    let workspace=std::env::temp_dir().join(format!("handoff-evaluation-{}",uuid::Uuid::new_v4()));std::fs::create_dir_all(&workspace).unwrap();
    for fails in [false,true] {
        let db=DbState(Arc::new(Mutex::new(crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap())));
        db.0.lock().unwrap().execute("INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind,execution_config_json) VALUES ('handoff','parent','session',?1,'mock','running','now','task','{\"workflow\":{\"completion\":\"delivery\"}}')",[workspace.to_string_lossy()]).unwrap();
        let baseline=GitBaseline::capture(&workspace);let mut c=context();
        c.record_side_effect(1,"local_file".into(),"artifact.txt".into());
        c.change_verification=Some(ChangeVerification{status:"verified".into(),evidence_refs:vec!["step_1".into()],waived_reason:None});
        c.review_contract=Some(serde_json::from_value(json!({"scope_statement":"subtask","obligations":[{"id":"check","question":"explicit command must pass","status":"evidenced","evidence_refs":["step_1"],"closure_form":"command","verify_command":if fails{"false"}else{"true"}}]})).unwrap());
        let mut cp=checkpoint(&c);cp.stages.final_review=Some(false);let app=tauri::test::mock_app();let (_tx,mut rx)=watch::channel(0);
        let instruction=serde_json::from_value(json!({"tool":"finish","params":{"summary":"handoff"}})).unwrap();
        let evaluation=evaluate_completion(app.handle(),&db,&mut c,&mut cp,"handoff","session",3,&workspace,&baseline,Utc::now()-chrono::Duration::seconds(1),&ModelRoutingConfig::default(),&mut rx,&instruction,CompletionMode::Finish,false,false).await;
        assert!(!evaluation.receipt.handoff);assert!(evaluation.review_result.is_none());assert_eq!(evaluation.receipt.is_ready(),!fails,"{:?}",evaluation.receipt);
        assert!(matches!(evaluation.receipt.review,ReceiptReview::NotRequired));
    }
    let _=std::fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn fixed_child_workflow_keeps_host_verification_and_independent_review() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    use crate::agent::execution::runtime::{bind_registered_requirements, ExecutionConfig, Snapshot};

    let mock = MockReviewer::new(vec![
        json!({"verdict":"passed","score":90,"blocking_issues":[],"summary":"verified"}),
        json!({"verdict":"rejected","score":20,"summary":"report is incomplete",
            "blocking_issues":[{"file":"report.txt","issue":"missing section","requirement":"complete the report"}]}),
    ]).await;
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let mut routing = ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());
    let finish = serde_json::from_value(json!({"tool":"finish","params":{"summary":"report updated"}})).unwrap();

    for (run_id, command, expected_requests, ready) in [
        ("direct-pass", "test -f report.txt", 1, true),
        ("direct-test-fails", "test -f absent.txt", 1, false),
        ("direct-review-rejects", "test -f report.txt", 2, false),
    ] {
        let workspace = mock.root.join(run_id);
        std::fs::create_dir(&workspace).unwrap();
        let baseline = GitBaseline::capture(&workspace);
        std::fs::write(workspace.join("report.txt"), "report").unwrap();
        let session_id = format!("task-{run_id}");
        let params = json!({"task":"update the report","test_command":command,"execution":{
            "allowed_tools":["write_file","run_command"],
            "workflow":{"completion":"delivery","entry_triage":false},
            "stages":{"plan":false,"plan_review":false,"stage_review":true,"final_review":true}
        }});
        let config = ExecutionConfig::parse(&params, "task").unwrap();
        mock.db.0.lock().unwrap().execute(
            "INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind,execution_config_json) VALUES (?1,'parent','session',?2,'mock','running','now','task',?3)",
            rusqlite::params![run_id, workspace.to_string_lossy(), serde_json::to_string(&config).unwrap()],
        ).unwrap();
        let mut snapshot = Snapshot::new(run_id, "task", json!({"dispatch_input":{"params":params}}));
        snapshot.save(&mock.db).unwrap();

        let mut c = context();
        c.record_side_effect(1, "local_file".into(), "report.txt".into());
        bind_registered_requirements(&mock.db, run_id, &mut c).unwrap();
        let mut cp = AgentCheckpoint::new(run_id.into(), &c);
        cp.stages = config.stages.for_child(false, None);
        assert!(config.can_skip_entry_triage(&cp.stages, params["task"].as_str()));
        assert!(cp.triage_verdict.is_none());

        let evaluation = evaluate_completion(
            app.handle(), &mock.db, &mut c, &mut cp, run_id, &session_id, 3, &workspace, &baseline,
            Utc::now(), &routing, &mut rx, &finish, CompletionMode::Finish, false, false,
        ).await;
        let receipt = evaluation.receipt;
        assert_eq!(receipt.is_ready(), ready, "{run_id}: {receipt:?}");
        assert_eq!(mock.requests.lock().unwrap().len(), expected_requests, "{run_id}");
        match run_id {
            "direct-test-fails" => {
                assert!(matches!(receipt.verification, ReceiptVerification::Failed { .. }));
                assert!(matches!(receipt.review, ReceiptReview::Pending));
            }
            "direct-review-rejects" => {
                assert!(matches!(receipt.verification, ReceiptVerification::Verified { .. }));
                assert!(matches!(receipt.review, ReceiptReview::Failed { blocking_count: 1, .. }));
            }
            _ => {
                assert!(matches!(receipt.verification, ReceiptVerification::Verified { .. }));
                assert!(matches!(receipt.review, ReceiptReview::Passed { .. }));
            }
        }
    }
}

#[tokio::test]
async fn user_takes_over_unavailable_final_review_on_resume_without_waiving_checks() {
    use crate::agent::checkpoint::{load_checkpoint, save_checkpoint, take_over_saved_final_review, AgentCheckpointSummary};
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;

    let mock = MockReviewer::new(vec![json!({"verdict":"passed","score":90,"blocking_issues":[],"summary":"fixture"})]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let baseline = GitBaseline::non_git();
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let instruction = serde_json::from_value(json!({"tool":"finish","params":{"summary":"检查报告"}})).unwrap();
    let mut routing = ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());

    for (name, command, preserve_blocker) in [("pass", "true", false), ("verify-fails", "false", true), ("known-blocker", "true", true)] {
        let mut c = context();
        c.record_side_effect(1, "local_file".into(), "report.txt".into());
        c.change_verification = Some(ChangeVerification { status: "verified".into(), evidence_refs: vec!["step_1".into()], waived_reason: None });
        c.review_contract = Some(serde_json::from_value(json!({"scope_statement":"current task","obligations":[{
            "id":"check","question":"explicit verification","status":"evidenced","evidence_refs":["step_1"],"closure_form":"command","verify_command":command
        }]})).unwrap());
        let mut cp = AgentCheckpoint::new(name.into(), &c);
        cp.stages.final_review = Some(true);
        cp.stages.stage_review = Some(true);
        cp.last_review_result = Some(ReviewResult::failed_open("所有配置的审查模型均不可用", "mock", "diff"));
        if preserve_blocker {
            cp.last_final_review_blockers.push(BlockingIssue { correction: false, file: "report.txt".into(), issue: "缺少已知验证证据".into(), requirement: "补充证据".into() });
        }
        cp.mark_failed("任务已停止".into(), &c);
        save_checkpoint(&mock.db, &mut cp).unwrap();
        assert!(AgentCheckpointSummary::from_checkpoint(cp.clone()).can_take_over_final_review);
        assert!(take_over_saved_final_review(&mock.db, name, cp.version - 1).is_err());
        assert!(load_checkpoint(&mock.db, name).unwrap().unwrap().manual_final_review_at.is_none());
        take_over_saved_final_review(&mock.db, name, cp.version).unwrap();
        let mut resumed = load_checkpoint(&mock.db, name).unwrap().unwrap();
        assert!(!AgentCheckpointSummary::from_checkpoint(resumed.clone()).can_take_over_final_review);
        resumed.resume_failed_task(&mut c, "续跑原任务");
        assert!(resumed.manual_final_review_at.is_some());
        assert!(c.turns_history.iter().any(|message| message.content.as_str().is_some_and(|s| s.contains("用户已接管终审") && s.contains("正常提交 finish"))));
        assert_eq!(resumed.stages, cp.stages);
        assert!(AgentCheckpoint::new(name.into(), &c).manual_final_review_at.is_none());

        let evaluation = evaluate_completion(app.handle(), &mock.db, &mut c, &mut resumed,
            name, name, 5, &workspace, &baseline, Utc::now(), &routing, &mut rx,
            &instruction, CompletionMode::Finish, false, false).await;
        assert_eq!(evaluation.receipt.review, ReceiptReview::TakenOverByUser);
        assert!(evaluation.review_result.is_none());
        assert_eq!(evaluation.receipt.is_ready(), name == "pass", "{:?}", evaluation.receipt);
        assert_eq!(matches!(evaluation.receipt.verification, ReceiptVerification::Failed { .. }), name == "verify-fails");
        assert_eq!(evaluation.receipt.blockers.iter().any(|b| b.contains("缺少已知验证证据")), preserve_blocker);
        if preserve_blocker {
            let form = resumed.request_manual_final_review_finding(1, "已修复，请核对实际测试记录").unwrap();
            let request = form["request_id"].as_str().unwrap();
            resumed.apply_manual_final_review_reply(&format!("【终审复核】确认已修复。\n<!--final-review-fixed:{request}-->")).unwrap();
            let after = evaluate_completion(app.handle(), &mock.db, &mut c, &mut resumed,
                name, name, 6, &workspace, &baseline, Utc::now(), &routing, &mut rx,
                &instruction, CompletionMode::Finish, false, false).await;
            assert!(!after.receipt.blockers.iter().any(|b| b.contains("缺少已知验证证据")));
            assert_eq!(after.receipt.is_ready(), name == "known-blocker", "{:?}", after.receipt);
            assert_eq!(matches!(after.receipt.verification, ReceiptVerification::Failed { .. }), name == "verify-fails");
        }
    }
    assert!(mock.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn complex_readonly_finish_cannot_skip_selected_discussion() {
    use std::sync::{Arc,Mutex};
    use crate::agent::checkpoint::PlanPhase;
    let db=DbState(Arc::new(Mutex::new(crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap())));
    let workspace=std::env::temp_dir().join(format!("readonly-discussion-{}",uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let mut c=context();let mut cp=checkpoint(&c);
    let mut verdict=crate::agent::triage::TriageVerdict::fallback("fixture");verdict.fallback=None;cp.triage_verdict=Some(verdict);
    cp.stages.final_review=Some(false);
    let app=tauri::test::mock_app();let (_tx,mut rx)=watch::channel(0);
    let inst=serde_json::from_value(json!({"tool":"finish","params":{"summary":"测试报告"}})).unwrap();
    let routing=ModelRoutingConfig::default();let baseline=GitBaseline::non_git();
    let ordinary=evaluate_completion(app.handle(),&db,&mut c,&mut cp,"run","session",1,&workspace,&baseline,Utc::now(),&routing,&mut rx,&inst,CompletionMode::Finish,true,false).await;
    assert!(ordinary.receipt.is_ready(), "入口建议不强制只读任务讨论");
    cp.stages.plan_review = Some(true);
    for state in 0..3 {
        if state>0 {cp.submitted_plan=Some(serde_json::from_value(json!({"plan_summary":"范围、方法和验证标准","target_files":[]})).unwrap());}
        if state==2 {cp.plan_phase=PlanPhase::Approved;}
        let evaluation=evaluate_completion(app.handle(),&db,&mut c,&mut cp,"run","session",2,&workspace,&baseline,Utc::now(),&routing,&mut rx,&inst,CompletionMode::Finish,true,false).await;
        assert_eq!(evaluation.receipt.is_ready(),state==2,"state {state}: {:?}",evaluation.receipt);
    }
    cp.submitted_plan=None;cp.plan_phase=PlanPhase::Exploring;cp.stages.plan=Some(false);cp.stages.plan_review=None;
    let evaluation=evaluate_completion(app.handle(),&db,&mut c,&mut cp,"run","session",3,&workspace,&baseline,Utc::now(),&routing,&mut rx,&inst,CompletionMode::Finish,true,false).await;
    assert!(evaluation.receipt.is_ready(),"explicit off remains effective: {:?}",evaluation.receipt);
    std::fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn approved_plan_does_not_waive_later_corrections_or_defects() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    let mock = MockReviewer::new(vec![
        json!({"verdict":"passed","score":90,"blocking_issues":[],"summary":"范围夸大",
            "correction_issues":[{"file":"摘要","issue":"只支持身份证却声称支持姓名","requirement":"纠正摘要"}],
            "nit_issues":[{"file":"摘要","suggestion":"可精简小标题"}]}),
        json!({"verdict":"rejected","score":40,"summary":"另有逻辑缺陷",
            "blocking_issues":[{"file":"过滤","issue":"空值时出错","requirement":"修复空值处理"}]}),
        json!({"verdict":"passed","score":92,"blocking_issues":[],"summary":"已核对",
            "nit_issues":[{"file":"摘要","suggestion":"可更简短"}]}),
    ]).await;
    let w = mock.root.join("workspace");
    std::fs::create_dir_all(&w).unwrap();
    let baseline = GitBaseline::capture(&w);
    std::fs::write(w.join("report.md"), "按身份证过滤").unwrap();
    let mut c = context();
    c.record_side_effect(1, "local_file".into(), "report.md".into());
    c.change_verification = Some(ChangeVerification {
        status: "waived".into(), evidence_refs: vec![], waived_reason: Some("终审核对报告".into()),
    });
    let mut cp = checkpoint(&c);
    cp.apply_explicit_plan_decision(&mock.db, &mut c, true, "只按身份证过滤", "批准方案");
    cp.reviewer_retry_count = 3;
    let mut routing = ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let start = Utc::now() - chrono::Duration::seconds(1);
    for (i, summary) in ["按姓名和身份证过滤", "按身份证过滤", "按身份证过滤，空值已核对"].iter().enumerate() {
        let inst = serde_json::from_value(json!({"tool":"finish","params":{"summary":summary}})).unwrap();
        let evaluation = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp,
            "run", "session", 10+i, &w, &baseline, start, &routing, &mut rx, &inst,
            CompletionMode::Finish, true, false).await;
        assert_eq!(evaluation.receipt.is_ready(), i == 2, "{:?}", evaluation.receipt);
        if i < 2 {
            let finding = &cp.last_final_review_blockers[0];
            assert_eq!(finding.correction, i == 0);
            assert!(evaluation.receipt.blockers.join(" ").contains(finding.label()));
        }
    }
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(!requests[0].to_string().contains("可精简小标题"));
    let followup = requests[1].to_string();
    assert!(followup.contains("上次终审的普通建议，非验收条件"));
    assert_eq!(followup.matches("可精简小标题").count(), 1);
    assert!(!requests[2].to_string().contains("可精简小标题"));
}

#[tokio::test]
async fn audit_new_parent_output_invalidates_ready_receipt() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;
    let mock=MockReviewer::new(vec![json!({"verdict":"passed","score":90,"blocking_issues":[],"nit_issues":[],"summary":"ok"}),json!({"verdict":"rejected","score":20,"blocking_issues":[{"file":"report.md","issue":"新证据与报告冲突","requirement":"更新报告"}],"nit_issues":[],"summary":"new proof"})]).await;
    let w=mock.root.join("workspace");std::fs::create_dir_all(&w).unwrap();let baseline=GitBaseline::capture(&w);
    std::fs::write(w.join("report.md"),"report").unwrap();let mut c=context();c.record_side_effect(1,"local_file".into(),"report.md".into());
    c.change_verification=Some(ChangeVerification {status:"waived".into(),evidence_refs:vec![],waived_reason:Some("终审核对报告".into())});
    let mut cp=checkpoint(&c);let mut routing=ModelRoutingConfig::default();routing.role_models.insert("reviewer".into(),"mock".into());
    let app=tauri::test::mock_app();let (_tx,mut rx)=watch::channel(0);let start=Utc::now()-chrono::Duration::seconds(1);
    let inst=serde_json::from_value(json!({"tool":"finish","params":{"summary":"报告完成","details":"测试通过"}})).unwrap();
    let first=evaluate_completion(app.handle(),&mock.db,&mut c,&mut cp,"run","session",10,&w,&baseline,start,&routing,&mut rx,&inst,CompletionMode::Prepare,true,false).await;
    assert!(first.receipt.is_ready(),"{:?}",first.receipt);cp.pending_finalization=Some(first.receipt);
    // Process feedback alone does not invalidate an otherwise applicable receipt.
    crate::agent::run_trace::save_step_output_with_meta(&mock.db,"session",10,"prepare_finish","预检","succeeded","ready").unwrap();
    let same=evaluate_completion(app.handle(),&mock.db,&mut c,&mut cp,"run","session",11,&w,&baseline,start,&routing,&mut rx,&inst,CompletionMode::Prepare,true,false).await;
    assert!(same.receipt.is_ready());assert_eq!(mock.requests.lock().unwrap().len(),1);
    crate::agent::run_trace::save_step_output_with_meta(&mock.db,"session",11,"read_file","新观测","succeeded","实际观测：测试失败").unwrap();
    let second=evaluate_completion(app.handle(),&mock.db,&mut c,&mut cp,"run","session",12,&w,&baseline,start,&routing,&mut rx,&inst,CompletionMode::Finish,true,false).await;
    assert_eq!(mock.requests.lock().unwrap().len(),2);
    assert!(!second.receipt.is_ready());
}

#[tokio::test]
async fn prepare_finish_preserves_role_outputs_and_matches_finish_contract_validation() {
    use std::sync::{Arc, Mutex};
    let workspace = std::env::temp_dir().join(format!("prepare-contract-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap())));
    let schema = json!({
        "fields": [{"name":"checked_files", "field_type":"number", "required":true, "description":"count"}],
        "strict_closed_set": true
    }).to_string();
    db.0.lock().unwrap().execute(
        "INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind,contract_schema,execution_config_json) VALUES ('task','parent','session',?1,'mock','running','now','task',?2,'{\"workflow\":{\"completion\":\"handoff\"}}')",
        rusqlite::params![workspace.to_string_lossy(), schema],
    ).unwrap();
    let baseline = GitBaseline::capture(&workspace);
    let app = tauri::test::mock_app();
    for (payload, rejected) in [
        (json!({"summary":"done"}), true),
        (json!({"summary":"done", "checked_files":"three"}), true),
        (json!({"summary":"done", "checked_files":3}), false),
    ] {
        for prepare in [true, false] {
            let mut c = context();
            let mut cp = checkpoint(&c);
            cp.stages.final_review = Some(false);
            let (_tx, mut rx) = watch::channel(0);
            let instruction = serde_json::from_value(if prepare {
                json!({"prepare_finish":payload})
            } else {
                json!({"tool":"finish", "params":payload})
            }).unwrap();
            let evaluation = evaluate_completion(
                app.handle(), &db, &mut c, &mut cp, "task", "session", 3,
                &workspace, &baseline, Utc::now(), &ModelRoutingConfig::default(), &mut rx,
                &instruction, if prepare { CompletionMode::Prepare } else { CompletionMode::Finish },
                false, false,
            ).await;
            assert_eq!(evaluation.receipt.finish_payload, payload);
            let blocked = evaluation.receipt.blockers.iter().any(|s| s.contains("角色交付契约未通过"));
            assert_eq!(blocked, rejected, "prepare={prepare}, blockers={:?}", evaluation.receipt.blockers);
            if rejected { assert!(!evaluation.receipt.is_ready()); }
        }
    }
    // A ready precheck never exempts a later finish from validating its own payload.
    let mut c = context();
    let mut cp = checkpoint(&c);
    cp.stages.final_review = Some(false);
    let (_tx, mut rx) = watch::channel(0);
    let prepared: AgentInstruction = serde_json::from_value(json!({"prepare_finish":{"summary":"done","checked_files":3}})).unwrap();
    let first = evaluate_completion(app.handle(), &db, &mut c, &mut cp, "task", "session", 4,
        &workspace, &baseline, Utc::now(), &ModelRoutingConfig::default(), &mut rx,
        &prepared, CompletionMode::Prepare, false, false).await;
    assert!(first.receipt.is_ready(), "{:?}", first.receipt.blockers);
    cp.pending_finalization = Some(first.receipt);
    let invalid: AgentInstruction = serde_json::from_value(json!({"tool":"finish","params":{"summary":"done","checked_files":"wrong"}})).unwrap();
    let result = evaluate_completion(app.handle(), &db, &mut c, &mut cp, "task", "session", 5,
        &workspace, &baseline, Utc::now(), &ModelRoutingConfig::default(), &mut rx,
        &invalid, CompletionMode::Finish, false, false).await;
    assert!(!result.receipt.is_ready());
    assert!(result.receipt.blockers.iter().any(|s| s.contains("checked_files")));
    let corrected: AgentInstruction = serde_json::from_value(json!({"tool":"finish","params":{"summary":"done","checked_files":4}})).unwrap();
    let result = evaluate_completion(app.handle(), &db, &mut c, &mut cp, "task", "session", 6,
        &workspace, &baseline, Utc::now(), &ModelRoutingConfig::default(), &mut rx,
        &corrected, CompletionMode::Finish, false, false).await;
    assert!(result.receipt.is_ready(), "{:?}", result.receipt.blockers);
    assert_eq!(result.receipt.finish_payload["checked_files"], 4);
    let _ = std::fs::remove_dir_all(workspace);
}

#[test]
fn prepare_payload_preserves_outputs_for_both_entry_shapes_without_state_updates() {
    let payload = json!({"summary":"done", "details":"details", "checked_files":3,
        "artifacts":["report.md"], "todo_update":[{"id":1,"status":"done"}]});
    let bare: AgentInstruction = serde_json::from_value(json!({"prepare_finish":payload})).unwrap();
    let wrapped: AgentInstruction = serde_json::from_value(json!({"tool":"prepare_finish","params":payload})).unwrap();
    let wrapped = wrapped.unwrap_standalone_tool_alias().unwrap();
    for instruction in [&bare, &wrapped] {
        assert_eq!(delivery_payload(instruction), json!({"summary":"done", "details":"details", "checked_files":3, "artifacts":["report.md"]}));
        let round_trip: AgentInstruction = serde_json::from_value(serde_json::to_value(instruction).unwrap()).unwrap();
        assert_eq!(delivery_payload(&round_trip), delivery_payload(instruction));
    }
    let legacy: AgentInstruction = serde_json::from_value(json!({"prepare_finish":{"summary":"old"}})).unwrap();
    assert_eq!(delivery_payload(&legacy), json!({"summary":"old"}));
}
#[test]
fn unavailable_reviewer_feedback_does_not_ask_for_an_identical_finish() {
    let cancelled = super::ReviewResult::cancelled("人工排除", "stopped-model,another-model", "hash");
    let retry = super::review_failure_report(&cancelled, 0);
    assert!(retry.contains("一次人工接管"));
    assert!(!retry.contains("再次调用 finish"));
    let unavailable = super::ReviewResult::failed_open(crate::agent::review_team::NO_REVIEW_MODEL, "none", "hash");
    let takeover = super::review_failure_report(&unavailable, 0);
    assert!(takeover.contains(crate::agent::review_team::NO_REVIEW_MODEL));
    assert!(takeover.contains("返回原卡点"));
}

#[tokio::test]
async fn unchanged_review_failure_reuses_receipt_and_takeover_rechecks_original_draft() {
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;

    let mock = MockReviewer::new(vec![json!({"invalid":"missing verdict"})]).await;
    let workspace = mock.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("report.md"), "原始材料").unwrap();
    let baseline = GitBaseline::non_git();
    let mut c = context();
    c.record_side_effect(1, "local_file".into(), "report.md".into());
    c.review_contract = Some(serde_json::from_value(json!({"scope_statement":"验证原稿",
        "obligations":[{"id":"verify","question":"检查原始报告","status":"open",
            "verify_command":"if test -f ../takeover-validation-fails; then printf actual-failure; exit 7; fi"}]
    })).unwrap());
    let mut cp = checkpoint(&c);
    cp.stages.final_review = Some(true);
    let mut routing = ModelRoutingConfig::default();
    routing.role_models.insert("reviewer".into(), "mock".into());
    let app = tauri::test::mock_app();
    let (_tx, mut rx) = watch::channel(0);
    let start = Utc::now() - chrono::Duration::seconds(1);
    let payload = json!({"summary":"原始摘要","details":"# 原始交付\n\n原始正文","files":["report.md"]});
    let instruction = AgentInstruction {
        tool: Some("finish".into()),
        params: Some(payload.clone()),
        ..Default::default()
    };
    let outcome = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp, "takeover-run", "session",
        10, &workspace, &baseline, start, &routing, &mut rx, &instruction, CompletionMode::Finish, false, false).await;
    assert!(outcome.review_result.as_ref().unwrap().is_service_failure());
    assert!(cp.final_review_followup(c.effective_goal()).is_none());
    let original = outcome.receipt;
    assert!(original.frozen_verification_run.is_some(), "第一次验收真实通过了验证");
    cp.record_final_review_finish(c.effective_goal(), &original, outcome.review_result.as_ref());
    cp.pending_finalization = Some(original.clone());
    let reviewed = mock.requests.lock().unwrap().len();
    assert!(reviewed > 0);

    let retry = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp, "takeover-run", "session",
        11, &workspace, &baseline, start, &routing, &mut rx, &instruction, CompletionMode::Finish, false, false).await;
    assert_eq!(retry.receipt, original);
    assert_eq!(mock.requests.lock().unwrap().len(), reviewed);
    let ask = cp.final_review_followup(c.effective_goal()).unwrap();
    assert_eq!(ask.get_params()["kind"], "final_review_takeover");
    let form = cp.request_final_review_takeover().unwrap();
    assert!(cp.final_review_followup(c.effective_goal()).is_none());
    assert!(cp.request_final_review_takeover().is_err());
    let id = form["request_id"].as_str().unwrap();
    cp.apply_manual_final_review_reply(&format!(
        "【终审接管】确认转人工验收。\n<!--final-review-takeover:{id}-->"
    )).unwrap();
    let replay = cp.final_review_followup(c.effective_goal()).unwrap();
    assert_eq!(delivery_payload(&replay), payload);
    std::fs::write(mock.root.join("takeover-validation-fails"), "changed environment").unwrap();
    let after_takeover = evaluate_completion(app.handle(), &mock.db, &mut c, &mut cp, "takeover-run", "session",
        12, &workspace, &baseline, start, &routing, &mut rx, &replay, CompletionMode::Finish, false, false).await;
    assert_eq!(after_takeover.receipt.finish_payload, original.finish_payload);
    assert!(matches!(after_takeover.receipt.review, ReceiptReview::TakenOverByUser));
    assert!(matches!(after_takeover.receipt.verification, ReceiptVerification::Failed { .. }));
    assert!(after_takeover.receipt.blockers.join("\n").contains("actual-failure"));
    assert!(!after_takeover.receipt.is_ready());
    cp.record_final_review_finish(c.effective_goal(), &after_takeover.receipt, after_takeover.review_result.as_ref());
    assert!(cp.final_review_followup(c.effective_goal()).is_none(), "验证失败不自动再次提交");
    assert_eq!(mock.requests.lock().unwrap().len(), reviewed);
}

#[test]
fn rejected_review_includes_optional_notes_without_promoting_them() {
    let mut result = review(true);
    result.nit_issues.push(serde_json::from_value(json!({
        "file":"样本口径","suggestion":"区分窗口内和当前在售"
    })).unwrap());
    let text = super::review_failure_report(&result, 0);
    assert!(text.contains("真实缺陷") && text.contains("普通建议，仅供参考，不阻断交付"));
    assert_eq!(text.matches("区分窗口内和当前在售").count(), 1);
    assert_eq!(result.blocking_issues.len(), 1);
    result.blocking_issues[0].correction = true;
    let correction = super::review_failure_report(&result, 0);
    assert!(correction.contains("局部纠正") && correction.contains("删除或收窄"));
    result.blocking_issues.clear();
    assert!(super::review_acceptance(&result).is_accepted());
}
