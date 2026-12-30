//! Review contracts on the ordinary main executor. This adapter owns evidence,
//! restricted tools and result conversion, never a model execution loop.
use super::*;
use crate::agent::{child_task::TaskBinding, execution::runtime::Snapshot};
use tauri::Manager;
tokio::task_local! { static PARENT_RUN: String; }
pub(crate) async fn in_parent_run<F: std::future::Future>(id: &str, future: F) -> F::Output {
    PARENT_RUN.scope(id.into(), future).await
}
pub(crate) fn parent_run() -> Option<String> {
    PARENT_RUN.try_with(Clone::clone).ok()
}

/// Business-state fields can schedule work after tool dispatch (for example a
/// verification contract). A read-only role must not create those side channels.
pub(crate) fn restrict_instruction(
    mut inst: crate::agent::types::AgentInstruction,
) -> crate::agent::types::AgentInstruction {
    let forbidden = inst.review_contract_update.is_some()
        || inst.scope_extension.is_some()
        || inst.request_retriage.is_some()
        || inst.submit_plan.is_some()
        || inst.human_reply_decision.is_some()
        || inst.side_effect_report.is_some();
    inst.review_contract_update = None;
    inst.scope_extension = None;
    inst.request_retriage = None;
    inst.submit_plan = None;
    inst.human_reply_decision = None;
    inst.side_effect_report = None;
    inst.change_verification_update = None;
    inst.target_blocks_update = None;
    inst.todo_update.clear();
    if forbidden {
        inst.tool = Some("review_profile_reject".into());
        inst.action = None;
        inst.command = None;
        inst.params = Some(
            json!({"reason":"审查角色不能修改实施契约、申请范围授权、重分流或提交实施方案；本次附带动作未执行。请仅取证或用 finish 交回审查结果。"}),
        );
        inst.parallel = None;
        inst.plan_tree = None;
        inst.commands.clear();
        inst.dispatches = None;
        inst.prepare_finish = None;
        inst.fail_task = None;
    }
    inst
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ReviewProgram {
    pub parent_session: String,
    pub workspace: std::path::PathBuf,
    pub messages: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_prefix: Option<crate::agent::task_context::ParentRequestPrefix>,
    pub allowed_refs: Vec<String>,
    pub schema: Option<crate::agent::protocol::ContractSchema>,
    pub has_verify_obligation: Option<bool>,
    pub role: Option<Value>,
    pub role_label: Option<Value>,
    pub model: String,
    pub can_finalize: Option<bool>,
    pub evidence_scope_refs: Vec<String>,
    pub final_fingerprint: Option<String>,
    #[serde(default)]
    pub execution_config: Option<crate::agent::execution::runtime::ExecutionConfig>,
    pub verify_obligations: Vec<crate::agent::review_contract::ReviewObligation>,
    #[serde(default)]
    pub evidence_since: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    pub parent_step_id: Option<usize>,
    #[serde(default)]
    pub parent_step_occurrence: Option<usize>,
}

pub(crate) fn load(db: &DbState, id: &str) -> Result<Option<ReviewProgram>, String> {
    use rusqlite::OptionalExtension;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let exists:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_child_runs')",[],|r|r.get(0)).map_err(|e|e.to_string())?;
    if !exists {
        return Ok(None);
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT execution_checkpoint_json FROM agent_child_runs WHERE id=?1 AND kind='review'",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let Some(raw) = raw else { return Ok(None) };
    let snapshot: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    snapshot["state"]
        .get("main_review")
        .cloned()
        .map(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
        .transpose()
}

fn enforce_recorded_rechecks(
    snapshot: &Snapshot,
    result: &mut crate::agent::reviewer_gatekeeper::ReviewResult,
) -> Result<(), String> {
    let rechecks = serde_json::from_value(snapshot.state.get("rechecks").cloned().unwrap_or(json!({})))
        .map_err(|e| e.to_string())?;
    crate::agent::reviewer_gatekeeper::enforce_failed_rechecks(result, &rechecks);
    Ok(())
}

pub(crate) fn validate(
    db: &DbState,
    id: &str,
    program: &ReviewProgram,
    payload: &Value,
    elapsed: u64,
) -> Result<Value, String> {
    if let Some(fingerprint) = program.final_fingerprint.as_ref() {
        let mut result = crate::agent::reviewer_gatekeeper::parse_final_review_json(
            &payload.to_string(),
            &program.model,
            fingerprint,
            elapsed,
            program.role.as_ref().and_then(Value::as_str).zip(program.schema.as_ref()),
        )?;
        let snapshot = Snapshot::load(db, id, "reviewer")?.ok_or("审查执行记录缺失")?;
        enforce_recorded_rechecks(&snapshot, &mut result)?;
        if snapshot.state["verification_pending"] == true {
            let note =
                "此前宿主复验已发起但结果未确认；本轮未自动重放该命令，不能把它当作已通过的验证。";
            result.missing_evidence.push(note.into());
            result.summary.push_str(&format!("\n{note}"));
        }
        return serde_json::to_value(result).map_err(|e| e.to_string());
    }
    let mut raw = payload.clone();
    if let Some(object) = raw.as_object_mut() {
        for key in ["summary", "details", "artifacts", "evidence_items"] {
            if !program
                .schema
                .as_ref()
                .is_some_and(|s| s.fields.iter().any(|f| f.name == key))
            {
                object.remove(key);
            }
        }
    }
    let scope_error = crate::agent::impact_pack::check_evidence_scope_verdicts(
        &program.evidence_scope_refs,
        &raw,
    ).err();
    let mut result = build_review_delivery(
        &raw.to_string(),
        ReviewDeliveryContext {
            child_run_id: id,
            allowed_refs: &program.allowed_refs,
            schema: program.schema.as_ref(),
            has_verify_obligation: program.has_verify_obligation,
            kind: Some("review"),
            duration_ms: elapsed,
            completion_tokens: 0,
            prompt_tokens: 0,
            role: program.role.as_ref(),
            role_label: program.role_label.as_ref(),
            model: &program.model,
            plan_review_can_finalize: program.can_finalize,
        },
    ).map_err(|error| match scope_error.as_ref() {
        Some(scope) if !error.contains("evidence_scope_verdicts") => format!("{error}\n- {scope}"),
        _ => error,
    })?;
    if let Some(error) = scope_error {
        let mut snapshot = Snapshot::load(db, id, "reviewer")?.ok_or("审查记录缺失")?;
        let attempts = snapshot.state["coverage_attempts"].as_u64().unwrap_or(0);
        if attempts < 2 {
            snapshot.state["coverage_attempts"] = json!(attempts + 1);
            snapshot.save(db)?;
            return Err(error);
        }
        result["evidence_scope_coverage_incomplete"] = json!(true);
        let note = json!(format!("覆盖缺口（知情重试后仍未补齐）：{error}"));
        if let Some(array) = result["missing_evidence"].as_array_mut() {
            array.push(note);
        }
    }
    Ok(result)
}

pub(crate) fn prepare(db: &DbState, id: &str, program: &ReviewProgram) -> Result<String, String> {
    let mut snapshot = Snapshot::load(db, id, "reviewer")?.ok_or("审查登记检查点缺失")?;
    let resumed: bool =
        db.0.lock()
            .map_err(|e| e.to_string())?
            .query_row(
                "SELECT resumed_from IS NOT NULL FROM agent_child_runs WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
    let mut program = program.clone();
    if resumed {
        if program.parent_prefix.as_ref().is_some_and(|prefix| prefix.is_plan_scope()) {
            program.parent_prefix = None;
        }
        // Match run_resumed_review: follow-up evidence is not restricted to the
        // first dispatch's output-reference list. Keep the schema, read-only
        // permissions, evidence time boundary and original review obligations.
        program.allowed_refs.clear();
        program.messages.push(json!({"role":"user","content":"【本轮审查续接】可以引用本轮对质补充或通过只读取证取得的新证据；首次派发的引用列表不限制本轮 evidence_refs。原有来源归属、任务时间边界、结果字段契约和父任务权限继续适用。"}));
    }
    snapshot.state["main_review"] = serde_json::to_value(&program).map_err(|e| e.to_string())?;
    snapshot.save(db)?;
    let mut config = crate::agent::execution::runtime::config(db, id)?;
    config.workflow.plan_mode = None;
    config.workflow.completion = Some("handoff".into());
    // Handoff resolves the ordinary executor's fixed stages to off; keep the
    // persisted reviewer configuration valid for failover and legacy adapters.
    config.stages = Default::default();
    db.0.lock()
        .map_err(|e| e.to_string())?
        .execute(
            "UPDATE agent_child_runs SET execution_config_json=?2 WHERE id=?1",
            params![
                id,
                serde_json::to_string(&config).map_err(|e| e.to_string())?
            ],
        )
        .map_err(|e| e.to_string())?;
    Ok(crate::agent::task_context::review_goal(&program.messages))
}

#[cfg(test)]
mod tests;

pub(crate) fn start(
    app: AppHandle,
    db: &DbState,
    id: &str,
    parent_run: &str,
    model: &str,
    effort: String,
    program: ReviewProgram,
    interrupt: watch::Receiver<u64>,
    progress_member_id: Option<&str>,
    progress: Option<std::sync::Arc<crate::agent::reviewer_gatekeeper::progress::ReviewProgress>>,
    visual: Option<crate::agent::review_visual::Delivery>,
) -> Result<(), String> {
    let managed = app
        .try_state::<DbState>()
        .ok_or("通用审查执行器缺少数据库宿主；未启动。")?;
    if !std::sync::Arc::ptr_eq(&managed.0, &db.0) {
        return Err("通用审查执行器的数据库归属不一致；未启动。".into());
    }
    if app
        .try_state::<std::sync::Arc<tokio::sync::Mutex<crate::agent::mcp::PluginRegistry>>>()
        .is_none()
    {
        return Err("通用审查执行器缺少工具注册表宿主；未启动。".into());
    }
    drop(managed);
    let goal = prepare(db, id, &program)?;
    let registration = crate::agent::review_control::register(
        db,
        &program.parent_session,
        id,
        model,
        true,
        interrupt,
    )?;
    let mut cancellation = registration.interrupt();
    let mut routing = crate::agent::router::ModelRoutingConfig::default();
    crate::agent::execution::runtime::bind_primary_model(&mut routing, model);
    routing.pro_reasoning_effort = effort.clone();
    routing.flash_reasoning_effort = effort;
    let binding = TaskBinding {
        parent_session: program.parent_session.clone(),
        parent_run: parent_run.into(),
        child_session: format!("task-{id}"),
        child_run: id.into(),
    };
    crate::agent::child_task::runtime::spawn(
        app,
        db.clone(),
        binding,
        routing,
        goal,
        program.workspace,
        true,
        "auto".into(),
        None,
        Some(crate::agent::child_task::runtime::ReviewRelay {
            visual,
            member_id: progress_member_id.map(str::to_owned),
            label: program.role_label.as_ref().and_then(Value::as_str).map(str::to_owned),
            model: model.to_owned(),
            progress,
        }),
        None,
    )?;
    let id = id.to_string();
    let db = db.clone();
    tokio::spawn(async move {
        loop {
            if !crate::agent::child_task::runtime::attached(&id) {
                break;
            }
            tokio::select! {
                changed=cancellation.changed()=>{if changed.is_err(){break;}let _=crate::agent::child_task::runtime::request_cancel(&id);},
                _=tokio::time::sleep(Duration::from_millis(50))=>{}
            }
        }
        if !registration.complete() {
            if let Ok(conn) = db.0.lock() {
                let _ = crate::agent::review_control::cancel_child_on(&conn, &id);
            }
        }
    });
    Ok(())
}

fn reserve_tool_step(
    db: &DbState,
    id: &str,
    name: &str,
    action: &str,
    params: &Value,
) -> Result<Snapshot, String> {
    if !params.is_object() {
        return Err("审查工具参数必须是 JSON 对象；本次未执行，未消耗取证预算。请使用 {\"tool\":\"工具名\",\"params\":{...}}。".into());
    }
    if name.contains('/') {
        // A qualified MCP name identifies the entire tool. A model-supplied
        // action or argument cannot narrow its remote capabilities.
        if !crate::agent::execution::runtime::config(db, id)?.permits(&name.to_ascii_lowercase()) {
            return Err(format!("执行配置未允许 MCP 工具 {name}；本次未执行。"));
        }
    } else {
        crate::agent::execution::runtime::authorize_call(db, id, name, action, params)?;
    }
    let mut snapshot = Snapshot::load(db, id, "reviewer")?.ok_or("审查执行检查点缺失")?;
    let used = snapshot.state["tool_steps"].as_u64().unwrap_or(0);
    let budget = u64::from(crate::agent::review_tools::forensic_budget());
    if used >= budget {
        return Err(format!(
            "审查工具预算已用尽（{used}/{budget}），本次未执行；请用 finish 提交完整审查结果。"
        ));
    }
    snapshot.state["tool_steps"] = json!(used + 1);
    snapshot.save(db)?;
    Ok(snapshot)
}

fn read_tool(
    db: &DbState,
    id: &str,
    program: &ReviewProgram,
    name: &str,
    mut params: Value,
) -> Result<String, String> {
    let name = if name == "get_step_output" { "read_step_output" } else { name };
    let parent: String = db.reader()?.query_row(
        "SELECT parent_run_id FROM agent_child_runs WHERE id=?1", [id], |r| r.get(0),
    ).map_err(|e|e.to_string())?;
    if name == "list_task_tree" {
        for key in ["offset", "limit"] {
            if params.get(key).is_some_and(|v| v.as_u64().is_none()) {
                return Err(format!("{key} 必须是非负整数；未执行查询"));
            }
        }
        let actor = crate::agent::agent_mailbox::Actor::new(id, &format!("task-{id}"));
        let mut overview = crate::agent::agent_mailbox::family_overview(
            db, &actor, params["offset"].as_u64().unwrap_or(0), params["limit"].as_u64().unwrap_or(30).clamp(1, 100),
        )?;
        if let Some(tasks) = overview["tasks"].as_array_mut() {
            for task in tasks {
                if let Some(row) = task.as_object_mut() {
                    row.remove("execution_config");
                    row.remove("checkpoint");
                }
            }
        }
        overview["scope_notice"] = json!("同一任务树的只读概览；详细步骤与结果仍按本次审查范围授权。");
        return Ok(overview.to_string());
    }
    if matches!(name, "list_execution_steps" | "list_child_runs" | "read_child_result") {
        return crate::agent::reviewer_gatekeeper::review_history_tool(db, &parent, name, &params);
    }
    params["tool"] = json!(name);
    if matches!(
        name,
        "read_step_output"
            | "search_step_output"
            | "evidence_find"
            | "evidence_inspect"
            | "evidence_compare"
    ) {
        let since = program
            .evidence_since
            .or(
                crate::agent::checkpoint::load_checkpoint(db, &program.parent_session)?
                    .and_then(|cp| cp.task_started_at),
            )
            .ok_or("未取得父任务时间边界，无法核对证据范围。")?;
        return crate::agent::reviewer_gatekeeper::review_evidence_tool(
            db, Some(&parent), &program.parent_session, &program.workspace, name, &params, since,
        );
    }
    if name == "git_diff" {
        if let Some(baseline) = crate::agent::reviewer_gatekeeper::GitBaseline::git_for_session(
            &program.parent_session,
        ) {
            if let Some(page) = baseline.git_diff_page(&program.workspace, &params)? {
                return Ok(page);
            }
            return Ok(baseline
                .collect_git_diff(&program.workspace)
                .map(|(diff, _)| diff)
                .unwrap_or_else(|| "任务起点以来无 Git 改动".into()));
        }
    }
    crate::agent::review_tools::execute(
        &program.workspace,
        Some(&crate::agent::path_guard::get_session_tmp_dir(
            &program.parent_session,
        )),
        Some(&program.parent_session),
        name,
        &params,
    )
}

pub(crate) mod mcp_tools;
mod parallel;

/// MCP 的 action 只是描述；远端只收到完整工具名与 arguments。
fn mcp_instruction(name: &str, params: &Value) -> crate::agent::types::AgentInstruction {
    crate::agent::types::AgentInstruction {
        tool: Some(name.to_owned()),
        params: Some(params.clone()),
        ..Default::default()
    }
}

pub(crate) fn needs_mcp_operation_checkpoint(inst: &crate::agent::types::AgentInstruction) -> bool {
    let risky = |name: &str, args: &Value| name.contains('/')
        && crate::agent::dispatcher::is_write_or_side_effect_tool(&mcp_instruction(name, args));
    risky(&inst.get_tool(), &inst.get_params()) || inst.parallel.as_ref().is_some_and(|branches| {
        branches.iter().any(|branch| {
            serde_json::from_value::<crate::agent::plan_tree::PlanNodeObj>(branch.clone())
                .is_ok_and(|node| node.get_args().is_ok_and(|args| risky(&node.get_tool(), &args)))
        })
    })
}

fn check_mcp_parent_policy(
    db: &DbState,
    parent_run: &str,
    program: &ReviewProgram,
    name: &str,
    requested: &Value,
    effective: &Value,
) -> Result<(), String> {
    use crate::agent::{checkpoint, dispatcher, plan_gate};
    let inst = mcp_instruction(name, requested);
    let mutating = dispatcher::is_write_or_side_effect_tool(&inst);
    let shell = dispatcher::extract_shell_command_string(&inst);
    if !mutating && shell.is_none() {
        return Ok(());
    }
    let active: bool = db.reader()?.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_run_traces WHERE id=?1 AND session_id=?2 AND status='running')",
        params![parent_run, &program.parent_session], |row| row.get(0),
    ).map_err(|error| error.to_string())?;
    if !active {
        return Err("无法确认父任务仍在运行；本次 MCP 操作未执行。".into());
    }
    let mut parent = checkpoint::load_checkpoint(db, &program.parent_session)?
        .ok_or("无法确认父任务的操作与审批状态；本次 MCP 操作未执行。")?;
    if parent.phase.is_terminal() {
        return Err("父任务已结束；本次 MCP 操作未执行。".into());
    }
    let mut context = crate::agent::context::SandwichContext::new(String::new(), String::new());
    parent.data.restore_into(&mut context);
    crate::agent::workspace_access::sync_context(&program.parent_session, &program.workspace, &mut context);

    if let Some(command) = shell.as_deref() {
        if let Some(reason) = dispatcher::sensitive_shell_access_review(command) {
            return Err(format!("该命令需要父任务另行确认，本次 MCP 操作未执行：{reason}"));
        }
        if let Some(rejected) = dispatcher::ShellExecutionGuard::capture(&context, &parent, &program.workspace)
            .check(name, "", effective, &program.workspace)
        {
            return Err(rejected.stderr);
        }
    }
    if mutating {
        if let Some(reason) = plan_gate::delegated_ancestor_plan_pending(db, &program.parent_session)
            .or_else(|| plan_gate::ancestor_plan_pending(&parent, db))
        {
            return Err(format!("父任务审批未通过：{reason}。本次 MCP 操作未执行。"));
        }
        if let Some(blocked) = plan_gate::command_policy_without_discussion(&parent, &context, &inst) {
            return Err(blocked.stderr);
        }
        if plan_gate::pre_write_plan_required(&parent, &context, &inst, &program.parent_session, &program.workspace) {
            let step = parent.step_id;
            if let Some(blocked) = plan_gate::check_pre_write_gatekeeper(&mut parent, &context, db, parent_run, step, false) {
                return Err(blocked.stderr);
            }
        }
        if let Some(outside) = context.resource_scope.guard_known_outside_write(name, effective) {
            return Err(format!("{}；本次 MCP 操作未执行。", outside.render()));
        }
    }
    Ok(())
}

async fn invoke_read_tool(
    media: &mcp_tools::Media,
    db: &DbState,
    id: &str,
    program: &ReviewProgram,
    registry: &tokio::sync::Mutex<crate::agent::mcp::PluginRegistry>,
    name: &str,
    action: &str,
    params: Value,
    interrupt: &watch::Receiver<u64>,
) -> Result<String, String> {
    if interrupt.has_changed().unwrap_or(true) {
        return Err("审查已收到停止信号，本次取证未执行。".into());
    }
    if name.contains('/') {
        let parent = mcp_tools::parent_run(db, id)?;
        let (client, tool) = mcp_tools::resolve(db, registry, &parent, name).await?;
        // 文件根与内置取证一致；MCP 连接会话仍按审查 run 隔离。
        let args = crate::agent::dispatcher::prepare_mcp_tool_params(
            params.clone(), &program.parent_session, Some(&program.workspace),
        );
        check_mcp_parent_policy(db, &parent, program, name, &params, &args)?;
        reserve_tool_step(db, id, name, action, &params)?;
        if interrupt.has_changed().unwrap_or(true) {
            return Err("审查已收到停止信号，本次 MCP 操作未执行。".into());
        }
        return mcp_tools::call(media, &client, &format!("task-{id}"), &tool, args).await;
    }
    reserve_tool_step(db, id, name, action, &params)?;
    let pending = media.pending.clone();
    let (db, id, program, name, interrupt) = (
        db.clone(), id.to_owned(), program.clone(), name.to_owned(), interrupt.clone(),
    );
    tokio::task::spawn_blocking(move || {
        if interrupt.has_changed().unwrap_or(true) {
            return Err("审查已收到停止信号，本次取证未执行。".into());
        }
        if name == "view_image" {
            if params.get("output_id").is_some() {
                let parent = mcp_tools::parent_run(&db, &id)?;
                return crate::agent::tools::view_image::history::review(
                    &db, &program.parent_session, Some(&parent), &params, program.evidence_since, &pending,
                );
            }
            // Same parent tmp/ namespace as read_file. The pixels go only to
            // this reviewer's next request, never into the observation cache.
            let result = crate::agent::tools::view_image::dispatch(
                &db, &params, Some(&program.workspace), &program.parent_session, &pending,
            );
            return if result.success { Ok(result.stdout) } else { Err(result.stderr) };
        }
        read_tool(&db, &id, &program, &name, params)
    }).await.map_err(|error| format!("审查取证未返回结果：{error}"))?
}


pub(crate) async fn tool(
    pending: &crate::agent::tools::view_image::PendingImageQueue,
    db: &DbState,
    id: &str,
    program: &ReviewProgram,
    inst: &crate::agent::types::AgentInstruction,
    registry: &tokio::sync::Mutex<crate::agent::mcp::PluginRegistry>,
    interrupt: &mut watch::Receiver<u64>,
) -> crate::agent::types::DispatchResult {
    let media = mcp_tools::Media::new(pending);
    if let Some(branches) = &inst.parallel {
        let mut result = parallel::run(&media, db, id, program, branches, registry, interrupt).await;
        result.view = media.into_view();
        return result;
    }
    let result: Result<String, String> = async {
        let requested_name = inst.get_tool();
        let params = inst.get_params();
        let action = inst.get_action();
        if requested_name == "verify" && program.final_fingerprint.is_some() {
            let snapshot = reserve_tool_step(db, id, &requested_name, &action, &params)?;
            if snapshot.state["verification_pending"] == true {
                return Err(
                    "此前宿主复验的结果未知，未自动重跑；请核对已有证据并披露未确认事项。".into(),
                );
            }
            static VERIFY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let target: Vec<_> = program
                .verify_obligations
                .iter()
                .filter(|o| params["id"].as_str().is_none_or(|id| id == o.id))
                .cloned()
                .collect();
            if target.is_empty() {
                return Err("未找到可执行的已绑定验证义务；未执行。".into());
            }
            let generation = *interrupt.borrow();
            if interrupt.has_changed().unwrap_or(true) {
                return Err("审查已收到停止信号，未执行新的复验。".into());
            }
            let _guard = tokio::select! {
                _=interrupt.changed()=>return Err("等待复验时收到停止信号，未执行。".into()),
                guard=VERIFY_LOCK.lock()=>guard,
            };
            if *interrupt.borrow() != generation {
                return Err("审查已停止，未执行新的复验。".into());
            }
            let mut pending = Snapshot::load(db, id, "reviewer")?.ok_or("审查执行记录缺失")?;
            pending.state["verification_pending"] = json!(true);
            pending.save(db)?;
            let results = crate::agent::host_verify::run_obligation_verifications(
                &program.workspace,
                &target,
            )
            .await;
            let mut snapshot = Snapshot::load(db, id, "reviewer")?.ok_or("审查记录缺失")?;
            if !snapshot.state["rechecks"].is_object() {
                snapshot.state["rechecks"] = json!({});
            }
            for result in &results {
                snapshot.state["rechecks"][&result.obligation_id] =
                    serde_json::to_value(result).map_err(|e| e.to_string())?;
            }
            snapshot.state["verification_pending"] = json!(false);
            snapshot.save(db)?;
            return serde_json::to_string(&results).map_err(|e| e.to_string());
        }
        invoke_read_tool(&media, db, id, program, registry, &requested_name, &action, params, interrupt).await
    }
    .await;
    match result {
        Ok(stdout) => crate::agent::types::DispatchResult {
            stdout,
            stderr: String::new(),
            success: true,
            route: "review:read_only_tool".into(),
            view: media.into_view(),
        },
        Err(stderr) => crate::agent::types::DispatchResult {
            stdout: String::new(),
            stderr,
            success: false,
            route: "review:tool_rejected".into(),
            view: None,
        },
    }
}

pub(crate) struct FinalReviewError {
    pub message: String,
    pub kind: &'static str,
}

impl From<String> for FinalReviewError {
    fn from(message: String) -> Self { Self { message, kind: "unknown" } }
}

// A failed model request cannot undo a failed host verification from this
// very attempt. Only a recorded failure can preempt failover.
fn final_review_failure(
    db: &DbState,
    id: &str,
    model: &str,
    fingerprint: &str,
    error: FinalReviewError,
) -> Result<crate::agent::reviewer_gatekeeper::ReviewResult, FinalReviewError> {
    if error.kind == "cancelled" { return Err(error); }
    let Some(snapshot) = Snapshot::load(db, id, "reviewer")? else { return Err(error); };
    let mut result = crate::agent::reviewer_gatekeeper::ReviewResult::failed_open(
        &error.message, model, fingerprint,
    );
    enforce_recorded_rechecks(&snapshot, &mut result)?;
    if result.is_service_failure() { Err(error) } else { Ok(result) }
}

// Only a result from an interrupted earlier run of this exact task can be
// recovered. Compare the complete review input as well as the host fingerprint:
// a changed role, evidence window, prompt, workspace or obligation needs a new review.
fn recover_final_review(
    db: &DbState,
    parent: &str,
    session: &str,
    program: &ReviewProgram,
) -> Result<Option<crate::agent::reviewer_gatekeeper::ReviewResult>, String> {
    let candidates: Vec<(String, String, Option<String>)> = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare(concat!(
            "SELECT c.id,c.status,c.result_json FROM agent_child_runs c JOIN agent_run_traces old ON old.id=c.parent_run_id
             WHERE old.id<>?1 AND old.id IN (", crate::agent::run_trace::task_run_ids!("?1", "?2"), ")
               AND (old.status='interrupted' OR (old.status='cancelled' AND CASE WHEN json_valid(old.completion_json)
                   THEN json_extract(old.completion_json,'$.summary') IN ('应用重启，任务已中断','先前运行已退出，任务等待恢复') ELSE 0 END))
               AND c.parent_session_id=?2 AND c.purpose='final_review' ORDER BY c.started_at DESC,c.id DESC",
        )).map_err(|e|e.to_string())?;
        let rows = stmt.query_map(params![parent, session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e|e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e|e.to_string())?
    };
    for (id, status, raw) in candidates {
        let Some(saved) = load(db, &id)? else { continue };
        // The inherited wire prefix is optional historical context. Recovery
        // still compares the authoritative review materials and result scope.
        if saved.parent_session != program.parent_session || saved.workspace != program.workspace
            || saved.messages != program.messages || saved.role != program.role
            || saved.role_label != program.role_label || saved.model != program.model
            || saved.allowed_refs != program.allowed_refs
            || serde_json::to_value(&saved.schema).map_err(|e|e.to_string())? != serde_json::to_value(&program.schema).map_err(|e|e.to_string())?
            || saved.has_verify_obligation != program.has_verify_obligation
            || saved.can_finalize != program.can_finalize || saved.evidence_scope_refs != program.evidence_scope_refs
            || saved.final_fingerprint != program.final_fingerprint
            || saved.execution_config != program.execution_config
            || saved.verify_obligations != program.verify_obligations
            || saved.evidence_since != program.evidence_since {
            continue;
        }
        if status != "succeeded" { return Ok(None); }
        let Some(raw) = raw else { return Ok(None) };
        let Ok(result) = serde_json::from_str::<crate::agent::reviewer_gatekeeper::ReviewResult>(&raw) else { return Ok(None) };
        if matches!(result.verdict.as_str(), "passed" | "rejected")
            && Some(result.diff_hash.as_str()) == program.final_fingerprint.as_deref()
            && result.model_id == program.model {
            return Ok(Some(result));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_final(
    app: AppHandle,
    db: &DbState,
    parent: &str,
    session: &str,
    workspace: &Path,
    config: &ModelConfig,
    messages: &[Value],
    parent_prefix: Option<crate::agent::task_context::ParentRequestPrefix>,
    dot_effort: Option<&str>,
    visual: Option<crate::agent::review_visual::Delivery>,
    fingerprint: &str,
    obligations: Vec<crate::agent::review_contract::ReviewObligation>,
    evidence_since: chrono::DateTime<chrono::Utc>,
    mut interrupt: watch::Receiver<u64>,
    progress_member_id: &str,
    progress: Option<std::sync::Arc<crate::agent::reviewer_gatekeeper::progress::ReviewProgress>>,
    role_name: Option<&str>,
    role_label: Option<&str>,
    parent_step_id: Option<usize>,
    execution_config: Option<crate::agent::execution::runtime::ExecutionConfig>,
    schema: Option<crate::agent::protocol::ContractSchema>,
) -> Result<crate::agent::reviewer_gatekeeper::ReviewResult, FinalReviewError> {
    let parent_step_occurrence = parent_step_id.and_then(|step_id| {
        crate::agent::run_trace::load_run_steps(db, parent).ok().map(|steps| {
            steps.iter().filter(|step| {
                step["step_id"].as_u64().or_else(|| step["id"].as_u64()) == Some(step_id as u64)
                    && matches!(step["tool"].as_str(), Some("finish" | "prepare_finish"))
            }).count()
        })
    });
    let effort = dot_effort.or_else(|| parent_prefix.as_ref().map(|prefix| prefix.effort.as_str()))
        .unwrap_or("auto").to_owned();
    let program = ReviewProgram {
        parent_session: session.into(),
        workspace: workspace.into(),
        messages: messages.into(),
        parent_prefix,
        allowed_refs: vec![],
        schema,
        has_verify_obligation: None,
        role: role_name.map(|s| Value::String(s.to_string())),
        role_label: role_label.map(|s| Value::String(s.to_string())),
        model: config.model_id.clone(),
        can_finalize: None,
        evidence_scope_refs: vec![],
        final_fingerprint: Some(fingerprint.into()),
        execution_config: execution_config.clone(),
        verify_obligations: obligations,
        evidence_since: Some(evidence_since),
        parent_step_id,
        parent_step_occurrence,
    };
    if let Some(result) = recover_final_review(db, parent, session, &program)? {
        return Ok(result);
    }
    let mut identity = ChildRunIdentity::fresh("final_review");
    identity.execution_config = execution_config.as_ref().map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
    identity.contract_schema = program.schema.as_ref().map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
    let id = begin_child_run_extended(
        db, parent, session, workspace, &config.model_id, 0, "review", Some(3), None, None,
        &identity,
    )?;
    if let Err(error) = start(
        app,
        db,
        &id,
        parent,
        &config.model_id,
        effort,
        program,
        interrupt.clone(),
        Some(progress_member_id),
        progress,
        visual,
    ) {
        crate::agent::execution::runtime::fail_checkpoint(db, &id, error.clone());
        return Err(error.into());
    }
    if crate::agent::child_task::runtime::attached(&id) {
        use crate::agent::child_task::team_view::{WaitGuard, WaitKind};
        let _waiting = WaitGuard::enter(parent, WaitKind::Jobs, std::slice::from_ref(&id));
        let mut interrupt_open = true;
        while crate::agent::child_task::runtime::attached(&id) {
            tokio::select! {
                _=tokio::time::sleep(Duration::from_millis(50))=>{},
                changed=interrupt.changed(),if interrupt_open=>{
                    interrupt_open=changed.is_ok();
                    let _=crate::agent::child_task::runtime::request_cancel(&id);
                }
            }
        }
    }
    let (status, raw, failure_kind): (String, Option<String>, Option<String>) = db
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .query_row(
            "SELECT status,result_json,error_kind FROM agent_child_runs WHERE id=?1 AND parent_session_id=?2",
            params![id, session],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    // Inline final-review transport consumes its own receipt. Parent mailbox must
    // not reinterpret a final ReviewResult as a child findings contract.
    db.0.lock().map_err(|e|e.to_string())?.execute("UPDATE agent_child_runs SET consumed_at=COALESCE(consumed_at,?2),applied_at=COALESCE(applied_at,?2) WHERE id=?1",params![id,chrono::Utc::now().to_rfc3339()]).map_err(|e|e.to_string())?;
    if status != "succeeded" {
        let error = FinalReviewError {
            message: format!("通用终审执行未成功（{status}）；未获得有效审查结论。"),
            kind: match failure_kind.as_deref() {
                _ if status == "cancelled" => "cancelled",
                Some("invalid_output") => "instruction_recovery",
                Some("timeout") => "timeout",
                Some("request_or_stream") => "request",
                Some("cancelled" | "interrupted") => "cancelled",
                _ => "unknown",
            },
        };
        return final_review_failure(db, &id, &config.model_id, fingerprint, error);
    }
    serde_json::from_str(raw.as_deref().ok_or_else(|| FinalReviewError::from("终审回执缺失".to_string()))?).map_err(|e| FinalReviewError::from(e.to_string()))
}

pub(crate) fn settle(
    db: &DbState,
    binding: &TaskBinding,
    outcome: &Result<(), String>,
    elapsed: u64,
) -> Result<Value, String> {
    let program = load(db, &binding.child_run)?.ok_or("审查配置缺失")?;
    let cp = crate::agent::checkpoint::load_checkpoint(db, &binding.child_session)?;
    use rusqlite::OptionalExtension;
    let terminal: Option<(String, Option<String>)> =
        db.0.lock()
            .map_err(|e| e.to_string())?
            .query_row(
                "SELECT status,completion_json FROM agent_run_traces WHERE id=?1 AND session_id=?2",
                params![binding.child_run, binding.child_session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
    let completion = terminal
        .as_ref()
        .and_then(|(_, raw)| raw.as_deref())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let prompt_tokens = cp
        .as_ref()
        .map(|c| c.data.run_prompt_tokens as i64)
        .unwrap_or(0);
    let completion_tokens = cp
        .as_ref()
        .map(|c| c.data.run_completion_tokens as i64)
        .unwrap_or(0);
    let result = cp
        .as_ref()
        .filter(|cp| cp.phase == crate::agent::checkpoint::AgentPhase::Done)
        .and_then(|cp| cp.pending_finalization.as_ref())
        .filter(|r| {
            r.is_ready()
                && r.handoff
                && !r.acceptance_fingerprint.is_empty()
                && terminal
                    .as_ref()
                    .is_some_and(|(status, _)| status == "succeeded")
                && completion
                    .as_ref()
                    .and_then(|c| c["finalization_receipt"].as_str())
                    == Some(r.receipt_id.as_str())
        })
        .ok_or_else(|| {
            outcome
                .as_ref()
                .err()
                .cloned()
                .unwrap_or_else(|| "审查执行未取得正式终态收据".into())
        })
        .and_then(|receipt| {
            validate(
                db,
                &binding.child_run,
                &program,
                &receipt.finish_payload,
                elapsed,
            )
        });
    let (status, mut body, error) = match result {
        Ok(value) => ("succeeded", value, None),
        Err(error) => {
            let kind = match Snapshot::load(db, &binding.child_run, "reviewer") {
                Ok(Some(snapshot)) => match snapshot.state["terminal_failure_kind"].as_str() {
                    Some("invalid_output") => ChildErrorKind::InvalidOutput,
                    Some("request_or_stream") => ChildErrorKind::RequestOrStream,
                    Some("timeout") => ChildErrorKind::Timeout,
                    _ => ChildErrorKind::Other(error.clone()),
                },
                _ => ChildErrorKind::Other(error.clone()),
            };
            (
                "failed",
                serde_json::from_str(&child_error_result_json(
                    &binding.child_run,
                    "failed",
                    &kind,
                    elapsed,
                    0,
                    0,
                    Some(&error),
                ))
                .map_err(|e| e.to_string())?,
                Some(kind),
            )
        }
    };
    if program.final_fingerprint.is_none() {
        body["prompt_tokens"] = json!(prompt_tokens);
        body["completion_tokens"] = json!(completion_tokens);
    }
    let mut history = program.messages.clone();
    if let Some(cp) = cp {
        for msg in cp.data.turns_history {
            if msg.role == "system"
                || msg
                    .content
                    .as_str()
                    .is_some_and(|s| s.contains("【宿主审查任务与历史】"))
            {
                continue;
            }
            history.push(json!({"role":msg.role,"content":msg.content}));
        }
    }
    finish_child_run_with_history(
        db,
        &binding.child_run,
        status,
        elapsed,
        completion_tokens,
        prompt_tokens,
        error,
        Some(&body.to_string()),
        Some(&serde_json::to_string(&history).map_err(|e| e.to_string())?),
    );
    Ok(body)
}
