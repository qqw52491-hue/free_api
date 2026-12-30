use crate::db::DbState;
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

#[path = "run_trace_source.rs"]
mod output_source;
pub(crate) use output_source::{saved_output_source, source_for_task};

/// SQL set of physical runs owned by one logical task. The supplied run stays
/// addressable when its trace or task identity is unavailable. Other runs need
/// an exact, nonempty task identity in the same session. Call sites pass SQL
/// bind parameters or fixed column references and keep their own transaction.
macro_rules! task_run_ids {
    ($run:literal $(, $session:literal)?) => {
        concat!(
            "SELECT ", $run, "\n",
            "UNION ALL SELECT prior.id FROM agent_run_traces focus
             JOIN agent_run_traces prior ON prior.session_id=focus.session_id
                 AND prior.history_task_id=focus.history_task_id
             WHERE focus.id=", $run, " AND focus.history_task_id<>'' AND prior.id<>focus.id"
            $(, " AND focus.session_id=", $session)?
        )
    };
}
pub(crate) use task_run_ids;

/// Only a single active execution can accept new work on behalf of a stopped root.
/// Ambiguity leaves the original registration alone.
macro_rules! unique_active_task_run {
    ($run:literal) => {
        concat!(
            "SELECT CASE WHEN COUNT(*)=1 THEN MIN(candidate.id) END
             FROM agent_run_traces candidate WHERE candidate.id IN (",
            crate::agent::run_trace::task_run_ids!($run), ")
             AND candidate.status IN ('running','waiting_human')"
        )
    };
}
pub(crate) use unique_active_task_run;

pub(crate) fn disclose_unlinked_history(
    conn: &rusqlite::Connection,
    root_run: &str,
    page: &mut Value,
) -> Result<(), String> {
    let known: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_run_traces WHERE id=?1 AND history_task_id<>'')",
        [root_run], |row| row.get(0),
    ).map_err(|e| e.to_string())?;
    if !known {
        page["history_scope_notice"] = json!("父执行缺少历史任务标识。其他执行归属未知，目录只覆盖本次父执行及已登记的后代。");
    }
    Ok(())
}

pub fn upsert_snapshot(
    db: &DbState,
    run_id: &str,
    session_id: &str,
    goal: &str,
    status: &str,
    steps: &[Value],
    completion: Option<&Value>,
) -> Result<(), String> {
    let conn = db.0.lock().map_err(|error| error.to_string())?;
    let now = Utc::now().to_rfc3339();
    let steps_json = serde_json::to_string(steps).map_err(|error| error.to_string())?;
    let completion_json = completion
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| error.to_string())?;
    conn.execute(
        "INSERT INTO agent_run_traces (id, session_id, goal, status, steps_json, completion_json, started_at, updated_at, completed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, CASE WHEN ?4 IN ('succeeded', 'failed', 'cancelled') THEN ?7 ELSE NULL END)
         ON CONFLICT(id) DO UPDATE SET
            status=excluded.status,
            steps_json=CASE WHEN excluded.steps_json = '[]' AND agent_run_traces.steps_json != '[]' AND agent_run_traces.steps_json IS NOT NULL THEN agent_run_traces.steps_json ELSE excluded.steps_json END,
            completion_json=COALESCE(excluded.completion_json, agent_run_traces.completion_json),
            updated_at=excluded.updated_at,
            completed_at=CASE WHEN excluded.status IN ('succeeded', 'failed', 'cancelled') THEN excluded.updated_at ELSE agent_run_traces.completed_at END",
        params![run_id, session_id, goal, status, steps_json, completion_json, now],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

/// 逐步追加：单步 INSERT，替代每步整写 steps_json 的 O(n) 序列化+整行重写。
/// seq 取 steps 数组下标（追加顺序单调递增）；同时轻触父行 updated_at 供监控排序。
pub fn append_step(
    db: &DbState,
    run_id: &str,
    seq: i64,
    step: &Value,
) -> Result<(), String> {
    let mut conn = db.0.lock().map_err(|error| error.to_string())?;
    let step_json = serde_json::to_string(step).map_err(|error| error.to_string())?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|error| error.to_string())?;
    tx.execute(
        "INSERT INTO agent_run_steps (run_id, seq, step_json) VALUES (?1, ?2, ?3)
         ON CONFLICT(run_id, seq) DO UPDATE SET step_json=excluded.step_json",
        params![run_id, seq, step_json],
    )
    .map_err(|error| error.to_string())?;
    tx.execute(
        "UPDATE agent_run_traces SET updated_at=?2 WHERE id=?1",
        params![run_id, now],
    )
    .map_err(|error| error.to_string())?;
    tx.commit().map_err(|error| error.to_string())?;
    Ok(())
}

/// 行优先读取：agent_run_steps 有数据时按 seq 顺序重组（增量路径）；
/// 为空时回退 steps_json 列（旧快照/测试直接播种/终态整写路径）。
pub fn load_run_steps(db: &DbState, run_id: &str) -> Result<Vec<Value>, String> {
    let conn = db.reader()?;
    let mut statement = conn
        .prepare("SELECT step_json FROM agent_run_steps WHERE run_id=?1 ORDER BY seq ASC")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![run_id], |r| r.get::<_, String>(0))
        .map_err(|error| error.to_string())?;
    let mut steps: Vec<Value> = Vec::new();
    for row in rows {
        let raw = row.map_err(|error| error.to_string())?;
        steps.push(serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null));
    }
    drop(statement);
    if !steps.is_empty() {
        return Ok(steps);
    }
    let row: Option<String> = conn
        .query_row(
            "SELECT steps_json FROM agent_run_traces WHERE id = ?1",
            params![run_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    if let Some(json_str) = row {
        let val: Value = serde_json::from_str(&json_str).unwrap_or_else(|_| json!([]));
        if let Some(arr) = val.as_array() {
            return Ok(arr.clone());
        }
    }
    Ok(Vec::new())
}

pub fn list_session_traces(db: &DbState, session_id: &str) -> Result<Vec<Value>, String> {
    session_traces(db, session_id, false)
}

/// Title backfill only needs the first goal, even for a multi-year history.
pub(crate) fn session_first_goal(db: &DbState, session_id: &str) -> Result<Option<String>, String> {
    db.reader()?.query_row(
        "SELECT goal FROM agent_run_traces WHERE session_id=?1 ORDER BY started_at, id LIMIT 1",
        [session_id], |row| row.get(0),
    ).optional().map_err(|e| e.to_string())
}

// The display projection is opt-in. Evaluation, mobile, exports, and legacy
// snapshots continue to receive their original records.
pub(crate) fn session_traces(db: &DbState, session_id: &str, compact: bool) -> Result<Vec<Value>, String> {
    let conn = db.reader()?;
    let has_goal_message_id = conn.prepare("SELECT goal_message_id FROM agent_run_traces LIMIT 0").is_ok();
    let goal_id = if has_goal_message_id { "goal_message_id" } else { "NULL" };
    let snapshot = if compact { "NULL" } else { "steps_json" };
    let query = format!("SELECT id, goal, status, {snapshot}, completion_json, started_at,
        updated_at, completed_at, {goal_id} FROM agent_run_traces t WHERE session_id=?1 ORDER BY started_at ASC, id ASC");
    let mut statement = conn
        .prepare(&query)
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![session_id], |row| {
            let steps_json: Option<String> = row.get(3)?;
            let completion_json: Option<String> = row.get(4)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                steps_json,
                completion_json,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
            ))
        })
        .map_err(|error| error.to_string())?;
    rows.map(|row| {
        let (id, goal, status, steps_json, completion_json, started_at, updated_at, completed_at, goal_message_id) =
            row.map_err(|error| error.to_string())?;
        // 行优先：增量持久化后 steps_json 只在启动/终态整写
        let mut row_steps = Vec::new();
        if let Ok(mut stmt) = conn.prepare_cached("SELECT seq, step_json FROM agent_run_steps WHERE run_id=?1 ORDER BY seq ASC") {
            let mut rows = stmt.query([&id]).map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let raw = row.get_ref(1).map_err(|e| e.to_string())?.as_str().map_err(|e| e.to_string())?;
                if let Ok(mut step) = serde_json::from_str::<Value>(raw) {
                    if compact {
                        compact_desktop_step(&mut step, row.get(0).map_err(|e| e.to_string())?);
                    }
                    row_steps.push(step);
                }
            }
        }
        let steps = if !row_steps.is_empty() {
            Value::Array(row_steps)
        } else {
            // Missing or unreadable incremental history still has a snapshot.
            let steps_json = match steps_json {
                Some(snapshot) => snapshot,
                None => conn.query_row(
                    "SELECT steps_json FROM agent_run_traces WHERE session_id=?1 AND id=?2",
                    params![session_id, id], |row| row.get::<_, String>(0),
                ).map_err(|e| e.to_string())?,
            };
            serde_json::from_str::<Value>(&steps_json).unwrap_or_else(|_| json!([]))
        };
        let completion = completion_json
            .as_deref()
            .and_then(|value| serde_json::from_str::<Value>(value).ok())
            .unwrap_or(Value::Null);
        let reviewers = review_step_history(&conn, session_id, &id).unwrap_or_default();
        let mut trace = json!({
            "id": id,
            "goal": goal,
            "goal_message_id": goal_message_id,
            "status": status,
            "started_at": started_at,
            "updated_at": updated_at,
            "completed_at": completed_at,
        });
        // Move large trees into the response instead of serializing another copy.
        trace["steps"] = steps;
        trace["reviewers"] = Value::Array(reviewers);
        trace["completion"] = completion;
        Ok(trace)
    })
    .collect()
}

// Keep the fields needed for file diffs, artifact and worker associations,
// errors, and terminal previews. Only defer outputs with an exact lookup key.
fn compact_desktop_step(step: &mut Value, seq: i64) {
    let Some(fields) = step.as_object_mut() else { return };
    fields.remove("detail_seq");
    // The desktop timeline consumes thought, not the model's reasoning stream.
    fields.remove("thinking");
    if fields.get("command").is_some_and(|v| !v.is_null()) {
        fields.remove("params");
    }
    if fields.get("metrics").is_some_and(Value::is_object) {
        fields.remove("token_usage");
    }
    if fields.get("status").and_then(Value::as_str) != Some("succeeded")
        || !fields.get("output_id").and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty() && s != "unknown_output_id")
    {
        return;
    }
    let Some(text) = fields.get("output").and_then(Value::as_str) else { return };
    // Legacy artifact registrations and child associations are parsed inline.
    if text.len() < 1024 || text.contains("artifact_id") { return; }
    match fields.get("tool").and_then(Value::as_str) {
        Some("parallel") if text.starts_with("【计划执行结果报告】")
            && !text.contains("child_run_id") && !text.contains("【任务 ID:") => {}
        Some("local_shell") if fields.get("view").is_some_and(|v|
            v["kind"] == "terminal" && v["output_tail"].as_str().is_some_and(|s| !s.is_empty())) => {}
        _ => return,
    }
    fields.remove("output");
    fields.insert("detail_seq".into(), json!(seq));
}

/// Read the exact displayed step, not an MCP blob or a similarly numbered
/// retry. If the row has since been replaced, never present a different result.
pub(crate) fn session_step_output(
    db: &DbState, session: &str, run: &str, seq: i64, output_id: &str,
) -> Result<String, String> {
    let conn = db.reader()?;
    let raw: String = conn.query_row(
        "SELECT s.step_json FROM agent_run_steps s JOIN agent_run_traces t ON t.id=s.run_id
         WHERE t.session_id=?1 AND s.run_id=?2 AND s.seq=?3",
        params![session, run, seq], |row| row.get(0),
    ).map_err(|_| "当前会话没有对应步骤，请刷新历史。".to_string())?;
    let step: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    if output_id.is_empty() || step["output_id"].as_str() != Some(output_id) {
        return Err("步骤已更新，请刷新历史。".into());
    }
    step["output"].as_str().map(str::to_owned).ok_or_else(|| "该步骤没有文本输出。".into())
}

/// Mobile polling uses trace identity and counts to decide which details to fetch.
/// Count indexed steps without reading their bodies, and still count legacy snapshots.
pub(crate) fn list_session_trace_metadata(
    db: &DbState,
    session_id: &str,
) -> Result<Vec<Value>, String> {
    let conn = db.reader()?;
    let goal_message_id = if conn
        .prepare("SELECT goal_message_id FROM agent_run_traces LIMIT 0")
        .is_ok()
    {
        "t.goal_message_id"
    } else {
        "NULL"
    };
    let step_count = if conn.prepare("SELECT 1 FROM agent_run_steps LIMIT 0").is_ok() {
        "NULLIF((SELECT COUNT(*) FROM agent_run_steps s WHERE s.run_id=t.id), 0)"
    } else {
        "NULL"
    };
    let query = format!(
        "SELECT t.id,t.goal,t.status,t.completion_json,t.started_at,t.updated_at,t.completed_at,
                {goal_message_id},COALESCE({step_count},
                    CASE WHEN json_valid(t.steps_json) THEN json_array_length(t.steps_json) ELSE 0 END)
         FROM agent_run_traces t WHERE t.session_id=?1 ORDER BY t.started_at ASC,t.id ASC"
    );
    let mut stmt = conn.prepare(&query).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([session_id], |row| {
        let completion: Option<String> = row.get(3)?;
        let completion = completion.as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or(Value::Null);
        Ok(json!({
            "id":row.get::<_, String>(0)?,
            "goal":row.get::<_, String>(1)?,
            "status":row.get::<_, String>(2)?,
            "completion":completion,
            "started_at":row.get::<_, String>(4)?,
            "updated_at":row.get::<_, String>(5)?,
            "completed_at":row.get::<_, Option<String>>(6)?,
            "goal_message_id":row.get::<_, Option<String>>(7)?,
            "step_count":row.get::<_, usize>(8)?,
        }))
    }).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

fn first_line_clipped(raw: &str, max_chars: usize) -> Option<String> {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    if line.chars().count() > max_chars {
        Some(format!(
            "{}...",
            line.chars().take(max_chars).collect::<String>()
        ))
    } else {
        Some(line.to_string())
    }
}

fn review_step_history(conn: &rusqlite::Connection, session: &str, parent_run: &str) -> rusqlite::Result<Vec<Value>> {
    let has_models = conn.prepare("SELECT name, display_name FROM models LIMIT 0").is_ok();
    let has_details = conn.prepare("SELECT error_kind, result_json FROM agent_child_runs LIMIT 0").is_ok();
    let model_expr = if has_models {
        "COALESCE(NULLIF(TRIM(m.display_name), ''), NULLIF(TRIM(m.name), ''), r.model_id)"
    } else {
        "r.model_id"
    };
    let model_join = if has_models {
        " LEFT JOIN models m ON m.id = r.model_id"
    } else {
        ""
    };
    let detail_cols = if has_details {
        "r.error_kind,r.result_json"
    } else {
        "NULL,NULL"
    };
    let sql = format!(
        "SELECT r.id,r.purpose,{model_expr},r.status,r.duration_ms,r.execution_checkpoint_json,{detail_cols}
         FROM agent_child_runs r{model_join}
         WHERE r.parent_session_id=?1 AND r.parent_run_id=?2 AND r.kind='review'
         ORDER BY r.started_at,r.id"
    );
    let mut members = conn.prepare(&sql)?;
    let mut steps = conn.prepare(
        "SELECT seq,step_json FROM agent_run_steps WHERE run_id=?1 ORDER BY seq DESC LIMIT 6",
    )?;
    let rows = members.query_map(params![session, parent_run], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
        ))
    })?;
    rows.map(|row| {
        let (id, purpose, model, status, duration, checkpoint, error_kind, result_json) = row?;
        let checkpoint = checkpoint.and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        let role_label = checkpoint.as_ref().and_then(|value| {
            value["state"]["dispatch_input"]["params"]["role_label"]
                .as_str()
                .or_else(|| value["state"]["main_review"]["role_label"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        let parent_step_id = checkpoint
            .as_ref()
            .and_then(|value| value["state"]["main_review"]["parent_step_id"].as_u64());
        let parent_step_occurrence = checkpoint
            .as_ref()
            .and_then(|value| value["state"]["main_review"]["parent_step_occurrence"].as_u64());
        let parsed_result = result_json.and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        let verdict = parsed_result
            .as_ref()
            .and_then(|value| value["verdict"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let summary = parsed_result
            .as_ref()
            .and_then(|value| value["summary"].as_str())
            .and_then(|raw| first_line_clipped(raw, 200));
        let blocking_issue = parsed_result
            .as_ref()
            .and_then(|value| value["blocking_issues"].as_array())
            .and_then(|items| {
                items.iter().find_map(|item| {
                    item.as_str()
                        .or_else(|| item["issue"].as_str())
                        .or_else(|| item["description"].as_str())
                        .or_else(|| item["summary"].as_str())
                        .or_else(|| item["title"].as_str())
                })
            })
            .and_then(|raw| first_line_clipped(raw, 200));
        let missing_ev = parsed_result
            .as_ref()
            .and_then(|value| value["missing_evidence"].as_array())
            .and_then(|items| items.iter().find_map(|item| item.as_str()))
            .and_then(|raw| first_line_clipped(raw, 200));
        let is_problematic = status != "succeeded"
            || matches!(verdict.as_deref(), Some("rejected" | "failed_open"));
        let error_detail = if is_problematic {
            blocking_issue
                .or(missing_ev)
                .or_else(|| summary.clone())
                .or_else(|| error_kind.as_deref().and_then(|raw| first_line_clipped(raw, 200)))
        } else {
            None
        };
        let rows = steps.query_map([&id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
        let mut previews = Vec::new();
        for row in rows {
            let (seq, raw) = row?;
            if let Ok(step) = serde_json::from_str::<Value>(&raw) {
                let mut preview = super::child_task::review_step_preview(&step);
                preview["id"] = json!(seq);
                previews.push(preview);
            }
        }
        previews.reverse();
        Ok(json!({
            "id": id,
            "purpose": purpose,
            "model": model,
            "status": status,
            "label": role_label,
            "duration_ms": duration,
            "parent_step_id": parent_step_id,
            "parent_step_occurrence": parent_step_occurrence,
            "verdict": verdict,
            "summary": summary,
            "error_detail": error_detail,
            "error_kind": error_kind,
            "steps": previews,
        }))
    })
    .collect()
}

/// 超过该字符阈值（约 2,000 字符 / ~500 Tokens）时自动溢出落盘到本地独立文件
pub const DISK_SPILL_THRESHOLD_CHARS: usize = 2_000;

/// 溢出内容按 SHA-256 内容寻址：同一份大输出（如重复 MCP 证据包）物理上只写一次，
/// 多个 output_id 行共享同一 blob。marker 形态 `[[cas_blob:<hash>]]`，
/// 文件落在 outputs/blobs/<hash>.log；删除归属由 agent_step_logs 行引用计数裁决。
pub(crate) const CAS_BLOB_PREFIX: &str = "[[cas_blob:";
pub(crate) const CAS_BLOB_SUFFIX: &str = "]]";

pub fn get_outputs_dir() -> std::path::PathBuf {
    // 测试/评测可注入隔离目录：blob 落盘与孤儿清扫若指向真实数据目录，
    // 测试会把真实会话的产物当孤儿物理删除（实测全量套件删了 137 个 blob）。
    if let Ok(dir) = std::env::var("FREE_API_OUTPUTS_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return std::path::PathBuf::from(dir);
        }
    }
    dirs_next::data_dir()
        .map(|d| d.join("free-api-chat").join("outputs"))
        .unwrap_or_else(|| std::path::PathBuf::from("./data/outputs"))
}

pub(crate) fn cas_blob_path(outputs_dir: &std::path::Path, hash: &str) -> std::path::PathBuf {
    outputs_dir.join("blobs").join(format!("{}.log", hash))
}

fn is_valid_blob_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 该 blob 是否仍被任何会话的 step_logs 行引用（跨会话共享判定）。
/// 查询失败宁可视为仍被引用，绝不误删共享证据。
pub(crate) fn cas_blob_still_referenced(conn: &rusqlite::Connection, hash: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_step_logs WHERE raw_output = ?1)",
        params![format!("{}{}{}", CAS_BLOB_PREFIX, hash, CAS_BLOB_SUFFIX)],
        |row| row.get::<_, i64>(0),
    )
    .map(|v| v == 1)
    .unwrap_or(true)
}

/// 启动时持有数据库写锁。一次读齐引用，避免每个文件都在未索引的
/// raw_output 列上扫描整张日志表。引用集合只在本次清扫期间有效。
fn referenced_output_blobs(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare(
        "SELECT raw_output FROM agent_step_logs WHERE substr(raw_output, 1, length(?1)) = ?1",
    )?;
    let mut rows = stmt.query([CAS_BLOB_PREFIX])?;
    let mut hashes = std::collections::HashSet::new();
    while let Some(row) = rows.next()? {
        let marker = row.get_ref(0)?.as_str()?;
        if let Some(hash) = marker
            .strip_prefix(CAS_BLOB_PREFIX)
            .and_then(|v| v.strip_suffix(CAS_BLOB_SUFFIX))
            .filter(|hash| is_valid_blob_hash(hash))
        {
            hashes.insert(hash.to_owned());
        }
    }
    Ok(hashes)
}

/// 孤儿 blob 清扫：只有完整读取所有会话的引用后才允许删除 .log 文件。
pub(crate) fn sweep_orphan_output_blobs(
    conn: &rusqlite::Connection,
    outputs_dir: &std::path::Path,
) -> usize {
    let blobs_dir = outputs_dir.join("blobs");
    let Ok(entries) = std::fs::read_dir(&blobs_dir) else {
        return 0;
    };
    let referenced = match referenced_output_blobs(conn) {
        Ok(hashes) => Some(hashes),
        Err(error) => {
            eprintln!("[cleanup] 读取历史输出引用失败，已保留所有输出文件。{error}");
            None
        }
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        // 崩溃残留的未完成临时文件（.<hash>.tmp-<uuid>）：永远不会被引用。
        // 留 10 分钟宽限期，避免删掉正在写入的对端临时文件。
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with('.') && name.contains(".tmp-") {
                let stale = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > std::time::Duration::from_secs(600));
                if stale && std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
                continue;
            }
        }
        if path.extension().and_then(|e| e.to_str()) != Some("log") {
            continue;
        }
        let Some(hash) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(live_hashes) = &referenced else {
            continue;
        };
        if !is_valid_blob_hash(hash) || live_hashes.contains(hash) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 落库到步骤快照的 thinking 上限：reasoning 全文仅作取证留痕，超长截断保护快照体积。
pub(crate) const MAX_TRACE_THINKING_CHARS: usize = 64_000;

pub(crate) fn clip_thinking_for_trace(text: &str) -> String {
    text.chars().take(MAX_TRACE_THINKING_CHARS).collect()
}

pub fn save_step_output_with_meta(
    db: &DbState,
    session_id: &str,
    step_id: usize,
    tool: &str,
    action: &str,
    outcome: &str,
    raw_output: &str,
) -> Result<String, String> {
    save_step_output_in_group(db, session_id, step_id, tool, action, outcome, raw_output, None)
}

pub(crate) fn save_step_output_in_group(
    db: &DbState,
    session_id: &str,
    step_id: usize,
    tool: &str,
    action: &str,
    outcome: &str,
    raw_output: &str,
    group: Option<&crate::agent::work_history::WorkGroup>,
) -> Result<String, String> {
    save_group_observation(db, session_id, step_id, tool, action, outcome, raw_output, group, None)
}

pub(crate) fn save_group_observation(
    db: &DbState, session_id: &str, step_id: usize, tool: &str, action: &str,
    outcome: &str, raw_output: &str, group: Option<&crate::agent::work_history::WorkGroup>,
    async_id: Option<&str>,
) -> Result<String, String> {
    let output_id = match async_id {
        Some(id) => uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, json!([session_id,id]).to_string().as_bytes()).to_string(),
        None => uuid::Uuid::new_v4().to_string(),
    };
    let now = Utc::now().to_rfc3339();

    // blob 落盘必须先于获取 SQLite 锁完成：大文件写盘耗时不可控，
    // 在锁内做文件 IO 会阻塞同一进程的其他数据库读写者。
    let sqlite_content = if raw_output.chars().count() > DISK_SPILL_THRESHOLD_CHARS {
        let outputs_dir = get_outputs_dir();
        let blobs_dir = outputs_dir.join("blobs");
        let hash = crate::agent::context::determinism::sha256_hex(raw_output);
        let blob_file = cas_blob_path(&outputs_dir, &hash);
        // 写一次共享多次：先写临时文件再原子 rename，崩溃不会留下半截 blob
        // 被后续 exists() 短路当成完好证据。
        let persisted = blob_file.exists() || {
            let tmp_file = blobs_dir.join(format!(".{}.tmp-{}", hash, uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&blobs_dir).is_ok()
                && std::fs::write(&tmp_file, raw_output).is_ok()
                && std::fs::rename(&tmp_file, &blob_file).is_ok()
        };
        if persisted {
            format!("{}{}{}", CAS_BLOB_PREFIX, hash, CAS_BLOB_SUFFIX)
        } else {
            raw_output.to_string()
        }
    } else {
        raw_output.to_string()
    };

    let conn = db.0.lock().map_err(|error| error.to_string())?;

    let inserted = conn.execute(
        "INSERT INTO agent_step_logs (output_id, session_id, step_id, raw_output, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(output_id) DO NOTHING",
        params![output_id, session_id, step_id, sqlite_content, now],
    )
    .map_err(|error| error.to_string())?;
    if inserted == 0 { return Ok(output_id); }

    let _ = crate::agent::retrieval::index_step_fts(
        &conn, &output_id, session_id, step_id, tool, action, outcome, raw_output,
    );

    let group = group.filter(|g| g.session_id == session_id);
    let parent_id = group.and_then(|g| match crate::agent::work_history::ensure_group(&conn, g) {
        Ok(id) => Some(id),
        Err(e) => { eprintln!("工作目录未保存，原始输出仍可回查: {e}"); None }
    });
    // 写入三级记忆模型的 Level 0 原始事件节点 (带语义关键词)
    let node = crate::agent::retrieval::MemoryNode {
        // 步骤号会在不同会话/运行中复用；一次观察的身份跟随原始输出。
        id: format!("event-{}", output_id),
        parent_id,
        level: 0,
        kind: "event".to_string(),
        session_id: session_id.to_string(),
        plan_id: group.map(|g| g.plan_id.clone()),
        step_index: if async_id.is_some() { None } else { Some(step_id) },
        content: format!(
            "工具: {} | 动作: {} | 状态: {}\n输出: {}",
            tool,
            action,
            outcome,
            raw_output.chars().take(500).collect::<String>()
        ),
        metadata_json: serde_json::json!({
            "output_id": output_id,
            "tool": tool,
            "action": action,
            "outcome": outcome,
            "work_group": group,
            "async_result_id": async_id,
        })
        .to_string(),
        confidence_score: 100,
        hit_count: 0,
        created_at: now,
    };
    let trigger_keywords = format!("{}, {}, {}", tool, action, outcome);
    let _ = crate::agent::retrieval::insert_memory_node(&conn, &node, &trigger_keywords);

    Ok(output_id)
}

pub(crate) fn step_output_matches_hash(
    db: &DbState,
    session_id: &str,
    output_id: &str,
    expected_hash: &str,
) -> bool {
    get_step_output(db, session_id, output_id)
        .map(|raw| crate::agent::context::determinism::sha256_hex(&raw) == expected_hash)
        .unwrap_or(false)
}

/// 把 step_logs 的 raw_output 还原为原文（支持 cas_blob / spilled_to_disk 溢出标记）；读取失败返回 None。
pub(crate) fn resolve_raw_output(raw: &str) -> Option<String> {
    if let Some(path_str) = raw
        .strip_prefix("[[spilled_to_disk:")
        .and_then(|value| value.strip_suffix("]]"))
    {
        return std::fs::read_to_string(path_str).ok();
    }
    if let Some(hash) = raw
        .strip_prefix(CAS_BLOB_PREFIX)
        .and_then(|value| value.strip_suffix(CAS_BLOB_SUFFIX))
    {
        if !is_valid_blob_hash(hash) {
            return None;
        }
        return std::fs::read_to_string(cas_blob_path(&get_outputs_dir(), hash)).ok();
    }
    Some(raw.to_string())
}

/// 回查范围只覆盖保存的工具回执，不承诺还原上游未返回、截断或采集失败的内容。
pub(crate) const SAVED_OUTPUT_SCOPE_NOTICE: &str = "仅覆盖该 output_id 已保存的工具回执；上游命令过滤、工具截断或采集失败而未保存的内容无法由此恢复。has_more/total_chars 只描述本次选中回执或投影的分页范围，不证明完整覆盖原始日志、对话或任务事实。";

pub fn get_step_output(db: &DbState, session_id: &str, output_id: &str) -> Result<String, String> {
    // 先通过 SQLite 校验 output_id 归属，再读取可能的溢出文件，避免跨 session 工件泄露。
    let raw: Option<String> = {
        let conn = db.0.lock().map_err(|error| error.to_string())?;
        conn.query_row(
            "SELECT raw_output FROM agent_step_logs WHERE output_id=?1 AND session_id=?2",
            params![output_id, session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?
    };

    let raw = raw.ok_or_else(|| "当前 session 中未找到该 output_id".to_string())?;
    if let Some(path_str) = raw
        .strip_prefix("[[spilled_to_disk:")
        .and_then(|value| value.strip_suffix("]]"))
    {
        return std::fs::read_to_string(path_str).map_err(|error| {
            format!(
                "工件原文不可用 (output_id: {}, path: {}): {}",
                output_id, path_str, error
            )
        });
    }
    if let Some(hash) = raw
        .strip_prefix(CAS_BLOB_PREFIX)
        .and_then(|value| value.strip_suffix(CAS_BLOB_SUFFIX))
    {
        if !is_valid_blob_hash(hash) {
            return Err(format!("工件 blob 引用非法 (output_id: {})", output_id));
        }
        let path = cas_blob_path(&get_outputs_dir(), hash);
        return std::fs::read_to_string(&path).map_err(|error| {
            format!(
                "工件 blob 不可用 (output_id: {}, path: {}): {}",
                output_id,
                path.display(),
                error
            )
        });
    }

    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::sync::{Arc, Mutex};

    fn test_db() -> DbState {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE agent_run_traces (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                goal TEXT NOT NULL,
                status TEXT NOT NULL,
                steps_json TEXT NOT NULL,
                completion_json TEXT,
                started_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                completed_at TEXT
            );",
            )
            .unwrap();
        DbState(Arc::new(Mutex::new(connection)))
    }

    #[test]
    fn clip_thinking_for_trace_truncates_at_cap() {
        let short = "先分析根因再动手";
        assert_eq!(clip_thinking_for_trace(short), short);
        let long = "思".repeat(MAX_TRACE_THINKING_CHARS + 500);
        let clipped = clip_thinking_for_trace(&long);
        assert_eq!(clipped.chars().count(), MAX_TRACE_THINKING_CHARS);
        // thinking 字段随步骤 JSON 原样往返（快照→行表→回放）
        let db = test_db();
        db.0.lock()
            .unwrap()
            .execute_batch(
                "CREATE TABLE agent_run_steps (
                    run_id TEXT NOT NULL, seq INTEGER NOT NULL, step_json TEXT NOT NULL,
                    PRIMARY KEY (run_id, seq));",
            )
            .unwrap();
        append_step(
            &db,
            "run-thinking",
            0,
            &json!({"id": 0, "thought": "简述", "thinking": clipped}),
        )
        .unwrap();
        let steps = load_run_steps(&db, "run-a-missing").unwrap_or_default();
        assert!(steps.is_empty());
        let loaded = load_run_steps(&db, "run-thinking").unwrap();
        assert_eq!(
            loaded[0]["thinking"].as_str().unwrap().chars().count(),
            MAX_TRACE_THINKING_CHARS
        );
    }

    fn step_output_test_db() -> DbState {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE agent_step_logs (
                output_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                step_id INTEGER NOT NULL,
                raw_output TEXT NOT NULL,
                created_at TEXT NOT NULL
            );",
            )
            .unwrap();
        DbState(Arc::new(Mutex::new(connection)))
    }

    #[test]
    fn startup_sweep_keeps_exact_shared_references_and_refreshes_on_next_run() {
        let db = step_output_test_db();
        let conn = db.0.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let blobs = root.join("blobs");
        std::fs::create_dir(&blobs).unwrap();
        let shared = "a".repeat(64);
        let upper = "B".repeat(64);
        let orphan = "c".repeat(64);
        for hash in [&shared, &upper, &orphan] {
            std::fs::write(cas_blob_path(root, hash), b"output").unwrap();
        }
        for (id, marker) in [
            ("1", format!("[[cas_blob:{shared}]]")),
            ("2", format!("[[cas_blob:{shared}]]")),
            ("3", format!("[[cas_blob:{upper}]]")),
            ("4", format!("[[cas_blob:{orphan}]] trailing text")),
            ("5", format!("ordinary text [[cas_blob:{orphan}]]")),
        ] {
            conn.execute(
                "INSERT INTO agent_step_logs VALUES (?1, ?1, 1, ?2, 'now')",
                params![id, marker],
            )
            .unwrap();
        }
        let unknown = blobs.join("unrelated.log");
        let pending = blobs.join(format!(".{shared}.tmp-current"));
        std::fs::write(&unknown, b"other").unwrap();
        std::fs::write(&pending, b"pending").unwrap();

        assert_eq!(referenced_output_blobs(&conn).unwrap().len(), 2);
        assert_eq!(sweep_orphan_output_blobs(&conn, root), 1);
        for hash in [&shared, &upper, &orphan] {
            assert_eq!(
                cas_blob_path(root, hash).exists(),
                cas_blob_still_referenced(&conn, hash)
            );
        }
        conn.execute("DELETE FROM agent_step_logs WHERE session_id='1'", [])
            .unwrap();
        assert_eq!(sweep_orphan_output_blobs(&conn, root), 0);
        conn.execute("DELETE FROM agent_step_logs WHERE session_id='2'", [])
            .unwrap();
        assert_eq!(sweep_orphan_output_blobs(&conn, root), 1);
        assert!(!cas_blob_path(root, &shared).exists());
        assert!(cas_blob_path(root, &upper).exists());
        assert!(unknown.exists() && pending.exists());
    }

    #[test]
    fn startup_sweep_never_deletes_from_an_incomplete_reference_scan() {
        let db = step_output_test_db();
        let conn = db.0.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("blobs")).unwrap();
        let hash = "d".repeat(64);
        let output = cas_blob_path(root, &hash);
        std::fs::write(&output, b"keep").unwrap();
        // A decoding error before the live row must discard the partial set.
        conn.execute_batch(
            "INSERT INTO agent_step_logs VALUES ('bad', 's', 1,
              CAST('[[cas_blob:' || x'80' AS TEXT), 'now')",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_step_logs VALUES ('live', 's', 2, ?1, 'now')",
            [format!("[[cas_blob:{hash}]]")],
        )
        .unwrap();
        assert!(referenced_output_blobs(&conn).is_err());
        assert_eq!(sweep_orphan_output_blobs(&conn, root), 0);
        assert_eq!(std::fs::read(&output).unwrap(), b"keep");
        conn.execute("DROP TABLE agent_step_logs", []).unwrap();
        assert_eq!(sweep_orphan_output_blobs(&conn, root), 0);
        assert!(output.exists());
    }

    /// 序列化所有触碰 outputs 目录的用例：env 覆盖是进程全局的，
    /// 并行测试须排队并各自持有独立临时目录，互不扫到对方 blob。
    static OUTPUTS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    pub(super) struct IsolatedOutputs(std::path::PathBuf);
    impl IsolatedOutputs {
        pub(super) fn new() -> (std::sync::MutexGuard<'static, ()>, Self) {
            let guard = OUTPUTS_TEST_LOCK.lock().unwrap();
            let dir = std::env::temp_dir().join(format!(
                "frc_outputs_{}_{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            std::env::set_var("FREE_API_OUTPUTS_DIR", &dir);
            (guard, Self(dir))
        }
    }
    impl Drop for IsolatedOutputs {
        fn drop(&mut self) {
            std::env::remove_var("FREE_API_OUTPUTS_DIR");
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn step_output_matches_hash_covers_inline_spill_and_missing() {
        let (_outputs_guard, _iso_outputs) = IsolatedOutputs::new();
        let db = step_output_test_db();
        let session = "sess-hash";

        let inline_body = "短结果正文".to_string();
        let inline_id = save_step_output_with_meta(
            &db,
            session,
            0,
            "remote-http-mcp",
            "call",
            "succeeded",
            &inline_body,
        )
        .unwrap();
        let inline_hash = crate::agent::context::determinism::sha256_hex(&inline_body);
        assert!(step_output_matches_hash(
            &db,
            session,
            &inline_id,
            &inline_hash
        ));
        assert!(!step_output_matches_hash(
            &db, session, &inline_id, "deadbeef"
        ));
        assert!(!step_output_matches_hash(
            &db,
            session,
            "no-such-id",
            &inline_hash
        ));
        assert!(!step_output_matches_hash(
            &db,
            "other-session",
            &inline_id,
            &inline_hash
        ));

        let spilled_body = "溢出行\n".repeat(DISK_SPILL_THRESHOLD_CHARS);
        let spilled_id = save_step_output_with_meta(
            &db,
            session,
            1,
            "remote-http-mcp",
            "call",
            "succeeded",
            &spilled_body,
        )
        .unwrap();
        let spilled_hash = crate::agent::context::determinism::sha256_hex(&spilled_body);
        let blob_path = {
            let conn = db.0.lock().unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT raw_output FROM agent_step_logs WHERE output_id=?1",
                    params![spilled_id],
                    |r| r.get(0),
                )
                .unwrap();
            let hash = raw
                .strip_prefix(CAS_BLOB_PREFIX)
                .and_then(|v| v.strip_suffix(CAS_BLOB_SUFFIX))
                .expect("超长正文必须落盘为 cas blob");
            assert_eq!(hash, spilled_hash);
            cas_blob_path(&get_outputs_dir(), hash)
        };
        assert!(step_output_matches_hash(
            &db,
            session,
            &spilled_id,
            &spilled_hash
        ));
        std::fs::remove_file(&blob_path).unwrap();
        assert!(!step_output_matches_hash(
            &db,
            session,
            &spilled_id,
            &spilled_hash
        ));
    }

    #[test]
    fn cas_blob_shares_one_file_across_duplicate_outputs() {
        let (_outputs_guard, _iso_outputs) = IsolatedOutputs::new();
        let db = step_output_test_db();
        let session = "sess-cas";
        let body = "重复的大正文\n".repeat(DISK_SPILL_THRESHOLD_CHARS);
        let first_id = save_step_output_with_meta(
            &db, session, 0, "mcp", "call", "succeeded", &body,
        )
        .unwrap();
        let second_id = save_step_output_with_meta(
            &db, session, 1, "mcp", "call", "succeeded", &body,
        )
        .unwrap();
        let hash = crate::agent::context::determinism::sha256_hex(&body);
        let blob = cas_blob_path(&get_outputs_dir(), &hash);
        assert!(blob.exists());
        assert_eq!(get_step_output(&db, session, &first_id).unwrap(), body);
        assert_eq!(get_step_output(&db, session, &second_id).unwrap(), body);

        // 删除一个引用后 blob 仍被另一行引用；全部行删除后才可回收
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "DELETE FROM agent_step_logs WHERE output_id=?1",
                params![first_id],
            )
            .unwrap();
            assert!(cas_blob_still_referenced(&conn, &hash));
            conn.execute(
                "DELETE FROM agent_step_logs WHERE output_id=?1",
                params![second_id],
            )
            .unwrap();
            assert!(!cas_blob_still_referenced(&conn, &hash));
            assert_eq!(sweep_orphan_output_blobs(&conn, &get_outputs_dir()), 1);
        }
        assert!(!blob.exists());
    }

    #[test]
    fn saves_and_loads_steps_in_session_order() {
        let db = test_db();
        upsert_snapshot(
            &db,
            "run-a",
            "session-1",
            "创建成绩单",
            "running",
            &[json!({"id": 0, "description": "创建工作簿"})],
            None,
        )
        .unwrap();
        upsert_snapshot(
            &db,
            "run-a",
            "session-1",
            "创建成绩单",
            "succeeded",
            &[json!({"id": 0, "status": "succeeded"})],
            Some(&json!({"summary": "完成"})),
        )
        .unwrap();
        let traces = list_session_traces(&db, "session-1").unwrap();
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0]["status"], "succeeded");
        assert_eq!(traces[0]["completion"]["summary"], "完成");
    }

    #[test]
    fn compact_history_preserves_legacy_and_reads_only_the_exact_original_step() {
        let db = test_db();
        let body = format!("【计划执行结果报告】{}", "结果".repeat(1024));
        let step = json!({"id":3, "status":"succeeded", "tool":"parallel", "output":body,
            "thinking":"private", "thought":"summary", "output_id":"first"});
        upsert_snapshot(&db, "legacy", "s", "goal", "succeeded", &[step.clone()], None).unwrap();
        assert_eq!(session_traces(&db, "s", true).unwrap()[0]["steps"][0], step);
        db.writer().unwrap().execute_batch(
            "CREATE TABLE agent_run_steps (run_id TEXT, seq INTEGER, step_json TEXT, PRIMARY KEY(run_id,seq));"
        ).unwrap();
        upsert_snapshot(&db, "run", "s", "goal", "succeeded", &[], None).unwrap();
        append_step(&db, "run", 7, &step).unwrap();
        let mut retry = step.clone();
        retry["output_id"] = json!("second");
        retry["tool"] = json!("local_shell");
        retry["view"] = json!({"kind":"terminal","output_tail":"tail"});
        retry["output"] = json!("shell".repeat(1000));
        append_step(&db, "run", 8, &retry).unwrap();
        let mut failed = step.clone();
        failed["status"] = json!("failed");
        append_step(&db, "run", 9, &failed).unwrap();
        for marker in ["child_run_id", "【任务 ID:", "artifact_id"] {
            let mut inline = step.clone();
            inline["output"] = json!(format!("{body}{marker}"));
            compact_desktop_step(&mut inline, 10);
            assert!(inline.get("output").is_some() && inline.get("detail_seq").is_none());
        }
        assert_eq!(session_first_goal(&db, "s").unwrap().as_deref(), Some("goal"));
        assert_eq!(session_first_goal(&db, "other").unwrap(), None);
        let compact = session_traces(&db, "s", true).unwrap();
        let steps = &compact.iter().find(|t| t["id"]=="run").unwrap()["steps"];
        assert_eq!(steps[0]["detail_seq"], 7);
        assert_eq!(steps[0]["thought"], "summary");
        assert!(steps[0].get("output").is_none() && steps[0].get("thinking").is_none());
        assert_eq!(steps[1]["detail_seq"], 8);
        assert_eq!(steps[1]["view"], retry["view"]);
        assert_eq!(steps[2]["output"], body);
        assert_eq!(session_step_output(&db, "s", "run", 7, "first").unwrap(), body);
        assert_eq!(session_step_output(&db, "s", "run", 8, "second").unwrap(), "shell".repeat(1000));
        assert!(session_step_output(&db, "s", "run", 8, "first").is_err());
        assert!(session_step_output(&db, "other", "run", 7, "first").is_err());
        assert!(session_step_output(&db, "s", "legacy", 7, "first").is_err());
        let full = list_session_traces(&db, "s").unwrap();
        assert_eq!(full.iter().find(|t| t["id"]=="run").unwrap()["steps"][0], step);
    }

    #[test]
    fn mobile_trace_metadata_counts_indexed_and_legacy_steps_in_the_owning_session() {
        let db = test_db();
        upsert_snapshot(&db, "legacy", "selected", "旧目标", "succeeded",
            &[json!({"id":1}), json!({"id":2})], Some(&json!({"summary":"旧结果"}))).unwrap();
        upsert_snapshot(&db, "indexed", "selected", "新目标", "running",
            &[json!({"id":100}), json!({"id":101}), json!({"id":102})], None).unwrap();
        upsert_snapshot(&db, "other", "other-session", "其他目标", "running", &[], None).unwrap();
        let before_migration = list_session_trace_metadata(&db, "selected").unwrap();
        assert_eq!(before_migration.iter().find(|item| item["id"] == "legacy").unwrap()["step_count"], 2);
        {
            let conn = db.writer().unwrap();
            conn.execute_batch(
                "ALTER TABLE agent_run_traces ADD COLUMN goal_message_id TEXT;
                 CREATE TABLE agent_run_steps (run_id TEXT, seq INTEGER, step_json TEXT, PRIMARY KEY(run_id,seq));
                 INSERT INTO agent_run_steps VALUES ('indexed',7,'{\"id\":7,\"output\":\"body-does-not-belong-in-the-index\"}');
                 UPDATE agent_run_traces SET goal_message_id='message-1' WHERE id='indexed';"
            ).unwrap();
        }
        let records = list_session_trace_metadata(&db, "selected").unwrap();
        assert_eq!(records.len(), 2);
        let legacy = records.iter().find(|item| item["id"] == "legacy").unwrap();
        assert_eq!(legacy["step_count"], 2);
        assert_eq!(legacy["completion"]["summary"], "旧结果");
        let indexed = records.iter().find(|item| item["id"] == "indexed").unwrap();
        assert_eq!(indexed["step_count"], 1, "incremental rows take precedence over the snapshot");
        assert_eq!(indexed["goal_message_id"], "message-1");
        assert!(indexed.get("steps").is_none() && indexed.get("reviewers").is_none());
        assert!(!indexed.to_string().contains("body-does-not-belong-in-the-index"));
    }

    #[test]
    fn history_projects_review_steps_only_for_the_owning_run_and_session() {
        let db = test_db();
        upsert_snapshot(&db, "parent", "session-1", "目标", "running", &[], None).unwrap();
        let child_step = json!({"id":0,"tool":"parallel","params":{"parallel":[
            {"tool":"read_file","params":{"path":"service.log","start_line":15,"secret":"omit"}}
        ]},"thought":"omit","output":"omit","status":"succeeded"});
        {
            let conn = db.0.lock().unwrap();
            conn.execute_batch(
                "CREATE TABLE agent_child_runs (
                    id TEXT, purpose TEXT, model_id TEXT, status TEXT, duration_ms INTEGER,
                    execution_checkpoint_json TEXT, parent_session_id TEXT, parent_run_id TEXT,
                    kind TEXT, started_at TEXT
                );
                CREATE TABLE agent_run_steps (run_id TEXT, seq INTEGER, step_json TEXT);
                INSERT INTO agent_child_runs VALUES
                    ('review', 'plan_review', 'model', 'running', NULL, NULL, 'session-1', 'parent', 'review', '1'),
                    ('other-session', 'plan_review', 'model', 'running', NULL, NULL, 'session-2', 'parent', 'review', '1'),
                    ('other-run', 'stage_review', 'model', 'running', NULL, NULL, 'session-1', 'other', 'review', '1'),
                    ('task', 'task', 'model', 'running', NULL, NULL, 'session-1', 'parent', 'task', '1');",
            ).unwrap();
            conn.execute("INSERT INTO agent_run_steps VALUES ('review', 0, ?1)", [child_step.to_string()]).unwrap();
        }
        let trace = &list_session_traces(&db, "session-1").unwrap()[0];
        let members = trace["reviewers"].as_array().unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0]["id"], "review");
        let step = &members[0]["steps"][0];
        assert_eq!(step["status"], "succeeded");
        assert_eq!(step["params"]["parallel"][0]["params"]["path"], "service.log");
        assert!(!step.to_string().contains("omit"));
        let live = crate::agent::child_task::relay_review_step("review", &json!({"type":"step_new","step":child_step})).unwrap();
        assert_eq!(live["child_run_id"], "review");
        assert_eq!(&live["event"]["step"], step);
    }

    #[test]
    fn review_step_history_resolves_model_names_main_review_metadata_and_failure_details() {
        let db = test_db();
        upsert_snapshot(&db, "parent", "session-1", "制作视频", "succeeded", &[], None).unwrap();
        {
            let conn = db.0.lock().unwrap();
            conn.execute_batch(
                "CREATE TABLE models (id TEXT PRIMARY KEY, name TEXT, display_name TEXT);
                CREATE TABLE agent_child_runs (
                    id TEXT PRIMARY KEY, purpose TEXT, model_id TEXT, status TEXT, duration_ms INTEGER,
                    error_kind TEXT, result_json TEXT, execution_checkpoint_json TEXT,
                    parent_session_id TEXT, parent_run_id TEXT, kind TEXT, started_at TEXT
                );
                CREATE TABLE agent_run_steps (run_id TEXT, seq INTEGER, step_json TEXT);
                INSERT INTO models VALUES
                    ('m-uuid-1', 'nex-n2.6-raw', 'nex-n2.6'),
                    ('m-uuid-2', 'fallback-name', '');",
            )
            .unwrap();
            let failed_cp = json!({
                "state": {
                    "main_review": {
                        "role": "reviewer",
                        "role_label": "基础审查员",
                        "parent_step_id": 30,
                        "parent_step_occurrence": 1
                    }
                }
            })
            .to_string();
            let rejected_cp = json!({
                "state": {
                    "main_review": {
                        "role": "reviewer",
                        "role_label": "安全审查员",
                        "parent_step_id": 31
                    }
                }
            })
            .to_string();
            let passed_cp = json!({
                "state": {
                    "main_review": {
                        "role": "reviewer",
                        "role_label": "基础审查员",
                        "parent_step_id": 32
                    }
                }
            })
            .to_string();
            conn.execute(
                "INSERT INTO agent_child_runs VALUES
                    ('rev-1', 'final_review', 'm-uuid-1', 'failed', 8653,
                     '模型指令恢复已用完 2 次尝试；未取得可执行指令（空响应或仅思考过程）\n更多堆栈',
                     NULL, ?1, 'session-1', 'parent', 'review', '2026-11-13T09:06:09Z'),
                    ('rev-2', 'final_review', 'm-uuid-2', 'succeeded', 12000,
                     NULL, ?2, ?3, 'session-1', 'parent', 'review', '2026-11-13T09:06:20Z'),
                    ('rev-3', 'final_review', 'm-missing', 'succeeded', 34950,
                     NULL, ?4, ?5, 'session-1', 'parent', 'review', '2026-11-13T09:06:26Z');",
                params![
                    failed_cp,
                    json!({
                        "verdict": "rejected",
                        "summary": "发现阻塞项",
                        "blocking_issues": [{ "file": "reel.mp4", "issue": "抽帧画面全黑", "requirement": "完整短片" }]
                    })
                    .to_string(),
                    rejected_cp,
                    json!({ "verdict": "passed", "summary": "全部核验通过" }).to_string(),
                    passed_cp,
                ],
            )
            .unwrap();
        }
        let trace = &list_session_traces(&db, "session-1").unwrap()[0];
        let members = trace["reviewers"].as_array().unwrap();
        assert_eq!(members.len(), 3);

        assert_eq!(members[0]["id"], "rev-1");
        assert_eq!(members[0]["model"], "nex-n2.6");
        assert_eq!(members[0]["label"], "基础审查员");
        assert_eq!(members[0]["parent_step_id"], 30);
        assert_eq!(members[0]["parent_step_occurrence"], 1);
        assert_eq!(
            members[0]["error_detail"],
            "模型指令恢复已用完 2 次尝试；未取得可执行指令（空响应或仅思考过程）"
        );

        assert_eq!(members[1]["id"], "rev-2");
        assert_eq!(members[1]["model"], "fallback-name");
        assert_eq!(members[1]["label"], "安全审查员");
        assert_eq!(members[1]["parent_step_id"], 31);
        assert_eq!(members[1]["verdict"], "rejected");
        assert_eq!(members[1]["error_detail"], "抽帧画面全黑");

        assert_eq!(members[2]["id"], "rev-3");
        assert_eq!(members[2]["model"], "m-missing");
        assert_eq!(members[2]["label"], "基础审查员");
        assert_eq!(members[2]["parent_step_id"], 32);
        assert_eq!(members[2]["verdict"], "passed");
        assert!(members[2]["error_detail"].is_null());
    }
}
