    use super::ModelConfig;

    #[test]
    fn from_conn_self_heals_missing_platform_capability_column() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        // 老库结构：platforms 没有 requires_alternating_roles 列
        conn.execute_batch(
            "CREATE TABLE platforms (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, base_url TEXT NOT NULL,
                api_key TEXT NOT NULL, created_at TEXT NOT NULL);
             CREATE TABLE models (
                id TEXT PRIMARY KEY, platform_id TEXT NOT NULL, name TEXT NOT NULL,
                max_tokens INTEGER, temperature REAL, context_window INTEGER, enabled INTEGER DEFAULT 1);
             INSERT INTO platforms VALUES ('p1', '火山订阅', 'https://ark.cn-beijing.volces.com/api/coding/v3', 'k', '2026');
             INSERT INTO models VALUES ('m1', 'p1', 'deepseek-v4-pro', 4096, 0.7, 200000, 1);",
        )
        .unwrap();

        // 老代码在这里会报 no such column；自愈后应成功且取默认值 -1
        let cfg = ModelConfig::from_conn(&conn, "m1").expect("缺列时应自愈补列并成功");
        assert_eq!(cfg.requires_alternating_roles, -1);
        assert_eq!(cfg.request_timeout_secs, 0);
        assert_eq!(cfg.http_timeout_secs(), 120);
        assert_eq!(cfg.call_budget_ms(), super::llm_call_total_budget_ms());
        assert!(!cfg.routing.round_robin && !cfg.routing.shared_limit);
        conn.execute("UPDATE platforms SET key_round_robin=1, shared_rate_limit=1", []).unwrap();

        // 列已真实补上：再次查询稳定成功
        let cfg2 = ModelConfig::from_conn(&conn, "m1").unwrap();
        assert!(cfg2.routing.round_robin && cfg2.routing.shared_limit);
        assert_eq!(cfg2.model_name, "deepseek-v4-pro");
    }

    #[test]
    fn missing_model_limits_default_to_16k_output_and_256k_context() {
        let conn = crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap();
        conn.execute_batch(
            "INSERT INTO platforms (id, name, base_url, api_key, created_at) VALUES
                ('remote', 'Remote', 'https://example.test/v1', '', 'now'),
                ('local', 'Local', 'http://localhost:11434/v1', '', 'now');
             INSERT INTO models (id, platform_id, name, display_name, created_at)
                VALUES ('new', 'remote', 'custom-model', 'New', 'now');
             INSERT INTO models (id, platform_id, name, display_name, created_at, max_tokens, context_window) VALUES
                ('unset', 'local', 'custom-model', 'Unset', 'now', 0, 0),
                ('explicit', 'remote', 'custom-model', 'Explicit', 'now', 8192, 128000);",
        ).unwrap();

        for (id, output, window) in [
            ("new", 16_384, 256_000),
            ("unset", 16_384, 256_000),
            ("explicit", 8_192, 128_000),
        ] {
            let config = ModelConfig::from_conn(&conn, id).unwrap();
            assert_eq!((config.max_tokens, config.context_window), (output, window));
            assert_eq!(config.agent_output_limit("auto"), output as usize);
            let body = config.build_body(&[], "auto");
            assert_eq!(body["max_tokens"], output);
            assert!(body.get("options").is_none());
        }
        let stored: (i64, i64) = conn.query_row(
            "SELECT max_tokens, context_window FROM models WHERE id = 'unset'",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(stored, (0, 0));
    }

    fn config(model_name: &str, base_url: &str) -> ModelConfig {
        ModelConfig {
            model_id: "test-model-id".to_string(),
            platform_name: "test-platform".to_string(),
            base_url: base_url.to_string(),
            api_key: "test".to_string(),
            model_name: model_name.to_string(),
            max_tokens: 512,
            temperature: 0.7,
            context_window: 128_000,
            provider_capabilities: "{}".to_string(),
            request_timeout_secs: 0,
            timeout_secs: 120,
            routing: Default::default(),
            requires_alternating_roles: -1,
        }
    }

    #[test]
    fn special_image_marker_is_quoted_only_in_wire_text_across_all_request_types() {
        use serde_json::json;
        let mut cfg = config("custom-route", "http://localhost:8123/v1");
        cfg.provider_capabilities = json!({
            "tiers":{"max":{"thinking":{"type":"enabled"},"reasoning_effort":"max"}}
        }).to_string();
        let marker = "<｜deepseek_image｜>";
        let escaped = r"<\uFF5Cdeepseek_image\uFF5C>";
        let messages = vec![
            json!({"role":"system","content":format!("template: {marker} {marker}")}),
            json!({"role":"user","content":[
                {"type":"text","text":format!("这里是文字 {marker}")},
                {"type":"image_url","image_url":{"url":"data:image/png;base64,QUJD"}},
                {"type":"text","text":"<|deepseek_image|> <image> <｜Assistant｜>"},
                {"type":"file","file":{"filename":marker}}
            ]}),
            json!({"role":"assistant","content":null}),
            json!({"role":"tool","content":marker}),
        ];
        let original = messages.clone();
        let mut expected = original.clone();
        expected[0]["content"] = json!(format!("template: {escaped} {escaped}"));
        expected[1]["content"][0]["text"] = json!(format!("这里是文字 {escaped}"));
        expected[3]["content"] = json!(escaped);
        let agent = cfg.agent_request(&messages, "max").0;
        assert_eq!(agent["reasoning_effort"], "max");
        assert_eq!(agent["thinking"]["type"], "enabled");
        for body in [agent, cfg.build_body(&messages, "max"), cfg.summary_request(&messages, 128)] {
            assert_eq!(body["messages"], json!(expected));
        }
        assert_eq!(original, messages);
        assert_eq!(cfg.build_body(&expected, "auto")["messages"], json!(expected));
    }

    // Advance Tokio only after the local server has the full HTTP request.
    // The transport, timer, and SSE parser are real. No provider is called.
    #[tokio::test]
    async fn model_timeout_replaces_both_the_global_budget_and_the_http_default() {
        use axum::{routing::post, Json, Router};
        use std::sync::Arc;
        use tokio::sync::{watch, Notify};
        use tokio::time::{advance, pause, resume, timeout, Duration};

        for (seconds, elapsed, expect_ok) in [(600, 301, true), (2, 3, false)] {
            let ready = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut cfg = config("fixture", &format!("http://{}/v1", listener.local_addr().unwrap()));
            cfg.timeout_secs = 300;
            cfg.request_timeout_secs = seconds;
            cfg.model_id = uuid::Uuid::new_v4().to_string();
            let received = ready.clone();
            let respond = release.clone();
            let route = post(move |Json(body): Json<serde_json::Value>| async move {
                assert!(body.get("request_timeout_secs").is_none());
                received.notify_one();
                respond.notified().await;
                "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: [DONE]\n\n"
            });
            let server = tokio::spawn(async move {
                axum::serve(listener, Router::new().route("/v1/chat/completions", route)).await.unwrap();
            });
            let (_keep, mut rx) = watch::channel(0u64);
            let call = tokio::spawn(async move {
                super::stream_with_attempt_limit(&cfg, &[], "auto", &mut rx, 1, &mut |_| true)
                    .await.map(|r| r.full_response)
            });
            timeout(Duration::from_secs(5), ready.notified()).await.unwrap();
            pause();
            advance(Duration::from_secs(elapsed)).await;
            for _ in 0..3 { tokio::task::yield_now().await; }
            resume();
            if expect_ok {
                assert!(!call.is_finished(), "600s must outlive the old 240s and 300s limits");
                release.notify_one();
                assert_eq!(timeout(Duration::from_secs(3), call).await.unwrap().unwrap().unwrap(), "done");
            } else {
                let error = timeout(Duration::from_secs(1), call).await.unwrap().unwrap().unwrap_err();
                assert!(error.contains("2s") && !error.contains("unexpected EOF"), "{error}");
            }
            server.abort();
        }
    }

    #[test]
    fn configured_profile_injects_response_format_without_url_matching() {
        let body = with_capabilities(r#"{"response_format":{"type":"json_object"}}"#)
            .build_body(&[], "low");
        assert_eq!(body["response_format"]["type"], "json_object");
    }

    fn with_capabilities(profile: &str) -> ModelConfig {
        let mut config = config("configured-model", "https://example.invalid/v1");
        config.provider_capabilities = profile.to_string();
        config
    }

    #[test]
    fn agent_budget_respects_thinking_and_local_request_fields() {
        let mut cfg = with_capabilities(r#"{
            "max_tokens_field":"max_completion_tokens",
            "base":{"thinking":{"type":"enabled","budget_tokens":70000}}
        }"#);
        cfg.max_tokens = 128_000;
        let (body, limit) = cfg.agent_request(&[], "high");
        assert_eq!(limit, 74_096);
        assert_eq!(body["max_completion_tokens"], limit);
        assert_eq!(body["thinking"]["budget_tokens"], 70_000);
        assert!(body.get("max_tokens").is_none());
        assert_eq!(cfg.build_body(&[], "high")["max_completion_tokens"], 128_000);

        let mut local = config("local", "http://localhost:11434/v1");
        local.provider_capabilities = r#"{"base":{"options":{"num_ctx":128000,"num_predict":128000}}}"#.into();
        local.max_tokens = 128_000;
        let (body, limit) = local.agent_request(&[], "auto");
        assert_eq!(limit, 64_000);
        assert_eq!(body["max_tokens"], limit);
        assert_eq!(body["options"]["num_predict"], limit);
        assert_eq!(body["options"]["num_ctx"], 128_000);
    }

    #[test]
    fn summary_keeps_vendor_fields_but_has_its_own_non_streaming_limit() {
        let mut cfg = with_capabilities(r#"{
            "max_tokens_field":"max_output_tokens",
            "base":{"max_tokens":16384,"thinking":{"type":"enabled","budget_tokens":12000}},
            "remove_fields":["temperature"]
        }"#);
        let body = cfg.summary_request(&[], 750);
        assert_eq!(body["max_output_tokens"], 750);
        assert_eq!(body["stream"], false);
        for key in ["max_tokens", "temperature", "response_format", "stream_options", "thinking"] {
            assert!(body.get(key).is_none(), "{key}");
        }
        assert_eq!(cfg.agent_request(&[], "auto").0["max_output_tokens"], 16384);
        cfg.provider_capabilities = r#"{"base":{"options":{"num_predict":16000}}}"#.into();
        let local = cfg.summary_request(&[], 128);
        assert_eq!(local["options"]["num_predict"], 128);
        assert_eq!(local["max_tokens"], 128);
    }

    #[test]
    fn configured_profile_maps_effort_and_removes_sampling_when_enabled() {
        let profile = r#"{
            "thinking": {
                "field": "thinking",
                "enabled_value": { "type": "enabled" },
                "disabled_value": { "type": "disabled" },
                "remove_sampling_when_enabled": true,
                "effort": {
                    "field": "reasoning_effort",
                    "map": { "auto": "low", "medium": "high", "high": "max" },
                    "default": "high"
                }
            }
        }"#;
        let auto = with_capabilities(profile).build_body(&[], "auto");
        assert_eq!(auto["thinking"]["type"], "enabled");
        assert_eq!(auto["reasoning_effort"], "low");
        assert!(auto.get("temperature").is_none());
        assert!(auto.get("top_p").is_none());

        let high = with_capabilities(profile).build_body(&[], "high");
        assert_eq!(high["reasoning_effort"], "max");

        let off = with_capabilities(profile).build_body(&[], "off");
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off.get("reasoning_effort").is_none());
        assert!(off.get("temperature").is_some());
    }

    #[test]
    fn configured_profile_can_force_thinking_and_keep_ui_high_below_max() {
        let profile = r#"{
            "thinking": {
                "enabled_value": { "type": "enabled" },
                "force_enabled": true,
                "effort": {
                    "map": { "off": "low", "low": "low", "medium": "high", "high": "high", "max": "max", "auto": "high" }
                }
            }
        }"#;
        let high = with_capabilities(profile).build_body(&[], "high");
        assert_eq!(high["thinking"]["type"], "enabled");
        assert_eq!(high["reasoning_effort"], "high");

        let max = with_capabilities(profile).build_body(&[], "max");
        assert_eq!(max["reasoning_effort"], "max");

        let off = with_capabilities(profile).build_body(&[], "off");
        assert_eq!(off["thinking"]["type"], "enabled");
        assert_eq!(off["reasoning_effort"], "low");
    }

    #[test]
    fn unconfigured_models_do_not_receive_vendor_specific_fields() {
        let body = config("gpt-4o-mini", "https://api.openai.com/v1").build_body(&[], "max");
        assert!(body.get("thinking").is_none());
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn pure_json_tiers_base_and_remove_fields_merge_nested_and_protect_core_keys() {
        let profile = r#"{
            "max_tokens_field": "max_completion_tokens",
            "base": {
                "model": "hijacked-model",
                "parallel_tool_calls": true,
                "thinking": { "type": "enabled" }
            },
            "tiers": {
                "off": {
                    "thinking": { "type": "disabled" }
                },
                "high": {
                    "stream": false,
                    "thinking": { "budget_tokens": 16384 }
                },
                "default": {
                    "thinking": { "budget_tokens": 4096 }
                }
            },
            "remove_fields": ["temperature", "top_p", "stream", "messages"]
        }"#;

        let high = with_capabilities(profile).build_body(&[], "high");
        assert_eq!(high["model"], "configured-model");
        assert_eq!(high["stream"], true);
        assert!(high.get("messages").is_some());
        assert_eq!(high["max_completion_tokens"], 512);
        assert!(high.get("max_tokens").is_none());
        assert_eq!(high["parallel_tool_calls"], true);
        assert_eq!(high["thinking"]["type"], "enabled");
        assert_eq!(high["thinking"]["budget_tokens"], 16384);
        assert!(high.get("temperature").is_none());
        assert!(high.get("top_p").is_none());

        let off = with_capabilities(profile).build_body(&[], "off");
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off["thinking"].get("budget_tokens").is_none());

        let auto = with_capabilities(profile).build_body(&[], "auto");
        assert_eq!(auto["thinking"]["type"], "enabled");
        assert_eq!(auto["thinking"]["budget_tokens"], 4096);
    }

    #[test]
    fn legacy_thinking_supports_dot_path_nested_effort_field() {
        let profile = r#"{
            "thinking": {
                "field": "thinking",
                "enabled_value": { "type": "enabled" },
                "disabled_value": { "type": "disabled" },
                "effort": {
                    "field": "thinking.budget_tokens",
                    "map": { "low": 2048, "medium": 8192, "high": 32768 }
                }
            }
        }"#;
        let medium = with_capabilities(profile).build_body(&[], "medium");
        assert_eq!(medium["thinking"]["type"], "enabled");
        assert_eq!(medium["thinking"]["budget_tokens"], 8192);
    }

    #[test]
    fn transient_retry_backoff_is_exponential_but_bounded() {
        use super::transient_retry_backoff_ms;
        assert_eq!(transient_retry_backoff_ms(0), 1_000);
        assert_eq!(transient_retry_backoff_ms(3), 8_000);
        assert_eq!(transient_retry_backoff_ms(4), 15_000);
        assert_eq!(transient_retry_backoff_ms(19), 15_000);
    }

    #[test]
    fn empty_profile_is_identical_across_model_names_endpoints_and_efforts() {
        let sample = ModelConfig::diagnostic_messages();
        for (model, url) in [
            ("gpt-6-2-thinking-wm", "http://127.0.0.1:8320/v1"),
            ("o1-mini", "https://proxy.example/v1"),
            ("o3", "https://proxy.example/v1"),
            ("gpt-4o-mini", "http://localhost:11434/v1"),
            ("claude-opus-4.6", "http://localhost:1234/v1"),
            ("kimi-k3", "https://api.moonshot.cn/v1"),
            ("deepseek-reasoner", "https://example.invalid/v1"),
            ("ordinary", "https://api.sensenova.cn/v1"),
        ] {
            let cfg = config(model, url);
            let expected = serde_json::json!({
                "model":model, "messages":sample, "stream":true,
                "max_tokens":512,"temperature":0.7,"top_p":1.0,
                "stream_options":{"include_usage":true}
            });
            let preview = cfg.preview_requests(None);
            assert_eq!(preview["tiers"], serde_json::json!(["auto"]));
            assert_eq!(preview["requests"]["auto"], expected, "{model}");
            for effort in ["auto","off","high","max","custom"] {
                assert_eq!(cfg.agent_request(&sample,effort).0, expected, "{model}/{effort}");
            }
        }
    }

    #[test]
    fn explicit_profile_wins_even_for_previously_special_names() {
        for model in ["kimi-k3","gpt-6-2-thinking-wm","o3","claude-4-opus","deepseek-r1"] {
            let mut cfg = config(model, "https://api.moonshot.cn/v1");
            cfg.provider_capabilities = r#"{
                "base":{"temperature":0.2,"reasoning_effort":"normal","extra":{"keep":1}},
                "tiers":{"省心":{"extra":{"x":2},"reasoning_effort":"none"},"max":{"reasoning_effort":"xhigh"}},
                "tier_options":{"省心":{"remove_fields":["top_p","messages","stream","model"]}}
            }"#.into();
            let body = cfg.build_body(&[], "省心");
            assert_eq!(body,serde_json::json!({
                "model":model,"messages":[],"stream":true,"stream_options":{"include_usage":true},
                "max_tokens":512,"temperature":0.2,"reasoning_effort":"none","extra":{"keep":1,"x":2}
            }));
            assert_eq!(cfg.build_body(&[], "max")["reasoning_effort"], "xhigh");
            cfg.provider_capabilities = r#"{"max_tokens_field":"max_completion_tokens","response_format":{"type":"json_object"},"remove_fields":["temperature","top_p","reasoning_effort"]}"#.into();
            let preserved = cfg.build_body(&[], "auto");
            assert_eq!(preserved["max_completion_tokens"],512);
            assert_eq!(preserved["response_format"]["type"],"json_object");
            for field in ["temperature","top_p","max_tokens","reasoning_effort","thinking"] {
                assert!(preserved.get(field).is_none(),"{field}");
            }
        }
    }

    #[test]
    fn per_model_tiers_match_preview_and_ignore_non_request_metadata() {
        let cfg = with_capabilities(r#"{
          "tiers":{"default":{"label":1},"max":{"label":2},"bad":1," ":{}},
          "tier_options":{"max":{"remove_fields":["temperature"]},"轻量":{"max_tokens_field":"limit"}},
          "thinking":{"effort":{"map":{"tiny":"001","default":"normal"}}},
          "cache":{"block_size":64}
        }"#);
        let out = cfg.preview_requests(None);
        assert_eq!(out["tiers"], serde_json::json!(["auto","max","轻量","tiny"]));
        assert_eq!(out["requests"]["auto"]["label"],1);
        assert_eq!(out["requests"]["max"]["label"],2);
        assert_eq!(out["requests"]["轻量"]["limit"],512);
        assert_eq!(out["requests"]["tiny"]["reasoning_effort"],"001");
        assert_eq!(out["requests"].as_object().unwrap().len(),4);
        assert!(out["requests"]["auto"].get("cache").is_none());
        assert_eq!(with_capabilities(r#"{"thinking":{"field":"switch","enabled_value":true,"disabled_value":false}}"#)
            .preview_requests(None)["tiers"],serde_json::json!(["auto","off"]));
        let ignored = with_capabilities(r#"{"foo":"ignored","base":{"stream":false}}"#).preview_requests(None);
        assert_eq!(ignored["warnings"].as_array().unwrap().len(),2);
        assert_eq!(ignored["diagnostics"]["auto"]["profile_applied"],false);
    }

    #[test]
    fn options_are_per_tier_and_custom_tiers_are_previewed() {
        let cfg=with_capabilities(r#"{
            "base":{"stop":["before"],"extra":{"keep":1}},
            "max_tokens_field":"max_completion_tokens","remove_fields":["top_p"],
            "tiers":{"extreme":{"max_tokens":333,"extra":{"level":3},"stop":["after"]}},
            "tier_options":{"extreme":{"max_tokens_field":"output_limit","remove_fields":["temperature","stream"]},"off":{"max_tokens_field":"max_tokens"}}
        }"#);
        let result=cfg.preview_requests(None);
        let extra=&result["requests"]["extreme"];
        assert_eq!(extra["output_limit"],333);
        assert_eq!(extra["extra"]["keep"],1);
        assert_eq!(extra["stream"],true);
        assert_eq!(extra["stop"],serde_json::json!(["after"]));
        for k in ["top_p","temperature","max_tokens","max_completion_tokens","tier_options","remove_fields"] {
            assert!(extra.get(k).is_none(),"{k}");
        }
        assert_eq!(result["requests"]["off"]["max_tokens"],512);
        assert_eq!(result["requests"]["auto"]["max_completion_tokens"],512);
        assert!(result["requests"]["auto"].get("temperature").is_some());
        assert_eq!(result["diagnostics"]["extreme"]["token_fields"]["output_limit"],333);
    }

    #[test]
    fn tier_limit_wins_over_base_provider_field() {
        let cfg = with_capabilities(r#"{
            "max_tokens_field":"max_completion_tokens",
            "base":{"max_completion_tokens":5000},
            "tiers":{"low":{"max_tokens":1024}}
        }"#);
        assert_eq!(cfg.build_body(&[], "low")["max_completion_tokens"], 1024);
        assert_eq!(cfg.build_body(&[], "high")["max_completion_tokens"], 5000);
        assert_eq!(cfg.agent_output_limit("low"), 1024);
        assert_eq!(cfg.agent_output_limit("high"), 5000);
        let custom = with_capabilities(r#"{"max_tokens_field":"custom_cap","base":{"custom_cap":24000}}"#);
        assert_eq!(custom.agent_output_limit("auto"), 24000);
    }
