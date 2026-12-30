use crate::agent::events::EngineEmit;
use crate::{
    agent::{
        context::{ChatMessage, SandwichContext},
        types::{AgentInstruction, RequestUsageSnapshot, StepExecutionError, TokenUsage, UsageSource},
        utils::{
            extract_json_from_text, normalize_raw_instruction_value,
            repair_json,
        },
    },
    db::DbState,
    llm::{self, ModelConfig, StreamEvent},
};
use serde_json::json;
use tauri::State;
use tokio::sync::watch;

// 将格式约束放在每次模型调用的最后一条消息，避免长系统契约被模型的临时计划文本淹没。
// 它不改变工具参数、会话工作区或任务目标，仅要求最终外层输出可被宿主解析。
pub(crate) const FINAL_JSON_OUTPUT_ANCHOR: &str = "【本轮最终输出】现在直接输出一个合法 JSON 对象。首字符必须是 `{`；单工具在顶层写 tool 和 params，并行用顶层 parallel 数组，只有 params 无法执行。JSON 外不得添加说明文字，也不得用代码围栏包裹整个对象。summary、details 等面向用户的字符串正文可以使用 Markdown（标题、加粗、列表、代码块等）；字符串中的换行、双引号与反斜杠须按 JSON 规则转义。";
const MISSING_TOOL_WITH_PARAMS: &str =
    "指令可执行性校验失败: 已收到顶层 params 对象，缺少可执行入口（tool/action）。";
pub(crate) const DSML_RESPONSE: &str =
    "收到 DSML 工具调用标签，当前接口要求单个 JSON 指令，未执行标签中的操作。";

fn append_final_json_output_anchor(api_values: &mut Vec<serde_json::Value>) {
    api_values.push(json!({
        "role": "user",
        "content": FINAL_JSON_OUTPUT_ANCHOR,
    }));
}

/// 自由文本没有可局部修复的 JSON 候选；应立刻返回外层，让路由器按失败信号选择恢复模型。
/// 这只改变模型恢复顺序，不推断工具、cwd、path 或项目参数。
fn requires_outer_protocol_recovery(final_json_str: &str) -> bool {
    !final_json_str.trim_start().starts_with('{')
}

fn replace_with_isolated_json_repair_context(
    api_values: &mut Vec<serde_json::Value>,
    raw_output: &str,
    parse_error: &str,
) {
    *api_values = vec![
        json!({
            "role": "system",
            "content": "You repair only the outer AgentInstruction JSON protocol. Preserve the intended action and arguments; do not introduce a new task, tool, path, cwd, or project parameter.",
        }),
        json!({
            "role": "user",
            "content": format!(
                "The candidate below did not satisfy the AgentInstruction JSON contract. Return only one corrected JSON object.\n\nParse error: {}\n\nCandidate:\n{}",
                parse_error, raw_output
            ),
        }),
    ];
    append_final_json_output_anchor(api_values);
}

pub(crate) fn instruction_recovery_feedback(error: &str) -> String {
    if error == DSML_RESPONSE {
        r#"上一次返回的是 DSML 标签，未执行任何操作。请根据当前任务重新生成下一步，直接在正文输出一个 JSON 对象。单项形如 {"tool":"工具名","params":{}}，多项形如 {"parallel":[{"tool":"工具名","params":{}}]}。不要调用原生工具，不要输出标签或代码围栏。"#.into()
    } else if error.starts_with("[output_incomplete]") {
        format!("上一轮没有获得完整可执行的正式回复，本次响应未执行（{}）。保留此前已完成的工作，只提交下一项必要操作的完整 JSON；长脚本可以拆成较小的写入操作，不必重新规划整个任务。", error)
    } else if error.contains("{\"tool\":\"finish\"") {
        format!("上一轮指令未通过协议校验，本次响应未执行（{}）。请直接返回包含合法 \"tool\" 与 \"params\" 的完整 JSON 对象。", error)
    } else if error == MISSING_TOOL_WITH_PARAMS {
        "上一轮 JSON 已有顶层 params，但缺少工具名，指令未执行。请返回包含 tool 和 params 的完整正确指令。".to_owned()
    } else {
        format!("上一轮指令未通过协议校验，本次响应未执行（{}）。请按系统契约返回一个完整、可执行的 JSON 指令。", error)
    }
}

fn parse_instruction_response(content: &str, thinking: &str, finish_reason: Option<&str>) -> Result<AgentInstruction, String> {
    if matches!(finish_reason, Some("length" | "max_tokens")) {
        return Err(format!("[output_incomplete] 供应商报告输出达到上限（finish_reason={}）；未执行截断响应。", finish_reason.unwrap()));
    }
    if content.trim().is_empty() {
        return Err(format!("[output_incomplete] 正式回复为空；收到 {} 字符思考文本，思考文本不能作为工具指令。", thinking.chars().count()));
    }
    // Never let JSON extraction promote an argument in a foreign tool call
    // to a standalone instruction. The raw response stays in the audit log.
    if crate::agent::protocol::dsml::outside_json(content) {
        return Err(DSML_RESPONSE.into());
    }
    let candidate = extract_json_from_text(content).unwrap_or_else(|| content.to_owned());
    parse_executable_instruction(&candidate)
}

/// Only the immediately preceding complete, unambiguous envelope is eligible.
/// Neither history nor a partial script can supply the missing instruction.
fn repairable_envelope(raw: &str) -> Option<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let map = v.as_object()?;
    if !v["params"].is_object() || v["params"].get("tool").is_some()
        || ["tool", "action", "args", "command", "commands", "parallel", "plan_tree"]
            .iter().any(|k| map.contains_key(*k))
    {
        return None;
    }
    Some(v)
}

fn attach_repair_tool(mut original: serde_json::Value, reply: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(reply).ok()?;
    let tool = v.get("tool")?.as_str()?.trim();
    if v.as_object()?.len() != 1 || tool.is_empty() {
        return None;
    }
    original["tool"] = json!(tool);
    Some(original.to_string())
}

fn append_repair_candidate(messages: &mut Vec<serde_json::Value>, text: &str, reason: Option<&str>) {
    if !matches!(reason, Some("length" | "max_tokens")) && !text.trim().is_empty() {
        messages.push(json!({"role":"assistant","content":text}));
    }
}

fn append_json_regeneration_feedback(api_values: &mut Vec<serde_json::Value>, parse_error: &str) {
    api_values.push(json!({
        "role": "user",
        "content": instruction_recovery_feedback(parse_error),
    }));
    // 只差工具名时，把精准的补正要求留在最后，已包含完整 JSON 输出要求。
    if parse_error != MISSING_TOOL_WITH_PARAMS {
        append_final_json_output_anchor(api_values);
    }
}

fn exhausted_instruction_recovery(failures: &[String]) -> StepExecutionError {
    StepExecutionError::InstructionRecoveryExhausted {
        attempts: failures.len(),
        reason: failures
            .iter()
            .enumerate()
            .map(|(index, reason)| format!("第 {} 次：{reason}", index + 1))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn bare_review_payload_hint(value: &serde_json::Value) -> Option<&'static str> {
    let obj = value.as_object()?;
    let is_final_verdict = obj.contains_key("verdict")
        && (obj.contains_key("blocking_issues")
            || obj.contains_key("correction_issues")
            || obj.contains_key("nit_issues")
            || obj.contains_key("summary")
            || obj.contains_key("score"));
    let is_child_findings = obj.contains_key("findings")
        && (obj.contains_key("decision")
            || obj.contains_key("confidence")
            || obj.contains_key("evidence_refs")
            || obj.contains_key("missing_evidence"));
    (is_final_verdict || is_child_findings).then_some(
        "AgentInstruction 缺少可执行入口（tool/action）：检测到顶层直接输出了审查结果字段（verdict/findings），宿主不会把裸结果对象视为完成动作；本次未提交任何审查结果。若已完成审查，请将完整结果字段放进 {\"tool\":\"finish\",\"params\":{...}} 重新提交；若需继续取证，请输出 {\"tool\":\"取证工具名\",\"params\":{...}}。",
    )
}

/// 将模型文本转换为“可执行”的 AgentInstruction。
/// JSON 语法、serde 结构与可执行形状三层都通过，才允许进入主循环。
/// 失败统一返回到既有 regeneration feedback，不能默默退化为 `core` 动作。
fn parse_executable_instruction(final_json_str: &str) -> Result<AgentInstruction, String> {
    let json_to_parse = repair_json(final_json_str).unwrap_or_else(|| final_json_str.to_string());
    let mut value: serde_json::Value = serde_json::from_str(&json_to_parse)
        .map_err(|error| format!("基础 JSON 语法错误: {}", error))?;
    // Only a scoped ledger read has this exact shape. Keep permission and
    // session checks in the normal dispatcher; never infer shell execution.
    if value.get("tool").is_none() && value.get("action").is_none()
        && value.as_object().is_some_and(|m| m.keys().all(|k| matches!(k.as_str(),
            "params" | "description" | "plan_title" | "plan_id" | "thought" | "reflection")))
        && value["params"].as_object().is_some_and(|p| {
            ["output_id", "branch_id"].iter().all(|k| p.get(*k).and_then(|v| v.as_str()).is_some_and(|s| !s.trim().is_empty()))
                && p.keys().all(|k| matches!(k.as_str(), "output_id" | "branch_id" | "offset" | "limit"))
        })
    {
        value["tool"] = json!("get_step_output");
    }
    normalize_raw_instruction_value(&mut value);
    normalize_completion_state_updates(&mut value);
    validate_instruction_todo_ids(&mut value)?;
    let review_hint = bare_review_payload_hint(&value);
    let mut instruction: AgentInstruction =
        serde_json::from_value(value).map_err(|error| format!("数据结构转换失败: {}", error))?;
    instruction.validate_executable_shape().map_err(|error| {
        if let Some(hint) = review_hint {
            hint.to_owned()
        } else if instruction.params.as_ref().is_some_and(serde_json::Value::is_object) {
            MISSING_TOOL_WITH_PARAMS.to_owned()
        } else {
            format!("指令可执行性校验失败: {}", error)
        }
    })?;
    // submit_plan / prepare_finish 与工具调用混发：在进入主循环前就地丢弃夹带的工具入口（不执行），
    // 下游写前门/审计台账都只会看到纯状态动作，免整轮打回重发。
    instruction.strip_entry_when_status_action();
    Ok(instruction)
}

/// 仅为宿主交付入口接收嵌套的协议状态更新，普通工具的参数保持原义。
/// 顶层字段显式存在时优先（包括 []），不从嵌套参数补写或覆盖。
fn normalize_completion_state_updates(value: &mut serde_json::Value) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    let completion_entry = ["tool", "action"].iter().any(|key| {
        map.get(*key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("finish") || name.eq_ignore_ascii_case("prepare_finish")
            })
    }) || map
        .get("prepare_finish")
        .is_some_and(serde_json::Value::is_object);
    if !completion_entry {
        return;
    }
    let nested = map
        .get("prepare_finish")
        .filter(|v| v.is_object())
        .or_else(|| map.get("command").filter(|v| v.is_object()))
        .or_else(|| map.get("params").filter(|v| v.is_object()))
        .cloned();
    if let Some(nested) = nested {
        for field in [
            "todo_update",
            "review_contract_update",
            "change_verification_update",
        ] {
            if !map.contains_key(field) {
                if let Some(update) = nested.get(field) {
                    map.insert(field.into(), update.clone());
                }
            }
        }
    }
}

/// 模型提交的 ID 不得悄悄变成 0；旧检查点仍用兼容反序列化，不因此无法恢复。
fn validate_instruction_todo_ids(value: &mut serde_json::Value) -> Result<(), String> {
    let Some(updates) = value.get_mut("todo_update") else {
        return Ok(());
    };
    if let Some(text) = updates.as_str() {
        *updates = serde_json::from_str(text)
            .map_err(|e| format!("todo_update 字符串不是合法 JSON 数组：{e}"))?;
    }
    if updates.is_null() {
        *updates = json!([]);
    }
    let updates = updates.as_array_mut().ok_or("todo_update 必须为数组")?;
    let mut ids = std::collections::HashSet::new();
    for (index, item) in updates.iter_mut().enumerate() {
        let object = item
            .as_object_mut()
            .ok_or_else(|| format!("todo_update[{index}] 必须为对象"))?;
        let id = object.get("id").and_then(crate::agent::types::TodoItem::parse_input_id)
            .ok_or_else(|| format!("todo_update[{index}].id 缺失或格式错误：必须为非负整数、数字字符串或 #数字，不能默认归为 0"))?;
        if !ids.insert(id) {
            return Err(format!(
                "todo_update[{index}].id={id} 重复；同一批更新每个 ID 只能出现一次"
            ));
        }
        object.insert("id".into(), json!(id));
    }
    Ok(())
}

/// 打印发送给模型的消息概况（调试用）
pub fn print_debug_messages(api_messages: &[ChatMessage]) {
    println!("═══════════════════════════════════════════");
    println!(
        "📤 [DEBUG] 发送给模型的消息列表 (共 {} 条):",
        api_messages.len()
    );
    for (i, msg) in api_messages.iter().enumerate() {
        let content_str = match &msg.content {
            serde_json::Value::String(s) => s.clone(),
            other => crate::agent::review_visual::forwarded_label(other)
                .map(str::to_owned)
                .unwrap_or_else(|| other.to_string()),
        };
        let char_count = content_str.len();
        let preview: String = content_str.chars().take(120).collect();
        println!(
            "  [{}] role={}, chars={}, preview: {}...",
            i, msg.role, char_count, preview
        );
    }
    println!("═══════════════════════════════════════════");
}

/// 将上下文与 LLM 交互记录写入文件（包含完整 Prompt、思考过程、原始返回、Token 真实用量与报错原因，方便离线精准复盘）
pub fn log_llm_exchange_to_file(
    session_id: &str,
    step_id: usize,
    try_index: usize,
    model_config: &ModelConfig,
    api_messages: &[serde_json::Value],
    thinking_text: &str,
    raw_response: &str,
    token_usage: Option<&TokenUsage>,
    status: &str,
    error: Option<&str>,
    finish_reason: Option<&str>,
) {
    let usage_val = token_usage.map(|u| {
        serde_json::json!({
            "prompt_tokens": u.prompt_tokens,
            "completion_tokens": u.completion_tokens,
            "total_tokens": u.total_tokens,
            "cached_tokens": u.cached_tokens,
            "cache_hit_rate": u.cache_hit_rate,
            "context_window": u.context_window,
            "usage_percent": u.usage_percent,
            "ttft_ms": u.ttft_ms,
            "total_duration_ms": u.total_duration_ms,
            "tokens_per_second": u.tokens_per_second,
            "summary": u.summary(),
        })
    });

    let mut log_data = serde_json::json!({
        "step_id": step_id,
        "try_index": try_index,
        "model": &model_config.model_name,
        "model_id": &model_config.model_id,
        "platform_name": &model_config.platform_name,
        "base_url": model_config.redacted_base_url(),
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "usage": usage_val,
        "parse_status": status,
        "finish_reason": finish_reason,
        "response_error": error,
        "parse_error": if status == "parse_error" { error } else { None },
        "request_error": if status == "request_error" { error } else { None },
        "thinking_text": thinking_text,
        "raw_response": raw_response,
        "messages_sent_to_model": api_messages,
    });

    // Do not duplicate the executor's image data in each reviewer's debug archive.
    if let Some(messages) = log_data["messages_sent_to_model"].as_array_mut() {
        for message in messages {
            if let Some(label) = crate::agent::review_visual::forwarded_label(&message["content"]) {
                message["content"] = serde_json::Value::String(format!("{label}（审查附图已省略）"));
            }
        }
    }
    if let Err(err) = super::exchange_logs::append(session_id, &log_data) {
        eprintln!("模型交互日志写入失败: {err}");
    }
}

fn usage_for_request(
    model_config: &ModelConfig,
    api_messages: &[serde_json::Value],
    result: &llm::StreamResult,
) -> (TokenUsage, UsageSource) {
    let (prompt, completion, cached, source) = match result.usage.filter(|usage| usage.has_reported_totals()) {
        Some(raw) => (raw.prompt_tokens, raw.completion_tokens, raw.cached_tokens, UsageSource::Provider),
        None => {
            let (prompt, completion) = llm::estimate_usage(
                api_messages, result.full_response.len(), model_config.context_window,
            );
            (prompt, completion, 0, UsageSource::Estimated)
        }
    };
    (
        TokenUsage::new(
            prompt, completion, cached, model_config.context_window, result.ttft_ms,
            result.total_duration_ms, result.tokens_per_second,
        ),
        source,
    )
}

pub(crate) fn review_request_metadata(
    tool: &str,
    config: &ModelConfig,
    messages: &[serde_json::Value],
    result: &llm::StreamResult,
) -> Option<String> {
    match tool {
        "current_model" => Some(config.current_model_receipt()),
        "context_usage" => {
            let (usage, source) = usage_for_request(config, messages, result);
            Some(json!(RequestUsageSnapshot::new(&usage, source)).to_string())
        }
        _ => None,
    }
}

/// 辅助 LLM 调用（子 Agent / 门禁审查）归档：写入 `<session>__<suffix>.jsonl`
/// 独立文件，与主会话归档同 schema，供卡带提取（真实审查员牌）与停摆排查使用。
///
/// 独立文件而非并入主会话文件的原因：归档是 read-modify-write 无锁写，
/// 多个子任务与主循环并发写同一文件会互相覆盖丢条。
///
/// `call_index` 为该调用方内部的第几次 LLM 调用；`try_index` 记 transport
/// 实际尝试数（失败路径不可知记 0）。
pub fn log_auxiliary_llm_exchange(
    parent_session_id: &str,
    log_suffix: &str,
    call_index: usize,
    model_config: &ModelConfig,
    api_messages: &[serde_json::Value],
    result: Option<&llm::StreamResult>,
    status: &str,
    error: Option<&str>,
) {
    let usage = result.map(|res| usage_for_request(model_config, api_messages, res).0);
    log_llm_exchange_to_file(
        &format!("{}__{}", parent_session_id, log_suffix),
        call_index,
        result.map(|r| r.attempt_count as usize).unwrap_or(0),
        model_config,
        api_messages,
        result.map(|r| r.thinking_text.as_str()).unwrap_or(""),
        result.map(|r| r.full_response.as_str()).unwrap_or(""),
        usage.as_ref(),
        status,
        error,
        result.and_then(|r| r.finish_reason.as_deref()),
    );
}

#[derive(Debug)]
pub(crate) struct InstructionRequest {
    pub model_name: String,
    pub usage: RequestUsageSnapshot,
    pub parent_request_prefix: Option<crate::agent::task_context::ParentRequestPrefix>,
}

pub(crate) async fn call_llm(
    messages: &SandwichContext,
    state: &State<'_, DbState>,
    model_id: String,
    model_tier: &str,
    app: Option<&tauri::AppHandle>,
    step_id: usize,
    session_id: &str,
    run_id: Option<&str>,
    log_context: bool,
    transient_request_retries: u32,
    reasoning_effort: &str,
    _can_early_challenge_finish: bool,
    interrupt_rx: &mut watch::Receiver<u64>,
) -> Result<(AgentInstruction, TokenUsage, String, Option<usize>, InstructionRequest), StepExecutionError> {
    // 1. 从数据库解析模型配置
    let config = ModelConfig::from_db(state, &model_id)?.for_session(session_id);
    config.log_platform_info();

    // 2. 组装消息（保持原始序列）+ provider 能力归一化。
    // OpenAI 兼容路由（火山/DeepSeek/中转站/Ollama 等）直接发送原序列：
    // 历史尾部字节跨轮稳定，前缀缓存不被每轮重渲染的状态卡打断。
    // 仅要求严格 user/assistant 交替的 provider（Anthropic 系）才归并。
    let api_messages = normalize_messages_for_provider(messages.assemble_messages(), &config);
    let history_estimate_at_request = messages.history_estimated_tokens();
    print_debug_messages(&api_messages);

    // � 尾部状态卡分段计量（审计四问前置取证）：只测不改——把实际发出的
    // 卡片按【段名】切成字节数落库，给后续裁剪/降档决策提供分段证据。
    {
        let sections =
            crate::agent::context::assembler::measure_card_sections(&api_messages);
        if !sections.is_empty() {
            let level = match messages.budget_config.state_card_level {
                crate::agent::context::budget::StateCardLevel::Off => "off",
                crate::agent::context::budget::StateCardLevel::Minimal => "minimal",
                crate::agent::context::budget::StateCardLevel::Full => "full",
            };
            crate::agent::telemetry::record_card_sections(
                state, session_id, step_id, level, &sections,
            );
        }
        // 整提示分桶（圆环悬浮明细数据源）：与卡片分段同表异 level 落库。
        let breakdown =
            crate::agent::context::assembler::measure_prompt_breakdown(&api_messages);
        if !breakdown.is_empty() {
            crate::agent::telemetry::record_card_sections(
                state, session_id, step_id, "prompt_breakdown", &breakdown,
            );
        }
    }

    // �📊 逐调用 telemetry 的当轮上下文快照（循环外算一次，各请求行共用）：
    // 前缀指纹仅在完整上下文首次请求时有效；修复重发行固定 NULL。
    let telemetry_history_count = messages.turns_history.len() as i64;
    let telemetry_fetched_tools_count = messages.fetched_tools.len() as i64;
    let telemetry_prefix_fingerprint: Option<String> = Some(
        crate::agent::context::determinism::ContextFingerprint::capture(messages)
            .combined_prefix_hash
            .chars()
            .take(16)
            .collect(),
    );

    // 3. 转为 serde_json::Value 供 llm 层使用
    let mut api_values: Vec<serde_json::Value> = api_messages
        .iter()
        .map(|m| json!({"role": m.role, "content": &m.content}))
        .collect();
    append_final_json_output_anchor(&mut api_values);
    let inherited_prefix = messages.inherited_final_review_prefix.as_ref().is_some_and(|prefix| {
        prefix.prepend(&config, reasoning_effort, &mut api_values, &messages.user_goal, config.context_window as usize)
    }) || messages.delegated_context.as_ref().is_some_and(|context| {
        context.prepend(&config, reasoning_effort, &mut api_values, messages)
    });
    let original_context_len = api_values.len() - 1;

    // 4. 指令纠偏有独立次数。完全空回包沿用原请求，每步最多发起五次生成。
    const STANDARD_ATTEMPTS: usize = 2;
    const MAX_GENERATION_ATTEMPTS: usize = 5;
    const EMPTY_RESPONSE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
    let mut current_try = 0;
    let mut instruction_attempts = 0;
    let mut first_attempt_failed_protocol = false;
    let mut failures = Vec::with_capacity(MAX_GENERATION_ATTEMPTS);
    // 隔离 JSON 修复的短 prompt 不能覆盖完整 Agent 上下文的校准基线。
    let mut uses_primary_prompt = true;
    let mut repair_candidate = None;

    loop {
        current_try += 1;
        if current_try > 1 {
            if let Some(app_handle) = app {
                use tauri::Emitter;
                let _ = app_handle.emit_agent_progress(&session_id, json!({
                    "type": "review_format_retry_started", "run_id": run_id,
                    "step_id": step_id, "try_index": current_try,
                }));
            }
        }

        let stream_start = std::time::Instant::now();
        let mut first_token_at: Option<std::time::Instant> = None;
        let mut total_chars: usize = 0;
        let mut last_thinking_emit_at = std::time::Instant::now();
        let mut last_content_emit_at = None;
        const EMIT_THROTTLE_MS: u128 = 50; // 20 FPS 平滑节流

        // 流式接收事件，实时向前端推送 Thinking/Content 以及动态速率与 TTFT
        let mut on_event = |event: StreamEvent| -> bool {
            if let Some(app_handle) = app {
                use tauri::Emitter;
                if first_token_at.is_none() {
                    first_token_at = Some(std::time::Instant::now());
                }
                let ttft_ms = first_token_at
                    .unwrap()
                    .duration_since(stream_start)
                    .as_millis() as u64;
                let chunk_len = match &event {
                    StreamEvent::Thinking { chunk, .. } => chunk.len(),
                    StreamEvent::Content { chunk, .. } => chunk.len(),
                };
                total_chars += chunk_len;
                let est_tokens = (total_chars as f64 / 3.5).ceil() as i64;
                let gen_secs = first_token_at.unwrap().elapsed().as_secs_f64();
                let live_speed = if gen_secs > 0.05 && est_tokens > 0 {
                    (est_tokens as f64) / gen_secs
                } else {
                    0.0
                };

                let now = std::time::Instant::now();
                match event {
                    StreamEvent::Thinking { accumulated, .. } => {
                        if now.duration_since(last_thinking_emit_at).as_millis() >= EMIT_THROTTLE_MS
                        {
                            last_thinking_emit_at = now;
                            app_handle
                                .emit_agent_progress(
                                    &session_id,
                                    json!({
                                        "type": "thinking",
                                        "run_id": run_id,
                                        "step_id": step_id,
                                        "content": accumulated,
                                        "done": false,
                                        "live_tokens": est_tokens,
                                        "live_speed": live_speed,
                                        "ttft_ms": ttft_ms
                                    }),
                                )
                                .ok();
                        }
                    }
                    StreamEvent::Content { chunk, .. } => {
                        if last_content_emit_at.is_none_or(|last| now.duration_since(last).as_millis() >= EMIT_THROTTLE_MS) {
                            last_content_emit_at = Some(now);
                            // The accumulated instruction may contain an unapproved answer.
                            // Only stream metrics; the completion transaction publishes prose.
                            let _ = app_handle.emit_agent_progress(&session_id, json!({
                                "type": "content_stream",
                                "run_id": run_id,
                                "step_id": step_id,
                                "content_chars": chunk.chars().count(),
                                "live_tokens": est_tokens,
                                "live_speed": live_speed,
                                "ttft_ms": ttft_ms,
                            }));
                        }
                    }
                }
            }
            true
        };

        // 5. 调用 llm 层发送请求（含 HTTP 重试 + 端点韧性等待：硬失败等恢复窗口再重试，任务不再因单次端点故障即死）
        let result = match llm::stream_with_resilient_retry(
            &config,
            config.agent_request(&api_values, reasoning_effort).0,
            interrupt_rx,
            transient_request_retries,
            &mut on_event,
        )
        .await
        {
            Ok(result) => result,
            Err(error) => {
                // 📊 请求级失败也占一行 telemetry：失败重试成本不再从账本上消失
                crate::agent::telemetry::record_llm_call(
                    state.inner(),
                    &crate::agent::telemetry::LlmCallRecord {
                        session_id,
                        step_id: step_id as i64,
                        model_id: &model_id,
                        model_tier,
                        reasoning_effort,
                        request_kind: if uses_primary_prompt {
                            "full_context"
                        } else {
                            "regeneration_retry"
                        },
                        usage_source: "unavailable",
                        outcome: "request_error",
                        request_try: current_try as i64,
                        transport_attempt_count: 0,
                        usage: &TokenUsage::default(),
                        history_message_count: telemetry_history_count,
                        fetched_tools_count: telemetry_fetched_tools_count,
                        prefix_fingerprint: None,
                    },
                );
                if log_context {
                    log_llm_exchange_to_file(
                        session_id,
                        step_id,
                        current_try,
                        &config,
                        &api_values,
                        "",
                        "",
                        None,
                        "request_error",
                        Some(&error),
                        None,
                    );
                }
                if current_try > STANDARD_ATTEMPTS && error != llm::STREAM_INTERRUPTED_ERROR {
                    failures.push(error);
                    return Err(exhausted_instruction_recovery(&failures));
                }
                return Err(StepExecutionError::RequestFailure(error));
            }
        };



        // 6. Token 用量与速度指标统计（usage 来源区分：provider 真实值 / estimated 估算）
        let (token_usage, usage_source) = usage_for_request(&config, &api_values, &result);
        if matches!(usage_source, UsageSource::Estimated) {
            println!("⚠️ API 未返回完整 usage，使用估算值: {}", token_usage.summary());
        }

        println!("{}", token_usage.summary());
        if let Some(app_handle) = app {
            use tauri::Emitter;
            let _ = app_handle.emit_agent_progress(&session_id, json!({
                "type": "review_request_metrics", "run_id": run_id, "step_id": step_id, "try_index": current_try,
                "completion_tokens": result.usage.as_ref().map(|usage| usage.completion_tokens),
                "ttft_ms": result.ttft_ms, "total_duration_ms": result.total_duration_ms,
            }));
        }
        if !result.thinking_text.is_empty() {
            println!(
                "🧠 Agent 思考过程 ({} 字符): {}...",
                result.thinking_text.len(),
                result.thinking_text.chars().take(300).collect::<String>()
            );
        }

        // 只执行正式回复；思考文本独立归档，不能冒充工具指令。
        let final_json_str = &result.full_response;
        let restored = repair_candidate.take()
            .and_then(|original| attach_repair_tool(original, final_json_str));
        let parse_result = parse_instruction_response(
            restored.as_deref().unwrap_or(final_json_str), &result.thinking_text, result.finish_reason.as_deref(),
        );

        match parse_result {
            Ok(inst) => {
                // 📊 成功行：instruction_ready（含完整/修复两种请求形态，各自成行）
                crate::agent::telemetry::record_llm_call(
                    state.inner(),
                    &crate::agent::telemetry::LlmCallRecord {
                        session_id,
                        step_id: step_id as i64,
                        model_id: &model_id,
                        model_tier,
                        reasoning_effort,
                        request_kind: if uses_primary_prompt {
                            "full_context"
                        } else {
                            "regeneration_retry"
                        },
                        usage_source: usage_source.as_str(),
                        outcome: "instruction_ready",
                        request_try: current_try as i64,
                        transport_attempt_count: result.attempt_count as i64,
                        usage: &token_usage,
                        history_message_count: telemetry_history_count,
                        fetched_tools_count: telemetry_fetched_tools_count,
                        prefix_fingerprint: if uses_primary_prompt {
                            telemetry_prefix_fingerprint.as_deref()
                        } else {
                            None
                        },
                    },
                );
                if log_context {
                    log_llm_exchange_to_file(
                        session_id,
                        step_id,
                        current_try,
                        &config,
                        &api_values,
                        &result.thinking_text,
                        &final_json_str,
                        Some(&token_usage),
                        "success",
                        None,
                        result.finish_reason.as_deref(),
                    );
                }
                let calibration_history_estimate =
                    (uses_primary_prompt && !inherited_prefix).then_some(history_estimate_at_request);
                // Follow the same alias recognition as the dispatcher without
                // rewriting the returned instruction or losing its opt-out flag.
                let normalized = inst.unwrap_standalone_tool_alias();
                let dispatch_inst = normalized.as_ref().unwrap_or(&inst);
                let plan_submission = dispatch_inst.submit_plan.is_some();
                let direct_reviewer = matches!(dispatch_inst.get_tool().to_ascii_lowercase().as_str(),
                    "child_reviewer" | "request_plan_review" | "request_stage_review");
                let preference = |value: Option<&serde_json::Value>| {
                    if crate::agent::task_context::prefer_parent_context(value) { Ok(()) }
                    else if value == Some(&serde_json::Value::Bool(false)) { Err("explicit_opt_out") }
                    else { Err("invalid_preference") }
                };
                let capture = if !uses_primary_prompt {
                    Err("regeneration_request")
                } else if let Err(reason) = preference(inst.extra_fields.get("inherit_parent_context"))
                    .and_then(|()| preference(inst.get_params().get("inherit_parent_context")))
                {
                    Err(reason)
                } else if crate::agent::dispatcher::is_finish_instruction(&inst)
                        || inst.get_tool() == "finish_patch"
                        || dispatch_inst.prepare_finish.is_some()
                        || (plan_submission && !inherited_prefix)
                        || (!inherited_prefix && (!inst.todo_update.is_empty() || inst.review_contract_update.is_some()))
                        || (!inherited_prefix && direct_reviewer)
                        || (!inherited_prefix && messages.side_effects.len() > messages.inherited_side_effects_count)
                        || crate::agent::child_task::is_dispatch_instruction(&inst)
                {
                    crate::agent::task_context::ParentRequestPrefix::capture_with_reason(
                        messages, &config, reasoning_effort, token_usage.prompt_tokens.max(0) as usize, api_values,
                    ).map(|prefix| if plan_submission || direct_reviewer {
                        prefix.record_plan_scope(messages, session_id)
                    } else {
                        prefix
                    })
                } else {
                    Err(if inherited_prefix { "already_inherited" } else { "ineligible_action" })
                };
                if plan_submission || direct_reviewer {
                    let reason = match &capture {
                        Ok(prefix) if prefix.is_plan_scope() => "captured",
                        Ok(_) => "parent_scope_not_eligible",
                        Err(reason) => reason,
                    };
                    crate::agent::telemetry::record_plan_prefix(
                        state.inner(), session_id, run_id, Some(step_id), None,
                        if plan_submission { "capture" } else { "capture_direct" }, reason,
                    );
                }
                let request = InstructionRequest {
                    model_name: config.model_name,
                    usage: RequestUsageSnapshot::new(&token_usage, usage_source),
                    parent_request_prefix: capture.ok(),
                };
                return Ok((
                    inst,
                    token_usage,
                    result.thinking_text,
                    calibration_history_estimate,
                    request,
                ));
            }
            Err(e) => {
                let outcome = if e.starts_with("[output_incomplete]") { "output_incomplete" } else { "parse_error" };
                // 📊 解析失败行：格式错误的真实成本（请求已发生、token 已消耗）
                // 各占一行，不再只被最终成功的快照掩盖
                crate::agent::telemetry::record_llm_call(
                    state.inner(),
                    &crate::agent::telemetry::LlmCallRecord {
                        session_id,
                        step_id: step_id as i64,
                        model_id: &model_id,
                        model_tier,
                        reasoning_effort,
                        request_kind: if uses_primary_prompt {
                            "full_context"
                        } else {
                            "regeneration_retry"
                        },
                        usage_source: usage_source.as_str(),
                        outcome,
                        request_try: current_try as i64,
                        transport_attempt_count: result.attempt_count as i64,
                        usage: &token_usage,
                        history_message_count: telemetry_history_count,
                        fetched_tools_count: telemetry_fetched_tools_count,
                        prefix_fingerprint: None,
                    },
                );
                log_llm_exchange_to_file(
                    session_id,
                    step_id,
                    current_try,
                    &config,
                    &api_values,
                    &result.thinking_text,
                    &final_json_str,
                    Some(&token_usage),
                    outcome,
                    Some(&e),
                    result.finish_reason.as_deref(),
                );

                if let Some(app_handle) = app {
                    use tauri::Emitter;
                    let _ = app_handle.emit_agent_progress(
                        &session_id,
                        json!({
                            "type": "llm_parse_error",
                            "run_id": run_id,
                            "step_id": step_id,
                            "try_index": current_try,
                            "error": &e,
                            "error_kind": outcome,
                            "finish_reason": result.finish_reason,
                            "raw_response": &final_json_str,
                            "thinking_text": &result.thinking_text,
                        }),
                    );
                    let _ = app_handle.emit_agent_log(
                        &session_id,
                        format!(
                            "⚠️ [模型响应异常·第{}次尝试] {}（原始响应已归档）",
                            current_try, e
                        ),
                    );
                }

                failures.push(e.clone());
                if current_try >= MAX_GENERATION_ATTEMPTS {
                    return Err(exhausted_instruction_recovery(&failures));
                }

                let empty_response = final_json_str.trim().is_empty()
                    && result.thinking_text.trim().is_empty()
                    && matches!(result.finish_reason.as_deref(), None | Some("stop"));
                if empty_response {
                    // 空回包没有内容可纠偏，重复发送同一份请求，等待期间仍可主动中断。
                    tokio::select! {
                        biased;
                        _ = interrupt_rx.changed() => {
                            return Err(StepExecutionError::RequestFailure(llm::STREAM_INTERRUPTED_ERROR.to_string()));
                        }
                        _ = tokio::time::sleep(EMPTY_RESPONSE_RETRY_DELAY) => {}
                    }
                    continue;
                }

                instruction_attempts += 1;
                if instruction_attempts == 1 {
                    first_attempt_failed_protocol = outcome == "parse_error";
                }

                if instruction_attempts == STANDARD_ATTEMPTS
                    && first_attempt_failed_protocol
                    && final_json_str.trim().is_empty()
                    && !result.thinking_text.trim().is_empty()
                    && !matches!(result.finish_reason.as_deref(), Some("length" | "max_tokens"))
                {
                    // 真实续跑从原上下文生成成功。撤掉临时纠偏对话，保留本步的任务历史。
                    api_values.truncate(original_context_len);
                    api_values.push(json!({
                        "role": "user",
                        "content": format!("上次补正没有生成正式回复。保留当前进度，只提交下一项必要操作的完整指令。\n{FINAL_JSON_OUTPUT_ANCHOR}"),
                    }));
                    continue;
                }

                // 参数已在，补正只需补工具名。这类错误比普通格式错误多一次机会。
                let instruction_attempt_limit = if e == MISSING_TOOL_WITH_PARAMS {
                    STANDARD_ATTEMPTS + 1
                } else {
                    STANDARD_ATTEMPTS
                };
                if instruction_attempts >= instruction_attempt_limit {
                    return Err(exhausted_instruction_recovery(&failures));
                }
                println!(
                    "⚠️ 未获得有效工具指令，准备补正 (已用 {} 次，本次上限 {} 次): {}",
                    instruction_attempts, instruction_attempt_limit, e
                );

                // Do not teach the model to repeat a foreign call format. Keep
                // the original task prefix and append only the JSON correction.
                if e != DSML_RESPONSE {
                    append_repair_candidate(&mut api_values, &result.full_response, result.finish_reason.as_deref());
                }
                // 保留完整任务历史与工具定义，追加精准纠偏提示让模型在原位上下文重新生成合规 JSON
                if e == MISSING_TOOL_WITH_PARAMS {
                    repair_candidate = repairable_envelope(final_json_str);
                }
                if repair_candidate.is_some() {
                    api_values.push(json!({"role":"user","content":r#"上条指令缺少工具名，尚未执行。只补齐顶层 tool 时可仅返回 {"tool":"实际工具名"}，宿主会原样保留 params 和其余字段的值。若要修改参数或改做其他操作，直接返回新的完整指令。"#}));
                } else {
                    append_json_regeneration_feedback(&mut api_values, &e);
                }
                uses_primary_prompt = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn video_run_reasoning_is_never_an_executable_instruction() {
        let instruction = r#"{"tool":"local_shell","command":{"command":"echo should-not-run"}}"#;
        let error = super::parse_instruction_response("", instruction, None).err().unwrap();
        assert!(error.starts_with("[output_incomplete]"));
        assert!(!error.contains("should-not-run"));
        assert!(super::instruction_recovery_feedback(&error).contains("下一项"));
    }

    #[test]
    fn video_run_provider_truncation_is_not_repaired_into_an_action() {
        let instruction = r#"{"tool":"local_shell","command":{"command":"echo ok"}}"#;
        for reason in ["length", "max_tokens"] {
            let error = super::parse_instruction_response(instruction, "", Some(reason)).err().unwrap();
            assert!(error.starts_with("[output_incomplete]"));
        }
        assert!(super::parse_instruction_response(instruction, "unrelated reasoning", Some("stop")).is_ok());
        assert!(super::parse_instruction_response(instruction, "", None).is_ok());
    }

    #[test]
    fn video_run_syntax_error_does_not_echo_the_entire_response() {
        let raw = "not json ".repeat(10000);
        let error = super::parse_instruction_response(&raw, "", None).err().unwrap();
        assert!(error.len() < 1000);
        assert!(!error.starts_with("[output_incomplete]"));
        let mut messages = vec![serde_json::json!({"role":"user","content":"existing task"})];
        super::append_json_regeneration_feedback(&mut messages, &error);
        assert_eq!(messages[0]["content"], "existing task");
    }

    #[test]
    fn core_file_calls_with_empty_batch_placeholders_keep_the_real_action() {
        for payload in [
            json!({"action":"read","path":"tmp/result.txt","start_line":1,"end_line":10}),
            json!({"action":"write","path":"tmp/result.txt","content":"原样保留\n第二行"}),
        ] {
            for key in ["args", "params", "command"] {
                let raw = json!({"tool":"core","parallel":[],"commands":[],"action":"",
                    (key):payload.to_string()});
                let inst = parse_executable_instruction(&raw.to_string()).unwrap();
                assert_eq!(inst.get_tool(), "local_file");
                assert_eq!(inst.get_action(), payload["action"]);
                assert_eq!(inst.get_params(), payload);
            }
        }
    }

    #[test]
    fn unused_parallel_placeholders_do_not_override_model_single_step() {
        // 旧兼容继续成立；[] 和此前的空字符串、false、null 一样表示未使用。
        for placeholder in [json!([]), json!(""), json!(false), json!(null)] {
            let raw = json!({
                "tool":"local_shell", "command":{"command":"printf ok"},
                "parallel":placeholder
            }).to_string();
            let instruction = parse_executable_instruction(&raw).unwrap();
            assert!(instruction.parallel.is_none());
            assert_eq!(instruction.get_tool(), "local_shell");
            assert_eq!(instruction.get_params()["command"], "printf ok");
        }
    }

    #[test]
    fn wrapped_parallel_calls_preserve_payload_and_avoid_ambiguous_batches() {
        let calls = json!([{"tool":"remote/query","params":{"action":"read","path":"a","parallel":[1]}}]);
        for key in ["parallel", "calls", "tool_calls", "tool_uses", "branches", "requests"] {
            let raw = json!({"tool":"parallel","params":{(key):calls},"description":"test"});
            let inst = parse_executable_instruction(&raw.to_string()).unwrap();
            assert_eq!(inst.get_params()["parallel"], calls);
            assert!(inst.tool.is_none() && inst.command.is_none());
            assert_eq!(inst.description, "test");
        }
        for mut value in [
            json!({"tool":"parallel","params":{"calls":calls,"extra":true}}),
            json!({"tool":"parallel","params":[{"recipient_name":"a","parameters":{}}]}),
            json!({"tool":"parallel","params":calls,"command":calls}),
            json!({"tool":"plugin/parallel","params":{"calls":calls}}),
        ] {
            normalize_raw_instruction_value(&mut value);
            assert!(value.get("parallel").is_none());
        }
    }

    #[test]
    fn model_empty_parallel_without_an_action_is_rejected() {
        assert!(parse_executable_instruction(r#"{"parallel":[]}"#).is_err());
        let instruction = parse_executable_instruction(
            r#"{"parallel":[{"tool":"local_file","command":{"path":"a.txt"}}]}"#,
        ).unwrap();
        assert_eq!(instruction.get_tool(), "parallel");
        assert_eq!(instruction.parallel.as_ref().unwrap().len(), 1);
    }

    use super::*;

    #[test]
    fn finish_parameter_aliases_preserve_the_complete_delivery_in_dispatch() {
        use crate::agent::{dispatcher::run_agent_step, mcp::PluginRegistry};
        use std::sync::{Arc, Mutex};
        let db = DbState(Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap())));
        let report = json!({"summary":"摘要", "details":"# 正文\n\n**结论**\n\n```json\n{\"tool\":\"finish\"}\n```"});
        let expected = format!("摘要\n\n{}", report["details"].as_str().unwrap());
        for raw in [
            json!({"tool":"finish", "command":report}),
            json!({"tool":"finish", "params":report}),
            json!({"tool":"finish", "command":null, "params":report}),
            json!({"tool":"finish", "command":"", "params":report}),
            json!({"tool":"finish", "command":"finish", "params":report}),
            json!({"tool":"finish", "command":report.to_string()}),
            json!({"tool":"finish", "summary":report["summary"], "details":report["details"]}),
            json!({"tool":"finish", "command":report, "params":{"summary":"不能覆盖正式参数"}}),
        ] {
            let inst = parse_executable_instruction(&raw.to_string()).unwrap();
            assert_eq!(inst.get_params()["details"], report["details"]);
            let result = run_agent_step(&db, "finish-alias", &inst, &PluginRegistry::new(), None);
            assert!(result.success);
            assert_eq!(result.stdout, expected, "{raw}");
        }
        let inst = parse_executable_instruction(&json!({"tool":"finish", "command":"",
            "params":{"summary":"", "details":"# 仅正文"}}).to_string()).unwrap();
        let result = run_agent_step(&db, "finish-details", &inst, &PluginRegistry::new(), None);
        assert_eq!(result.stdout, "# 仅正文");
    }

    #[test]
    fn malformed_summary_cannot_turn_trailing_protocol_fields_into_delivery_text() {
        // Synthetic shape of the saved incident; original provider response was not archived.
        for raw in [
            r#"{"description":"交付结论","params":{"summary":"报告包含 "引用"，说明完成。"},"plan_title":"评估任务","tool":"finish"}"#,
            r#"{"tool":"finish","command":{"summary":"报告包含 "引用"。","details":"详细结论"},"todo_update":[{"id":1,"status":"done"}]}"#,
        ] {
            assert!(parse_executable_instruction(raw).is_err(), "malformed output must enter existing format correction");
            assert!(extract_json_from_text(raw).is_none(), "extraction cannot manufacture a different finish instruction");
        }
    }

    #[test]
    fn malformed_summary_in_non_finish_tool_cannot_be_promoted_to_finish() {
        let raw = r#"{"tool":"local_shell","command":{"summary":"说明包含 "引用"。","command":"printf untouched"}}"#;
        assert!(parse_executable_instruction(raw).is_err(), "the presence of summary is not a finish request");
        assert!(extract_json_from_text(raw).is_none());
    }

    #[test]
    fn valid_delivery_markdown_and_protocol_examples_remain_opaque() {
        let summary = "## 结论\n\n保留 **Markdown**、\"引用\"、换行与末尾符号。\n```json\n{\"tool\":\"finish\",\"plan_title\":\"示例\",\"summary\":\"文档\"}\n```\n末尾：\"},]";
        let details = "详细依据包含 todo_update 与 review_contract_update 字面量。";
        let raw = json!({"description":"交付", "params":{"summary":summary,"details":details},
            "plan_title":"当前任务", "tool":"finish", "todo_update":[]}).to_string();
        let extracted = extract_json_from_text(&raw).unwrap();
        let inst = parse_executable_instruction(&extracted).unwrap();
        assert_eq!(inst.get_tool(), "finish");
        assert_eq!(inst.get_params()["summary"], summary);
        assert_eq!(inst.get_params()["details"], details);
    }

    #[test]
    fn appends_final_json_anchor_after_existing_history() {
        let mut messages = vec![json!({"role": "system", "content": "contract"})];

        append_final_json_output_anchor(&mut messages);

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["content"], FINAL_JSON_OUTPUT_ANCHOR);
        assert!(FINAL_JSON_OUTPUT_ANCHOR.contains("首字符必须是 `{`"));
    }

    #[test]
    fn isolated_json_repair_context_drops_task_history() {
        let mut messages = vec![
            json!({"role": "system", "content": "large task contract"}),
            json!({"role": "user", "content": "large user goal"}),
        ];

        replace_with_isolated_json_repair_context(
            &mut messages,
            "{\"tool\": \"read_text_file\"",
            "unexpected end of JSON input",
        );

        assert_eq!(messages.len(), 3);
        assert!(messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("outer AgentInstruction JSON protocol"));
        assert!(messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("unexpected end of JSON input"));
        assert!(messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("read_text_file"));
        assert!(!messages
            .iter()
            .any(|message| message["content"].as_str() == Some("large task contract")));
        assert_eq!(messages[2]["content"], FINAL_JSON_OUTPUT_ANCHOR);
    }

    #[test]
    fn regeneration_feedback_keeps_context_without_legacy_format_rules() {
        let mut messages = vec![json!({"role": "system", "content": "task contract"})];

        append_json_regeneration_feedback(&mut messages, "expected value at line 1 column 1");

        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["content"], "task contract");
        let feedback = messages[1]["content"].as_str().unwrap();
        assert!(feedback.contains("JSON 指令"));
        assert!(feedback.contains("expected value at line 1 column 1"));
        assert!(feedback.contains("本次响应未执行"));
        assert!(!feedback.contains("<think>"));
        assert!(!feedback.contains("HTML"));
        assert_eq!(messages[2]["content"], FINAL_JSON_OUTPUT_ANCHOR);
    }
    #[test]
    fn pure_text_protocol_failures_escalate_to_outer_recovery() {
        assert!(requires_outer_protocol_recovery("计划：先建立项目地图"));
        assert!(requires_outer_protocol_recovery(
            "I will inspect the repository first."
        ));
        assert!(!requires_outer_protocol_recovery(
            "{\"tool\":\"read_text_file\"}"
        ));
    }

    #[test]
    fn executable_parser_rejects_valid_json_without_action() {
        let error =
            parse_executable_instruction(r#"{"plan_title":"审查上下文","description":"继续读取"}"#)
                .expect_err("state-only JSON must enter recoverable validation");

        assert!(error.contains("指令可执行性校验失败"));
        assert!(error.contains("缺少可执行入口"));
    }

    #[test]
    fn executable_parser_accepts_valid_tool_instruction() {
        let instruction = parse_executable_instruction(
            r#"{"tool":"read_text_file","command":{"path":"src/lib.rs"}}"#,
        )
        .expect("tool instruction should remain executable");

        assert_eq!(instruction.get_tool(), "read_text_file");
    }
}

// ---------------------------------------------------------------------------
// Provider 消息能力归一化
//
// 通用组装器（assembler）输出原始消息序列，历史与动态尾部各自独立成条；
// 是否把连续同角色消息归并为一条，由这里的 provider 能力决定——
// 这是发送适配层的职责，不允许进入通用上下文组装路径。
// ---------------------------------------------------------------------------

/// 判断 provider 是否要求严格 user/assistant 交替（需要在发送前归并连续
/// 同角色消息）。优先读 platforms.requires_alternating_roles 显式配置
///（1=要求归并、0=接受原序列）；未设置（-1，含旧库）时按 base_url 推断：
/// Anthropic Messages API 以交替 turn 训练（现行服务端会把连续 turn 自动
/// 合并为单 turn，历史上曾直接 422，保守起见仍客户端归并）。OpenAI 兼容
/// 路由接受连续同角色消息，保持原序列以稳定前缀缓存。
pub(crate) fn provider_requires_alternating_roles(config: &crate::llm::ModelConfig) -> bool {
    match config.requires_alternating_roles {
        1 => true,
        0 => false,
        _ => config.base_url.to_ascii_lowercase().contains("anthropic"),
    }
}

fn normalize_messages_for_provider(
    messages: Vec<crate::agent::context::types::ChatMessage>,
    config: &crate::llm::ModelConfig,
) -> Vec<crate::agent::context::types::ChatMessage> {
    if provider_requires_alternating_roles(config) {
        crate::agent::context::assembler::consolidate_consecutive_messages(messages)
    } else {
        messages
    }
}

#[cfg(test)]
mod provider_normalization_tests {
    use super::*;
    use crate::agent::context::types::ChatMessage;
    use serde_json::json;

    fn config_with_base_url(url: &str) -> crate::llm::ModelConfig {
        crate::llm::ModelConfig {
            model_id: "m".to_string(),
            platform_name: "p".to_string(),
            base_url: url.to_string(),
            api_key: "k".to_string(),
            model_name: "n".to_string(),
            max_tokens: 1024,
            temperature: 0.7,
            context_window: 200_000,
            provider_capabilities: "{}".to_string(),
            request_timeout_secs: 0,
            timeout_secs: 60,
            routing: Default::default(),
            requires_alternating_roles: -1,
        }
    }

    fn sample_messages() -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: "user".to_string(),
                content: json!("历史输出 C"),
            },
            ChatMessage {
                role: "user".to_string(),
                content: json!("【状态卡】"),
            },
            ChatMessage {
                role: "user".to_string(),
                content: json!("【决策指令】"),
            },
        ]
    }

    #[test]
    fn openai_compatible_routes_keep_original_sequence() {
        for url in [
            "https://ark.cn-beijing.volces.com/api/coding/v3",
            "https://api.deepseek.com",
            "https://zhandou.online/v1",
        ] {
            let normalized =
                normalize_messages_for_provider(sample_messages(), &config_with_base_url(url));
            assert_eq!(normalized.len(), 3, "OpenAI 兼容路由不得归并：{}", url);
            assert_eq!(
                normalized[0].content,
                json!("历史输出 C"),
                "历史消息必须保持独立"
            );
        }
    }

    #[test]
    fn explicit_platform_capability_overrides_url_guess() {
        // 显式 0：即使 URL 含 anthropic 也保持原序列（兼容层/代理场景）
        let mut cfg = config_with_base_url("https://proxy.example.com/anthropic/v1");
        cfg.requires_alternating_roles = 0;
        let normalized = normalize_messages_for_provider(sample_messages(), &cfg);
        assert_eq!(normalized.len(), 3, "显式 0 必须压过 URL 猜测");

        // 显式 1：非 anthropic URL 也归并
        let mut cfg2 = config_with_base_url("https://ark.cn-beijing.volces.com/api/coding/v3");
        cfg2.requires_alternating_roles = 1;
        let normalized2 = normalize_messages_for_provider(sample_messages(), &cfg2);
        assert_eq!(normalized2.len(), 1, "显式 1 必须归并");

        // -1（未设置/旧库）：回落 URL 推断
        let mut cfg3 = config_with_base_url("https://api.anthropic.com");
        cfg3.requires_alternating_roles = -1;
        assert!(provider_requires_alternating_roles(&cfg3));
    }

    #[test]
    fn anthropic_routes_consolidate_consecutive_same_role() {
        let normalized = normalize_messages_for_provider(
            sample_messages(),
            &config_with_base_url("https://api.anthropic.com/v1"),
        );
        assert_eq!(normalized.len(), 1, "Anthropic 系必须归并为单条");
        let text = normalized[0].content.as_str().unwrap();
        assert!(
            text.contains("历史输出 C")
                && text.contains("【状态卡】")
                && text.contains("【决策指令】")
        );
    }
}

#[cfg(test)]
mod completion_todo_regressions {
    use super::*;
    use crate::agent::types::TodoItem;

    fn context() -> SandwichContext {
        let mut context = SandwichContext::new("sys".into(), "只读审查并交付结论".into());
        context.todo_list = [1, 2, 4]
            .into_iter()
            .map(|id| TodoItem {
                id,
                status: "pending".into(),
                description: format!("[审查发现] [R-{id}] [BLOCKING] 原始问题"),
                evidence_output_id: None,
            })
            .collect();
        context
    }

    #[test]
    fn nested_completion_todos_close_real_finding_ids_without_losing_descriptions() {
        for entry in ["params", "command"] {
            for finish in ["finish", "prepare_finish"] {
                let mut raw = json!({"tool":finish});
                raw[entry] = json!({"summary":"只读审查报告", "todo_update":[
                    {"id":"#1", "status":"done", "note":"已核验第一项，结论见报告"},
                    {"id":"#2", "status":"done", "title":"原始问题二", "note":"已核验第二项"},
                    {"id":"4", "status":"done", "note":"证据缺口已补齐"}
                ], "change_verification_update":{"status":"waived","waived_reason":"本轮只读"}});
                let instruction = parse_executable_instruction(&raw.to_string()).unwrap();
                assert_eq!(
                    instruction
                        .todo_update
                        .iter()
                        .map(|t| t.id)
                        .collect::<Vec<_>>(),
                    vec![1, 2, 4]
                );
                assert!(instruction.change_verification_update.is_some());
                let mut context = context();
                let names = context
                    .todo_list
                    .iter()
                    .map(|t| t.description.clone())
                    .collect::<Vec<_>>();
                crate::agent::finish_guard::apply_instruction_state_updates(
                    &mut context,
                    &instruction,
                    13,
                );
                assert!(crate::agent::finish_guard::finish_blockers(
                    &context.todo_list,
                    None,
                    false,
                    0,
                    None
                )
                .is_empty());
                assert_eq!(
                    context
                        .todo_list
                        .iter()
                        .map(|t| t.description.clone())
                        .collect::<Vec<_>>(),
                    names
                );
                assert!(context
                    .turns_history
                    .iter()
                    .any(|m| m.content.to_string().contains("已核验第一项")));
                let notes = context.turns_history.len();
                crate::agent::finish_guard::apply_todo_update_guarded(
                    &mut context,
                    &instruction.todo_update,
                );
                assert_eq!(
                    context.turns_history.len(),
                    notes,
                    "证据回填不重复写处理说明"
                );
            }
        }
    }

    #[test]
    fn bare_prepare_and_action_finish_keep_nested_updates_and_legacy_todos_readable() {
        for raw in [
            json!({"prepare_finish":{"summary":"报告", "checked_files":3, "todo_update":[{"id":"#1","status":"done","note":"已核验"}]}}),
            json!({"action":"finish", "command":{"summary":"报告", "todo_update":"[{\"id\":\"1\",\"status\":\"done\"}]"}}),
        ] {
            let instruction = parse_executable_instruction(&raw.to_string()).unwrap();
            assert_eq!(instruction.todo_update.len(), 1);
            assert_eq!(instruction.todo_update[0].id, 1);
            if instruction.prepare_finish.is_some() {
                let payload = crate::agent::finalization::delivery_payload(&instruction);
                assert_eq!(payload["checked_files"], 3);
                assert!(payload.get("todo_update").is_none());
            }
        }
        let legacy: TodoItem =
            serde_json::from_value(json!({"id":"old-id", "status":"done"})).unwrap();
        assert_eq!(legacy.id, 0, "旧检查点不因实时校验变严格而无法恢复");
    }

    #[test]
    fn bad_or_duplicate_todo_ids_report_errors_instead_of_becoming_zero() {
        for id in [
            json!("#oops"),
            json!(-1),
            json!(1.5),
            json!(true),
            json!(null),
            json!({}),
        ] {
            let raw = json!({"tool":"finish", "params":{"summary":"报告", "todo_update":[{"id":id,"status":"done"}]}});
            let error = parse_executable_instruction(&raw.to_string()).unwrap_err();
            assert!(error.contains("todo_update[0].id"), "{error}");
        }
        for updates in [
            json!([{"status":"done"}]),
            json!([{"id":"#1","status":"done"},{"id":1,"status":"done"}]),
            json!("not an array"),
        ] {
            let raw = json!({"tool":"finish", "command":{"summary":"报告", "todo_update":updates}});
            assert!(parse_executable_instruction(&raw.to_string())
                .unwrap_err()
                .contains("todo_update"));
        }
    }

    #[test]
    fn completion_updates_have_explicit_precedence_and_do_not_leak_from_other_tools() {
        let raw = json!({"tool":"finish", "todo_update":[{"id":0,"status":"done","description":"顶层任务"}],
            "params":{"summary":"报告", "todo_update":[{"id":"#1","status":"done"}]}});
        let instruction = parse_executable_instruction(&raw.to_string()).unwrap();
        assert_eq!(instruction.todo_update.len(), 1);
        assert_eq!(instruction.todo_update[0].id, 0);
        let raw = json!({"tool":"local_shell", "params":{"command":"echo test", "todo_update":[{"id":1,"status":"done"}]}});
        let instruction = parse_executable_instruction(&raw.to_string()).unwrap();
        assert!(instruction.todo_update.is_empty());
        assert!(instruction.get_params().get("todo_update").is_some());
        let mut context = context();
        crate::agent::finish_guard::apply_instruction_state_updates(&mut context, &instruction, 1);
        assert_eq!(
            crate::agent::finish_guard::finish_blockers(&context.todo_list, None, false, 0, None)
                .len(),
            3
        );
    }
}

#[cfg(test)]
mod human_reply_protocol_tests {
    use super::*;

    #[test]
    fn human_reply_protocol_accepts_standalone_judgment_and_keeps_boolean_types() {
        let good = r#"{"human_reply_decision":{"reply_id":"reply-1","git_decisions":[],"plan_approved":false,"reason":"用户要求修改方案"}}"#;
        let inst = parse_executable_instruction(good).unwrap();
        assert!(!inst.has_executable_entry());
        assert_eq!(inst.human_reply_decision.unwrap().plan_approved, Some(false));
        let bad = r#"{"human_reply_decision":{"reply_id":"reply-1","git_decisions":[{"command":"git restore -- config/","approved":"false"}],"reason":"fixture"}}"#;
        assert!(parse_executable_instruction(bad).is_err());
        let empty = r#"{"human_reply_decision":"","tool":"local_file","params":{"action":"read","path":"a.txt"}}"#;
        assert!(parse_executable_instruction(empty).unwrap().human_reply_decision.is_none());
    }

    #[test]
    fn bare_review_verdict_or_findings_gives_finish_tool_recovery_guidance() {
        for raw in [
            r#"{"verdict":"passed","score":92,"summary":"已完成核查","blocking_issues":[],"nit_issues":[]}"#,
            r#"{"decision":"approved","findings":[],"confidence":"confirmed","evidence_refs":[],"missing_evidence":[]}"#,
        ] {
            let err = super::parse_executable_instruction(raw).unwrap_err();
            assert!(err.contains(r#"{"tool":"finish","params""#), "{err}");
            assert!(err.contains("裸结果对象"), "{err}");
            let feedback = super::instruction_recovery_feedback(&err);
            assert!(feedback.contains(r#"{"tool":"finish","params""#), "{feedback}");
            assert!(feedback.contains("\"tool\" 与 \"params\""), "{feedback}");
        }
    }
}

#[test]
fn truncated_repair_keeps_prefix_and_omits_incomplete_candidate(){
    let prefix=json!({"role":"user","content":"goal"});
    for reason in ["length","max_tokens"]{
        let mut messages=vec![prefix.clone()];
        append_repair_candidate(&mut messages,"partial",Some(reason));
        append_json_regeneration_feedback(&mut messages,"[output_incomplete] test");
        assert_eq!(messages[0],prefix);
        assert!(!messages.iter().any(|m|m["role"]=="assistant"));
    }
    let mut messages=vec![];
    append_repair_candidate(&mut messages,"candidate",Some("stop"));
    assert_eq!(messages[0]["content"],"candidate");
}
