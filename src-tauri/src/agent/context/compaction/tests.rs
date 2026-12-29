use super::*;

fn tool_receipt(id: &str, body: &str) -> ChatMessage {
    ChatMessage {
        role: "user".into(),
        content: json!(format!("【执行输出】\noutput_id: {id}\n{body}")),
    }
}

#[test]
fn prompt_upgrade_waits_for_real_archive_across_resume_and_new_turns() {
    use crate::agent::checkpoint::DurableAgentContext;
    let old = SandwichContext::new("旧完整菜单".into(), "目标".into());
    let mut resumed = SandwichContext::new("新版索引".into(), "目标".into());
    DurableAgentContext::capture(&old).restore_into(&mut resumed);
    assert_eq!(resumed.assemble_messages()[0].content, "旧完整菜单");
    assert_eq!(resumed.turns_history.len(), 1);
    let mut next = SandwichContext::new("新版索引".into(), "继续".into());
    next.context_window_tokens = 1_000_000;
    DurableAgentContext::capture(&resumed).inherit_filling_into(&mut next);
    assert_eq!(next.turns_history, resumed.turns_history);
    assert_eq!(next.assemble_messages()[0].content, "旧完整菜单");
    assert_eq!(DurableAgentContext::capture(&next).epoch_system_prompt.as_deref(), Some("旧完整菜单"));

    for i in 0..32 {
        next.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!(format!("step {i} {}", "a".repeat(30_000))),
        });
    }
    next.maybe_compact_history();
    assert!(next.turns_history[0].content.as_str().unwrap().starts_with("【历史早期执行归档"));
    assert_eq!(next.assemble_messages()[0].content, "新版索引");
    assert_eq!(DurableAgentContext::capture(&next).epoch_system_prompt.as_deref(), Some("新版索引"));
    assert!(next.next_epoch_system_prompt.is_none());
}

fn summary_model(url: String) -> ModelConfig {
    ModelConfig {
        model_id: "summary".into(), platform_name: "local-test".into(),
        base_url: url, api_key: "test".into(), model_name: "summary".into(),
        max_tokens: 8192, temperature: 0.3, context_window: 1_000_000,
        is_ollama: false, is_lmstudio: false, provider_capabilities: "{}".into(),
        timeout_secs: 10, routing: Default::default(), requires_alternating_roles: 0,
    }
}

#[tokio::test]
async fn incomplete_summary_keeps_previous_decision_and_new_receipts_on_restore() {
    use crate::agent::checkpoint::DurableAgentContext;
    use axum::{routing::post, Json, Router};
    use serde_json::Value;
    for choice in [
        json!({"finish_reason":"length","message":{"content":"不完整摘要"}}),
        json!({"finish_reason":"max_tokens","message":{"content":"不完整摘要"}}),
        json!({"finish_reason":"stop","message":{"content":null,"reasoning_content":"推理草稿"}}),
        json!({"finish_reason":"stop","message":{"content":[{"type":"thinking","text":"推理草稿"}]}}),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = summary_model(format!("http://{}/v1", listener.local_addr().unwrap()));
        config.provider_capabilities = json!({
            "max_tokens_field":"max_completion_tokens", "remove_fields":["temperature"],
            "base":{"max_tokens":32000}
        }).to_string();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().route("/{*path}", post(move |Json(request): Json<Value>| {
            tx.send(request).unwrap();
            let reply = json!({"choices":[choice]});
            async move { Json(reply) }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut ctx = SandwichContext::new("system".into(), "核验".into());
        ctx.route_limits = vec![(32_000, 8192)];
        ctx.compaction_model_config = Some(config);
        ctx.turns_history.push(ChatMessage {
            role: "user".into(),
            content: json!(format!("【历史早期执行归档卡片 #1】\n{}保留离线导出\n\n### 📋 历史线索索引", archive::HEADING)),
        });
        ctx.turns_history.push(tool_receipt("fresh-reference", "新测量"));
        for i in 0..40 {
            ctx.turns_history.push(ChatMessage {
                role: "assistant".into(),
                content: json!(format!("{i} {}", "x".repeat(2000))),
            });
        }
        ctx.compact_before_request(None).await;
        let request = rx.try_recv().unwrap();
        server.abort();
        assert!(request["messages"].to_string().contains("保留离线导出"));
        assert_eq!(request["stream"], false);
        assert!((128..=6144).contains(&request["max_completion_tokens"].as_u64().unwrap()));
        for key in ["max_tokens", "temperature", "stream_options", "response_format"] {
            assert!(request.get(key).is_none(), "{key}");
        }
        let state: DurableAgentContext = serde_json::from_value(
            serde_json::to_value(DurableAgentContext::capture(&ctx)).unwrap(),
        ).unwrap();
        let mut next = SandwichContext::new("system".into(), "核验".into());
        state.restore_into(&mut next);
        let prompt = json!(next.assemble_messages()).to_string();
        assert!(prompt.contains("保留离线导出") && prompt.contains("上次摘要"));
        assert!(!prompt.contains("不完整摘要") && !prompt.contains("推理草稿"));
        assert!(RuleIndex::build(&next.turns_history, &next.receipt_refs).ids.contains(&"fresh-reference".to_owned()));
    }
    let reply = json!({"choices":[{"finish_reason":"stop","message":{"content":[
        {"type":"reasoning","text":"草稿"},{"type":"text","text":"第一行"},{"text":"第二行"}
    ]}}]});
    assert_eq!(summary_text(&reply).unwrap(), "第一行\n第二行");
    assert_eq!(summary_text(&json!({"choices":[{"text":"旧格式"}]})).unwrap(), "旧格式");
}

#[tokio::test]
async fn cancelling_summary_during_http_wait_keeps_history_for_retry() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.compaction_model_config = Some(summary_model(url));
    for step in 0..30 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!(format!("{step} {}", "x".repeat(2000))),
        });
    }
    let history = ctx.turns_history.clone();
    let route = Some((24_000, 8192));
    assert!(ctx.history_estimated_tokens() < ctx.current_budget().high_watermark_tokens);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = ctx.compact_before_request(route) => panic!("未等待摘要响应"),
            result = listener.accept() => { result.unwrap(); }
        }
    }).await.unwrap();
    assert_eq!(ctx.turns_history, history);
    drop(listener);
    // 端点已关闭，下一次异步请求应降级到规则归档。
    ctx.compact_before_request(route).await;
    assert!(ctx.turns_history.len() < history.len());
    assert_eq!(ctx.turns_history[0].role, "user");
    assert!(ctx.turns_history[0].content.as_str().unwrap().starts_with("【历史早期执行归档"));
}

#[tokio::test]
async fn long_archive_uses_detailed_summary_with_stable_prefix_and_bounded_index() {
    use axum::{routing::post, Json, Router};
    use serde_json::Value;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new().route("/{*path}", post(move |Json(body): Json<Value>| {
        tx.send(body).unwrap();
        async {
            Json(json!({"choices":[{"message":{"content":format!(
                "决定保留离线导出\n{}尚未在生产环境核验", "检查空列表分支\n".repeat(480)
            )}}]}))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut ctx = SandwichContext::new("系统".into(), "验证导出".into());
    ctx.context_window_tokens = 1_000_000;
    ctx.active_role_context = "执行角色".into();
    ctx.project_resource_manifest = Some("项目资源清单".into());
    ctx.compaction_model_config = Some(summary_model(url));
    for i in 0..300 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!(format!("step {i} {}", "a".repeat(1050))),
        });
        ctx.turns_history.push(tool_receipt(&format!("output-{i}"), &"b".repeat(1400)));
    }
    let recent = ctx.turns_history[556..].to_vec();
    let prefix = ctx.assemble_messages();
    ctx.maybe_compact_history();
    assert!(rx.try_recv().is_err());
    ctx.compact_before_request(None).await;
    let request = rx.try_recv().unwrap();
    assert!(rx.try_recv().is_err());
    server.abort();
    assert_eq!(request["max_tokens"], 6144);
    for i in 0..2 {
        assert_eq!(request["messages"][i]["content"], prefix[i].content);
    }
    let instruction = request["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
    assert!(instruction.contains("用户确认") && instruction.contains("最后一次变更"));
    assert!(ctx.turns_history.ends_with(&recent));
    let card = ctx.turns_history[0].content.as_str().unwrap();
    assert!(card.contains("决定保留离线导出") && card.contains("尚未在生产环境核验"));
    assert!(card.contains("output_id=output-0)") && card.contains("output_id=output-250)"));
    let after = ctx.history_estimated_tokens();
    assert!((33_000..=35_500).contains(&after), "{after}");
    println!("长程含本地模拟摘要和索引：{after} tokens");
    assert_eq!(summary_limit(2048, 15_000), 2048);
}

#[test]
fn long_history_accounts_for_archive_index_and_preserves_recent_receipts() {
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.context_window_tokens = 1_048_576;
    // 模拟数百次调用。仅节选旧回执即可降到 255K 以下，但仍远高于回落目标。
    for i in 0..300 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!(format!("step {i} {}", "a".repeat(1050))),
        });
        ctx.turns_history.push(tool_receipt(&format!("output-{i}"), &"b".repeat(1400)));
    }
    let before = ctx.history_estimated_tokens();
    assert!(before > 255_000);
    let recent = ctx.turns_history[556..].to_vec();
    let original = ctx.turns_history.clone();
    let budget = ctx.current_budget();
    let prefix = budget.static_prefix_tokens + budget.tail_state_tokens;
    ctx.last_reported_history_estimate_tokens = Some(before);
    ctx.last_reported_prompt_tokens = Some(prefix + 255_000);
    ctx.maybe_compact_history();
    assert_eq!(ctx.turns_history, original, "长程在高水位边界仍保留原前缀");

    ctx.last_reported_history_estimate_tokens = Some(before);
    ctx.last_reported_prompt_tokens = Some(prefix + 255_001);
    ctx.maybe_compact_history();
    let after = ctx.history_estimated_tokens();
    assert!(ctx.turns_history[0].content.as_str().unwrap().starts_with("【历史早期执行归档"));
    assert!(ctx.turns_history.ends_with(&recent));
    assert!((33_000..=35_500).contains(&after), "含归档索引的历史为 {after}");
    println!("长程历史估算 {before} → 归档后 {after}");
}

#[test]
fn older_context_preferences_only_restore_the_state_card() {
    use crate::agent::context::budget::StateCardLevel;
    let mut current = SandwichContext::new("SYS".into(), "Goal".into());
    current.context_window_tokens = 1_048_576;
    let mut saved = serde_json::to_value(&current).unwrap();
    for (ratio, min_cap, max_cap, high, low, recent) in [
        (0.50, 16_000, 128_000, 0.75, 0.35, 0.20),
        (0.35, 12_000, 64_000, 0.65, 0.25, 0.15),
    ] {
        saved["budget_config"] = json!({
            "active_history_ratio": ratio, "active_history_cap_max": max_cap,
            "active_history_cap_min": min_cap, "high_watermark_ratio": high,
            "low_watermark_ratio": low, "recent_protected_ratio": recent,
            "compact_to_low_watermark": false, "safety_margin_ratio": 0.15,
            "state_card_level": "Full"
        });
        let restored: SandwichContext = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(restored.budget_config.state_card_level, StateCardLevel::Full);
        let b = restored.current_budget();
        assert_eq!((b.max_allowed_history_tokens, b.high_watermark_tokens,
            b.low_watermark_tokens, b.recent_protected_tokens), (300_000, 255_000, 35_000, 20_000));
    }
}

#[test]
fn compaction_preserves_first_parallel_receipt_and_archived_branch_lookup() {
    use crate::agent::{plan_tree::output::RESULTS_MARKER, run_trace, task_store, types::AgentInstruction};
    use crate::db::{self, DbState};
    use std::sync::{Arc, Mutex};

    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.context_window_tokens = 1_000_000;
    let budget = ctx.current_budget();
    assert_eq!(budget.max_allowed_history_tokens, 300_000);

    let db = DbState(Arc::new(Mutex::new(db::init_db(&":memory:".into()).unwrap())));
    let session = "dehydration-fixture";
    let payload = "Data content line with information.\n".repeat(200);
    let old_id = run_trace::save_step_output_with_meta(
        &db, session, 0, "local_file", "read", "succeeded", &payload,
    ).unwrap();
    ctx.turns_history.push(tool_receipt(&old_id, &payload));
    for i in 1..25 {
        ctx.turns_history.push(tool_receipt(&format!("out_{i}"), &payload));
    }

    let before = ctx.history_estimated_tokens();
    assert!(before > budget.low_watermark_tokens && before < budget.high_watermark_tokens);
    let latest_receipt = ctx.turns_history.last().unwrap().clone();
    let instruction: AgentInstruction = serde_json::from_value(json!({
        "parallel": [{"tool":"local_shell"}, {"tool":"local_shell"}]
    })).unwrap();
    let first_body = format!("{}\nfirst-branch-end", "a".repeat(6_000));
    let second_body = format!("{}\nsecond-branch-end", "b".repeat(6_000));
    let results = json!([
        {"id":"$1","tool":"local_shell","ok":true,"data":{"output":first_body}},
        {"id":"$2","tool":"local_shell","ok":true,"data":{"output":second_body}}
    ]);
    let report = format!("【计划执行结果报告】\n{RESULTS_MARKER}{results}\n```");
    let parallel_id = run_trace::save_step_output_with_meta(
        &db, session, 1, "parallel", "parallel", "succeeded", &report,
    ).unwrap();
    ctx.add_step(&instruction, &report, &parallel_id, 1);

    let latest = ctx.turns_history.last().unwrap().content.as_str().unwrap();
    assert!(latest.starts_with("【执行输出 · 并行分支】"));
    assert!(latest.contains(&first_body) && latest.contains(&second_body));
    assert_eq!(ctx.turns_history[24], latest_receipt);
    assert_eq!(ctx.turns_history[0], tool_receipt(&old_id, &payload));
    assert!(ctx.history_estimated_tokens() < budget.high_watermark_tokens);

    // 越过高水位后，旧回执可归档，原文仍能按回执与分支 ID 分页取回。
    ctx.turns_history.push(ChatMessage { role: "assistant".into(), content: json!("c".repeat(560_000)) });
    ctx.turns_history.push(tool_receipt("latest", "recent"));
    assert!(ctx.history_estimated_tokens() > budget.high_watermark_tokens);
    ctx.maybe_compact_history();
    let card = ctx.turns_history[0].content.as_str().unwrap();
    assert!(card.starts_with("【历史早期执行归档卡片"));
    let ids = ctx.receipt_refs.get(card).unwrap();
    assert!(ids.contains(&old_id) && ids.contains(&parallel_id));
    assert_eq!(run_trace::get_step_output(&db, session, &old_id).unwrap(), payload);
    let read_page = |offset: u64| -> serde_json::Value {
        let fetched = task_store::dispatch(&db, session, "get_step_output", &json!({
            "output_id": parallel_id, "branch_id":"$2", "offset":offset, "limit": 6_000,
        }));
        assert!(fetched.success, "{}", fetched.stderr);
        serde_json::from_str(&fetched.stdout).unwrap()
    };
    let first = read_page(0);
    assert_eq!(first["has_more"], true);
    let second = read_page(first["next_offset"].as_u64().unwrap());
    assert_eq!(second["has_more"], false);
    let body = [first, second].iter().map(|page| page["raw_output"].as_str().unwrap()).collect::<String>();
    assert_eq!(body, second_body);
}

#[test]
fn long_mode_preserves_cached_history_until_full_compaction() {
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.context_window_tokens = 1_048_576;
    for i in 0..46 {
        ctx.turns_history.push(tool_receipt(&format!("old_{i}"), &"a".repeat(8_000)));
    }
    let budget = ctx.current_budget();
    let before = ctx.history_estimated_tokens();
    assert!(before > 100_000 && before < budget.high_watermark_tokens);
    let original = ctx.turns_history.clone();
    let prefix = serde_json::to_vec(&original).unwrap();
    ctx.maybe_compact_history();
    assert_eq!(serde_json::to_vec(&ctx.turns_history).unwrap(), prefix);

    // 旧检查点的提前节选阈值不再生效，也不应影响保留的消息和引用。
    use crate::agent::checkpoint::DurableAgentContext;
    let mut saved = serde_json::to_value(DurableAgentContext::capture(&ctx)).unwrap();
    saved["dehydration_rearm_tokens"] = json!(1);
    let snapshot: DurableAgentContext = serde_json::from_value(saved).unwrap();
    assert!(serde_json::to_value(&snapshot).unwrap().get("dehydration_rearm_tokens").is_none());
    snapshot.restore_into(&mut ctx);
    ctx.maybe_compact_history();
    assert_eq!(ctx.turns_history, original, "续跑不能恢复已删除的提前节选");

    // 普通对话不会被回执节选缩短，确保走实际归档分支。
    ctx.turns_history.insert(0, ChatMessage { role: "assistant".into(), content: json!("b".repeat(126_000)) });
    let prompt_high = budget.static_prefix_tokens + budget.tail_state_tokens
        + budget.high_watermark_tokens;
    ctx.last_reported_history_estimate_tokens = Some(ctx.history_estimated_tokens());
    ctx.last_reported_prompt_tokens = Some(prompt_high + 1);
    ctx.turns_history.push(ChatMessage { role: "assistant".into(), content: json!("latest") });
    ctx.maybe_compact_history();
    assert!(ctx.history_estimated_tokens() <= budget.low_watermark_tokens + 500);
    assert!(ctx.turns_history.first().unwrap().content.as_str().unwrap()
        .starts_with("【历史早期执行归档卡片"));
    assert_eq!(ctx.turns_history.last().unwrap().content, json!("latest"));
}

#[test]
fn small_window_keeps_short_receipts_until_archive_then_fits_index_and_tail() {
    // 32K 窗口下连续的短回执曾在首次归档时展开为比原文更长的索引。
    let mut ctx = SandwichContext::new("s".repeat(35_000), "核对报表".into());
    ctx.route_limits = vec![(32_000, 8192)];
    let budget = ctx.current_budget();
    let mut expected_ids = Vec::new();
    for step in 1..=100 {
        let action = serde_json::from_value(json!({
            "tool": "local_shell", "params": {"command": format!("wc -l tmp/file-{step}.csv")},
            "description": format!("逐个核对第{step}份文件的数据行数与记录清单是否一致")
        })).unwrap();
        let id = format!("12345678-abcd-abcd-efab-{step:012}");
        let before = ctx.history_estimated_tokens();
        ctx.add_step(&action, &format!("{step} tmp/file-{step}.csv"), &id, step);
        expected_ids.push(id.clone());
        let after = ctx.history_estimated_tokens();
        if after < before {
            assert!(ctx.turns_history[0].content.as_str().unwrap().starts_with("【历史早期执行归档卡片"));
            assert!(after <= budget.low_watermark_tokens + 500);
            assert!(ctx.turns_history.last().unwrap().content.as_str().unwrap().contains(&id));
            let index = RuleIndex::build(&ctx.turns_history, &ctx.receipt_refs);
            assert_eq!(index.ids, expected_ids);
            let visible = ctx.assemble_messages();
            ctx.maybe_compact_history();
            assert_eq!(ctx.assemble_messages(), visible);
            return;
        }
        assert!(after <= budget.high_watermark_tokens);
        assert_eq!(ctx.turns_history.len(), step * 2);
    }
    panic!("样例未触发归档");
}

#[test]
fn high_watermark_dehydration_does_not_repeat_after_resume_with_stale_usage() {
    let plain_history = |tokens: usize| ChatMessage {
        role: "assistant".into(),
        content: json!("x".repeat(tokens * 28 / 10)),
    };
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.context_window_tokens = 128_000;
    // 128K 窗口归档目标约 11.2K。让旧回执节选后的历史刚好落在目标内。
    let recent = tool_receipt("protected-first-pass", &"a".repeat(5_600));
    ctx.turns_history = vec![
        tool_receipt("old", &"b".repeat(220_000)),
        plain_history(2_000),
        recent.clone(),
        plain_history(6_200),
    ];
    ctx.last_reported_history_estimate_tokens = Some(ctx.history_estimated_tokens());
    ctx.last_reported_prompt_tokens = Some(84_000);
    ctx.maybe_compact_history();
    assert!(ctx.turns_history[0].content.as_str().unwrap().starts_with("【历史工具回执（节选）】"));
    assert_eq!(ctx.turns_history[2], recent);

    ctx.turns_history.push(plain_history(3_000));
    assert!(ctx.history_estimated_tokens() < ctx.current_budget().high_watermark_tokens);
    let snapshot = crate::agent::checkpoint::DurableAgentContext::capture(&ctx);
    let mut resumed = SandwichContext::new("SYS".into(), "Goal".into());
    resumed.context_window_tokens = 128_000;
    snapshot.restore_into(&mut resumed);
    assert!(resumed.turns_history == ctx.turns_history,
        "续跑应以节选后历史预算判断，不能让旧用量再次触发高水位");
}

#[test]
fn test_rule_based_summarizer_never_fails() {
    let summarizer = RuleBasedSummarizer;
    let messages = vec![
        ChatMessage {
            role: "assistant".to_string(),
            content: json!("计划: 测试 | 工具: shell_exec | 动作: cargo test"),
        },
        ChatMessage {
            role: "user".to_string(),
            content: json!("【执行输出】\noutput_id: 89a7\nFinished 0 errors"),
        },
    ];

    let summary = summarizer.summarize(&messages).unwrap();
    assert!(summary.contains("shell_exec"));
    assert!(summary.contains("output_id=89a7"));
}

#[tokio::test]
async fn test_hybrid_summarizer_falls_back_gracefully() {
    let summarizer = HybridSummarizer {
        model_config: None,
        prefix: vec![],
        user_goal: "",
        archive_budget: 1200,
    };
    let messages = vec![
        ChatMessage {
            role: "assistant".to_string(),
            content: json!("计划: 依赖分析 | 工具: remote-hub | 动作: read_file"),
        },
        ChatMessage {
            role: "user".to_string(),
            content: json!("【执行输出】\noutput_id: c8db17f5\nCargo.toml contents..."),
        },
    ];

    let index = RuleIndex::build(&messages, &Default::default());
    let semantic = summarizer.semantic_summary(&messages).await;
    assert!(semantic.is_none());
    let summary = archive_body(&messages, &index, semantic.as_deref(), 1200);
    assert!(summary.contains("remote-hub"));
    assert!(summary.contains("output_id=c8db17f5"));
}

#[test]
fn test_compaction_uses_current_goal_without_replaying_archived_goal() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "初始目标：审计项目依赖".to_string());
    ctx.route_limits = vec![(8000, 4096)];

    let big = "X".repeat(400);
    for i in 0..40 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!(format!("Step {}: {}", i, big)),
        });
    }

    ctx.turns_history.push(ChatMessage {
        role: "user".to_string(),
        content: json!(
            "【任务目标更新】\n生成执行报告并写入 report.xlsx\n（原目标: 审计项目依赖）"
        ),
    });

    for i in 40..60 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!(format!("Step {}: {}", i, big)),
        });
    }

    ctx.current_goal = "最新要求：只生成 nogpu 报告".into();

    ctx.maybe_compact_history();

    assert_eq!(
        ctx.user_goal, "最新要求：只生成 nogpu 报告",
        "压缩只能从当前任务状态刷新锚点"
    );
    assert_eq!(ctx.current_goal, "最新要求：只生成 nogpu 报告");
}

#[test]
fn compaction_does_not_promote_summary_bullets_to_memories() {
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.route_limits = vec![(8000, 4096)];
    ctx.memories.insert("explicit".into(), "明确保存的记忆".into());
    for _ in 0..60 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!(format!("关键事实：可能是网络问题，尚未确认\n{}", "x".repeat(400))),
        });
    }
    ctx.maybe_compact_history();
    assert!(ctx.turns_history.iter().any(|m| m.content.as_str().is_some_and(|s| s.contains("【历史早期执行归档卡片"))));
    assert_eq!(ctx.memories.len(), 1, "列表外观不能把历史猜测变成工作记忆");
    assert_eq!(ctx.memories["explicit"], "明确保存的记忆");
}

#[test]
fn rule_fallback_retains_observations_after_dehydration_with_a_bounded_index() {
    let original = ChatMessage { role: "user".into(), content: json!(format!(
        "【执行输出】\noutput_id: compile-1\n⚠️ [退出码非零] (exit_code: 1)\n$ mvn compile\n{}\ncannot find symbol SomeClass",
        "过程日志\n".repeat(1000)
    )) };
    let dehydrated = crate::agent::context::assembler::dehydrate_historical_turn(&original);
    let summary = RuleBasedSummarizer.summarize(&[dehydrated]).unwrap();
    assert!(summary.contains("exit_code: 1"));
    assert!(summary.contains("cannot find symbol SomeClass"));
    assert!(summary.contains("output_id=compile-1"));
    assert!(summary.contains("节选"));
    assert!(summary.chars().count() < 250);
}

#[test]
fn compaction_keeps_archive_references_and_legacy_goal_fallback() {
    let mut ctx = SandwichContext::new("SYS".into(), "旧检查点锚点".into());
    ctx.current_goal.clear(); // 旧 checkpoint 无 current_goal，仍回退既有锚点。
    ctx.route_limits = vec![(8000, 4096)];
    for i in 0..60 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!(format!("step {} {}", i, "x".repeat(400))),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".into(),
            content: json!(format!("【执行输出】\noutput_id: out-{}\n{}", i, "y".repeat(400))),
        });
    }
    ctx.maybe_compact_history();
    assert_eq!(ctx.user_goal, "旧检查点锚点");
    assert!(ctx.current_goal.is_empty());
    let archive = ctx.turns_history.iter().find_map(|m| m.content.as_str()
        .filter(|s| s.starts_with("【历史早期执行归档卡片"))).unwrap();
    assert!(archive.contains("output_id=out-0"));
    assert!(archive.contains("output_id=out-1"));
}

#[test]
fn test_compaction_drain_aligns_and_reduces_tokens() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.route_limits = vec![(8000, 4096)];

    // 模拟多轮对话：大输出带 output_id（可被脱水定型）
    let big_payload = "Data content line with information.\n".repeat(40);
    for i in 1..=10 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!(format!("计划: 测试 | 工具: tool_{} | 动作: exec", i)),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!(format!(
                "【执行输出 (v2)】\noutput_id: out_{}\n{}",
                i, big_payload
            )),
        });
    }

    let before_tokens = ctx.history_estimated_tokens();
    assert!(before_tokens > ctx.current_budget().high_watermark_tokens);

    ctx.maybe_compact_history();

    let after_tokens = ctx.history_estimated_tokens();
    // 旧输出可转成回查引用，也可能进一步写入归档索引。
    assert!(after_tokens <= ctx.current_budget().high_watermark_tokens);
    assert!(after_tokens < before_tokens);

    let first = ctx.turns_history.first().unwrap().content.as_str().unwrap();
    assert!(first.contains("output_id=out_1)") || first.contains("output_id: out_1\n"));
    assert!(!first.contains(&big_payload));
}

#[test]
fn latest_oversized_turn_is_kept_whole_without_retaining_unrelated_giant_messages() {
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.context_window_tokens = 200_000;
    let big = "旧观察".repeat(7_000);
    for i in 0..18 {
        ctx.turns_history.push(ChatMessage {
            role: "user".into(),
            content: json!(format!("step {i} {big}")),
        });
    }
    let latest = ctx.turns_history.last().unwrap().clone();
    assert!(conservative_token_estimate(latest.content.as_str().unwrap()) > ctx.current_budget().low_watermark_tokens);
    ctx.maybe_compact_history();
    assert_eq!(ctx.turns_history.len(), 2);
    assert_eq!(ctx.turns_history.last(), Some(&latest));
}

#[test]
fn reality_anchored_watermark_prevents_premature_dehydration() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.context_window_tokens = 200_000;

    // 本地估算视角：塞入大量中文文本（保守估算约 150K+ tokens）
    let big_cjk = "审查要点覆盖资源作用域契约、上下文压缩水位与工具参数契约等领域的细节描述。"
        .repeat(180);
    for i in 0..60 {
        ctx.turns_history
            .push(crate::agent::context::types::ChatMessage {
                role: "user".to_string(),
                content: json!(format!("step {} {}", i, big_cjk)),
            });
    }
    let local_estimate = ctx.history_estimated_tokens();
    assert!(
        local_estimate > ctx.current_budget().high_watermark_tokens,
        "前置条件：本地估算应已超高水位（实际 {}）",
        local_estimate
    );

    // 服务端真实回传：总 prompt 仅 30K（真实占用很低）→ 不得触发脱水/压缩。
    // 快照与真实值必须来自同一次完整请求；当前无新增历史。
    ctx.last_reported_prompt_tokens = Some(30_000);
    ctx.last_reported_history_estimate_tokens = Some(local_estimate);
    let before = ctx.turns_history.clone();
    ctx.maybe_compact_history();
    assert_eq!(
        serde_json::to_string(&ctx.turns_history).unwrap(),
        serde_json::to_string(&before).unwrap(),
        "真实占用远低于水位时不得脱水（历史必须字节不变）"
    );

    // 同一请求边界的真实总 prompt 接近上限时，必须触发并回压。
    let before_high = serde_json::to_string(&ctx.turns_history).unwrap();
    ctx.last_reported_prompt_tokens = Some(140_000);
    ctx.maybe_compact_history();
    let after_high = serde_json::to_string(&ctx.turns_history).unwrap();
    assert_ne!(
        before_high, after_high,
        "真实占用超高水位时必须触发压缩（脱水或归档其一）"
    );
    assert!(
        ctx.history_estimated_tokens() <= ctx.current_budget().low_watermark_tokens + 1_000,
        "高水位压缩后必须回压到低水位附近"
    );
}

#[test]
fn real_baseline_plus_double_branch_delta_triggers_compaction() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.context_window_tokens = 32_768;
    ctx.turns_history.push(ChatMessage {
        role: "assistant".to_string(),
        content: json!("baseline plan"),
    });
    ctx.turns_history.push(ChatMessage {
        role: "user".to_string(),
        content: json!(format!(
            "【执行输出】\noutput_id: baseline\n{}",
            "seed ".repeat(2_400)
        )),
    });
    let history_at_request = ctx.history_estimated_tokens();
    ctx.last_reported_prompt_tokens = Some(12_000);
    ctx.last_reported_history_estimate_tokens = Some(history_at_request);

    for branch in 0..2 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!(format!("parallel branch {} completed", branch)),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!(format!(
                "【执行输出】\noutput_id: branch_{}\n{}",
                branch,
                "x".repeat(16_000)
            )),
        });
    }

    let current_tokens = ctx.history_estimated_tokens();
    let added_history = current_tokens.saturating_sub(history_at_request);
    let budget = ctx.current_budget();
    let prompt_high_watermark = budget
        .static_prefix_tokens
        .saturating_add(budget.tail_state_tokens)
        .saturating_add(budget.high_watermark_tokens);
    assert!(added_history > 8_000, "双分支新增量必须覆盖旧 6K 缺口");
    assert!(12_000 + added_history > prompt_high_watermark);

    let before = serde_json::to_string(&ctx.turns_history).unwrap();
    ctx.maybe_compact_history();
    assert_ne!(before, serde_json::to_string(&ctx.turns_history).unwrap());
    assert!(ctx.history_estimated_tokens() <= ctx.current_budget().high_watermark_tokens);
}

#[test]
fn zero_usage_falls_back_to_conservative_history_estimate() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.context_window_tokens = 32_768;
    for i in 0..10 {
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!(format!(
                "step {} {}",
                i,
                "plain heavy narrative ".repeat(1_200)
            )),
        });
    }
    let before = ctx.history_estimated_tokens();
    assert!(before > ctx.current_budget().high_watermark_tokens);
    ctx.last_reported_prompt_tokens = Some(0);
    ctx.last_reported_history_estimate_tokens = Some(before);
    ctx.maybe_compact_history();
    assert!(ctx.history_estimated_tokens() < before);
}

#[test]
fn test_compaction_drains_when_dehydration_is_insufficient() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.route_limits = vec![(8000, 4096)];

    // 不可脱水的重型纯文本（无 output_id 标记）：脱水无法缩小，
    // 必须走归档切除 + 摘要卡路径。
    let heavy = "Plain heavy narrative without output markers. ".repeat(30);
    for i in 1..=10 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!(format!("计划: 阶段 {}", i)),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!(format!("step {} {}", i, heavy)),
        });
    }
    assert!(ctx.history_estimated_tokens() > ctx.current_budget().high_watermark_tokens);

    ctx.maybe_compact_history();

    let after_tokens = ctx.history_estimated_tokens();
    assert!(after_tokens <= ctx.current_budget().low_watermark_tokens + 800);
    let first_msg = ctx.turns_history[0].content.as_str().unwrap();
    assert!(
        first_msg.contains("【历史早期执行归档"),
        "脱水不足时必须产生归档摘要卡，实际头部: {}",
        first_msg.chars().take(80).collect::<String>()
    );
}

#[test]
fn test_pairing_invariant_never_broken_by_compaction() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.route_limits = vec![(8000, 4096)];

    for i in 1..=8 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".to_string(),
            content: json!(format!("计划: 测试 | 工具: tool_{} | 动作: exec", i)),
        });
        ctx.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!(format!(
                "【执行输出 (v3)】\noutput_id: out_{}\n{}",
                i,
                "Large log payload content line\n".repeat(30)
            )),
        });
    }

    ctx.maybe_compact_history();

    // 验证压缩后活跃历史中不存在孤立的 user 或未配对结构
    let non_card_turns: Vec<&ChatMessage> = ctx
        .turns_history
        .iter()
        .filter(|m| match &m.content {
            serde_json::Value::String(s) => !s.contains("【历史早期执行归档"),
            _ => true,
        })
        .collect();

    if !non_card_turns.is_empty() {
        // 第一条非卡片消息必须是 assistant
        assert_eq!(
            non_card_turns[0].role, "assistant",
            "首条活跃历史消息必须是 assistant"
        );
        // 必须严格交替出现 assistant -> user
        for (idx, msg) in non_card_turns.iter().enumerate() {
            if idx % 2 == 0 {
                assert_eq!(msg.role, "assistant", "偶数索引必须是 assistant");
            } else {
                assert_eq!(msg.role, "user", "奇数索引必须是 user");
            }
        }
    }
}

#[test]
fn test_prompt_prefix_byte_stability_across_steps() {
    let mut ctx = SandwichContext::new("SYS PROMPT".to_string(), "GOAL".to_string());
    ctx.context_window_tokens = 32768;

    let instruction = crate::agent::types::AgentInstruction {
        tool: Some("exec".to_string()),
        description: "run test".to_string(),
        ..Default::default()
    };

    ctx.add_step(&instruction, "Output step 1", "out_1", 0);
    let step1_snapshot = ctx.turns_history[1].content.as_str().unwrap().to_string();

    ctx.add_step(&instruction, "Output step 2", "out_2", 0);
    let step1_after_step2 = ctx.turns_history[1].content.as_str().unwrap().to_string();

    // 严格字节级前缀一致性断言：历史追加绝不改变旧历史的任何字节（KV Cache 100% 命中）
    assert_eq!(
        step1_snapshot, step1_after_step2,
        "步骤 1 的输出内容在步骤 2 追加后必须 100% 字节不变"
    );
}

#[test]
fn test_sample_output_token_cap_strict_invariant() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.route_limits = vec![(16000, 4096)];

    let instruction = crate::agent::types::AgentInstruction {
        tool: Some("exec".to_string()),
        description: "run huge test".to_string(),
        ..Default::default()
    };

    // 巨型全中文 + 密集转义 JSON + 巨量报错
    let mut giant_output =
        "这是一段非常非常长的中文字符串用于测试单步硬截断闭环保证。".repeat(200);
    giant_output.push_str("\n{\"dense_json_key\": \"dense_val\", \"nested\": [1,2,3,4,5]}\n");
    for i in 0..500 {
        giant_output.push_str(&format!(
            "error: database connection timeout occurred at step {}\n",
            i
        ));
    }

    ctx.add_step(&instruction, &giant_output, "giant_out", 0);

    let last_user_msg = ctx.turns_history.last().unwrap();
    let content_str = match &last_user_msg.content {
        serde_json::Value::String(s) => s.as_str(),
        _ => "",
    };

    let est = conservative_token_estimate(content_str);
    assert!(
        est <= ContextBudget::SINGLE_OBSERVATION_INGRESS_CAP,
        "闭环复检保证：截断后输出 Token 量 ({}) 必须 <= 上限 ({})",
        est,
        ContextBudget::SINGLE_OBSERVATION_INGRESS_CAP
    );
    assert!(
        content_str.contains("search_step_output"),
        "提示中必须包含 search_step_output 检索指引"
    );
}

#[test]
fn test_long_running_fuzz_never_overflows_and_watermark_gap() {
    let mut ctx = SandwichContext::new("SYS".to_string(), "Goal".to_string());
    ctx.route_limits = vec![(8000, 4096)]; // 较小窗口，测试高频压缩与边界稳定性

    let instruction = crate::agent::types::AgentInstruction {
        tool: Some("bash".to_string()),
        description: "fuzz step".to_string(),
        ..Default::default()
    };

    // 模拟 40 步长程任务，每步输入从 500 到 20,000 字符随机波动
    for step in 1..=40 {
        let payload_size = (step * 7919) % 20000 + 500;
        let payload = format!("Step {} payload: {}\n", step, "X".repeat(payload_size));
        ctx.add_step(&instruction, &payload, &format!("fuzz_{}", step), 0);

        let current_tokens = ctx.history_estimated_tokens();
        let budget = ctx.current_budget();

        // 核心不变量 1：任何时刻历史 Tokens 绝不超出 max_allowed_history_tokens + 500 缓冲
        assert!(
            current_tokens <= budget.max_allowed_history_tokens + 1000,
            "第 {} 步：历史 Tokens ({}) 超出了最大安全历史上限 ({})",
            step,
            current_tokens,
            budget.max_allowed_history_tokens
        );
    }

    // 核心不变量 2：压缩后必须有摘要归档卡存在
    let has_summary_cards = ctx.turns_history.iter().any(|m| match &m.content {
        serde_json::Value::String(s) => s.contains("【历史早期执行归档卡片"),
        _ => false,
    });
    assert!(has_summary_cards, "长任务多轮压缩后必须留存结构化归档卡片");
}

#[test]
fn prompt_revert_overrides_prior_diff_and_retains_every_change() {
    use crate::agent::checkpoint::DurableAgentContext;
    let old=SandwichContext::new("A".into(),"goal".into());
    let many=(0..24).map(|i|format!("rule-{i}")).collect::<Vec<_>>().join("\n");
    let mut changed=SandwichContext::new(many,"goal".into());
    DurableAgentContext::capture(&old).restore_into(&mut changed);
    assert!(changed.turns_history[0].content.as_str().unwrap().contains("rule-23"));
    let mut back=SandwichContext::new("A".into(),"goal".into());
    DurableAgentContext::capture(&changed).restore_into(&mut back);
    assert_eq!(back.turns_history[0],changed.turns_history[0]);
    assert!(back.turns_history[1].content.as_str().unwrap().contains("已恢复"));
    let mut same=SandwichContext::new("A".into(),"goal".into());
    DurableAgentContext::capture(&back).restore_into(&mut same);
    assert_eq!(same.turns_history,back.turns_history);
}

#[test]
fn historical_write_does_not_request_new_verification() {
    let mut ctx=SandwichContext::new("sys".into(),"goal".into());
    ctx.record_side_effect(1,"edit_file".into(),"old-write".into());
    ctx.inherited_side_effects_count=1;
    ctx.ensure_rule_events();
    assert!(!ctx.verification_rules_emitted);
    let messages=serde_json::to_string(&ctx.assemble_messages()).unwrap();
    assert!(!messages.contains("【写入后验证参考】"));
    ctx.record_side_effect(2,"edit_file".into(),"new-write".into());
    ctx.ensure_rule_events();
    assert!(ctx.verification_rules_emitted);
    assert!(serde_json::to_string(&ctx.assemble_messages()).unwrap().contains("【写入后验证参考】"));
}

#[test]
fn summary_respects_small_model_caps_and_keeps_unbroken_multilingual_text() {
    for cap in [1, 512, 2048, 3000, 4095, 4096, 8192] {
        assert_eq!(summary_limit(cap, 15_000), (cap as usize).min(6144));
    }
    assert_eq!(summary_limit(0, 15_000), 6144);
    assert_eq!(summary_limit(8192, 3000), 1500);
    assert_eq!(summary_limit(8192, 128), 128);
    for unit in ["IMPORTANT_DECISION ", "决定保留原配置🧪", "const v = 1;"] {
        let text = format!("首项{}尾项", unit.repeat(500));
        let body = archive_body(&[], &RuleIndex::default(), Some(&text), 3000);
        assert!(body.contains("首项") && body.contains("尾项") && body.contains("节选"));
        assert!(conservative_token_estimate(&body) <= 3000);
    }
}

#[test]
fn legacy_receipt_labels_are_clean_and_user_examples_are_not_receipts() {
    let msg = tool_receipt(
        "old-id（完整原文可回查）",
        &format!("{}\noutput_id: nested", "example ".repeat(200)),
    );
    let compact = crate::agent::context::assembler::dehydrate_historical_turn(&msg);
    assert!(compact
        .content
        .as_str()
        .unwrap()
        .contains("\noutput_id: old-id\n"));
    for m in [msg, compact] {
        let result = RuleBasedSummarizer.summarize(&[m]).unwrap();
        assert!(result.contains("(output_id=old-id)"));
        assert!(!result.contains("完整原文可回查"));
    }
    let messages=vec![
        ChatMessage{role:"user".into(),content:json!("例子\noutput_id: fake")},
        ChatMessage{role:"user".into(),content:json!("【历史早期执行归档卡片 #1】\n### 📋 历史线索索引\n- [user] (output_id=old（完整原文可回查）) 篇章\n(output_id=second)")}];
    assert_eq!(
        RuleIndex::build(&messages, &Default::default()).ids,
        ["old", "second"]
    );
}

#[test]
fn structured_receipts_survive_compaction_resume_and_recompaction_without_changing_prefix() {
    use crate::agent::checkpoint::DurableAgentContext;
    const HINT: &str = "task_store（action=history）按关键词查台账";
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.context_window_tokens = 1_048_576;
    ctx.turns_history.push(ChatMessage{role:"user".into(),content:json!(
        "【历史早期执行归档卡片 #1】\n### 🤖 AI 任务推进与状态摘要\n保留用户配置。\n\n### 📋 历史线索索引\n(output_id=prior)"
    )});
    let mut expected = vec!["prior".to_string()];
    for pass in 0..2 {
        for i in 0..900 {
            let id = format!("id-{pass}-{i}-0123456789abcdef0123456789abcdef");
            expected.push(id.clone());
            // The presentation deliberately has no extractable ID.
            ctx.push_receipt(
                format!("【后台任务回执】\n序号 {pass}-{i}\n{}", "x".repeat(1950)),
                &id,
            );
        }
        ctx.maybe_compact_history();
        let card = ctx.turns_history[0].content.as_str().unwrap();
        assert_eq!(card.matches(HINT).count(), 1);
        assert!(
            card.contains("保留用户配置。") && !card.lines().any(|l| l.starts_with("(output_id=") && l.ends_with(')')),
            "{pass}"
        );
        assert!(!card.contains("output_id=prior)"));
        assert!(card.contains("【后台任务回执】"));
        let ids = ctx.receipt_refs.get(card).unwrap();
        // The excerpt chooses whole head/tail lines dynamically. Check every
        // identity (including omitted ones) instead of predicting a cut point.
        assert!(ids.iter().any(|id| !card.contains(id)));
        let all = RuleIndex::build(&ctx.turns_history, &ctx.receipt_refs);
        assert_eq!(all.ids, expected);
        assert_eq!(ids.iter().filter(|id| id.as_str() == "prior").count(), 1);
        let before = ctx.assemble_messages();
        let durable = serde_json::to_string(&DurableAgentContext::capture(&ctx)).unwrap();
        let saved: DurableAgentContext = serde_json::from_str(&durable).unwrap();
        let mut resumed = SandwichContext::new("SYS".into(), "Goal".into());
        resumed.context_window_tokens = 1_048_576;
        saved.restore_into(&mut resumed);
        assert_eq!(resumed.receipt_refs.get(card), Some(ids));
        assert_eq!(before, resumed.assemble_messages());
        let mut inherited = SandwichContext::new("SYS".into(), "next".into());
        inherited.context_window_tokens = 1_048_576;
        saved.inherit_filling_into(&mut inherited);
        assert_eq!(inherited.receipt_refs.get(card), Some(ids));
        inherited.add_host_feedback("继续下一步");
        let next = inherited.assemble_messages();
        assert!(next.iter().any(|m| m.content.as_str() == Some(card)));
        assert_eq!(next.iter().filter_map(|m| m.content.as_str())
            .map(|s| s.matches(HINT).count()).sum::<usize>(), 1);
        ctx = resumed;
    }
}

#[test]
fn repeated_compaction_pages_old_ids_without_inflating_the_prompt() {
    let mut refs = super::super::receipt_refs::ReceiptRefs::default();
    let first="【历史早期执行归档卡片 #1】\n### 🤖 AI 任务推进与状态摘要\n用户选择保留原配置。\n\n### 📋 历史线索索引";
    let ids = (0..1500)
        .map(|n| format!("receipt-{n}"))
        .collect::<Vec<_>>();
    refs.remember(first, ids.clone());
    let messages = [
        ChatMessage {
            role: "user".into(),
            content: json!(first),
        },
        tool_receipt("latest", "done"),
    ];
    let index = RuleIndex::build(&messages, &refs);
    let text = archive_body(&messages, &index, None, 1200);
    assert!(conservative_token_estimate(&text) <= 1200);
    assert!(text.contains("用户选择保留原配置") && text.contains("output_id=latest)"));
    assert!(index.ids.starts_with(&ids));
    assert!(!text.contains("receipt-"));
    assert_eq!(text.matches("output_id=latest)").count(), 1);
}

#[test]
fn rendered_budget_counts_goal_manifest_and_dynamic_tail_once() {
    let goal = "核对输出".repeat(750);
    let mut ctx = SandwichContext::new("SYS".into(), goal.clone());
    ctx.project_resource_manifest = Some("资源目录".repeat(600));
    ctx.active_role_context = "ROLE".into();
    ctx.turns_history = vec![
        ChatMessage { role: "user".into(), content: json!(goal) },
        tool_receipt("latest", "ok"),
    ];
    ctx.route_limits = vec![(32_000, 4096), (40_000, 16_384)];
    let before = ctx.current_budget();
    ctx.path_scope_pointer = Some("路径速记".repeat(650));
    let after = ctx.current_budget();
    let sent = ctx.assemble_messages();
    assert_eq!(after.static_prefix_tokens, message_tokens(&sent[..2]));
    assert_eq!(after.tail_state_tokens, message_tokens(&sent[3..]));
    assert!(after.tail_state_tokens > 1000);
    assert_eq!(after.static_prefix_tokens + after.tail_state_tokens + ctx.history_estimated_tokens(),
        message_tokens(&sent));
    assert_eq!((after.context_window_tokens, after.max_output_tokens), (40_000, 16_384));
    assert_eq!(after.max_allowed_history_tokens,
        40_000 - 4000 - 16_384 - after.static_prefix_tokens - after.tail_state_tokens);
    assert_eq!(before.max_allowed_history_tokens - after.max_allowed_history_tokens,
        after.tail_state_tokens - before.tail_state_tokens);
    ctx.route_limits.reverse();
    assert_eq!(ctx.current_budget(), after);
}

#[test]
fn exhausted_model_window_never_grants_fictitious_history_space() {
    let default = ContextBudget::derive(8000, 0, 100);
    assert_eq!(default.max_output_tokens, crate::llm::DEFAULT_MODEL_MAX_TOKENS as usize);
    assert_eq!(default.max_allowed_history_tokens, 0);
    assert_eq!(default.high_watermark_tokens, 0);
    assert_eq!(ContextBudget::derive(8000, 4096, 2000).max_allowed_history_tokens, 104);
    assert_eq!(ContextBudget::derive(8000, usize::MAX, 2000).max_allowed_history_tokens, 0);
}

#[test]
fn growing_tail_after_calibrated_request_triggers_archive_after_restore() {
    use crate::agent::checkpoint::DurableAgentContext;
    let mut ctx = SandwichContext::new("SYS".into(), "Goal".into());
    ctx.context_window_tokens = 32_000;
    for _ in 0..24 {
        ctx.turns_history.push(ChatMessage { role: "assistant".into(), content: json!("x".repeat(1000)) });
    }
    let initial = ctx.current_budget();
    let fixed = initial.static_prefix_tokens + initial.tail_state_tokens;
    ctx.last_reported_fixed_tokens = Some(fixed);
    ctx.last_reported_prompt_tokens = Some(fixed + initial.high_watermark_tokens - 500);
    ctx.last_reported_history_estimate_tokens = Some(ctx.history_estimated_tokens());
    let mut resumed = SandwichContext::new("SYS".into(), "Goal".into());
    resumed.context_window_tokens = ctx.context_window_tokens;
    DurableAgentContext::capture(&ctx).restore_into(&mut resumed);
    assert_eq!(resumed.last_reported_fixed_tokens, Some(fixed));
    resumed.path_scope_pointer = Some("变化".repeat(1500));
    resumed.maybe_compact_history();
    assert!(resumed.turns_history[0].content.as_str().unwrap().starts_with("【历史早期执行归档"));
    assert_eq!(resumed.last_reported_fixed_tokens, None);
}

#[test]
fn oversized_generation_limit_keeps_parallel_search_and_lookup_visible() {
    use crate::agent::plan_tree::PlanExecutionReport;
    let mut model = summary_model("http://localhost".into());
    model.context_window = 256_000;
    model.max_tokens = 256_000;
    let mut ctx = SandwichContext::new("规约".repeat(7300), "汇总各厂商活动".into());
    ctx.route_limits = vec![(1_048_576, 65_536), (256_000, model.agent_output_limit("low"))];
    ctx.compaction_model_config = Some(model);
    ctx.add_host_feedback("入口调查参考");
    for (step, tool, count) in [(3, "web_fetch", 10), (6, "get_step_output", 4)] {
        let instruction = serde_json::from_value(json!({
            "parallel": vec![json!({"tool":tool, "params":{"query":"活动细节"}});count],
            "finding":"正在核对来源", "finding_kind":"milestone"
        })).unwrap();
        let results: Vec<_> = (0..count).map(|n| json!({
            "id":format!("branch-{n}"), "tool":tool, "ok":true, "timed_out":false,
            "data":{"output":format!("result-{step}-{n} {}", "a".repeat(7000))}
        })).collect();
        let report = PlanExecutionReport {
            success:true, total_steps:count, successful_steps:count, failed_steps:0, timed_out_steps:0,
            elapsed_total_ms:1, status:"success".into(), error_summary:None, results:json!(results),
        }.to_llm_feedback();
        let b = ctx.current_budget();
        assert_eq!(b.context_window_tokens, 256_000);
        assert_eq!(b.max_output_tokens, 128_000);
        ctx.last_reported_prompt_tokens = Some(16_722);
        ctx.last_reported_history_estimate_tokens = Some(ctx.history_estimated_tokens());
        ctx.last_reported_fixed_tokens = Some(b.static_prefix_tokens + b.tail_state_tokens);
        ctx.add_step(&instruction, &report, &format!("batch-{step}"), step);
        assert!(ctx.prepare_archive(None).is_none());
    }
    let request = serde_json::to_string(&ctx.assemble_messages()).unwrap();
    for term in ["result-3-0", "result-3-9", "result-6-0", "result-6-3", "正在核对来源"] {
        assert!(request.contains(term), "{term}");
    }
    assert!(!request.contains("精简句柄"));
}

#[test]
fn tight_archive_preserves_receipt_excerpt_when_it_fits() {
    let mut ctx = SandwichContext::new("sys".into(), "goal".into());
    ctx.route_limits = vec![(8_000, 4_096)];
    ctx.add_host_feedback(&"previous".repeat(2000));
    ctx.turns_history.push(ChatMessage {role:"assistant".into(),content:json!("action")});
    ctx.push_receipt(format!("【执行输出 (v5)】\noutput_id: example\nstart {} end", "x".repeat(12_000)), "example");
    ctx.maybe_compact_history();
    let last = ctx.turns_history.last().unwrap().content.as_str().unwrap();
    assert!(last.contains("start") && last.contains("end") && last.contains("output_id: example"));
    assert!(ctx.history_estimated_tokens() <= ctx.current_budget().max_allowed_history_tokens);
}

#[test]
fn lone_action_and_receipt_use_the_best_representation_that_fits() {
    let instruction = serde_json::from_value(json!({
        "tool": "local_shell", "params": {"command": "echo example"}
    })).unwrap();
    for (max_output, expected) in [(3_200, "full"), (4_096, "excerpt"), (6_850, "handle")] {
        // 原文用例也要在单步入口的 4K 采样阈值内。
        let size = if expected == "full" { 10_000 } else { 12_000 };
        let output = format!("start {} end", "x".repeat(size));
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        ctx.route_limits = vec![(8_000, max_output)];
        ctx.add_step(&instruction, &output, "exact-1", 0);
        let budget = ctx.current_budget();
        assert!(ctx.history_estimated_tokens() <= budget.max_allowed_history_tokens, "{expected}");
        assert_eq!(ctx.turns_history.len(), 2);
        assert_eq!(ctx.turns_history[0].role, "assistant");
        let receipt = ctx.turns_history[1].content.as_str().unwrap();
        assert_eq!(ctx.receipt_refs.get(receipt).unwrap(), &["exact-1"]);
        assert!(receipt.contains("output_id: exact-1"));
        match expected {
            "full" => assert!(receipt.contains(&output)),
            "excerpt" => {
                assert!(receipt.starts_with("【历史工具回执（节选）】"));
                assert!(receipt.contains("start") && receipt.contains("end"));
            }
            _ => assert!(receipt.starts_with("【执行输出精简句柄】")),
        }
        let before = ctx.turns_history.clone();
        ctx.maybe_compact_history();
        assert_eq!(ctx.turns_history, before);
    }
}
