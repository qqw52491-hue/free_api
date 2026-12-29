pub mod fts_engine;
pub mod memory_signpost;
pub mod types;
pub mod workspace_search;

pub use fts_engine::*;
pub use memory_signpost::*;
pub use types::*;
pub use workspace_search::*;

use crate::agent::types::DispatchResult;
use crate::db::DbState;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

/// kinds 标量归一化（"code" → ["code"]），从 dispatch_search 提取以便指纹复用
fn normalize_scalar_kinds(params_value: &Value) -> Value {
    match params_value {
        Value::Object(map) => {
            let mut new_map = map.clone();
            if let Some(Value::String(k_str)) = new_map.get("kinds") {
                let parts: Vec<Value> = k_str
                    .split(',')
                    .map(|s| Value::String(s.trim().to_string()))
                    .filter(|v| v.as_str().map(|s| !s.is_empty()).unwrap_or(false))
                    .collect();
                new_map.insert("kinds".to_string(), Value::Array(parts));
            }
            Value::Object(new_map)
        }
        other => other.clone(),
    }
}

/// 归一化参数的稳定指纹（经 SearchParams 结构体往返，键序确定）。
/// None = 参数无法解析为合法检索（不可比对）。
fn canonical_search_fingerprint(params_value: &Value) -> Option<String> {
    let normalized = normalize_scalar_kinds(params_value);
    let parsed: SearchParams = serde_json::from_value(normalized).ok()?;
    serde_json::to_string(&parsed).ok()
}

/// 会话级检索步索引：steps 改为逐行持久化（agent_run_steps）后，
/// 去重不再整载 steps_json 做 O(n) 反序列化——同步只解析
/// seq ≥ next_seq 的新行（O(delta)），索引在 run 生命周期内常驻内存。
/// 纯代码搜索遇到写步失效。历史搜索只用这里定位上次完整回执，始终查询当前索引。
struct SessionSearchIndex {
    run_id: String,
    next_seq: i64,
    searches: Vec<IndexedSearch>,
    last_write_seq: Option<i64>,
    last_accessed: std::time::Instant,
}

struct IndexedSearch {
    seq: i64,
    step_id: i64,
    fingerprint: Option<String>,
    output_id: Option<String>,
}

const MAX_CACHED_SESSION_INDEXES: usize = 128;

static SEARCH_STEP_INDEX: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, SessionSearchIndex>>,
> = std::sync::OnceLock::new();

fn search_step_index(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, SessionSearchIndex>> {
    SEARCH_STEP_INDEX
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 显式清理会话的检索缓存，在会话被物理删除时调用避免内存泄漏
pub fn clear_session_search_index(session_id: &str) {
    if let Ok(mut map) = search_step_index().lock() {
        map.remove(session_id);
    }
}

fn full_search_step(step: &Value) -> bool {
    step.get("status").and_then(Value::as_str) == Some("succeeded")
        && step.pointer("/view/kind").and_then(Value::as_str) != Some("search-cache")
        && step
            .get("output")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

fn index_step(idx: &mut SessionSearchIndex, seq: i64, step: &Value) {
    match step.get("action").and_then(Value::as_str) {
        Some("search") => {
            if !full_search_step(step) {
                return;
            }
            idx.searches.push(IndexedSearch {
                seq,
                step_id: step.get("id").and_then(Value::as_i64).unwrap_or(0),
                fingerprint: step.get("params").and_then(canonical_search_fingerprint),
                output_id: step
                    .get("output_id")
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
                    .map(|v| v.to_string()),
            });
        }
        // 写步使先前的纯代码搜索失效。历史检索始终用当前结果核对。
        Some("edit" | "multi_edit") | Some("write") => {
            idx.last_write_seq = Some(idx.last_write_seq.map_or(seq, |w| w.max(seq)));
        }
        _ => {}
    }
}

/// 将本会话最新 run 的 agent_run_steps 增量并入索引。
/// 返回 false 表示行表为空（旧数据/直接播种 steps_json 的测试），
/// 调用方应回退 load_latest_run_steps 的整载路径。
/// 注意锁序：调用方先持有 db reader（可能是 db.0 降级互斥），本函数再取
/// 索引锁——全程只有 db→index 单向次序，不存在反向持锁路径。
fn sync_search_index(conn: &rusqlite::Connection, session_id: &str) -> bool {
    // 取最新 run 必须按 started_at 排序：id 是 UUID v4，字典序与时间无关——
    // 实测曾把索引绑到"字典序最大但更早完成"的旧 run 上，当前 run 的步永不进
    // 索引，同参去重静默失效。id DESC 仅作同刻决胜键。
    let run_id: String = match conn
        .query_row(
            "SELECT id FROM agent_run_traces WHERE session_id=?1 ORDER BY started_at DESC, id DESC LIMIT 1",
            params![session_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
    {
        Some(id) => id,
        None => return false,
    };
    let has_rows = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_run_steps WHERE run_id=?1)",
            params![run_id],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false);
    let mut map = match search_step_index().lock() {
        Ok(m) => m,
        Err(_) => return false,
    };
    if !has_rows {
        map.remove(session_id);
        return false;
    }
    if map.len() >= MAX_CACHED_SESSION_INDEXES && !map.contains_key(session_id) {
        if let Some(oldest_key) = map
            .iter()
            .filter(|(k, _)| k.as_str() != session_id)
            .min_by_key(|(_, v)| v.last_accessed)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
    }
    let now = std::time::Instant::now();
    let idx = map.entry(session_id.to_string()).or_insert_with(|| {
        SessionSearchIndex {
            run_id: run_id.clone(),
            next_seq: 0,
            searches: Vec::new(),
            last_write_seq: None,
            last_accessed: now,
        }
    });
    idx.last_accessed = now;
    if idx.run_id != run_id {
        *idx = SessionSearchIndex {
            run_id: run_id.clone(),
            next_seq: 0,
            searches: Vec::new(),
            last_write_seq: None,
            last_accessed: now,
        };
    }
    let mut stmt = match conn.prepare(
        "SELECT seq, step_json FROM agent_run_steps WHERE run_id=?1 AND seq>=?2 ORDER BY seq ASC",
    ) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let rows: Vec<(i64, String)> = stmt
        .query_map(params![run_id, idx.next_seq], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .ok()
        .map(|mapped| mapped.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    drop(stmt);
    for (seq, raw) in rows {
        if let Ok(step) = serde_json::from_str::<Value>(&raw) {
            index_step(idx, seq, &step);
        }
        idx.next_seq = seq + 1;
    }
    true
}

/// 最近的同参完整回执。纯代码检索只允许直接复用最后写步之后的回执。
/// 命中时按 seq 单行回取 step_json 拿 output 文本（O(1) 解析单步）。
fn indexed_find_cached_search(
    conn: &rusqlite::Connection,
    session_id: &str,
    fp: &str,
    recheck: bool,
) -> Option<(i64, String, Option<String>)> {
    let map = search_step_index().lock().ok()?;
    let idx = map.get(session_id)?;
    let candidate = idx.searches.iter().rev().find(|s| {
        s.fingerprint.as_deref() == Some(fp)
            && (recheck || s.seq > idx.last_write_seq.unwrap_or(-1))
    })?;
    let raw: String = conn
        .query_row(
            "SELECT step_json FROM agent_run_steps WHERE run_id=?1 AND seq=?2",
            params![idx.run_id, candidate.seq],
            |r| r.get(0),
        )
        .ok()?;
    let step = serde_json::from_str::<Value>(&raw).ok()?;
    let out = step
        .get("output")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if out.is_empty() {
        return None;
    }
    Some((candidate.step_id, out, candidate.output_id.clone()))
}

/// 载入本会话最新 run trace 的 steps_json；无快照或解析失败返回空 Vec。
/// 仅作为行表为空时的回退路径（旧快照、直接播种 steps_json 的测试）。
fn load_latest_run_steps(conn: &rusqlite::Connection, session_id: &str) -> Vec<Value> {
    conn.query_row(
        "SELECT steps_json FROM agent_run_traces WHERE session_id=?1 ORDER BY started_at DESC, id DESC LIMIT 1",
        params![session_id],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
    .unwrap_or_default()
}

/// 旧快照与行索引使用同一套完整回执判定，避免短回执形成引用链。
fn find_cached_search(
    steps: &[Value],
    fp: &str,
    recheck: bool,
) -> Option<(i64, String, Option<String>)> {
    for step in steps.iter().rev() {
        match step.get("action").and_then(Value::as_str) {
            Some("edit" | "multi_edit" | "write") if !recheck => return None,
            Some("search")
                if full_search_step(step)
                    && step
                        .get("params")
                        .and_then(canonical_search_fingerprint)
                        .as_deref()
                        == Some(fp) =>
            {
                return Some((
                    step["id"].as_i64().unwrap_or(0),
                    step["output"].as_str()?.to_owned(),
                    step["output_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                ));
            }
            _ => {}
        }
    }
    None
}

/// 同参命中后的去重回执：只投「锚点 + output_id 句柄」，绝不二次灌全量
/// hits——全量回放在历史上等于把物理去重省下的 IO 原样烧回 Token；
/// 句柄指向 agent_step_logs 持久化原文，compaction 脱水后仍可经
/// task_store.get_step_output / search_step_output 取回。
fn cached_search_dispatch_result(
    conn: &rusqlite::Connection,
    session_id: &str,
    step_id: i64,
    output: String,
    mut output_id: Option<String>,
) -> DispatchResult {
    // 补 output_id 字段前的旧快照回退：按会话+步号从 agent_step_logs 取句柄
    if output_id.is_none() {
        output_id = conn
            .query_row(
                "SELECT output_id FROM agent_step_logs WHERE session_id=?1 AND step_id=?2 ORDER BY created_at DESC LIMIT 1",
                params![session_id, step_id],
                |r| r.get::<_, String>(0),
            )
            .ok();
    }

    let mut anchor = format!(
        "🎯【检索去重】本会话第 {} 步已执行完全同参的检索且期间无文件修改（未重新检索）。",
        step_id
    );
    let mut top_paths: Vec<String> = Vec::new();
    let mut total_hits = 0u64;
    if let Ok(payload) = serde_json::from_str::<Value>(&output) {
        total_hits = payload
            .get("total_hits")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        anchor.push_str(&format!(" 原回执共 {} 条命中。", total_hits));
        top_paths = payload
            .get("hits")
            .and_then(|h| h.as_array())
            .map(|hits| {
                hits.iter()
                    .filter_map(|h| h.get("id_or_path").and_then(Value::as_str))
                    .take(3)
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();
        if !top_paths.is_empty() {
            anchor.push_str(&format!(" 核心命中: {}。", top_paths.join(", ")));
        }
    } else {
        anchor.push_str(" 此处只展示检索记录。");
    }
    match &output_id {
        Some(id) => anchor.push_str(&format!(
            " 如需复核请用 task_store.search_step_output(output_id=\"{}\", pattern=...) 定向检索或 get_step_output 分页回查，也可按命中行读取文件。",
            id
        )),
        None => anchor.push_str(
            " 未关联原回执句柄，可按命中行读取文件或调整检索范围。"
        ),
    }

    let view = json!({
        "kind": "search-cache",
        "step_id": step_id,
        "output_id": output_id,
        "total_hits": total_hits,
        "top_paths": top_paths,
    });
    DispatchResult { view: Some(view),
        stdout: anchor,
        stderr: String::new(),
        success: true,
        route: "retrieval-cache".to_string(),
    }
}

fn resolve_search_root(
    raw_path: &str,
    workspace_root: Option<&Path>,
) -> std::path::PathBuf {
    let raw = Path::new(raw_path);
    match (raw.is_absolute(), workspace_root) {
        (false, Some(ws)) => std::path::PathBuf::from(ws).join(raw),
        _ => std::path::PathBuf::from(raw),
    }
}

fn execution_outcome(value: Option<&str>) -> Option<&str> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("any"))
}

/// 两个索引与所属工作组读同一份快照，避免并发写入夹在两次查询中间。
/// 任一分支失败仍展示另一支的结果，错误随页返回，不参与去重。
fn current_history_page(
    db: &DbState,
    session_id: &str,
    params: &SearchParams,
    limit: usize,
    errors: &mut Vec<String>,
) -> Result<(Vec<SearchHit>, bool), String> {
    let scope = params.scope.as_deref().unwrap_or("session").to_lowercase();
    let session = if matches!(scope.as_str(), "global" | "all") {
        ""
    } else {
        session_id
    };
    let outcome = params.outcome.as_deref();
    let take = limit + 1;
    let conn = db.reader()?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let mut raw = search_history(
        &tx,
        session,
        &params.query,
        outcome,
        params.since_step,
        take,
    )
    .unwrap_or_else(|err| {
        errors.push(format!("历史回执查询失败: {err}"));
        Vec::new()
    });
    let events = memory_signpost::search_filtered_memories(
        &tx,
        session,
        &params.query,
        None,
        outcome,
        params.since_step,
        take,
    )
    .unwrap_or_else(|err| {
        errors.push(format!("记忆索引查询失败: {err}"));
        Vec::new()
    });
    memory_signpost::enrich_history_groups(&tx, &mut raw);
    tx.commit().map_err(|e| e.to_string())?;
    Ok(memory_signpost::merge_history_hits(raw, events, limit))
}

/// 只折叠重新查到且原文仍可读的同一页。编号、命中数相同也可能已经换了正文或截断状态。
fn verified_page(
    db: &DbState,
    session: &str,
    original: (i64, String, String),
    body: &str,
    hits: &[SearchHit],
    has_more: bool,
) -> Option<DispatchResult> {
    let (step_id, output_id, previous) = original;
    if previous != body
        || crate::agent::run_trace::get_step_output(db, session, &output_id).ok()? != body
    {
        return None;
    }
    let count = hits.len();
    // 空页本身很短，仍保留原文编号。limit=0 的截断页不能报成没搜到。
    let stdout = if count == 0 && !has_more {
        format!("已重新检索，0 条。output_id={output_id}")
    } else {
        let more = if has_more { "（已截断）" } else { "" };
        format!("已重新检索，本页 {count} 条{more}与第 {step_id} 步相同。原文 output_id={output_id}")
    };
    let paths: Vec<_> = hits.iter().take(3).map(|h| &h.id_or_path).collect();
    Some(DispatchResult {
        view: Some(json!({
            "kind":"search-cache", "rechecked":true, "step_id":step_id, "output_id":output_id,
            "total_hits":count, "has_more":has_more, "top_paths":paths,
        })),
        stdout,
        stderr: String::new(),
        success: true,
        route: "retrieval-verified".into(),
    })
}

/// 统一联邦检索调度入口
pub fn dispatch_search(
    db: &DbState,
    session_id: &str,
    params_value: &Value,
    workspace_root: Option<&std::path::Path>,
) -> DispatchResult {
    // 空查询是静默失败洞：query="" 能过 serde、search_code 对空串直接返回空
    // 命中——实测模型把文件读参数(start_line/end_line)误塞进来时拿到空结果，
    // 会把「参数形状错了」误读成「没搜到」继续盲探。对象形态先查 query：
    // 缺失或空白一律显式报错（在 serde 解析前拦，覆盖两种形态）。
    if let Some(obj) = params_value.as_object() {
        let q = obj
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if q.trim().is_empty() {
            let stray_keys: Vec<String> = ["start_line", "end_line", "startLine", "endLine", "head", "tail", "offset"]
                .iter()
                .filter(|k| obj.contains_key(*k as &str))
                .map(|k| k.to_string())
                .collect();
            let stray_hint = if stray_keys.is_empty() {
                String::new()
            } else {
                format!(
                    "\n⚠️ 检测到文件读取参数（{}）——这些属于 local_file(action=read)，search 只接受 query/kinds/path/limit/outcome/since_step/scope。",
                    stray_keys.join(", ")
                )
            };
            return DispatchResult { view: None,
                stdout: String::new(),
                stderr: format!(
                    "❌ [search] query 为空或缺失：检索必须给关键词。{}\n💡 正确调用示例:\n  - 检索代码: {{\"query\": \"关键词\", \"kinds\": [\"code\"], \"path\": \".\"}}\n  - 检索历史: {{\"query\": \"关键词\", \"kinds\": [\"history\"]}}\n  - 读文件片段: {{\"action\": \"read\", \"path\": \"...\", \"start_line\": N, \"end_line\": M}}（用 local_file，不是 search）",
                    stray_hint
                ),
                success: false,
                route: "retrieval".to_string(),
            };
        }
    }

    // 语法层归一化：无歧义自动适配大模型常见的标量字符串输入（如 "kinds": "code" 自动转为 ["code"]）
    let normalized_value = normalize_scalar_kinds(params_value);

    let params: SearchParams = match serde_json::from_value(normalized_value) {
        Ok(p) => p,
        Err(e) => {
            if let Some(q) = params_value.as_str() {
                SearchParams {
                    query: q.to_string(),
                    kinds: None,
                    outcome: None,
                    since_step: None,
                    path: None,
                    limit: Some(10),
                    scope: None,
                }
            } else {
                return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!(
                        "❌ [search] 参数格式解析失败: {}\n💡 正确调用示例:\n  - 检索代码: {{\"query\": \"关键词\", \"kinds\": [\"code\"], \"path\": \".\"}}\n  - 检索历史: {{\"query\": \"关键词\", \"kinds\": [\"history\"]}}",
                        e
                    ),
                    success: false,
                    route: "retrieval".to_string(),
                };
            }
        }
    };

    const MAX_SEARCH_LIMIT: usize = 10;
    let limit = params.limit.unwrap_or(3).min(MAX_SEARCH_LIMIT);
    let kinds = params
        .kinds
        .clone()
        .unwrap_or_else(|| vec!["history".to_string()]);

    let mut all_hits = Vec::new();
    let mut errors = Vec::new();
    let mut notes = Vec::<String>::new();

    let wants_history = kinds.iter().any(|k| k == "history" || k == "all");
    let wants_code = kinds.iter().any(|k| k == "code" || k == "all");

    if wants_code {
        if let (Some(ws), Some(raw)) = (workspace_root, params.path.as_deref().filter(|p| !p.trim().is_empty())) {
            if crate::agent::workspace_access::is_session_bound(session_id, ws) {
                if let Err(error) = crate::agent::path_guard::ensure_readable_path(raw, ws, Some(session_id), false) {
                    return DispatchResult { view: None, stdout: String::new(), stderr: format!("search 路径权限校验失败，尚未检索或读取缓存：{}", error), success: false, route: "search:path_denied".into() };
                }
            }
        }
    }

    // reader 在无连接池时与 get_step_output 使用同一互斥锁，离开本块再取原文。
    let mut prior_page = None;
    if let (Ok(conn), Some(fp)) = (db.reader(), canonical_search_fingerprint(params_value)) {
        let previous = if sync_search_index(&conn, session_id) {
            indexed_find_cached_search(&conn, session_id, &fp, wants_history)
        } else {
            find_cached_search(&load_latest_run_steps(&conn, session_id), &fp, wants_history)
        };
        if let Some((step, output, id)) = previous {
            if !wants_history {
                return cached_search_dispatch_result(&conn, session_id, step, output, id);
            }
            prior_page = id.map(|id| (step, id, output));
        }
    }

    let mut history_truncated = false;
    if wants_history {
        if params.query.trim().chars().count() < 3 {
            notes.push("历史词少于 3 个字符，仅按工具回执做字面匹配。记忆索引需要至少 3 个字符。".into());
        }
        if execution_outcome(params.outcome.as_deref()).is_some() || params.since_step.is_some() {
            notes.push("历史筛选只列能核对所选条件的执行记录。目录、经验可取消筛选后查询。".into());
        }
        match current_history_page(db, session_id, &params, limit, &mut errors) {
            Ok((hits, truncated)) => {
                history_truncated = truncated;
                all_hits.extend(hits);
            }
            Err(err) => errors.push(format!("历史检索失败: {err}")),
        }
    }

    let mut code_truncated = false;
    let mut resolved_root: Option<String> = None;
    if wants_code {
        match params
            .path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            None => {
                errors.push("❌ [search] code 检索需要显式 path 参数（要检索的目录或文件路径，如 path: \".\" 或 path: \"src\"）。\n💡 正确示例: {\"query\": \"关键词\", \"kinds\": [\"code\"], \"path\": \".\"}".to_string());
            }
            Some(raw_path) => {
                // 【工作区隔离】相对路径以当前会话工作区为根解析，而不是进程 CWD——
                // 评测隔离工作区下按 CWD 解析会让模型检索到宿主项目目录（实测教训：
                // deepseek 实弹曾据此把宿主 docs/前端样式翻了个遍，预算烧在错误工作区）。
                let root = resolve_search_root(raw_path, workspace_root);
                if !root.is_dir() && !root.is_file() {
                    errors.push(format!(
                        "path 不是有效目录或文件: {}（已按当前工作区解析为 {}，不存在；注意 src/ 目录可能尚未生成，先运行 npm test 让宿主创建题目文件）",
                        raw_path,
                        root.display()
                    ));
                } else {
                    // 把真实解析出的检索根（绝对路径）投影进结果：资源作用域契约
                    // 依据它判定 inside/outside，相对路径不再永远落入 unknown。
                    resolved_root = Some(
                        root.canonicalize()
                            .unwrap_or_else(|_| root.clone())
                            .to_string_lossy()
                            .to_string(),
                    );
                    match search_code(&root, &params.query, limit) {
                        Ok((hits, literal_fallback, truncated)) => {
                            if literal_fallback {
                                notes.push(
                                    "query 含无效正则（如未转义的 ( 或 {），已自动降级为字面量匹配；如需正则语义请转义元字符"
                                        .to_string(),
                                );
                            }
                            all_hits.extend(hits);
                            code_truncated = truncated;
                            if truncated {
                                notes.push(format!(
                                    "代码命中已按 limit={limit} 被截断。可缩小范围或调整 limit（上限 {MAX_SEARCH_LIMIT}）。"
                                ));
                            }
                        }
                        Err(e) => errors.push(format!("code 检索失败: {}", e)),
                    }
                }
            }
        }
    }

    let success = errors.is_empty();

    let mut result_payload = json!({
        "query": params.query,
        "total_hits": all_hits.len(),
        "has_more": code_truncated || history_truncated,
        "hits": all_hits
    });
    if let Some(root) = resolved_root {
        result_payload["resolved_root"] = json!(root);
    }
    if !errors.is_empty() {
        result_payload["errors"] = json!(errors);
    }
    if !notes.is_empty() {
        result_payload["notes"] = json!(notes);
    }

    let stdout = serde_json::to_string_pretty(&result_payload)
        .unwrap_or_else(|_| result_payload.to_string());
    if success {
        if let Some(verified) = prior_page.and_then(|original| {
            verified_page(db, session_id, original, &stdout, &all_hits, history_truncated || code_truncated)
        }) {
            return verified;
        }
    }

    // UI 结构化视图：模型拿 pretty JSON（上文 result_payload），前端拿类型化卡片数据。
    // 同一事实两路投影——hits 截断到 12 条、snippet 收敛到 160 字符防卡片膨胀。
    let view = json!({
        "kind": "search",
        "query": params.query,
        "resolved_root": result_payload.get("resolved_root").cloned().unwrap_or(Value::Null),
        "total_hits": all_hits.len(),
        "truncated": code_truncated || history_truncated || all_hits.len() > 12,
        "hits": all_hits.iter().take(12).map(|h| json!({
            "kind": h.kind,
            "path": h.id_or_path,
            "snippet": h.snippet.chars().take(160).collect::<String>(),
        })).collect::<Vec<_>>(),
        "notes": notes,
        "errors": errors,
    });

    DispatchResult { view: Some(view),
        stdout,
        stderr: if errors.is_empty() {
            String::new()
        } else {
            errors.join("\n")
        },
        success,
        route: "retrieval".to_string(),
    }
}

#[cfg(test)]
mod tests;
