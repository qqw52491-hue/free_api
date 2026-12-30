//! 经正式模型请求与工具分发入口核对补正结果，不调用外部模型。
use super::*;
use crate::agent::{
    context::{ChatMessage, SandwichContext},
    review_team::tests::TestDb,
};
use std::sync::{Arc, Mutex};

struct Fixture {
    data: TestDb,
    requests: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(responses: Vec<Value>) -> Self {
        Self::with_responder(move |index, _| responses[index.min(responses.len() - 1)].clone()).await
    }

    async fn with_responder(
        respond: impl Fn(usize, &Value) -> Value + Send + Sync + Clone + 'static,
    ) -> Self {
        let data = TestDb::new();
        std::fs::write(data.root.join("evidence.txt"), "existing evidence").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let server = axum::Router::new().route(
            "/{*path}",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let chunk = {
                    let mut requests = captured.lock().unwrap();
                    let chunk = respond(requests.len(), &body);
                    requests.push(body);
                    chunk
                };
                async move {
                    if let Some(reply) = chunk.get("fixture_json") {
                        return (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            reply.to_string(),
                        );
                    }
                    if chunk["fixture_delay"].as_bool().unwrap_or(false) {
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    }
                    let frames = chunk["fixture_events"].as_array()
                        .map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(&chunk));
                    let wire: String = frames.iter().map(|frame| format!("data: {frame}\n\n")).collect();
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!("{wire}data: [DONE]\n\n"),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        {
            let conn = data.db.0.lock().unwrap();
            conn.execute("INSERT INTO platforms (id,name,base_url,api_key,created_at) VALUES ('mock','mock',?1,'fixture','now')",
                rusqlite::params![format!("http://{address}/v1")]).unwrap();
            conn.execute("INSERT INTO models (id,platform_id,name,display_name,max_tokens,created_at) VALUES ('mock','mock','fixture','mock',8192,'now')", []).unwrap();
        }
        Self {
            data,
            requests,
            server,
        }
    }

    async fn run(
        &self,
    ) -> Result<
        (
            AgentInstruction,
            crate::agent::types::TokenUsage,
            String,
            Option<usize>,
            crate::agent::utils::llm_client::InstructionRequest,
        ),
        crate::agent::types::StepExecutionError,
    > {
        let (_interrupt, mut interrupt) = watch::channel(0);
        self.run_with_interrupt(&mut interrupt).await
    }

    async fn run_with_interrupt(
        &self,
        interrupt: &mut watch::Receiver<u64>,
    ) -> Result<
        (
            AgentInstruction,
            crate::agent::types::TokenUsage,
            String,
            Option<usize>,
            crate::agent::utils::llm_client::InstructionRequest,
        ),
        crate::agent::types::StepExecutionError,
    > {
        let app = tauri::test::mock_app();
        app.manage(self.data.db.clone());
        let session = uuid::Uuid::new_v4().to_string();
        let mut context = SandwichContext::new("fixture system".into(), "只读核对已有证据".into());
        context.turns_history.push(ChatMessage {
            role: "user".into(),
            content: json!("已完成的观察：evidence.txt 存在，后续核对不得遗失这条历史。"),
        });
        call_llm(
            &context,
            &app.state::<DbState>(),
            "mock".into(),
            "flash",
            None,
            1,
            &session,
            None,
            false,
            0,
            "auto",
            false,
            interrupt,
        )
        .await
    }
}

fn response(content: &str, finish: Option<&str>) -> Value {
    json!({"choices":[{"delta":{"content":content},"finish_reason":finish}],
        "usage":{"prompt_tokens":100,"completion_tokens":10,"total_tokens":110}})
}

fn read(path: &str) -> String {
    json!({"description":"核对夹具证据", "tool":"local_file",
        "command":{"action":"read","path":path}})
    .to_string()
}

fn reasoning_only() -> Value {
    json!({"choices":[{"delta":{"reasoning_content":"fixture reasoning"},"finish_reason":null}]})
}

#[tokio::test]
async fn final_review_branches_from_the_actual_finish_request_on_the_same_route() {
    let draft = json!({"tool":"finish","params":{"summary":"latest submission"}}).to_string();
    let verdict = json!({"tool":"finish","params":{"summary":"reviewed","verdict":"rejected"}}).to_string();
    let fixture = Fixture::new(vec![response(&draft, Some("stop")), response(&verdict, Some("stop"))]).await;
    {
        let conn = fixture.data.db.0.lock().unwrap();
        let capability = r#"{"mid_conversation_system":true}"#;
        conn.execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'", [capability]).unwrap();
        conn.execute("INSERT INTO models (id,platform_id,name,display_name,max_tokens,provider_capabilities,created_at) VALUES ('other','mock','fixture','other',8192,?1,'now')", [capability]).unwrap();
    }
    let (_, _, _, _, request) = fixture.run().await.unwrap();
    let full_goal = "验收 latest submission\n重新附上证据原文";
    let compact_goal = "验收 latest submission\n见前缀回执";
    let full_system = "独立终审的系统要求\n前缀中已经给过的工具说明";
    let compact_system = "独立终审的系统要求";
    let mut review = SandwichContext::new(format!("{full_system}\n本次实际允许的审查工具"), full_goal.into());
    review.inherited_final_review_prefix = Some(Arc::new(request.parent_request_prefix.unwrap()
        .with_compact_goal(full_goal, compact_goal.into())
        .with_compact_system(full_system, compact_system.into())));
    let app = tauri::test::mock_app();
    app.manage(fixture.data.db.clone());
    let (_sender, mut interrupt) = watch::channel(0);
    for model in ["mock", "other"] {
        call_llm(&review, &app.state::<DbState>(), model.into(), "flash", None, 1,
            "final-review", None, false, 0, "auto", false, &mut interrupt).await.unwrap();
    }
    let requests = fixture.requests.lock().unwrap();
    let parent = requests[0]["messages"].as_array().unwrap();
    let shared = requests[1]["messages"].as_array().unwrap();
    let standalone = requests[2]["messages"].as_array().unwrap();
    assert_eq!(&shared[..parent.len()], parent);
    assert_eq!(shared[parent.len()]["role"], "system");
    let system = shared[parent.len()]["content"].as_str().unwrap();
    assert!(system.ends_with("独立终审的系统要求\n本次实际允许的审查工具"));
    assert!(!system.contains("前缀中已经给过的工具说明"));
    assert_eq!(shared[parent.len() + 1]["content"], format!("【任务目标】\n{compact_goal}"));
    assert_eq!(standalone[1]["content"], format!("【任务目标】\n{full_goal}"));
    assert_eq!(&shared[parent.len() + 2..], &standalone[2..]);
    assert_eq!(standalone[0]["content"], format!("{full_system}\n本次实际允许的审查工具"));
}

#[tokio::test]
async fn plan_review_cache_uses_the_actual_submit_plan_prefix_and_keeps_full_fallback() {
    use crate::agent::context::resource_scope::{ResourceScopeContract, ResourceScopeSource};
    use crate::agent::task_context::{review_goal, PlanReviewReuse};

    let proposal = json!({"submit_plan":{
        "plan_summary":"方案改动与验证", "target_files":["evidence.txt"]
    }}).to_string();
    let review = json!({"tool":"finish","params":{"summary":"reviewed"}}).to_string();
    let fixture = Fixture::new(vec![response(&proposal, Some("stop")), response(&review, Some("stop"))]).await;
    {
        let conn = fixture.data.db.0.lock().unwrap();
        let capability = r#"{"mid_conversation_system":true}"#;
        conn.execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'", [capability]).unwrap();
        conn.execute("INSERT INTO models (id,platform_id,name,display_name,max_tokens,provider_capabilities,created_at) VALUES ('other','mock','different','other',8192,?1,'now')", [capability]).unwrap();
    }
    let app = tauri::test::mock_app();
    app.manage(fixture.data.db.clone());
    let session = uuid::Uuid::new_v4().to_string();
    let root = &fixture.data.root;
    let receipt = "核对 evidence.txt 的原始工具正文，已随父请求发出。".repeat(12);
    let mut parent = SandwichContext::new("父执行契约".into(), "先查证，再提交方案".into());
    parent.resource_scope = ResourceScopeContract::bind_primary_filesystem(
        &root.to_string_lossy(), ResourceScopeSource::SessionSelected);
    parent.turns_history.push(ChatMessage {
        role: "user".into(),
        content: json!(format!("【执行输出】\noutput_id: receipt-1\n{receipt}")),
    });
    let (_tx, mut interrupt) = watch::channel(0);
    let (inst, _, _, _, actual_request) = call_llm(
        &parent, &app.state::<DbState>(), "mock".into(), "flash", None, 1,
        &session, None, false, 0, "auto", false, &mut interrupt,
    ).await.unwrap();
    assert!(inst.submit_plan.is_some());
    let capture_reason: String = fixture.data.db.0.lock().unwrap().query_row(
        "SELECT reason FROM agent_review_prefix_diagnostics WHERE session_id=?1 AND phase='capture'",
        [&session], |row| row.get(0),
    ).unwrap();
    assert_eq!(capture_reason, "captured");
    let prefix = actual_request.parent_request_prefix.expect("正式方案请求应捕获前缀");
    assert!(prefix.for_plan(&parent, &session, root));
    assert!(!prefix.for_plan(&parent, "another-session", root));
    assert!(prefix.contains_receipt("receipt-1", &receipt));
    assert!(!prefix.contains_receipt("receipt-2", &receipt));
    assert!(!prefix.contains_receipt("receipt-1", "正文已变"));

    let messages = [
        json!({"role":"system","content":"独立只读审查契约"}),
        json!({"role":"user","content":format!("新方案和验收要求\n{receipt}\n新证据仍须保留")}),
    ];
    let reuse = PlanReviewReuse {
        prefix, full_evidence: receipt.clone(), compact_evidence: "output_id: receipt-1".into(),
    };
    let good = crate::llm::ModelConfig::from_db_state(&fixture.data.db, "mock").unwrap();
    let other = crate::llm::ModelConfig::from_db_state(&fixture.data.db, "other").unwrap();
    let mut changed = good.clone();
    changed.max_tokens = good.max_tokens + 8_192;
    let mut changed_scope = parent.clone();
    changed_scope.resource_scope.revision += 1;
    assert!(!reuse.prefix.for_plan(&changed_scope, &session, root));
    assert_eq!(reuse.member_with_reason(&session, root, &changed, "auto", &messages).unwrap_err(),
        "member_model_route_or_config_mismatch");
    assert!(reuse.for_member(&session, root, &other, "auto", &messages).is_none());
    assert_eq!(reuse.member_with_reason(&session, &root.join("missing"), &good, "auto", &messages).unwrap_err(),
        "member_workspace_or_grants_changed");

    let mut reviewer = SandwichContext::new("独立只读审查契约".into(), review_goal(&messages));
    reviewer.inherited_final_review_prefix = reuse.for_member(&session, root, &good, "auto", &messages).map(Arc::new);
    let active = reviewer.inherited_final_review_prefix.as_ref().unwrap();
    let backup = vec![json!({"role":"system","content":"独立契约"}),
        json!({"role":"user","content":format!("【任务目标】\n{}", reviewer.user_goal)})];
    let mut budget_fallback = backup.clone();
    assert!(!active.prepend(&good, "auto", &mut budget_fallback, &reviewer.user_goal, 1));
    assert_eq!(budget_fallback, backup);
    crate::agent::workspace_access::bind_conversation(&session, root, vec![
        crate::agent::workspace_access::ProjectDirectory {
            path: root.to_string_lossy().into_owned(),
            access: crate::agent::workspace_access::DirectoryAccess::ReadOnly,
        },
    ]);
    let mut scope_fallback = backup.clone();
    assert!(!active.prepend(&good, "auto", &mut scope_fallback, &reviewer.user_goal, 100_000));
    assert_eq!(scope_fallback, backup);
    crate::agent::workspace_access::revoke_session(&session);
    for model in ["mock", "other"] {
        call_llm(&reviewer, &app.state::<DbState>(), model.into(), "flash", None, 1,
            "plan-review", None, false, 0, "auto", false, &mut interrupt).await.unwrap();
    }
    let requests = fixture.requests.lock().unwrap();
    let prior = requests[0]["messages"].as_array().unwrap();
    let shared = requests[1]["messages"].as_array().unwrap();
    assert_eq!(&shared[..prior.len()], prior);
    let contract = shared[prior.len()]["content"].as_str().unwrap();
    assert!(contract.contains("进入独立方案审查") && contract.contains("独立只读审查契约"));
    let delta = shared[prior.len() + 1]["content"].as_str().unwrap();
    assert!(delta.contains("新方案和验收要求") && delta.contains("新证据仍须保留"));
    assert!(delta.contains("output_id: receipt-1") && !delta.contains(&receipt));
    let cold = requests[2]["messages"].as_array().unwrap();
    assert_eq!(cold[0]["content"], "独立只读审查契约");
    assert!(cold[1]["content"].as_str().unwrap().contains(&receipt));
}

#[tokio::test]
async fn ad_hoc_review_inherits_actual_dispatch_with_same_model_and_private_tmp() {
    use crate::agent::execution::runtime::ExecutionConfig;
    use crate::agent::task_context::review_goal;
    let dispatch = json!({"tool":"child_reviewer", "params":{
        "review_purpose":"ad_hoc", "question":"independently review the fixture"
    }}).to_string();
    let review = json!({"tool":"finish","params":{"summary":"reviewed"}}).to_string();
    let fixture = Fixture::new(vec![response(&dispatch, Some("stop")), response(&review, Some("stop"))]).await;
    {
        let conn = fixture.data.db.0.lock().unwrap();
        let capability = r#"{"mid_conversation_system":true}"#;
        conn.execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'", [capability]).unwrap();
        conn.execute("INSERT INTO models (id,platform_id,name,display_name,max_tokens,provider_capabilities,created_at) VALUES ('other','mock','different','other',8192,?1,'now')", [capability]).unwrap();
    }
    let app = tauri::test::mock_app();
    app.manage(fixture.data.db.clone());
    let session = uuid::Uuid::new_v4().to_string();
    let root = crate::agent::path_guard::get_session_tmp_dir(&session);
    std::fs::create_dir_all(&root).unwrap();
    let mut parent = SandwichContext::new("父执行要求".into(), "补审临时文件".into());
    let receipt = "旧回执中的真实文本";
    parent.turns_history.push(ChatMessage {
        role:"user".into(), content:json!(format!("【执行输出】\noutput_id: old\n{receipt}")),
    });
    let (_tx, mut interrupt) = watch::channel(0);
    let (inst, _, _, _, actual) = call_llm(
        &parent, &app.state::<DbState>(), "mock".into(), "flash", None, 1,
        &session, None, false, 0, "auto", false, &mut interrupt,
    ).await.unwrap();
    assert_eq!(inst.get_tool(), "child_reviewer");
    let prefix = actual.parent_request_prefix.expect("capture the actual ad hoc dispatch");
    let execution = ExecutionConfig::default();
    assert!(prefix.for_direct_review_dispatch(&parent, &session, &fixture.data.root, &execution, true).is_none());
    let mut restricted = execution.clone();
    restricted.allowed_tools = Some(vec![]);
    assert!(prefix.for_direct_review_dispatch(&parent, &session, &root, &restricted, true).is_none());
    assert!(prefix.clone().record_plan_scope(&parent, &session).for_plan(&parent, &session, &root));
    assert!(prefix.for_direct_review_dispatch(&parent, &session, &root, &execution, false).is_some());
    let reuse = prefix.for_direct_review_dispatch(&parent, &session, &root, &execution, true).unwrap();
    let messages = [
        json!({"role":"system","content":"补审自己的只读契约"}),
        json!({"role":"user","content":"本轮问题和完整独立材料"}),
    ];
    let good = crate::llm::ModelConfig::from_db_state(&fixture.data.db, "mock").unwrap();
    let other = crate::llm::ModelConfig::from_db_state(&fixture.data.db, "other").unwrap();
    assert!(reuse.for_member(&session, &root, &other, "auto", &messages).is_none());
    let mut changed = good.clone();
    changed.max_tokens += 8_192;
    assert!(reuse.for_member(&session, &root, &changed, "auto", &messages).is_none());
    let mut reviewer = SandwichContext::new("补审自己的只读契约".into(), review_goal(&messages));
    reviewer.inherited_final_review_prefix = reuse.for_member(&session, &root, &good, "auto", &messages).map(Arc::new);
    for model in ["mock", "other"] {
        call_llm(&reviewer, &app.state::<DbState>(), model.into(), "flash", None, 1,
            "ad-hoc-review", None, false, 0, "auto", false, &mut interrupt).await.unwrap();
    }
    let requests = fixture.requests.lock().unwrap();
    let prior = requests[0]["messages"].as_array().unwrap();
    let shared = requests[1]["messages"].as_array().unwrap();
    assert_eq!(&shared[..prior.len()], prior);
    let guard = shared[prior.len()]["content"].as_str().unwrap();
    assert!(guard.contains("独立临时补审") && guard.contains("不等同于正式方案批准"));
    assert!(guard.contains("补审自己的只读契约"));
    let cold = requests[2]["messages"].as_array().unwrap();
    assert_eq!(cold[0]["content"], "补审自己的只读契约");
    assert!(cold[1]["content"].as_str().unwrap().contains("完整独立材料"));
    assert!(!cold.iter().any(|msg| msg["content"].as_str().is_some_and(|v| v.contains(receipt))));
    std::fs::remove_dir(root).unwrap();
}


#[tokio::test]
async fn plan_and_finish_aliases_capture_the_actual_parent_request() {
    let proposal = json!({"tool":"submit_plan","command":{
        "plan_summary":"review the evidence","target_files":[]}});
    let independent = json!({"tool":"submit_plan","params":{
        "plan_summary":"standalone review","target_files":[],"inherit_parent_context":false}});
    let finish = json!({"tool":"prepare_finish","params":{"summary":"ready for review"}});
    assert!(serde_json::from_value::<AgentInstruction>(finish.clone()).unwrap().unwrap_standalone_tool_alias().is_some());
    let f = Fixture::new(vec![
        response(&proposal.to_string(), Some("stop")),
        response(&independent.to_string(), Some("stop")),
        response(&finish.to_string(), Some("stop")),
    ]).await;
    f.data.db.0.lock().unwrap().execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'",
        [r#"{"mid_conversation_system":true}"#]).unwrap();
    let (inst, _, _, _, req) = f.run().await.unwrap();
    assert!(inst.unwrap_standalone_tool_alias().unwrap().submit_plan.is_some());
    assert!(req.parent_request_prefix.is_some());
    let (_, _, _, _, req) = f.run().await.unwrap();
    assert!(req.parent_request_prefix.is_none());
    let (_, _, _, _, req) = f.run().await.unwrap();
    assert!(req.parent_request_prefix.is_some());
    let conn = f.data.db.0.lock().unwrap();
    let reasons = conn.prepare("SELECT reason FROM agent_review_prefix_diagnostics WHERE phase='capture' ORDER BY id")
        .unwrap().query_map([], |r| r.get::<_,String>(0)).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
    assert_eq!(reasons, ["parent_scope_not_eligible", "explicit_opt_out"]);
}

#[tokio::test]
async fn formal_plan_opt_out_records_only_the_reason_code() {
    let proposal = json!({"inherit_parent_context":false,
        "submit_plan":{"plan_summary":"private fixture marker", "target_files":[]}}).to_string();
    let fixture = Fixture::new(vec![response(&proposal, Some("stop"))]).await;
    fixture.data.db.0.lock().unwrap().execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'",
        [r#"{"mid_conversation_system":true}"#]).unwrap();
    let (_, _, _, _, request) = fixture.run().await.unwrap();
    assert!(request.parent_request_prefix.is_none());
    let row: (String, String) = fixture.data.db.0.lock().unwrap().query_row(
        "SELECT phase, reason FROM agent_review_prefix_diagnostics",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(row, ("capture".into(), "explicit_opt_out".into()));
}

#[tokio::test]
async fn model_opt_out_keeps_child_handoff_standalone() {
    let request = |setting: Option<bool>| {
        let mut action = json!({"tool":"child_reviewer", "params":{
            "question":"Review this standalone plan", "evidence_refs":["src/lib.rs:1-4"]
        }});
        if let Some(value) = setting {
            action["params"]["inherit_parent_context"] = json!(value);
        }
        response(&action.to_string(), Some("stop"))
    };
    let fixture = Fixture::new(vec![request(None), request(Some(false))]).await;
    {
        let conn = fixture.data.db.0.lock().unwrap();
        conn.execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'",
            [r#"{"mid_conversation_system":true}"#]).unwrap();
    }
    let (_, _, _, _, eligible) = fixture.run().await.unwrap();
    assert!(eligible.parent_request_prefix.is_some());
    let (_, _, _, _, independent) = fixture.run().await.unwrap();
    assert!(independent.parent_request_prefix.is_none());
}

#[tokio::test]
async fn ordinary_child_branches_from_the_actual_dispatch_and_keeps_full_fallback() {
    use crate::agent::{execution::runtime::ExecutionConfig, router::ModelRoutingConfig,
        task_context::{self, DelegatedContext}, triage::EntryTriage};

    let repeated = "已完成的观察：evidence.txt 存在，后续核对不得遗失这条历史。";
    let params = json!({
        "task":"只核对子目标", "context":"新增派发说明", "context_excerpts":repeated,
        "focus_paths":["evidence.txt"], "custom_inputs":{
            "required":"新交付要求", "hard_constraints":"仅工作区只读", "verified_facts":"新增证据：第七行"
        },
        "test_command":"printf verify",
        "execution":{"allowed_tools":["read_file"],"workflow":{"completion":"handoff"}},
    });
    let dispatch = json!({"tool":"child_task","params":params}).to_string();
    let triage = json!({"route":"direct","reason":"子任务目标明确"}).to_string();
    let fixture = Fixture::new(vec![
        response(&dispatch, Some("stop")),
        response(&triage, Some("stop")),
        response(&read("evidence.txt"), Some("stop")),
    ]).await;
    {
        let conn = fixture.data.db.0.lock().unwrap();
        let capability = r#"{"mid_conversation_system":true}"#;
        conn.execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'", [capability]).unwrap();
        conn.execute("INSERT INTO models (id,platform_id,name,display_name,max_tokens,provider_capabilities,created_at) VALUES ('other','mock','fixture','other',8192,?1,'now')", [capability]).unwrap();
    }
    let (_, _, _, _, request) = fixture.run().await.unwrap();
    let prefix = request.parent_request_prefix.unwrap();
    let parent = SandwichContext::new("fixture system".into(), "只读核对已有证据".into());
    assert!(prefix.contains_goal(&parent));
    let make_goal = |parent_goal: &str, inherited| task_context::ordinary(
        &params, "子任务独立角色契约", parent_goal, "", &fixture.data.root, "child", inherited,
    );
    let full_goal = make_goal(parent.effective_goal(), None);
    let compact_goal = make_goal("", Some(&prefix));
    let full_system = "fixture system\n本次子任务权限说明";
    let mut inherited = DelegatedContext::new(&parent, &prefix, &full_goal, compact_goal);
    inherited.compact_system(full_system, "本次子任务权限说明".into());
    let mut child = SandwichContext::new(full_system.into(), full_goal.clone());
    child.delegated_context = Some(Arc::new(inherited));

    let app = tauri::test::mock_app();
    app.manage(fixture.data.db.clone());
    let (_sender, mut interrupt) = watch::channel(0);
    let session = format!("test-child-branch-{}", uuid::Uuid::new_v4());
    let execution = ExecutionConfig::parse(&params, "task").unwrap();
    let stages = execution.stages.for_child(true, None);
    let triage_material = task_context::ordinary_triage(
        &params, &fixture.data.root, "- /extra [只读]", &execution, &stages,
    ).unwrap();
    let verdict = crate::agent::triage::run_triage(
        app.handle(), &fixture.data.db, &ModelRoutingConfig { pro: "mock".into(), ..Default::default() },
        EntryTriage::Delegation(&triage_material), &[], "", &session, "child", interrupt.clone(),
    ).await;
    assert_eq!(verdict.route, "direct");
    for model in ["mock", "other", "mock"] {
        call_llm(&child, &app.state::<DbState>(), model.into(), "flash", None, 1,
            &session, None, false, 0, "auto", false, &mut interrupt).await.unwrap();
        if model == "other" {
            use crate::agent::context::resource_scope::{ResourceScopeRole, ResourceScopeSource};
            child.resource_scope.bind_filesystem(
                ResourceScopeRole::Primary, "/different-child-root", ResourceScopeSource::SessionSelected,
            );
        }
    }

    let requests = fixture.requests.lock().unwrap();
    let actual_parent = requests[0]["messages"].as_array().unwrap();
    let triage = requests[1]["messages"].as_array().unwrap();
    assert_eq!(triage.len(), 2);
    assert!(triage[0]["content"].as_str().unwrap().starts_with("你是普通子任务的入口分流器"));
    let routing = triage[1]["content"].as_str().unwrap();
    for needed in ["只核对子目标", "新增派发说明", "仅工作区只读", "read_file", "/extra [只读]", "已登记明确验证命令"] {
        assert!(routing.contains(needed));
    }
    for evidence in [repeated, parent.effective_goal(), "新增证据：第七行", "子任务独立角色契约", "printf verify", "新交付要求"] {
        assert!(!routing.contains(evidence));
    }
    let messages = requests[2]["messages"].as_array().unwrap();
    assert_eq!(&messages[..actual_parent.len()], actual_parent);
    let child_system = messages[actual_parent.len()]["content"].as_str().unwrap();
    assert!(child_system.starts_with("【进入独立子任务】"));
    let goal = messages[actual_parent.len() + 1]["content"].as_str().unwrap();
    for needed in ["只核对子目标", "新增证据：第七行", "子任务独立角色契约", "printf verify", "新交付要求"] {
        assert!(goal.contains(needed));
    }
    assert!(!goal.contains(repeated));
    assert!(!goal.contains(parent.effective_goal()));
    assert!(child_system.ends_with("本次子任务权限说明") && !child_system.contains("fixture system"));
    assert!(!messages[actual_parent.len()..].iter().any(|message| message["content"].as_str()
        .is_some_and(|content| content.starts_with("【宿主当前日期】"))));
    assert_eq!(messages.last().unwrap()["content"], "【本轮最终输出】仅按当前子任务和权限输出一个合法的指令 JSON 对象。");
    for request in &requests[3..5] {
        assert_eq!(request["messages"][0]["content"], full_system);
        assert_eq!(request["messages"][1]["content"], format!("【任务目标】\n{full_goal}"));
        assert_eq!(request["messages"].as_array().unwrap().last().unwrap()["content"], crate::agent::utils::llm_client::FINAL_JSON_OUTPUT_ANCHOR);
    }
    let _ = std::fs::remove_file(format!("agent_logs/{session}__triage.jsonl"));
}

#[tokio::test]
async fn current_model_reports_the_request_name_after_the_registry_changes() {
    let instruction = json!({"tool":"current_model","params":{}}).to_string();
    let fixture = Fixture::new(vec![response(&instruction, Some("stop"))]).await;
    let (instruction, _, _, _, request) = fixture.run().await.unwrap();
    let model_name = request.model_name;
    assert_eq!(instruction.get_tool(), "current_model");
    assert_eq!(fixture.requests.lock().unwrap()[0]["model"], model_name);
    fixture.data.db.0.lock().unwrap().execute(
        "UPDATE models SET name='renamed-after-request' WHERE id='mock'", [],
    ).unwrap();
    let mut context = SandwichContext::new("system".into(), "goal".into());
    context.last_execution_model = Some("mock".into());
    context.last_execution_model_name = Some(model_name.clone());
    let checkpoint = crate::agent::checkpoint::AgentCheckpoint::new("model-query".into(), &context);
    let mut restored = SandwichContext::new("system".into(), "goal".into());
    checkpoint.data.restore_into(&mut restored);
    let result = crate::agent::loop_runner::current_model_result(&restored);
    assert!(result.success);
    assert_eq!(serde_json::from_str::<Value>(&result.stdout).unwrap(),
        json!({"model_id":"mock","model_name":model_name}));
    let mut old = serde_json::to_value(&checkpoint.data).unwrap();
    old.as_object_mut().unwrap().remove("last_execution_model_name");
    let old_checkpoint: crate::agent::checkpoint::DurableAgentContext = serde_json::from_value(old).unwrap();
    old_checkpoint.restore_into(&mut restored);
    assert_eq!(serde_json::from_str::<Value>(&crate::agent::loop_runner::current_model_result(&restored).stdout).unwrap(),
        json!({"model_id":"mock","model_name":null}));
}

#[tokio::test]
async fn context_usage_reports_the_last_completed_request_with_its_source() {
    let instruction = json!({"tool":"context_usage","params":{}}).to_string();
    for (source, partial_usage) in [("provider", false), ("estimated", false), ("estimated", true)] {
        let mut reply = response(&instruction, Some("stop"));
        if partial_usage {
            reply["usage"].as_object_mut().unwrap().remove("prompt_tokens");
        } else if source == "estimated" {
            reply.as_object_mut().unwrap().remove("usage");
        }
        let fixture = Fixture::new(vec![reply]).await;
        let (instruction, usage, _, _, request) = fixture.run().await.unwrap();
        let mut context = SandwichContext::new("system".into(), "goal".into());
        context.last_request_usage = Some(request.usage);
        let checkpoint = crate::agent::checkpoint::AgentCheckpoint::new("usage-query".into(), &context);
        let saved = serde_json::to_value(&checkpoint.data).unwrap();
        let old: crate::agent::checkpoint::DurableAgentContext = serde_json::from_value(saved.clone()).unwrap();
        let mut restored = SandwichContext::new("system".into(), "goal".into());
        old.restore_into(&mut restored);
        let result = crate::agent::loop_runner::request_metadata_result(&instruction.get_tool(), &restored).unwrap();
        assert!(result.success);
        let mut receipt: Value = serde_json::from_str(&result.stdout).unwrap();
        let actual_percent = receipt.as_object_mut().unwrap().remove("usage_percent").unwrap();
        assert!((actual_percent.as_f64().unwrap() - usage.usage_percent).abs() < 1e-9);
        assert_eq!(receipt, json!({
            "prompt_tokens": usage.prompt_tokens,
            "completion_tokens": usage.completion_tokens,
            "context_window": usage.context_window,
            "usage_source": source,
        }));
        if source == "provider" {
            assert_eq!((usage.prompt_tokens, usage.completion_tokens), (100, 10));
        } else {
            assert!(usage.prompt_tokens > 0 && usage.completion_tokens > 0);
        }
        let mut old = saved;
        old.as_object_mut().unwrap().remove("last_request_usage");
        let old: crate::agent::checkpoint::DurableAgentContext = serde_json::from_value(old).unwrap();
        old.restore_into(&mut restored);
        assert_eq!(crate::agent::loop_runner::request_metadata_result("context_usage", &restored).unwrap().stdout, "null");
    }
}

#[tokio::test]
async fn human_reply_decision_uses_the_normal_model_request_and_actual_host_application() {
    use crate::agent::checkpoint::AgentCheckpoint;
    let mut context = SandwichContext::new("fixture system".into(), "理解用户回复并继续任务".into());
    let mut cp = AgentCheckpoint::new("reply-model".into(), &context);
    cp.block_git_destructive("git checkout -- config/");
    cp.git_destructive_scopes.insert("git checkout -- config/".into(), "host-scope".into());
    cp.git_destructive_mark_asked("是否执行 `git checkout -- config/`？");
    cp.register_human_reply("是否执行 git checkout -- config/？", "不可以，先解释用途", false);
    context.plan_gate = Some(cp.plan_gate_projection());
    let id = cp.pending_human_reply.as_ref().unwrap().reply_id.clone();
    let answer = json!({"human_reply_decision":{"reply_id":id,"git_decisions":[{"command":"git checkout -- config/","approved":false}],"plan_approved":null,"reason":"用户拒绝操作并要求解释"},"tool":"local_file","params":{"action":"read","path":"evidence.txt"}}).to_string();
    let f = Fixture::new(vec![response(&answer, Some("stop"))]).await;
    let app = tauri::test::mock_app();
    app.manage(f.data.db.clone());
    let (_sender, mut interrupt) = watch::channel(0);
    let (inst, _, _, _, _) = call_llm(&context, &app.state::<DbState>(), "mock".into(), "flash", None, 1, "reply-model", None, false, 0, "auto", false, &mut interrupt).await.unwrap();
    cp.apply_human_reply_decision(&f.data.db, &mut context, inst.human_reply_decision.as_ref().unwrap()).unwrap();
    assert!(cp.git_destructive_approved_scopes.is_empty());
    let result = run_agent_step(&f.data.db, "reply-model", &inst, &PluginRegistry::new(), Some(&f.data.root));
    assert!(result.success && result.stdout.contains("existing evidence"));
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "沿用正常规划调用，不额外增加审批模型请求");
    assert!(requests[0]["messages"].to_string().contains("不可以，先解释用途"));
    assert!(requests[0]["messages"].to_string().contains(&id));
}

#[tokio::test]
async fn missing_tool_repair_keeps_the_original_multiline_shell_parameters() {
    let original = json!({
        "description": "写入场景文件第一段",
        "plan_title": "制作动画短片",
        "params": {
            "command": "cat > scene.js <<'JS'\nconst title = \"第一幕\";\nJS\n",
            "cwd": ".",
        },
    });
    let mut corrected = original.clone();
    corrected["tool"] = json!("local_shell");
    let f = Fixture::new(vec![
        response(&original.to_string(), Some("stop")),
        response(&original.to_string(), Some("stop")),
        response(&corrected.to_string(), Some("stop")),
    ])
    .await;

    let (instruction, _, _, _, _) = f.run().await.unwrap();
    assert_eq!(instruction.get_tool(), "local_shell");
    assert_eq!(instruction.params.as_ref(), original.get("params"));

    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for request in &requests[1..] {
        let messages = request["messages"].as_array().unwrap();
        let candidate = &messages[messages.len() - 2];
        assert_eq!(candidate["role"], "assistant");
        assert_eq!(serde_json::from_str::<Value>(candidate["content"].as_str().unwrap()).unwrap(), original);
        let feedback = messages.last().unwrap()["content"].as_str().unwrap();
        assert!(feedback.contains("只补齐顶层 tool"));
        assert!(feedback.contains("原样保留 params 和其余字段的值"));
        assert!(feedback.contains("仅返回") && feedback.contains("新的完整指令"));
        assert!(!feedback.contains("local_shell"), "工具名由模型明确选择");
    }
}

#[tokio::test]
async fn bare_tool_repair_is_bound_to_one_complete_candidate() {
    let first = json!({"description":"查询状态","plan_title":"测试","params":{"command":"echo '引用'\npwd","cwd":".","background":true}});
    let f = Fixture::new(vec![response(&first.to_string(), Some("stop")), response(r#"{"tool":"local_shell"}"#, Some("stop"))]).await;
    let (inst, _, _, _, _) = f.run().await.unwrap();
    assert_eq!(inst.get_tool(), "local_shell");
    assert_eq!(inst.get_params(), first["params"]);
    assert_eq!(inst.description, "查询状态");
    assert_eq!(f.requests.lock().unwrap().len(), 2);

    // A complete replacement must never inherit the previous script or flags.
    let f = Fixture::new(vec![
        response(&first.to_string(), Some("stop")),
        response(r#"{"tool":"local_shell","params":{"command":"pwd"}}"#, Some("stop")),
    ]).await;
    let (inst, _, _, _, _) = f.run().await.unwrap();
    assert_eq!(inst.get_params(), json!({"command":"pwd"}));

    let read = json!({"params":{"output_id":"oid","branch_id":"state"}});
    let f = Fixture::new(vec![response(&read.to_string(), Some("stop"))]).await;
    let (inst, _, _, _, _) = f.run().await.unwrap();
    assert_eq!(inst.get_tool(), "get_step_output");
    assert_eq!(inst.get_params(), read["params"]);
    assert_eq!(f.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn repeated_missing_tool_stops_after_the_third_attempt() {
    let f = Fixture::new(vec![response(
        r#"{"params":{"command":"printf ready","cwd":"."}}"#,
        Some("stop"),
    )])
    .await;
    let error = f.run().await.unwrap_err();
    assert!(error.instruction_recovery_exhausted());
    assert_eq!(f.requests.lock().unwrap().len(), 3);
    let reasons: Vec<_> = error.message().lines().collect();
    assert_eq!(reasons.len(), 3);
    assert!(reasons.iter().all(|reason| reason.contains("已收到顶层 params 对象，缺少可执行入口")));
}

#[tokio::test]
async fn generation_exhaustion_does_not_restart_the_inner_budget() {
    for responses in [
        vec![response(&read("evidence.txt"), Some("length")), reasoning_only()],
        vec![reasoning_only()],
        vec![response("{", Some("stop"))],
        vec![response("{", Some("stop")), response("", Some("content_filter"))],
        vec![response("", Some("length"))],
        vec![
            response(r#"{"params":{"command":"printf ready","cwd":"."}}"#, Some("stop")),
            response("", Some("length")),
        ],
        vec![response("{", Some("stop")), json!({
            "choices":[{"delta":{"reasoning_content":"truncated reasoning"},"finish_reason":"length"}]
        })],
    ] {
        let f = Fixture::new(responses).await;
        let error = f.run().await.err().expect("不完整响应不得成为指令");
        assert!(
            error.instruction_recovery_exhausted(),
            "外层需要明确收到内层恢复已耗尽的事实：{error}"
        );
        assert_eq!(
            f.requests.lock().unwrap().len(),
            2,
            "内层初试和补正用完后，外层不得重新开启同一恢复预算"
        );
        let conn = f.data.db.0.lock().unwrap();
        let calls: Vec<(i64, String)> = conn
            .prepare("SELECT request_try,outcome FROM agent_llm_calls ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls.iter().map(|r| r.0).collect::<Vec<_>>(), vec![1, 2]);
        assert!(calls.iter().all(|r| r.1 != "instruction_ready"));
        assert!(error.message().contains("第 1 次："));
        assert!(error.message().contains("第 2 次："));
    }
}

#[tokio::test]
async fn web_model_template_survives_agent_history_without_an_image_placeholder_on_the_wire() {
    // The model metadata contained a Jinja chat template in a JSON string.
    // The latest observation and the retained text can both contain it.
    let text = json!({"chat_template":r#"{%- set IMG = "<｜deepseek_image｜>" -%}"#}).to_string();
    let f = Fixture::with_responder(|_, body| {
        if body["messages"].to_string().contains("<｜deepseek_image｜>") {
            return json!({"error":{"code":400,"type":"invalid_request_error",
                "message":"unsupported multimodal content: image placeholder token in message text"}});
        }
        response(&read("evidence.txt"), Some("stop"))
    }).await;
    let app = tauri::test::mock_app();
    app.manage(f.data.db.clone());
    let mut context = SandwichContext::new("fixture system".into(), "核对更新记录".into());
    context.turns_history.push(ChatMessage {
        role: "user".into(),
        content: json!(text),
    });
    context.current_observation = text.clone();
    let (_sender, mut interrupt) = watch::channel(0);
    let session = uuid::Uuid::new_v4().to_string();
    let result = call_llm(
        &context,
        &app.state::<DbState>(),
        "mock".into(),
        "flash",
        None,
        5,
        &session,
        None,
        false,
        0,
        "auto",
        false,
        &mut interrupt,
    )
    .await
    .unwrap();
    assert_eq!(result.0.get_tool(), "local_file");
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let wire = &requests[0]["messages"];
    assert!(wire.to_string().contains("chat_template"));
    assert!(!wire.to_string().contains("<｜deepseek_image｜>"));
    assert!(wire.as_array().unwrap().iter().any(|m| m["content"]
        .as_str()
        .is_some_and(|s| s.contains(r"<\uFF5Cdeepseek_image\uFF5C>"))));
    assert_eq!(context.current_observation, text);
    assert_eq!(context.turns_history[0].content, json!(text));
}

#[tokio::test]
async fn explicit_image_placeholder_400_is_not_a_transient_planning_error() {
    let f = Fixture::new(vec![
        json!({"error":{"code":400,"type":"invalid_request_error",
        "message":"unsupported multimodal content: image placeholder token in message text"}}),
    ])
    .await;
    let error = f.run().await.expect_err("the upstream rejected this input");
    assert!(error.stops_planning_retries(), "{error}");
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    assert!(!crate::llm::is_unprocessable_request(
        "API 错误 500 Internal Server Error"
    ));
}

#[tokio::test]
async fn proxy_422_in_successful_sse_is_not_an_empty_instruction() {
    // A streaming proxy has already sent HTTP 200 when the upstream rejects the body.
    let f = Fixture::new(vec![
        json!({"fixture_events":[
            {"choices":[{"delta":{"role":"assistant"},"finish_reason":null}]},
            {"error":{"type":"upstream_error","message":r#"/backend-api/f/conversation failed: HTTP 422: {"detail":"Invalid conversation body"}"#}},
            {"choices":[],"usage":{"prompt_tokens":13528,"completion_tokens":0}}
        ]}),
        response(&read("evidence.txt"), Some("stop")),
    ]).await;
    let error = f.run().await.expect_err("an explicit upstream rejection must stop this request");
    assert!(error.message().contains("422") && error.message().contains("Invalid conversation body"), "{error}");
    assert!(error.stops_planning_retries());
    assert!(!error.instruction_recovery_exhausted());
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    let outcome: String = f.data.db.0.lock().unwrap().query_row(
        "SELECT group_concat(outcome) FROM agent_llm_calls", [], |r| r.get(0),
    ).unwrap();
    assert_eq!(outcome, "request_error");
}

#[tokio::test]
async fn partial_instruction_before_a_stream_error_is_not_dispatched() {
    let f = Fixture::new(vec![json!({"fixture_events":[
        {"choices":[{"delta":{"content":read("evidence.txt")}}]},
        {"error":{"code":"422","message":"fixture refused the request"}},
        {"choices":[{"delta":{},"finish_reason":"stop"}]}
    ]})]).await;
    let error = f.run().await.expect_err("even a complete-looking instruction is invalid on stream failure");
    assert!(error.stops_planning_retries() && error.message().contains("请求预览"));
    assert!(!error.message().contains("fixture"), "do not echo a configured key");
    assert_eq!(f.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn empty_responses_retry_the_same_request_and_dispatch_on_the_fifth_attempt() {
    let mut responses = vec![response("", Some("stop")); 4];
    responses.push(response(&read("evidence.txt"), Some("stop")));
    let f = Fixture::new(responses).await;
    let (instruction, _, _, _, _) = f.run().await.unwrap();
    let result = run_agent_step(
        &f.data.db, "fixture", &instruction, &PluginRegistry::new(), Some(&f.data.root),
    );
    assert!(result.success && result.stdout.contains("existing evidence"));

    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(requests.iter().all(|request| request == &requests[0]));
}

#[tokio::test]
async fn five_empty_responses_exhaust_the_budget_without_executing() {
    let f = Fixture::new(vec![response("", None)]).await;
    let error = f.run().await.unwrap_err();
    assert!(error.instruction_recovery_exhausted());
    assert!(error.to_string().contains("5 次尝试"));
    assert_eq!(f.requests.lock().unwrap().len(), 5);
    assert_eq!(error.message().lines().count(), 5);
    for (index, line) in error.message().lines().enumerate() {
        assert!(line.starts_with(&format!("第 {} 次：", index + 1)));
        assert!(line.contains("收到 0 字符思考文本"));
    }
}

#[tokio::test]
async fn interrupt_during_empty_response_backoff_prevents_the_next_request() {
    let f = Fixture::new(vec![response("", Some("stop"))]).await;
    let (sender, mut interrupt) = watch::channel(0);
    let stop = async {
        loop {
            let recorded = f.data.db.0.lock().unwrap().query_row(
                "SELECT EXISTS (SELECT 1 FROM agent_llm_calls WHERE outcome = 'output_incomplete')",
                [], |row| row.get::<_, bool>(0),
            ).unwrap();
            if recorded {
                sender.send_modify(|generation| *generation += 1);
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(f.run_with_interrupt(&mut interrupt), stop)
    }).await.unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.message(), crate::llm::STREAM_INTERRUPTED_ERROR);
    assert!(!error.instruction_recovery_exhausted());
    assert_eq!(f.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reasoning_only_correction_regenerates_once_from_original_context() {
    let invalid = r#"{"plan_title":"invalid-candidate-marker"}"#;
    let f = Fixture::new(vec![
        response(invalid, None),
        reasoning_only(),
        response(&read("evidence.txt"), Some("stop")),
    ])
    .await;

    let (instruction, _, _, calibration, _) = f.run().await.unwrap();
    assert!(calibration.is_none());
    let result = run_agent_step(
        &f.data.db,
        "fixture",
        &instruction,
        &PluginRegistry::new(),
        Some(&f.data.root),
    );
    assert!(result.success && result.stdout.contains("existing evidence"));

    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[1]["messages"].to_string().contains("invalid-candidate-marker"));
    let first = requests[0]["messages"].as_array().unwrap();
    let third = requests[2]["messages"].as_array().unwrap();
    assert_eq!(&first[..first.len() - 1], &third[..third.len() - 1]);
    assert!(third.last().unwrap()["content"].as_str().unwrap().contains("只提交下一项必要操作"));
    assert!(!requests[2]["messages"].to_string().contains("fixture reasoning"));
    assert_eq!(requests[2]["model"], requests[0]["model"]);
    assert_eq!(requests[2]["max_tokens"], requests[0]["max_tokens"]);
}

#[tokio::test]
async fn failed_clean_regeneration_stops_and_reports_all_three_attempts() {
    let f = Fixture::new(vec![
        response(r#"{"plan_title":"no tool"}"#, None),
        reasoning_only(),
        response("", Some("length")),
    ])
    .await;

    let error = f.run().await.unwrap_err();
    assert!(error.instruction_recovery_exhausted());
    assert_eq!(f.requests.lock().unwrap().len(), 3);
    let reasons: Vec<_> = error.message().lines().collect();
    assert_eq!(reasons.len(), 3);
    assert!(reasons[0].starts_with("第 1 次：") && reasons[0].contains("缺少可执行入口"));
    assert!(reasons[1].starts_with("第 2 次：") && reasons[1].contains("正式回复为空"));
    assert!(reasons[2].starts_with("第 3 次：") && reasons[2].contains("finish_reason=length"));
    assert!(error.to_string().contains("3 次尝试"));
}

#[tokio::test]
async fn generation_correction_preserves_history_and_dispatches_the_complete_instruction() {
    let f = Fixture::new(vec![
        response("", Some("stop")),
        response("{", Some("stop")),
        response(&read("evidence.txt"), Some("stop")),
    ])
    .await;
    let (instruction, _, _, _, _) = f.run().await.unwrap();
    let result = run_agent_step(
        &f.data.db,
        "fixture",
        &instruction,
        &PluginRegistry::new(),
        Some(&f.data.root),
    );
    assert!(result.success, "{}", result.stderr);
    assert!(result.stdout.contains("existing evidence"));
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0], requests[1], "空回包沿用同一请求");
    for request in requests.iter() {
        assert_eq!(request["max_tokens"], 8192);
        assert!(request["messages"].to_string().contains("已完成的观察"));
    }
    assert!(requests[2]["messages"]
        .to_string()
        .contains("未通过协议校验"));
}

#[tokio::test]
async fn interrupt_remains_distinct_from_exhausted_generation_and_is_not_retried() {
    let f = Fixture::new(vec![json!({"fixture_delay":true})]).await;
    let (sender, mut interrupt) = watch::channel(0);
    let stop = async {
        while f.requests.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        sender.send_modify(|generation| *generation += 1);
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(f.run_with_interrupt(&mut interrupt), stop)
    })
    .await
    .unwrap();
    let error = result.err().unwrap();
    assert_eq!(error.message(), crate::llm::STREAM_INTERRUPTED_ERROR);
    assert!(!error.instruction_recovery_exhausted());
    assert_eq!(f.requests.lock().unwrap().len(), 1);
}

// The registry also discovers YAML plugins absent from a fresh database.
// Override those names in the temporary fixture before launching a desktop run.
#[cfg(target_os = "linux")]
fn disable_fixture_plugins(db: &DbState) {
    let plugins = crate::commands::load_managed_mcp_plugins(db).unwrap();
    let conn = db.writer().unwrap();
    for plugin in plugins {
        conn.execute(
            "INSERT INTO mcp_plugins(id,name,command,enabled,created_at) VALUES(?1,?2,'',0,'now')
             ON CONFLICT(name) DO UPDATE SET enabled=0",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), plugin.config.name],
        ).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_direct_plan_batch_inherits_only_for_the_selected_member() {
    use crate::agent::{checkpoint::{AgentCheckpoint, PlanExecutionMode},
        context::resource_scope::{ResourceScopeContract, ResourceScopeSource},
        mcp::PluginRegistry, router::ModelRoutingConfig, run_state::AgentRunMachine, workspace_access};

    tauri::async_runtime::block_on(async {
        let action = json!({"tool":"child_reviewer",
            "stage_review_inherit_parent_context":false,
            "dispatches":[
                {"role":"review_0","question":"Review fixture A", "evidence_excerpt":"Synthetic A", "inherit_parent_context":true},
                {"role":"review_1","question":"Review fixture B", "evidence_excerpt":"Synthetic B", "inherit_parent_context":false}
            ]});
        let finish = json!({"tool":"finish","params":{"summary":"mock review","decision":"approved",
            "findings":[],"confidence":"supported","evidence_refs":[],"missing_evidence":[],"root_cause_verdict":"na"}});
        let f = Fixture::new(vec![response(&action.to_string(), Some("stop")), response(&finish.to_string(), Some("stop"))]).await;
        f.data.db.0.lock().unwrap().execute("UPDATE models SET provider_capabilities=?1 WHERE id='mock'",
            [r#"{"mid_conversation_system":true}"#]).unwrap();
        disable_fixture_plugins(&f.data.db);
        crate::agent::review_team::tests::seed_cards(&f.data.db, 2);
        let app: tauri::App = tauri::Builder::default().any_thread()
            .manage(f.data.db.clone())
            .manage(Arc::new(tokio::sync::Mutex::new(PluginRegistry::new())))
            .build(tauri::test::mock_context(tauri::test::noop_assets())).unwrap();
        let handle=app.handle().clone();
        let session = uuid::Uuid::new_v4().to_string();
        let run = uuid::Uuid::new_v4().to_string();
        let root = &f.data.root;
        let mut context = SandwichContext::new("parent rules".into(), "check fake evidence".into());
        context.resource_scope = ResourceScopeContract::bind_primary_filesystem(
            &root.to_string_lossy(), ResourceScopeSource::SessionSelected);
        workspace_access::bind_conversation(&session, root, vec![]);
        let canary = "synthetic parent history only";
        context.turns_history.push(ChatMessage { role: "user".into(), content: json!(canary) });
        let (stop, mut interrupts) = watch::channel(0);
        let (_human, mut controls) = tokio::sync::mpsc::channel(2);
        let state = handle.state::<DbState>();
        let registry = handle.state::<Arc<tokio::sync::Mutex<PluginRegistry>>>();
        let (inst, _, _, _, request) = call_llm(&context, &state, "mock".into(), "flash",
            None, 4, &session, Some(&run), false, 0, "high", false, &mut interrupts).await.unwrap();
        context.last_execution_model = Some("mock".into());
        context.last_parent_request_prefix = Some(Arc::new(request.parent_request_prefix.expect("actual parent prefix")));
        let mut cp = AgentCheckpoint::new(session.clone(), &context);
        cp.set_execution_mode(PlanExecutionMode::CrossReview);
        let mut routing = ModelRoutingConfig::default();
        crate::agent::execution::runtime::bind_primary_model(&mut routing, "mock");
        routing.pro_reasoning_effort="high".into();
        routing.flash_reasoning_effort="high".into();
        let mut machine = AgentRunMachine::new();
        let result = crate::agent::loop_runner::run_tool_phase(
            &handle, &state, &registry, &routing, &run, root, &session, 4, &inst,
            &mut context, &mut cp, &mut machine, &mut controls, &mut interrupts,
        ).await.unwrap();
        assert!(result.success, "{}", result.stderr);
        let records: Vec<(String, bool)> = {
            let conn = state.0.lock().unwrap();
            let mut stmt = conn.prepare("SELECT id, execution_checkpoint_json FROM agent_child_runs WHERE parent_run_id=?1 AND purpose='plan_review'").unwrap();
            stmt.query_map([&run], |row| {
                let id: String = row.get(0)?;
                let raw: String = row.get(1)?;
                let checkpoint: Value = serde_json::from_str(&raw).unwrap();
                let state=&checkpoint["state"];
                assert!(state["dispatch_input"]["params"].get("plan_review").is_none());
                assert!(state["main_review"].get("can_finalize").is_none() || state["main_review"]["can_finalize"].is_null());
                let opt = state["dispatch_input"]["params"]["inherit_parent_context"].as_bool().unwrap();
                Ok((id, opt))
            }).unwrap().collect::<Result<_,_>>().unwrap()
        };
        assert_eq!(records.len(), 2);
        for (id, should_inherit) in &records {
            let program = crate::agent::child_reviewer::main_executor::load(&f.data.db, id).unwrap().unwrap();
            assert_eq!(program.parent_prefix.is_some(), *should_inherit);
        }
        for _ in 0..200 {
            if f.requests.lock().unwrap().len() >= 3 { break; }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        {
            let requests = f.requests.lock().unwrap();
            let parent = requests[0]["messages"].as_array().unwrap();
            assert!(requests.len() >= 3, "both reviewers must actually send a request");
            let first_two = &requests[1..3];
            assert_eq!(first_two.iter().filter(|req| req["messages"].as_array().unwrap().starts_with(parent)).count(), 1);
            assert_eq!(first_two.iter().filter(|req| req["messages"].as_array().unwrap().iter().any(|m|m["content"].as_str().is_some_and(|s|s.contains(canary)))).count(),1);
        }
        let _ = stop.send(1);
        workspace_access::revoke_session(&session);
    });
}

#[tokio::test]
async fn reviewer_receives_executor_pixels_in_first_http_request_only() {
    let verdict = json!({"tool":"finish","params":{"summary":"inspection"}}).to_string();
    let fixture = Fixture::new(vec![
        response(&verdict, Some("stop")),
        response(&verdict, Some("stop")),
    ])
    .await;
    let app = tauri::test::mock_app();
    app.manage(fixture.data.db.clone());
    let (_tx, mut rx) = watch::channel(0u64);
    let routing = crate::agent::router::ModelRoutingConfig {
        vision: "mock".into(),
        ..Default::default()
    };
    let mut parent = SandwichContext::new("parent".into(), "page".into());
    let data="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    parent
        .pending_view_images
        .push(("chart".into(), data.into()));
    parent.remember_review_images(88);
    parent.pending_view_images.clear();
    let mut reviewer = SandwichContext::new("independent".into(), "check visible controls".into());
    parent
        .review_delivery(&routing, "mock")
        .unwrap()
        .inject(&mut reviewer);
    let session = format!("visual-review-{}", uuid::Uuid::new_v4());
    for step in 0..2 {
        call_llm(
            &reviewer,
            &app.state::<DbState>(),
            "mock".into(),
            "vision",
            None,
            step,
            &session,
            None,
            true,
            0,
            "auto",
            false,
            &mut rx,
        )
        .await
        .unwrap();
        reviewer.pending_view_images.clear();
    }
    let log_path = std::path::PathBuf::from("agent_logs").join(format!("{session}.jsonl"));
    let logged = std::fs::read_to_string(&log_path).unwrap();
    std::fs::remove_file(log_path).unwrap();
    assert!(logged.contains("审查附图已省略") && !logged.contains(data));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["content"][1]["image_url"]["url"] == data));
    assert!(requests[0]["messages"].to_string().contains("step=88"));
    assert!(!requests[1].to_string().contains(data));
}

#[tokio::test]
async fn truncated_candidate_is_not_sent_on_the_next_http_request() {
    let f = Fixture::new(vec![
        response(&"unfinished-command".repeat(500), Some("length")),
        response(&read("evidence.txt"), Some("stop")),
    ]).await;
    f.run().await.unwrap();
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let original = requests[0]["messages"].as_array().unwrap();
    let repaired = requests[1]["messages"].as_array().unwrap();
    assert!(repaired.starts_with(original));
    assert!(!requests[1].to_string().contains("unfinished-command"));
    assert!(requests[1].to_string().contains("output_incomplete"));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_history_rechecks_and_memory_requests_reach_next_decisions() {
    use crate::agent::{main_loop, router::ModelRoutingConfig, stage_settings::StageSettings};
    tauri::async_runtime::block_on(async {
        let probe = json!({"tool":"local_file","params":{"action":"read","path":"evidence.txt"}});
        let search =
            json!({"tool":"search","params":{"query":"existing evidence","kinds":["history"]}});
        let mut ask = search.clone();
        ask["memories_update"] = json!([{"key":"版本","value":"KM335fixture"}]);
        ask["require_memory"] = json!(true);
        let mut clear = probe.clone();
        clear["clear_history"] = json!(true);
        let outputs = [
            json!({"route":"direct","reason":"只读核对"}),
            ask,
            probe.clone(),
            search.clone(),
            search,
            clear,
            probe,
            json!({"tool":"task_store","params":{"action":"sessions","query":"historic-probe"}}),
            json!({"tool":"task_store","params":{"action":"sessions","session_id":"remote-discussion"}}),
            json!({"tool":"task_store","params":{"action":"sessions","session_id":"remote-discussion","message_id":"old-message"}}),
            json!({"tool":"finish","params":{"summary":"已核对"}}),
        ];
        let fixture = Fixture::new(
            outputs
                .iter()
                .map(|v| response(&v.to_string(), Some("stop")))
                .collect(),
        )
        .await;
        disable_fixture_plugins(&fixture.data.db);
        {
            let conn = fixture.data.db.writer().unwrap();
            conn.execute("INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
                VALUES('remote-discussion','historic-probe','mock','1','1')", []).unwrap();
            conn.execute("INSERT INTO chat_messages(id,session_id,role,content,created_at)
                VALUES('old-message','remote-discussion','user',?1,'1')",
                [format!("preview-only-989 {} original-only-728", "内容".repeat(250))]).unwrap();
        }
        let workspace = fixture.data.root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("evidence.txt"), "existing evidence").unwrap();
        let app: tauri::App = tauri::Builder::default()
            .any_thread()
            .manage(fixture.data.db.clone())
            .manage(Arc::new(tokio::sync::Mutex::new(PluginRegistry::new())))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let mut routing = ModelRoutingConfig::default();
        crate::agent::execution::runtime::bind_primary_model(&mut routing, "mock");
        routing.state_card_level = "minimal".into();
        routing.stages = StageSettings {
            plan: Some(false),
            plan_review: Some(false),
            stage_review: Some(false),
            final_review: Some(false),
        };
        let session = uuid::Uuid::new_v4().to_string();
        let run = main_loop::run_agent_main_loop_in_workspace(
            app.handle().clone(),
            app.state(),
            app.state(),
            routing,
            "核对 evidence.txt".into(),
            true,
            Some(session),
            Some(false),
            Some(0),
            None,
            Some(workspace),
            None,
            Some("auto".into()),
            Some(main_loop::AgentRunBudget {
                max_steps: Some(12),
                ..Default::default()
            }),
            None,
            None,
        );
        tokio::time::timeout(std::time::Duration::from_secs(25), Box::pin(run))
            .await
            .unwrap()
            .unwrap();
        let requests = fixture.requests.lock().unwrap();
        let bodies: Vec<_> = requests
            .iter()
            .map(|r| {
                r["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|m| m["content"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        let cards: Vec<_> = bodies
            .iter()
            .map(|s| s.matches("【核心事实记忆库 (Memories)】").count())
            .collect();
        assert_eq!(cards, [0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0]); // 入口分流，然后十轮执行
        assert!(bodies[2].contains("KM335fixture") && bodies[6].contains("KM335fixture"));
        assert!(bodies[2].contains("\"total_hits\": 0"));
        assert!(bodies[4].contains("\"total_hits\": 1"));
        assert!(bodies[5].contains("已重新检索"));
        assert!(!bodies[6].contains("已重新检索"));
        // A directory lookup does not copy chat content. The next requests
        // separately receive the preview and the explicitly opened original.
        assert!(bodies[..8].iter().all(|s| !s.contains("remote-discussion")));
        assert!(bodies[8].contains("remote-discussion") && !bodies[8].contains("preview-only-989"));
        assert!(bodies[9].contains("preview-only-989") && !bodies[9].contains("original-only-728"));
        assert!(bodies[10].contains("original-only-728"));
    });
}

#[cfg(target_os = "linux")]
mod background_work;

#[tokio::test]
async fn dsml_parameter_is_never_promoted_or_replayed_as_an_instruction() {
    let foreign = r#"
<｜DSML｜ calls>
<｜DSML｜ invoke name="parallel">
<｜DSML｜ parameter name="parallel" string="false">{"tool":"local_shell","params":{"command":"echo inner-915"}}</｜DSML｜ parameter>
</｜DSML｜ invoke>
</｜DSML｜ calls>"#;
    let f = Fixture::new(vec![
        response(foreign, Some("stop")),
        response(&read("evidence.txt"), Some("stop")),
    ])
    .await;
    let (inst, _, _, _, _) = f.run().await.unwrap();
    assert_eq!(inst.get_tool(), "local_file");
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let first = requests[0]["messages"].as_array().unwrap();
    let retry = requests[1]["messages"].as_array().unwrap();
    assert_eq!(&retry[..first.len()], first);
    let correction = retry[first.len()]["content"].as_str().unwrap();
    assert!(
        correction.contains("DSML") && correction.contains("未执行") && correction.contains("JSON")
    );
    let context = requests[1]["messages"].to_string();
    assert!(context.contains("不得遗失这条历史"));
    assert!(!context.contains("inner-915") && !context.contains("｜DSML｜"));
}

#[tokio::test]
async fn repeated_dsml_stops_with_the_actual_reason_and_accepts_literal_examples() {
    let f = Fixture::new(vec![
        response(r#"<｜DSML｜ calls><｜DSML｜ invoke name="parallel">{"params":{"command":"echo test"}}</｜DSML｜ invoke></｜DSML｜ calls>"#, Some("stop")),
        response(r#"<｜｜DSML｜｜ calls><｜｜DSML｜｜ invoke name="local_shell">{"command":"pwd"}</｜｜DSML｜｜ invoke></｜｜DSML｜｜ calls>"#, Some("stop")),
    ]).await;
    let error = f.run().await.unwrap_err();
    assert!(error.instruction_recovery_exhausted());
    assert_eq!(error.message().matches("DSML").count(), 2);
    assert!(!error.message().contains("缺少可执行入口"));
    assert_eq!(f.requests.lock().unwrap().len(), 2);

    let example = "示例 <｜DSML｜ calls> 不作为工具处理";
    let command = json!({"tool":"finish","params":{"summary":example}});
    let f = Fixture::new(vec![response(&command.to_string(), Some("stop"))]).await;
    let (inst, _, _, _, _) = f.run().await.unwrap();
    assert_eq!(inst.get_params()["summary"], example);
    assert_eq!(f.requests.lock().unwrap().len(), 1);
}
