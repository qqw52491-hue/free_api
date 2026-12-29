//! 评审证据采集：tmp 产物清单、步骤轨迹摘要与 Office 预览提取。

use super::*;
use chrono::Utc;
use crate::agent::context::SandwichContext;
use crate::agent::router::{AgentRouter, ModelRoutingConfig, roles};
use crate::agent::task_context::ParentRequestPrefix;
use crate::agent::tools::role_manager::resolve_enabled_card;
use crate::db::DbState;
use crate::llm::{self, ModelConfig};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;


/// 阶段审查辅助清单；不决定终态的产物异常检查或免审条件。
/// 终态使用 task_review_snapshot，从任务范围和明确交付路径获取对象。
pub(crate) fn collect_session_tmp_manifest(
    session_id: &str,
    run_started_at: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    let tmp_dir = crate::agent::path_guard::get_session_tmp_dir(session_id);
    if !tmp_dir.is_dir() {
        return None;
    }
    let since_sys = std::time::UNIX_EPOCH
        + std::time::Duration::from_millis(run_started_at.timestamp_millis().max(0) as u64);
    let mut files = Vec::new();
    GitBaseline::scan_modified_files(&tmp_dir, 0, since_sys, &mut files);
    if files.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    for path in &files {
        let rel = path
            .strip_prefix(&tmp_dir)
            .map(|r| r.to_string_lossy().to_string())
            .unwrap_or_else(|_| path.to_string_lossy().to_string());
        if is_noise_path(&rel) {
            continue;
        }
        let size_str = path
            .metadata()
            .map(|m| {
                if m.len() >= 1024 {
                    format!("{} KB", m.len() / 1024)
                } else {
                    format!("{} B", m.len())
                }
            })
            .unwrap_or_else(|_| "未知".to_string());
        lines.push(format!("- tmp/{} ({})", rel, size_str));
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "\n\n【会话 tmp 产物清单（本轮新增 {} 个；仅列名与大小，内容经取证工具核查——read_file tmp/<路径> 或 python）】\n{}",
        lines.len(),
        lines.join("\n")
    ))
}

/// mechanical_only 直通前的产物机械嗅探：零 LLM 的确定性物理检查。
/// 只管无争议的物理异常——0 字节文件、二进制扩展名魔数不符、文本扩展名
/// 含 NUL（UTF-16/32 BOM 豁免）；空表头/缺列/数值口径这类语义判断不归
/// 机械层管（硬编码必误伤——复杂 Excel 首行留白合法），留给审查者用
/// 取证工具裁量。发现异常也不直接判死：伪格式可能被任务授权（fakefmt
/// 实测即如此），升级为 LLM 审查并把异常注入材料供其裁决。
pub(crate) fn sniff_task_file_anomalies(files: &[std::path::PathBuf]) -> Vec<String> {
    use std::io::Read;
    let mut anomalies = Vec::new();
    for path in files {
        let rel = path.to_string_lossy().to_string();
        let Ok(meta) = path.metadata() else { continue };
        if !meta.is_file() { continue; }
        if meta.len() == 0 {
            anomalies.push(format!("{}：0 字节空文件（是否符合任务用途交审查判断）", rel));
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext.is_empty() {
            continue;
        }
        let mut buf = [0u8; 4096];
        let n = std::fs::File::open(&path)
            .and_then(|mut f| f.read(&mut buf))
            .unwrap_or(0);
        let head = &buf[..n];
        let violation: Option<&str> = match ext.as_str() {
            "xlsx" | "docx" | "pptx" | "zip" | "jar" | "ods" | "odt" => {
                let ok = head.starts_with(b"PK\x03\x04")
                    || head.starts_with(b"PK\x05\x06")
                    || head.starts_with(b"PK\x07\x08");
                (!ok).then_some("应为 ZIP 容器魔数 PK\\x03\\x04")
            }
            "pdf" => (!head.starts_with(b"%PDF")).then_some("应为 %PDF 魔数"),
            "png" => (!head.starts_with(b"\x89PNG\r\n\x1a\n")).then_some("应为 PNG 魔数"),
            "jpg" | "jpeg" => (!head.starts_with(b"\xff\xd8\xff")).then_some("应为 JPEG 魔数"),
            "gif" => (!head.starts_with(b"GIF8")).then_some("应为 GIF8 魔数"),
            "gz" => (!head.starts_with(b"\x1f\x8b")).then_some("应为 GZIP 魔数"),
            "webp" => (!(head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP"))
                .then_some("应为 RIFF/WEBP 魔数"),
            "mp4" | "m4v" => (!(head.len() >= 8 && &head[4..8] == b"ftyp"))
                .then_some("应为 ISO-BMFF ftyp 盒"),
            // 文本类扩展名的反向检查：首 4KB 含 NUL → 二进制冒充文本；
            // UTF-16/32 BOM 豁免（ASCII 字符编码后也含 0x00）
            "csv" | "md" | "txt" | "json" | "xml" | "html" | "htm" | "log" | "ini" | "yaml"
            | "yml" | "toml" | "rs" | "py" | "js" | "ts" | "tsx" | "css" | "svg" | "sql" | "sh" => {
                let has_bom = head.starts_with(b"\xff\xfe")
                    || head.starts_with(b"\xfe\xff")
                    || head.starts_with(b"\xef\xbb\xbf")
                    || head.starts_with(b"\xff\xfe\x00\x00")
                    || head.starts_with(b"\x00\x00\xfe\xff");
                (!has_bom && head.contains(&0u8)).then_some("文本扩展名但内容含 NUL（二进制冒充）")
            }
            _ => None,
        };
        if let Some(expect) = violation {
            anomalies.push(format!("{}：扩展名 .{} 与内容魔数不符（{}）", rel, ext, expect));
        }
    }
    anomalies
}

/// 流程审计用的最近记录：包含历史审批/交付状态，供分流复核等场景追溯。
pub(crate) fn collect_step_trace_digest(db: &DbState, session_id: &str) -> Option<String> {
    collect_trace_digest(db, session_id, false, None, None, None).map(|evidence| evidence.full)
}

/// 终审沿用现有任务起点（续跑不变，新任务重建），只索引本任务工具回执。
/// 历史证据仍可明确按 output_id 读取，但不默认混入当前验收清单。
#[cfg(test)]
pub(crate) fn collect_execution_evidence_digest(
    db: &DbState,
    session_id: &str,
    task_started_at: chrono::DateTime<Utc>,
) -> Option<String> {
    let evidence = collect_execution_review_evidence(db, session_id, task_started_at, None, None);
    (!evidence.full.is_empty()).then_some(evidence.full)
}

#[derive(Default)]
pub(crate) struct ExecutionReviewEvidence {
    pub(crate) full: String,
    pub(crate) compact: Option<String>,
    pub(crate) recent_refs: Vec<String>,
}

impl ExecutionReviewEvidence {
    pub(crate) fn append(&mut self, text: &str) {
        self.full.push_str(text);
        if let Some(compact) = self.compact.as_mut() {
            compact.push_str(text);
        }
    }
}

pub(crate) fn collect_execution_review_evidence(
    db: &DbState,
    session_id: &str,
    task_started_at: chrono::DateTime<Utc>,
    delivery_text: Option<&str>,
    inherited: Option<&ParentRequestPrefix>,
) -> ExecutionReviewEvidence {
    let mut evidence = collect_trace_digest(db, session_id, true, Some(task_started_at), delivery_text, inherited)
        .unwrap_or_default();
    match crate::agent::evidence_store::review_digest(db, session_id, task_started_at) {
        Ok(Some(index)) => evidence.append(&index),
        Ok(None) => {},
        Err(error) => evidence.append(&format!("\n\n【可选证据索引读取失败】{error}；不能据此判断此前未取证，可按明确引用回查。")),
    }
    evidence
}

/// 仅开放读取/比较，不允许 Reviewer 登记自述；来源沿用实际 output_id 的任务边界。
pub(crate) fn read_registered_evidence(
    db: &DbState,
    session_id: &str,
    action: &str,
    request: &serde_json::Value,
    workspace: &Path,
    task_started_at: chrono::DateTime<Utc>,
) -> Result<String, String> {
    if !matches!(action, "evidence_find" | "evidence_inspect" | "evidence_compare") {
        return Err("终审证据工具仅支持查找、读取与对比".into());
    }
    let mut result = crate::agent::evidence_store::dispatch(db, session_id, action, request, Some(workspace))?;
    let mark = |record: &mut serde_json::Value| {
        if let Some(source) = record.get_mut("output_source").filter(|value| !value.is_null()) {
            *source = crate::agent::run_trace::source_for_task(source.clone(), task_started_at);
        }
    };
    if let Some(record) = result.get_mut("evidence") { mark(record); }
    if let Some(candidates) = result.get_mut("candidates").and_then(serde_json::Value::as_array_mut) {
        for record in candidates { mark(record); }
    }
    serde_json::to_string(&result).map_err(|e| e.to_string())
}

pub(crate) struct ExecutionReceipts {
    pub fingerprint: String,
    pub outputs: std::collections::BTreeSet<String>,
}

/// Cache identity covers all execution receipts, independently of display windows.
/// Process receipts are excluded so preparing/finishing does not invalidate itself.
pub(crate) fn execution_receipts(db: &DbState, session: &str, since: chrono::DateTime<Utc>) -> Result<ExecutionReceipts,String> {
    let conn=db.reader()?;
    let mut stmt=conn.prepare("SELECT l.output_id,l.created_at,f.tool,f.outcome FROM agent_step_logs l LEFT JOIN agent_step_logs_fts f ON f.output_id=l.output_id AND f.session_id=l.session_id
        WHERE l.session_id=?1 AND julianday(l.created_at)>=julianday(?2)
        AND lower(trim(COALESCE(f.tool,'unknown'))) NOT IN ('','core','finish','prepare_finish','submit_plan','fail_task','ask_human','wait_jobs','resume_child')
        AND lower(COALESCE(f.outcome,''))!='finish_challenged' ORDER BY l.output_id").map_err(|e|e.to_string())?;
    let rows=stmt.query_map(rusqlite::params![session,since.to_rfc3339()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?))).map_err(|e|e.to_string())?;
    let mut hash=Sha256::new();
    let mut outputs = std::collections::BTreeSet::new();
    for row in rows {
        let row=row.map_err(|e|e.to_string())?;
        let at=chrono::DateTime::parse_from_rfc3339(&row.1).map_err(|e|e.to_string())?;
        if at>=since {
            hash.update(serde_json::to_vec(&row).map_err(|e|e.to_string())?);
            outputs.insert(row.0);
        }
    }
    Ok(ExecutionReceipts { fingerprint: format!("{:x}", hash.finalize()), outputs })
}

/// 长任务的早期 shell / pipeline 回执补充索引：最近 15 条之外，保留一小段较早的
/// 可回查执行记录。这里只搬运宿主持久化来源，不通过命令名/输出关键词宣称
/// 它是验证、更不推断旧结果适用于当前产物；适用性由终审核对。
/// 元数据查询不解压原始日志，也不重新运行昂贵的验证命令。
fn collect_early_shell_receipt_index(
    db: &DbState,
    session_id: &str,
    task_started_at: chrono::DateTime<Utc>,
    already_shown: &std::collections::HashSet<String>,
) -> Option<String> {
    let candidates = {
        let conn = db.reader().ok()?;
        let mut stmt = conn.prepare(
            "SELECT l.step_id,l.output_id,l.created_at,f.tool,f.outcome \
             FROM agent_step_logs l JOIN agent_step_logs_fts f \
             ON f.output_id=l.output_id AND f.session_id=l.session_id \
             WHERE l.session_id=?1 AND julianday(l.created_at)>=julianday(?2) \
             AND lower(trim(f.tool)) IN ('local_shell','shell_exec','pipeline') \
             ORDER BY julianday(l.created_at) ASC,l.rowid ASC LIMIT 80"
        ).ok()?;
        let records = stmt.query_map(
            rusqlite::params![session_id, task_started_at.to_rfc3339()],
            |r| Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            )),
        ).ok()?;
        records.collect::<Result<Vec<_>, _>>().ok()?
    };
    let mut previous = candidates.into_iter().filter(|(_, id, at, _, _)| {
        !already_shown.contains(id)
            && chrono::DateTime::parse_from_rfc3339(at)
                .is_ok_and(|timestamp| timestamp >= task_started_at)
    });
    let mut lines = Vec::new();
    for (step, id, at, tool, status) in previous.by_ref().take(6) {
        lines.push(format!(
            "- step {step} | {at} | tool={tool} | status={status} | output_id={id}"
        ));
    }
    if lines.is_empty() {
        return None;
    }
    let may_have_more = previous.next().is_some();
    Some(format!(
        "\n\n【长任务早期 shell 回执补充索引（展示 {} 条，has_more={}；非验证通过证明）】\n         这些是当前任务较早的 shell / pipeline 执行回执，不代表测试成功、覆盖了本次产物或结果仍然有效；需要时按 output_id 回查原文和执行状态，再根据产物版本、环境变化与验证范围裁决是否补验。不能因为终审开始就机械重跑高成本验证。\n{}",
        lines.len(), may_have_more, lines.join("\n")
    ))
}

fn collect_trace_digest(
    db: &DbState,
    session_id: &str,
    execution_only: bool,
    since: Option<chrono::DateTime<Utc>>,
    delivery_text: Option<&str>,
    inherited: Option<&ParentRequestPrefix>,
) -> Option<ExecutionReviewEvidence> {
    // 分类依据是宿主保存的 tool/outcome，不根据输出正文里的词语猜测。
    // 先排除流程回执再取窗口，连续 finish 不会挤走取证/验证回执。
    let mut items = {
        let conn = db.reader().ok()?;
        let mut stmt = conn.prepare(
            "SELECT l.step_id,l.output_id,l.created_at,l.raw_output,f.tool,f.outcome \
             FROM agent_step_logs l LEFT JOIN agent_step_logs_fts f \
             ON f.output_id=l.output_id AND f.session_id=l.session_id \
             WHERE l.session_id=?1 AND (?3 IS NULL OR julianday(l.created_at)>=julianday(?3)) AND (?2=0 OR ( \
               lower(trim(COALESCE(f.tool,''))) NOT IN \
                 ('','core','finish','prepare_finish','submit_plan','fail_task','ask_human','wait_jobs','resume_child') \
               AND lower(COALESCE(f.outcome,''))!='finish_challenged')) \
             ORDER BY julianday(l.created_at) DESC,l.rowid DESC"
        ).ok()?;
        let rows = stmt
            .query_map(rusqlite::params![session_id, execution_only, since.map(|at| at.to_rfc3339())], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })
            .ok()?;
        // SQLite 的日期运算只有毫秒精度；边界再按原时间戳核对，避免相邻任务混入。
        rows.filter(|row| match (since, row) {
            (Some(start), Ok((_, _, at, _, _, _))) => chrono::DateTime::parse_from_rfc3339(at)
                .is_ok_and(|at| at >= start),
            _ => true,
        }).take(16).collect::<Result<Vec<_>, _>>().ok()?
    }; // 读取正文/溢出文件前释放数据库连接。
    let has_more = items.len() > 15;
    items.truncate(15);
    let shown_ids: std::collections::HashSet<String> =
        items.iter().map(|(_, output_id, _, _, _, _)| output_id.clone()).collect();
    let older_receipts = if execution_only && has_more {
        since.and_then(|date| collect_early_shell_receipt_index(db, session_id, date, &shown_ids))
    } else {
        None
    };
    let (recent_refs, priority_ids) = if execution_only {
        // Match exact IDs only within the host's current-task receipt window.
        let cited_ids: std::collections::HashSet<&str> = delivery_text.unwrap_or_default()
            .split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
            .collect();
        let mut candidates: Vec<_> = items.iter().filter(|(_, id, _, _, tool, _)| {
            cited_ids.contains(id.as_str())
                || !matches!(tool.as_deref(), Some("async_result" | "child_reviewer" | "artifact_manager"))
        }).collect();
        candidates.sort_by_key(|(_, id, _, _, tool, _)| {
            if cited_ids.contains(id.as_str()) {
                0
            } else if matches!(tool.as_deref(), Some("local_shell" | "shell_exec" | "pipeline" | "python")) {
                1
            } else {
                2
            }
        });
        candidates.into_iter().take(3).map(|(step, id, at, _, tool, status)| {
            (format!("- step {step} | {at} | tool={} | status={} | output_id={id}",
                tool.as_deref().unwrap_or("unknown"), status.as_deref().unwrap_or("unknown")), id.clone())
        }).unzip::<_, _, Vec<_>, Vec<_>>()
    } else {
        (Vec::new(), Vec::new())
    };
    items.reverse();
    let mut lines = Vec::new();
    let mut compact_lines = inherited.map(|_| Vec::new());
    for (step_id, output_id, at, raw, tool, outcome) in items {
        let original = crate::agent::run_trace::resolve_raw_output(&raw);
        let snippet = original.as_deref()
            .map(|text| match tool.as_deref() {
                Some("local_shell" | "shell_exec") => shell_receipt_snippet(text),
                Some("pipeline") => pipeline_receipt_snippet(text, &output_id),
                _ => step_trace_snippet(text),
            })
            .unwrap_or_else(|| {
                "正文暂不可读取，请按 output_id 核查存储；不能据此判断该操作未执行".into()
            });
        let identity = format!(
            "- step {step_id} | {at} | tool={} | status={} | output_id={output_id}",
            tool.as_deref().unwrap_or("unknown"),
            outcome.as_deref().unwrap_or("unknown")
        );
        let full = format!("{identity}: {snippet}");
        if let Some(compact) = compact_lines.as_mut() {
            let reference = "见前缀回执原文";
            let covered = snippet.len() > reference.len()
                && inherited.zip(original.as_deref())
                    .is_some_and(|(prefix, raw)| prefix.contains_receipt(&output_id, raw));
            let rank = priority_ids.iter().position(|id| id == &output_id).unwrap_or(priority_ids.len());
            compact.push((rank, if covered { format!("{identity}: {reference}") } else { full.clone() }));
        }
        lines.push(full);
    }
    if execution_only {
        let render = |lines: &[String]| format!(
            "\n\n【工具回执证据索引（{} 条，has_more={}）】\n当前任务起点：{}。仅列起点之后可归类的工具回执；同任务续跑沿用原起点。历史参考不自动并入清单，明确引用的本会话旧 output_id 仍可读取或搜索并标明来源。索引缺项不代表此前未取证，失败回执也不代表命令已执行。\n{}",
            lines.len(), has_more, since.map(|at| at.to_rfc3339()).unwrap_or_default(),
            if lines.is_empty() { "尚无可索引的工具回执".into() } else { lines.join("\n") }
        ) + older_receipts.as_deref().unwrap_or_default();
        Some(ExecutionReviewEvidence {
            full: render(&lines),
            compact: compact_lines.map(|mut ranked| {
                ranked.sort_by_key(|(rank, _)| *rank);
                let ordered: Vec<_> = ranked.into_iter().map(|(_, line)| line).collect();
                render(&ordered)
            }),
            recent_refs,
        })
    } else if lines.is_empty() {
        None
    } else {
        Some(ExecutionReviewEvidence {
            full: format!("\n\n【流程审计记录（{} 条，has_more={}；包括历史审批/交付回执，不是本次验收结论）】\n{}", lines.len(), has_more, lines.join("\n")),
            recent_refs,
            compact: None,
        })
    }
}

/// The desktop and auxiliary reviewers share the same host-bound evidence scope.
/// An explicit run selects a registered member's session. It never changes the
/// task's time boundary, nor is it interpreted as an arbitrary session ID.
pub(crate) fn review_evidence_tool(
    db: &DbState,
    parent: Option<&str>,
    parent_session: &str,
    workspace: &Path,
    name: &str,
    request: &serde_json::Value,
    since: chrono::DateTime<Utc>,
) -> Result<String, String> {
    let member_session;
    let session = if let Some(value) = request.get("run_id") {
        let run = value.as_str().filter(|s| !s.trim().is_empty())
            .ok_or("run_id 必须是非空字符串，未读取回执。")?;
        let root = parent.ok_or("当前审查未绑定父执行，无法核对指定 run_id 的归属。")?;
        member_session = review_run_session(db, root, run)?;
        member_session.as_str()
    } else {
        parent_session
    };
    match name {
        "read_step_output" | "get_step_output" => read_review_step_output(db, session, request, since),
        "search_step_output" => search_review_step_output(db, session, request, since),
        _ => read_registered_evidence(db, session, name, request, workspace, since),
    }
}

/// 审查者读取本会话的持久化工具原文，沿用 output_id 的会话归属校验。
pub(crate) fn read_review_step_output(
    db: &DbState,
    session_id: &str,
    request: &serde_json::Value,
    task_started_at: chrono::DateTime<Utc>,
) -> Result<String, String> {
    let output_id = request
        .get("output_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or("read_step_output.output_id 缺失或不是非空字符串")?;
    let output_id = crate::agent::context::receipt_refs::clean_id(output_id).unwrap_or(output_id);
    let number = |key: &str, default: usize| -> Result<usize, String> {
        match request.get(key) {
            None => Ok(default),
            Some(v) => v
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| format!("read_step_output.{key} 必须为非负整数")),
        }
    };
    let offset = number("offset", 0)?;
    let limit = number("limit", 4000)?;
    if !(1..=16000).contains(&limit) {
        return Err("read_step_output.limit 必须在 1..16000 之间（按字符）".into());
    }
    let raw = crate::agent::run_trace::get_step_output(db, session_id, output_id)?;
    let branch = crate::agent::plan_tree::output::select_branch(&raw, request)?;
    let selection = branch.as_ref().map(|branch| branch.selection.clone());
    let raw = branch.map(|branch| branch.text).unwrap_or(raw);
    let total_chars = raw.chars().count();
    let content: String = raw.chars().skip(offset).take(limit).collect();
    let end_offset = offset.saturating_add(content.chars().count());
    let mut result = json!({"output_id":output_id,"offset":offset,"next_offset":end_offset,
        "total_chars":total_chars,"has_more":end_offset<total_chars,"content":content});
    result["read_scope"] = json!({"kind":"single_output", "output_id":output_id,
        "notice":"本次只读取此 output_id；步骤描述中提到的其他回执未因此读取。has_more=true 时尚有后续原文。"});
    result["source"] = review_output_source(db, session_id, output_id, task_started_at)?;
    result["scope_notice"] = json!(crate::agent::run_trace::SAVED_OUTPUT_SCOPE_NOTICE);
    if let Some(selection) = selection { result["selection"] = selection; }
    Ok(result.to_string())
}

/// 读取与搜索均只允许当前会话的 output_id。历史引用可用，但不冒充当前任务执行。
fn review_output_source(
    db: &DbState,
    session_id: &str,
    output_id: &str,
    task_started_at: chrono::DateTime<Utc>,
) -> Result<serde_json::Value, String> {
    let source = crate::agent::run_trace::saved_output_source(db, session_id, output_id)?;
    Ok(crate::agent::run_trace::source_for_task(source, task_started_at))
}

/// 复用 task_store 的大小写不敏感字面量搜索及其上下文/命中上限，不新增搜索门禁。
pub(crate) fn search_review_step_output(
    db: &DbState,
    session_id: &str,
    request: &serde_json::Value,
    task_started_at: chrono::DateTime<Utc>,
) -> Result<String, String> {
    for field in ["context_lines", "max_matches"] {
        if request.get(field).is_some_and(|value| value.as_u64().is_none()) {
            return Err(format!("search_step_output.{field} 必须为非负整数"));
        }
    }
    let result = crate::agent::task_store::dispatch(db, session_id, "search_step_output", request);
    if !result.success { return Err(result.stderr); }
    let mut value: serde_json::Value = serde_json::from_str(&result.stdout).map_err(|e| e.to_string())?;
    value["has_more"] = json!(value["total_matches"].as_u64().unwrap_or(0) > value["returned_matches"].as_u64().unwrap_or(0));
    value["search_complete"] = json!(true);
    value["search_scope"] = json!(if value.get("selection").is_some() { "selected_branch" } else if value["projected"] == true { "model_projection" } else { "persisted_output" });
    value["source"] = crate::agent::run_trace::source_for_task(value["source"].take(), task_started_at);
    value["scope_notice"] = json!(crate::agent::run_trace::SAVED_OUTPUT_SCOPE_NOTICE);
    Ok(value.to_string())
}

/// shell 多行脚本的前两行通常只有启动命令；保留有界的命令开头与输出首尾。
/// 这里只投影真实回执，不按 PASS 等正文关键词推断业务验证通过。
fn shell_receipt_snippet(raw: &str) -> String {
    let raw = raw.split("<!-- 结构化元数据:").next().unwrap_or(raw);
    let (command, output) = raw.split_once("--- STDOUT ---")
        .or_else(|| raw.split_once("--- STDERR ---"))
        .unwrap_or((raw, ""));
    let excerpt = |text: &str, limit: usize| {
        let text = text.trim();
        if text.chars().count() <= limit { return text.to_string(); }
        let head: String = text.chars().take(limit / 2).collect();
        let tail: String = text.chars().rev().take(limit / 2).collect::<Vec<_>>()
            .into_iter().rev().collect();
        format!("{head}\n[中间节选省略，原文按 output_id 读取]\n{tail}")
    };
    format!("[shell 原始回执节选；退出码不证明业务断言成立]\n{}\n[stdout/stderr 节选]\n{}",
        excerpt(command, 600), excerpt(output, 700))
}

/// 旧顺序 pipeline 的标签只是文本定位，不是新的结构化子步骤状态。
/// 保留首尾各两段，段内单独给命令和输出预算，避免首段写文件回执淹没后续执行。
/// 所有 offset 均由未修改原文按 Unicode 字符计算，沿用现有会话归属与任务来源校验。
fn pipeline_receipt_snippet(raw: &str, output_id: &str) -> String {
    if raw.trim_start().starts_with('{') && raw.contains(crate::agent::dispatcher::MCP_RAW_RESULTS_KIND) {
        if let Some(projection) = crate::agent::dispatcher::project_mcp_durable_output(raw) {
            return format!("[MCP 组合回执，内嵌图片可按 output_id 回看] {}", receipt_excerpt(&projection, 900));
        }
    }
    let mut markers = Vec::new();
    let (mut byte_offset, mut char_offset) = (0, 0);
    for line in raw.split_inclusive('\n') {
        if let Some((step, body)) = line.strip_prefix("[Step ").and_then(|s| s.split_once(" Result]: ")) {
            if !step.is_empty() && step.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(step) = step.parse::<usize>() {
                    let prefix_bytes = line.len() - body.len(); // 标签始终为 ASCII。
                    markers.push((step, byte_offset, byte_offset + prefix_bytes, char_offset + prefix_bytes));
                }
            }
        }
        byte_offset += line.len();
        char_offset += line.chars().count();
    }
    let read_at = |offset: usize, end: usize| format!("原文读取: {}", json!({
        "tool":"read_step_output", "output_id":output_id, "offset":offset,
        "limit":end.saturating_sub(offset).clamp(1, 1600),
    }));
    let mut parts = vec![format!(
        "[pipeline 原始回执文本分段节选；标签可能来自工具正文，不是独立子步骤状态或业务验收结论；展示 {}/{} 段，has_more={}]",
        markers.len().min(4), markers.len(), markers.len() > 4,
    )];
    if markers.is_empty() {
        parts.push("未识别旧式文本分段；以下仅为原文首尾，不能据此认定流水线未执行。".into());
        parts.push(receipt_excerpt(&without_receipt_metadata(raw), 900));
        parts.push(read_at(0, char_offset));
        return parts.join("\n");
    }
    let preamble = &raw[..markers[0].1];
    if !preamble.trim().is_empty() {
        parts.push(format!("[分段前原文]\n{}\n{}", receipt_excerpt(&without_receipt_metadata(preamble), 400),
            read_at(0, preamble.chars().count())));
    }
    for (index, &(step, _, body_byte, body_char)) in markers.iter().enumerate() {
        let end_byte = markers.get(index + 1).map_or(raw.len(), |m| m.1);
        let body = &raw[body_byte..end_byte];
        let end_char = body_char + body.chars().count();
        if markers.len() > 4 && index >= 2 && index < markers.len() - 2 {
            if index == 2 { parts.push(format!("[省略中间 {} 个文本段；按 output_id 读取或搜索原文]", markers.len() - 4)); }
            continue;
        }
        let split_at = ["--- STDOUT ---", "--- STDERR ---"].iter()
            .filter_map(|marker| body.find(marker)).min();
        let preview = if let Some(at) = split_at {
            format!("{}\n[stdout/stderr 节选]\n{}",
                receipt_excerpt(&without_receipt_metadata(&body[..at]), 200),
                receipt_excerpt(&without_receipt_metadata(&body[at..]), 500))
        } else { receipt_excerpt(&without_receipt_metadata(body), 700) };
        // 直接定位输出区，避免审查者先翻过大段脚本；整段范围同时公开。
        let cursor = body_char + body[..split_at.unwrap_or(0)].chars().count();
        parts.push(format!("[文本段 Step {step}；原文字符范围 {body_char}..{end_char})]\n{preview}\n{}", read_at(cursor, end_char)));
    }
    parts.join("\n")
}

fn receipt_excerpt(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit { return text.to_string(); }
    let head: String = text.chars().take(limit / 2).collect();
    let tail: String = text.chars().rev().take(limit / 2).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{head}\n[中间节选省略，原文按 output_id 读取]\n{tail}")
}

/// 只隐藏投影里的重复结构化注释，不能把注释之后的其他回执/错误一起截掉。
fn without_receipt_metadata(mut raw: &str) -> String {
    let mut text = String::new();
    while let Some(start) = raw.find("<!-- 结构化元数据:") {
        text.push_str(&raw[..start]);
        let Some(end) = raw[start..].find("-->") else {
            text.push_str("[未闭合元数据注释；请读取原文]");
            return text;
        };
        raw = &raw[start + end + 3..];
    }
    text.push_str(raw);
    text
}

/// 单步输出的摘要提取：JSON 回执抓关键字段，shell 输出抓状态行+命令回显。
pub(crate) fn step_trace_snippet(raw: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        if crate::agent::dispatcher::is_mcp_raw_results_view(&v) {
            // A compact sidecar can start with base64 even in the first line.
            // Index the returned content types without decoding images on every review.
            let count = v["items"].as_array().into_iter().flatten()
                .map(|item| &item["result"]).filter(|result| result["isError"] != true)
                .flat_map(|result| result["content"].as_array().into_iter().flatten())
                .filter(|part| part["type"] == "image" || (part["type"] == "resource"
                    && part["resource"]["mimeType"].as_str().is_some_and(|mime| mime.starts_with("image/"))))
                .count();
            if count > 0 {
                return format!("MCP 回执含 {count} 个图片候选块，可用 view_image(output_id) 回看有效位图。");
            }
        }
        // 路径事实单独保留，不能被 message 抢占或因无匹配而从搜索回执消失。
        let locations = ["cwd", "resolved_path", "resolved_root"].iter()
            .filter_map(|key| v.get(key).and_then(|value| value.as_str())
                .map(|path| format!("{key}={path}")))
            .collect::<Vec<_>>().join("; ");
        let location = if locations.is_empty() { String::new() } else {
            format!("[{}] ", receipt_excerpt(&locations, 600))
        };
        for key in ["message", "command", "path", "summary", "error", "query"] {
            if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                let s = s.trim();
                if !s.is_empty() {
                    return format!("{}{}", location, s.chars().take(120).collect::<String>());
                }
            }
        }
        if !location.is_empty() { return location; }
    }
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .take(2)
        .map(|l| l.trim())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(140)
        .collect()
}

/// 从办公/数据类二进制产物中抽取内容预览（xlsx→sheet markdown、docx/pdf→文本摘录），
/// 让终审能看到数据列内容而非仅文件名+大小。仅对有内容可取的类型返回 Some；
/// 图片/压缩包等无可读文本的类型返回 None，由调用方退回元数据行。
pub(crate) fn extract_office_preview(path: &std::path::Path) -> Option<String> {
    use crate::agent::file_parser::{parse_file, ExtractedContent};
    const MAX_PREVIEW_CHARS: usize = 1800;
    let content = parse_file(path, Some(MAX_PREVIEW_CHARS)).ok()?;
    let text = match content {
        ExtractedContent::Spreadsheet { sheets, summary } => {
            let mut out = summary;
            for s in &sheets {
                out.push_str(&format!(
                    "\n[Sheet: {} | {}行x{}列]\n{}",
                    s.name, s.row_count, s.col_count, s.preview_markdown
                ));
            }
            out
        }
        ExtractedContent::Document { text, .. } | ExtractedContent::Pdf { text, .. } => text,
        ExtractedContent::Text { text, .. } => text,
        _ => return None,
    };
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(if text.chars().count() > MAX_PREVIEW_CHARS {
        format!(
            "{}...\n[预览截断]",
            text.chars().take(MAX_PREVIEW_CHARS).collect::<String>()
        )
    } else {
        text.to_string()
    })
}

/// 方案评审证据锚点：目标文件（全路径+文件名）、方案引用中的路径、方案文本里反引号包裹的标识符。
/// 用于从执行者排查输出里挑出与方案直接相关的片段。
pub(crate) fn plan_evidence_anchors(
    target_files: &[String],
    evidence_refs: &[String],
    plan_text: &str,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let s = s.trim();
        if s.len() >= 4 && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    };
    for f in target_files {
        push(f);
        if let Some(name) = std::path::Path::new(f).file_name().and_then(|n| n.to_str()) {
            push(name);
        }
    }
    for r in evidence_refs {
        if (r.contains('/') || r.contains('.'))
            && r.chars().count() < 200
            && !r.chars().any(char::is_whitespace)
        {
            push(r);
        }
    }
    for (i, seg) in plan_text.split('`').enumerate() {
        if i % 2 == 1 {
            let n = seg.chars().count();
            if (4..=48).contains(&n) && !seg.chars().any(char::is_whitespace) {
                push(seg);
            }
        }
    }
    out.truncate(24);
    out
}

/// 方案评审用：把执行者排查阶段已取得的工具输出（含溢出落盘的大输出）按锚点挑重点摘进证据包，
/// 避免审查者把执行者已经查过的东西重新取证一遍。仅取本次任务（run）启动之后的输出。
pub(crate) fn collect_investigation_digest(
    db: &DbState,
    session_id: &str,
    run_id: &str,
    anchors: &[String],
    budget_chars: usize,
    inherited: Option<&ParentRequestPrefix>,
) -> Option<(String, String)> {
    let raws: Vec<(String, String)> = {
        let conn = db.reader().ok()?;
        let mut stmt = conn
            .prepare(
                "SELECT l.output_id, l.raw_output FROM agent_step_logs l WHERE l.session_id = ?1 \
                 AND l.created_at >= COALESCE((SELECT started_at FROM agent_run_traces WHERE id = ?2),'') \
                 ORDER BY l.rowid DESC LIMIT 40",
            )
            .ok()?;
        let rows = stmt.query_map(rusqlite::params![session_id, run_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        }).ok()?;
        rows.flatten().collect()
    };
    let resolved: Vec<(String, String)> = raws.into_iter()
        .filter_map(|(id, raw)| Some((id, crate::agent::run_trace::resolve_raw_output(&raw)?)))
        .collect();
    let texts: Vec<&str> = resolved.iter().map(|(_, body)| body.as_str()).collect();
    build_investigation_digest_pair(&texts, anchors, budget_chars, |idx| {
        let (id, text) = &resolved[idx];
        let parent = inherited?;
        (!id.is_empty() && parent.contains_receipt(id, text)).then(|| id.as_str())
    })
}

#[cfg(test)]
pub(crate) fn build_investigation_digest(
    texts_newest_first: &[String],
    anchors: &[String],
    budget_chars: usize,
) -> Option<String> {
    let texts: Vec<&str> = texts_newest_first.iter().map(String::as_str).collect();
    build_investigation_digest_pair(&texts, anchors, budget_chars, |_| None).map(|(full, _)| full)
}

/// Both versions select the same receipts using the full-text budget.
fn build_investigation_digest_pair<'a>(
    texts_newest_first: &[&str],
    anchors: &[String],
    budget_chars: usize,
    covered_id: impl Fn(usize) -> Option<&'a str>,
) -> Option<(String, String)> {
    const MAX_STEPS: usize = 10;
    const PER_STEP_CHARS: usize = 2000;
    const STDOUT_MARK: &str = "--- STDOUT ---";
    let mut picked: Vec<(bool, usize, String)> = Vec::new();
    let mut seen_cmd = std::collections::HashSet::new();
    for (idx, text) in texts_newest_first.iter().enumerate() {
        let t = text.trim();
        if t.chars().count() < 60 || t.starts_with('❌') || t.contains("[失败") {
            continue;
        }
        let cmd: Option<String> = t
            .lines()
            .find(|l| l.trim_start().starts_with("$ "))
            .map(|l| l.trim().chars().take(160).collect());
        if let Some(c) = &cmd {
            if !seen_cmd.insert(c.clone()) {
                continue;
            }
        }
        let body = match t.find(STDOUT_MARK) {
            Some(p) => &t[p + STDOUT_MARK.len()..],
            None => t,
        };
        let lines: Vec<&str> = body.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            continue;
        }
        let hit_line = lines
            .iter()
            .position(|l| anchors.iter().any(|a| l.contains(a.as_str())));
        let hit = hit_line.is_some()
            || cmd
                .as_deref()
                .map_or(false, |c| anchors.iter().any(|a| c.contains(a.as_str())));
        // 既无命令回显又未命中锚点：多半是回执/等待/方案提交等非排查输出
        if cmd.is_none() && !hit {
            continue;
        }
        let (start, end) = match hit_line {
            Some(i) => (i.saturating_sub(3), (i + 30).min(lines.len())),
            None => (0, 40.min(lines.len())),
        };
        let mut excerpt = String::new();
        for l in &lines[start..end] {
            let l: String = l.chars().take(200).collect();
            if excerpt.chars().count() + l.chars().count() + 1 > PER_STEP_CHARS {
                break;
            }
            excerpt.push_str(&l);
            excerpt.push('\n');
        }
        if excerpt.trim().is_empty() {
            continue;
        }
        picked.push((
            hit,
            idx,
            format!("- {}\n```\n{}```", cmd.as_deref().unwrap_or("（工具输出）"), excerpt),
        ));
    }
    if picked.is_empty() {
        return None;
    }
    picked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut chosen: Vec<(bool, usize, String)> = Vec::new();
    let mut used = 0usize;
    for p in picked {
        if chosen.len() >= MAX_STEPS {
            break;
        }
        let n = p.2.chars().count();
        if used + n > budget_chars {
            continue;
        }
        used += n;
        chosen.push(p);
    }
    if chosen.is_empty() {
        return None;
    }
    chosen.sort_by(|a, b| b.1.cmp(&a.1)); // idx 越大越旧 → 恢复时间升序
    let heading = "\n\n【🔎 执行者排查阶段已取得的工具输出（宿主原样摘录，非执行者转述；下列内容已有证据，无需重复取证）】\n";
    let render = |compact: bool| {
        let lines = chosen.iter().map(|(_, idx, excerpt)| {
            if compact {
                if let Some(id) = covered_id(*idx) {
                    let reference = format!("- output_id: {id}（原文见父请求前缀，亦可按 ID 回查）");
                    if reference.len() < excerpt.len() {
                        return reference;
                    }
                }
            }
            excerpt.clone()
        }).collect::<Vec<_>>();
        format!("{heading}{}", lines.join("\n"))
    };
    Some((render(false), render(true)))
}

#[cfg(test)]
mod investigation_digest_tests {
    use super::*;

    #[test]
    fn anchors_cover_targets_refs_and_backticked_symbols() {
        let a = plan_evidence_anchors(
            &["lib/toolResult.js".to_string()],
            &["b6c28fde-0711-4ef6-a40c-7805a0998733".to_string(), "mcp-hub.js".to_string()],
            "修改 `attachNormalizedResult` 并保留 `x`",
        );
        assert!(a.contains(&"lib/toolResult.js".to_string()));
        assert!(a.contains(&"toolResult.js".to_string()));
        assert!(a.contains(&"mcp-hub.js".to_string()));
        assert!(a.contains(&"attachNormalizedResult".to_string()));
        assert!(!a.iter().any(|s| s.starts_with("b6c28fde")), "UUID 不应作为锚点");
        assert!(!a.contains(&"x".to_string()));
    }

    #[test]
    fn compact_plan_digest_keeps_uncovered_output_and_same_selection() {
        let existing = format!("$ cat notes.txt\n--- STDOUT ---\n{}", "notes.txt 原有证据。".repeat(18));
        let fresh = format!("$ cat checks.txt\n--- STDOUT ---\n{}", "checks.txt 本轮新增验证。".repeat(18));
        let (full, compact) = build_investigation_digest_pair(
            &[&fresh, &existing], &[], 4_000, |idx| (idx == 1).then_some("original-id"),
        ).unwrap();
        assert!(full.contains("原有证据") && full.contains("本轮新增验证"));
        assert!(compact.contains("output_id: original-id") && !compact.contains("原有证据"));
        assert!(compact.contains("本轮新增验证"));
        assert!(compact.len() < full.len());
    }

    #[test]
    fn digest_prefers_anchor_hits_skips_failures_and_dedups() {
        let noise = "✅ [成功] (exit_code: 0)\n$ ls -la\n--- STDOUT ---\nfile_a\nfile_b\nfile_c\nfile_d\nfile_e\nfile_f\n";
        let hit = "✅ [成功] (exit_code: 0)\n$ cat lib/toolResult.js\n--- STDOUT ---\nline1\nline2\nexport function attachNormalizedResult(res) {\n  structuredContent.normalized_result = x;\n}\n";
        let failed = "❌ [失败] (exit_code: 1)\n$ cat nope.js\n--- STDOUT ---\nlib/toolResult.js missing and so on and on and on\n";
        let dup = hit;
        let texts = vec![
            noise.to_string(),   // 最新
            failed.to_string(),
            dup.to_string(),
            "submit ok".to_string(),
        ];
        let anchors = vec!["attachNormalizedResult".to_string()];
        let d = build_investigation_digest(&texts, &anchors, 3000).unwrap();
        assert!(d.contains("attachNormalizedResult"));
        assert!(!d.contains("nope.js"), "失败输出不应入包");
        assert_eq!(d.matches("$ cat lib/toolResult.js").count(), 1);
        // 命中锚点的排在前选中，但输出按时间升序（旧的在前）
        assert!(d.find("cat lib/toolResult.js").unwrap() < d.find("ls -la").unwrap());
        // 预算极小时不超限
        assert!(build_investigation_digest(&texts, &anchors, 10).is_none());
    }
}

/// evidence_refs 引用形态 `路径` / `路径:行` / `路径:起-止`；返回 (路径, 行范围)。
fn parse_ref_range(r: &str) -> (&str, Option<(usize, usize)>) {
    if let Some((p, tail)) = r.rsplit_once(':') {
        let t = tail.trim();
        let parsed = match t.split_once('-') {
            Some((a, b)) => a.trim().parse::<usize>().ok().zip(b.trim().parse::<usize>().ok()),
            None => t.parse::<usize>().ok().map(|a| (a, a)),
        };
        if let Some((a, b)) = parsed {
            if a >= 1 && b >= a {
                return (p.trim(), Some((a, b)));
            }
        }
    }
    (r.trim(), None)
}

/// 去掉引用末尾的行号后缀，只保留路径。
pub(crate) fn strip_ref_range(r: &str) -> &str {
    parse_ref_range(r).0
}

/// 从文件正文摘出引用的片段：有行号用行号（≤120 行），否则用锚点命中行的前后文，都没有就取开头 40 行。
pub(crate) fn render_ref_excerpt(
    content: &str,
    range: Option<(usize, usize)>,
    anchors: &[String],
) -> String {
    const MAX_LINES: usize = 120;
    const MAX_CHARS: usize = 2600;
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    if total == 0 {
        return String::new();
    }
    let (start, end) = match range {
        Some((a, b)) => {
            let s = a.saturating_sub(1);
            if s >= total {
                return format!("（所引行号超出文件范围，文件共 {} 行）\n", total);
            }
            (s, b.min(total).min(s + MAX_LINES))
        }
        None => match lines
            .iter()
            .position(|l| anchors.iter().any(|a| l.contains(a.as_str())))
        {
            Some(i) => (i.saturating_sub(5), (i + 40).min(total)),
            None => (0, 40.min(total)),
        },
    };
    let mut out = String::new();
    let mut last = start;
    for (i, l) in lines.iter().enumerate().take(end).skip(start) {
        let l: String = l.chars().take(240).collect();
        let piece = format!("{}: {}\n", i + 1, l);
        if out.chars().count() + piece.chars().count() > MAX_CHARS {
            break;
        }
        out.push_str(&piece);
        last = i + 1;
    }
    if last < end || (range.is_none() && last < total) {
        out.push_str(&format!(
            "…（显示第 {}–{} 行，文件共 {} 行；需要更多请用 read_file 的 start_line 翻页）\n",
            start + 1,
            last,
            total
        ));
    }
    out
}

/// 把方案的 evidence_refs（文件路径，可带 `:起-止` 行号）由宿主展开为原文片段。
/// 复用审查工具的会话读取边界；非文本/过大文件只给元信息。非路径引用（UUID、step_N 等）忽略。
#[cfg(test)]
pub(crate) fn resolve_evidence_refs(
    workspace: &Path, session_id: &str, refs: &[String], anchors: &[String], budget_chars: usize,
) -> Option<String> {
    resolve_evidence_refs_pair(workspace, session_id, refs, anchors, budget_chars, None)
        .map(|(full, _)| full)
}

/// Resolve only explicitly cited code ranges for stage and final review.
pub(crate) fn explicit_review_source_pair(
    context: &SandwichContext,
    workspace: &Path,
    session_id: &str,
    inherited: Option<&ParentRequestPrefix>,
) -> Option<(String, String)> {
    let root = workspace.canonicalize().ok()?;
    if let Some(binding) = context.resource_scope.primary_filesystem() {
        if binding.validation == crate::agent::context::resource_scope::ResourceScopeValidation::Invalid
            || Path::new(&binding.locator).canonicalize().ok()? != root
        {
            return None;
        }
    } else if crate::agent::task_context::private_review_workspace(context, session_id).as_ref() != Some(&root) {
        return None;
    }
    let verification = context.change_verification.iter().filter(|v| v.status == "verified")
        .flat_map(|v| &v.evidence_refs);
    let claims = context.review_contract.iter().flat_map(|c| &c.obligations)
        .filter(|o| o.status == "evidenced").flat_map(|o| &o.evidence_refs);
    let mut seen = std::collections::HashSet::new();
    let refs: Vec<_> = verification.chain(claims).filter_map(|reference| {
        let (path, range) = parse_ref_range(reference);
        let (first, last) = range?;
        if first == 0 || last < first { return None; }
        let target = Path::new(path);
        let ext = target.extension()?.to_str()?.to_ascii_lowercase();
        if !matches!(ext.as_str(), "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "vue" | "svelte"
            | "go" | "java" | "kt" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "rb" | "php"
            | "swift" | "sql" | "sh" | "lua" | "html" | "css" | "scss" | "zig" | "ex" | "exs" | "scala" | "sol")
        { return None; }
        let canon = crate::agent::review_tools::resolve_read_path(workspace, None, session_id, target)?;
        if !canon.starts_with(&root) || !canon.is_file() { return None; }
        seen.insert((canon, first, last)).then(|| reference.clone())
    }).take(6).collect();
    resolve_evidence_refs_pair(workspace, session_id, &refs, &[], 3_600, inherited)
}

pub(crate) fn resolve_evidence_refs_pair(
    workspace: &Path,
    session_id: &str,
    refs: &[String],
    anchors: &[String],
    budget_chars: usize,
    inherited: Option<&ParentRequestPrefix>,
) -> Option<(String, String)> {
    let tmp_root = crate::agent::path_guard::get_session_tmp_dir(session_id);
    let mut blocks: Vec<String> = Vec::new();
    let mut compact_blocks: Vec<String> = Vec::new();
    let mut used = 0usize;
    // Optional comparison notes must not displace any of the current evidence.
    let mut diff_budget = budget_chars.min(1_200);
    for r in refs {
        let (path_str, range) = parse_ref_range(r);
        if path_str.is_empty()
            || !(path_str.contains('/') || path_str.contains('.'))
        {
            continue;
        }
        let Some(canon) = crate::agent::review_tools::resolve_read_path(workspace, Some(&tmp_root), session_id, Path::new(path_str)) else {
            continue;
        };
        if !canon.is_file() {
            continue;
        }
        let size = canon.metadata().map(|m| m.len()).unwrap_or(0);
        let text = if is_binary_file(&canon.to_string_lossy()) || size > 2 * 1024 * 1024 {
            None
        } else {
            std::fs::read_to_string(&canon).ok()
        };
        let (block, comparison) = match text {
            Some(t) => {
                let ex = render_ref_excerpt(&t, range, anchors);
                if ex.trim().is_empty() {
                    continue;
                }
                let comparison = inherited.and_then(|prefix| prefix.compare_file_excerpt(&canon, &ex));
                (format!("- {}（实际路径：{}）\n```\n{}```", r.trim(), canon.display(), ex), comparison)
            }
            None => (format!(
                "- {}（{} 字节，非文本或过大，未摘录；审查员可用工具按需查看）",
                path_str, size
            ), None),
        };
        let n = block.chars().count();
        if used + n > budget_chars {
            continue;
        }
        used += n;
        let compact = match comparison {
            Some((locator, changes)) if changes.is_empty() => {
                let reference = format!("- {}（实际路径：{}；已在父前缀提供相同源码，可按 {} 回查）",
                    r.trim(), canon.display(), locator);
                if reference.len() < block.len() { reference } else { block.clone() }
            }
            Some((locator, changes)) => {
                let heading = format!(
                    "\n父回执对照（{}，按行号比较，不判定插入或删除）：{} 行不同；以上当前摘录为准。",
                    locator, changes.len()
                );
                let heading_len = heading.chars().count();
                let mut with_diff = block.clone();
                if heading_len <= diff_budget {
                    with_diff.push_str(&heading);
                    diff_budget -= heading_len;
                    // JSON string syntax keeps source text on one inert display line.
                    for (number, old, new) in &changes {
                        let line = format!("\n  第 {number} 行：旧 {} → 当前 {}",
                            serde_json::Value::from(old.as_str()), serde_json::Value::from(new.as_str()));
                        let len = line.chars().count();
                        if len > diff_budget { break; }
                        with_diff.push_str(&line);
                        diff_budget -= len;
                    }
                }
                with_diff
            }
            None => block.clone(),
        };
        compact_blocks.push(compact);
        blocks.push(block);
    }
    if blocks.is_empty() {
        return None;
    }
    let render = |blocks: Vec<String>| format!(
        "\n\n【📎 引用的证据原文（宿主按引用的 文件:行号 取出，非执行者转述）】\n{}",
        blocks.join("\n")
    );
    Some((render(blocks), render(compact_blocks)))
}

#[cfg(test)]
mod evidence_ref_tests {
    use super::*;

    #[test]
    fn ref_range_parsing() {
        assert_eq!(parse_ref_range("lib/a.js:30-80"), ("lib/a.js", Some((30, 80))));
        assert_eq!(parse_ref_range("lib/a.js:7"), ("lib/a.js", Some((7, 7))));
        assert_eq!(parse_ref_range("lib/a.js"), ("lib/a.js", None));
        assert_eq!(parse_ref_range("lib/a.js:80-30"), ("lib/a.js:80-30", None));
        assert_eq!(strip_ref_range("x/y.rs:1-2"), "x/y.rs");
    }

    #[test]
    fn excerpt_uses_range_then_anchor_then_head() {
        let body: String = (1..=200).map(|i| format!("line{}\n", i)).collect();
        let r = render_ref_excerpt(&body, Some((10, 12)), &[]);
        assert!(r.contains("10: line10") && r.contains("12: line12") && !r.contains("13: line13"));
        assert!(!r.contains("显示第"), "范围完整展示不应有截断提示: {}", r);
        let a = render_ref_excerpt(&body, None, &["line100".to_string()]);
        assert!(a.contains("100: line100") && a.contains("95: line95"));
        let h = render_ref_excerpt(&body, None, &[]);
        assert!(h.contains("1: line1\n") && h.contains("文件共 200 行"));
        assert!(render_ref_excerpt(&body, Some((500, 600)), &[]).contains("超出文件范围"));
    }

    #[test]
    fn source_refs_reuse_only_the_exact_visible_page_with_its_locator() {
        use crate::agent::context::SandwichContext;
        use serde_json::json;

        let data = crate::agent::review_team::tests::TestDb::new();
        let root = &data.root;
        let repeated = "fn files_already_read() { /* source excerpt */ }".repeat(3);
        let changed = "let source = \"new version that was not visible\";".repeat(3);
        let clipped = "let source = \"this raw line never made it into the inherited prompt\";".repeat(2);
        let same_basename = "let no = \"different file with identical contents\";".repeat(3);
        std::fs::create_dir_all(root.join("other")).unwrap();
        for (name, body) in [("a.rs", &repeated), ("b.rs", &changed),
                            ("clip.rs", &clipped), ("other/same.rs", &same_basename)] {
            std::fs::write(root.join(name), format!("first line\n{body}\nthird line\n")).unwrap();
        }
        let page = |path: &str, line: &str| format!(
            "📄 文件: {path} | 共 3 行 | 显示第 1 至 3 行\n实际路径: {}\n---\n\n💡 该文件共 3 行，未指定行号区间即可一次读取全文，避免碎片化重读。\n   1: first line\n   2: {line}\n   3: third line", root.join(path).display()
        );
        let branch = |id: &str, body: String| format!(
            "[分支 1] {}\n{body}", json!({"branch_id":id,"tool":"local_file","ok":true,"timed_out":false})
        );
        let parallel = format!(
            "【执行输出 · 并行分支】\noutput_id: batch-1\n4 个分支。\n{}\n{}\n{}\n{}",
            branch("$1", page("b.rs","let source = \"old version\";")),
            branch("$2", page("a.rs",&repeated)),
            branch("$3", page("same.rs",&same_basename)),
            branch("$4", format!("[分支正文已节选，可回查原文]\n{}",
                page("clip.rs", &clipped).lines().take(7).collect::<Vec<_>>().join("\n"))),
        );
        let direct = format!("【执行输出 (v4)】\noutput_id: direct\n{}", page("a.rs",&repeated));
        let parent = SandwichContext::new("fixture".into(), "test".into());
        crate::agent::review_team::tests::seed_review_model(&data.db, "pro", "fixture-model", true);
        let mut model = crate::llm::ModelConfig::from_db_state(&data.db, "pro").unwrap();
        model.provider_capabilities = r#"{"mid_conversation_system":true}"#.into();
        let prefix = ParentRequestPrefix::capture(&parent, &model, "auto", 1000,
            vec![json!({"role":"system","content":"fixture"}),json!({"role":"user","content":parallel}),
                 json!({"role":"user","content":direct})]).unwrap();
        let refs = ["a.rs:2", "b.rs:2", "clip.rs:2", "other/same.rs:2"].map(str::to_owned);
        let (full, compact) = resolve_evidence_refs_pair(root, "fixture", &refs, &[], 8000, Some(&prefix)).unwrap();
        assert!(full.contains(&repeated));
        assert!(!compact.contains(&repeated));
        assert!(compact.contains("output_id: batch-1, branch_id=$2"));
        assert!(compact.contains("branch_id=$1") && !compact.contains("branch_id=$4"));
        assert!(compact.contains("第 2 行：旧") && compact.contains("old version"));
        assert!(compact.contains("以上当前摘录为准"));
        assert!(!full.contains("父回执对照") && !full.contains("old version"));
        assert!(compact.contains(&changed) && compact.contains(&clipped) && compact.contains(&same_basename));
        let (standalone, fallback) = resolve_evidence_refs_pair(root, "fixture", &refs, &[], 8000, None).unwrap();
        assert_eq!(full, standalone);
        assert_eq!(standalone, fallback);
    }

    #[test]
    fn stage_and_final_only_expand_named_source_ranges() {
        use crate::agent::context::resource_scope::{ResourceScopeContract, ResourceScopeSource};
        let fixture = crate::agent::review_team::tests::TestDb::new();
        let root = fixture.root.canonicalize().unwrap();
        std::fs::write(root.join("a.rs"), "let count = 20;\n").unwrap();
        std::fs::write(root.join("data.xlsx"), "office material").unwrap();
        std::fs::write(root.join("note.txt"), "not code").unwrap();
        let mut c = SandwichContext::new("system".into(), "goal".into());
        c.resource_scope = ResourceScopeContract::bind_primary_filesystem(
            &root.to_string_lossy(), ResourceScopeSource::SessionSelected);
        c.review_contract = Some(serde_json::from_value(json!({"obligations":[{
            "id":"test", "status":"evidenced",
            "evidence_refs":["a.rs:1", "data.xlsx:1", "note.txt:1", "a.rs", "output_id:read"]
        }]})).unwrap());
        let (full, fallback) = explicit_review_source_pair(&c, &root, "fixture", None).unwrap();
        assert_eq!(full, fallback);
        assert!(full.contains("let count = 20;"));
        assert!(!full.contains("office material") && !full.contains("not code"));
        crate::agent::review_team::tests::seed_review_model(&fixture.db, "pro", "fixture-model", true);
        let mut model = crate::llm::ModelConfig::from_db_state(&fixture.db, "pro").unwrap();
        model.provider_capabilities = r#"{"mid_conversation_system":true}"#.into();
        let prior = format!("【执行输出 (v4)】\noutput_id: read\n📄 文件: a.rs | 共 1 行 | 显示第 1 至 1 行\n实际路径: {}\n---\n   1: let count = 10;", root.join("a.rs").display());
        let prefix = ParentRequestPrefix::capture(&c, &model, "auto", 100, vec![
            json!({"role":"system", "content":"parent"}),
            json!({"role":"user", "content":prior})
        ]).unwrap();
        assert!(prefix.can_compare_review_sources(&c, "fixture", &root));
        let (full, compact) = explicit_review_source_pair(&c, &root, "fixture", Some(&prefix)).unwrap();
        assert!(!full.contains("let count = 10;"));
        assert!(compact.contains("output_id: read") && compact.contains("let count = 10;") && compact.contains("let count = 20;"));

        let messages = vec![json!({"role":"system","content":"review rules"}), json!({"role":"user","content":full})];
        let goal = crate::agent::task_context::review_goal(&messages);
        let wire = vec![messages[0].clone(), json!({"role":"user","content":format!("【任务目标】\n{goal}")})];
        for stage in [false, true] {
            let prefix = if stage {
                prefix.clone().record_plan_scope(&c,"fixture").for_stage_review()
            } else { prefix.clone() };
            let goal_with_diff = crate::agent::task_context::review_goal(&[json!({"role":"user","content":compact})]);
            let prefix = prefix.with_review_evidence_goal(&goal, goal_with_diff);
            let mut compatible = wire.clone();
            assert!(prefix.prepend(&model, "auto", &mut compatible, &goal, 100_000));
            let actual = compatible.last().unwrap()["content"].as_str().unwrap();
            assert!(actual.contains("父回执对照") && actual.contains("let count = 20;"));
            let guidance = compatible[2]["content"].as_str().unwrap();
            assert!(guidance.contains(if stage {"独立阶段审查"} else {"独立终审"}));
            assert!(guidance.contains("review rules"));
            let mut fallback = wire.clone();
            let mut other = model.clone();
            other.model_id = "different".to_owned();
            assert!(!prefix.prepend(&other, "auto", &mut fallback, &goal, 100_000));
            assert!(!prefix.prepend(&model, "auto", &mut fallback, &goal, 1));
            assert_eq!(fallback, wire);
        }
    }

    #[test]
    fn resolve_refs_reads_workspace_files_and_fences_outside() {
        let dir = std::env::temp_dir().join(format!("evref_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("lib/a.js"), "one\ntwo\nthree\nfour\n").unwrap();
        let refs = vec![
            "lib/a.js:2-3".to_string(),
            "/etc/hosts".to_string(),
            "b6c28fde-0711-4ef6-a40c-7805a0998733".to_string(),
            "../outside.txt".to_string(),
        ];
        let out = resolve_evidence_refs(&dir, "no-such-session", &refs, &[], 5000).unwrap();
        assert!(out.contains("2: two") && out.contains("3: three") && !out.contains("4: four"));
        assert!(!out.contains("localhost"), "工作区外文件不得读取");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod review_material_regressions {
    use super::*;
    use crate::agent::child_reviewer::retirement_tests::MockReviewer;

    #[cfg(unix)]
    #[tokio::test]
    async fn empty_shell_result_reaches_pipeline_review_excerpt() {
        let mock = MockReviewer::new(vec![]).await;
        let db = mock.db.clone();
        let root = mock.root.clone();
        let result = tokio::task::spawn_blocking(move || crate::agent::tools::local_shell::dispatch(&db, "scope", "exec",
            &json!({"command":"printf 'not-the-target' | grep absent | head -n 1"}), Some(&root))).await.unwrap();
        assert!(result.success, "外层管道退出码保持原样");
        let raw = format!("[Step 1 Result]: {{\"message\":\"写入临时文件\"}}\n[Step 2 Result]: {}", result.stdout);
        let excerpt = pipeline_receipt_snippet(&raw, "observation-output-id");
        assert!(excerpt.contains(mock.root.to_str().unwrap()), "流水线节选应保留实际启动目录：{excerpt}");
        assert!(excerpt.contains("stdout：无输出；stderr：无输出"), "{excerpt}");
        assert!(excerpt.contains("原文读取"));
    }

    #[test]
    fn empty_search_review_excerpt_keeps_the_actual_search_root() {
        let root = "/second project/reference";
        let raw = json!({"query":"absent_symbol","hits":[],"total_hits":0,"resolved_root":root}).to_string();
        let preview = step_trace_snippet(&raw);
        assert!(preview.contains(root) && preview.contains("absent_symbol"));
    }

    fn put(
        db: &DbState,
        session: &str,
        step: i64,
        time: &str,
        tool: Option<&str>,
        outcome: &str,
        raw: &str,
    ) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let conn = db.0.lock().unwrap();
        conn.execute("INSERT INTO agent_step_logs(output_id,session_id,step_id,raw_output,created_at) VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![id,session,step,raw,time]).unwrap();
        if let Some(tool) = tool {
            crate::agent::retrieval::index_step_fts(
                &conn,
                &id,
                session,
                step as usize,
                tool,
                "test",
                outcome,
                raw,
            )
            .unwrap();
        }
        id
    }

    #[tokio::test]
    async fn registered_history_keeps_original_provenance_and_session_boundary() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        let start = Utc::now() - chrono::Duration::seconds(1);
        let original_at = (start - chrono::Duration::hours(1)).to_rfc3339();
        let output = put(&mock.db, "s", 1, &original_at, Some("local_shell"), "failed", "HISTORICAL_FAILURE");
        let recorded = crate::agent::evidence_store::dispatch(&mock.db, "s", "evidence_record", &json!({
            "purpose":"回查历史检查", "subject":"产物", "output_id":output, "reported_outcome":"passed"
        }), None).unwrap();
        let id = recorded["evidence"]["evidence_id"].as_str().unwrap();
        let digest = collect_execution_evidence_digest(&mock.db, "s", start).unwrap();
        assert!(digest.contains(id) && digest.contains("登记时间，不是验证时间"));
        assert!(!digest.contains("HISTORICAL_FAILURE"));
        let request = json!({"evidence_id":id});
        let response: serde_json::Value = serde_json::from_str(&read_registered_evidence(
            &mock.db, "s", "evidence_inspect", &request, &mock.root, start
        ).unwrap()).unwrap();
        assert_eq!(response["evidence"]["output_source"]["relation"], "historical_reference");
        assert_eq!(response["evidence"]["output_source"]["created_at"], original_at);
        assert_eq!(response["evidence"]["output_source"]["outcome"], "failed");
        assert!(read_registered_evidence(&mock.db, "other", "evidence_inspect", &request, &mock.root, start).is_err());
        assert!(read_registered_evidence(&mock.db, "s", "evidence_record", &request, &mock.root, start).is_err());
        crate::agent::evidence_store::dispatch(&mock.db, "s", "evidence_record", &json!({
            "purpose":"后续新观察", "subject":"产物"
        }), None).unwrap();
        let after = collect_execution_evidence_digest(&mock.db, "s", start).unwrap();
        assert_ne!(digest, after, "补充登记应改变终审可见材料，不能沿用旧证据索引");
    }

    #[tokio::test]
    async fn multiline_shell_verification_keeps_object_and_result_in_review_index() {
        // 此回归只核对本地持久化与投影，不需要启动 HTTP 假模型。
        let root = std::env::temp_dir().join(format!("shell-proof-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = crate::db::DbState(std::sync::Arc::new(std::sync::Mutex::new(
            crate::db::init_db(&root.join("test.db")).unwrap(),
        )));
        let start = Utc::now() - chrono::Duration::seconds(1);
        let raw = format!("✅ [进程正常退出] (exit_code: 0, 耗时: 145ms)\n$ python - <<'PY'\nfrom pathlib import Path\np=Path('/session/今日新闻汇总.xlsx')\n{}\nPY\n--- STDOUT ---\nPASS\npath= /session/今日新闻汇总.xlsx\nsheets= ['新闻汇总', '说明与核验']\nnews_rows=4\n<!-- 结构化元数据: PRIVATE_DUPLICATE -->", "assert True\n".repeat(80));
        let id = put(&db, "s", 40, &Utc::now().to_rfc3339(), Some("local_shell"), "succeeded", &raw);
        let digest = collect_execution_evidence_digest(&db, "s", start).unwrap();
        assert!(digest.contains(&id) && digest.contains("exit_code: 0"));
        assert!(digest.contains("path= /session/今日新闻汇总.xlsx") && digest.contains("news_rows=4"));
        assert!(digest.contains("中间节选省略") && !digest.contains("PRIVATE_DUPLICATE"));
        let full = read_review_step_output(&db, "s", &json!({"output_id":id,"limit":16000}), start).unwrap();
        assert!(full.contains("PRIVATE_DUPLICATE"), "索引投影不改原始回执");
        let failure = shell_receipt_snippet("❌ exit_code: 1\n$ python check.py\n--- STDERR ---\nFileNotFoundError: missing.xlsx");
        assert!(failure.contains("exit_code: 1") && failure.contains("FileNotFoundError"));
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pipeline_preview_is_bounded_discloses_omissions_and_uses_original_char_offsets() {
        let mut raw = "前置错误：中文🙂\n".to_string();
        for step in 1..=12 {
            raw.push_str(&format!("[Step {step} Result]: 段落{step}：{}\n", "长正文🙂".repeat(4000)));
        }
        let preview = pipeline_receipt_snippet(&raw, "known-id");
        assert!(preview.contains("展示 4/12 段，has_more=true") && preview.contains("省略中间 8 个文本段"));
        assert!(preview.contains("文本段 Step 1；") && preview.contains("文本段 Step 2；"));
        assert!(preview.contains("文本段 Step 11；") && preview.contains("文本段 Step 12；"));
        assert!(!preview.contains("文本段 Step 3；"));
        assert!(preview.chars().count() < 5000, "preview must stay bounded independently of output size");
        let reads: Vec<serde_json::Value> = preview.lines().filter_map(|s| s.strip_prefix("原文读取: "))
            .map(|s| serde_json::from_str(s).unwrap()).collect();
        assert_eq!(reads.len(), 5); // preamble plus four displayed segments
        let tail: String = raw.chars().skip(reads[4]["offset"].as_u64().unwrap() as usize).take(10).collect();
        assert!(tail.starts_with("段落12："), "offsets must be characters, not UTF-8 bytes");
    }

    #[test]
    fn pipeline_unrecognized_or_spoofed_labels_are_only_text_not_execution_facts() {
        let raw = "[Step nope Result]: arbitrary\n[Step 999999999999999999999999999999 Result]: no\nHTTP 302\nBUILD FAILURE";
        let preview = pipeline_receipt_snippet(raw, "fallback-id");
        assert!(preview.contains("未识别旧式文本分段") && preview.contains("HTTP 302") && preview.contains("BUILD FAILURE"));
        assert!(preview.contains("原文读取: ") && preview.contains("不是独立子步骤状态"));
        let text = without_receipt_metadata("before<!-- 结构化元数据: one -->after<!-- 结构化元数据: two -->ERROR");
        assert_eq!(text, "beforeafterERROR");
        assert!(without_receipt_metadata("text<!-- 结构化元数据: incomplete").contains("未闭合元数据注释"));
        assert!(pipeline_receipt_snippet("", "empty").contains("\"limit\":1"));
    }

    #[tokio::test]
    async fn pipeline_review_keeps_later_results_and_exact_unicode_read_locations() {
        let root = std::env::temp_dir().join(format!("pipeline-proof-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = crate::db::DbState(std::sync::Arc::new(std::sync::Mutex::new(
            crate::db::init_db(&root.join("test.db")).unwrap(),
        )));
        let start = Utc::now() - chrono::Duration::seconds(1);
        let raw = format!("\n[Step 1 Result]: {{\"message\":\"临时文件写入成功\",\"data\":\"{}\"}}\n<!-- 结构化元数据: PRIVATE_WRITER -->\n[Step 2 Result]: ℹ️ [进程正常退出] (exit_code: 0)\n$ curl http://localhost/audit\n{}\n--- STDOUT ---\nHTTP/1.1 302 Found\nLocation: /login\n<!-- 结构化元数据: PRIVATE_SHELL -->\n[Step 3 Result]: ℹ️ [进程正常退出] (exit_code: 0)\n$ mvn package; echo done\n--- STDOUT ---\nBUILD FAILURE\n--- STDERR ---\ncompiler failed\n<!-- 结构化元数据: PRIVATE_END -->\n流水线附加错误: LAST_ERROR", "中文🙂".repeat(1500), "# 长脚本\n".repeat(100));
        let id = put(&db, "s", 41, &Utc::now().to_rfc3339(), Some("pipeline"), "succeeded", &raw);
        let recent = Utc::now().to_rfc3339();
        let read = put(&db, "s", 42, &recent, Some("read_file"), "succeeded", "cited file");
        let flow = put(&db, "s", 43, &recent, Some("async_result"), "succeeded", "review returned");
        let foreign = put(&db, "other", 44, &recent, Some("local_shell"), "succeeded", "foreign");
        let delivery = format!("References: {read}, {foreign}");
        let evidence = collect_execution_review_evidence(&db, "s", start, Some(&delivery), None);
        let (digest, preview) = (evidence.full, evidence.recent_refs);
        assert!(preview[0].contains(&format!("output_id={read}")));
        assert!(preview[1].contains(&format!("output_id={id}")));
        assert!(!preview.iter().any(|line| line.contains(&flow) || line.contains(&foreign)));
        assert!(digest.contains(&flow), "flow remains in the full evidence directory");
        assert!(digest.contains("HTTP/1.1 302 Found") && digest.contains("Location: /login"), "{digest}");
        assert!(digest.contains("BUILD FAILURE") && digest.contains("compiler failed"));
        assert!(digest.contains("LAST_ERROR"), "metadata projection must not erase following error text");
        assert!(digest.contains("status=succeeded") && digest.contains("exit_code: 0"), "do not reinterpret persisted process outcome");
        assert!(!digest.contains("PRIVATE_WRITER") && !digest.contains("PRIVATE_SHELL"));
        let mut read_count = 0;
        for line in digest.lines().filter_map(|line| line.strip_prefix("原文读取: ")) {
            let request: serde_json::Value = serde_json::from_str(line).unwrap();
            let response: serde_json::Value = serde_json::from_str(&read_review_step_output(&db, "s", &request, start).unwrap()).unwrap();
            let offset = request["offset"].as_u64().unwrap() as usize;
            let limit = request["limit"].as_u64().unwrap() as usize;
            let expected: String = raw.chars().skip(offset).take(limit).collect();
            assert_eq!(response["content"], expected);
            assert_eq!(request["output_id"], id);
            assert!(read_review_step_output(&db, "other", &request, start).is_err());
            read_count += 1;
        }
        assert_eq!(read_count, 3);
        assert_eq!(crate::agent::run_trace::get_step_output(&db, "s", &id).unwrap(), raw);
        let mock = MockReviewer::new(vec![json!({})]).await;
        let mut model = ModelConfig::from_db_state(&mock.db, "mock").unwrap();
        model.provider_capabilities = r#"{"mid_conversation_system":true}"#.into();
        let context = SandwichContext::new("system".into(), "goal".into());
        let prefix = ParentRequestPrefix::capture(&context, &model, "auto", 20_000, vec![
            json!({"role":"system","content":"parent"}),
            json!({"role":"user","content":format!("【执行输出 (v3)】\noutput_id: {id}\n{raw}")}),
            json!({"role":"user","content":format!("【执行输出 (v3)】\noutput_id: {read}\npart of another receipt")}),
        ]).unwrap();
        let with_prefix = collect_execution_review_evidence(&db, "s", start, Some(&delivery), Some(&prefix));
        assert_eq!(with_prefix.full, digest);
        assert_eq!(with_prefix.recent_refs, preview);
        let compact = with_prefix.compact.unwrap();
        assert!(compact.contains(&format!("output_id={id}: 见前缀回执原文")));
        assert!(compact.contains(&format!("output_id={read}: cited file")));
        assert!(compact.find(&format!("output_id={read}")).unwrap() < compact.find(&format!("output_id={id}")).unwrap());
        assert_eq!(compact.matches(&format!("output_id={read}")).count(), 1);
        assert!(!compact.contains("HTTP/1.1 302 Found"));
        assert!(compact.len() < digest.len());
        // 长任务的早期 pipeline 只能保留元数据，不把旧正文自动灌入摘要。
        for step in 42..=65 {
            put(&db, "s", step, &(Utc::now() + chrono::Duration::seconds(step)).to_rfc3339(), Some("local_file"), "succeeded", "new receipt");
        }
        let later = collect_execution_evidence_digest(&db, "s", start).unwrap();
        assert!(later.contains(&id) && later.contains("tool=pipeline"));
        assert!(!later.contains("HTTP/1.1 302 Found"));
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn long_task_keeps_early_execution_receipt_without_claiming_it_is_valid() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        let older_task = put(
            &mock.db, "s", 1, "2026-10-14T23:00:00Z",
            Some("local_shell"), "succeeded", "OLD_TASK_MUST_NOT_SHOW",
        );
        let early = put(
            &mock.db, "s", 2, "2026-10-15T01:00:00Z",
            Some("local_shell"), "failed", "PACKAGE_CHECK_FAILED_DO_NOT_INFER_PASS",
        );
        let _other_session = put(
            &mock.db, "other", 1, "2026-10-15T01:30:00Z",
            Some("local_shell"), "succeeded", "OTHER_SESSION",
        );
        // 大量后续工具回执会挤掉原先最近 15 条中的早期验证。
        for step in 3..=25 {
            let at = format!("2026-10-15T02:{:02}:00Z", step);
            put(&mock.db, "s", step, &at, Some("local_file"), "succeeded", "newer tool receipt");
        }
        let start = chrono::DateTime::parse_from_rfc3339("2026-10-15T00:00:00Z")
            .unwrap().with_timezone(&chrono::Utc);
        let digest = collect_execution_evidence_digest(&mock.db, "s", start).unwrap();
        assert!(digest.contains(&early), "{digest}");
        assert!(digest.contains("status=failed"), "{digest}");
        assert!(digest.contains("长任务早期 shell 回执补充索引"), "{digest}");
        assert!(digest.contains("非验证通过证明"), "{digest}");
        assert!(!digest.contains(&older_task), "{digest}");
        assert!(!digest.contains("PACKAGE_CHECK_FAILED_DO_NOT_INFER_PASS"),
            "earlier raw output must stay behind explicit output_id lookup, not leak into digest");
        let content = read_review_step_output(
            &mock.db, "s", &json!({"output_id": early}), start
        ).unwrap();
        assert!(content.contains("PACKAGE_CHECK_FAILED_DO_NOT_INFER_PASS"));
    }

    #[tokio::test]
    async fn finish_trace_is_not_a_list_of_its_own_prior_rejections() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        let proof = put(
            &mock.db,
            "s",
            1,
            "2026-10-15T01:00:00Z",
            Some("local_shell"),
            "succeeded",
            "$ rg permission src\nsrc/auth.rs:10: permission_check()",
        );
        for step in 2..=22 {
            put(
                &mock.db,
                "s",
                step,
                "2026-10-15T02:00:00Z",
                Some("finish"),
                "finish_challenged",
                "HISTORIC_REJECTION: 必须先通过终审才能提交",
            );
        }
        put(
            &mock.db,
            "s",
            23,
            "2026-10-15T03:00:00Z",
            Some("wait_jobs"),
            "succeeded",
            "PLAN_SCORE_81",
        );
        put(
            &mock.db,
            "s",
            24,
            "2026-10-15T04:00:00Z",
            None,
            "failed",
            "UNCLASSIFIED_CONTROL",
        );
        let digest = collect_execution_evidence_digest(&mock.db, "s", chrono::DateTime::UNIX_EPOCH).unwrap();
        assert!(
            digest.contains("permission_check") && digest.contains(&proof),
            "{digest}"
        );
        assert!(!digest.contains("HISTORIC_REJECTION") && !digest.contains("PLAN_SCORE_81"));
        assert!(!digest.contains("UNCLASSIFIED_CONTROL"));
        assert!(digest.contains("不代表此前未取证"));
        assert!(
            collect_step_trace_digest(&mock.db, "s")
                .unwrap()
                .contains("HISTORIC_REJECTION"),
            "原始审计用途仍可查询历史流程"
        );
    }

    #[tokio::test]
    async fn evidence_restores_spilled_body_and_pages_only_owned_outputs() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        let body = mock.root.join("synthetic-output.log");
        std::fs::write(&body, "CODE_PROOF: permission_check()\nTAIL_EVIDENCE").unwrap();
        let marker = format!("[[spilled_to_disk:{}]]", body.display());
        let id = put(
            &mock.db,
            "s",
            1,
            "2026-10-15T01:00:00Z",
            Some("local_shell"),
            "succeeded",
            &marker,
        );
        let digest = collect_execution_evidence_digest(&mock.db, "s", chrono::DateTime::UNIX_EPOCH).unwrap();
        assert!(digest.contains("CODE_PROOF") && !digest.contains("spilled_to_disk"));
        let page: serde_json::Value = serde_json::from_str(
            &read_review_step_output(
                &mock.db,
                "s",
                &json!({"output_id":id,"offset":0,"limit":10}), chrono::DateTime::UNIX_EPOCH,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(page["content"], "CODE_PROOF");
        assert_eq!(page["has_more"], true);
        let page: serde_json::Value = serde_json::from_str(
            &read_review_step_output(
                &mock.db,
                "s",
                &json!({"output_id":id,"offset":10,"limit":100}), chrono::DateTime::UNIX_EPOCH,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(page["content"].as_str().unwrap().contains("TAIL_EVIDENCE"));
        assert_eq!(page["has_more"], false);
        assert!(
            read_review_step_output(&mock.db, "other-session", &json!({"output_id":id}), chrono::DateTime::UNIX_EPOCH).is_err()
        );
        assert!(
            read_review_step_output(&mock.db, "s", &json!({"output_id":id,"offset":"wrong"}), chrono::DateTime::UNIX_EPOCH)
                .is_err()
        );
    }

    #[tokio::test]
    async fn evidence_window_reports_older_records_without_showing_broken_blob_markers() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        for step in 0..17 {
            put(
                &mock.db,
                "s",
                step,
                "2026-10-15T01:00:00Z",
                Some("local_file"),
                "succeeded",
                "[[cas_blob:invalid-fixture-marker]]",
            );
        }
        let digest = collect_execution_evidence_digest(&mock.db, "s", chrono::DateTime::UNIX_EPOCH).unwrap();
        assert!(digest.contains("has_more=true") && digest.contains("正文暂不可读取"));
        assert!(!digest.contains("[[cas_blob:"));
    }

    #[tokio::test]
    async fn trace_uses_timestamps_and_keeps_failed_commands_and_source_text() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        put(
            &mock.db,
            "s",
            99,
            "2026-10-15T01:00:00Z",
            Some("read_file"),
            "succeeded",
            "OLDER_PROOF",
        );
        put(
            &mock.db,
            "s",
            1,
            "2026-10-15T02:00:00Z",
            Some("local_shell"),
            "failed",
            "NEW_COMPILE_FAILURE: rustc error",
        );
        put(
            &mock.db,
            "s",
            2,
            "2026-10-15T03:00:00Z",
            Some("local_file"),
            "succeeded",
            "SOURCE_TEXT: 此函数返回‘终审未通过’，不是流程回执",
        );
        let digest = collect_execution_evidence_digest(&mock.db, "s", chrono::DateTime::UNIX_EPOCH).unwrap();
        assert!(digest.find("OLDER_PROOF").unwrap() < digest.find("NEW_COMPILE_FAILURE").unwrap());
        assert!(digest.contains("failed") && digest.contains("SOURCE_TEXT"));
    }
    #[tokio::test]
    async fn evidence_scope_follows_task_start_across_new_tasks_and_resume() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        let start = chrono::DateTime::parse_from_rfc3339("2026-10-16T02:00:00.000200Z").unwrap().with_timezone(&Utc);
        for step in 0..20 {
            put(&mock.db, "scope", step, "2026-10-16T01:00:00Z", Some("local_shell"), "succeeded", "OLD_TASK_LICENSE");
        }
        put(&mock.db, "scope", 90, "2026-10-16T02:00:00.000100Z", Some("local_shell"), "succeeded", "PREVIOUS_TASK_BOUNDARY");
        let first = put(&mock.db, "scope", 0, "2026-10-16T10:00:00.000200+08:00", Some("local_shell"), "succeeded", "CURRENT_LOG_PROOF");
        let digest = collect_execution_evidence_digest(&mock.db, "scope", start).unwrap();
        assert!(digest.contains("CURRENT_LOG_PROOF") && digest.contains(&first));
        assert!(!digest.contains("OLD_TASK_LICENSE") && !digest.contains("PREVIOUS_TASK_BOUNDARY"));
        assert!(digest.contains("has_more=false"), "旧任务不应占用当前任务窗口: {digest}");
        // 同一任务续跑仍用原起点，即使步骤号重置，也保留停止前证据。
        put(&mock.db, "scope", 0, "2026-10-16T03:00:00Z", Some("local_file"), "succeeded", "RESUMED_PROOF");
        let resumed = collect_execution_evidence_digest(&mock.db, "scope", start).unwrap();
        assert!(resumed.contains("CURRENT_LOG_PROOF") && resumed.contains("RESUMED_PROOF"));
        let next = chrono::DateTime::parse_from_rfc3339("2026-10-16T04:00:00Z").unwrap().with_timezone(&Utc);
        let empty = collect_execution_evidence_digest(&mock.db, "scope", next).unwrap();
        assert!(empty.contains("尚无可索引"));
        assert!(!empty.contains("CURRENT_LOG_PROOF") && !empty.contains("RESUMED_PROOF"));
        let reference: serde_json::Value = serde_json::from_str(&read_review_step_output(
            &mock.db, "scope", &json!({"output_id":first}), next,
        ).unwrap()).unwrap();
        assert_eq!(reference["source"]["relation"], "historical_reference");
        assert!(reference["content"].as_str().unwrap().contains("CURRENT_LOG_PROOF"));
        assert!(collect_step_trace_digest(&mock.db, "scope").unwrap().contains("OLD_TASK_LICENSE"));
    }

    #[tokio::test]
    async fn reviewer_search_finds_middle_errors_and_reports_coverage_and_ownership() {
        let mock = MockReviewer::new(vec![json!({})]).await;
        let start = chrono::DateTime::parse_from_rfc3339("2026-10-16T02:00:00Z").unwrap().with_timezone(&Utc);
        let body = format!("{}\nBEFORE_ERROR\nE11000 alipay hash:123\nBETWEEN_ERRORS\nE11000 tenpay hash:null\nAFTER_ERROR\n{}", "ordinary log\n".repeat(1000), "ordinary tail\n".repeat(1000));
        let file = mock.root.join("large-log.txt");
        std::fs::write(&file, &body).unwrap();
        let id = put(&mock.db, "search", 1, "2026-10-16T03:00:00Z", Some("local_shell"), "succeeded", &format!("[[spilled_to_disk:{}]]", file.display()));
        let search = |request| serde_json::from_str::<serde_json::Value>(&search_review_step_output(
            &mock.db, "search", &request, start,
        ).unwrap()).unwrap();
        let narrow = search(json!({"output_id":id,"pattern":"tenpay","context_lines":1}));
        assert_eq!(narrow["total_matches"], 1);
        assert_eq!(narrow["source"]["relation"], "current_task");
        assert!(narrow["matches"][0]["line_number"].as_u64().unwrap() > 1000);
        let snippet = narrow["matches"][0]["snippet"].as_str().unwrap();
        assert!(snippet.contains("BETWEEN_ERRORS") && snippet.contains("hash:null") && snippet.contains("AFTER_ERROR"));
        let limited = search(json!({"output_id":id,"pattern":"e11000","context_lines":0,"max_matches":1}));
        assert_eq!(limited["total_matches"], 2);
        assert_eq!(limited["returned_matches"], 1);
        assert_eq!(limited["has_more"], true);
        assert_eq!(limited["search_complete"], true);
        assert_eq!(limited["search_scope"], "persisted_output");
        let absent = search(json!({"output_id":id,"pattern":"ABSENT"}));
        assert_eq!(absent["total_matches"], 0);
        assert_eq!(absent["has_more"], false);
        assert!(search_review_step_output(&mock.db,"other-session",&json!({"output_id":id,"pattern":"E11000"}),start).is_err());
        assert!(search_review_step_output(&mock.db,"search",&json!({"output_id":id,"pattern":"  "}),start).is_err());
        let historical: serde_json::Value = serde_json::from_str(&search_review_step_output(&mock.db,"search",
            &json!({"output_id":id,"pattern":"E11000"}), start + chrono::Duration::hours(2),
        ).unwrap()).unwrap();
        assert_eq!(historical["source"]["relation"], "historical_reference");
    }

}
