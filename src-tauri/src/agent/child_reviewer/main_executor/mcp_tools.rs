use crate::agent::execution::runtime::ExecutionConfig;
use crate::agent::mcp::{McpClient, PluginRegistry, RegisteredKind};
use crate::agent::mcp_catalog::fingerprint;
use crate::db::DbState;
use serde_json::Value;
use std::sync::Arc;

pub(super) fn parent_run(db: &DbState, id: &str) -> Result<String, String> {
    db.reader()?.query_row(
        "SELECT parent_run_id FROM agent_child_runs WHERE id=?1 AND kind='review'",
        [id],
        |row| row.get(0),
    ).map_err(|error| format!("无法确认审查的父任务：{error}"))
}

fn active_connection(db: &DbState, kind: Option<RegisteredKind>, client: &McpClient) -> bool {
    match kind {
        Some(RegisteredKind::ManagedDb) => crate::commands::mcp::enabled_mcp_config(db, &client.config.name)
            .is_ok_and(|saved| fingerprint(&saved) == fingerprint(&client.config)),
        Some(RegisteredKind::Yaml) => true,
        _ => false,
    }
}

fn definitions(client: &McpClient) -> Vec<crate::agent::mcp::McpToolDef> {
    crate::agent::mcp_catalog::cached_tools(&client.config)
        .unwrap_or_else(|| client.last_known_tools())
}

pub(crate) fn menu(
    db: &DbState,
    registry: &PluginRegistry,
    id: &str,
    execution: &ExecutionConfig,
) -> (String, String) {
    if crate::agent::review_tools::forensic_budget() == 0 {
        return Default::default();
    }
    let Ok(parent) = parent_run(db, id)
        .and_then(|parent| crate::agent::execution::runtime::config(db, &parent))
    else { return Default::default(); };
    let mut entries = Vec::new();
    for (plugin, client) in &registry.clients {
        if !active_connection(db, registry.classify(plugin), client) {
            continue;
        }
        for tool in definitions(client) {
            let name = format!("{plugin}/{}", tool.name);
            let key = name.to_ascii_lowercase();
            if parent.permits(&key) && execution.permits(&key) {
                entries.push((name, tool.schema));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if entries.is_empty() {
        return Default::default();
    }
    let index = entries
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let definitions = entries
        .into_iter()
        .map(|(name, schema)| format!("- {name} 参数 {schema}"))
        .collect::<Vec<_>>()
        .join("\n");
    (
        index,
        format!(
            "\n【继承的 MCP 工具】可直接或并行调用，仍受父任务和本审查的工具范围限制；有副作用的操作仍受父任务审批、目录约束和工具服务自身权限限制。相对路径由 MCP 服务解释，workspace:// 和 session-tmp:// 显式映射本机路径。需要看图时优先请求内嵌位图，可省略仅用于另存的可选路径。图片随下一轮请求发送，路径或链接本身不代表看过图片。\n{definitions}"
        ),
    )
}

pub(super) async fn resolve(
    db: &DbState,
    registry: &tokio::sync::Mutex<PluginRegistry>,
    parent_run: &str,
    name: &str,
) -> Result<(Arc<McpClient>, String), String> {
    let (plugin, tool) = name
        .split_once('/')
        .ok_or("MCP 取证须指定插件名/工具名。")?;
    let (client, kind) = {
        let registry = registry.lock().await;
        let client = registry.get(plugin)
            .ok_or_else(|| format!("MCP 插件 {plugin} 当前未连接；本次未执行。"))?;
        (client, registry.classify(plugin))
    };
    if !crate::agent::execution::runtime::config(db, parent_run)?
        .permits(&name.to_ascii_lowercase())
    {
        return Err(format!("父任务执行配置未允许 MCP 工具 {name}；本次未执行。"));
    }
    if !active_connection(db, kind, &client) || !definitions(&client).iter().any(|item| item.name == tool) {
        return Err(format!("当前 MCP 连接或目录无法确认工具 {name}；本次未执行。"));
    }
    Ok((client, tool.into()))
}

// Each review dispatch owns its own queue and evidence, including successful
// branches of a partially failed parallel call.
pub(super) struct Media {
    pub(super) pending: crate::agent::tools::view_image::PendingImageQueue,
    raw: std::sync::Mutex<Vec<Value>>,
}

impl Media {
    pub(super) fn new(pending: &crate::agent::tools::view_image::PendingImageQueue) -> Self {
        Self {
            pending: pending.clone(),
            raw: Default::default(),
        }
    }

    pub(super) fn into_view(self) -> Option<Value> {
        crate::agent::dispatcher::mcp_raw_results_view(
            self.raw.into_inner().unwrap_or_else(|e| e.into_inner()),
        )
    }
}

pub(super) async fn call(
    media: &Media,
    client: &McpClient,
    session: &str,
    tool: &str,
    params: Value,
) -> Result<String, String> {
    let value = client
        .call_tool_for_session(Some(session), tool, params.clone())
        .await
        .inspect_err(|error| { client.observe_roots(session, tool, error); })?;
    if value["isError"] == true {
        let mut output = crate::agent::dispatcher::format_mcp_model_output(&value);
        client.annotate_tool_error(session, tool, &mut output);
        return Err(output);
    }
    if value["content"].as_array().is_some_and(|blocks| {
        blocks.iter().any(|block| {
            crate::agent::tools::view_image::image_reference(block)
                || block["type"] == "image"
                || (block["type"] == "resource" && block["resource"]["blob"].is_string())
        })
    }) {
        use crate::agent::dispatcher::{
            append_mcp_raw_results, format_mcp_model_output, mcp_raw_result_view,
        };
        let mut output = format_mcp_model_output(&value);
        let plugin = &client.config.name;
        crate::agent::tools::view_image::enqueue_mcp_images(
            &value,
            plugin,
            tool,
            &media.pending,
            &mut output,
        );
        let view = mcp_raw_result_view(plugin, tool, &params, &value);
        append_mcp_raw_results(
            &mut media.raw.lock().unwrap_or_else(|e| e.into_inner()),
            Some(&view),
        );
        return Ok(output);
    }
    // Keep the existing JSON shape for ordinary structured review evidence.
    serde_json::to_string(&value).map_err(|error| error.to_string())
}
