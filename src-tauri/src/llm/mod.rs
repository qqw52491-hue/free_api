//! LLM 请求基础设施
//!
//! 提供统一的模型配置、HTTP 请求构建、SSE 流式解析等公共能力，
//! 供 Agent (call_llm) 和 Chat (send_chat) 两条路径共用。

use crate::db::DbState;
use futures_util::StreamExt;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use tauri::State;
use tokio::sync::watch;

pub(crate) const DEFAULT_MODEL_MAX_TOKENS: i64 = 16_384;
pub(crate) const DEFAULT_MODEL_CONTEXT_WINDOW: i64 = 256_000;
const MODEL_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";

pub(crate) const CURRENT_MODEL_TOOL_PROMPT: &str = r#"需要确认自己刚才一轮使用的模型时，单独调用 {"tool":"current_model","params":{}}。宿主返回本轮请求的 model_id 和 model_name。"#;

pub(crate) fn current_model_receipt(model_id: Option<&str>, model_name: Option<&str>) -> String {
    json!({ "model_id": model_id, "model_name": model_name }).to_string()
}

/// Default local selector. Only an explicit profile maps this to a wire field.
pub(crate) fn default_effort() -> String {
    "auto".to_string()
}

pub(crate) fn model_limit_or_default(value: i64, default: i64) -> i64 {
    if value > 0 { value } else { default }
}

pub(crate) mod key_pool;
mod capabilities;
pub(crate) use capabilities::{profile_tiers, profile_warnings};

// ========================================================================
// ModelConfig — 从数据库解析的模型配置，含平台适配参数
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    /// SQLite `models.id`：路由唯一标识，避免同名模型跨平台混淆。
    pub model_id: String,
    /// SQLite `platforms.name`：用于日志和评测报告中的实际来源审计。
    pub platform_name: String,
    pub base_url: String,
    pub api_key: String,
    #[serde(skip)]
    pub(crate) routing: key_pool::Routing,
    pub model_name: String,
    pub max_tokens: i64,
    pub temperature: f64,
    pub context_window: i64,
    /// 模型级 provider capability profile（JSON）。空对象表示无额外厂商字段。
    pub provider_capabilities: String,
    /// HTTP 兜底值。未配置模型超时时，各调用方仍沿用自己的默认预算。
    pub timeout_secs: u64,
    /// 模型独立设置，不进入发送给供应商的 JSON。
    #[serde(default)]
    pub request_timeout_secs: u32,
    /// 消息角色规约：-1 未设置（按 base_url 推断）、0 显式接受连续同角色、
    /// 1 显式要求 user/assistant 交替（发送前归并连续同角色消息）。
    pub requires_alternating_roles: i64,
}

impl ModelConfig {
    pub(crate) fn current_model_receipt(&self) -> String {
        current_model_receipt(Some(self.model_id.as_str()), Some(self.model_name.as_str()))
    }

    /// 从数据库查询所选模型和平台的显式配置。
    pub fn from_db(state: &State<'_, DbState>, model_id: &str) -> Result<Self, String> {
        Self::from_db_state(state.inner(), model_id)
    }

    pub fn from_db_state(db: &DbState, model_id: &str) -> Result<Self, String> {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        Self::from_conn(&conn, model_id)
    }

    pub fn from_conn(conn: &rusqlite::Connection, model_id: &str) -> Result<Self, String> {
        // 自愈：滚动迁移可能在旧库或并发启动时尚未补齐。每种缺列只尝试一次，
        // 并保留原始查询错误，避免把数据库故障静默吞掉。
        for _ in 0..=5 {
            match Self::from_conn_readonly(conn, model_id) {
                Ok(result) => return Ok(result),
                Err(error) if error.contains("no such column: m.request_timeout_secs") => {
                    let _ = conn.execute(
                        "ALTER TABLE models ADD COLUMN request_timeout_secs INTEGER NOT NULL DEFAULT 0;",
                        [],
                    );
                }
                Err(error) if error.contains("no such column: m.provider_capabilities") => {
                    let _ = conn.execute(
                        "ALTER TABLE models ADD COLUMN provider_capabilities TEXT NOT NULL DEFAULT '{}';",
                        [],
                    );
                }
                Err(error) if error.contains("no such column: p.requires_alternating_roles") => {
                    let _ = conn.execute(
                        "ALTER TABLE platforms ADD COLUMN requires_alternating_roles INTEGER NOT NULL DEFAULT -1;",
                        [],
                    );
                }
                Err(error) if error.contains("no such column: p.key_round_robin") || error.contains("no such column: p.shared_rate_limit") => {
                    for column in ["key_round_robin", "shared_rate_limit"] {
                        let _ = conn.execute(&format!("ALTER TABLE platforms ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"), []);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Self::from_conn_readonly(conn, model_id)
    }

    pub(crate) fn from_conn_readonly(conn: &rusqlite::Connection, model_id: &str) -> Result<Self, String> {
        let (
            model_id,
            platform_name,
            base_url,
            api_key,
            model_name,
            max_tokens,
            temperature,
            context_window_db,
            provider_capabilities_db,
            requires_alternating_roles_db,
            request_timeout_secs,
            routing,
        ) = {
            let mut stmt = conn
                .prepare(
                    "SELECT m.id, p.name, p.base_url, p.api_key, m.name, m.max_tokens, m.temperature, m.context_window, m.provider_capabilities, p.requires_alternating_roles, p.id, p.key_round_robin, p.shared_rate_limit, m.request_timeout_secs
                     FROM models m JOIN platforms p ON p.id = m.platform_id
                     WHERE m.id = ?1",
                )
                .map_err(|e| e.to_string())?;
            stmt.query_row(params![model_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, f64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, u32>(13)?,
                    key_pool::Routing {
                        platform: row.get(10)?,
                        round_robin: row.get(11)?,
                        shared_limit: row.get(12)?,
                        ..Default::default()
                    },
                ))
            })
            .map_err(|e| format!("模型不存在: {}", e))?
        };

        let is_local = base_url.contains("localhost") || base_url.contains("127.0.0.1");

        let context_window = model_limit_or_default(context_window_db, DEFAULT_MODEL_CONTEXT_WINDOW);
        let timeout_secs = if is_local { 300 } else { 120 };

        Ok(Self {
            model_id,
            platform_name,
            base_url,
            api_key,
            model_name,
            max_tokens: model_limit_or_default(max_tokens, DEFAULT_MODEL_MAX_TOKENS),
            temperature,
            context_window,
            provider_capabilities: provider_capabilities_db,
            timeout_secs,
            request_timeout_secs,
            routing,
            requires_alternating_roles: requires_alternating_roles_db,
        })
    }

    pub(crate) fn request_timeout_or(&self, fallback_secs: u64) -> u64 {
        match self.request_timeout_secs {
            0 => fallback_secs,
            seconds => u64::from(seconds),
        }
    }

    pub(crate) fn http_timeout_secs(&self) -> u64 {
        self.request_timeout_or(self.timeout_secs)
    }

    pub(crate) fn call_budget_ms(&self) -> u64 {
        match self.request_timeout_secs {
            0 => llm_call_total_budget_ms(),
            seconds => u64::from(seconds) * 1000,
        }
    }

    /// 构建 reqwest HTTP 客户端
    pub fn build_client(&self) -> Result<reqwest::Client, String> {
        static HTTP_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();

        // 连接池在模型间共享。每个请求单独选择超时，不让第一个模型决定后续时限。
        let client = HTTP_CLIENT.get_or_init(|| {
            reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(300))
                .connect_timeout(std::time::Duration::from_secs(15))
                .tcp_keepalive(Some(std::time::Duration::from_secs(15)))
                .tcp_nodelay(true)
                .user_agent(MODEL_USER_AGENT)
                .pool_idle_timeout(Some(std::time::Duration::from_secs(90)))
                .build()
                .expect("Failed to build global HTTP client")
        });
        Ok(client.clone())
    }

    /// 构建 OpenAI 兼容的请求体
    pub fn build_body(
        &self,
        messages: &[serde_json::Value],
        reasoning_effort: &str,
    ) -> serde_json::Value {
        self.construct_request(messages, reasoning_effort, &self.provider_profile()).0
    }

    /// Agent 每步都需要携带目标和回执。单次生成最多使用窗口的一半，
    /// 不因供应商给出与窗口等大的输出上限而把历史预算扣成零。
    /// 只修改实际存在的输出字段，不回写模型、不补回明确移除的字段。
    pub(crate) fn agent_request(&self, messages: &[Value], effort: &str) -> (Value, usize) {
        let profile = self.provider_profile();
        let (mut body, _) = self.construct_request(messages, effort, &profile);
        let window = model_limit_or_default(self.context_window, DEFAULT_MODEL_CONTEXT_WINDOW);
        // 对带显式思考预算的请求保留协议要求的输出余量。
        let thinking = body.pointer("/thinking/budget_tokens").and_then(Value::as_i64)
            .filter(|n| *n > 0).map_or(0, |n| n.saturating_add(4096));
        let ceiling = (window / 2).max(1).max(thinking);
        let limit = self.bound_output_fields(&mut body, &profile, effort, ceiling);
        (body, limit)
    }

    /// 归档沿用执行请求的供应商画像和字段映射，输出为非流式正文。
    pub(crate) fn summary_request(&self, messages: &[Value], limit: usize) -> Value {
        let mut config = self.clone();
        config.max_tokens = limit as i64;
        config.temperature = 0.3;
        let profile = config.provider_profile();
        let (mut body, _) = config.construct_request(messages, "auto", &profile);
        // 画像中的显式上限可能覆盖模型默认值。不能让它扩大归档预算。
        let bound = config.bound_output_fields(&mut body, &profile, "auto", config.max_tokens);
        if let Some(obj) = body.as_object_mut() {
            obj.insert("stream".into(), Value::Bool(false));
            obj.remove("stream_options");
            obj.remove("response_format");
            // 执行请求可能开启了大于归档总额的扩展思考。此时不带该可选预算。
            if obj.get("thinking").and_then(|v| v.get("budget_tokens"))
                .and_then(Value::as_u64).is_some_and(|n| n >= bound as u64)
            {
                obj.remove("thinking");
            }
        }
        body
    }

    fn bound_output_fields(&self, body: &mut Value, profile: &Value, effort: &str, ceiling: i64) -> usize {
        let custom = capabilities::token_field(profile, effort);
        let mut largest = 0;
        let mut bound = |field: &mut Value| {
            if let Some(n) = field.as_i64().filter(|n| *n > 0) {
                let limit = n.min(ceiling);
                largest = largest.max(limit);
                if limit < n {
                    *field = json!(limit);
                }
            }
        };
        for key in ["max_tokens", "max_completion_tokens", "max_output_tokens"]
            .into_iter().chain(custom)
        {
            if let Some(value) = body.get_mut(key) {
                bound(value);
            }
        }
        if let Some(value) = body.pointer_mut("/options/num_predict") {
            bound(value);
        }
        model_limit_or_default(largest, model_limit_or_default(self.max_tokens, DEFAULT_MODEL_MAX_TOKENS)) as usize
    }

    pub(crate) fn agent_output_limit(&self, effort: &str) -> usize {
        self.agent_request(&[], effort).1
    }

    /// The model identifier is opaque. Only the selected profile may extend
    /// this body, including on proxies and local OpenAI-compatible endpoints.
    fn construct_request(&self, messages: &[Value], effort: &str, profile: &Value) -> (Value, bool) {
        let mut body = json!({
            "model": self.model_name,
            "messages": messages,
            "max_tokens": model_limit_or_default(self.max_tokens, DEFAULT_MODEL_MAX_TOKENS),
            "temperature": self.temperature,
            "top_p": 1.0,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        let applied = Self::apply_profile(&mut body, effort, profile);
        if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
            for message in messages {
                if let Some(content) = message.get_mut("content") {
                    quote_image_marker(content);
                }
            }
        }
        (body, applied)
    }

    fn provider_profile(&self) -> Value {
        serde_json::from_str(&self.provider_capabilities).unwrap_or(Value::Null)
    }

    /// 将模型级 capability profile 映射到 OpenAI 兼容请求字段。
    /// 支持传统结构化字段与纯 JSON 补丁 (`base` / `tiers` / `remove_fields` / `max_tokens_field`)。
    /// profile 缺失、不是对象或字段无效时安全降级为通用请求，返回 false；成功应用返回 true。
    pub fn apply_provider_capabilities(&self, body: &mut Value, preference: &str) -> bool {
        Self::apply_profile(body, preference, &self.provider_profile())
    }

    fn apply_profile(body: &mut Value, preference: &str, profile: &Value) -> bool {
        if profile.as_object().map(|o| o.is_empty()).unwrap_or(true) {
            return false;
        }
        let mut applied = false;
        // 兼容已显式配置在顶层的输出格式。
        if let Some(response_format) = profile.get("response_format") {
            if let Some(object) = body.as_object_mut() {
                object.insert("response_format".to_string(), response_format.clone());
                applied = true;
            }
        }

        if let Some(thinking) = profile.get("thinking").and_then(Value::as_object) {
            let field = thinking
                .get("field")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("thinking");
            let force_enabled = thinking
                .get("force_enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let enabled = force_enabled || preference != "off";
            let value_key = if enabled {
                "enabled_value"
            } else {
                "disabled_value"
            };
            if let Some(value) = thinking.get(value_key) {
                applied |= set_json_path(body, field, value.clone());
            }
            if enabled {
                if thinking
                    .get("remove_sampling_when_enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    if let Some(object) = body.as_object_mut() {
                        applied |= object.remove("temperature").is_some();
                        applied |= object.remove("top_p").is_some();
                    }
                }
                if let Some(effort) = thinking.get("effort").and_then(Value::as_object) {
                    let effort_field = effort
                        .get("field")
                        .and_then(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or("reasoning_effort");
                    let mapped = effort
                        .get("map")
                        .and_then(Value::as_object)
                        .and_then(|mapping| mapping.get(preference).or_else(|| mapping.get("default")))
                        .cloned()
                        .or_else(|| effort.get("default").cloned());
                    if let Some(value) = mapped {
                        applied |= set_json_path(body, effort_field, value);
                    }
                }
            }
        }

        let target = capabilities::token_field(profile, preference);
        let selected = capabilities::tier(&profile["tiers"], preference);
        if let Some(patch) = profile.get("base") {
            applied |= deep_merge_request_body(body, patch, true);
        }
        if let Some(patch) = selected {
            applied |= deep_merge_request_body(body, patch, true);
        }
        if let Some(object) = body.as_object_mut() {
            if let Some(field) = target {
                // Tier limits override base limits even when they use different spellings.
                let explicit = |patch: &Value| patch.get(field)
                    .or_else(|| patch.get("max_tokens")).cloned();
                let limit = selected.and_then(explicit)
                    .or_else(|| explicit(&profile["base"]))
                    .or_else(|| object.get("max_tokens").cloned())
                    .or_else(|| object.get("max_completion_tokens").cloned());
                if let Some(limit) = limit {
                    object.remove("max_tokens");
                    object.remove("max_completion_tokens");
                    object.insert(field.to_owned(), limit);
                    applied = true;
                }
            }
        }
        applied |= capabilities::remove_fields(body, profile, preference);
        applied
    }

    /// 供评测与诊断日志持久化的脱敏基础地址。
    /// 移除查询串、片段与可能嵌入 URL 的用户信息，绝不记录 API Key。
    pub fn redacted_base_url(&self) -> String {
        let without_query = self.base_url.split('?').next().unwrap_or(&self.base_url);
        let without_fragment = without_query.split('#').next().unwrap_or(without_query);
        if let Some((scheme, rest)) = without_fragment.split_once("://") {
            let host_and_path = rest
                .rsplit_once('@')
                .map(|(_, host_and_path)| host_and_path)
                .unwrap_or(rest);
            format!("{}://{}", scheme, host_and_path)
        } else {
            without_fragment.to_string()
        }
    }
    /// API 端点 URL
    pub fn endpoint_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    /// 解析平台中配置的所有可用 API Key 列表（支持换行、逗号、分号、JSON 数组等分隔）
    pub fn api_keys(&self) -> Vec<String> {
        parse_api_keys(&self.api_key)
    }

    /// 为指定的 API Key 构建认证 HeaderMap
    pub fn auth_headers_for_key(&self, key: &str) -> reqwest::header::HeaderMap {
        let mut headers = reqwest::header::HeaderMap::new();
        let clean_key = key.trim();
        if !clean_key.is_empty() {
            let auth_val = if clean_key.starts_with("Bearer ") {
                clean_key.to_string()
            } else {
                format!("Bearer {}", clean_key)
            };
            headers.insert(
                "Authorization",
                auth_val
                    .parse()
                    .unwrap_or_else(|_| "Bearer invalid".parse().unwrap()),
            );
        }
        headers.insert("HTTP-Referer", "https://free-api-chat.app".parse().unwrap());
        headers.insert("X-OpenRouter-Title", "Free API Chat".parse().unwrap());
        headers
    }

    /// 打印平台检测日志
    pub fn log_platform_info(&self) {
        let keys = self.api_keys();
        if keys.len() > 1 {
            println!(
                "🔑 平台 [{}] 配置了 {} 个 API Key (已启用故障转移)",
                self.platform_name,
                keys.len()
            );
        }
    }
}

/// A fetched chat template can contain DeepSeek's reserved image token as
/// literal text. Quote its full-width bars in the outbound copy only. The
/// escape must survive JSON decoding by the server. Never walk image URLs,
/// attachments, tool arguments, model profiles or the saved source records.
fn quote_image_marker(content: &mut Value) {
    fn quote(text: &mut String) {
        const TOKEN: &str = "<｜deepseek_image｜>";
        if text.contains(TOKEN) {
            *text = text.replace(TOKEN, r"<\uFF5Cdeepseek_image\uFF5C>");
        }
    }
    match content {
        Value::String(text) => quote(text),
        Value::Array(parts) => {
            for part in parts {
                if matches!(part["type"].as_str(), Some("text" | "input_text" | "output_text")) {
                    if let Some(Value::String(text)) = part.get_mut("text") {
                        quote(text);
                    }
                }
            }
        }
        _ => {}
    }
}

fn is_protected_body_key(key: &str) -> bool {
    matches!(key, "model" | "messages" | "stream")
}

fn deep_merge_request_body(target: &mut Value, patch: &Value, is_root: bool) -> bool {
    let (Some(target_obj), Some(patch_obj)) = (target.as_object_mut(), patch.as_object()) else {
        return false;
    };
    let mut applied = false;
    for (k, v) in patch_obj {
        if is_root && is_protected_body_key(k) {
            continue;
        }
        if let Some(existing) = target_obj.get_mut(k) {
            if existing.is_object() && v.is_object() {
                applied |= deep_merge_request_body(existing, v, false);
                continue;
            }
        }
        target_obj.insert(k.clone(), v.clone());
        applied = true;
    }
    applied
}

fn set_json_path(target: &mut Value, path: &str, value: Value) -> bool {
    let segments: Vec<&str> = path
        .split('.')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    let Some(first) = segments.first() else {
        return false;
    };
    if is_protected_body_key(first) {
        return false;
    }

    if !target.is_object() {
        *target = Value::Object(serde_json::Map::new());
    }
    let mut current = target;
    for segment in &segments[..segments.len() - 1] {
        let obj = match current.as_object_mut() {
            Some(o) => o,
            None => return false,
        };
        if !obj.get(*segment).map(|v| v.is_object()).unwrap_or(false) {
            obj.insert((*segment).to_string(), Value::Object(serde_json::Map::new()));
        }
        current = obj.get_mut(*segment).expect("object segment inserted");
    }

    let leaf = segments[segments.len() - 1];
    if let Some(obj) = current.as_object_mut() {
        if let Some(existing) = obj.get_mut(leaf) {
            if existing.is_object() && value.is_object() {
                return deep_merge_request_body(existing, &value, false);
            }
        }
        obj.insert(leaf.to_string(), value);
        return true;
    }
    false
}

/// 解析文本中的所有 API Key 项（支持对象数组结构 [{"key": "...", "enabled": true}]）
mod api_keys;
mod probe;
mod sse;
mod stream;
mod retry;

pub(crate) use api_keys::*;
pub(crate) use sse::*;
pub(crate) use stream::*;
pub(crate) use retry::*;


/// 当 API 未返回 usage 时，粗略估算 Token 用量 (1 token ≈ 3 字符)
pub fn estimate_usage(
    messages: &[serde_json::Value],
    response_len: usize,
    _context_window: i64,
) -> (i64, i64) {
    let est_prompt = (messages
        .iter()
        .map(|m| serde_json::to_string(m).unwrap_or_default().len())
        .sum::<usize>()
        / 3) as i64;
    let est_completion = (response_len / 3) as i64;
    (est_prompt, est_completion)
}

#[cfg(test)]
mod tests;
