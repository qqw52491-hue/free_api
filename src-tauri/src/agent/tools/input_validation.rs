//! 无副作用的调用预检：先反馈参数错误，再进入原有权限/方案门禁。
//! 不猜测模型意图，不拒绝未知扩展字段；默认值与既有别名保持不变。
use crate::agent::types::{AgentInstruction, DispatchResult};
use crate::db::DbState;
use serde_json::Value;

pub(crate) const INVALID_INPUT_ROUTE: &str = "tool_input:invalid_parameters";

fn first<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| params.get(*key))
}

fn text(tool: &str, params: &Value, keys: &[&str], allow_empty: bool) -> Result<(), String> {
    match first(params, keys) {
        Some(Value::String(s)) if allow_empty || !s.trim().is_empty() => Ok(()),
        None | Some(Value::Null) => Err(format!(
            "❌ {tool} 缺少必填参数 '{}'（期望 string）。请补齐后重试。",
            keys[0]
        )),
        Some(Value::String(_)) => Err(format!("❌ {tool}.{} 不能为空白字符串。", keys[0])),
        Some(v) => Err(type_error(tool, keys[0], "string", v)),
    }
}

fn value_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_error(tool: &str, field: &str, expected: &str, value: &Value) -> String {
    // 只回类型，不回参数值（入参可能包含凭证或用户内容）。
    format!(
        "❌ {tool}.{field} 类型错误：期望 {expected}，实际为 {}。请按字段类型重试。",
        value_type(value)
    )
}

fn optional(tool: &str, params: &Value, field: &str, kind: &str) -> Result<(), String> {
    let Some(v) = params.get(field) else {
        return Ok(());
    };
    let valid = match kind {
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "非负整数" => v.as_u64().is_some(),
        "object" => v.is_object(),
        "string[]" => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
        _ => true,
    };
    if valid {
        Ok(())
    } else {
        Err(type_error(tool, field, kind, v))
    }
}

/// 与实际执行层使用同一别名优先级；MCP 命名空间不套本地工具契约。
pub(crate) fn validate_native(tool: &str, action: &str, params: &Value) -> Result<(), String> {
    let tool = tool.to_ascii_lowercase();
    let action = action.to_ascii_lowercase();
    let normalized = if tool == "local_shell" {
        Some(crate::agent::tool_params::normalize_shell_params(params)?)
    } else { None };
    let params = normalized.as_ref().unwrap_or(params);
    let act = if action.is_empty() {
        params.get("action").and_then(Value::as_str).unwrap_or("")
    } else {
        &action
    };
    match tool.as_str() {
        "work" => { crate::agent::work::parse(&action, params)?; }
        "local_shell" => {
            if let Err(error) = text(&tool, params, &["command", "cmd", "commandline"], false) {
                return Err(format!("{error}\n本次在参数预检阶段拒绝，命令尚未执行。示例：{{\"tool\":\"local_shell\",\"params\":{{\"command\":\"cargo check\"}}}}。若要列目录，请使用 local_file(action=\"list\", path=\".\")。"));
            }
            for (field, kind) in [("args", "string[]"), ("cwd", "string"), ("background", "boolean")] {
                optional(&tool, params, field, kind).map_err(|error|
                    format!("{error}\n本次在参数预检阶段拒绝，命令尚未执行；请修正 params.{field}，无需改动命令内容。"))?;
            }
        }
        "local_file" => {
            let act = super::local_file::resolve_act(act, params);
            let write_shaped = ["content", "target_content", "replacement_content", "edits"]
                .iter()
                .any(|k| params.get(*k).is_some());
            if act == "read" && write_shaped {
                return Err("❌ local_file 的有效 action 为 'read'（省略动作时默认 read），但参数含 content/target_content/replacement_content/edits 写入字段。本次参数预检拒绝，文件未修改；请显式指定 action='write'、action='edit' 或 action='multi_edit' 及对应参数。".to_string());
            }
            match act {
                "read" | "write" | "edit" | "multi_edit" => text(&tool, params, &["path"], false)?,
                "list" => optional(&tool, params, "path", "string")?,
                _ => return Err(format!("❌ [非法动作] local_file 收到 action='{act}'；允许 read、write、edit、multi_edit、list。本次参数预检拒绝，文件未修改；若需读取用 action='read'，写入用 action='write'+content，替换用 action='edit'+target_content+replacement_content。")),
            }
            if act == "read" {
                super::local_file::validate_read_range(params)?;
            }
            if act == "write" {
                text(&tool, params, &["content"], true)?;
            }
            if act == "multi_edit" {
                let edits = params["edits"].as_array().filter(|v| !v.is_empty())
                    .ok_or("local_file.multi_edit 需要非空 edits 数组，本次未写入。")?;
                for (index, edit) in edits.iter().enumerate() {
                    let label = format!("local_file.multi_edit 第 {} 项", index + 1);
                    text(&label, edit, &["target_content"], false)?;
                    text(&label, edit, &["replacement_content"], true)?;
                }
            }
            if act == "edit" {
                text(&tool, params, &["target_content"], false)?;
                text(&tool, params, &["replacement_content"], true)?;
            }
            optional(&tool, params, "force", "boolean")?;
        }
        "mcp_manager" => {
            let normalized = super::mcp_manager::action_name(action.as_str(), params);
            let act = normalized.as_str();
            match act {
                "add_http" | "quick_connect" => text(&tool, params, &["url"], false)?,
                "delete" | "toggle" | "update" | "list_tools" | "diagnose" | "refresh" => text(&tool, params, &["name"], false)?,
                "test" if params.get("url").is_none() && params.get("command").is_none() => text(&tool, params, &["name"], false)?,
                "ensure_runtime" => text(&tool, params, &["runtime"], false)?,
                "search_registry" => text(&tool, params, &["query"], false)?,
                "add_stdio" => {
                    text(&tool, params, &["name"], false)?;
                    text(&tool, params, &["command"], false)?;
                }
                "install_ref" => text(&tool, params, &["reference", "package", "url"], false)?,
                _ => {}
            }
            for field in ["name","command","url","token","bearer_token","transport","http_transport","capability_card","model_id"] {
                optional(&tool, params, field, "string")?;
            }
            for field in ["args","append_args"] { optional(&tool, params, field, "string[]")?; }
            for field in ["env","headers"] {
                optional(&tool, params, field, "object")?;
                if params[field].as_object().is_some_and(|m|m.values().any(|v|!v.is_string())) {
                    return Err(format!("mcp_manager.{field} 要求字符串键值对，未执行"));
                }
            }
            if act == "toggle" {
                optional(&tool, params, "enabled", "boolean")?;
            }
        }
        "artifact_manager" | "artifact_store" => {
            if matches!(
                act,
                "" | "create_document" | "save_artifact" | "write_document"
            ) {
                // 缺正文不是空文件；显式 content:"" 仍是合法的空产物。
                text(
                    &tool,
                    params,
                    &["content", "content_markdown", "markdown", "code", "html"],
                    true,
                ).map_err(|error| format!("{error}\nartifact_manager 省略 action 时默认 create_document；若需登记已有文件，请显式指定 action='register_file' 并提供 path。本次参数预检拒绝，未创建或登记产物。"))?;
            }
        }
        "child_task" => {
            crate::agent::child_task::models::requested(params)?;
            let effective=crate::agent::child_task::request_action(act,params);
            if params.get("executor").is_some() {
                if effective != "dispatch" || params["executor"] != crate::agent::external_agents::EXECUTOR {
                    return Err("executor 仅用于子任务派发，可选值 project_external；本次未执行。".into());
                }
                if params.as_object().is_some_and(|fields| fields.keys().any(|field| !matches!(field.as_str(), "executor" | "action" | "task" | "context" | "external_agent_id"))) {
                    return Err("外部 Agent 派发只接受 executor、task 和可选 context、external_agent_id；本次未启动。".into());
                }
            }
            if params.get("external_agent_id").is_some() {
                if params["executor"] != crate::agent::external_agents::EXECUTOR {
                    return Err("external_agent_id 仅用于 executor='project_external' 的派发；本次未执行。".into());
                }
                text(&tool, params, &["external_agent_id"], false)?;
            }
            match effective.as_str(){
                "send"|"ask"=>crate::agent::agent_mailbox::validate_payload(params)?,
                "read_agent_result"=>{text(&tool,params,&["child_run_id"],false)?;optional(&tool,params,"view","string")?;optional(&tool,params,"offset","非负整数")?;optional(&tool,params,"limit","非负整数")?;optional(&tool,params,"output_id","string")?;},
                "result"|"status"|"cancel"=>{text(&tool,params,&["child_run_id"],false)?;optional(&tool,params,"output_id","string")?;},
                "resume"=>{text(&tool,params,&["child_run_id"],false)?;text(&tool,params,&["message"],false)?;if params["message"].as_str().unwrap().chars().count()>65_536{return Err("追问超过 65536 字符，未执行。".into())}},
                "receipt"=>text(&tool,params,&["message_id"],false)?,
                "models"|"list"=>{optional(&tool,params,"offset","非负整数")?;if effective=="list" {optional(&tool,params,"limit","非负整数")?;optional(&tool,params,"scope","string")?;if params.get("scope").is_some() && !matches!(params["scope"].as_str(),Some("current"|"history")) {return Err("child_task.list.scope 仅允许 current/history；本次未查询。".into());}}},
                "inbox"=>{optional(&tool,params,"child_run_id","string")?;optional(&tool,params,"offset","非负整数")?;optional(&tool,params,"limit","非负整数")?;},
                "wait"=>{optional(&tool,params,"child_run_id","string")?;optional(&tool,params,"timeout_secs","非负整数")?;},
                "dispatch" => {
                    optional(&tool, params, "profile", "string")?;
                    crate::agent::execution::runtime::ExecutionConfig::parse_declaration(params)?;
                    if params.get("action").is_none() && params.get("task").is_none()
                        && params["child_run_id"].as_str().is_some()
                        && (act.is_empty() || act.eq_ignore_ascii_case("child_task"))
                    {
                        return Err("child_task 缺少 action；仅提供 child_run_id 不会查询。查状态用 action='status'，查交付用 action='read_agent_result'，等待用 action='wait'。本次未执行。".into());
                    }
                    text(&tool, params, &["task"], false)?;
                    optional(&tool, params, "context", "string")?;
                    let size = params["task"].as_str().unwrap().chars().count()
                        + params.get("context").and_then(Value::as_str).unwrap_or_default().chars().count();
                    if size > 65_536 {
                        return Err("child_task 的 task + context 超过 65536 字符；本次未执行。请用已有引用。".into());
                    }
                }
                _=>return Err(format!("未知 child_task action='{effective}'；允许 dispatch/result/resume/status/list/models/send/ask/read_agent_result/inbox/receipt/wait/cancel；本次未执行。")),
            }
        }
        "request_plan_review" | "request_stage_review" => {
            optional(&tool, params, "question", "string")?;
            optional(&tool, params, "inherit_parent_context", "boolean")?;
        }
        "wait_jobs" => {
            optional(&tool, params, "job_ids", "string[]")?;
            optional(&tool, params, "timeout_secs", "非负整数")?;
        }
        "watch_stop" => optional(&tool, params, "watch_id", "string")?,
        "job_cancel" => text(&tool, params, &["job_id", "id"], false)?,
        "child_writer" if matches!(act, "apply" | "apply_diff" | "apply_changes") => {
            text(&tool, params, &["child_run_id"], false)?;
        }
        "child_writer" if params["execution"]["workspace"] == "isolated" => {
            return Err(crate::agent::child_writer::ISOLATED_WRITER_RETIRED.into());
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn rejection(error: String) -> DispatchResult {
    DispatchResult {
        view: None,
        stdout: String::new(),
        stderr: error,
        success: false,
        route: INVALID_INPUT_ROUTE.to_string(),
    }
}

pub(crate) fn native_rejection(tool: &str, action: &str, params: &Value) -> Option<DispatchResult> {
    validate_native(tool, action, params).err().map(rejection)
}

pub(crate) fn validate_child_item(db: &DbState, tool: &str, params: &Value) -> Result<(), String> {
    validate_child_item_with_role(db, tool, params, true)
}

fn validate_child_item_with_role(db: &DbState, tool: &str, params: &Value, validate_role: bool) -> Result<(), String> {
    if !params.is_object() {
        return Err(type_error(tool, "params", "object", params));
    }
    crate::agent::execution::runtime::ExecutionConfig::parse(params, if tool=="child_task" {"task"}else{tool})?;
    optional(tool, params, "role", "string")?;
    optional(tool, params, "custom_inputs", "object")?;
    optional(tool, params, "inherit_parent_context", "boolean")?;
    if tool == "child_reviewer" {
        crate::agent::child_task::models::requested(params)?;
    }
    if tool == "child_writer" {
        optional(tool, params, "test_command", "string")?;
    }
    let mut effective = params.clone();
    if let Some(role) = params.get("role").and_then(Value::as_str).filter(|_| validate_role) {
        // 角色不存在/已禁用/DB 读取失败仍交给原权限派发层；预检不替代权限裁决。
        if let Ok(Some(card)) = super::role_manager::resolve_enabled_card(db, role) {
            super::role_manager::validate_dispatch_inputs(&card, params.get("custom_inputs"))?;
            if tool == "child_writer" {
                effective = super::role_manager::merge_writer_defaults(&card, params);
            }
        }
    }
    if tool == "child_writer" {
        optional(tool, params, "focus_paths", "string[]")?;
    }
    if matches!(tool,"child_worker"|"child_writer") && effective["execution"]["workspace"]!="isolated" {
        let normalized=crate::agent::child_task::presets::requested(effective.clone(),Some(if tool=="child_worker" {"worker"}else{"writer"}))?;
        validate_native("child_task","dispatch",&normalized)?;
    }
    if tool == "child_writer" && effective["execution"]["workspace"]=="isolated" {
        return Err(crate::agent::child_writer::ISOLATED_WRITER_RETIRED.into());
    }
    Ok(())
}

/// 主循环在任何会改变审查/冷却/读取台账的门禁之前调用。
/// 复合树的每个原生叶子还会在 execute_command_inner 内单独预检。
pub(crate) fn instruction_rejection(
    db: &DbState,
    inst: &AgentInstruction,
) -> Option<DispatchResult> {
    instruction_rejection_inner(db, inst, None)
}

pub(crate) fn instruction_rejection_for_run(
    db: &DbState,
    inst: &AgentInstruction,
    session: &str,
    task: &str,
    step: usize,
) -> Option<DispatchResult> {
    instruction_rejection_inner(db, inst, Some((session, task, step)))
}

fn instruction_rejection_inner(
    db: &DbState,
    inst: &AgentInstruction,
    run: Option<(&str, &str, usize)>,
) -> Option<DispatchResult> {
    if inst.submit_plan.is_some() || inst.prepare_finish.is_some() {
        return None;
    }
    if let Some(Err(error)) = inst.resolved_local_shell_params() { return Some(rejection(error)); }
    let raw_tool = inst.get_tool().to_ascii_lowercase();
    let action = inst.get_action();
    let action_lc = action.to_ascii_lowercase();
    let tool = if raw_tool == "core"
        && matches!(
            action_lc.as_str(),
            "child_task"
                | "wait_jobs"
                | "watch_stop"
                | "job_cancel"
                | "child_writer"
                | "child_worker"
                | "child_reviewer"
        ) {
        action_lc.as_str()
    } else {
        raw_tool.as_str()
    };
    let params = inst.get_params();
    if tool == "work" && inst.dispatches.is_some() {
        return Some(rejection("work 需要逐项单独调用，未执行 dispatches。".into()));
    }
    if matches!(tool, "request_plan_review" | "request_stage_review")
        && (inst.parallel.is_some() || inst.plan_tree.is_some() || !inst.commands.is_empty()
            || inst.dispatches.is_some() || params.get("dispatches").is_some()) {
        return Some(rejection(format!("{tool} 请作为单个工具调用，使用 params.question 指明关注点。本次未派审。")));
    }
    if tool == "child_task" && (inst.dispatches.is_some() || params.get("dispatches").is_some()) {
        return Some(rejection("child_task 暂不支持 dispatches，请逐次派发；已派发的任务可并行运行。".into()));
    }
    if tool == "child_writer"
        && matches!(action_lc.as_str(), "apply" | "apply_diff" | "apply_changes")
    {
        return native_rejection(tool, &action, &params);
    }
    if matches!(tool, "child_writer" | "child_worker" | "child_reviewer") {
        if let Some(error) = native_rejection(tool, &action, &params) {
            return Some(error);
        }
        if let Err(error) = inst.checked_dispatches() { return Some(rejection(error)); }
        let items = inst.get_dispatch_items();
        let errors: Vec<_> = items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let registered = run.is_some_and(|(session, task, step)| {
                    let profile = match tool { "child_worker" => "worker", "child_writer" => "writer", _ => return false };
                    let Ok(requested) = crate::agent::child_task::presets::requested(item.clone(), Some(profile)) else { return false };
                    let slot = (items.len() > 1).then_some(i);
                    let key = crate::agent::child_task::dispatch::key(task, step, &requested, slot);
                    crate::agent::child_task::find_task(db, session, &key).ok().flatten().is_some()
                });
                validate_child_item_with_role(db, tool, item, !registered)
                    .err()
                    .map(|e| format!("[{}/{}] {e}", i + 1, items.len()))
            })
            .collect();
        // 保持批量部分成功语义：有合法项就交原派发层逐项裁决，不吞掉合法兄弟项。
        if !errors.is_empty() && errors.len() == items.len() {
            return Some(rejection(errors.join("\n")));
        }
        return None;
    }
    native_rejection(tool, &action, &params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    fn empty_db() -> DbState {
        DbState(Arc::new(Mutex::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        )))
    }

    #[test]
    fn nested_child_worker_batch_passes_preflight_and_ambiguous_batch_does_not() {
        let valid: AgentInstruction = serde_json::from_value(json!({"tool":"child_worker", "command":{"dispatches":[{"task":"A"},{"task":"B"}]}})).unwrap();
        assert!(instruction_rejection(&empty_db(), &valid).is_none());
        let bad: AgentInstruction = serde_json::from_value(json!({"tool":"child_worker", "command":{"dispatches":[{"task":"A"}],"task":"B"}})).unwrap();
        assert!(instruction_rejection(&empty_db(), &bad).unwrap().stderr.contains("批量派发"));
        let partial: AgentInstruction = serde_json::from_value(json!({"tool":"child_worker", "params":{"dispatches":[{"task":"A"},{}]}})).unwrap();
        assert!(instruction_rejection(&empty_db(), &partial).is_none());
        let general: AgentInstruction = serde_json::from_value(json!({"tool":"child_task", "params":{"action":"dispatch","dispatches":[{"task":"A"}]}})).unwrap();
        assert!(instruction_rejection(&empty_db(), &general).unwrap().stderr.contains("逐次派发"));
    }

    #[test]
    fn voluntary_review_tools_validate_focus_and_standalone_shape() {
        for tool in ["request_plan_review", "request_stage_review"] {
            for params in [json!({}), json!({"question":"空值行为是否一致？","inherit_parent_context":false})] {
                let inst = serde_json::from_value(json!({"tool":tool,"params":params})).unwrap();
                assert!(instruction_rejection(&empty_db(), &inst).is_none());
            }
            for params in [json!({"question":false}), json!({"dispatches":[{}]})] {
                let inst = serde_json::from_value(json!({"tool":tool,"params":params})).unwrap();
                let result = instruction_rejection(&empty_db(), &inst).unwrap();
                assert_eq!(result.route, INVALID_INPUT_ROUTE);
            }
        }
    }

    #[test]
    fn malformed_shell_gets_parameter_error_not_review() {
        let inst: AgentInstruction = serde_json::from_value(
            json!({"tool":"local_shell","command":{"path":"src/components/agent","depth":1}}),
        )
        .unwrap();
        let r = instruction_rejection(&empty_db(), &inst).unwrap();
        assert_eq!(r.route, INVALID_INPUT_ROUTE);
        assert!(r.stderr.contains("'command'"));
        assert!(r.stderr.contains("local_file"));
        assert!(!r.stderr.contains("审查"));
    }

    #[test]
    fn local_file_missing_write_fields_are_preflight_errors() {
        for (action, params, missing) in [
            ("write", json!({"path":"a.txt"}), "content"),
            (
                "edit",
                json!({"path":"a.txt","target_content":"a"}),
                "replacement_content",
            ),
        ] {
            let r = native_rejection("local_file", action, &params).unwrap();
            assert!(r.stderr.contains(missing));
        }
        assert!(validate_native(
            "local_file",
            "write",
            &json!({"path":"a","content":"","future_key":true})
        )
        .is_ok());
        assert!(validate_native(
            "local_file",
            "edit",
            &json!({"path":"a","target_content":"a","replacement_content":""})
        )
        .is_ok());
    }

    #[test]
    fn local_file_read_alias_and_inner_read_are_preserved() {
        assert!(validate_native("local_file", "local_file", &json!({"path":"a.txt"})).is_ok());
        assert!(validate_native(
            "local_file",
            "write",
            &json!({"action":"read","path":"a.txt"})
        )
        .is_ok());
        assert!(validate_native("local_file", "list", &json!({})).is_ok());
    }

    #[test]
    fn shell_aliases_and_extra_fields_are_preserved() {
        for k in ["command", "cmd", "commandline"] {
            let mut p = json!({"args":["a"],"future_key":"ok"});
            p[k] = json!("echo");
            assert!(validate_native("LOCAL_SHELL", "exec", &p).is_ok());
        }
        assert!(validate_native("remote/local_shell", "exec", &json!({"arbitrary":42})).is_ok());
    }

    #[test]
    fn mcp_missing_fields_precede_confirmation_and_wrong_enabled_is_not_true() {
        assert!(native_rejection("mcp_manager", "add_http", &json!({}))
            .unwrap()
            .stderr
            .contains("url"));
        assert!(validate_native("mcp_manager", "toggle", &json!({"name":"x"})).is_ok());
        assert!(validate_native(
            "mcp_manager",
            "toggle",
            &json!({"name":"x","enabled":false})
        )
        .is_ok());
        for bad in [json!("false"), json!(null), json!(0)] {
            assert!(
                validate_native("mcp_manager", "toggle", &json!({"name":"x","enabled":bad}))
                    .is_err()
            );
        }
        assert!(validate_native("mcp_manager", "install_ref", &json!({"package":"pkg"})).is_ok());
    }

    #[test]
    fn artifact_content_is_required_but_explicit_empty_and_aliases_are_allowed() {
        for p in [json!({}), json!({"content":null}), json!({"content":42})] {
            assert!(validate_native("artifact_manager", "create_document", &p).is_err());
        }
        for key in ["content", "content_markdown", "markdown", "code", "html"] {
            let mut p = json!({});
            p[key] = json!("");
            assert!(validate_native("artifact_store", "save_artifact", &p).is_ok());
        }
        assert!(validate_native("artifact_manager", "list_artifacts", &json!({})).is_ok());
    }

    #[test]
    fn optional_job_and_watch_fields_distinguish_absent_from_wrong_type() {
        assert!(validate_native("wait_jobs", "", &json!({})).is_ok());
        assert!(validate_native("wait_jobs", "", &json!({"job_ids":[]})).is_ok());
        for p in [
            json!({"job_ids":"id"}),
            json!({"job_ids":["id",1]}),
            json!({"job_ids":null}),
        ] {
            assert!(validate_native("wait_jobs", "", &p).is_err());
        }
        assert!(validate_native("watch_stop", "", &json!({})).is_ok());
        assert!(validate_native("watch_stop", "", &json!({"watch_id":"id"})).is_ok());
        assert!(validate_native("watch_stop", "", &json!({"watch_id":12})).is_err());
    }

    #[test]
    fn writer_request_and_apply_are_validated_before_dispatch() {
        for p in [json!({}), json!({"task":"fix","test_command":false})] {
            let inst: AgentInstruction =
                serde_json::from_value(json!({"tool":"child_writer","command":p})).unwrap();
            assert!(instruction_rejection(&empty_db(), &inst).is_some());
        }
        let optional: AgentInstruction = serde_json::from_value(json!({"tool":"child_writer","command":{"task":"fix"}})).unwrap();
        assert!(instruction_rejection(&empty_db(), &optional).is_none());
        assert!(native_rejection("child_writer", "apply_diff", &json!({})).is_some());
        assert!(validate_native("child_writer", "apply", &json!({"child_run_id":"id"})).is_ok());
    }

    #[test]
    fn mixed_child_batch_keeps_existing_partial_success_semantics() {
        let inst: AgentInstruction =
            serde_json::from_value(json!({"tool":"child_writer","dispatches":[
                {"task":"fix","test_command":"cargo check"}, {"task":"fix","test_command":false}
            ]}))
            .unwrap();
        assert!(instruction_rejection(&empty_db(), &inst).is_none());
    }
    #[test]
    fn invalid_toggle_cannot_update_plugin_row() {
        let db = empty_db();
        db.0.lock().unwrap().execute_batch("CREATE TABLE mcp_plugins(name TEXT, enabled INTEGER); INSERT INTO mcp_plugins VALUES ('test',0);").unwrap();
        let r = super::super::mcp_manager::dispatch(
            &db,
            "toggle",
            &json!({"name":"test","enabled":"false"}),
        );
        assert_eq!(r.route, INVALID_INPUT_ROUTE);
        let enabled: i64 =
            db.0.lock()
                .unwrap()
                .query_row(
                    "SELECT enabled FROM mcp_plugins WHERE name='test'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
        assert_eq!(enabled, 0);
    }

    #[test]
    fn batch_invalid_item_is_rejected_without_discarding_valid_sibling() {
        let db = empty_db();
        let bad = json!({"task":"fix","test_command":"cargo check","focus_paths":"a.rs"});
        let good = json!({"task":"fix","test_command":"cargo check"});
        assert!(validate_child_item(&db, "child_writer", &bad).is_err());
        assert!(validate_child_item(&db, "child_writer", &good).is_ok());
        let inst: AgentInstruction =
            serde_json::from_value(json!({"tool":"child_writer","dispatches":[bad,good]})).unwrap();
        assert!(instruction_rejection(&db, &inst).is_none());
    }

    #[test]
    fn role_writer_defaults_still_apply_before_required_request_checks() {
        let db = empty_db();
        db.0.lock().unwrap().execute_batch("CREATE TABLE agent_role_cards(id TEXT, name TEXT, label TEXT, model_id TEXT, persona_prompt TEXT, scope_hints TEXT, default_test_command TEXT, enabled INTEGER, allowed_kinds TEXT, hard_scope TEXT, max_concurrency INTEGER, custom_schema TEXT, focus_domains TEXT, input_schema TEXT, allowed_skills TEXT, allowed_mcp TEXT, execution_defaults TEXT NOT NULL DEFAULT '', model_locked INTEGER NOT NULL DEFAULT 0);").unwrap();
        db.0.lock().unwrap().execute_batch("INSERT INTO agent_role_cards VALUES ('id','writer_role','Writer','','','src/a.rs','cargo check',1,'writer','',0,'','','','','','',0);").unwrap();
        let inst: AgentInstruction = serde_json::from_value(
            json!({"tool":"child_writer","command":{"role":"writer_role","task":"fix"}}),
        )
        .unwrap();
        assert!(
            super::super::role_manager::resolve_enabled_card(&db, "writer_role")
                .unwrap()
                .is_some()
        );
        assert!(
            instruction_rejection(&db, &inst).is_none(),
            "角色默认测试命令须先合并，不能被预检误报缺参"
        );
        assert!(
            validate_child_item(
                &db,
                "child_writer",
                &json!({"role":"writer_role","task":"fix","test_command":false})
            )
            .is_err(),
            "传错不能被角色默认值悄悄替换"
        );
    }
}
