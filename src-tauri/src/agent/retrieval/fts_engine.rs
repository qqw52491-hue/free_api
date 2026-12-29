use crate::agent::retrieval::types::SearchHit;
use rusqlite::{params, Connection};

/// 写入或更新单步执行日志的 FTS5 索引
pub fn index_step_fts(
    conn: &Connection,
    output_id: &str,
    session_id: &str,
    step_id: usize,
    tool: &str,
    action: &str,
    outcome: &str,
    content: &str,
) -> Result<(), String> {
    let content_capped: String = content.chars().take(4_000).collect();

    conn.execute(
        "INSERT INTO agent_step_logs_fts (output_id, session_id, step_id, tool, action, outcome, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            output_id,
            session_id,
            step_id as i64,
            tool,
            action,
            outcome,
            content_capped
        ],
    )
    .map_err(|e| format!("FTS5 index insert error: {}", e))?;

    Ok(())
}

/// 确保 FTS 表使用 trigram 分词器。
pub fn ensure_trigram_fts(conn: &Connection) -> Result<usize, String> {
    let existing_sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='agent_step_logs_fts'",
            [],
            |row| row.get(0),
        )
        .ok();

    let needs_rebuild = match existing_sql {
        Some(sql_text) => !sql_text.to_lowercase().contains("trigram"),
        None => false,
    };
    if !needs_rebuild {
        return Ok(0);
    }

    println!("📦 [FTS5 Migration] 检测到旧 unicode61 分词表，重建为 trigram 并回填历史索引...");
    conn.execute_batch(
        "DROP TABLE IF EXISTS agent_step_logs_fts;
         CREATE VIRTUAL TABLE agent_step_logs_fts USING fts5(
            output_id UNINDEXED,
            session_id UNINDEXED,
            step_id UNINDEXED,
            tool,
            action,
            outcome,
            content,
            tokenize='trigram'
         );",
    )
    .map_err(|e| format!("FTS5 trigram 重建失败: {}", e))?;

    rebuild_fts_from_step_logs(conn)
}

/// 从 agent_step_logs 主表回填 FTS 索引。
fn rebuild_fts_from_step_logs(conn: &Connection) -> Result<usize, String> {
    let mut stmt = conn
        .prepare("SELECT output_id, session_id, step_id, raw_output FROM agent_step_logs")
        .map_err(|e| format!("读取 agent_step_logs 失败: {}", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut indexed = 0usize;
    for row in rows {
        let (output_id, session_id, step_id, raw) = row.map_err(|e| e.to_string())?;
        let content = match raw
            .strip_prefix("[[spilled_to_disk:")
            .and_then(|s| s.strip_suffix("]]"))
        {
            Some(path) => match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(_) => continue,
            },
            None => raw,
        };
        let _ = index_step_fts(
            conn,
            &output_id,
            &session_id,
            step_id as usize,
            "",
            "",
            "",
            &content,
        );
        indexed += 1;
    }

    println!(
        "✅ [FTS5 Migration] trigram 索引回填完成，共 {} 行",
        indexed
    );
    Ok(indexed)
}

/// 长查询与短词回退先按同一口径过滤，再截取当前页。
pub fn search_history(
    conn: &Connection,
    session_id: &str,
    query: &str,
    outcome_filter: Option<&str>,
    since_step: Option<usize>,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let short = query.chars().count() < 3;
    let (pattern, projection, predicate, order) = if short {
        let literal = query
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_");
        (
            format!("%{literal}%"),
            "content",
            "(content LIKE ?1 ESCAPE '!' OR action LIKE ?1 ESCAPE '!' OR tool LIKE ?1 ESCAPE '!')",
            "step_id DESC",
        )
    } else {
        (
            format!("\"{}\"", query.replace('"', "\"\"")),
            "snippet(agent_step_logs_fts, 6, '<b>', '</b>', '...', 25)",
            "agent_step_logs_fts MATCH ?1",
            "rank ASC",
        )
    };
    // 搜索回执含原查询词，不能让它们占据命中名额。仍可按 output_id 读取原文。
    let sql = format!(
        "SELECT output_id, step_id, tool, action, outcome, {projection}
         FROM agent_step_logs_fts
         WHERE {predicate}
           AND ((?2 <> '' AND session_id = ?2) OR (?2 = '' AND session_id NOT LIKE 'agent-evaluation-%'))
           AND lower(coalesce(tool,'')) <> 'search'
           AND NOT (lower(coalesce(tool,'')) = 'task_store' AND lower(coalesce(action,'')) IN ('history','sessions'))
           AND (?3 IS NULL OR outcome = ?3 COLLATE NOCASE)
           AND (?4 IS NULL OR step_id >= ?4)
         ORDER BY {order} LIMIT ?5"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(
            params![
                pattern,
                session_id,
                super::execution_outcome(outcome_filter),
                since_step,
                limit
            ],
            |row| {
                let content: String = row.get(5)?;
                Ok(SearchHit {
                    kind: "history".to_string(),
                    id_or_path: row.get(0)?,
                    parent_id: None,
                    level: Some(0),
                    step_id: Some(row.get(1)?),
                    tool: Some(row.get(2)?),
                    action: Some(row.get(3)?),
                    outcome: Some(row.get(4)?),
                    snippet: if short {
                        short_excerpt(&content, query)
                    } else {
                        content
                    },
                    evidence: Vec::new(),
                })
            },
        )
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn short_excerpt(content: &str, query: &str) -> String {
    let chars: Vec<char> = content.chars().collect();
    let needle: Vec<char> = query.chars().collect();
    if let Some(pos) = chars
        .windows(needle.len())
        .position(|w| w == needle.as_slice())
    {
        let start = pos.saturating_sub(15);
        let end = (pos + needle.len() + 25).min(chars.len());
        format!("...{}...", chars[start..end].iter().collect::<String>())
    } else {
        chars.iter().take(60).collect()
    }
}
