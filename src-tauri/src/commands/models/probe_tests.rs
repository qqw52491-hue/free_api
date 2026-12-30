use super::*;
use axum::{
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use std::sync::{Arc, Mutex};
use tauri::Manager;

const MODEL: &str = "probe-model";
const SAVED: &str = r#"{"tiers":{"auto":{"marker":"saved","temperature":0.15}}}"#;
const KEY: &str = "fixture-test-token";

struct Fixture {
    app: tauri::App<tauri::test::MockRuntime>,
    seen: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let conn = crate::db::init_db(&":memory:".into()).unwrap();
        conn.execute(
            "INSERT INTO platforms (id,name,base_url,api_key,created_at) VALUES ('p','local',?1,?2,'now')",
            params![base,format!("{KEY},second-key-for-fixture")],
        ).unwrap();
        conn.execute(
            "INSERT INTO models (id,platform_id,name,display_name,created_at,max_tokens,temperature,context_window,provider_capabilities,status,latency_ms)
             VALUES (?1,'p','chat-test','before','now',6400,0.75,64000,?2,'offline',81)",
            params![MODEL,SAVED],
        ).unwrap();
        let app = tauri::test::mock_app();
        let db = DbState(Arc::new(Mutex::new(conn)));
        app.manage(db.clone());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let capture = seen.clone();
        // The key pool deliberately randomizes the first key per endpoint.
        let refused = Arc::new(Mutex::new(None));
        let route = post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let capture = capture.clone();
            let db = db.clone();
            let refused = refused.clone();
            async move {
                capture.lock().unwrap().push(body.clone());
                let ok = "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"ok\\\":true}\"}}]}\n\ndata: [DONE]\n\n";
                let (code, text) = match body["marker"].as_str() {
                    Some("proxy-error") => (200, "data: {\"error\":{\"type\":\"upstream_error\",\"message\":\"failed: HTTP 422: invalid quota field fixture-test-token\"}}\n\n"),
                    Some("bad-request") => (400, r#"{"error":{"message":"Unsupported parameter: temperature"}}"#),
                    Some("only-thinking") => (200, "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\ndata: [DONE]\n\n"),
                    Some("non-stream") => (200, r#"{"choices":[{"message":{"content":"有正文"}}]}"#),
                    Some("rotate") => {
                        let auth = &headers["authorization"];
                        let mut first = refused.lock().unwrap();
                        if first.get_or_insert_with(|| auth.clone()) == auth {
                            (401, r#"{"error":{"message":"unauthorized"}}"#)
                        } else {
                            (200, ok)
                        }
                    }
                    Some("timeout-changed") => {
                        db.writer().unwrap().execute("UPDATE models SET request_timeout_secs=750 WHERE id=?1",[MODEL]).unwrap();
                        (200, ok)
                    }
                    Some("changes-during-request") => {
                        db.writer().unwrap().execute("UPDATE models SET max_tokens=5432 WHERE id=?1",[MODEL]).unwrap();
                        (200, ok)
                    }
                    _ => (200, ok),
                };
                (StatusCode::from_u16(code).unwrap(), text)
            }
        });
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/v1/chat/completions", route))
                .await
                .unwrap()
        });
        Self { app, seen, server }
    }

    fn state(&self) -> State<'_, DbState> {
        self.app.state()
    }

    async fn model(&self) -> Model {
        get_models(self.state(), Some("p".into()))
            .await
            .unwrap()
            .remove(0)
    }

    async fn probe(&self, raw: &str, effort: &str) -> Result<Value, String> {
        let draft = serde_json::from_value(json!({
            "maxTokens": 24000, "contextWindow": 256000, "providerCapabilities":raw
        }))
        .unwrap();
        test_model(
            self.state(),
            MODEL.into(),
            Some(draft),
            Some(effort.to_owned()),
        )
        .await
    }
}

#[tokio::test]
async fn saved_catalog_exposes_only_its_tier_names_and_matches_preview() {
    let f = Fixture::start().await;
    for (profile, expected) in [
        (json!({}), json!(["auto"])),
        (
            json!({
                "base":{"private_field":"not-a-picker-label"},
                "tiers":{"快速":{"max_tokens":1024},"default":{"temperature":0.2}},
                "tier_options":{"max":{"remove_fields":["top_p"]}},
            }),
            json!(["auto","快速","max"]),
        ),
    ] {
        let raw = profile.to_string();
        update_model(f.state(), MODEL.into(), None, None, None, Some(raw.clone()), None).await.unwrap();
        let rows = get_all_models_with_platform(f.state()).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["effort_tiers"], expected);
        assert!(rows[0].get("provider_capabilities").is_none());
        assert!(!rows[0].to_string().contains("not-a-picker-label"));
        assert!(!rows[0].to_string().contains(KEY));
        let preview = preview_model_request(f.state(), MODEL.into(), raw, 6400, 64000, None).await.unwrap();
        assert_eq!(preview["tiers"], rows[0]["effort_tiers"]);
    }
    assert!(f.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn preview_and_draft_test_send_identical_requests_for_all_tiers() {
    let f = Fixture::start().await;
    let profile = json!({
        "base":{"marker":"draft","messages":[{"role":"user","content":"do not send"}],"model":"wrong","stream":false},
        "tiers":{"off":{"thinking":false},"high":{"max_tokens":15888},"extra":{"flags":["keep","001"],"seed":9123456789123456789u64}},
        "tier_options":{"high":{"max_tokens_field":"limit","remove_fields":["temperature","top_p"]}},
        "thinking":{"effort":{"field":"level","map":{"custom":"001","default":"normal"}}},
        "cache":{"block_size":128}
    }).to_string();
    let preview = preview_model_request(f.state(), MODEL.into(), profile.clone(), 24000, 256000, None)
        .await
        .unwrap();
    assert!(f.seen.lock().unwrap().is_empty());
    let tiers = preview["tiers"].as_array().unwrap();
    assert_eq!(tiers.len(), 5);
    for (n, tier) in tiers.iter().enumerate() {
        let tier = tier.as_str().unwrap();
        let result = f.probe(&profile, tier).await.unwrap();
        assert_eq!(result["status"], "online");
        assert_eq!(result["reply"], r#"{"ok":true}"#);
        let wire = f.seen.lock().unwrap()[n].clone();
        assert_eq!(wire, preview["requests"][tier]);
        assert_eq!(wire, result["diagnostics"]["payload"]);
        assert_eq!(wire["model"], "chat-test");
        assert_eq!(wire["stream"], true);
        assert_eq!(wire["messages"].as_array().unwrap().len(), 1);
        assert!(!wire.to_string().contains("do not send"));
        assert!(wire.get("cache").is_none());
    }
    assert_eq!(preview["requests"]["high"]["limit"], 15888);
    assert!(preview["exact_json"]["extra"]
        .as_str()
        .unwrap()
        .contains("9123456789123456789"));
    assert!(preview["exact_json"].get("auto").is_none());
    assert_eq!(preview["requests"]["custom"]["level"], "001");
    assert_eq!(preview["requests"]["auto"]["max_tokens"], 24000);
    assert_eq!(f.seen.lock().unwrap().len(), tiers.len());
    let unchanged = f.model().await;
    assert_eq!(unchanged.provider_capabilities, SAVED);
    assert_eq!(
        (
            unchanged.max_tokens,
            unchanged.context_window,
            unchanged.latency_ms
        ),
        (6400, 64000, 81)
    );
    assert_eq!(unchanged.status, "offline");
    let saved = test_model(f.state(), MODEL.into(), None, None)
        .await
        .unwrap();
    assert_eq!(saved["status"], "online");
    let wire = f.seen.lock().unwrap()[tiers.len()].clone();
    assert_eq!(wire["marker"], "saved");
    assert_eq!(wire["max_tokens"], 6400);
    assert_eq!(wire["temperature"], 0.15);
    assert_eq!(f.model().await.status, "online");
}

#[tokio::test]
async fn probe_surfaces_stream_errors_blank_content_and_nonstreaming_replies() {
    let f = Fixture::start().await;
    for (n, marker) in [
        "proxy-error",
        "bad-request",
        "only-thinking",
        "non-stream",
        "rotate",
    ]
    .iter()
    .enumerate()
    {
        let profile =
            json!({"base":{"marker":marker},"response_format":{"type":"json_object"}}).to_string();
        let result = f.probe(&profile, "high").await.unwrap();
        assert!(!result.to_string().contains(KEY));
        let diag = &result["diagnostics"];
        if n < 3 {
            assert_eq!(result["status"], "offline");
        }
        match *marker {
            "proxy-error" => {
                assert_eq!(diag["http_status"], 200);
                assert_eq!(diag["upstream_status"], 422);
                assert_eq!(
                    result["message"],
                    "上游 HTTP 422 · invalid quota field [redacted]"
                );
                assert!(diag["response_body"]
                    .as_str()
                    .unwrap()
                    .contains("failed: HTTP 422"));
            }
            "bad-request" => assert_eq!(diag["http_status"], 400),
            "only-thinking" => assert!(result["message"].as_str().unwrap().contains("正文")),
            "non-stream" => {
                assert_eq!(result["reply"], "有正文");
                assert_eq!(result["warnings"].as_array().unwrap().len(), 2);
            }
            "rotate" => {
                assert_eq!(result["status"], "online");
                assert_eq!(diag["attempts"], 2);
                let seen = f.seen.lock().unwrap();
                assert_eq!(seen[4], seen[5]);
            }
            _ => unreachable!(),
        }
        assert_eq!(f.seen.lock().unwrap().len(), n + 1 + usize::from(n == 4));
    }
    assert_eq!(f.model().await.latency_ms, 81);
}

#[tokio::test]
async fn remote_catalog_refresh_keeps_local_tiers_and_model_timeout() {
    let f = Fixture::start().await;
    let custom = json!({"tiers":{"max":{"reasoning_effort":"max"}}}).to_string();
    update_model(f.state(), MODEL.into(), None, None, None, Some(custom.clone()), Some(600)).await.unwrap();
    let models = serde_json::from_value(json!([
        {"name":"chat-test", "display_name":"updated", "temperature":0.7},
        {"name":"added", "display_name":"new", "temperature":0.7}
    ])).unwrap();
    let result = import_remote_models(f.state(), "p".into(), models).await.unwrap();
    assert_eq!((result.updated_count, result.added_count), (1,1));
    let models = get_models(f.state(), Some("p".into())).await.unwrap();
    let old = models.iter().find(|m| m.id == MODEL).unwrap();
    assert_eq!(old.display_name, "updated");
    assert_eq!(old.request_timeout_secs, 600);
    assert_eq!(old.provider_capabilities,custom);
    let new = models.iter().find(|m| m.name == "added").unwrap();
    assert_eq!(new.request_timeout_secs,0);
    assert_eq!(new.provider_capabilities,"{}");
}

#[tokio::test]
async fn model_timeout_is_local_to_each_model_and_each_draft() {
    let f = Fixture::start().await;
    let other = add_model(f.state(), "p".into(), "another".into(), "other".into()).await.unwrap();
    let load = |id: &str| crate::llm::ModelConfig::from_db(&f.state(), id).unwrap();
    let defaults = load(MODEL);
    assert_eq!(defaults.request_timeout_secs, 0);
    assert_eq!(defaults.http_timeout_secs(), 300);
    assert_eq!(defaults.call_budget_ms(), crate::llm::llm_call_total_budget_ms());
    let body = defaults.build_body(&[], "auto");
    assert!(update_model(f.state(), MODEL.into(), None, None, None, None, Some(600)).await.unwrap());
    let saved = load(MODEL);
    assert_eq!(saved.http_timeout_secs(), 600);
    assert_eq!(saved.call_budget_ms(), 600_000);
    assert_eq!(saved.request_timeout_or(45), 600);
    assert_eq!(saved.build_body(&[], "auto"), body);
    assert_eq!(load(&other.id).request_timeout_secs, 0);
    let rows = get_models(f.state(), None).await.unwrap();
    let row = rows.iter().find(|m| m.id == MODEL).unwrap();
    assert_eq!(row.request_timeout_secs, 600);
    assert_eq!(row.status, "unknown");

    let preview = preview_model_request(f.state(), MODEL.into(), SAVED.into(), 6400, 64000, Some(900)).await.unwrap();
    assert_eq!(preview["http_timeout_secs"], 900);
    assert_eq!(preview["call_budget_secs"], 900);
    assert!(preview["requests"]["auto"].get("request_timeout_secs").is_none());
    let draft = serde_json::from_value(json!({
        "maxTokens":6400, "contextWindow":64000, "providerCapabilities":SAVED, "requestTimeoutSecs":900
    })).unwrap();
    let probe = test_model(f.state(), MODEL.into(), Some(draft), None).await.unwrap();
    assert_eq!(probe["diagnostics"]["http_timeout_secs"], 900);
    assert_eq!(probe["status"], "online");
    assert_eq!(f.seen.lock().unwrap()[0], preview["requests"]["auto"]);
    assert_eq!(load(MODEL).request_timeout_secs, 600);
    assert!(!update_model(f.state(), MODEL.into(), None, None, None, None, Some(600)).await.unwrap());
    let profile = json!({"base":{"marker":"timeout-changed"}}).to_string();
    update_model(f.state(), MODEL.into(), None, None, None, Some(profile), None).await.unwrap();
    assert_eq!(load(MODEL).request_timeout_secs, 600);
    assert!(test_model(f.state(), MODEL.into(), None, None).await.unwrap_err().contains("已变更"));
    assert_eq!(load(MODEL).request_timeout_secs, 750);
    assert!(update_model(f.state(), MODEL.into(), None, None, None, None, Some(0)).await.unwrap());
    assert_eq!(load(MODEL).http_timeout_secs(), defaults.http_timeout_secs());
    assert_eq!(load(MODEL).call_budget_ms(), defaults.call_budget_ms());
}

#[tokio::test]
async fn tier_fields_are_not_limited_to_reasoning_effort_and_preview_flags_duplicate_output_limits() {
    let f = Fixture::start().await;
    let profile = json!({
        "base":{"vendor":{"keep":1},"temperature":0.4},
        "tiers":{
            "max":{"model":"placeholder","messages":[],"stream":false,"max_completion_tokens":2048},
            "custom":{"vendor":{"thinking":{"depth":"max"}},"response_format":{"type":"json_object"}}
        },
        "tier_options":{"custom":{"max_tokens_field":"max_completion_tokens","remove_fields":["top_p"]}}
    });
    let preview = preview_model_request(f.state(), MODEL.into(), profile.to_string(), 6400, 64000, Some(600)).await.unwrap();
    let custom = &preview["requests"]["custom"];
    assert_eq!(custom["vendor"],json!({"keep":1,"thinking":{"depth":"max"}}));
    assert!(custom.get("reasoning_effort").is_none() && custom.get("top_p").is_none());
    assert_eq!(custom["max_completion_tokens"],6400);
    assert!(custom.get("max_tokens").is_none());
    assert_eq!(preview["requests"]["max"]["model"],"chat-test");
    assert_eq!(preview["requests"]["max"]["stream"],true);
    assert_eq!(preview["warnings"].as_array().unwrap().iter()
        .filter(|m| m.as_str().unwrap().contains("同时发送")).count(),1);
    assert!(f.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn invalid_json_is_atomic_and_old_probe_does_not_mark_new_settings_online() {
    let f = Fixture::start().await;
    for bad in ["{invalid", "[]", "null"] {
        assert!(f.probe(bad, "auto").await.is_err());
        assert!(update_model(
            f.state(),
            MODEL.into(),
            Some(888),
            Some(999),
            Some("invalid".into()),
            Some(bad.into()),
            Some(600)
        )
        .await
        .is_err());
    }
    assert!(f.seen.lock().unwrap().is_empty());
    let before = f.model().await;
    assert_eq!(before.display_name, "before");
    assert_eq!(before.max_tokens, 6400);
    assert!(!update_model(
        f.state(),
        MODEL.into(),
        None,
        None,
        Some("renamed".into()),
        Some(SAVED.into()),
        None
    )
    .await
    .unwrap());
    assert_eq!(f.model().await.latency_ms, 81);
    let profile = json!({"base":{"marker":"changes-during-request"}}).to_string();
    assert!(
        update_model(f.state(), MODEL.into(), None, None, None, Some(profile), None)
            .await
            .unwrap()
    );
    assert_eq!(f.model().await.status, "unknown");
    let error = test_model(f.state(), MODEL.into(), None, None)
        .await
        .unwrap_err();
    assert!(error.contains("已变更"));
    let after = f.model().await;
    assert_eq!((after.max_tokens, after.latency_ms), (5432, 0));
    assert_eq!(after.status, "unknown");
}
