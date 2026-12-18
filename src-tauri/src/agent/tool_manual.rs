//! 工具说明书（Tool Manual）懒加载：从 main_loop 抽出的下一轮手册注入逻辑。
//!
//! Write-Once 按需把手册追加为历史事件并去重（保护前缀缓存）；显式
//! next_tool_hint 未命中时注入可用插件名纠错反馈；命中插件但目录缓存为
//! 空/过期时现场刷新。内置工具仅在点名、错误重试或审查状态需要时追加。

use crate::agent::context::types::{ChatMessage, SandwichContext};
use crate::agent::mcp::PluginRegistry;
use crate::agent::triage::TriageVerdict;
use crate::agent::types::AgentInstruction;
use serde_json::json;
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tokio::sync::Mutex;

const SKILL_DOC_MAX_CHARS: usize = 20_000;

pub(crate) fn append_manual(context: &mut SandwichContext, target: &str, text: &str) {
    context.turns_history.push(ChatMessage {
        role: "user".into(),
        content: json!(format!(
            "【工具/Skill 操作手册: {target}】\n{}\n(已写入历史流，后续调用可直接参考此规格)",
            text.trim()
        )),
    });
    context.fetched_tools.insert(target.to_owned());
}

fn local_manual(name: &str, resource_dir: &std::path::Path) -> Option<String> {
    let filename = format!("{name}.md");
    [
        std::path::PathBuf::from("src-tauri/prompts/tools"),
        std::path::PathBuf::from("prompts/tools"),
        std::path::PathBuf::from("../src-tauri/prompts/tools"),
        resource_dir.join("prompts/tools"),
    ]
    .iter()
    .find_map(|root| std::fs::read_to_string(root.join(&filename)).ok())
}

/// 已识别的内置名称不再按同名插件或 Skill 解析。权限与能力检索使用同一可见性判定。
pub(crate) fn handle_builtin(
    context: &mut SandwichContext,
    target: &str,
    requested: bool,
    resource_dir: &std::path::Path,
    db: &crate::db::DbState,
    run_id: &str,
) -> bool {
    if !crate::agent::prompt_assembly::builtin_tool_specs()
        .iter()
        .any(|s| s.name == target)
    {
        return false;
    }
    if !requested || context.has_tool_manual(target) {
        return true;
    }
    if !crate::agent::execution::runtime::config(db, run_id)
        .is_ok_and(|config| crate::agent::task_context::visibility::tool(&config, target))
    {
        return true;
    }
    if let Some(mut text) = crate::agent::prompt_assembly::builtin_manual(target) {
        if let Some(extra) = local_manual(target, resource_dir) {
            text.push_str(&extra);
        }
        append_manual(context, target, &text);
    }
    true
}

/// 只读已生效的流程状态。开关、文件数量、普通建议都不发起审查或加载规则。
pub(crate) fn ensure_review_guides(
    context: &mut SandwichContext,
    cp: &crate::agent::checkpoint::AgentCheckpoint,
) {
    let plan = context.plan_gate.as_ref().is_some_and(|gate| {
        gate.formal_plan_missing
            || (gate.plan_required && gate.phase != "approved")
            || matches!(gate.phase.as_str(), "reviewing" | "awaiting_approval")
    });
    let stage = cp.stage_review_batch_id.is_some() || cp.stage_review_blockers_open > 0;
    let delivery = cp.last_review_result.as_ref()
        .is_some_and(|r| r.verdict == "rejected" || r.is_service_failure());
    for (active, target) in [
        (plan, "submit_plan"),
        (stage, "request_stage_review"),
        (delivery, "finish"),
    ] {
        if active && !context.has_tool_manual(target) {
            if let Some(text) = crate::agent::prompt_assembly::builtin_manual(target) {
                append_manual(context, target, &text);
            }
        }
    }
}

pub async fn load_tool_manual_for_next_step(
    app: &AppHandle,
    registry_state: &Arc<Mutex<PluginRegistry>>,
    context: &mut SandwichContext,
    instruction: &AgentInstruction,
    workspace_root: &std::path::Path,
    db: &crate::db::DbState,
    run_id: &str,
    session_id: &str,
) {
    let is_explicit = instruction.next_tool_hint.as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    // get_next_tool_hints 保留旧 MCP 的隐式预取。内置动作 read/list 等不是插件名。
    if !is_explicit
        && crate::agent::prompt_assembly::builtin_tool_specs()
            .iter()
            .any(|s| Some(s.name) == instruction.tool.as_deref())
    {
        return;
    }
    let targets = instruction.get_next_tool_hints();
    if targets.is_empty() {
        return;
    }

    let resource_dir = app.path().resource_dir().unwrap_or_default();

    for raw_target in targets {
        // dedup/命中键使用完整目标：支持 "插件名/工具名" 粒度——
        // 大插件手册只列工具名清单，单工具 Schema 需要按完整目标取回。
        let target = raw_target.trim().to_string();
        // 文件手册/插件存在性检查仍用首段名（Skill 与插件名都不含 /）。
        let tool_key = target
            .split('/')
            .next()
            .unwrap_or(target.as_str())
            .trim()
            .to_string();
        if tool_key.is_empty() || tool_key == "core" {
            continue;
        }
        if context.has_tool_manual(&target) {
            continue;
        }

        if handle_builtin(context, &target, is_explicit, &resource_dir, db, run_id) {
            continue;
        }
        load_single_tool_manual(
            &target,
            &tool_key,
            is_explicit,
            &resource_dir,
            workspace_root,
            registry_state,
            context,
            db,
            session_id,
        )
        .await;
    }
}

async fn load_single_tool_manual(
    target: &str,
    tool_key: &str,
    is_explicit_hint: bool,
    resource_dir: &std::path::Path,
    workspace_root: &std::path::Path,
    registry_state: &Arc<Mutex<PluginRegistry>>,
    context: &mut SandwichContext,
    db: &crate::db::DbState,
    session_id: &str,
) {
    let skill_dirs = crate::agent::skill_context::searchable_skill_dirs(Some(workspace_root));
    if let Some(name) = target.strip_prefix("skill/") {
        if load_skill_into_context(context, db, &skill_dirs, name, None) {
            return;
        }
        let miss_key = format!("miss:{target}");
        if is_explicit_hint && context.fetched_tools.insert(miss_key) {
            context.turns_history.push(ChatMessage {
                role: "user".into(),
                content: json!(format!("【next_tool_hint 未命中: {target}】未找到可读取的 Skill。请用 capability_search 的 kind: skill 核对名称。")),
            });
        }
        return;
    }
    // 其余含 "/" 的目标以 "插件/工具" 精确粒度到 registry。
    // 若先做本地文件手册查找，恰好同名的 <插件>.md Skill 会返回
    // 文档而不是 MCP 工具 Schema（名称碰撞）。
    let is_exact_mcp_target = target.contains('/');
    let mut tool_detail = String::new();
    if !is_exact_mcp_target {
        tool_detail = local_manual(tool_key, resource_dir).unwrap_or_default();
        if tool_detail.is_empty() && load_skill_into_context(context, db, &skill_dirs, tool_key, None) {
            return;
        }
    }
    let mut hint_miss_feedback: Option<String> = None;
    if tool_detail.is_empty() {
        let is_registered_plugin = {
            let registry = registry_state.lock().await;
            registry.plugin_names().contains(&tool_key)
        };
        if is_registered_plugin {
            let client = registry_state.lock().await.get(tool_key);
            if let Some(client) = client {
                crate::agent::mcp_catalog::warm_catalogs(db, [client]).await;
            }
            let registry = registry_state.lock().await;
            // 完整目标直通 format_tool_detail："plugin/tool" 取单工具 Schema，
            // "plugin" 取插件级清单（内部已有超大插件截断）。
            tool_detail = registry.format_tool_detail(target, Some(session_id));
        } else if is_explicit_hint {
            // 显式 hint 未命中任何手册/Skill/插件时必须给模型可行动的纠错事实，
            // 否则它会重复猜测不存在的名字，永远拿不到工具契约。
            let plugin_names = {
                let registry = registry_state.lock().await;
                registry.plugin_names().join(", ")
            };
            if !context
                .fetched_tools
                .contains(&format!("miss:{}", tool_key))
            {
                hint_miss_feedback = Some(format!(
                    "【next_tool_hint 未命中: {}】不存在名为「{}」的内置工具手册、Skill 或 MCP 插件。当前已连接的 MCP 插件：{}。可先用 capability_search(query: \"关键词\") 检索全部内置工具/MCP 工具/Skill/角色卡拿到确切 id，再设置 next_tool_hint 或直接按「插件名/工具名」格式调用。",
                    tool_key,
                    tool_key,
                    if plugin_names.is_empty() {
                        "（无）".to_string()
                    } else {
                        plugin_names
                    }
                ));
            }
        }
    }

    if let Some(feedback) = hint_miss_feedback {
        context.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!(feedback),
        });
        context.fetched_tools.insert(format!("miss:{}", tool_key));
        println!(
            "🧭 [Tool Manifest] next_tool_hint 未命中 [{}]，已注入可用插件名纠错反馈",
            tool_key
        );
    } else if !tool_detail.trim().is_empty() {
        if tool_detail.contains("未找到工具") || tool_detail.contains("离线") || tool_detail.contains("连接失败") {
            context.turns_history.push(ChatMessage {
                role: "user".to_string(),
                content: json!(format!(
                    "【插件不可用提示】插件/工具 [{}] 当前处于离线或连接失败状态，暂无可用工具，请勿尝试调用该插件下的动作。",
                    target
                )),
            });
            context.fetched_tools.insert(target.to_string());
            println!("⚠️ [Tool Manifest] 插件 [{}] 处于离线/连接失败状态，已注入不可用简短提示", target);
        } else {
            append_manual(context, target, &tool_detail);
            println!("📖 [Tool Manifest Cache] 首次引入工具手册 [{}] 并作为事件追加至历史流 (已标记 fetched)", target);
        }
    }
}

/// Triage Skill 路由执行：按判决推荐自动预载手册——与 next_tool_hint
/// 走同一 Write-Once 历史事件 + fetched_tools 去重口径，区别只在来源
/// （triage 判决 vs 模型自荐）。加载结果回填 verdict.loaded_skills /
/// skill_load_failures，让"推荐过"与"真加载了"可审计。
fn load_skill_into_context(
    context: &mut SandwichContext,
    db: &crate::db::DbState,
    dirs: &[std::path::PathBuf],
    name: &str,
    reason: Option<&str>,
) -> bool {
    let target = format!("skill/{name}");
    if context.has_tool_manual(&target) {
        return true;
    }
    let Some(doc) = crate::agent::skill_context::load_searchable_skill_doc(db, dirs, name, SKILL_DOC_MAX_CHARS) else {
        return false;
    };
    let origin = reason.map(|reason| format!("\n(分流路由预载：{reason})")).unwrap_or_default();
    context.turns_history.push(ChatMessage {
        role: "user".into(),
        content: json!(format!("【工具/Skill 操作手册: {target}】\n{}{origin}", doc.trim())),
    });
    context.fetched_tools.insert(target);
    true
}

pub fn apply_triage_skill_recommendations(
    context: &mut SandwichContext,
    verdict: &mut TriageVerdict,
    dirs: &[std::path::PathBuf],
    db: &crate::db::DbState,
) {
    for rec in &verdict.skill_recommendations {
        let name = rec.name.trim();
        if name.is_empty() || context.has_tool_manual(&format!("skill/{name}")) {
            continue;
        }
        let reason = if rec.reason.trim().is_empty() { "任务匹配" } else { rec.reason.trim() };
        if load_skill_into_context(context, db, dirs, name, Some(reason)) {
            verdict.loaded_skills.push(name.to_string());
        } else {
            verdict.skill_load_failures.push(name.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::triage::SkillRecommendation;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn builtin_manual_is_opt_in_scoped_and_append_only() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(r#"CREATE TABLE agent_child_runs(id TEXT PRIMARY KEY, execution_config_json TEXT);
            INSERT INTO agent_child_runs VALUES ('child','{"allowed_tools":["search"]}');"#).unwrap();
        let db = crate::db::DbState(Arc::new(std::sync::Mutex::new(conn)));
        let dir = std::path::Path::new(".");
        let menu = crate::agent::prompt_assembly::build_local_tools_menu();
        let prefix = format!("{}\n{menu}", include_str!("../../prompts/core_logic.md"));
        let mut ctx = SandwichContext::new(prefix, "核对".into());
        ctx.turns_history.push(ChatMessage {
            role: "user".into(),
            content: json!("【历史工具回执（节选）】引用【工具/Skill 操作手册: model_manager】"),
        });
        ctx.sync_fetched_tools_from_history();
        let before = ctx.assemble_messages();
        assert!(handle_builtin(&mut ctx, "model_manager", false, dir, &db, "main"));
        assert!(handle_builtin(&mut ctx, "model_manager", true, dir, &db, "child"));
        assert!(!handle_builtin(&mut ctx, "model_manager/tool", true, dir, &db, "main"));
        assert_eq!(ctx.turns_history.len(), 1);
        let inst: AgentInstruction = serde_json::from_value(json!({
            "tool":"search", "next_tool_hint":["model_manager","finish"]
        })).unwrap();
        for name in inst.get_next_tool_hints() {
            assert!(handle_builtin(&mut ctx, &name, true, dir, &db, "main"));
        }
        let after = ctx.assemble_messages();
        assert_eq!(menu, crate::agent::prompt_assembly::build_local_tools_menu());
        for i in 0..3 {
            assert_eq!(before[i].role, after[i].role);
            assert_eq!(before[i].content, after[i].content);
        }
        let manual = ctx.turns_history[1].content.as_str().unwrap();
        assert!(manual.contains("capabilities_patch"));
        assert!(manual.contains(include_str!("../../prompts/tools/model_manager.md").trim()));
        assert!(ctx.has_tool_manual("finish"));
        ctx.fetched_tools.clear();
        ctx.sync_fetched_tools_from_history();
        assert!(handle_builtin(&mut ctx, "model_manager", true, dir, &db, "main"));
        assert_eq!(ctx.turns_history.len(), 3);
    }

    #[test]
    fn review_guides_follow_active_phases_and_surviving_events() {
        use crate::agent::{checkpoint::AgentCheckpoint, reviewer_gatekeeper::ReviewResult};
        let mut ctx = SandwichContext::new("固定前缀".into(), "核对".into());
        let mut cp = AgentCheckpoint::new("main".into(), &ctx);
        ensure_review_guides(&mut ctx, &cp);
        assert!(ctx.turns_history.is_empty());
        let mut gate = cp.plan_gate_projection();
        gate.formal_plan_missing = true;
        ctx.plan_gate = Some(gate);
        ensure_review_guides(&mut ctx, &cp);
        assert!(ctx.has_tool_manual("submit_plan"));
        assert_eq!(ctx.turns_history.len(), 1);
        cp.stage_review_batch_id = Some("batch".into());
        cp.last_review_result = Some(ReviewResult::rejected_with_scope_drift("缺少证据", "diff"));
        ensure_review_guides(&mut ctx, &cp);
        assert!(ctx.has_tool_manual("request_stage_review"));
        assert!(ctx.has_tool_manual("finish"));
        ctx.fetched_tools.clear();
        ensure_review_guides(&mut ctx, &cp);
        assert_eq!(ctx.turns_history.len(), 3);
        ctx.turns_history.remove(0);
        ensure_review_guides(&mut ctx, &cp);
        assert_eq!(ctx.turns_history.len(), 3);
        assert!(ctx.has_tool_manual("submit_plan"));
    }

    #[test]
    fn retained_rule_cards_are_not_duplicated_after_recovery() {
        let mut ctx = SandwichContext::new("系统".into(), "任务".into());
        ctx.review_contract = Some(crate::agent::review_contract::ReviewContract {
            scope_statement: "核对恢复后的交付".to_owned(),
            obligations: vec![],
        });
        ctx.ensure_rule_events();
        ctx.contract_rules_emitted = false;
        ctx.ensure_rule_events();
        assert_eq!(ctx.turns_history.len(), 1);
        ctx.turns_history.clear();
        ctx.contract_rules_emitted = false;
        ctx.ensure_rule_events();
        assert_eq!(ctx.turns_history.len(), 1);
    }

    fn temp_skills_dir() -> std::path::PathBuf {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("tool_manual_skills_{n}"));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[tokio::test]
    async fn search_hint_loads_the_same_custom_or_workspace_skill() {
        let root = temp_skills_dir();
        let dir = root.join("skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("deploy_ops.md"), "# 工作区同名版本").unwrap();
        std::fs::write(dir.join("workspace_only.md"), "# 工作区独有正文").unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE agent_custom_instructions (kind TEXT, name TEXT, description TEXT, content TEXT, enabled INTEGER, updated_at TEXT);
             INSERT INTO agent_custom_instructions VALUES ('skill', 'deploy_ops', '发布流程', '自定义发布正文', 1, 'now');",
        ).unwrap();
        let db = crate::db::DbState(Arc::new(std::sync::Mutex::new(conn)));
        let registry = Arc::new(Mutex::new(PluginRegistry::new()));
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        for (name, expected) in [("deploy_ops", "自定义发布正文"), ("workspace_only", "工作区独有正文")] {
            let result = crate::agent::capability_index::search(
                &db, &*registry.lock().await, Some(&root), &json!({ "query": name, "kind": "skill" }),
            );
            let result: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
            let hint = result["matches"][0]["load_hint"].as_str().unwrap();
            let target = hint.strip_prefix("next_tool_hint: \"").unwrap().strip_suffix('"').unwrap();
            load_single_tool_manual(target, "skill", true, &root, &root, &registry, &mut context, &db, "test").await;
            let body = context.turns_history.last().unwrap().content.as_str().unwrap();
            assert!(body.contains(expected), "{body}");
            assert!(!body.contains("工作区同名版本"));
        }
        let mut verdict = TriageVerdict::fallback("test");
        verdict.skill_recommendations = vec![SkillRecommendation { name: "deploy_ops".into(), reason: "same".into() }];
        apply_triage_skill_recommendations(&mut context, &mut verdict, &[dir], &db);
        assert!(verdict.loaded_skills.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn triage_recommendations_load_dedup_and_report_failures() {
        let dir = temp_skills_dir();
        std::fs::write(dir.join("code_diagnosis.md"), "# 诊断手册\n先取证再改").unwrap();

        let mut ctx = SandwichContext::new("sys".to_string(), "goal".to_string());
        let mut verdict = TriageVerdict::fallback("test");
        verdict.skill_recommendations = vec![
            SkillRecommendation { name: "code_diagnosis".into(), reason: "修复被否定".into() },
            SkillRecommendation { name: "code_diagnosis".into(), reason: "重复".into() },
            SkillRecommendation { name: "ghost_skill".into(), reason: "不存在".into() },
        ];
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE agent_custom_instructions (
                id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN ('prompt','skill')),
                name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
        let db = crate::db::DbState(std::sync::Arc::new(std::sync::Mutex::new(conn)));
        apply_triage_skill_recommendations(&mut ctx, &mut verdict, std::slice::from_ref(&dir), &db);

        assert_eq!(verdict.loaded_skills, vec!["code_diagnosis".to_string()], "存在的手册应加载且去重");
        assert_eq!(verdict.skill_load_failures, vec!["ghost_skill".to_string()], "不存在的名应记失败不静默");
        assert!(ctx.has_tool_manual("skill/code_diagnosis"));
        let manuals = ctx.turns_history.iter().filter(|m| {
            m.content.as_str().map_or(false, |s| s.contains("【工具/Skill 操作手册: skill/code_diagnosis】"))
        }).count();
        assert_eq!(manuals, 1, "手册事件只应注入一次");

        let prefix = ctx.turns_history.clone();
        let actual = dunce::canonicalize(dir.join("code_diagnosis.md")).unwrap();
        assert!(prefix.last().unwrap().content.as_str().unwrap().contains(&json!(actual).to_string()));

        // 二次调用不重复注入（与 next_tool_hint 同一去重口径）
        let mut verdict2 = TriageVerdict::fallback("test2");
        verdict2.skill_recommendations = vec![SkillRecommendation { name: "code_diagnosis".into(), reason: "again".into() }];
        apply_triage_skill_recommendations(&mut ctx, &mut verdict2, std::slice::from_ref(&dir), &db);
        assert!(verdict2.loaded_skills.is_empty(), "已加载的 Skill 不应重复注入");
        assert_eq!(ctx.turns_history, prefix);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
