//! Model editor / list connectivity test. Use the same first request as chat,
//! without repairing a rejected payload or attaching conversation history.
use super::{
    is_key_rotatable_error,
    key_pool::{cooling_message, retry_after, Keys},
    mask_api_key, process_sse_line,
    sse::stream_api_error,
    stream::SseLines,
    ModelConfig, StreamApiError,
};
use serde_json::{json, Value};
use std::time::Instant;

#[derive(Default)]
struct Reply {
    raw: String,
    content: String,
    error: Option<StreamApiError>,
    non_streaming: bool,
}

async fn read_reply(mut response: reqwest::Response) -> Result<Reply, reqwest::Error> {
    // Keep diagnostics bounded even when a gateway returns an unexpected body.
    const MAX_BYTES: usize = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    let mut lines = SseLines::default();
    let mut reply = Reply::default();
    let mut thinking = String::new();
    let (mut usage, mut finish, mut first_token) = (None, None, None);
    let mut emit = |line: &str| {
        if line
            .strip_prefix("data:")
            .is_some_and(|s| s.trim() == "[DONE]")
        {
            return false;
        }
        process_sse_line(
            line,
            &mut thinking,
            &mut reply.content,
            &mut usage,
            &mut finish,
            &mut first_token,
            &mut |_| true,
        )
        .unwrap_or_else(|error| {
            reply.error = Some(error);
            false
        })
    };
    let mut too_large = false;
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            too_large = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
        if !lines.feed(&chunk, &mut emit) {
            break;
        }
    }
    lines.finish(emit);
    if too_large {
        reply.error = Some(StreamApiError {
            status: None,
            message: "检测响应超过 4 MiB，已停止读取".into(),
        });
        return Ok(reply);
    }
    reply.raw = String::from_utf8_lossy(&bytes).into_owned();
    // Some proxies answer a streaming request with a single JSON envelope.
    if reply.raw.trim_start().starts_with('{') {
        if let Ok(frame) = serde_json::from_str::<Value>(&reply.raw) {
            reply.non_streaming = true;
            reply.error = stream_api_error(&frame);
            reply.content = frame["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or_default()
                .into();
        }
    }
    Ok(reply)
}

impl ModelConfig {
    pub(crate) async fn probe_request(&self, effort: &str) -> Result<Value, String> {
        let client = self.build_client()?;
        let keys = Keys::new(self)?;
        let body = self.build_body(&Self::diagnostic_messages(), effort);
        let mut tried = Vec::new();
        let mut last_result = None;
        let started = Instant::now();
        let secrets = self.api_keys();
        let safe = |mut text: String, limit| {
            for key in &secrets {
                let token = key.strip_prefix("Bearer ").unwrap_or(key).trim();
                if !token.is_empty() {
                    text = text.replace(token, "[redacted]");
                }
            }
            if let Some((pos, _)) = text.char_indices().nth(limit) {
                text.truncate(pos);
                text.push('…');
            }
            text
        };
        for _ in 0..keys.len() {
            let lease = match keys.acquire(&tried, None) {
                Ok(lease) if !tried.contains(&lease.index) => lease,
                Err(wait) if tried.is_empty() => return Err(cooling_message(wait)),
                _ => break,
            };
            tried.push(lease.index);
            let remaining = match self.remaining_http_timeout(started, self.timeout_secs) {
                Ok(remaining) => remaining,
                Err(_) if last_result.is_some() => break,
                Err(error) => return Err(error),
            };
            let key = lease.key();
            let start = Instant::now();
            lease.record_request();
            let mut http_status = None;
            let mut after = None;
            let response = client
                .post(self.endpoint_url())
                .headers(self.auth_headers_for_key(key))
                .timeout(remaining)
                .json(&body)
                .send()
                .await;
            let result = match response {
                Ok(response) => {
                    http_status = Some(response.status().as_u16());
                    after = retry_after(&response);
                    read_reply(response).await
                }
                Err(error) => Err(error),
            };
            let latency = start.elapsed().as_millis() as i64;
            let (reply, network_error) = match result {
                Ok(reply) => (reply, None),
                Err(error) => (
                    Reply::default(),
                    Some(if error.is_timeout() && error.is_connect() {
                        "连接模型接口超时，尚未收到 HTTP 响应".to_owned()
                    } else if error.is_timeout() {
                        format!("模型请求超时（调用上限 {} 秒）", self.http_timeout_secs())
                    } else {
                        safe(error.without_url().to_string(), 512)
                    }),
                ),
            };
            let upstream = reply.error.as_ref().and_then(|e| e.status);
            let failure = http_status.filter(|s| !(200..300).contains(s)).or(upstream);
            let detail = reply
                .error
                .as_ref()
                .map(|e| &e.message)
                .unwrap_or(&reply.raw);
            let error = if let Some(code) = failure {
                let origin = if http_status == Some(code) {
                    ""
                } else {
                    "上游 "
                };
                // A proxy may already include "failed: HTTP 422: ..." in the
                // message. Keep the complete envelope in diagnostics.
                let reason = detail
                    .split_once(&format!("HTTP {code}:"))
                    .map(|(_, reason)| reason.trim())
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or(detail);
                let mut message = format!("{origin}HTTP {code}");
                if !reason.trim().is_empty() {
                    message.push_str(" · ");
                    message.push_str(&safe(reason.to_owned(), 512));
                }
                Some(message)
            } else if let Some(error) = &network_error {
                Some(format!("网络请求失败 · {error}"))
            } else if let Some(error) = &reply.error {
                Some(safe(error.message.clone(), 512))
            } else if reply.content.trim().is_empty() {
                Some("未收到助手正文，请检查接口的流式响应格式。".into())
            } else {
                None
            };
            let online = error.is_none();
            let rotate = if let Some(code) = failure {
                let shared = lease.failure(code, after);
                !shared && code != 422 && is_key_rotatable_error(Some(code), detail)
            } else {
                // A read timeout may happen after the provider already generated a reply.
                network_error.is_some() && http_status.is_none()
            };
            let mut warnings = Vec::new();
            if online {
                lease.success();
                if reply.non_streaming {
                    warnings.push("接口返回了非流式 JSON，流式对话可能收不到正文。");
                }
                if body["response_format"]["type"] == "json_object"
                    && !serde_json::from_str::<Value>(&reply.content).is_ok_and(|v| v.is_object())
                {
                    warnings.push("已要求 JSON 对象，但回复不是有效的 JSON 对象。");
                }
            }
            let auth = if key.is_empty() {
                "None".into()
            } else {
                format!("Bearer {}", mask_api_key(key))
            };
            last_result = Some(json!({
                "status": if online { "online" } else { "offline" },
                "message": error.unwrap_or_else(|| if tried.len() > 1 {
                    format!("连接正常，已切换至第 {} 个 Key", lease.index + 1)
                } else { "连接正常".to_owned() }),
                "latency_ms": latency,
                "reply": safe(reply.content, 512),
                "warnings": warnings,
                "diagnostics": {
                    "endpoint_url": format!("{}/chat/completions", self.redacted_base_url().trim_end_matches('/')),
                    "method": "POST",
                    "headers": {
                        "Authorization": auth, "Content-Type": "application/json",
                        "User-Agent": super::MODEL_USER_AGENT,
                        "HTTP-Referer": "https://free-api-chat.app", "X-OpenRouter-Title": "Free API Chat"
                    },
                    "payload": body, "effort": effort, "http_status": http_status,
                    "http_timeout_secs": self.http_timeout_secs(),
                    "upstream_status": upstream, "response_body": safe(reply.raw, 16384),
                    "raw_error": network_error, "latency_ms": latency,
                    "total_keys_configured": keys.len(), "attempts": tried.len()
                }
            }));
            if !rotate {
                break;
            }
        }
        last_result.ok_or_else(|| "没有可用的 API Key".to_owned())
    }
}
