//! Reopen the saved MCP result, without re-running its tool or resolving external references.
use super::{inline_blocks, PendingImageQueue};
use crate::agent::{context::receipt_refs, dispatcher, run_trace};
use crate::db::DbState;
use chrono::{DateTime, Utc};
use serde_json::Value;

pub(crate) const HEADLESS_HINT: &str = r#"可用 {"tool":"view_image","output_id":"原回执编号","image_indices":[0,2]} 回看 MCP 内嵌图，单张用 image_index，按保存顺序从 0 编号，省略编号看全部。历史图片仅下一轮可见，不能证明当前画面。"#;

fn selection(params: &Value) -> Result<Option<Vec<usize>>, String> {
    let index = |value: &Value| {
        value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| "图片编号从 0 开始，请使用非负整数。".to_owned())
    };
    match (params.get("image_index"), params.get("image_indices")) {
        (None, None) => Ok(None),
        (Some(value), None) => Ok(Some(vec![index(value)?])),
        (None, Some(Value::Array(values))) if !values.is_empty() => {
            let mut seen = std::collections::BTreeSet::new();
            let mut indices = Vec::new();
            for value in values {
                let n = index(value)?;
                if seen.insert(n) {
                    indices.push(n);
                }
            }
            Ok(Some(indices))
        }
        (None, Some(_)) => {
            Err("image_indices 需要非空编号数组，如 [0,2]。省略编号可看全部。".into())
        }
        _ => Err("请选择 image_index 或 image_indices 其中一种。".into()),
    }
}

pub(super) fn replay(
    params: &Value,
    pending: &PendingImageQueue,
    load: impl FnOnce(&str) -> Result<(String, Value), String>,
) -> Result<String, String> {
    if ["path", "file", "file_path"]
        .iter()
        .any(|k| !params[*k].is_null())
    {
        return Err("path 和 output_id 是不同图片来源，请只指定一个。".into());
    }
    let id = params["output_id"]
        .as_str()
        .and_then(receipt_refs::clean_id)
        .ok_or("view_image.output_id 需要原 MCP 步骤的非空回执编号。")?;
    let requested = selection(params)?;
    let (raw, source) = load(id)?;
    let envelope = serde_json::from_str::<Value>(&raw)
        .ok()
        .filter(dispatcher::is_mcp_raw_results_view)
        .ok_or(
            "此 output_id 没有保存 MCP 原始结果。请使用原 MCP 调用的 output_id 或可读图片的 path。",
        )?;
    drop(raw);
    let mut images = Vec::new();
    let mut skipped = Vec::new();
    for (item_number, item) in envelope["items"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let result = &item["result"];
        if result["isError"] == true {
            continue;
        }
        let plugin = item["plugin"].as_str().unwrap_or("?");
        let tool = item["tool"].as_str().unwrap_or("?");
        for (block, decoded) in inline_blocks(result) {
            match decoded {
                Ok(url) => {
                    let index = images.len();
                    let label = format!("【历史 MCP 图片】output_id={id} image_index={index} 保存于 {}，{plugin}/{tool} 回执项 {} 内容块 {block}。仅为历史资料，不能证明当前画面。", source["created_at"].as_str().unwrap_or("未知时间"),item_number+1);
                    images.push((label, url));
                }
                Err(reason) => skipped.push(format!(
                    "回执项 {} 内容块 {block}：{reason}",
                    item_number + 1
                )),
            }
        }
    }
    let total = images.len();
    if total == 0 {
        return Err(format!(
            "此回执没有可回看的成功 MCP 内嵌位图。{}未读取路径或链接，也未重新调用工具。",
            skipped.join("；")
        ));
    }
    let mut selected = if let Some(indices) = requested {
        if let Some(n) = indices.iter().find(|&&n| n >= total) {
            return Err(format!(
                "image_index={n} 越界，有效图片编号为 0 至 {}。本次选择未入队。",
                total - 1
            ));
        }
        indices
            .into_iter()
            .map(|n| std::mem::take(&mut images[n]))
            .collect::<Vec<_>>()
    } else {
        images
    };
    let count = selected.len();
    pending
        .lock()
        .map_err(|_| "图片暂存队列不可用")?
        .append(&mut selected);
    let skipped = if skipped.is_empty() {
        String::new()
    } else {
        format!("已跳过 {}。", skipped.join("；"))
    };
    Ok(format!("原回执有 {total} 张有效内嵌图片，已按选择将 {count} 张排入下一次模型调用。仅当轮可见，未重跑 MCP。{skipped}\nsource={source}"))
}

/// Reviewers resolve the parent or a registered descendant via the same tree
/// as read_step_output. A caller cannot supply an arbitrary session.
pub(crate) fn review(
    db: &DbState,
    session: &str,
    parent_run: Option<&str>,
    params: &Value,
    since: Option<DateTime<Utc>>,
    pending: &PendingImageQueue,
) -> Result<String, String> {
    let authorized = match params.get("run_id") {
        None => session.to_owned(),
        Some(value) => {
            let run = value
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .ok_or("run_id 需要非空字符串")?;
            crate::agent::reviewer_gatekeeper::review_run_session(
                db,
                parent_run.ok_or("未绑定父任务，无法核对后代回执归属。")?,
                run,
            )?
        }
    };
    let since = match since {
        Some(start) => Some(start),
        None => crate::agent::checkpoint::load_checkpoint(db, session)?
            .and_then(|cp| cp.task_started_at),
    };
    replay(params, pending, |id| {
        let raw = run_trace::get_step_output(db, &authorized, id)?;
        let mut source = run_trace::saved_output_source(db, &authorized, id)?;
        if let Some(start) = since {
            source = run_trace::source_for_task(source, start);
        }
        Ok((raw, source))
    })
}

/// Legacy reviewers have no SandwichContext. Keep the transient image parts
/// separate from messages persisted in their checkpoint.
pub(crate) fn headless(
    db: &DbState,
    session: &str,
    parent_run: Option<&str>,
    request: &Value,
    since: Option<DateTime<Utc>>,
    next: &mut Vec<Value>,
) -> String {
    let pending = PendingImageQueue::default();
    let params = request.get("params").unwrap_or(request);
    match review(db, session, parent_run, params, since, &pending) {
        Err(error) => format!("图片未入队：{error}"),
        Ok(text) => {
            for (label, url) in pending.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
                next.push(serde_json::json!({"role":"user","content":[
                    {"type":"text","text":label},
                    {"type":"image_url","image_url":{"url":url}}
                ]}));
            }
            text
        }
    }
}
