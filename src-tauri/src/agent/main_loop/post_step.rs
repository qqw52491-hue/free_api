//! 单步收尾：todo 证据回填、Lesson 血缘记录、副作用台账/自动验证。
//! 从 run_agent_main_loop_in_workspace_inner 的步尾收尾段抽出，逻辑不变。

use crate::agent::context::types::SandwichContext;
use crate::agent::types::{AgentInstruction, DispatchResult};
use crate::db::DbState;
use std::path::Path;
use tauri::AppHandle;

use super::auto_verify::try_auto_verify_change;

/// 防虚假勾选：将当步真实 output_id 回填到标记为 done 但缺少证据的 Todo（需在 output_id 已知后执行）
pub(crate) fn backfill_todo_evidence(
    context: &mut SandwichContext,
    instruction: &mut AgentInstruction,
    output_id: &str,
) {
    if !instruction.todo_update.is_empty() {
        for item in &mut instruction.todo_update {
            if item.status == "done" && item.evidence_output_id.is_none() {
                item.evidence_output_id = Some(output_id.to_string());
            }
        }
        // 证据关联后同步更新 todo_list（走监管继承守卫：[审查发现] 禁止被静默剔除）
        crate::agent::finish_guard::apply_todo_update_guarded(context, &instruction.todo_update);
    }
}

/// Lesson 血缘：search 命中的 lesson 召回记录 + 显式应用后的因果反馈打分
pub(crate) fn record_lesson_lineage(
    db: &DbState,
    final_session_id: &str,
    step_id: usize,
    instruction: &AgentInstruction,
    result: &DispatchResult,
) {
    // ── Lesson 血缘召回记录：若当步工具是 search，将命中的 lesson 类型结果写入血缘表 ───────
    if instruction.get_tool().eq_ignore_ascii_case("search") && result.success {
        if let Ok(search_result) = serde_json::from_str::<serde_json::Value>(&result.stdout) {
            let recalled_lesson_ids: Vec<String> = search_result
                .get("hits")
                .and_then(|h| h.as_array())
                .map(|hits| {
                    hits.iter()
                        .filter_map(|h| {
                            let kind = h.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                            if kind == "lesson" || kind == "summary" {
                                h.get("id_or_path")
                                    .and_then(|id| id.as_str())
                                    .map(String::from)
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !recalled_lesson_ids.is_empty() {
                crate::agent::lesson::record_lesson_recall(
                    db,
                    final_session_id,
                    step_id,
                    &recalled_lesson_ids,
                );
            }
        }
    }

    // ── Lesson 显式血缘因果反馈打分 ────────────────────────────────────
    if let Some(ref applied) = instruction.applied_lessons {
        if !applied.is_empty() {
            crate::agent::lesson::feedback_on_applied_lessons(
                db,
                final_session_id,
                step_id,
                applied,
                result.success,
            );
        }
    }
}

pub(crate) fn is_shell_instruction(instruction: &AgentInstruction) -> bool {
    instruction.get_tool().eq_ignore_ascii_case("local_shell")
}

pub(crate) fn can_report_shell_effect(instruction: &AgentInstruction, result: &DispatchResult) -> bool {
    is_shell_instruction(instruction)
        && result.view.as_ref().is_some_and(|view| {
            view.get("kind").and_then(serde_json::Value::as_str) == Some("terminal")
                && view.get("spawn_error").is_none()
                && view.get("exit_code").and_then(serde_json::Value::as_i64).is_some()
        })
}

pub(crate) fn is_remote_shell_observation(instruction: &AgentInstruction) -> bool {
    if !instruction.get_tool().eq_ignore_ascii_case("local_shell") {
        return false;
    }
    crate::agent::change_verification::extract_command_from_params(&instruction.get_params())
        .is_some_and(|command| crate::agent::change_verification::is_readonly_ssh_probe(&command))
}

/// 记录不可逆副作用安全台账 (Side-Effects Ledger)：
/// 关键不可逆操作成功执行后记录台账；纯只读命令及临时草稿 (session_tmp) 不入台账；
/// 否则走写入验证自愈（测试命令成功自动闭合 unverified 写入）。
pub(crate) fn record_side_effect_or_verify(
    context: &mut SandwichContext,
    step_id: usize,
    instruction: &AgentInstruction,
    result: &DispatchResult,
    app: &AppHandle,
    final_session_id: &str,
    workspace_dir: &std::path::Path,
) {
    if !record_step_side_effect(context, step_id, instruction, result, workspace_dir) {
        // 成功的实际验证可闭合写入。存在性验证也可能用非零退出表达预期结果。
        try_auto_verify_change(
            context,
            step_id,
            instruction,
            app,
            final_session_id,
            result.success,
            workspace_dir,
        );
    }
}

fn record_step_side_effect(
    context: &mut SandwichContext,
    step_id: usize,
    instruction: &AgentInstruction,
    result: &DispatchResult,
    workspace_dir: &Path,
) -> bool {
    let is_tmp_write = instruction.get_tool().eq_ignore_ascii_case("local_file")
        && crate::agent::tools::local_file::is_dispatch_result_tmp(result);
    let tool = instruction.get_tool();
    let native_shell = is_shell_instruction(instruction);
    let shell_observation = (tool.rsplit('/').next().is_some_and(|name| name.eq_ignore_ascii_case("local_shell"))
        || (tool.eq_ignore_ascii_case("mcp") && instruction.get_action().eq_ignore_ascii_case("local_shell")))
        && crate::agent::change_verification::extract_command_from_params(&instruction.get_params())
            .is_some_and(|command| crate::agent::change_verification::is_observation_or_validation_script(&command));
    // 失败的 shell 也可能已经改了文件；实测差集不因非零退出而丢弃。
    let shell_touched = std::mem::take(&mut context.shell_touched_paths);
    let mut affected_paths = composite_file_write_paths(result, workspace_dir);
    let (recorded_tool, description) = if !affected_paths.is_empty() {
        affected_paths.extend(shell_touched);
        affected_paths.sort_unstable();
        affected_paths.dedup();
        ("local_file".to_owned(), "组合调用已确认的文件写入".to_owned())
    } else {
        if !should_record_effect(
            result.success,
            is_tmp_write,
            native_shell || shell_observation,
            !shell_touched.is_empty(),
            crate::agent::context::AuditLedger::is_mutating_side_effect_with_action(
                &tool,
                &instruction.get_action(),
                &instruction.get_params(),
            ),
        ) {
            return false;
        }
        let safe_params = crate::agent::context::AuditLedger::format_side_effect_params(
            &instruction.get_params(),
        );
        affected_paths = crate::agent::change_verification::extract_file_paths_from_params(
            &instruction.get_params(),
        );
        // Shell 参数没有 path 时，使用宿主观测到的工作区差集。
        if affected_paths.is_empty() {
            affected_paths = shell_touched;
        }
        (tool, format!("{}: {}", instruction.description, safe_params))
    };
    // 内容指纹区分写入产物后续被提交、被还原或消失。
    for p in &affected_paths {
        let path = Path::new(p);
        let relative = if path.is_absolute() {
            path.strip_prefix(workspace_dir).ok()
        } else {
            Some(path)
        };
        if let Some(relative) = relative {
            let relative = relative.to_string_lossy();
            if let Some(sha) = crate::agent::review_tools::git_worktree_blob(workspace_dir, &relative) {
                context.written_file_digests.insert(relative.into_owned(), sha);
            }
        }
    }
    context.record_side_effect_with_paths(step_id, recorded_tool, description, affected_paths);
    true
}

fn composite_file_write_paths(result: &DispatchResult, workspace_dir: &Path) -> Vec<String> {
    if !matches!(
        result.route.as_str(),
        "plan_tree_success" | "plan_tree_failed" | "pipeline_success"
    ) && !result.route.starts_with("pipeline_fail_at_")
    {
        return Vec::new();
    }
    let Some(receipts) = result.view.as_ref().and_then(|view| view["tool_views"].as_array()) else {
        return Vec::new();
    };
    // The batch can fail after a leaf has already written. Only the native
    // tool's actual result supplies the authoritative path and tmp status.
    let workspace = std::fs::canonicalize(workspace_dir).ok();
    let workspace = workspace.as_deref().unwrap_or(workspace_dir);
    receipts.iter().filter_map(|receipt| {
        let view = &receipt["view"];
        if receipt["success"] != true
            || !receipt["tool"].as_str().is_some_and(|tool| tool.eq_ignore_ascii_case("local_file"))
            || view["is_tmp"] != false
            || !matches!(
                (receipt["route"].as_str(), view["kind"].as_str()),
                (Some("local_file:write:success"), Some("write")) | (Some("local_file:edit:success" | "local_file:multi_edit:success"), Some("diff"))
            )
        {
            return None;
        }
        let path = Path::new(view["resolved_path"].as_str()?);
        Some(path.strip_prefix(workspace).unwrap_or(path).to_string_lossy().into_owned())
    }).collect()
}

/// 记账与命令权限分离；只有确认为观察/验证的脚本免于重复制造验证批次。
fn should_record_effect(
    succeeded: bool,
    temporary: bool,
    requires_observed_change: bool,
    observed_changes: bool,
    mutating_tool: bool,
) -> bool {
    !temporary && (observed_changes || (succeeded && mutating_tool && !requires_observed_change))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_executed_native_shell_receipts_are_eligible_for_a_report() {
        let instruction: AgentInstruction = serde_json::from_value(serde_json::json!({
            "tool": "local_shell", "params": {"command": "ssh host 'inspect state'"}
        })).unwrap();
        let mut result = DispatchResult {
            success: false,
            view: None,
            stdout: String::new(),
            stderr: "blocked".into(),
            route: "gate".into(),
        };
        assert!(!can_report_shell_effect(&instruction, &result));
        result.view = Some(serde_json::json!({"kind": "terminal", "exit_code": -1, "spawn_error": "unavailable"}));
        assert!(!can_report_shell_effect(&instruction, &result));
        result.view = Some(serde_json::json!({"kind": "terminal", "exit_code": 1}));
        assert!(can_report_shell_effect(&instruction, &result));
    }

    #[test]
    fn failed_shell_writes_are_not_lost_and_queries_do_not_reset_verification() {
        assert!(should_record_effect(false, false, false, true, true));
        assert!(!should_record_effect(true, false, true, false, true));
        assert!(should_record_effect(true, false, true, true, true));
        assert!(should_record_effect(true, false, false, false, true));
        assert!(!should_record_effect(true, true, false, true, true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_file_writes_trigger_registered_host_acceptance() {
        use crate::agent::{
            checkpoint::AgentCheckpoint,
            dispatcher::run_agent_step,
            execution::runtime::{bind_registered_requirements, Snapshot},
            finalization::{evaluate_completion, CompletionMode, ReceiptVerification},
            mcp::PluginRegistry,
            reviewer_gatekeeper::GitBaseline,
            router::ModelRoutingConfig,
        };
        use serde_json::json;
        use std::sync::{Arc, Mutex};

        let root = std::env::temp_dir().join(format!("parallel-acceptance-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let db = DbState(Arc::new(Mutex::new(
            crate::db::init_db(&root.join("fixture.db")).unwrap(),
        )));
        let app = tauri::test::mock_app();
        let (_tx, mut interrupt) = tokio::sync::watch::channel(0);
        let finish = serde_json::from_value(json!({"tool":"finish","params":{"summary":"完成样本写入"}})).unwrap();

        for (name, branch_fails, exit_code) in [
            ("all_succeeded", false, 0),
            ("partial_verified", true, 0),
            ("partial_rejected", true, 7),
        ] {
            let workspace = root.join(name);
            std::fs::create_dir(&workspace).unwrap();
            let session = format!("parallel-acceptance-{name}-{}", uuid::Uuid::new_v4());
            let tmp = crate::agent::path_guard::get_session_tmp_dir(&session);
            let baseline = GitBaseline::capture(&workspace);
            let command = format!("grep -Fxq ready report.txt || exit 99; printf checked > verified.log; exit {exit_code}");
            db.0.lock().unwrap().execute(
                "INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind,execution_config_json) VALUES (?1,'parent','session',?2,'mock','running','now','task','{\"workflow\":{\"completion\":\"handoff\"}}')",
                rusqlite::params![session, workspace.to_string_lossy()],
            ).unwrap();
            Snapshot::new(&session, "task", json!({"dispatch_input":{"params":{"test_command":command}}}))
                .save(&db).unwrap();
            let mut branches = vec![
                json!({"tool":"local_file","params":{"action":"write","path":"report.txt","content":"ready\n"}}),
                json!({"tool":"local_file","params":{"action":"write","path":"tmp/draft.txt","content":"draft"}}),
            ];
            if branch_fails {
                branches.push(json!({"tool":"local_file","params":{"action":"edit","path":"missing.txt","target_content":"old","replacement_content":"new"}}));
            }
            let instruction = serde_json::from_value(json!({"parallel":branches})).unwrap();
            let result = run_agent_step(&db, &session, &instruction, &PluginRegistry::new(), Some(&workspace));
            assert_eq!(result.success, !branch_fails, "{}", result.stderr);
            assert_eq!(std::fs::read_to_string(tmp.join("draft.txt")).unwrap(), "draft");
            assert!(!workspace.join("missing.txt").exists());
            let mut context = SandwichContext::new("system".into(), "goal".into());
            bind_registered_requirements(&db, &session, &mut context).unwrap();
            record_step_side_effect(&mut context, 1, &instruction, &result, &workspace);
            let mut checkpoint = AgentCheckpoint::new(session.clone(), &context);
            let evaluation = evaluate_completion(app.handle(), &db, &mut context, &mut checkpoint,
                &session, &session, 2, &workspace, &baseline, chrono::Utc::now(), &ModelRoutingConfig::default(),
                &mut interrupt, &finish, CompletionMode::Finish, false, false).await;
            let verification = &evaluation.receipt.verification;
            let host_ran = std::fs::read_to_string(workspace.join("verified.log")).ok();
            let _ = std::fs::remove_dir_all(tmp);
            assert_eq!(host_ran.as_deref(), Some("checked"), "{verification:?}");
            assert_eq!(context.new_affected_paths(), vec!["report.txt"]);
            assert_eq!(evaluation.receipt.is_ready(), exit_code == 0, "{:?}", evaluation.receipt);
            if exit_code == 0 {
                assert!(matches!(verification, ReceiptVerification::Verified { .. }));
            } else {
                assert!(matches!(verification, ReceiptVerification::Failed { details } if details.contains("退出码 7")));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
