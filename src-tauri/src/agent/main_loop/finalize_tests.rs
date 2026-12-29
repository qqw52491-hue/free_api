use super::*;
use crate::agent::finalization::{FinalizationReceipt, ReceiptReview, ReceiptVerification};
use std::sync::{Arc, Mutex};

fn db() -> DbState {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE agent_checkpoints (run_id TEXT PRIMARY KEY, phase TEXT NOT NULL, snapshot_json TEXT NOT NULL, version INTEGER NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE TABLE agent_checkpoint_history (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, anchor_message_id TEXT NOT NULL, phase TEXT NOT NULL, snapshot_json TEXT NOT NULL, created_at TEXT NOT NULL);
CREATE TABLE agent_run_traces (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, goal TEXT NOT NULL, status TEXT NOT NULL, steps_json TEXT, completion_json TEXT, started_at TEXT NOT NULL, updated_at TEXT NOT NULL, completed_at TEXT);
CREATE TABLE chat_sessions (id TEXT PRIMARY KEY, title TEXT NOT NULL, model_id TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, message_count INTEGER NOT NULL DEFAULT 0);
CREATE TABLE chat_messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL, attachments TEXT, created_at TEXT NOT NULL, model_id TEXT);
INSERT INTO chat_sessions VALUES ('s','t','m','now','now',0);").unwrap();
    crate::db::init_agent_inbox(&conn).unwrap();
    DbState(Arc::new(Mutex::new(conn)))
}
fn ready(c: &SandwichContext, cp: &AgentCheckpoint) -> FinalizationReceipt {
    FinalizationReceipt {
        handoff: false,
        receipt_id: "r".into(),
        diff_hash: "h".into(),
        scope_revision: c.resource_scope.revision,
        contract_fingerprint: String::new(),
        acceptance_fingerprint: crate::agent::finalization::acceptance_fingerprint(
            c,
            cp,
            &json!({"summary":"done"}),
        ),
        step_id: 42,
        evidence_index_fingerprint: None,
        review_policy_fingerprint: String::new(),
        frozen_verification_run: None,
        material_notices: vec![],
        final_review_role_outputs: vec![],
        verification: ReceiptVerification::Verified {
            evidence: "host exit 0".into(),
        },
        review: ReceiptReview::Passed {
            score: 84,
            model_id: "m".into(),
            summary: "ok".into(),
        },
        blockers: vec![],
        risk_flags: vec![],
        finish_payload: json!({"summary":"done"}),
        created_at: "now".into(),
    }
}
fn commit(
    db: &DbState,
    cp: &mut AgentCheckpoint,
    c: &mut SandwichContext,
) -> Result<serde_json::Value, String> {
    commit_completed_run(
        db,
        cp,
        c,
        "run",
        "s",
        std::path::Path::new("/tmp"),
        "goal",
        &[],
        "done",
        "m",
    )
}
fn context() -> SandwichContext {
    SandwichContext::new("system".into(), "goal".into())
}

#[test]
fn finalization_preserves_reviewer_role_outputs_in_run_history() {
    let db = db();
    let mut c = context();
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    let mut receipt = ready(&c, &cp);
    let outputs = json!([{"role":"api_review","fields":{"routes_checked":2}}]);
    receipt.final_review_role_outputs = serde_json::from_value(outputs.clone()).unwrap();
    cp.pending_finalization = Some(receipt);
    let result = commit(&db, &mut cp, &mut c).unwrap();
    assert_eq!(result["final_review_role_outputs"], outputs);
    let raw: String = db.0.lock().unwrap().query_row(
        "SELECT completion_json FROM agent_run_traces WHERE id='run'", [], |row| row.get(0),
    ).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(saved["final_review_role_outputs"], outputs);
}

#[test]
fn manual_final_review_is_disclosed_in_live_and_saved_delivery() {
    let db = db();
    let mut c = context();
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    cp.manual_final_review_at = Some("2026-12-01T07:15:00Z".into());
    cp.last_final_review_blockers.push(crate::agent::reviewer_gatekeeper::BlockingIssue {
        correction: false,
        file: "src/parser.rs".into(), issue: "空值处理失败".into(), requirement: "补覆盖测试".into(),
    });
    let form = cp.request_manual_final_review_finding(1, "回归输出 output-1").unwrap();
    let request = form["request_id"].as_str().unwrap();
    cp.apply_manual_final_review_reply(&format!("【终审复核】确认已修复。\n<!--final-review-fixed:{request}-->")).unwrap();
    let mut receipt = ready(&c, &cp);
    receipt.review = ReceiptReview::TakenOverByUser;
    cp.pending_finalization = Some(receipt);

    let completion = commit(&db, &mut cp, &mut c).unwrap();
    let disclosure = "独立 AI 终审未取得结论";
    assert!(completion["summary"].as_str().unwrap().contains(disclosure));
    assert_eq!(completion["manual_final_review_decisions"][0]["original_finding"]["issue"], "空值处理失败");
    let raw: String = db.0.lock().unwrap().query_row(
        "SELECT completion_json FROM agent_run_traces WHERE id='run'", [], |row| row.get(0),
    ).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(saved["manual_final_review_decisions"][0]["submitted_evidence"], "回归输出 output-1");
    let content: String = db.0.lock().unwrap().query_row(
        "SELECT content FROM chat_messages WHERE session_id='s' AND role='assistant'", [], |row| row.get(0),
    ).unwrap();
    assert!(content.contains(disclosure));
    assert!(content.contains("人工复核确认已修复：FR-1"));
}

#[test]
fn executor_payload_cannot_create_final_review_role_outputs() {
    let db = db();
    let mut c = context();
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    let mut receipt = ready(&c, &cp);
    receipt.finish_payload["delivery_facts"] = json!({"receipt":"invented"});
    receipt.finish_payload["final_review_role_outputs"] =
        json!([{"role":"reviewer","fields":{"verified":true}}]);
    receipt.acceptance_fingerprint =
        crate::agent::finalization::acceptance_fingerprint(&c, &cp, &receipt.finish_payload);
    cp.pending_finalization = Some(receipt);
    let completion = commit(&db, &mut cp, &mut c).unwrap();
    assert!(completion.get("final_review_role_outputs").is_none());
    let raw: String = db.0.lock().unwrap().query_row(
        "SELECT completion_json FROM agent_run_traces WHERE id='run'", [], |row| row.get(0),
    ).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(saved.get("final_review_role_outputs").is_none());
    assert_eq!(completion["delivery_facts"]["receipt"], "r");
    assert_eq!(completion["delivery_facts"]["review"]["model_id"], "m");
    assert_eq!(saved["delivery_facts"], completion["delivery_facts"]);
}

#[test]
fn commit_registers_workspace_relative_file_and_discloses_missing_file() {
    let root = std::env::temp_dir().join(format!("finish-artifact-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("report.md"), "本次任务报告").unwrap();
    let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&root.join("test.db")).unwrap())));
    db.0.lock().unwrap().execute("INSERT INTO chat_sessions (id,title,model_id,created_at,updated_at) VALUES ('s','test','m','now','now')", []).unwrap();
    let mut c = context();
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    let mut receipt = ready(&c, &cp);
    receipt.finish_payload = json!({"summary":"完成","artifacts":["report.md", "missing.md"]});
    receipt.acceptance_fingerprint = crate::agent::finalization::acceptance_fingerprint(&c, &cp, &receipt.finish_payload);
    cp.pending_finalization = Some(receipt);
    let result = commit_completed_run(&db, &mut cp, &mut c, "run", "s", &root, "goal", &[], "done", "m").unwrap();
    assert_eq!(result["artifacts"][0]["canonical_path"], root.join("report.md").canonicalize().unwrap().to_string_lossy().as_ref());
    assert_eq!(result["artifacts"][1], "missing.md");
    assert!(result["summary"].as_str().unwrap().contains("missing.md 未能登记"));
    let message: String = db.0.lock().unwrap().query_row("SELECT content FROM chat_messages WHERE role='assistant'", [], |row| row.get(0)).unwrap();
    assert!(message.contains("missing.md 未能登记"));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn finish_parameter_aliases_reach_evaluation_receipt_event_and_chat() {
    use crate::agent::finalization::{evaluate_completion, CompletionMode};
    use crate::agent::{dispatcher::run_agent_step, mcp::PluginRegistry, types::AgentInstruction};
    let root = std::env::temp_dir().join(format!("finish-alias-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let baseline = crate::agent::reviewer_gatekeeper::GitBaseline::capture(&root);
    let app = tauri::test::mock_app();
    let report = json!({"summary":"摘要", "details":"# 完整正文\n\n**保留 Markdown**"});
    let expected = "摘要\n\n# 完整正文\n\n**保留 Markdown**";
    for raw in [
        json!({"tool":"finish", "command":"", "params":report}),
        json!({"tool":"finish", "command":"finish", "params":report}),
        json!({"tool":"finish", "params":report}),
        json!({"tool":"finish", "command":report}),
    ] {
        let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap())));
        db.0.lock().unwrap().execute("INSERT INTO chat_sessions (id,title,model_id,created_at,updated_at) VALUES ('s','test','m','now','now')", []).unwrap();
        let mut raw = raw;
        crate::agent::utils::normalize_raw_instruction_value(&mut raw);
        let inst: AgentInstruction = serde_json::from_value(raw.clone()).unwrap();
        let dispatched = run_agent_step(&db, "s", &inst, &PluginRegistry::new(), Some(&root));
        let mut c = context();
        let mut cp = AgentCheckpoint::new("s".into(), &c);
        let (_tx, mut rx) = tokio::sync::watch::channel(0);
        let evaluation = evaluate_completion(app.handle(), &db, &mut c, &mut cp,
            "run", "s", 1, &root, &baseline, chrono::Utc::now(),
            &crate::agent::router::ModelRoutingConfig::default(), &mut rx, &inst,
            CompletionMode::Finish, false, false).await;
        assert!(evaluation.receipt.is_ready(), "{:?}", evaluation.receipt);
        assert_eq!(evaluation.receipt.finish_payload["details"], report["details"], "{raw}");
        // 检查点恢复后，正式提交仍使用已评估的同一份完整正文。
        cp.pending_finalization = Some(evaluation.receipt);
        let mut cp: AgentCheckpoint = serde_json::from_value(serde_json::to_value(&cp).unwrap()).unwrap();
        let emitted = commit_completed_run(&db, &mut cp, &mut c, "run", "s", &root, "goal",
            &[], &dispatched.stdout, "m").unwrap();
        assert_eq!(crate::agent::finalization::delivery_body(&emitted).as_deref(), Some(expected));
        let conn = db.0.lock().unwrap();
        let completion: String = conn.query_row("SELECT completion_json FROM agent_run_traces WHERE id='run'", [], |r| r.get(0)).unwrap();
        let completion: serde_json::Value = serde_json::from_str(&completion).unwrap();
        assert_eq!(crate::agent::finalization::delivery_body(&completion).as_deref(), Some(expected));
        let message: String = conn.query_row("SELECT content FROM chat_messages WHERE role='assistant'", [], |r| r.get(0)).unwrap();
        assert_eq!(message, expected);
    }
    std::fs::remove_dir_all(root).unwrap();
}
fn no_terminal_rows(db: &DbState) {
    let conn = db.0.lock().unwrap();
    for table in [
        "agent_run_traces",
        "chat_messages",
        "agent_checkpoint_history",
    ] {
        let n: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {}", table), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
}

#[test]
fn commit_persists_the_full_reviewed_body_and_rejects_changed_details() {
    for changed in [false, true] {
        let db = db();
        let mut c = context();
        let mut cp = AgentCheckpoint::new("s".into(), &c);
        let mut receipt = ready(&c, &cp);
        receipt.finish_payload = json!({"summary":"摘要","details":"# 正文\n\n**保留**"});
        receipt.acceptance_fingerprint = crate::agent::finalization::acceptance_fingerprint(&c, &cp, &receipt.finish_payload);
        if changed { receipt.finish_payload["details"] = json!("偷换正文"); }
        cp.pending_finalization = Some(receipt);
        let result = commit(&db, &mut cp, &mut c);
        if changed {
            assert!(result.unwrap_err().contains("发生变化"));
            no_terminal_rows(&db);
        } else {
            let output = result.unwrap();
            assert_eq!(output["details"], "# 正文\n\n**保留**");
            let body: String = db.0.lock().unwrap().query_row("SELECT content FROM chat_messages", [], |r| r.get(0)).unwrap();
            assert_eq!(body, "摘要\n\n# 正文\n\n**保留**");
        }
    }
}

#[test]
fn waiver_disclosure_does_not_duplicate_details_in_completion_projection() {
    for summary in ["摘要", "# 正文", ""] {
        let db = db();
        let mut c = context();
        let mut cp = AgentCheckpoint::new("s".into(), &c);
        let mut receipt = ready(&c, &cp);
        receipt.finish_payload = json!({"summary":summary,"details":"# 正文"});
        receipt.acceptance_fingerprint = crate::agent::finalization::acceptance_fingerprint(&c, &cp, &receipt.finish_payload);
        receipt.verification = ReceiptVerification::Waived { reason:"静态检查".into() };
        cp.pending_finalization = Some(receipt);
        let emitted = commit(&db, &mut cp, &mut c).unwrap();
        let projected = crate::agent::finalization::delivery_body(&emitted).unwrap();
        let persisted: String = db.0.lock().unwrap().query_row("SELECT content FROM chat_messages", [], |r| r.get(0)).unwrap();
        assert_eq!(projected, persisted);
        assert_eq!(projected.matches("# 正文").count(), 1);
        assert_eq!(projected.matches("验证披露").count(), 1);
    }
}

#[test]
fn material_change_disclosure_survives_resume_and_reaches_both_final_displays() {
    for summary in ["摘要", "# 正文", ""] {
        let db = db();
        let mut c = context();
        let mut cp = AgentCheckpoint::new("s".into(), &c);
        let mut receipt = ready(&c, &cp);
        receipt.finish_payload = json!({"summary":summary,"details":"# 正文"});
        receipt.acceptance_fingerprint = crate::agent::finalization::acceptance_fingerprint(&c, &cp, &receipt.finish_payload);
        receipt.note_later_material_change("newer-material");
        assert!(receipt.is_ready(), "后续变化只披露，不合成质量缺陷");
        assert!(!receipt.is_fresh("newer-material", c.resource_scope.revision, ""));
        cp.pending_finalization = Some(receipt);
        let saved = serde_json::to_string(&cp).unwrap();
        let mut restored: AgentCheckpoint = serde_json::from_str(&saved).unwrap();
        let emitted = commit(&db, &mut restored, &mut c).unwrap();
        let body = crate::agent::finalization::delivery_body(&emitted).unwrap();
        let persisted: String = db.0.lock().unwrap().query_row("SELECT content FROM chat_messages", [], |r| r.get(0)).unwrap();
        assert_eq!(body, persisted);
        assert_eq!(body.matches("# 正文").count(), 1);
        assert_eq!(body.matches("材料变化披露").count(), 1);
        assert!(body.contains("未取得独立审查结论"));
    }
}
#[test]
fn production_commit_refuses_missing_blocked_old_and_stale_receipts_without_marking_done() {
    let db = db();
    let mut c = context();
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    let phase = cp.phase.clone();
    assert!(commit(&db, &mut cp, &mut c).is_err());
    assert_eq!(cp.phase, phase);
    let mut receipt = ready(&c, &cp);
    receipt.verification = ReceiptVerification::Pending;
    cp.pending_finalization = Some(receipt);
    cp.finish_reviewed = true;
    cp.finish_challenge_count = 100;
    assert!(commit(&db, &mut cp, &mut c).is_err());
    assert_eq!(cp.phase, phase);
    let mut old = ready(&c, &cp);
    old.acceptance_fingerprint.clear();
    cp.pending_finalization = Some(old);
    assert!(commit(&db, &mut cp, &mut c).is_err());
    cp.pending_finalization = Some(ready(&c, &cp));
    c.resource_scope.revision += 1;
    assert!(commit(&db, &mut cp, &mut c)
        .unwrap_err()
        .contains("发生变化"));
    cp.pending_finalization = Some(ready(&c, &cp));
    c.review_contract = Some(
        serde_json::from_value(json!({"scope_statement":"corrected","obligations":[]})).unwrap(),
    );
    assert!(commit(&db, &mut cp, &mut c)
        .unwrap_err()
        .contains("发生变化"));
    cp.pending_finalization = Some(ready(&c, &cp));
    c.record_side_effect(43, "local_file".into(), "later write".into());
    assert!(commit(&db, &mut cp, &mut c)
        .unwrap_err()
        .contains("发生变化"));
    assert_eq!(cp.phase, phase);
    no_terminal_rows(&db);
}

#[test]
fn production_commit_uses_the_reviewed_body_in_event_trace_and_message() {
    let fixtures: Vec<serde_json::Value> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../test/fixtures/finish-summary-fragments.json"
    )))
    .unwrap();
    for fixture in fixtures {
        let db = db();
        let mut c = context();
        let mut cp = AgentCheckpoint::new("s".into(), &c);
        let raw = fixture["raw"].as_str().unwrap();
        let expected = fixture["expected"].as_str().unwrap();
        let mut receipt = ready(&c, &cp);
        receipt.finish_payload = json!({"summary": expected});
        receipt.acceptance_fingerprint =
            crate::agent::finalization::acceptance_fingerprint(&c, &cp, &receipt.finish_payload);
        cp.pending_finalization = Some(receipt);
        let emitted = commit_completed_run(
            &db,
            &mut cp,
            &mut c,
            "run",
            "s",
            std::path::Path::new("/tmp"),
            "goal",
            &[],
            raw,
            "m",
        )
        .unwrap();
        assert_eq!(emitted["summary"], expected, "{}", fixture["name"]);
        let conn = db.0.lock().unwrap();
        let completion: String = conn
            .query_row(
                "SELECT completion_json FROM agent_run_traces WHERE id='run'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let completion: serde_json::Value = serde_json::from_str(&completion).unwrap();
        assert_eq!(completion["summary"], expected);
        let message: String = conn
            .query_row(
                "SELECT content FROM chat_messages WHERE role='assistant'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(message, expected);
    }
}

#[test]
fn production_commit_preserves_memory_and_database_when_transaction_conflicts() {
    use crate::agent::target_block::TargetBlock;
    let db = db();
    let mut c = context();
    c.block_manager
        .set_blocks(vec![TargetBlock::new("b", "repair")]);
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    crate::agent::checkpoint::save_checkpoint(&db, &mut cp).unwrap();
    cp.pending_finalization = Some(ready(&c, &cp));
    db.0.lock()
        .unwrap()
        .execute("UPDATE agent_checkpoints SET version=version+5", [])
        .unwrap();
    let before_cp = serde_json::to_value(&cp).unwrap();
    let before_c = serde_json::to_value(&c).unwrap();
    assert!(commit(&db, &mut cp, &mut c)
        .unwrap_err()
        .contains("乐观锁冲突"));
    assert_eq!(before_cp, serde_json::to_value(&cp).unwrap());
    assert_eq!(before_c, serde_json::to_value(&c).unwrap());
    no_terminal_rows(&db);
}
#[test]
fn production_commit_advances_block_only_after_ready_and_discloses_waiver() {
    use crate::agent::target_block::TargetBlock;
    let db = db();
    let mut c = context();
    c.block_manager
        .set_blocks(vec![TargetBlock::new("b", "repair")]);
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    let mut receipt = ready(&c, &cp);
    receipt.verification = ReceiptVerification::Waived {
        reason: "环境没有自动测试，终审核对替代证据".into(),
    };
    cp.pending_finalization = Some(receipt);
    // 完成步骤的展示记账不应使验收指纹失效。
    c.active_target_block_mut().unwrap().on_step_finish();
    let emitted = commit(&db, &mut cp, &mut c).unwrap();
    assert!(c.active_target_block().is_none());
    assert_eq!(cp.phase.as_str(), "done");
    assert!(emitted["summary"].as_str().unwrap().contains("验证披露"));
    let conn = db.0.lock().unwrap();
    let status: String = conn
        .query_row("SELECT status FROM agent_run_traces", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "succeeded");
    let msg: String = conn
        .query_row("SELECT content FROM chat_messages", [], |r| r.get(0))
        .unwrap();
    assert!(msg.contains("验证披露"));
}

#[test]
fn handoff_readiness_never_substitutes_for_a_delivery_receipt() {
    let db=db();let mut c=context();let mut cp=AgentCheckpoint::new("s".into(),&c);let mut receipt=ready(&c,&cp);receipt.handoff=true;cp.pending_finalization=Some(receipt);
    assert!(commit(&db,&mut cp,&mut c).unwrap_err().contains("不能复用"));no_terminal_rows(&db);
}

#[tokio::test]
async fn disabled_final_review_discloses_stage_issues_without_internal_receipts() {
    use crate::agent::finalization::{delivery_body, evaluate_completion, CompletionMode};
    use crate::agent::protocol::DeliveryReceipt;

    let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&":memory:".into()).unwrap())));
    db.0.lock().unwrap().execute(
        "INSERT INTO chat_sessions (id,title,model_id,created_at,updated_at) VALUES ('s','test','m','now','now')", [],
    ).unwrap();
    let mut c = context();
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    cp.stages.final_review = Some(false);
    cp.reviewer_dispatches.insert("internal-run".into(), serde_json::from_value(json!({
        "model":"internal-model", "params":{"role":"internal-role"}
    })).unwrap());
    let receipt = DeliveryReceipt {
        child_run_id: "internal-run".into(), task_id: "internal-task".into(), attempt_id: 1,
        kind: "review".into(), purpose: Some("stage_review".into()), status: "succeeded".into(),
        duration_ms: 1, completion_tokens: 1, prompt_tokens: 1, error_kind: None, raw_text: None,
        payload: Some(json!({
            "confidence":"confirmed", "evidence_refs":["internal-evidence"],
            "findings":[
                {"id":"internal-F1","severity":"blocking","why":"翻页后记录重复"},
                {"id":"internal-F2","severity":"blocking","finality":"final_only","current":"空列表没有提示"},
                {"id":"internal-F3","severity":"suggestion","why":"微调行高"},
                {"id":"internal-F4","severity":"blocking","why":"已撤回的问题"}
            ],
            "withdrawn_findings":["internal-F4"]
        })),
    };
    cp.record_stage_review_receipt(&db, &receipt, false);
    cp.stage_review_final_only.push("旧移交记录 internal-legacy".into());
    let internal = cp.stage_handoff().join("\n");
    cp.reviewer_dispatches.insert("unfinished".into(), cp.reviewer_dispatches["internal-run"].clone());
    cp.mark_failed("用户停止任务".into(), &c);
    cp.restore_task_for_entry(&mut c, "继续");
    assert!(!cp.reviewer_dispatches.contains_key("unfinished"));
    assert_eq!(cp.stage_handoff().join("\n"), internal);
    for field in ["internal-evidence", "internal-role", "internal-model", "internal-F1", "internal-F2"] {
        assert!(internal.contains(field), "{internal}");
    }

    let app = tauri::test::mock_app();
    let (_tx, mut rx) = tokio::sync::watch::channel(0);
    let inst = serde_json::from_value(json!({"tool":"finish","params":{"summary":"列表已更新"}})).unwrap();
    let root = std::env::temp_dir().join(format!("stage-disclosure-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let evaluation = evaluate_completion(
        app.handle(), &db, &mut c, &mut cp, "run", "s", 1, &root,
        &crate::agent::reviewer_gatekeeper::GitBaseline::non_git(), chrono::Utc::now(),
        &crate::agent::router::ModelRoutingConfig::default(), &mut rx, &inst,
        CompletionMode::Finish, false, false,
    ).await;
    assert_eq!(evaluation.receipt.review, ReceiptReview::NotRequired);
    assert!(evaluation.receipt.is_ready(), "{:?}", evaluation.receipt.blockers);
    cp.pending_finalization = Some(evaluation.receipt);
    let mut cp: AgentCheckpoint = serde_json::from_value(serde_json::to_value(&cp).unwrap()).unwrap();
    let emitted = commit_completed_run(&db, &mut cp, &mut c, "run", "s", &root, "goal", &[], "done", "m").unwrap();
    let body = delivery_body(&emitted).unwrap();
    let saved: String = db.0.lock().unwrap().query_row(
        "SELECT content FROM chat_messages WHERE role='assistant'", [], |row| row.get(0),
    ).unwrap();
    assert_eq!(saved, body);
    for text in [&body, &emitted["delivery_facts"]["notices"].to_string()] {
        for issue in ["翻页后记录重复", "空列表没有提示", "1 项问题暂无摘要"] {
            assert_eq!(text.matches(issue).count(), 1, "{text}");
        }
        for hidden in ["internal-", "evidence_refs", "latest_verdicts", "微调行高", "已撤回的问题"] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
    assert_eq!(cp.stage_handoff().join("\n"), internal);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn committed_delivery_keeps_receipt_and_imports_the_official_reply_once() {
    use crate::agent::conversation::{begin_turn_for_run, history_for_entry};
    let db = db();
    let mut c = context();
    c.conversation_cursor = Some(begin_turn_for_run(&db, "s", "m", "goal", "run").unwrap());
    let mut cp = AgentCheckpoint::new("s".into(), &c);
    cp.pending_finalization = Some(ready(&c, &cp));
    let steps =
        [json!({"status":"succeeded","tool":"finish","output":"done","output_id":"receipt-42"})];
    commit_completed_run(
        &db,
        &mut cp,
        &mut c,
        "run",
        "s",
        std::path::Path::new("/tmp"),
        "goal",
        &steps,
        "done",
        "m",
    )
    .unwrap();
    assert!(json!(cp.data.turns_history)
        .to_string()
        .contains("receipt-42"));
    begin_turn_for_run(&db, "s", "m", "下一步", "run2").unwrap();
    let mut incoming = history_for_entry(&db, "s", Some(&cp)).unwrap();
    let mut next = SandwichContext::new("system".into(), "下一步".into());
    next.turns_history = std::mem::take(&mut incoming.messages);
    next.conversation_cursor = incoming.cursor;
    cp.data.inherit_filling_into(&mut next);
    assert_eq!(
        json!(next.assemble_messages())
            .to_string()
            .matches("done")
            .count(),
        1
    );
    let cp2 = AgentCheckpoint::new("s".into(), &next);
    assert!(history_for_entry(&db, "s", Some(&cp2))
        .unwrap()
        .messages
        .is_empty());
}
