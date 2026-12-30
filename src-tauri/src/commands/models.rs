use crate::db::{
    delete_model_spec_record, get_all_model_specs, upsert_model_spec_record, DbState, Model,
    ModelSpec, Platform,
};
use crate::llm::{model_limit_or_default, DEFAULT_MODEL_CONTEXT_WINDOW, DEFAULT_MODEL_MAX_TOKENS};
use crate::llm::key_pool::{Keys, Routing, cooling_message, retry_after};
use chrono::Utc;
use rusqlite::params;
use serde_json::{json, Value};
use tauri::State;
use uuid::Uuid;

// ==================== PLATFORM COMMANDS ====================

#[tauri::command]
pub async fn get_platform_key_usage(
    state: State<'_, DbState>,
    platform_id: String,
) -> Result<crate::llm::key_pool::Usage, String> {
    let conn = state.reader()?;
    crate::llm::key_pool::usage(&conn, &platform_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_platforms(state: State<'_, DbState>) -> Result<Vec<Platform>, String> {
    let conn = state.reader()?;
    let mut stmt = conn.prepare(
        "SELECT id, name, base_url, api_key, created_at, key_round_robin, shared_rate_limit FROM platforms ORDER BY created_at DESC"
    ).map_err(|e| e.to_string())?;
    let list = stmt
        .query_map([], |row| {
            Ok(Platform {
                id: row.get(0)?,
                name: row.get(1)?,
                base_url: row.get(2)?,
                api_key: row.get(3)?,
                created_at: row.get(4)?,
                key_round_robin: row.get(5)?,
                shared_rate_limit: row.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(list)
}

#[tauri::command]
pub async fn add_platform(
    state: State<'_, DbState>,
    name: String,
    base_url: String,
    api_key: String,
    key_round_robin: Option<bool>,
    shared_rate_limit: Option<bool>,
) -> Result<Platform, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO platforms (id, name, base_url, api_key, created_at, key_round_robin, shared_rate_limit) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, name, base_url, api_key, now, key_round_robin.unwrap_or_default(), shared_rate_limit.unwrap_or_default()],
    ).map_err(|e| e.to_string())?;
    Ok(Platform {
        id,
        name,
        base_url,
        api_key,
        key_round_robin: key_round_robin.unwrap_or_default(),
        shared_rate_limit: shared_rate_limit.unwrap_or_default(),
        created_at: now,
    })
}

#[tauri::command]
pub async fn update_platform(
    state: State<'_, DbState>,
    id: String,
    name: String,
    base_url: String,
    api_key: String,
    key_round_robin: Option<bool>,
    shared_rate_limit: Option<bool>,
) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE platforms SET name=?1, base_url=?2, api_key=?3, key_round_robin=COALESCE(?5,key_round_robin), shared_rate_limit=COALESCE(?6,shared_rate_limit) WHERE id=?4",
        params![name, base_url, api_key, id, key_round_robin, shared_rate_limit],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn delete_platform(state: State<'_, DbState>, id: String) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM platforms WHERE id=?1", params![id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ==================== MODEL COMMANDS ====================

fn normalize_provider_capabilities(raw: String) -> Result<String, String> {
    let normalized = if raw.trim().is_empty() {
        "{}".to_string()
    } else {
        raw
    };
    let value: Value = serde_json::from_str(&normalized)
        .map_err(|error| format!("Provider 能力配置必须是合法 JSON: {}", error))?;
    if !value.is_object() {
        return Err("Provider 能力配置必须是 JSON 对象".to_string());
    }
    Ok(value.to_string())
}

#[tauri::command]
pub async fn get_models(
    state: State<'_, DbState>,
    platform_id: Option<String>,
) -> Result<Vec<Model>, String> {
    let conn = state.reader()?;
    let (query, p): (String, Vec<String>) = if let Some(pid) = platform_id {
        ("SELECT id, platform_id, name, display_name, max_tokens, temperature, enabled, status, latency_ms, context_window, provider_capabilities, request_timeout_secs FROM models WHERE platform_id = ?1 ORDER BY created_at DESC".into(), vec![pid])
    } else {
        ("SELECT id, platform_id, name, display_name, max_tokens, temperature, enabled, status, latency_ms, context_window, provider_capabilities, request_timeout_secs FROM models ORDER BY created_at DESC".into(), vec![])
    };
    let mut stmt = conn.prepare(&query).map_err(|e| e.to_string())?;
    let list = stmt
        .query_map(rusqlite::params_from_iter(p), |row| {
            Ok(Model {
                id: row.get(0)?,
                platform_id: row.get(1)?,
                name: row.get(2)?,
                display_name: row.get(3)?,
                max_tokens: row.get(4)?,
                temperature: row.get(5)?,
                enabled: row.get::<_, i64>(6)? == 1,
                status: row.get(7)?,
                latency_ms: row.get(8)?,
                context_window: row.get(9)?,
                provider_capabilities: row.get(10)?,
                request_timeout_secs: row.get(11)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(list)
}

/// 获取所有模型 + 携带平台信息（用于对话页面的选择器）
#[tauri::command]
pub async fn get_all_models_with_platform(
    state: State<'_, DbState>,
) -> Result<Vec<serde_json::Value>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    Ok(enabled_models(&conn, None)?
        .into_iter()
        .map(|m| {
            json!({
                "id":m.id, "name":m.name, "display_name":m.display_name,
                "platform_id":m.platform_id, "platform_name":m.platform_name,
                "enabled":true, "effort_tiers":m.tiers,
            })
        })
        .collect())
}

/// Shared by the manual picker and Dot. Do not carry credentials, endpoints
/// or raw request patches past this query.
pub(crate) struct EnabledModel {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub platform_id: String,
    pub platform_name: String,
    pub context_window: i64,
    pub tiers: Vec<String>,
}

pub(crate) fn enabled_models(
    conn: &rusqlite::Connection,
    ids: Option<&[&str]>,
) -> Result<Vec<EnabledModel>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT m.id, m.name, m.display_name, m.platform_id, p.name, m.context_window, m.provider_capabilities
         FROM models m JOIN platforms p ON p.id = m.platform_id
         WHERE m.enabled = 1 AND (?1 IS NULL OR m.id IN (SELECT value FROM json_each(?1)))
         ORDER BY p.name, m.name, m.id",
        )
        .map_err(|e| e.to_string())?;
    let list = stmt
        .query_map([ids.map(|keys| json!(keys).to_string())], |row| {
            let profile =
                serde_json::from_str::<Value>(&row.get::<_, String>(6)?).unwrap_or_default();
            Ok(EnabledModel {
                id: row.get(0)?,
                name: row.get(1)?,
                display_name: row.get(2)?,
                platform_id: row.get(3)?,
                platform_name: row.get(4)?,
                context_window: model_limit_or_default(row.get(5)?, DEFAULT_MODEL_CONTEXT_WINDOW),
                tiers: crate::llm::profile_tiers(&profile)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(list)
}

#[tauri::command]
pub async fn add_model(
    state: State<'_, DbState>,
    platform_id: String,
    name: String,
    display_name: String,
) -> Result<Model, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO models (id, platform_id, name, display_name, created_at, max_tokens, context_window)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, platform_id, name, display_name, now, DEFAULT_MODEL_MAX_TOKENS, DEFAULT_MODEL_CONTEXT_WINDOW],
    ).map_err(|e| e.to_string())?;
    Ok(Model {
        id,
        platform_id,
        name,
        display_name,
        max_tokens: DEFAULT_MODEL_MAX_TOKENS,
        temperature: 0.7,
        enabled: true,
        status: "unknown".to_string(),
        latency_ms: 0,
        context_window: DEFAULT_MODEL_CONTEXT_WINDOW,
        provider_capabilities: "{}".to_string(),
        request_timeout_secs: 0,
    })
}

/// Only request settings are editable. Resolve the model, endpoint and keys locally.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRequestDraft {
    provider_capabilities: String,
    max_tokens: i64,
    context_window: i64,
    request_timeout_secs: Option<u32>,
}

impl ModelRequestDraft {
    fn apply(self, config: &mut crate::llm::ModelConfig) -> Result<(), String> {
        config.provider_capabilities = normalize_provider_capabilities(self.provider_capabilities)?;
        if let Some(seconds) = self.request_timeout_secs {
            config.request_timeout_secs = seconds;
        }
        config.max_tokens = model_limit_or_default(self.max_tokens, DEFAULT_MODEL_MAX_TOKENS);
        config.context_window = model_limit_or_default(self.context_window, DEFAULT_MODEL_CONTEXT_WINDOW);
        Ok(())
    }
}

// The webview parses normal IPC numbers as doubles. Keep a verbatim rendering
// for requests containing e.g. a 64-bit seed so copy/preview match the wire.
fn needs_exact_preview(value: &Value) -> bool {
    match value {
        Value::Number(n) => n.as_f64().is_some_and(|v| v.abs() >= 9_007_199_254_740_992.0),
        Value::Array(items) => items.iter().any(needs_exact_preview),
        Value::Object(items) => items.values().any(needs_exact_preview),
        _ => false,
    }
}

#[tauri::command]
pub async fn preview_model_request(
    state: State<'_, DbState>,
    id: String,
    provider_capabilities: String,
    max_tokens: i64,
    context_window: i64,
    request_timeout_secs: Option<u32>,
) -> Result<Value, String> {
    let conn = state.reader()?;
    let mut config = crate::llm::ModelConfig::from_conn_readonly(&conn, &id)?;
    ModelRequestDraft { provider_capabilities, max_tokens, context_window, request_timeout_secs }.apply(&mut config)?;
    let mut preview = config.preview_requests(None);
    let mut exact = serde_json::Map::new();
    if let Some(requests) = preview["requests"].as_object() {
        for (tier, body) in requests {
            if needs_exact_preview(body) {
                let text = serde_json::to_string_pretty(body).map_err(|e| e.to_string())?;
                exact.insert(tier.clone(), Value::String(text));
            }
        }
    }
    if !exact.is_empty() {
        preview["exact_json"] = Value::Object(exact);
    }
    Ok(preview)
}

/// Validate the whole draft before writing. A display-name edit keeps the last probe.
#[tauri::command]
pub async fn update_model(
    state: State<'_, DbState>,
    id: String,
    max_tokens: Option<i64>,
    context_window: Option<i64>,
    display_name: Option<String>,
    provider_capabilities: Option<String>,
    request_timeout_secs: Option<u32>,
) -> Result<bool, String> {
    let profile = provider_capabilities.map(normalize_provider_capabilities).transpose()?;
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let (old_max, old_window, old_profile, old_timeout) = conn.query_row(
        "SELECT max_tokens, context_window, provider_capabilities, request_timeout_secs FROM models WHERE id = ?",
        [&id],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?, row.get::<_, u32>(3)?)),
    ).map_err(|e| e.to_string())?;
    let changed_profile = profile.filter(|p| {
        normalize_provider_capabilities(old_profile).as_ref().ok() != Some(p)
    });
    let changed = max_tokens.is_some_and(|n| n != old_max)
        || context_window.is_some_and(|n| n != old_window)
        || request_timeout_secs.is_some_and(|n| n != old_timeout)
        || changed_profile.is_some();
    conn.execute(
        "UPDATE models SET max_tokens = COALESCE(?1, max_tokens),
            context_window = COALESCE(?2, context_window), display_name = COALESCE(?3, display_name),
            provider_capabilities = COALESCE(?4, provider_capabilities),
            request_timeout_secs = COALESCE(?7, request_timeout_secs),
            status = CASE WHEN ?5 THEN 'unknown' ELSE status END,
            latency_ms = CASE WHEN ?5 THEN 0 ELSE latency_ms END WHERE id = ?6",
        params![max_tokens, context_window, display_name, changed_profile, changed, id, request_timeout_secs],
    ).map_err(|e| e.to_string())?;
    Ok(changed)
}

#[tauri::command]
pub async fn delete_model(state: State<'_, DbState>, id: String) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM models WHERE id=?1", params![id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ==================== MODEL SPECS COMMANDS ====================

#[tauri::command]
pub async fn get_model_specs(state: State<'_, DbState>) -> Result<Vec<ModelSpec>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    get_all_model_specs(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn upsert_model_spec(
    state: State<'_, DbState>,
    id: Option<String>,
    name: String,
    context_window: i64,
    max_tokens: i64,
    supports_thinking: bool,
    default_temperature: f64,
    description: Option<String>,
) -> Result<ModelSpec, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let final_id = id.unwrap_or_else(|| Uuid::new_v4().to_string());
    let now = Utc::now().to_rfc3339();
    let spec = ModelSpec {
        id: final_id,
        name,
        context_window,
        max_tokens,
        supports_thinking,
        default_temperature,
        description: description.unwrap_or_default(),
        created_at: now,
    };
    upsert_model_spec_record(&conn, &spec).map_err(|e| e.to_string())?;
    Ok(spec)
}

#[tauri::command]
pub async fn delete_model_spec(
    state: State<'_, DbState>,
    id_or_name: String,
) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    delete_model_spec_record(&conn, &id_or_name).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn add_model_with_spec(
    state: State<'_, DbState>,
    platform_id: String,
    name: String,
    display_name: String,
    max_tokens: i64,
    temperature: f64,
    context_window: i64,
) -> Result<Model, String> {
    let max_tokens = model_limit_or_default(max_tokens, DEFAULT_MODEL_MAX_TOKENS);
    let context_window = model_limit_or_default(context_window, DEFAULT_MODEL_CONTEXT_WINDOW);
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO models (id, platform_id, name, display_name, max_tokens, temperature, enabled, status, latency_ms, context_window, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 'unknown', 0, ?7, ?8)",
        params![id, platform_id, name, display_name, max_tokens, temperature, context_window, now],
    ).map_err(|e| e.to_string())?;
    Ok(Model {
        id,
        platform_id,
        name,
        display_name,
        max_tokens,
        temperature,
        enabled: true,
        status: "unknown".to_string(),
        latency_ms: 0,
        context_window,
        provider_capabilities: "{}".to_string(),
        request_timeout_secs: 0,
    })
}

#[tauri::command]
pub async fn test_model(
    state: State<'_, DbState>,
    model_id: String,
    draft: Option<ModelRequestDraft>,
    effort: Option<String>,
) -> Result<Value, String> {
    let mut config = crate::llm::ModelConfig::from_db(&state, &model_id)?;
    let effort = effort.as_deref().unwrap_or("auto");
    let saved_test = draft.is_none() && effort == "auto";
    if let Some(draft) = draft {
        draft.apply(&mut config)?;
    }
    let result = config.probe_request(effort).await?;
    if saved_test {
        // An editor test must never affect the saved badge. A list test can
        // finish after a different model profile or endpoint has been saved.
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        let updated = conn.execute(
            "UPDATE models SET status=?1, latency_ms=?2
             WHERE id=?3 AND name=?4 AND temperature=?7
               AND (CASE WHEN max_tokens > 0 THEN max_tokens ELSE ?12 END)=?5
               AND (CASE WHEN context_window > 0 THEN context_window ELSE ?13 END)=?6
               AND provider_capabilities=?8 AND platform_id=?9 AND request_timeout_secs=?14
               AND EXISTS (SELECT 1 FROM platforms WHERE id=?9 AND base_url=?10 AND api_key=?11)",
            params![
                result["status"].as_str(), result["latency_ms"].as_i64(), model_id, config.model_name,
                config.max_tokens, config.context_window, config.temperature, config.provider_capabilities,
                config.routing.platform, config.base_url, config.api_key,
                DEFAULT_MODEL_MAX_TOKENS, DEFAULT_MODEL_CONTEXT_WINDOW, config.request_timeout_secs
            ],
        ).map_err(|e| e.to_string())?;
        if updated == 0 {
            return Err("检测期间配置已变更，本次结果已丢弃，请重新检测。".into());
        }
    }
    Ok(result)
}

// ==================== REMOTE MODEL SYNC & IMPORT ====================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteModelItem {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub exists: bool,
    pub existing_id: Option<String>,
    pub matched_spec_id: Option<String>,
    pub matched_spec_name: Option<String>,
    pub context_window: i64,
    pub max_tokens: i64,
    pub temperature: f64,
    pub supports_thinking: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FetchRemoteModelsResult {
    pub endpoint_url: String,
    pub total: usize,
    pub new_count: usize,
    pub models: Vec<RemoteModelItem>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct ImportRemoteModelPayload {
    pub name: String,
    pub display_name: String,
    #[serde(default)]
    pub context_window: i64,
    #[serde(default)]
    pub max_tokens: i64,
    pub temperature: f64,
    pub provider_capabilities: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportRemoteModelsResult {
    pub added_count: usize,
    pub updated_count: usize,
    pub total_processed: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedRemoteModel {
    id: String,
    context_window: Option<i64>,
    max_tokens: Option<i64>,
}

fn extract_positive_i64(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(n) = v
        .as_i64()
        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
    {
        return (n > 0).then_some(n);
    }
    v.as_str()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&n| n > 0)
}

fn extract_remote_limits(item: &Value) -> (Option<i64>, Option<i64>) {
    let top = item.get("top_provider");
    let context_window = [
        item.get("context_length"),
        item.get("context_window"),
        item.get("max_context_length"),
        item.get("input_token_limit"),
        top.and_then(|tp| tp.get("context_length")),
    ]
    .into_iter()
    .find_map(extract_positive_i64);

    let max_tokens = [
        item.get("max_completion_tokens"),
        item.get("max_output_tokens"),
        item.get("max_tokens"),
        item.get("output_token_limit"),
        top.and_then(|tp| tp.get("max_completion_tokens")),
        top.and_then(|tp| tp.get("max_output_tokens")),
    ]
    .into_iter()
    .find_map(extract_positive_i64);

    (context_window, max_tokens)
}

fn extract_remote_models_from_json(val: &Value) -> Vec<ParsedRemoteModel> {
    let mut raw_items: Vec<ParsedRemoteModel> = Vec::new();

    if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                raw_items.push(ParsedRemoteModel {
                    id: s.trim().to_string(),
                    context_window: None,
                    max_tokens: None,
                });
            } else if let Some(id) = item
                .get("id")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("model"))
                .and_then(|v| v.as_str())
            {
                let (context_window, max_tokens) = extract_remote_limits(item);
                raw_items.push(ParsedRemoteModel {
                    id: id.trim().to_string(),
                    context_window,
                    max_tokens,
                });
            }
        }
    } else if let Some(arr) = val.get("models").and_then(|d| d.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                raw_items.push(ParsedRemoteModel {
                    id: s.trim().to_string(),
                    context_window: None,
                    max_tokens: None,
                });
            } else if let Some(id) = item
                .get("name")
                .or_else(|| item.get("model"))
                .or_else(|| item.get("id"))
                .and_then(|v| v.as_str())
            {
                let (context_window, max_tokens) = extract_remote_limits(item);
                raw_items.push(ParsedRemoteModel {
                    id: id.trim().to_string(),
                    context_window,
                    max_tokens,
                });
            }
        }
    } else if let Some(arr) = val.as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                raw_items.push(ParsedRemoteModel {
                    id: s.trim().to_string(),
                    context_window: None,
                    max_tokens: None,
                });
            } else if let Some(id) = item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
            {
                let (context_window, max_tokens) = extract_remote_limits(item);
                raw_items.push(ParsedRemoteModel {
                    id: id.trim().to_string(),
                    context_window,
                    max_tokens,
                });
            }
        }
    }

    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for item in raw_items {
        if !item.id.is_empty() && seen.insert(item.id.clone()) {
            result.push(item);
        }
    }
    result
}

/// 从远程 OpenAI 兼容接口拉取模型列表，优先使用上游返回的上下文/输出上限，缺省统一为 256k / 16k
#[tauri::command]
pub async fn fetch_remote_models(
    state: State<'_, DbState>,
    platform_id: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
) -> Result<FetchRemoteModelsResult, String> {
    let (eff_base_url, eff_api_key, routing, existing_models) = {
        let conn = state.0.lock().map_err(|e| e.to_string())?;

        let (b_url, a_key, routing) = if let Some(ref pid) = platform_id {
            let mut stmt = conn
                .prepare("SELECT base_url, api_key, key_round_robin, shared_rate_limit FROM platforms WHERE id = ?1")
                .map_err(|e| e.to_string())?;
            stmt.query_row(params![pid], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, Routing {
                    platform: pid.clone(), round_robin: row.get(2)?, shared_limit: row.get(3)?, ..Default::default()
                }))
            })
            .map_err(|e| format!("未找到指定平台: {}", e))?
        } else {
            let b = base_url.ok_or_else(|| "缺少 base_url".to_string())?;
            let k = api_key.unwrap_or_default();
            (b, k, Routing::default())
        };

        let mut existing = std::collections::HashMap::new();
        if let Some(ref pid) = platform_id {
            let mut stmt = conn
                .prepare("SELECT id, name FROM models WHERE platform_id = ?1")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![pid], |row| {
                    Ok((row.get::<_, String>(1)?, row.get::<_, String>(0)?))
                })
                .map_err(|e| e.to_string())?;
            for r in rows.flatten() {
                existing.insert(r.0, r.1);
            }
        }

        (b_url, a_key, routing, existing)
    };

    let clean_base = eff_base_url.trim().trim_end_matches('/');
    let keys = Keys::from_platform(&routing, &eff_base_url, &eff_api_key, clean_base)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .connect_timeout(std::time::Duration::from_secs(8))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/128.0.0.0")
        .build()
        .map_err(|e| e.to_string())?;

    let base_trimmed = if clean_base.ends_with("/chat/completions") {
        clean_base.trim_end_matches("/chat/completions")
    } else if clean_base.ends_with("/models") {
        clean_base.trim_end_matches("/models")
    } else {
        clean_base
    };

    let target_url = format!("{}/models", base_trimmed);

    let mut last_fetch_err = String::new();
    let mut json_val: Option<Value> = None;

    let mut tried = Vec::new();
    for _ in 0..keys.len() {
        let lease = match keys.acquire(&tried, None) {
            Ok(lease) if !tried.contains(&lease.index) => lease,
            Err(wait) if tried.is_empty() => return Err(cooling_message(wait)),
            _ => break,
        };
        tried.push(lease.index);
        let key = lease.key();
        let clean_key = key.trim();
        let auth_header = if clean_key.is_empty() {
            "".to_string()
        } else if clean_key.starts_with("Bearer ") {
            clean_key.to_string()
        } else {
            format!("Bearer {}", clean_key)
        };

        let mut req = client
            .get(&target_url)
            .header("HTTP-Referer", "https://free-api-chat.app")
            .header("X-OpenRouter-Title", "Free API Chat");
        if !auth_header.is_empty() {
            req = req.header("Authorization", &auth_header);
        }

        lease.record_request();
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<Value>().await {
                    Ok(jv) => {
                        json_val = Some(jv);
                        break;
                    }
                    Err(e) => {
                        last_fetch_err = format!("端点 {} 响应解析 JSON 失败: {}", target_url, e);
                    }
                }
            }
            Ok(resp) => {
                let status = resp.status();
                let shared = lease.failure(status.as_u16(),retry_after(&resp));
                let err_text = resp.text().await.unwrap_or_default();
                last_fetch_err = format!(
                    "无法从接口拉取模型列表。端点: {}，HTTP {} 错误: {}",
                    target_url,
                    status.as_u16(),
                    err_text
                );
                if shared || !crate::llm::is_key_rotatable_error(Some(status.as_u16()), &err_text) {
                    break;
                }
            }
            Err(e) => {
                last_fetch_err = format!("请求 {} 失败: {}", target_url, e);
            }
        }
    }

    let json_val = match json_val {
        Some(v) => v,
        None => return Err(last_fetch_err),
    };

    let used_url = target_url;

    let remote_models = extract_remote_models_from_json(&json_val);
    if remote_models.is_empty() {
        return Err(format!(
            "从接口 {} 成功获取响应，但未能解析到任何有效模型标识。",
            used_url
        ));
    }

    let mut items = Vec::new();
    let mut new_count = 0;

    for parsed in remote_models {
        let id = parsed.id;
        let exists = existing_models.contains_key(&id);
        let existing_id = existing_models.get(&id).cloned();
        if !exists {
            new_count += 1;
        }

        let ctx = parsed
            .context_window
            .unwrap_or(DEFAULT_MODEL_CONTEXT_WINDOW);
        let max_tok = parsed.max_tokens.unwrap_or(DEFAULT_MODEL_MAX_TOKENS);
        let disp_name = id.clone();

        items.push(RemoteModelItem {
            id: id.clone(),
            name: id,
            display_name: disp_name,
            exists,
            existing_id,
            matched_spec_id: None,
            matched_spec_name: None,
            context_window: ctx,
            max_tokens: max_tok,
            temperature: 0.7,
            supports_thinking: false,
            description: None,
        });
    }

    Ok(FetchRemoteModelsResult {
        endpoint_url: used_url,
        total: items.len(),
        new_count,
        models: items,
    })
}

/// 批量将远程拉取到的模型写入 / 更新至 SQLite 数据库
#[tauri::command]
pub async fn import_remote_models(
    state: State<'_, DbState>,
    platform_id: String,
    models: Vec<ImportRemoteModelPayload>,
) -> Result<ImportRemoteModelsResult, String> {
    if models.is_empty() {
        return Ok(ImportRemoteModelsResult {
            added_count: 0,
            updated_count: 0,
            total_processed: 0,
        });
    }

    let conn = state.0.lock().map_err(|e| e.to_string())?;

    let mut check_stmt = conn
        .prepare("SELECT id FROM platforms WHERE id = ?1")
        .map_err(|e| e.to_string())?;
    let platform_exists: bool = check_stmt
        .exists(params![platform_id])
        .map_err(|e| e.to_string())?;
    if !platform_exists {
        return Err("所选平台不存在，无法导入模型".to_string());
    }

    let mut added_count = 0;
    let mut updated_count = 0;
    let now = Utc::now().to_rfc3339();

    for m in &models {
        let name = m.name.trim();
        if name.is_empty() {
            continue;
        }
        let disp = if m.display_name.trim().is_empty() {
            name.to_string()
        } else {
            m.display_name.trim().to_string()
        };
        // A catalog refresh has no local request JSON. Only an explicitly
        // supplied profile may replace the saved per-tier settings.
        let prov_cap = m.provider_capabilities.as_deref();

        let mut find_stmt = conn
            .prepare("SELECT id FROM models WHERE platform_id = ?1 AND name = ?2")
            .map_err(|e| e.to_string())?;
        let existing_id: Option<String> = find_stmt
            .query_row(params![platform_id, name], |r| r.get(0))
            .ok();

        if let Some(id) = existing_id {
            conn.execute(
                "UPDATE models SET display_name = ?1,
                 max_tokens = CASE WHEN ?2 > 0 THEN ?2 ELSE max_tokens END, temperature = ?3,
                 context_window = CASE WHEN ?4 > 0 THEN ?4 ELSE context_window END,
                 provider_capabilities = COALESCE(?5, provider_capabilities) WHERE id = ?6",
                params![disp, m.max_tokens, m.temperature, m.context_window, prov_cap, id],
            ).map_err(|e| e.to_string())?;
            updated_count += 1;
        } else {
            let new_id = Uuid::new_v4().to_string();
            let max_tokens = model_limit_or_default(m.max_tokens, DEFAULT_MODEL_MAX_TOKENS);
            let context_window = model_limit_or_default(m.context_window, DEFAULT_MODEL_CONTEXT_WINDOW);
            conn.execute(
                "INSERT INTO models (id, platform_id, name, display_name, max_tokens, temperature, enabled, status, latency_ms, context_window, provider_capabilities, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 'unknown', 0, ?7, ?8, ?9)",
                params![new_id, platform_id, name, disp, max_tokens, m.temperature, context_window, prov_cap.unwrap_or("{}"), now],
            ).map_err(|e| e.to_string())?;
            added_count += 1;
        }
    }

    Ok(ImportRemoteModelsResult {
        added_count,
        updated_count,
        total_processed: added_count + updated_count,
    })
}

#[cfg(test)]
mod probe_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_remote_models_reads_upstream_limits_and_deduplicates() {
        let payload = json!({
            "data": [
                {
                    "id": "model-direct",
                    "context_length": 131072,
                    "max_completion_tokens": 32768
                },
                {
                    "id": "model-top-provider",
                    "top_provider": {
                        "context_length": "1048576",
                        "max_output_tokens": 65536
                    }
                },
                {
                    "id": "model-invalid-limits",
                    "context_window": 0,
                    "max_tokens": -100
                },
                {
                    "id": " model-direct ",
                    "context_length": 999
                }
            ]
        });

        let parsed = extract_remote_models_from_json(&payload);
        assert_eq!(parsed.len(), 3);
        assert_eq!(
            parsed[0],
            ParsedRemoteModel {
                id: "model-direct".to_string(),
                context_window: Some(131072),
                max_tokens: Some(32768),
            }
        );
        assert_eq!(
            parsed[1],
            ParsedRemoteModel {
                id: "model-top-provider".to_string(),
                context_window: Some(1048576),
                max_tokens: Some(65536),
            }
        );
        assert_eq!(
            parsed[2],
            ParsedRemoteModel {
                id: "model-invalid-limits".to_string(),
                context_window: None,
                max_tokens: None,
            }
        );
    }

    #[test]
    fn extract_remote_models_leaves_missing_limits_none_for_256k_16k_default() {
        let payload = json!({
            "data": [
                { "id": "custom-model-a" },
                "custom-model-b"
            ]
        });

        let parsed = extract_remote_models_from_json(&payload);
        assert_eq!(parsed.len(), 2);
        for item in parsed {
            assert_eq!(
                item.context_window.unwrap_or(DEFAULT_MODEL_CONTEXT_WINDOW),
                256_000
            );
            assert_eq!(
                item.max_tokens.unwrap_or(DEFAULT_MODEL_MAX_TOKENS),
                16_384
            );
        }
    }
}
