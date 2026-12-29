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
            if config.is_ollama {
                assert_eq!(body["options"]["num_ctx"], window);
                assert_eq!(body["options"]["num_predict"], output);
            }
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
            is_ollama: false,
            is_lmstudio: false,
            context_window: 128_000,
            provider_capabilities: "{}".to_string(),
            timeout_secs: 120,
            routing: Default::default(),
            requires_alternating_roles: -1,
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
        local.is_ollama = true;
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
        cfg.provider_capabilities = "{}".into();
        cfg.is_ollama = true;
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
    fn unrelated_profiles_do_not_disable_family_defaults() {
        let mut cfg = config("gpt-5", "https://example.test/v1");
        cfg.max_tokens = 4096;
        let original = cfg.build_body(&[], "off");
        assert_eq!(original["max_completion_tokens"],4096);
        assert!(original.get("temperature").is_none());
        for raw in [
            r#"{"temperature":0.2,"max_tokens":1234}"#,
            r#"{"cache":{"block_size":64},"mid_conversation_system":true}"#,
            r#"{"tiers":{"high":{"temperature":0.2}},"tier_options":{"high":{"remove_fields":["top_p"]}}}"#,
            r#"{"base":{"stream":false},"remove_fields":["messages"],"thinking":{"field":"model","disabled_value":"x"}}"#,
            r#"{"tiers":{"off":[]},"base":{},"remove_fields":["nonexistent"]}"#,
        ] {
            cfg.provider_capabilities = raw.into();
            assert_eq!(cfg.build_body(&[],"off"),original,"{raw}");
            assert_eq!(cfg.preview_requests(Some("off"))["diagnostics"]["off"]["normalization_applied"],true);
        }
        cfg.provider_capabilities = r#"{"foo":"ignored","base":{"stream":false}}"#.into();
        assert_eq!(cfg.preview_requests(None)["warnings"].as_array().unwrap().len(),2);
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
