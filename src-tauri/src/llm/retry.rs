//! 重试编排：暂态退避、速率限制恢复与调用总预算。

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


use super::*;

use super::key_pool::{Keys, cooling_message};


/// 单次暂态请求重试的最大等待时间。上限允许长流程在 429/网络波动时持续恢复，
/// 同时避免 20 次尝试沿用无界指数退避而等待数小时。
const MAX_TRANSIENT_RETRY_BACKOFF_MS: u64 = 15_000;

/// 单次逻辑调用（含全部重试尝试与退避）的总预算。实测端点劣化时单个请求曾在
/// 重试循环中挂起 21 分钟、吃光整个运行预算；此后任何一次调用最多消耗预算即放弃，
/// 由上层按 request_error 处理。ask_human 不经过此路径（等人不发生 LLM 调用），不受影响。
const DEFAULT_LLM_CALL_TOTAL_BUDGET_MS: u64 = 240_000;
const MIN_LLM_CALL_TOTAL_BUDGET_MS: u64 = 5_000;

fn parse_llm_call_total_budget_ms(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .map(|secs| secs.saturating_mul(1000))
        .filter(|ms| *ms >= MIN_LLM_CALL_TOTAL_BUDGET_MS)
        .unwrap_or(DEFAULT_LLM_CALL_TOTAL_BUDGET_MS)
}

pub(crate) fn llm_call_total_budget_ms() -> u64 {
    parse_llm_call_total_budget_ms(std::env::var("FREE_API_LLM_CALL_BUDGET_SECONDS").ok().as_deref())
}

pub(crate) fn transient_retry_backoff_ms(attempt_index: u32) -> u64 {
    let exponent = attempt_index.min(4);
    (1_000u64 * (1u64 << exponent)).min(MAX_TRANSIENT_RETRY_BACKOFF_MS)
}

fn is_rate_limit_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("api 错误 429") || lower.contains("429 too many") || lower.contains("too many requests") || lower.contains("rpm exhausted") || lower.contains("quota")
}

/// The same invalid text can be rejected by HTTP or by a streaming proxy.
pub(crate) fn is_image_placeholder_rejection(error: &str) -> bool {
    (error.starts_with("API 错误 400 ") || error.starts_with("API 错误 (上游流式响应): "))
        && error.contains("unsupported multimodal content: image placeholder token in message text")
}

pub(crate) fn is_unprocessable_request(error: &str) -> bool {
    error.starts_with("API 错误 422 ") || is_image_placeholder_rejection(error)
}

/// 带自动重试与多 Key 故障转移的流式请求。
/// 当遇到 401/402/429、余额不足或限流时，自动切换至该平台下的下一个可用 Key 重试；
/// 全部尝试与退避共享单次调用总预算：预算耗尽立即放弃，避免端点挂起拖垮整个运行。
/// 前后挂槽位健康熔断：连续失败快速失败（llm_breaker），用户中断不计入失败。
pub async fn stream_with_retry<F: FnMut(StreamEvent) -> bool>(
    config: &ModelConfig,
    messages: &[serde_json::Value],
    reasoning_effort: &str,
    interrupt_rx: &mut watch::Receiver<u64>,
    max_retries: u32,
    on_event: &mut F,
) -> Result<StreamResult, String> {
    stream_with_attempt_budget(
        config, &config.build_body(messages, reasoning_effort), interrupt_rx,
        AttemptBudget::KeyMinimum(max_retries), on_event,
    ).await
}

/// 终审等已有明确预算的调用方使用精确上限，不再被 Key 数量或外层重试乘倍。
/// 与普通调用共用原有 Key 轮换、退避、取消、总时限和熔断记账。
pub(crate) async fn stream_with_attempt_limit<F: FnMut(StreamEvent) -> bool>(
    config: &ModelConfig,
    messages: &[serde_json::Value],
    reasoning_effort: &str,
    interrupt_rx: &mut watch::Receiver<u64>,
    max_attempts: u32,
    on_event: &mut F,
) -> Result<StreamResult, String> {
    stream_with_attempt_budget(
        config, &config.build_body(messages, reasoning_effort), interrupt_rx,
        AttemptBudget::Exact(max_attempts), on_event,
    ).await
}

#[derive(Clone, Copy)]
enum AttemptBudget {
    KeyMinimum(u32),
    Exact(u32),
}

impl AttemptBudget {
    fn attempts(self, key_count: usize) -> usize {
        match self {
            Self::KeyMinimum(n) => (n as usize).max(key_count * 2),
            Self::Exact(n) => n.max(1) as usize,
        }
    }
}

async fn stream_with_attempt_budget<F: FnMut(StreamEvent) -> bool>(
    config: &ModelConfig,
    body: &Value,
    interrupt_rx: &mut watch::Receiver<u64>,
    attempt_budget: AttemptBudget,
    on_event: &mut F,
) -> Result<StreamResult, String> {
    if config.api_key.trim().is_empty() {
        return Err(format!("平台 [{}] 当前没有可用或处于启用状态的 API Key", config.platform_name));
    }
    let keys = Keys::new(config)?;
    let slot = crate::llm_breaker::slot_key(&config.platform_name, &config.model_id);

    let budget_ms = config.call_budget_ms();
    let started = tokio::time::Instant::now();
    let budget_exhausted = || {
        format!(
            "单次调用总预算 {}s 耗尽（含重试与Key轮换），已放弃本次调用",
            budget_ms / 1000
        )
    };

    let total_keys = keys.len();
    let mut attempts_made = 0usize;
    let outcome: Result<StreamResult, String> = async {
        let mut last_error = String::new();
        let mut tried = Vec::new();
        let mut preferred = None;
        // 普通调用保留既有 Key 最小机会；终审精确预算则是硬上限。
        let total_attempts_allowed = attempt_budget.attempts(total_keys);

        for attempt_i in 0..total_attempts_allowed {
            let lease = loop {
                match keys.acquire(&tried, preferred) {
                    Ok(lease) => break lease,
                    Err(delay) => {
                        if delay.as_millis() + started.elapsed().as_millis() >= budget_ms as u128 {
                            return Err(format!("{}（实际尝试 {} 次） {}", cooling_message(delay), attempts_made, last_error));
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(delay) => tried.clear(),
                            _ = interrupt_rx.changed() => return Err(STREAM_INTERRUPTED_ERROR.to_string()),
                        }
                    }
                }
            };
            let remaining_ms =
                budget_ms.saturating_sub(started.elapsed().as_millis() as u64);
            if remaining_ms == 0 {
                break;
            }

            if attempts_made == 0 { crate::llm_breaker::gate(&slot)?; }
            let mut failure = None;
            attempts_made += 1;
            let attempt = tokio::time::timeout(
                tokio::time::Duration::from_millis(remaining_ms),
                stream_once_with_key(config, &lease, &mut failure, body, interrupt_rx, on_event),
            )
            .await;

            match attempt {
                Ok(Ok(mut result)) => {
                    lease.success();
                    result.attempt_count = (attempt_i + 1) as u32;
                    return Ok(result);
                }
                Ok(Err(e)) => {
                    if e == STREAM_INTERRUPTED_ERROR {
                        return Err(e);
                    }

                    last_error = e.clone();

                    let status = failure.map(|f| f.0);
                    if status == Some(422) {
                        return Err(format!("{e}\n上游拒绝了请求，请在「模型配置 → 请求预览」中核对当前档位的参数。"));
                    }
                    if status == Some(400) || is_image_placeholder_rejection(&e)
                        || e.contains("API 错误 400") || e.contains("400 Bad Request") {
                        return Err(e);
                    }
                    let rate_limited = status == Some(429) || (status.is_none() && is_rate_limit_error(&e));
                    let shared = if let Some((code, delay)) = failure {
                        lease.failure(code, delay)
                    } else if rate_limited {
                        lease.failure(429, None)
                    } else { false };
                    let rotate = rate_limited || is_key_rotatable_error(status, &e);
                    let index = lease.index;
                    drop(lease);
                    if attempt_i + 1 >= total_attempts_allowed { break; }
                    preferred = (!rotate).then_some(index);
                    if rotate && !tried.contains(&index) { tried.push(index); }
                    let exhausted = !keys.has_untried(&tried);
                    if exhausted || shared { tried.clear(); }
                    // Cooldowns are shared by concurrent requests and rechecked on
                    // acquisition. Never sleep while holding an in-flight slot.
                    let backoff_ms = if rate_limited || matches!(status, Some(401 | 402)) || shared {
                        0
                    } else if rotate && !exhausted {
                        if matches!(status, Some(500..=599)) || e.contains("high demand") { 600 } else { 0 }
                    } else {
                        transient_retry_backoff_ms(attempt_i as u32)
                    };
                    if started.elapsed().as_millis() + backoff_ms as u128 >= budget_ms as u128 {
                        last_error = budget_exhausted();
                        break;
                    }
                    if backoff_ms > 0 {
                        tokio::select! {
                            _ = tokio::time::sleep(tokio::time::Duration::from_millis(backoff_ms)) => (),
                            _ = interrupt_rx.changed() => return Err(STREAM_INTERRUPTED_ERROR.to_string()),
                        }
                    }
                }
                Err(_elapsed) => {
                    if interrupt_rx.has_changed().unwrap_or(false) {
                        return Err(STREAM_INTERRUPTED_ERROR.to_string());
                    }
                    last_error = budget_exhausted();
                    break;
                }
            }
        }

        if last_error.is_empty() {
            last_error = budget_exhausted();
        }

        // 报实际发起的尝试，不把配置值或已轮换 Key 数冒充执行次数。
        Err(format!(
            "LLM 请求最终失败 (实际尝试 {} 次，平台 [{}]): {}",
            attempts_made, config.platform_name, last_error
        ))
    }
    .await;

    match &outcome {
        Ok(_) => crate::llm_breaker::record(&slot, true),
        Err(e) if attempts_made > 0 && e != STREAM_INTERRUPTED_ERROR => crate::llm_breaker::record(&slot, false),
        _ => {}
    }
    outcome
}

/// 韧性重试参数：硬失败后等待端点恢复窗口再重试当前逻辑调用。
/// 等待 = max(熔断剩余冷却, 最小驻留)，封顶上限；期间响应取消信号。
/// 整体仍受任务级看门狗（如评测 60 分钟）约束，不会造成无界挂起。
const RESILIENT_LLM_RETRIES: u32 = 2;
const RESILIENT_MIN_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
const RESILIENT_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(180);

/// 带槽位韧性的流式请求：stream_with_retry 之上再包一层——
/// 传输层彻底失败（含预算耗尽）时，不再把死亡直接交给上层，
/// 而是等端点恢复窗口（熔断冷却/最小驻留）后重试当前逻辑调用，最多 RESILIENT_LLM_RETRIES 次。
/// 实测场景：端点突发故障恰好打在任务尾部（发 finish 前），一次硬失败曾直接判死整个任务。
pub async fn stream_with_resilient_retry<F: FnMut(StreamEvent) -> bool>(
    config: &ModelConfig,
    body: Value,
    interrupt_rx: &mut watch::Receiver<u64>,
    transient_request_retries: u32,
    on_event: &mut F,
) -> Result<StreamResult, String> {
    let slot = crate::llm_breaker::slot_key(&config.platform_name, &config.model_id);
    let mut result = stream_with_attempt_budget(
        config, &body, interrupt_rx, AttemptBudget::KeyMinimum(transient_request_retries),
        on_event,
    )
    .await;
    let mut attempt = 0u32;
    while let Err(err) = &result {
        // 取消和明确的参数拒绝都不等待端点恢复，也不受上游错误正文影响。
        if err == STREAM_INTERRUPTED_ERROR || is_unprocessable_request(err) {
            break;
        }
        // 两类可等待恢复的硬失败：传输层彻底失败（含预算耗尽），以及熔断快速失败
        // （熔断注册表是进程级全局——上一任务打开的闸门不能让下一任务秒死，应等半开窗口）。
        let recoverable = err.contains("LLM 请求最终失败")
            || err.contains("熔断中")
            || err.contains("半开探测");
        if !recoverable {
            break;
        }
        if attempt >= RESILIENT_LLM_RETRIES {
            break;
        }
        attempt += 1;
        let wait = crate::llm_breaker::remaining_cooldown(&slot)
            .unwrap_or_default()
            .max(RESILIENT_MIN_WAIT)
            .min(RESILIENT_MAX_WAIT);
        println!(
            "⏳ [端点韧性] {} 传输层硬失败，等待 {}s 后重试当前步骤模型调用（{}/{}）",
            config.model_name,
            wait.as_secs(),
            attempt,
            RESILIENT_LLM_RETRIES
        );
        let cancelled = tokio::select! {
            _ = tokio::time::sleep(wait) => false,
            _changed = interrupt_rx.changed() => {
                // sender 已销毁＝中断通道失效：按已中断处理，不进入永久挂起。
                true
            }
        };
        if cancelled {
            return Err(STREAM_INTERRUPTED_ERROR.to_string());
        }
        result = stream_with_attempt_budget(
            config, &body, interrupt_rx, AttemptBudget::KeyMinimum(transient_request_retries),
            on_event,
        )
        .await;
    }
    result
}


#[cfg(test)]
mod exact_attempt_tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::{timeout, Duration};

    // Exercise the real HTTP/SSE path without calling a paid provider or touching the DB.
    struct MockEndpoint {
        config: ModelConfig,
        requests: Arc<AtomicUsize>,
        bodies: Arc<std::sync::Mutex<Vec<Value>>>,
        auth: Arc<std::sync::Mutex<Vec<String>>>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for MockEndpoint {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl MockEndpoint {
        async fn start(success_requests: Vec<usize>, failure_status: u16) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let requests = Arc::new(AtomicUsize::new(0));
            let auth = Arc::new(std::sync::Mutex::new(Vec::new()));
            let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sent = bodies.clone();
            let seen = auth.clone();
            let request_counter = requests.clone();
            let server = tokio::spawn(async move {
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 2048];
                    // Consume the complete request before replying, not just its headers.
                    loop {
                        let n = socket.read(&mut buffer).await.unwrap();
                        if n == 0 { break; }
                        request.extend_from_slice(&buffer[..n]);
                        if let Some(header_end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&request[..header_end]);
                            let content_length = headers.lines().find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().unwrap())
                            }).unwrap_or(0);
                            if request.len() >= header_end + 4 + content_length { break; }
                        }
                        assert!(request.len() < 131_072, "unexpected mock request size");
                    }
                    if let Some(start) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        if let Ok(body) = serde_json::from_slice::<Value>(&request[start+4..]) {
                            sent.lock().unwrap().push(body);
                        }
                    }
                    let header = String::from_utf8_lossy(&request).lines().find_map(|line| {
                        let (k,v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("authorization").then(||v.trim().to_owned())
                    }).unwrap_or_default();
                    seen.lock().unwrap().push(header);
                    let index = request_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    let (status, content_type, body) = if success_requests.contains(&index) {
                        let chunk = json!({"choices": [{"delta": {"content": "{\"verdict\":\"approve\"}"}}]});
                        ("200 OK".to_owned(), "text/event-stream", format!("data: {}\n\ndata: [DONE]\n\n", chunk))
                    } else {
                        let body = json!({"error": {"message": if failure_status == 403 {
                            "upstream 403: WAF Block Page; retry after the block window"
                        } else {
                            "invalid request payload: temperature not allowed; unsupported reasoning_effort"
                        }}}).to_string();
                        (format!("{} {}", failure_status, if failure_status == 403 { "Forbidden" } else { "Bad Request" }), "application/json", body)
                    };
                    let retry = if failure_status == 429 && !success_requests.contains(&index) { "Retry-After: 3600\r\n" } else { "" };
                    let response = format!(
                        "HTTP/1.1 {}\r\n{retry}Content-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status, content_type, body.len(), body,
                    );
                    // Cancellation can legitimately close a connection before the reply.
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            });
            Self {
                config: ModelConfig {
                    model_id: uuid::Uuid::new_v4().to_string(),
                    platform_name: "retry-regression".into(),
                    base_url: format!("http://{}/v1", address),
                    api_key: "test-only-key".into(),
                    model_name: "test-model".into(),
                    max_tokens: 512,
                    temperature: 0.7,
                    context_window: 128_000,
                    provider_capabilities: "{}".into(),
                    request_timeout_secs: 0,
                    timeout_secs: 10,
                    routing: Default::default(),
                    requires_alternating_roles: 0,
                },
                requests,
                auth,
                bodies,
                server,
            }
        }

        async fn call(&self, interrupt: &mut watch::Receiver<u64>, limit: u32) -> Result<StreamResult, String> {
            let messages = vec![json!({"role": "user", "content": "review"})];
            let mut on_event = |_: StreamEvent<'_>| true;
            timeout(Duration::from_secs(60), stream_with_attempt_limit(
                &self.config, &messages, "auto", interrupt, limit, &mut on_event,
            )).await.expect("retry test exceeded its watchdog")
        }

        async fn wait_for_first_request(&self) {
            timeout(Duration::from_secs(5), async {
                while self.requests.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }).await.expect("mock did not receive a request");
        }
    }

    #[tokio::test]
    async fn agent_generation_budget_matches_actual_request_including_tier_overrides() {
        let mut e = MockEndpoint::start(vec![1, 2, 3], 400).await;
        e.config.context_window = 256_000;
        e.config.max_tokens = 256_000;
        e.config.provider_capabilities = json!({
            "tiers":{"low":{"max_tokens":65536}, "high":{"max_tokens":262144}},
            "tier_options":{"high":{"max_tokens_field":"custom_limit"}}
        }).to_string();
        let (_sender, mut rx) = watch::channel(0u64);
        let messages = [json!({"role":"user","content":"test"})];
        for (tier, field, expected) in [("auto","max_tokens",128000), ("low","max_tokens",65536),
                                      ("high","custom_limit",128000)] {
            let body = e.config.agent_request(&messages, tier).0;
            stream_with_resilient_retry(&e.config, body, &mut rx, 1, &mut |_| true).await.unwrap();
            let sent = e.bodies.lock().unwrap();
            assert_eq!(sent.last().unwrap()[field], expected);
            assert_eq!(e.config.agent_output_limit(tier), expected);
        }
        assert_eq!(e.config.build_body(&messages, "auto")["max_tokens"], 256000);
    }

    #[tokio::test]
    async fn tier_preview_matches_actual_first_http_bodies() {
        let mut endpoint = MockEndpoint::start(vec![1, 2, 3], 400).await;
        endpoint.config.model_name = "gpt-5".into();
        endpoint.config.max_tokens = 4096;
        endpoint.config.provider_capabilities = json!({
            "tiers":{"off":{},"high":{"thinking":{"level":3}}, "extended":{"flags":["a","b"]}},
            "tier_options":{"high":{"max_tokens_field":"limit","remove_fields":["temperature","top_p"]}},
            "cache":{"block_size":64}
        }).to_string();
        let preview = endpoint.config.preview_requests(None);
        let (_sender,mut rx) = watch::channel(0u64);
        let messages = crate::llm::ModelConfig::diagnostic_messages();
        for (index, effort) in ["off","high","extended"].into_iter().enumerate() {
            stream_with_attempt_limit(&endpoint.config, &messages,effort,&mut rx,1,&mut |_|true).await.unwrap();
            let bodies=endpoint.bodies.lock().unwrap();
            assert_eq!(bodies[index],preview["requests"][effort]);
            assert!(bodies[index].get("cache").is_none());
        }
        assert_eq!(preview["requests"]["high"]["limit"],4096);
        assert_eq!(preview["requests"]["off"]["max_tokens"],4096);
        assert!(preview["requests"]["off"].get("max_completion_tokens").is_none());
    }

    #[tokio::test]
    async fn sticky_sessions_balance_and_switch_on_429_across_models_and_reordering() {
        let mut e = MockEndpoint::start(vec![1,2,3,5,6,7],429).await;
        let (_sender, mut rx) = watch::channel(0u64);
        e.config.api_key = "a,b,c".into();
        for session in ["one","one","two","one"] {
            e.config.routing.session = session.into();
            e.call(&mut rx,3).await.unwrap();
        }
        e.config.model_id.push_str("-other");
        e.config.api_key = "c,b,a".into();
        e.call(&mut rx,1).await.unwrap();
        e.config.routing.session = "new".into();
        e.call(&mut rx,1).await.unwrap();
        let auth = e.auth.lock().unwrap();
        let order = ["Bearer a", "Bearer b", "Bearer c"];
        let start = order.iter().position(|&key| key == auth[0]).unwrap();
        let [a, b, c] = [0, 1, 2].map(|i| order[(start + i) % 3]);
        assert_eq!(auth[..6], [a, a, b, a, c, c]);
        // After reversing the list, skip the cooling key at the next cursor.
        let next = (2 - start) % 3;
        assert_eq!(auth[6], if next == start { c } else { order[next] });
    }

    #[tokio::test]
    async fn shared_retry_after_blocks_other_sessions_and_nonstreaming_requests() {
        let mut e = MockEndpoint::start(vec![],429).await;
        e.config.api_key = "a,b".into();
        e.config.routing.shared_limit = true;
        let (_sender, mut rx) = watch::channel(0u64);
        let err = e.call(&mut rx,4).await.err().unwrap();
        assert!(err.contains("冷却") && err.contains("429"),"{err}");
        e.config.routing.session = "another".into();
        assert!(e.config.post_json(&json!({})).await.unwrap_err().contains("冷却"));
        assert_eq!(e.requests.load(Ordering::SeqCst),1);
    }

    #[tokio::test]
    async fn invalid_key_cools_and_successful_backup_remains_bound() {
        let mut e = MockEndpoint::start(vec![2,3,4],401).await;
        let (_sender, mut rx) = watch::channel(0u64);
        e.config.api_key = "a,b,c".into();
        e.config.routing.session = "one".into();
        e.call(&mut rx,3).await.unwrap();
        e.call(&mut rx,1).await.unwrap();
        e.config.routing.round_robin = true;
        e.call(&mut rx,1).await.unwrap();
        let auth = e.auth.lock().unwrap();
        let order = ["Bearer a", "Bearer b", "Bearer c"];
        let start = order.iter().position(|&key| key == auth[0]).unwrap();
        let [a, b, c] = [0, 1, 2].map(|i| order[(start + i) % 3]);
        assert_eq!(*auth, [a, b, b, c]);
    }

    #[tokio::test]
    async fn usage_tracks_actual_sends_bindings_and_cooldowns_without_exposing_keys() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE platforms(id TEXT,base_url TEXT,api_key TEXT,key_round_robin INTEGER);
            CREATE TABLE chat_sessions(id TEXT,title TEXT);
            INSERT INTO chat_sessions VALUES ('one','测试会话')").unwrap();
        let mut e = MockEndpoint::start(vec![2,3],429).await;
        let raw = json!(["secret-token-1111","secret-token-2222",{"key":"secret-token-3333","enabled":false}]).to_string();
        db.execute("INSERT INTO platforms VALUES ('usage',?1,?2,0)",rusqlite::params![e.config.base_url,raw]).unwrap();
        e.config.api_key = raw;
        e.config.routing.platform = "usage".into();
        e.config.routing.session = "one".into();
        let snapshot = || serde_json::to_value(key_pool::usage(&db,"usage").unwrap()).unwrap();
        assert!(snapshot()["sessions"].as_array().unwrap().is_empty());
        let (_sender,mut rx) = watch::channel(0u64);
        e.call(&mut rx,2).await.unwrap();
        let data = snapshot();
        assert!(!data.to_string().contains("secret-token"));
        let rows = data["keys"].as_array().unwrap();
        let cold = rows.iter().find(|k| k["seconds"].as_u64().unwrap()>0).unwrap();
        let good = rows.iter().find(|k| k["enabled"]==true && k["seconds"]==0).unwrap();
        assert_eq!(cold["calls"],1);
        assert_eq!(good["calls"],1);
        assert_eq!(rows[2]["calls"],0);
        assert_eq!(data["sessions"][0]["title"],"测试会话");
        assert_eq!(data["sessions"][0]["bound"],good["number"]);
        assert_eq!(data["sessions"][0]["last"],good["number"]);
        db.execute("UPDATE platforms SET key_round_robin=1",[]).unwrap();
        e.config.routing.round_robin=true;
        e.config.routing.session="task-child".into();
        e.call(&mut rx,1).await.unwrap();
        let next=snapshot();
        assert_eq!(next["sessions"][0]["id"],"task-child");
        assert!(next["sessions"][0]["bound"].is_null());
        assert_eq!(next["sessions"][0]["last"],good["number"]);
        assert_eq!(next["keys"].as_array().unwrap().iter().map(|k|k["calls"].as_u64().unwrap()).sum::<u64>(),3);
    }

    #[test]
    fn exact_budget_does_not_change_legacy_key_minimum() {
        assert_eq!(AttemptBudget::KeyMinimum(1).attempts(4), 8);
        assert_eq!(AttemptBudget::Exact(6).attempts(4), 6);
        assert_eq!(AttemptBudget::Exact(0).attempts(4), 1);
    }

    #[tokio::test]
    async fn six_attempt_limit_survives_403_and_multiple_keys() {
        let mut endpoint = MockEndpoint::start(vec![], 403).await;
        endpoint.config.api_key = json!(["test-a", "test-b", "test-c", "test-d"]).to_string();
        let (_sender, mut interrupt) = watch::channel(0u64);
        let error = endpoint.call(&mut interrupt, 6).await.err().unwrap();
        assert_eq!(endpoint.requests.load(Ordering::SeqCst), 6);
        assert!(error.contains("实际尝试 6 次"), "{}", error);
        assert!(error.contains("403 Forbidden") && error.contains("WAF Block Page"), "{}", error);
    }

    #[tokio::test]
    async fn success_resets_the_next_requests_attempt_budget() {
        let endpoint = MockEndpoint::start(vec![2, 8], 403).await;
        let (_sender, mut interrupt) = watch::channel(0u64);
        let first = endpoint.call(&mut interrupt, 6).await.unwrap();
        assert_eq!(first.attempt_count, 2);
        let second = endpoint.call(&mut interrupt, 6).await.unwrap();
        assert_eq!(second.attempt_count, 6);
        assert_eq!(endpoint.requests.load(Ordering::SeqCst), 8);
        assert_eq!(second.full_response, "{\"verdict\":\"approve\"}");
    }

    #[tokio::test]
    async fn disabled_retry_is_one_attempt_even_with_multiple_keys() {
        let mut endpoint = MockEndpoint::start(vec![], 403).await;
        endpoint.config.api_key = json!(["test-a", "test-b", "test-c", "test-d"]).to_string();
        let (_sender, mut interrupt) = watch::channel(0u64);
        let error = endpoint.call(&mut interrupt, 1).await.err().unwrap();
        assert_eq!(endpoint.requests.load(Ordering::SeqCst), 1);
        assert!(error.contains("实际尝试 1 次"), "{}", error);
    }

    #[tokio::test]
    async fn cancellation_stops_retry_wait_without_another_request() {
        let endpoint = MockEndpoint::start(vec![], 403).await;
        let (sender, mut interrupt) = watch::channel(0u64);
        let (result, ()) = tokio::join!(endpoint.call(&mut interrupt, 6), async {
            endpoint.wait_for_first_request().await;
            sender.send(1).unwrap();
        });
        assert_eq!(result.err().unwrap(), STREAM_INTERRUPTED_ERROR);
        assert_eq!(endpoint.requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn dropped_interrupt_sender_does_not_hang_retry_wait() {
        let endpoint = MockEndpoint::start(vec![], 403).await;
        let (sender, mut interrupt) = watch::channel(0u64);
        let (result, ()) = tokio::join!(endpoint.call(&mut interrupt, 6), async {
            endpoint.wait_for_first_request().await;
            drop(sender);
        });
        assert_eq!(result.err().unwrap(), STREAM_INTERRUPTED_ERROR);
        assert_eq!(endpoint.requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn direct_http_422_never_rotates_keys_or_retries_the_rejected_body() {
        let endpoint = MockEndpoint::start(vec![2], 422).await;
        let (_sender, mut interrupt) = watch::channel(0u64);
        let error = endpoint.call(&mut interrupt, 6).await.err().unwrap();
        assert!(is_unprocessable_request(&error), "{error}");
        assert_eq!(endpoint.requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn invalid_400_payload_keeps_existing_fast_failure_policy() {
        let mut endpoint = MockEndpoint::start(vec![2], 400).await;
        endpoint.config.provider_capabilities =
            json!({"tiers":{"auto":{"reasoning_effort":"max","temperature":0.25}}}).to_string();
        let (_sender, mut interrupt) = watch::channel(0u64);
        let error = endpoint.call(&mut interrupt, 6).await.err().unwrap();
        assert_eq!(endpoint.requests.load(Ordering::SeqCst), 1);
        assert!(error.contains("API 错误 400"), "{}", error);
        let sent = endpoint.bodies.lock().unwrap();
        assert_eq!(sent[0]["reasoning_effort"], "max");
        assert_eq!(sent[0]["temperature"], 0.25);
    }
}
