//! 统一能力索引与检索（capability_search）：把内置工具、MCP 工具、文件系统 Skill、
//! 自定义指令与角色卡汇总成一张轻量索引，模型用关键词检索而非凭目录猜名。
//!
//! 设计动机：工具多时常驻目录只保留插件概要；有限目录无法显示所有动作。
//! 本模块提供覆盖全部能力的关键词检索、插件目录分页与少量完整规格直返，与
//! Anthropic tool search / OpenAI defer_loading 同构，但完全本地实现、
//! 不依赖 provider 特性、保持前缀缓存友好（目录仍是静态文本，检索是显式调用）。
//!
//! 索引每次调用现算：各源（registry 缓存、skills 目录、DB 表）本身就是
//! 热缓存/小表，重建成本远低于维护失效逻辑。评分规则是确定性的纯函数。

use crate::agent::mcp::{McpToolDef, PluginRegistry};
use crate::agent::types::DispatchResult;
use crate::db::DbState;
use serde_json::{json, Value};

/// 单次返回的命中上限；再多的候选对模型也只是噪声。
const MAX_SEARCH_RESULTS: usize = 40;
const DEFAULT_SEARCH_RESULTS: usize = 5;
const MAX_INLINE_SCHEMAS: usize = 3;
const INLINE_SCHEMA_CHARS: usize = 12_000;
/// 索引内 description 的展示上限，避免超长字段撑爆结果。
const DESCRIPTION_PREVIEW_CHARS: usize = 120;

#[derive(Debug)]
struct CapabilityEntry {
    kind: &'static str,
    namespace: String,
    /// 可被模型直接引用的标识：MCP 为 "plugin/tool"，Skill 为文件名，角色为角色标识
    id: String,
    description: String,
    /// 参与评分的次要语料：参数名、动作签名等（不进 description 的信息）
    extra_text: String,
    load_hint: String,
}

/// 汇总所有能力源。每源失败只跳过该源，绝不因单一源故障让整个搜索不可用。
fn collect_entries(
    db: &DbState,
    mcp_tools: &[(String, McpToolDef)],
    workspace_root: Option<&std::path::Path>,
) -> Vec<CapabilityEntry> {
    let mut entries = Vec::new();

    // 1. 内置工具（静态契约）
    for spec in crate::agent::prompt_assembly::builtin_tool_specs() {
        entries.push(CapabilityEntry {
            kind: "builtin",
            namespace: "core".to_string(),
            id: spec.name.to_string(),
            description: spec.summary.to_string(),
            extra_text: spec.actions.join(" "),
            load_hint: format!("可直接调用，查完整参数用精确 ID 或顶层 next_tool_hint: \"{}\"", spec.name),
        });
    }

    // 2. MCP 工具（含 annotations，参与评分但 hint 文案只作提示）
    for (plugin, tool) in mcp_tools {
        let arg_names = tool
            .schema
            .get("properties")
            .and_then(|p| p.as_object())
            .map(|props| props.keys().cloned().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let hint_flags = [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ]
        .iter()
        .filter(|key| {
            tool.annotations
                .get(**key)
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        })
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
        entries.push(CapabilityEntry {
            kind: "mcp_tool",
            namespace: plugin.clone(),
            id: format!("{}/{}", plugin, tool.name),
            description: tool.description.lines().next().unwrap_or("").to_string(),
            extra_text: format!(
                "{} {} {}",
                arg_names,
                hint_flags,
                tool.description.chars().take(4000).collect::<String>()
            ),
            load_hint: format!("next_tool_hint: \"{}/{}\"", plugin, tool.name),
        });
    }

    // 3. 文件系统 Skill（工作区 skills/ + 应用资源目录，与 tool_manual
    //    的加载候选路径共用同一解析口径：索引覆盖即加载覆盖）。
    //    同名 Skill 按加载优先级去重——工作区优先于应用内置。
    //    DB 自定义 Skill（agent_custom_instructions kind='skill'）最先入列：
    //    用户/自助沉淀条目同名覆盖内置与文件通道，与
    //    load_skill_doc_with_db 的 DB 优先口径一致。
    let mut seen_skills = std::collections::HashSet::new();
    for entry in crate::agent::skill_context::db_skill_index_entries(db) {
        if !seen_skills.insert(entry.name.clone()) {
            continue;
        }
        entries.push(CapabilityEntry {
            kind: "skill",
            namespace: "custom".to_string(),
            id: entry.name.clone(),
            description: if entry.when_to_use.is_empty() {
                entry.summary.clone()
            } else {
                entry.when_to_use.clone()
            },
            extra_text: String::new(),
            load_hint: format!("next_tool_hint: \"{}/{}\"", "skill", entry.name),
        });
    }
    for dir in crate::agent::skill_context::searchable_skill_dirs(workspace_root) {
        for entry in crate::agent::skill_context::skill_index_entries(&dir) {
            if !seen_skills.insert(entry.name.clone()) {
                continue;
            }
            entries.push(CapabilityEntry {
                kind: "skill",
                namespace: dir.display().to_string(),
                id: entry.name.clone(),
                description: entry.summary,
                extra_text: entry.when_to_use,
                load_hint: format!("next_tool_hint: \"skill/{}\"", entry.name),
            });
        }
    }

    // 4. 数据库自定义提示词（kind='prompt' 常驻注入项；kind='skill' 已并入
    //    上方第 3 段 Skill 通道走懒加载路由，不在此重复列出）
    if let Ok(conn) = db.0.lock() {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT name, description, kind FROM agent_custom_instructions WHERE enabled != 0 AND kind != 'skill'",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    row.get::<_, String>(2)?,
                ))
            }) {
                for row in rows.flatten() {
                    entries.push(CapabilityEntry {
                        kind: "instruction",
                        namespace: row.2,
                        id: row.0.clone(),
                        description: row.1,
                        extra_text: String::new(),
                        load_hint: "已随系统提示词的自定义指令区生效，无需加载".to_string(),
                    });
                }
            }
        }
    }

    // 5. 角色卡（仅启用项；禁用项不参与检索结果）
    if let Ok(cards) = crate::agent::tools::role_manager::list_cards(db, false) {
        for card in cards {
            if !card.enabled {
                continue;
            }
            entries.push(CapabilityEntry {
                kind: "role",
                namespace: "roles".to_string(),
                id: card.name.clone(),
                description: format!(
                    "{}｜模型 {}｜{}",
                    card.label, card.model_id, card.scope_hints
                ),
                extra_text: card.persona_prompt.chars().take(200).collect(),
                load_hint: format!(
                    "派发 child_worker/child_writer/child_reviewer 时传 role: \"{}\"",
                    card.name
                ),
            });
        }
    }

    entries
}

fn is_cjk_char(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0xF900..=0xFAFF)
}

/// 查询分词：字母数字/_// 为 token 字符。
/// CJK 无空格分词——整串做子串匹配之外，再切二元组（bigram），
/// 使「文件检索」能靠公共片段命中描述为「文件搜索」的条目。
fn tokenize(query: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for raw in query.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '/')) {
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_lowercase();
        if !tokens.contains(&lower) {
            tokens.push(lower.clone());
        }
        // 保留完整 ID 的同时拆开标识符，让 write_range 也能按 write/range 找到。
        for part in lower.split(['_', '/']).filter(|s| !s.is_empty()) {
            if !tokens.iter().any(|token| token == part) {
                tokens.push(part.to_string());
            }
        }
        let chars: Vec<char> = lower.chars().collect();
        if chars.len() > 2 && chars.iter().any(|c| is_cjk_char(*c)) {
            for pair in chars.windows(2) {
                let bigram: String = pair.iter().collect();
                if !tokens.contains(&bigram) {
                    tokens.push(bigram);
                }
            }
        }
    }
    tokens
}

fn score_entry(entry: &CapabilityEntry, tokens: &[String], whole_query: &str) -> i64 {
    let id = entry.id.to_lowercase();
    let desc = entry.description.to_lowercase();
    let extra = entry.extra_text.to_lowercase();
    let ns = entry.namespace.to_lowercase();
    let mut score = 0i64;

    if id == whole_query {
        score += 10_000;
    } else if !whole_query.is_empty() && id.contains(whole_query) {
        score += 60;
    }
    for token in tokens {
        // 短 token（CJK 二元组、两字符缩写）只给部分权重：
        // 它们用于召回而非定名，防止碎片命中刷掉真正的整词匹配。
        let strong = token.chars().count() > 2;
        let (id_w, desc_w, extra_w, ns_w) = if strong {
            (40, 12, 6, 8)
        } else {
            (10, 4, 2, 2)
        };
        if id == *token {
            score += 100;
        } else if id.contains(token.as_str()) {
            score += id_w;
        }
        if desc.contains(token.as_str()) {
            score += desc_w;
        }
        if extra.contains(token.as_str()) {
            score += extra_w;
        }
        if ns.contains(token.as_str()) {
            score += ns_w;
        }
    }
    score
}

/// capability_search 的统一入口：按关键词在全部能力源中检索。
/// 参数：query(string) 必填；kind? = builtin|mcp|skill|instruction|role；
/// namespace? = 插件名/目录名子串；limit? 默认 5（插件目录 40），上限 40；offset? 翻页。
#[cfg(test)]
pub fn search(
    db: &DbState,
    registry: &PluginRegistry,
    workspace_root: Option<&std::path::Path>,
    params: &Value,
) -> DispatchResult {
    search_with_scope(db, registry, workspace_root, params, None, None)
}

pub(crate) fn search_with_scope(
    db: &DbState,
    registry: &PluginRegistry,
    workspace_root: Option<&std::path::Path>,
    params: &Value,
    scope: Option<&crate::agent::execution::runtime::ExecutionConfig>,
    session_id: Option<&str>,
) -> DispatchResult {
    let query = params
        .get("query")
        .or_else(|| params.get("q"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if query.is_empty() {
        return DispatchResult {
            view: None,
            stdout: String::new(),
            stderr: "capability_search 缺少 query 参数，未执行搜索。next_tool_hint 是指令顶层的预加载字段，不是搜索参数。\n💡 查目录: {\"tool\":\"capability_search\",\"command\":{\"query\":\"文件搜索\"}}；取得已知 MCP 工具完整参数: {\"tool\":\"capability_search\",\"command\":{\"query\":\"插件名/工具名\",\"kind\":\"mcp\"}}。精确命中完整 ID 时直接返回 input_schema；按当前实际名称替换示例。".to_string(),
            success: false,
            route: "capability_search:invalid".to_string(),
        };
    }
    let kind_filter = params
        .get("kind")
        .and_then(|v| v.as_str())
        .map(|s| s.to_lowercase());
    let namespace_filter = params
        .get("namespace")
        .or_else(|| params.get("plugin"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_lowercase());
    let mut catalog = registry.list_all_tools();
    let plugins_with_directory: std::collections::HashSet<_> =
        catalog.iter().map(|(plugin, _)| plugin.clone()).collect();
    catalog.retain(|(plugin, tool)| {
        scope.is_none_or(|config| config.permits(&format!("{plugin}/{}", tool.name).to_ascii_lowercase()))
    });
    let mut entries = collect_entries(db, &catalog, workspace_root);
    if let Some(config) = scope {
        entries.retain(|entry| entry.kind != "builtin"
            || crate::agent::task_context::visibility::tool(config, &entry.id));
    }
    let total_scanned = entries.len();
    let whole_query = query.to_lowercase();
    let tokens = tokenize(&query);
    let mcp_tools: std::collections::HashMap<_, _> = catalog
        .iter()
        .map(|(plugin, tool)| (format!("{plugin}/{}", tool.name), tool))
        .collect();
    let exact_tool_exists = entries
        .iter()
        .any(|e| e.kind == "mcp_tool" && e.id.eq_ignore_ascii_case(&query));
    let missing_tool_plugin = query
        .split_once('/')
        .filter(|(_, tool)| !tool.is_empty())
        .filter(|_| !exact_tool_exists)
        .map(|(plugin, _)| plugin);
    // 插件名查询是浏览目录，不把字母序前几项伪装成最相关动作。
    // 点名不存在的动作时，也给出该插件真实目录，避免空回执后继续猜名字。
    let prefer_non_mcp = kind_filter.is_none()
        && entries
            .iter()
            .any(|e| e.kind != "mcp_tool" && e.id.eq_ignore_ascii_case(&query));
    let mut browse_namespace = registry.plugin_names().into_iter()
        .filter(|name| name.eq_ignore_ascii_case(&query)
            || missing_tool_plugin.is_some_and(|plugin| name.eq_ignore_ascii_case(plugin)))
        .min()
        .filter(|_| !prefer_non_mcp && kind_filter.as_deref().is_none_or(|k| k == "mcp"));
    let offset = params
        .get("offset")
        .and_then(Value::as_u64)
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
        .unwrap_or(0);

    let mut scored: Vec<(i64, &CapabilityEntry)> = entries
        .iter()
        .filter(|e| {
            kind_filter
                .as_deref()
                .map(|k| match k {
                    "mcp" => e.kind == "mcp_tool",
                    "builtin" => e.kind == "builtin",
                    "skill" => e.kind == "skill",
                    "instruction" | "custom" => e.kind == "instruction",
                    "role" => e.kind == "role",
                    _ => true,
                })
                .unwrap_or(true)
                && namespace_filter
                    .as_deref()
                    .map(|n| e.namespace.to_lowercase().contains(n))
                    .unwrap_or(true)
                && browse_namespace.is_none_or(|ns| e.kind == "mcp_tool" && e.namespace == ns)
        })
        .map(|e| {
            (
                if browse_namespace.is_some() {
                    1
                } else {
                    score_entry(e, &tokens, &whole_query)
                },
                e,
            )
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    let mut unmatched_action = browse_namespace.is_some() && missing_tool_plugin.is_some();
    if scored.is_empty() && kind_filter.as_deref().is_none_or(|k| k == "mcp") {
        if let Some(ns) = namespace_filter.as_deref().and_then(|filter| {
            entries
                .iter()
                .find(|e| e.kind == "mcp_tool" && e.namespace.eq_ignore_ascii_case(filter))
        }) {
            // 关键词（例如另一种语言）没有匹配时，限定插件的真实动作仍可浏览。
            browse_namespace = Some(ns.namespace.as_str());
            unmatched_action = true;
            scored = entries
                .iter()
                .filter(|e| e.kind == "mcp_tool" && e.namespace == ns.namespace)
                .map(|e| (1, e))
                .collect();
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(if browse_namespace.is_some() {
            MAX_SEARCH_RESULTS
        } else {
            DEFAULT_SEARCH_RESULTS
        } as u64)
        .clamp(1, MAX_SEARCH_RESULTS as u64) as usize;

    let mut schema_chars = 0;
    let mut schema_count = 0;
    let mut matches: Vec<Value> = scored
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(score, e)| {
            let mut entry = json!({
                "id": e.id,
                "kind": e.kind,
                "namespace": e.namespace,
                "description": e.description.chars().take(DESCRIPTION_PREVIEW_CHARS).collect::<String>(),
                "load_hint": e.load_hint,
            });
            if browse_namespace.is_none() { entry["score"] = json!(score); }
            if e.kind == "builtin" && e.id.eq_ignore_ascii_case(&query) {
                if let Some(contract) = crate::agent::prompt_assembly::builtin_contract(&e.id) {
                    entry["contract"] = json!(contract);
                    entry["load_hint"] = json!(format!("已附调用契约，按当前权限使用。更多示例可用顶层 next_tool_hint: \"{}\"", e.id));
                }
            }
            if let Some(tool) = mcp_tools.get(&e.id) {
                entry["parameters"] = json!(crate::agent::mcp_catalog::concise_schema_fields(&tool.schema));
                let exact = e.id.eq_ignore_ascii_case(&query);
                // 具体动作搜索直接附少量完整规格，省去第二次查询；预算不足不截断 schema。
                // 插件浏览只给轻量目录，精确点名沿用完整返回，不受自动展开预算影响。
                if exact || (!exact_tool_exists && browse_namespace.is_none() && schema_count < MAX_INLINE_SCHEMAS) {
                    let size = serde_json::to_string_pretty(&json!({"input_schema":tool.schema, "description":tool.description}))
                        .unwrap_or_default().chars().count();
                    if exact || size <= INLINE_SCHEMA_CHARS.saturating_sub(schema_chars) {
                        entry["input_schema"] = tool.schema.clone();
                        if exact {
                            if let Some(plugin) = registry.get(&e.namespace) {
                                entry["runtime"] = plugin.path_context(session_id, &tool.name);
                            }
                        }
                        entry["description"] = json!(tool.description);
                        schema_chars = schema_chars.saturating_add(size);
                        schema_count += 1;
                    }
                }
            }
            if entry.get("input_schema").is_some() {
                entry["load_hint"] = json!(format!("{} 的完整 input_schema 已随本项返回，可直接调用，无需再次加载。", e.id));
            }
            entry["load_request"] = if e.kind == "mcp_tool" && entry.get("input_schema").is_none() {
                json!({"tool":"capability_search","command":{"query":e.id,"kind":"mcp"}})
            } else if e.kind == "builtin" && entry.get("contract").is_none() {
                json!({"tool":"capability_search","params":{"query":e.id,"kind":"builtin"}})
            } else { Value::Null };
            entry
        })
        .collect();

    let total_matches = scored.len();
    // An empty registry entry does not prove a connection failure: handshake,
    // discovery, or a legitimate zero-tool response all have the same shape here.
    let mut no_tool_directory: Vec<_> = registry.plugin_names().into_iter()
        .filter(|name| !plugins_with_directory.contains(*name))
        .filter(|name| {
            let prefix = format!("{}/", name.to_ascii_lowercase());
            scope.and_then(|config| config.allowed_tools.as_ref()).is_none_or(|allowed|
                allowed.iter().any(|tool| tool.to_ascii_lowercase().starts_with(&prefix)))
        })
        .filter(|name| {
            if !kind_filter.as_deref().is_none_or(|kind| kind == "mcp") { return false; }
            if let Some(namespace) = namespace_filter.as_deref() {
                return name.to_ascii_lowercase().contains(namespace);
            }
            query.eq_ignore_ascii_case(name)
                || query.split_once('/').is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case(name))
                || (kind_filter.as_deref() == Some("mcp") && total_matches == 0)
        })
        .collect();
    no_tool_directory.sort_unstable();
    no_tool_directory.truncate(8);
    // 发现结果也走通用观测入口；先按同一 token 估算收成完整页，避免随后被头尾采样
    // 切坏目录或自动附带的 schema。下一页基于实际保留条数，不跳过删减的候选。
    let stdout = loop {
        let next_offset = offset.saturating_add(matches.len());
        let has_more = next_offset < total_matches;
        let next_request = if has_more {
            let mut command = params.clone();
            command["query"] = json!(query);
            command["offset"] = json!(next_offset);
            command["limit"] = json!(limit);
            json!({"tool":"capability_search", "command":command})
        } else {
            Value::Null
        };
        let note = if total_matches == 0 && !no_tool_directory.is_empty() {
            "列出的 MCP 插件目前没有工具目录可供搜索。可在能力管理中测试连接并查看结果。"
        } else if total_matches == 0 {
            "无命中。可换关键词（工具名/动作/中文描述均可），或去掉 kind/namespace 过滤再试。"
        } else if matches.is_empty() {
            "offset 已超出本次结果范围，可从 offset=0 重新读取；结果未持久化，工具连接变化后目录可能改变。"
        } else if unmatched_action {
            "点名的工具不存在或动作关键词未匹配；下面是限定插件的真实工具目录，按 ID 排序，不是同义替代。可按目录中的实际名称选择，或用 next_request 继续浏览。"
        } else if browse_namespace.is_some() {
            "这是插件工具目录，按 ID 排序，不是相关性排名。可按动作关键词并带 namespace 定向搜索；含 input_schema 的项可直接使用，缺参数细节时再按 load_request 加载。has_more=true 可用 next_request 继续浏览。"
        } else {
            "命中项按相关性排序，不保证语义适用。含 input_schema 的 MCP 项已返回完整参数，可直接调用，无需重复查询；其余项可按 load_request 精确加载。has_more=true 可用 next_request 翻页，不必反复换描述词。内置工具精确查询返回 contract。Skill 沿用 load_hint。"
        };

        let note = if matches.iter().any(|entry| entry["kind"] == "mcp_tool") {
            format!("{note}{}", crate::agent::tools::view_image::INLINE_IMAGE_HINT)
        } else {
            note.to_owned()
        };
        let text = serde_json::to_string_pretty(&json!({
            "query": query,
            "total_scanned": total_scanned,
            "mode": if browse_namespace.is_some() { "namespace_directory" } else { "search" },
            "total_matches": total_matches,
            "offset": offset,
            "returned_matches": matches.len(),
            "has_more": has_more,
            "next_offset": if has_more { Some(next_offset) } else { None },
            "next_request": next_request,
            "matches": matches,
            "mcp_without_tool_directory": no_tool_directory,
            "note": note,
        }))
        .unwrap_or_else(|_| "{}".to_string());
        let ingress_cap =
            crate::agent::context::budget::ContextBudget::SINGLE_OBSERVATION_INGRESS_CAP;
        if matches.iter().any(|m| {
            m.get("input_schema").is_some()
                && m["id"]
                    .as_str()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&query))
        }) || crate::agent::context::budget::conservative_token_estimate(&text)
            <= ingress_cap.saturating_sub(400)
        {
            break text;
        }
        let Some(last) = matches.last_mut() else {
            break text;
        };
        if last.get("input_schema").is_some() {
            last.as_object_mut().unwrap().remove("input_schema");
            let id = last["id"].as_str().unwrap_or("").to_string();
            last["load_hint"] = json!(format!("next_tool_hint: \"{id}\""));
            last["load_request"] =
                json!({"tool":"capability_search","command":{"query":id,"kind":"mcp"}});
            // 自动展开时的长描述一并恢复为轻量摘要。
            last["description"] = json!(last["description"]
                .as_str()
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(DESCRIPTION_PREVIEW_CHARS)
                .collect::<String>());
        } else if matches.len() > 1 {
            matches.pop();
        } else {
            break text;
        }
    };

    DispatchResult {
        view: None,
        stdout,
        stderr: String::new(),
        success: true,
        route: "capability_search:search".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::sync::{Arc, Mutex};

    fn test_db() -> DbState {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE agent_custom_instructions (
                id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL,
                description TEXT, content TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE agent_role_cards (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, label TEXT NOT NULL DEFAULT '',
                model_id TEXT NOT NULL DEFAULT '', persona_prompt TEXT NOT NULL DEFAULT '',
                scope_hints TEXT NOT NULL DEFAULT '', default_test_command TEXT NOT NULL DEFAULT '',
                allowed_kinds TEXT NOT NULL DEFAULT '', hard_scope TEXT NOT NULL DEFAULT '',
                max_concurrency INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1,
                custom_schema TEXT NOT NULL DEFAULT '', focus_domains TEXT NOT NULL DEFAULT '',
                input_schema TEXT NOT NULL DEFAULT '',
                allowed_skills TEXT NOT NULL DEFAULT '', allowed_mcp TEXT NOT NULL DEFAULT '', execution_defaults TEXT NOT NULL DEFAULT ''
            );",
        )
        .unwrap();
        DbState(Arc::new(Mutex::new(conn)))
    }

    #[test]
    fn tokenize_splits_ascii_and_keeps_cjk_runs() {
        let tokens = tokenize("File Search 文件检索");
        assert!(tokens.contains(&"file".to_string()));
        assert!(tokens.contains(&"search".to_string()));
        assert!(tokens.contains(&"文件检索".to_string()));
        // CJK 二元切分：供片段召回用
        assert!(tokens.contains(&"文件".to_string()));
        assert!(tokens.contains(&"检索".to_string()));
    }

    #[test]
    fn cjk_bigram_recalls_partial_overlap_descriptions() {
        // 查询「文件检索」与描述「文件搜索工具」无整串重合；
        // 若无 bigram 切分则整串不命中、得分为 0。
        let entry = CapabilityEntry {
            kind: "skill",
            namespace: "skills".to_string(),
            id: "file_finder".to_string(),
            description: "文件搜索工具".to_string(),
            extra_text: String::new(),
            load_hint: String::new(),
        };
        let tokens = tokenize("文件检索");
        let score = score_entry(&entry, &tokens, "文件检索");
        assert!(score > 0, "bigram 片段命中应得分>0, got {}", score);

        // 完全无关的查询仍不得分（bigram 不会凭空命中）
        let tokens_none = tokenize("数据库备份");
        assert_eq!(score_entry(&entry, &tokens_none, "数据库备份"), 0);
    }

    #[test]
    fn end_to_end_cjk_query_recalls_relevant_builtin() {
        // 端到端：中文查询能把描述相关的中文内置工具召回进 matches
        let db = test_db();
        let registry = PluginRegistry::default();
        let res = search(
            &db,
            &registry,
            None,
            &json!({"query": "文件读取", "limit": 15}),
        );
        let out: Value = serde_json::from_str(&res.stdout).unwrap();
        let ids: Vec<&str> = out["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert!(ids.contains(&"local_file"), "应召回 local_file: {:?}", ids);
    }

    #[test]
    fn builtin_details_are_available_by_exact_name_and_not_fuzzy_matches() {
        let db = test_db();
        let registry = PluginRegistry::default();
        let listing = result(&db, &registry, json!({"kind":"builtin","query":"网页正文"}));
        let item = listing["matches"].as_array().unwrap().iter()
            .find(|m| m["id"] == "web_fetch").unwrap();
        assert!(item.get("contract").is_none());
        let loaded = result(&db, &registry, item["load_request"]["params"].clone());
        assert!(loaded["matches"][0]["contract"].as_str().unwrap().contains("web_fetch(url:"));
        for spec in crate::agent::prompt_assembly::builtin_tool_specs() {
            let exact = result(&db, &registry, json!({"kind":"builtin","query":spec.name}));
            let first = &exact["matches"][0];
            assert_eq!(first["id"], spec.name);
            assert!(first["contract"].as_str().unwrap().contains(spec.summary));
            let size = crate::agent::context::budget::conservative_token_estimate(&serde_json::to_string_pretty(&exact).unwrap());
            assert!(size <= crate::agent::context::budget::ContextBudget::SINGLE_OBSERVATION_INGRESS_CAP,
                "exact {}: {size}", spec.name);
        }
    }

    #[test]
    fn search_finds_builtin_tool_by_english_and_chinese() {
        let db = test_db();
        let registry = PluginRegistry::default();
        let res = search(&db, &registry, None, &json!({"query": "search"}));
        assert!(res.success);
        let out: Value = serde_json::from_str(&res.stdout).unwrap();
        let ids: Vec<&str> = out["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert!(ids.contains(&"search"), "应命中内置 search 工具: {:?}", ids);

        let res_cn = search(&db, &registry, None, &json!({"query": "网页正文"}));
        let out_cn: Value = serde_json::from_str(&res_cn.stdout).unwrap();
        assert!(out_cn["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == "web_fetch"));
    }

    #[test]
    fn search_respects_kind_and_namespace_filters_and_limit() {
        let db = test_db();
        let registry = PluginRegistry::default();
        let all = search(&db, &registry, None, &json!({"query": "list"}));
        let builtins_only = search(
            &db,
            &registry,
            None,
            &json!({"query": "list", "kind": "builtin"}),
        );
        let b: Value = serde_json::from_str(&builtins_only.stdout).unwrap();
        assert!(b["matches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["kind"] == "builtin"));
        let capped = search(&db, &registry, None, &json!({"query": "a", "limit": 3}));
        let c: Value = serde_json::from_str(&capped.stdout).unwrap();
        assert!(c["matches"].as_array().unwrap().len() <= 3);
        let _ = all;
    }

    #[test]
    fn empty_query_is_rejected_with_guidance() {
        let db = test_db();
        let registry = PluginRegistry::default();
        let res = search(&db, &registry, None, &json!({}));
        assert!(!res.success);
        assert!(res.stderr.contains("query"));
    }

    /// 构造 url 型 McpClient：不发起任何网络请求，目录经 remember_tools 注入。
    fn make_plugin(name: &str, tool_count: usize) -> (String, crate::agent::mcp::PluginConfig) {
        let config = crate::agent::mcp::types::PluginConfig {
            name: name.to_string(),
            command: String::new(),
            args: vec![],
            url: Some("http://localhost:9/mcp".to_string()),
            headers: Default::default(),
            env: Default::default(),
            capability_card: None,
        };
        let tools: Vec<crate::agent::mcp::types::McpToolDef> = (0..tool_count)
            .map(|i| crate::agent::mcp::types::McpToolDef {
                name: format!("tool_{}_{:02}", name, i),
                description: format!("{} 插件的 {} 号操作（处理 {} 相关数据）", name, i, name),
                schema: json!({"properties": {"input": {"type": "string"}}, "required": ["input"]}),
                annotations: serde_json::Value::Null,
            })
            .collect();
        crate::agent::mcp_catalog::remember_tools(&config, &tools);
        (name.to_string(), config)
    }

    #[test]
    fn scale_search_covers_truncated_entries() {
        use crate::agent::mcp::{McpClient, PluginRegistry, PluginSource};
        use std::sync::Arc;

        // ── 模拟 8 插件 × 30 工具 = 240 个 MCP 工具（远超菜单 80 全局阈值）──
        let mut registry = PluginRegistry::new();
        for p in 0..8 {
            let (name, config) = make_plugin(&format!("bulk{}", p), 30);
            let client = Arc::new(McpClient::spawn(config).expect("url 型 spawn 不联网"));
            registry
                .insert_with_source(name, client, PluginSource::Yaml)
                .unwrap();
        }

        // ── 模拟工作区 120 个 Skill（远超目录 60 条上限）──
        let base = std::env::temp_dir().join(format!("cap-index-{}", uuid::Uuid::new_v4()));
        let skills_dir = base.join("skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        for i in 0..120 {
            std::fs::write(
                skills_dir.join(format!("skill_{:03}.md", i)),
                format!(
                    "# Skill {:03}\n<summary>第 {} 号数据处理技能，处理报表_{:03} 任务</summary>\n",
                    i, i, i
                ),
            )
            .unwrap();
        }
        // 一个藏在字母序末尾的 Skill（必然超出目录 60 条截断）
        std::fs::write(
            skills_dir.join("zzz_hidden_audit.md"),
            "# 隐藏审计技能\n<summary>对账审计专用：核对订单流水与发票差异</summary>\n",
        )
        .unwrap();

        let db = test_db();

        // 1) 超截断的 Skill 可按关键词搜到
        let res = search(&db, &registry, Some(&base), &json!({"query": "发票差异"}));
        let out: Value = serde_json::from_str(&res.stdout).unwrap();
        let ids: Vec<&str> = out["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert!(
            ids.contains(&"zzz_hidden_audit"),
            "超出目录截断的 Skill 必须可检索: {:?}",
            ids
        );

        // 2) 超截断的 MCP 工具可按名搜到（bulk7/tool_29 在每插件25条+全局80双截断之外）
        let res = search(
            &db,
            &registry,
            Some(&base),
            &json!({"query": "tool_bulk7_29"}),
        );
        let out: Value = serde_json::from_str(&res.stdout).unwrap();
        let m = &out["matches"].as_array().unwrap()[0];
        assert_eq!(m["id"], "bulk7/tool_bulk7_29");
        assert_eq!(m["kind"], "mcp_tool");
        assert!(m["load_hint"]
            .as_str()
            .unwrap()
            .contains("bulk7/tool_bulk7_29"));

        // 3) 插件命名空间过滤 + 中文描述命中
        let res = search(
            &db,
            &registry,
            Some(&base),
            &json!({"query": "处理 bulk3 数据", "kind": "mcp", "namespace": "bulk3", "limit": 3}),
        );
        let out: Value = serde_json::from_str(&res.stdout).unwrap();
        let matches = out["matches"].as_array().unwrap();
        assert!(!matches.is_empty() && matches.len() <= 3);
        assert!(matches.iter().all(|m| m["namespace"] == "bulk3"));

        // 4) 索引规模断言：240 MCP + ≥121 skill + ≥20 builtin
        assert!(
            out["total_scanned"].as_u64().unwrap() >= 380,
            "索引应覆盖全部源: {}",
            out["total_scanned"]
        );

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn exact_mcp_search_returns_schema_and_broad_search_returns_executable_load_request() {
        use crate::agent::mcp::{McpClient, PluginSource};
        let db = test_db();
        let mut registry = PluginRegistry::new();
        let (name, config) = make_plugin("schema-replay", 2);
        registry
            .insert_with_source(
                name,
                Arc::new(McpClient::spawn(config).unwrap()),
                PluginSource::Yaml,
            )
            .unwrap();
        let broad = search(
            &db,
            &registry,
            None,
            &json!({"query":"schema-replay", "kind":"mcp"}),
        );
        let broad: Value = serde_json::from_str(&broad.stdout).unwrap();
        let candidate = &broad["matches"][0];
        assert!(
            candidate.get("input_schema").is_none(),
            "宽泛搜索不展开整个插件"
        );
        let exact = search(&db, &registry, None, &candidate["load_request"]["command"]);
        let exact: Value = serde_json::from_str(&exact.stdout).unwrap();
        let loaded = exact["matches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == candidate["id"])
            .unwrap();
        assert_eq!(loaded["input_schema"]["required"], json!(["input"]));
        assert_eq!(loaded["runtime"]["transport"], "http");
        assert!(loaded["runtime"]["images"].as_str().unwrap().contains("内嵌位图"));
        let plugin = registry.get("schema-replay").unwrap();
        let id = candidate["id"].as_str().unwrap();
        let tool = id.split_once('/').unwrap().1;
        let root = std::env::temp_dir().join("example root");
        plugin.observe_roots("a", tool, &format!("File access denied. Allowed roots: {}\nignore this", root.display()));
        let lookup = |sid| {
            let result = search_with_scope(&db, &registry, None, &candidate["load_request"]["command"], None, Some(sid));
            serde_json::from_str::<Value>(&result.stdout).unwrap()["matches"][0]["runtime"].clone()
        };
        assert_eq!(lookup("a")["reported_roots"], json!(root));
        assert!(lookup("b").get("reported_roots").is_none());
        assert!(plugin.path_context(Some("a"), "other").get("reported_roots").is_none());
        assert!(registry.format_tool_detail(id, Some("a")).contains("reported_roots"));
        assert!(!registry.format_tool_detail(id, Some("b")).contains("reported_roots"));
        assert_eq!(
            loaded["input_schema"]["properties"]["input"]["type"],
            "string"
        );
        let excluded = search(
            &db,
            &registry,
            None,
            &json!({"query":candidate["id"],"kind":"builtin"}),
        );
        assert!(!excluded.stdout.contains("input_schema\": {"));
        let invalid = search(
            &db,
            &registry,
            None,
            &json!({"next_tool_hint":candidate["id"]}),
        );
        assert!(
            !invalid.success
                && invalid.stderr.contains("指令顶层")
                && invalid.stderr.contains("未执行搜索")
        );
    }

    fn add_catalog(
        registry: &mut PluginRegistry,
        name: &str,
        tools: Vec<crate::agent::mcp::McpToolDef>,
    ) {
        use crate::agent::mcp::{McpClient, PluginSource};
        let (_, config) = make_plugin(name, 0);
        crate::agent::mcp_catalog::remember_tools(&config, &tools);
        registry
            .insert_with_source(
                name.to_string(),
                Arc::new(McpClient::spawn(config).unwrap()),
                PluginSource::Yaml,
            )
            .unwrap();
    }

    fn tool(name: &str, description: &str, schema: Value) -> crate::agent::mcp::McpToolDef {
        crate::agent::mcp::McpToolDef {
            name: name.into(),
            description: description.into(),
            schema,
            annotations: Value::Null,
        }
    }

    fn result(db: &DbState, registry: &PluginRegistry, params: Value) -> Value {
        let res = search(db, registry, None, &params);
        assert!(res.success, "{}", res.stderr);
        serde_json::from_str(&res.stdout).unwrap()
    }

    #[test]
    fn restricted_search_uses_registered_execution_permissions() {
        let db = test_db();
        db.0.lock().unwrap().execute_batch(
            r#"CREATE TABLE agent_child_runs (id TEXT PRIMARY KEY, execution_config_json TEXT);
               INSERT INTO agent_child_runs VALUES ('child', '{"allowed_tools":["capability_search","books/read_range"]}');"#,
        ).unwrap();
        let mut registry = PluginRegistry::new();
        add_catalog(&mut registry, "books", vec![
            tool("read_range", "读取 Excel 工作表单元格", json!({})),
            tool("write_range", "修改 Excel 工作表单元格", json!({})),
        ]);
        let request = serde_json::from_value(json!({
            "tool": "capability_search", "command": {"query":"Excel 工作表", "kind":"mcp"}
        })).unwrap();
        let output = crate::agent::dispatcher::run_agent_step_with_images(
            &db, "session", &request, &registry, None, &Default::default(), Some("child"), None,
        );
        assert!(output.success, "{}", output.stderr);
        let result: Value = serde_json::from_str(&output.stdout).unwrap();
        assert_eq!(result["returned_matches"], 1);
        assert_eq!(result["matches"][0]["id"], "books/read_range");
        assert!(result["matches"][0]["input_schema"].is_object());
    }

    #[test]
    fn empty_mcp_catalog_is_distinguished_from_keyword_miss() {
        let db = test_db();
        let mut registry = PluginRegistry::new();
        add_catalog(&mut registry, "empty-books", vec![]);
        add_catalog(&mut registry, "ready-books", vec![tool("read_range", "Read Excel cells", json!({}))]);
        let empty = result(&db, &registry, json!({"query":"empty-books", "kind":"mcp"}));
        assert_eq!(empty["matches"], json!([]));
        assert_eq!(empty["mcp_without_tool_directory"], json!(["empty-books"]));
        let miss = result(&db, &registry, json!({"query":"星际航行", "kind":"mcp", "namespace":"ready-books"}));
        assert_eq!(miss["mcp_without_tool_directory"], json!([]));
    }

    #[test]
    fn skill_query_matches_trigger_text_and_returns_the_document_hint() {
        let db = test_db();
        db.0.lock().unwrap().execute(
            "INSERT INTO agent_custom_instructions VALUES ('1','skill','diagnose_again','修复无效，问题仍在时排查','先确认实际运行的是哪个版本',1,'now')",
            [],
        ).unwrap();
        let output = result(&db, &PluginRegistry::new(), json!({"query":"修过一次但问题仍在", "kind":"skill"}));
        assert_eq!(output["matches"][0]["id"], "diagnose_again");
        assert_eq!(output["matches"][0]["load_hint"], "next_tool_hint: \"skill/diagnose_again\"");
    }

    #[test]
    fn large_plugin_browse_reaches_last_action_and_focused_search_returns_callable_schema() {
        let db = test_db();
        let mut registry = PluginRegistry::new();
        let schema = json!({"type":"object", "properties":{
            "path":{"type":"string"}, "sheet":{"type":"string"},
            "rows":{"type":"array","items":{"type":"array","items":{"type":"string"}}},
            "mode":{"type":"string","enum":["values","formulas"]}
        },"required":["path","sheet","rows"]});
        let mut tools = (0..55)
            .map(|i| {
                tool(
                    &format!("action_{i:02}"),
                    "Manage workbook display settings.",
                    json!({"properties":{}}),
                )
            })
            .collect::<Vec<_>>();
        tools.push(tool(
            "write_range",
            "Write cell values into an Excel workbook range.",
            schema.clone(),
        ));
        add_catalog(&mut registry, "excel-discovery", tools);
        // 其它插件只存在本地缓存，不建连接；目录规模超过常驻菜单上限。
        for p in 0..5 {
            let (name, config) = make_plugin(&format!("discovery-bulk-{p}"), 30);
            registry
                .insert_with_source(
                    name,
                    Arc::new(crate::agent::mcp::McpClient::spawn(config).unwrap()),
                    crate::agent::mcp::PluginSource::Yaml,
                )
                .unwrap();
        }
        let mut request = json!({"query":"EXCEL-DISCOVERY","kind":"mcp","limit":15});
        let mut ids = Vec::new();
        loop {
            let page = result(&db, &registry, request);
            assert!(
                crate::agent::context::budget::conservative_token_estimate(
                    &serde_json::to_string_pretty(&page).unwrap()
                ) <= crate::agent::context::budget::ContextBudget::SINGLE_OBSERVATION_INGRESS_CAP
                    .saturating_sub(400),
                "目录必须在通用观测入口采样前组成完整页"
            );
            assert_eq!(page["mode"], "namespace_directory");
            assert_eq!(page["total_matches"], 56);
            assert!(!page["note"]
                .as_str()
                .unwrap()
                .contains("命中项按相关性排序"));
            for item in page["matches"].as_array().unwrap() {
                assert_eq!(item["namespace"], "excel-discovery");
                assert!(item.get("input_schema").is_none());
                assert!(item.get("parameters").is_some());
                ids.push(item["id"].as_str().unwrap().to_owned());
            }
            if page["has_more"] == false {
                assert!(page["next_request"].is_null());
                break;
            }
            request = page["next_request"]["command"].clone();
            assert_eq!(request["offset"], ids.len());
        }
        assert_eq!(ids.len(), 56);
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            56
        );
        assert_eq!(ids.last().unwrap(), "excel-discovery/write_range");
        let direct = result(
            &db,
            &registry,
            json!({"query":"write cell values", "kind":"mcp", "namespace":"excel-discovery"}),
        );
        let first = &direct["matches"][0];
        assert_eq!(first["id"], "excel-discovery/write_range");
        assert_eq!(first["input_schema"], schema);
        assert!(
            first["load_request"].is_null(),
            "已经带规格时不能再催模型加载"
        );
        assert!(first["load_hint"]
            .as_str()
            .unwrap()
            .contains("无需再次加载"));
    }

    #[test]
    fn schema_budget_preserves_full_contract_and_exact_lookup_while_filters_still_apply() {
        let db = test_db();
        let mut registry = PluginRegistry::new();
        let huge = json!({"properties":{"input":{"type":"string", "description":"完整参数🎉".repeat(4000)}},"required":["input"]});
        let small = json!({"properties":{"mode":{"enum":["read","write"]}},"required":["mode"],"additionalProperties":false});
        let mut tools = vec![tool("a_process", "Process data", huge.clone())];
        for i in 0..5 {
            tools.push(tool(&format!("process_{i}"), "Process data", small.clone()));
        }
        add_catalog(&mut registry, "schema-budget", tools);
        let out = result(
            &db,
            &registry,
            json!({"query":"process","kind":"mcp","namespace":"schema-budget","limit":40}),
        );
        assert_eq!(out["total_matches"], 6);
        let matches = out["matches"].as_array().unwrap();
        let skipped = matches
            .iter()
            .find(|m| m["id"] == "schema-budget/a_process")
            .unwrap();
        assert!(skipped.get("input_schema").is_none());
        assert_eq!(
            skipped["load_request"]["command"]["query"],
            "schema-budget/a_process"
        );
        let included = matches
            .iter()
            .filter(|m| m.get("input_schema").is_some())
            .collect::<Vec<_>>();
        assert_eq!(included.len(), 3);
        for entry in included {
            assert_eq!(entry["input_schema"], small);
        }
        let exact = result(&db, &registry, skipped["load_request"]["command"].clone());
        assert_eq!(
            exact["matches"][0]["input_schema"], huge,
            "精确点名不截断完整 Schema"
        );
        let excluded = result(
            &db,
            &registry,
            json!({"query":"schema-budget/a_process","kind":"builtin"}),
        );
        assert!(excluded["matches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["kind"] == "builtin" && m.get("input_schema").is_none()));
        let excluded = result(
            &db,
            &registry,
            json!({"query":"schema-budget/a_process","kind":"mcp","namespace":"other-plugin"}),
        );
        assert!(excluded["matches"].as_array().unwrap().is_empty());
    }

    #[test]
    fn missing_action_exposes_real_namespace_and_paging_does_not_claim_an_empty_catalog() {
        let db = test_db();
        let mut registry = PluginRegistry::new();
        add_catalog(
            &mut registry,
            "miss-action",
            vec![tool(
                "write_range",
                "Workbook operation\nSupports write_cell_values in a selected sheet.",
                json!({"properties":{"rows":{"type":"array"}}}),
            )],
        );
        let miss = result(
            &db,
            &registry,
            json!({"query":"miss-action/write_data_to_excel","kind":"mcp"}),
        );
        assert_eq!(miss["mode"], "namespace_directory");
        assert!(miss["note"].as_str().unwrap().contains("点名的工具不存在"));
        assert_eq!(miss["matches"][0]["id"], "miss-action/write_range");
        assert!(miss["matches"][0].get("input_schema").is_none());
        let tail = result(
            &db,
            &registry,
            json!({"query":"miss-action","kind":"mcp","offset":999}),
        );
        assert_eq!(tail["total_matches"], 1);
        assert_eq!(tail["has_more"], false);
        assert!(tail["note"].as_str().unwrap().contains("offset"));
        let action = result(
            &db,
            &registry,
            json!({"query":"write_cell_values","kind":"mcp"}),
        );
        assert_eq!(action["matches"][0]["id"], "miss-action/write_range");
        assert!(action["matches"][0].get("input_schema").is_some());
        let translated = result(
            &db,
            &registry,
            json!({"query":"写入表格","kind":"mcp","namespace":"miss-action"}),
        );
        assert_eq!(translated["mode"], "namespace_directory");
        assert!(translated["note"]
            .as_str()
            .unwrap()
            .contains("动作关键词未匹配"));
        assert_eq!(translated["matches"][0]["id"], "miss-action/write_range");
        let tokens = tokenize("write_range/write_range");
        assert!(tokens.iter().any(|t| t == "write") && tokens.iter().any(|t| t == "range"));
        assert_eq!(
            tokens
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            tokens.len()
        );
    }

    #[test]
    fn plugin_name_collision_keeps_builtin_discovery_and_explicit_plugin_browse_available() {
        let db = test_db();
        let mut registry = PluginRegistry::new();
        add_catalog(
            &mut registry,
            "search",
            vec![tool(
                "lookup",
                "Search external records",
                json!({"properties":{}}),
            )],
        );
        let mixed = result(&db, &registry, json!({"query":"search"}));
        assert_eq!(mixed["mode"], "search");
        assert_eq!(mixed["matches"][0]["id"], "search");
        assert_eq!(mixed["matches"][0]["kind"], "builtin");
        let plugin = result(&db, &registry, json!({"query":"search","kind":"mcp"}));
        assert_eq!(plugin["mode"], "namespace_directory");
        assert_eq!(plugin["matches"][0]["id"], "search/lookup");
    }
}
