use crate::agent::mcp::{McpClient, PluginConfig};
use crate::agent::mcp_catalog::{
    invalidate_plugin, restore_catalog, save_catalog, status as catalog_status, McpCatalogStatus,
};
use crate::db::DbState;
use crate::llm::ModelConfig;
use chrono::Utc;
use reqwest::Url;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::State;
use uuid::Uuid;

// ==================== MCP PLUGIN STRUCTS & HELPERS ====================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPluginRow {
    pub id: String,
    pub name: String,
    pub command: String,
    pub url: Option<String>,
    pub has_bearer_token: bool,
    pub header_names: Vec<String>,
    pub args: Vec<String>,
    pub env: std::collections::HashMap<String, String>,
    pub capability_card: String,
    pub enabled: bool,
    pub created_at: String,
    /// 最近一次握手成功时间（ISO8601），空=从未成功过
    pub last_ok_at: String,
    /// 最近一次握手/启动失败原因，空=最近没失败
    pub last_error: String,
    /// 最近一次握手发现的工具数，-1=未知
    pub tool_count: i64,
}

/// Agent Runtime 直接读取的插件配置。SQLite 中的 enabled 标志优先于同名 YAML。
#[derive(Debug, Clone)]
pub struct ManagedMcpPlugin {
    pub config: PluginConfig,
    pub enabled: bool,
}

pub(crate) fn scan_yaml_plugins() -> Vec<PluginConfig> {
    let mut list = Vec::new();
    let search_paths = vec![
        std::path::PathBuf::from("plugins"),
        std::path::PathBuf::from("../plugins"),
        std::path::PathBuf::from("../../plugins"),
    ];
    for dir in search_paths {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("yaml")
                    || path.extension().and_then(|e| e.to_str()) == Some("yml")
                {
                    if let Ok(content) = std::fs::read_to_string(&path) {
                        if let Ok(config) = serde_yaml::from_str::<PluginConfig>(&content) {
                            if !list.iter().any(|c: &PluginConfig| c.name == config.name) {
                                list.push(config);
                            }
                        }
                    }
                }
            }
        }
    }
    list
}

pub fn load_managed_mcp_plugins(db: &DbState) -> Result<Vec<ManagedMcpPlugin>, String> {
    let mut map: std::collections::HashMap<String, ManagedMcpPlugin> =
        std::collections::HashMap::new();

    // 1. 先扫描 YAML 本地文件插件（默认启用）
    for config in scan_yaml_plugins() {
        let name = config.name.clone();
        map.insert(
            name,
            ManagedMcpPlugin {
                config,
                enabled: true,
            },
        );
    }

    // 2. 再读取 SQLite 数据库中的插件（数据库优先覆盖 enabled 状态与 capability_card）
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT name, command, args, env, capability_card, enabled, url, headers FROM mcp_plugins ORDER BY created_at ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            let name: String = row.get(0)?;
            let command: String = row.get(1)?;
            let args_json: String = row.get(2)?;
            let env_json: String = row.get(3)?;
            let capability_card: String = row.get::<_, Option<String>>(4)?.unwrap_or_default();
            let enabled = row.get::<_, i64>(5)? == 1;
            let url: String = row.get::<_, Option<String>>(6)?.unwrap_or_default();
            let headers_json: String = row.get::<_, Option<String>>(7)?.unwrap_or_default();
            Ok((
                name,
                command,
                args_json,
                env_json,
                capability_card,
                enabled,
                url,
                headers_json,
            ))
        })
        .map_err(|e| e.to_string())?;

    for row in rows.flatten() {
        let (name, command, args_json, env_json, capability_card, enabled, url, headers_json) = row;
        let card_opt = if capability_card.trim().is_empty() {
            None
        } else {
            Some(capability_card.trim().to_string())
        };
        let url_opt = if url.trim().is_empty() {
            None
        } else {
            Some(url.trim().to_string())
        };
        let headers: std::collections::HashMap<String, String> =
            serde_json::from_str(&headers_json).unwrap_or_default();
        if let Some(existing) = map.get_mut(&name) {
            existing.enabled = enabled;
            if !command.is_empty() {
                existing.config.command = command;
            }
            if url_opt.is_some() {
                // DB 的原生 HTTP 配置优先于同名 YAML 的传输层定义
                existing.config.url = url_opt.clone();
                existing.config.headers = headers.clone();
            }
            if card_opt.is_some() {
                existing.config.capability_card = card_opt;
            }
        } else {
            map.insert(
                name.clone(),
                ManagedMcpPlugin {
                    config: PluginConfig {
                        name,
                        command,
                        args: serde_json::from_str(&args_json).unwrap_or_default(),
                        url: url_opt,
                        headers,
                        env: serde_json::from_str(&env_json).unwrap_or_default(),
                        capability_card: card_opt,
                    },
                    enabled,
                },
            );
        }
    }

    let mut plugins: Vec<ManagedMcpPlugin> = map.into_values().collect();
    plugins.sort_by(|a, b| a.config.name.cmp(&b.config.name));
    Ok(plugins)
}

/// 健康三列索引（name → last_ok_at/last_error/tool_count），查询失败回空表不致命。
fn plugin_health_map(
    db: &DbState,
) -> std::collections::HashMap<String, (String, String, i64)> {
    let Ok(conn) = db.0.lock() else { return Default::default() };
    let Ok(mut stmt) =
        conn.prepare("SELECT name, last_ok_at, last_error, tool_count FROM mcp_plugins")
    else {
        return Default::default();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            (
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ),
        ))
    }) else {
        return Default::default();
    };
    rows.flatten().collect()
}

pub(crate) fn enabled_mcp_config(db: &DbState, name: &str) -> Result<PluginConfig, String> {
    load_managed_mcp_plugins(db)?
        .into_iter()
        .find(|plugin| plugin.enabled && plugin.config.name == name)
        .map(|plugin| plugin.config)
        .ok_or_else(|| format!("未找到已启用的 MCP 插件: {}", name))
}

// ==================== MCP TAURI COMMANDS ====================

#[tauri::command]
pub async fn get_mcp_plugins(state: State<'_, DbState>) -> Result<Vec<McpPluginRow>, String> {
    let managed = load_managed_mcp_plugins(state.inner())?;
    // 健康三列按 name 单独拉一张索引（避免改 load_managed 的返回形状波及调用方）
    let health = plugin_health_map(state.inner());
    for plugin in managed.iter().filter(|plugin| plugin.enabled) {
        restore_catalog(state.inner(), &plugin.config);
    }
    let rows = managed
        .into_iter()
        .map(|m| McpPluginRow {
            id: format!("mcp-{}", m.config.name),
            name: m.config.name.clone(),
            command: if let Some(ref url) = m.config.url {
                format!("HTTP直连: {}", url)
            } else {
                m.config.command.clone()
            },
            args: m.config.args.clone(),
            url: m.config.url.clone(),
            has_bearer_token: m.config.headers.iter().any(|(key, value)| {
                key.eq_ignore_ascii_case("authorization") && value.starts_with("Bearer ")
            }),
            header_names: editable_header_names(&m.config.headers),
            env: m.config.env.clone(),
            capability_card: m
                .config
                .capability_card
                .clone()
                .or_else(|| crate::agent::mcp_catalog::cached_capability_card(&m.config))
                .unwrap_or_default(),
            enabled: m.enabled,
            created_at: if m.config.url.is_some() {
                "远程 HTTP/SSE".to_string()
            } else {
                "本地 stdio 进程".to_string()
            },
            last_ok_at: health.get(&m.config.name).map(|h| h.0.clone()).unwrap_or_default(),
            last_error: health.get(&m.config.name).map(|h| h.1.clone()).unwrap_or_default(),
            tool_count: crate::agent::mcp_catalog::tool_count(&m.config)
                .map(|count| count as i64)
                .or_else(|| health.get(&m.config.name).map(|h| h.2)).unwrap_or(-1),
        })
        .collect();
    Ok(rows)
}

pub(crate) fn editable_header_names(headers: &std::collections::HashMap<String, String>) -> Vec<String> {
    let mut names: Vec<_> = headers.iter()
        .filter(|(name, value)| !name.eq_ignore_ascii_case("authorization") || !value.starts_with("Bearer "))
        .map(|(name, _)| name.clone())
        .collect();
    names.sort_unstable();
    names
}

pub(crate) fn apply_mcp_header_edits(
    headers: &mut std::collections::HashMap<String, String>,
    updates: Vec<(String, String)>,
    removals: Vec<String>,
    bearer_token: Option<&str>,
) -> Result<(), String> {
    let token = bearer_token.map(str::trim).filter(|value| !value.is_empty());
    let mut seen = std::collections::HashSet::new();
    for name in removals {
        headers.retain(|key, _| !key.eq_ignore_ascii_case(&name));
    }
    for (name, value) in updates {
        let name = name.trim();
        let parsed = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| "请求头名称无效，请使用类似 X-API-Key 的名称")?;
        if !seen.insert(parsed.clone()) || (parsed == reqwest::header::AUTHORIZATION && token.is_some()) {
            return Err(format!("请求头 {name} 重复填写，Authorization 只需在一处设置"));
        }
        reqwest::header::HeaderValue::from_str(&value)
            .map_err(|_| format!("请求头 {name} 的值无效，请使用单行内容"))?;
        headers.retain(|key, _| !key.eq_ignore_ascii_case(name));
        headers.insert(name.to_owned(), value);
    }
    if let Some(token) = token {
        let value = format!("Bearer {token}");
        reqwest::header::HeaderValue::from_str(&value).map_err(|_| "访问令牌必须是单行内容")?;
        headers.retain(|key, _| !key.eq_ignore_ascii_case("authorization"));
        headers.insert("Authorization".into(), value);
    }
    Ok(())
}

#[cfg(test)]
mod draft_header_tests {
    use super::*;

    #[test]
    fn edits_headers_independently_and_preserves_unedited_values() {
        let mut headers = std::collections::HashMap::from([
            ("X-API-Key".into(), "original".into()),
            ("Authorization".into(), "Bearer saved".into()),
            ("X-Old".into(), "remove-me".into()),
        ]);
        apply_mcp_header_edits(
            &mut headers,
            vec![("x-api-key".into(), "new".into()), ("X-Workspace".into(), "team".into())],
            vec!["x-old".into()],
            None,
        ).unwrap();
        assert_eq!(headers.len(), 3);
        assert_eq!(headers["x-api-key"], "new");
        assert_eq!(headers["X-Workspace"], "team");
        assert_eq!(headers["Authorization"], "Bearer saved");
        assert_eq!(editable_header_names(&headers), ["X-Workspace", "x-api-key"]);
    }

    #[test]
    fn rejects_case_insensitive_duplicates_and_two_authorization_values() {
        let mut headers = std::collections::HashMap::new();
        assert!(apply_mcp_header_edits(
            &mut headers, vec![("X-Key".into(), "1".into()), ("x-key".into(), "2".into())],
            vec![], None,
        ).is_err());
        assert!(apply_mcp_header_edits(
            &mut headers, vec![("authorization".into(), "Basic test".into())], vec![], Some("token"),
        ).is_err());
    }
}

/// Test the draft configuration, or save a remote draft. A test only performs
/// the MCP handshake and tool discovery. It does not generate a capability card.
#[tauri::command]
pub async fn configure_mcp_draft(
    app: tauri::AppHandle,
    state: State<'_, DbState>,
    name: String,
    remote_url: Option<String>,
    bearer_token: Option<String>,
    custom_headers: Option<Vec<(String, String)>>,
    removed_headers: Option<Vec<String>>,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<std::collections::HashMap<String, String>>,
    capability_card: Option<String>,
    save: bool,
    editing: bool,
) -> Result<usize, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("请填写插件名称".into());
    }
    let url = remote_url.map(|url| {
        let parsed = Url::parse(url.trim()).map_err(|_| "请输入有效的 HTTP 或 HTTPS 地址")?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none()
            || !parsed.username().is_empty() || parsed.password().is_some()
        {
            return Err("请输入有效的 HTTP 或 HTTPS 地址");
        }
        Ok(parsed.to_string())
    }).transpose()?;
    let existing = load_managed_mcp_plugins(state.inner())?.into_iter()
        .find(|plugin| plugin.config.name == name);
    if !editing && existing.is_some() {
        return Err("该名称已存在，请从列表打开原配置编辑".into());
    }
    let mut headers = existing.as_ref().map(|plugin| plugin.config.headers.clone()).unwrap_or_default();
    if let Some(previous_url) = existing.as_ref().and_then(|plugin| plugin.config.url.as_deref()) {
        let previous = Url::parse(previous_url).ok().map(|url| url.origin());
        let next = url.as_deref().and_then(|url| Url::parse(url).ok()).map(|url| url.origin());
        if previous != next && !headers.is_empty() {
            return Err("此配置已有认证信息。请用新的插件名称添加不同来源的服务。".into());
        }
    }
    apply_mcp_header_edits(&mut headers, custom_headers.unwrap_or_default(), removed_headers.unwrap_or_default(), bearer_token.as_deref())?;
    let config = PluginConfig {
        name: name.clone(), command: command.unwrap_or_default(), args: args.unwrap_or_default(),
        url, headers, env: env.unwrap_or_default(), capability_card,
    };
    if config.url.is_none() && config.command.trim().is_empty() {
        return Err("请填写本地启动命令".into());
    }
    if save {
        let url = config.url.as_deref().ok_or("仅远程配置使用此保存入口")?;
        let connection_changed = existing.as_ref().is_some_and(|plugin| {
            plugin.config.url != config.url || plugin.config.headers != config.headers
        });
        let headers = serde_json::to_string(&config.headers).map_err(|error| error.to_string())?;
        let conn = state.0.lock().map_err(|error| error.to_string())?;
        let changed = if editing {
            conn.execute(
                "UPDATE mcp_plugins SET
                 last_ok_at=CASE WHEN ?5 THEN '' ELSE last_ok_at END,
                 last_error=CASE WHEN ?5 THEN '' ELSE last_error END,
                 tool_count=CASE WHEN ?5 THEN -1 ELSE tool_count END,
                 url=?1, headers=?2, capability_card=?3 WHERE name=?4 AND COALESCE(url,'')<>''",
                params![url, headers, config.capability_card.as_deref().unwrap_or_default(), name, connection_changed],
            )
        } else {
            conn.execute(
                "INSERT INTO mcp_plugins (id,name,command,args,env,capability_card,enabled,created_at,url,headers)
                 VALUES (?1,?2,'','[]','{}',?3,1,?4,?5,?6)",
                params![Uuid::new_v4().to_string(), name, config.capability_card.as_deref().unwrap_or_default(), Utc::now().to_rfc3339(), url, headers],
            )
        }.map_err(|error| error.to_string())?;
        if changed != 1 { return Err("该远程配置已变更，请重新打开编辑".into()); }
        invalidate_plugin(&name);
        return Ok(0);
    }
    if config.url.is_none() {
        ensure_stdio_runtime_for_command(Some(&app), &config.command).await?;
    }
    let client = McpClient::spawn(config).map_err(|error| format!("无法启动客户端：{error}"))?;
    let tools = client.probe_tools().await.map_err(|error| format!("测试连接失败：{error}"))?;
    Ok(tools.len())
}

#[tauri::command]
pub fn get_mcp_review_tools(state: State<'_, DbState>, name: String) -> Result<Vec<String>, String> {
    let config = enabled_mcp_config(state.inner(), &name)?;
    crate::agent::child_reviewer::main_executor::mcp_tools::configured_tools(state.inner(), &config)
}

#[tauri::command]
pub fn set_mcp_review_tools(state: State<'_, DbState>, name: String, tools: Vec<String>) -> Result<(), String> {
    let config = enabled_mcp_config(state.inner(), &name)?;
    crate::agent::child_reviewer::main_executor::mcp_tools::set_configured_tools(state.inner(), &config, tools)
}

#[tauri::command]
pub async fn get_mcp_tool_catalog(
    state: State<'_, DbState>,
    name: Option<String>,
) -> Result<Vec<McpCatalogStatus>, String> {
    let health = plugin_health_map(state.inner());
    Ok(load_managed_mcp_plugins(state.inner())?
        .into_iter()
        .filter(|plugin| plugin.enabled)
        .filter(|plugin| {
            name.as_ref()
                .map(|target| target == &plugin.config.name)
                .unwrap_or(true)
        })
        .map(|plugin| {
            restore_catalog(state.inner(), &plugin.config);
            let mut s = catalog_status(&plugin.config);
            // 落库健康列合并进目录状态：内存目录为空但库里有握手记录时
            // 抽屉照样能显示"上次成功/失败"，不再一律"等待验证"
            if let Some((ok_at, err, tc)) = health.get(&plugin.config.name) {
                s.last_ok_at = ok_at.clone();
                s.last_error = err.clone();
                if !s.cached && *tc > 0 {
                    s.tool_count = *tc as usize;
                }
            }
            s
        })
        .collect())
}

#[tauri::command]
pub async fn refresh_mcp_plugin_connection(
    app: tauri::AppHandle,
    state: State<'_, DbState>,
    name: String,
) -> Result<McpCatalogStatus, String> {
    let config = enabled_mcp_config(state.inner(), &name)?;
    if config.url.is_none() {
        if let Err(e) = ensure_stdio_runtime_for_command(Some(&app), &config.command).await {
            record_plugin_health(state.inner(), &name, Err(e.clone()));
            return Err(e);
        }
    }
    // 健康持久化：握手成败都落库（last_ok_at/last_error/tool_count），
    // 卡片状态显示落库真相而非目录缓存猜测。
    let client = McpClient::spawn(config.clone()).map_err(|e| {
        record_plugin_health(state.inner(), &name, Err(e.clone()));
        e
    })?;
    client.initialize().await.map_err(|e| {
        record_plugin_health(state.inner(), &name, Err(e.clone()));
        e
    })?;
    let tools = client.discover_tools().await.map_err(|e| {
        record_plugin_health(state.inner(), &name, Err(e.clone()));
        e
    })?;
    save_catalog(state.inner(), &config, &tools);
    record_plugin_health(state.inner(), &name, Ok(tools.len()));

    let card = crate::agent::mcp_catalog::cached_capability_card(&config);
    Ok(McpCatalogStatus {
        name,
        tool_count: tools.len(),
        tools,
        capability_card: card,
        cached: true,
        refreshed_at_ms: Some(Utc::now().timestamp_millis() as u128),
        last_ok_at: Utc::now().to_rfc3339(),
        last_error: String::new(),
    })
}

/// 插件健康落库：握手成败统一记 last_ok_at/last_error/tool_count。
/// 尽力写入——观测失败不阻断主链。
pub(crate) fn record_plugin_health(db: &DbState, name: &str, result: Result<usize, String>) {
    let Ok(conn) = db.0.lock() else { return };
    let now = Utc::now().to_rfc3339();
    let _ = match result {
        Ok(tool_count) => conn.execute(
            "UPDATE mcp_plugins SET last_ok_at=?1, last_error='', tool_count=?2 WHERE name=?3",
            params![now, tool_count as i64, name],
        ),
        Err(e) => conn.execute(
            "UPDATE mcp_plugins SET last_error=?1 WHERE name=?2",
            params![e.chars().take(500).collect::<String>(), name],
        ),
    };
}

#[tauri::command]
pub async fn generate_mcp_capability_card(
    state: State<'_, DbState>,
    model_id: Option<String>,
    name: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<std::collections::HashMap<String, String>>,
) -> Result<String, String> {
    let model_cfg = if let Some(ref mid) = model_id.filter(|s| !s.trim().is_empty()) {
        ModelConfig::from_db(&state, mid)?
    } else {
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT m.id FROM models m JOIN platforms p ON p.id = m.platform_id WHERE m.enabled = 1 ORDER BY m.created_at DESC")
            .map_err(|e| e.to_string())?;
        let model_ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .ok()
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        drop(stmt);
        drop(conn);

        let mut found = None;
        for id in model_ids {
            if let Ok(cfg) = ModelConfig::from_db(&state, &id) {
                found = Some(cfg);
                break;
            }
        }
        found.ok_or_else(|| "未找到可用的大模型配置，请先在模型管理中配置 API Key".to_string())?
    };

    let config = if let (Some(cmd), Some(a)) = (command, args) {
        PluginConfig {
            name: name.clone(),
            command: cmd,
            args: a,
            url: None,
            headers: std::collections::HashMap::new(),
            env: env.unwrap_or_default(),
            capability_card: None,
        }
    } else {
        enabled_mcp_config(state.inner(), &name)?
    };

    let client = McpClient::spawn(config.clone())?;
    client.initialize().await?;
    let tools = client.discover_tools().await?;

    let card = crate::agent::mcp_catalog::generate_llm_mcp_card(&name, &tools, &model_cfg).await?;
    Ok(card)
}

#[tauri::command]
pub async fn quick_connect_and_save_mcp(
    state: State<'_, DbState>,
    name: Option<String>,
    remote_url: String,
    bearer_token: Option<String>,
    http_transport: Option<String>,
    model_id: Option<String>,
) -> Result<McpPluginRow, String> {
    let raw_url = remote_url.trim().to_string();
    if raw_url.is_empty() {
        return Err("MCP 远端 URL 不能为空".to_string());
    }

    let transport = http_transport.unwrap_or_else(|| "streamable-http".to_string());
    let plugin_name = if let Some(n) = name.filter(|s| !s.trim().is_empty()) {
        n.trim().to_string()
    } else {
        Url::parse(&raw_url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.replace(['.', ':'], "-")))
            .unwrap_or_else(|| "remote-mcp".to_string())
    };

    // 原生 HTTP 直连：不经 uvx/mcp-stdio 桥，消除子进程依赖与 stdio 握手竞态。
    let _ = transport; // 传输协议由 McpClient 按 streamable-http 处理，无需桥参数
    let command = String::new();
    let args: Vec<String> = Vec::new();

    let mut headers_map = std::collections::HashMap::new();
    if let Some(token) = bearer_token.filter(|t| !t.trim().is_empty()) {
        headers_map.insert(
            "Authorization".to_string(),
            format!("Bearer {}", token.trim()),
        );
    }
    let env_map = std::collections::HashMap::new();

    let config = PluginConfig {
        name: plugin_name.clone(),
        command: command.clone(),
        args: args.clone(),
        url: Some(raw_url.clone()),
        headers: headers_map.clone(),
        env: env_map.clone(),
        capability_card: None,
    };

    let client =
        McpClient::spawn(config.clone()).map_err(|e| format!("启动 MCP 客户端失败: {}", e))?;
    client
        .initialize()
        .await
        .map_err(|e| format!("MCP 握手失败: {}", e))?;
    let tools = client
        .discover_tools()
        .await
        .map_err(|e| format!("获取工具列表失败: {}", e))?;

    let model_cfg = if let Some(ref mid) = model_id.filter(|s| !s.trim().is_empty()) {
        ModelConfig::from_db(&state, mid)?
    } else {
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT m.id FROM models m JOIN platforms p ON p.id = m.platform_id WHERE m.enabled = 1 ORDER BY m.created_at DESC")
            .map_err(|e| e.to_string())?;
        let model_ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .ok()
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        drop(stmt);
        drop(conn);

        let mut found = None;
        for id in model_ids {
            if let Ok(cfg) = ModelConfig::from_db(&state, &id) {
                found = Some(cfg);
                break;
            }
        }
        found.ok_or_else(|| "未找到可用的大模型配置，请先在模型管理中配置 API Key".to_string())?
    };

    let capability_card =
        crate::agent::mcp_catalog::generate_llm_mcp_card(&plugin_name, &tools, &model_cfg)
            .await
            .unwrap_or_default();

    let id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let args_json = serde_json::to_string(&args).unwrap_or_default();
    let env_json = serde_json::to_string(&env_map).unwrap_or_default();
    let headers_json = serde_json::to_string(&headers_map).unwrap_or_default();

    let conn = state.0.lock().map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO mcp_plugins (id, name, command, args, env, capability_card, enabled, created_at, url, headers)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9)
         ON CONFLICT(name) DO UPDATE SET
             command = excluded.command,
             args = excluded.args,
             env = excluded.env,
             capability_card = excluded.capability_card,
             enabled = 1,
             url = excluded.url,
             headers = excluded.headers",
        rusqlite::params![id, plugin_name, command, args_json, env_json, capability_card, now, raw_url, headers_json],
    ).map_err(|e| format!("保存插件到数据库失败: {}", e))?;

    drop(conn);
    save_catalog(state.inner(), &config, &tools);

    Ok(McpPluginRow {
        id,
        name: plugin_name,
        command,
        url: Some(raw_url),
        has_bearer_token: !headers_map.is_empty(),
        header_names: Vec::new(),
        args,
        env: env_map,
        capability_card,
        enabled: true,
        created_at: now,
        last_ok_at: String::new(),
        last_error: String::new(),
        tool_count: -1,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchMcpImportResult {
    pub name: String,
    pub success: bool,
    pub tool_count: usize,
    pub capability_card: String,
    pub error: Option<String>,
}

fn normalize_auth_header(raw: &str) -> String {
    let v = raw.trim();
    if v.is_empty() || v.contains(char::is_whitespace) {
        v.to_string()
    } else {
        format!("Bearer {v}")
    }
}

pub(crate) fn parse_batch_mcp_payload(import_payload: &str) -> Result<Vec<PluginConfig>, String> {
    let trimmed = import_payload.trim();
    if trimmed.is_empty() {
        return Err("导入内容不能为空".to_string());
    }

    let mut parsed_configs: Vec<PluginConfig> = Vec::new();

    if trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let servers_obj = if val.get("mcpServers").is_some() {
                val.get("mcpServers").and_then(|v| v.as_object())
            } else {
                val.as_object()
            };

            if let Some(obj) = servers_obj {
                for (name, item) in obj {
                    if let Some(cmd) = item.get("command").and_then(|v| v.as_str()) {
                        let args = item
                            .get("args")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|s| s.as_str().map(|x| x.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let env = item
                            .get("env")
                            .and_then(|v| v.as_object())
                            .map(|obj| {
                                obj.iter()
                                    .filter_map(|(k, v)| {
                                        v.as_str().map(|val| (k.clone(), val.to_string()))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        parsed_configs.push(PluginConfig {
                            name: name.clone(),
                            command: cmd.to_string(),
                            args,
                            url: None,
                            headers: std::collections::HashMap::new(),
                            env,
                            capability_card: None,
                        });
                    } else if let Some(url_str) = item.get("url").and_then(|v| v.as_str()) {
                        // 原生 HTTP 直连：优先提取 headers 对象，再按需回填 token/bearer_token
                        let mut headers = std::collections::HashMap::new();
                        if let Some(hdrs) = item.get("headers").and_then(|v| v.as_object()) {
                            for (k, v) in hdrs {
                                let key = k.trim();
                                let Some(val) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                                    continue;
                                };
                                if key.is_empty() {
                                    continue;
                                }
                                let final_val = if key.eq_ignore_ascii_case("authorization") {
                                    normalize_auth_header(val)
                                } else {
                                    val.to_string()
                                };
                                headers.insert(key.to_string(), final_val);
                            }
                        }
                        if !headers.keys().any(|k| k.eq_ignore_ascii_case("authorization")) {
                            if let Some(token) = item
                                .get("token")
                                .or_else(|| item.get("bearer_token"))
                                .and_then(|v| v.as_str())
                                .filter(|t| !t.trim().is_empty())
                            {
                                headers.insert(
                                    "Authorization".to_string(),
                                    normalize_auth_header(token),
                                );
                            }
                        }
                        parsed_configs.push(PluginConfig {
                            name: name.clone(),
                            command: String::new(),
                            args: Vec::new(),
                            url: Some(url_str.to_string()),
                            headers,
                            env: std::collections::HashMap::new(),
                            capability_card: None,
                        });
                    }
                }
            }
        }
    }

    if parsed_configs.is_empty() {
        for line in trimmed.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            let first = parts[0];
            if first.starts_with("http://") || first.starts_with("https://") {
                let token = parts.get(1).map(|s| s.to_string());
                let host_name = Url::parse(first)
                    .ok()
                    .and_then(|u| u.host_str().map(|h| h.replace(['.', ':'], "-")))
                    .unwrap_or_else(|| "remote-mcp".to_string());
                let name = parts.get(2).map(|s| s.to_string()).unwrap_or(host_name);

                let mut headers = std::collections::HashMap::new();
                if let Some(t) = token.filter(|t| !t.trim().is_empty()) {
                    headers.insert("Authorization".to_string(), normalize_auth_header(&t));
                }

                parsed_configs.push(PluginConfig {
                    name,
                    command: String::new(),
                    args: Vec::new(),
                    url: Some(first.to_string()),
                    headers,
                    env: std::collections::HashMap::new(),
                    capability_card: None,
                });
            }
        }
    }

    if parsed_configs.is_empty() {
        return Err(
            "未能解析出有效的 MCP 配置，请确保是标准 mcpServers JSON 格式或 HTTP URL 清单"
                .to_string(),
        );
    }

    Ok(parsed_configs)
}

#[tauri::command]
pub async fn batch_import_mcp_plugins(
    app: tauri::AppHandle,
    state: State<'_, DbState>,
    import_payload: String,
    model_id: Option<String>,
) -> Result<Vec<BatchMcpImportResult>, String> {
    let parsed_configs = parse_batch_mcp_payload(&import_payload)?;

    let model_cfg: Option<ModelConfig> = if let Some(ref mid) = model_id.filter(|s| !s.trim().is_empty()) {
        Some(ModelConfig::from_db(&state, mid)?)
    } else {
        let model_ids: Vec<String> = {
            let conn = state.0.lock().map_err(|e| e.to_string())?;
            let mut stmt = conn
                .prepare("SELECT m.id FROM models m JOIN platforms p ON p.id = m.platform_id WHERE m.enabled = 1 ORDER BY m.created_at DESC")
                .map_err(|e| e.to_string())?;
            stmt.query_map([], |row| row.get(0))
                .ok()
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        };

        let mut found = None;
        for id in model_ids {
            if let Ok(cfg) = ModelConfig::from_db(&state, &id) {
                found = Some(cfg);
                break;
            }
        }
        found
    };

    let mut results = Vec::new();
    for config in parsed_configs {
        let name = config.name.clone();
        if config.url.is_none() {
            if let Err(e) = ensure_stdio_runtime_for_command(Some(&app), &config.command).await {
                results.push(BatchMcpImportResult {
                    name,
                    success: false,
                    tool_count: 0,
                    capability_card: String::new(),
                    error: Some(e),
                });
                continue;
            }
        }
        match McpClient::spawn(config.clone()) {
            Ok(client) => {
                if let Err(e) = client.initialize().await {
                    results.push(BatchMcpImportResult {
                        name,
                        success: false,
                        tool_count: 0,
                        capability_card: String::new(),
                        error: Some(format!("握手失败: {}", e)),
                    });
                    continue;
                }
                match client.discover_tools().await {
                    Ok(tools) => {
                        let tool_count = tools.len();
                        let capability_card = if let Some(ref cfg) = model_cfg {
                            crate::agent::mcp_catalog::generate_llm_mcp_card(&name, &tools, cfg)
                                .await
                                .unwrap_or_default()
                        } else {
                            String::new()
                        };

                        let id = uuid::Uuid::new_v4().to_string();
                        let now = chrono::Utc::now().to_rfc3339();
                        let args_json = serde_json::to_string(&config.args).unwrap_or_default();
                        let env_json = serde_json::to_string(&config.env).unwrap_or_default();
                        let url_saved = config.url.clone().unwrap_or_default();
                        let headers_json =
                            serde_json::to_string(&config.headers).unwrap_or_default();

                        let saved = state.0.lock().map_err(|e| e.to_string()).and_then(|conn| {
                            conn.execute(
                                "INSERT INTO mcp_plugins (id, name, command, args, env, capability_card, enabled, created_at, url, headers)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9)
                                 ON CONFLICT(name) DO UPDATE SET
                                     command = excluded.command,
                                     args = excluded.args,
                                     env = excluded.env,
                                     capability_card = excluded.capability_card,
                                     enabled = 1,
                                     url = excluded.url,
                                     headers = excluded.headers",
                                rusqlite::params![id, name, config.command, args_json, env_json, capability_card, now, url_saved, headers_json],
                            ).map_err(|e| e.to_string())
                        });
                        if let Err(error) = saved {
                            results.push(BatchMcpImportResult {
                                name, success: false, tool_count: 0, capability_card: String::new(), error: Some(error),
                            });
                            continue;
                        }
                        save_catalog(state.inner(), &config, &tools);

                        results.push(BatchMcpImportResult {
                            name,
                            success: true,
                            tool_count,
                            capability_card,
                            error: None,
                        });
                    }
                    Err(e) => {
                        results.push(BatchMcpImportResult {
                            name,
                            success: false,
                            tool_count: 0,
                            capability_card: String::new(),
                            error: Some(format!("获取工具列表失败: {}", e)),
                        });
                    }
                }
            }
            Err(e) => {
                results.push(BatchMcpImportResult {
                    name,
                    success: false,
                    tool_count: 0,
                    capability_card: String::new(),
                    error: Some(format!("启动客户端失败: {}", e)),
                });
            }
        }
    }

    Ok(results)
}

#[tauri::command]
pub async fn save_mcp_plugin(
    state: State<'_, DbState>,
    name: String,
    command: String,
    args: Option<Vec<String>>,
    env: Option<std::collections::HashMap<String, String>>,
    capability_card: Option<String>,
    enabled: Option<bool>,
) -> Result<McpPluginRow, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("插件名称不能为空".to_string());
    }
    if command.trim().is_empty() {
        return Err("插件可执行命令不能为空".to_string());
    }

    let actual_args = args.unwrap_or_default();
    let actual_env = env.unwrap_or_default();
    let is_enabled = enabled.unwrap_or(true);

    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    let args_json = serde_json::to_string(&actual_args).map_err(|e| e.to_string())?;
    let env_json = serde_json::to_string(&actual_env).map_err(|e| e.to_string())?;
    let cap_card = capability_card.unwrap_or_default();

    let changed = conn.execute(
        "INSERT INTO mcp_plugins (id, name, command, args, env, capability_card, enabled, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(name) DO UPDATE SET
             last_ok_at = CASE WHEN mcp_plugins.command<>excluded.command OR mcp_plugins.args<>excluded.args OR mcp_plugins.env<>excluded.env THEN '' ELSE mcp_plugins.last_ok_at END,
             last_error = CASE WHEN mcp_plugins.command<>excluded.command OR mcp_plugins.args<>excluded.args OR mcp_plugins.env<>excluded.env THEN '' ELSE mcp_plugins.last_error END,
             tool_count = CASE WHEN mcp_plugins.command<>excluded.command OR mcp_plugins.args<>excluded.args OR mcp_plugins.env<>excluded.env THEN -1 ELSE mcp_plugins.tool_count END,
             command = excluded.command,
             args = excluded.args,
             env = excluded.env,
             capability_card = excluded.capability_card,
             enabled = excluded.enabled
         WHERE COALESCE(mcp_plugins.url, '') = ''",
        params![id, name, command, args_json, env_json, cap_card, if is_enabled { 1 } else { 0 }, now],
    )
    .map_err(|e| e.to_string())?;
    if changed != 1 {
        return Err("这是远程 MCP，请从列表打开远程配置编辑".into());
    }

    invalidate_plugin(&name);

    Ok(McpPluginRow {
        id,
        name,
        command,
        url: None,
        has_bearer_token: false,
        header_names: Vec::new(),
        args: actual_args,
        env: actual_env,
        capability_card: cap_card,
        enabled: is_enabled,
        created_at: now,
        last_ok_at: String::new(),
        last_error: String::new(),
        tool_count: -1,
    })
}

#[tauri::command]
pub fn toggle_mcp_plugin(
    state: State<'_, DbState>,
    name: String,
    enabled: bool,
) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO mcp_plugins (id, name, command, args, env, capability_card, enabled, created_at)
         VALUES (?1, ?2, '', '[]', '{}', '', ?3, ?4)
         ON CONFLICT(name) DO UPDATE SET enabled = excluded.enabled",
        params![Uuid::new_v4().to_string(), name, if enabled { 1 } else { 0 }, now],
    )
    .map_err(|e| e.to_string())?;

    invalidate_plugin(&name);
    Ok(())
}

#[tauri::command]
pub fn delete_mcp_plugin(state: State<'_, DbState>, name: String) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM mcp_plugins WHERE name = ?1", params![name])
        .map_err(|e| e.to_string())?;

    invalidate_plugin(&name);
    Ok(())
}

/// 为本地 stdio 命令自动补齐托管运行时（uv/uvx 或 node/npm/npx）；非这两类命令直接放行。
pub(crate) async fn ensure_stdio_runtime_for_command(
    app: Option<&tauri::AppHandle>,
    command: &str,
) -> Result<(), String> {
    if crate::agent::uv_runtime::is_uv_invocation(command) {
        crate::agent::uv_runtime::ensure_uv_optional(app)
            .await
            .map(|_| ())
            .map_err(|e| format!("uv 运行时就绪失败: {e}"))
    } else if crate::agent::node_runtime::is_node_invocation(command) {
        crate::agent::node_runtime::ensure_node()
            .await
            .map(|_| ())
            .map_err(|e| format!("Node.js 运行时就绪失败: {e}"))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeToolStatus {
    pub ready: bool,
    pub path: Option<String>,
    /// "managed" | "system" | "missing"
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpRuntimeStatus {
    pub uv: RuntimeToolStatus,
    pub node: RuntimeToolStatus,
    pub chrome: RuntimeToolStatus,
}

pub(crate) fn is_exec_file(p: &std::path::Path) -> bool {
    if !p.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn detect_system_chrome() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    for path in ["/opt/google/chrome/chrome", "/opt/microsoft/msedge/msedge"] {
        if is_exec_file(std::path::Path::new(path)) {
            return Some(path.into());
        }
    }
    let bin_names: &[&str] = if cfg!(windows) {
        &["chrome.exe", "msedge.exe"]
    } else {
        &[
            "google-chrome-stable",
            "google-chrome",
            "chromium",
            "chromium-browser",
            "microsoft-edge-stable",
            "microsoft-edge",
        ]
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for bin in bin_names {
                let cand = dir.join(bin);
                if is_exec_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        for p in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            let cand = std::path::PathBuf::from(p);
            if is_exec_file(&cand) {
                return Some(cand);
            }
        }
    }
    #[cfg(windows)]
    {
        let mut bases = Vec::new();
        for key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(v) = std::env::var(key) {
                bases.push(std::path::PathBuf::from(v));
            }
        }
        for base in bases {
            for rel in [
                "Google/Chrome/Application/chrome.exe",
                "Chromium/Application/chrome.exe",
                "Microsoft/Edge/Application/msedge.exe",
            ] {
                let cand = base.join(rel);
                if is_exec_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    None
}

pub(crate) fn classify_runtime_path(
    found: Option<std::path::PathBuf>,
    managed_root: Option<std::path::PathBuf>,
) -> RuntimeToolStatus {
    match found {
        Some(path) => {
            let is_managed = managed_root
                .as_ref()
                .is_some_and(|root| path.starts_with(root));
            RuntimeToolStatus {
                ready: true,
                path: Some(path.to_string_lossy().to_string()),
                source: if is_managed { "managed" } else { "system" }.to_string(),
            }
        }
        None => RuntimeToolStatus {
            ready: false,
            path: None,
            source: "missing".to_string(),
        },
    }
}

/// 探测本地 MCP 运行环境（uv / Node.js / Chrome），只读零下载。
#[tauri::command]
pub fn get_mcp_runtime_status(app: tauri::AppHandle) -> McpRuntimeStatus {
    runtime_status(Some(&app))
}

pub(crate) fn runtime_status(app: Option<&tauri::AppHandle>) -> McpRuntimeStatus {
    let uv_path = crate::agent::uv_runtime::resolve_uv(app);
    let uv_managed = crate::agent::uv_runtime::app_uv_root(app);
    let node_path = crate::agent::node_runtime::resolve_node();
    let node_managed = crate::agent::node_runtime::app_node_dir();
    let chrome_path = detect_system_chrome();
    McpRuntimeStatus {
        uv: classify_runtime_path(uv_path, uv_managed),
        node: classify_runtime_path(node_path, node_managed),
        chrome: classify_runtime_path(chrome_path, None),
    }
}

/// 一键预装 Node.js/npx 托管运行时（官方 LTS + sha256 校验，缓存于应用数据目录）。
#[tauri::command]
pub async fn ensure_node_runtime() -> Result<String, String> {
    let path = crate::agent::node_runtime::ensure_node().await?;
    Ok(path.to_string_lossy().to_string())
}

/// 一键安装类入口的就绪探针：前端"安装 MCP"按钮可先调本命令，
/// 返回 uv 解析结果或（缺失时）自动下载官方 release 后的路径。
/// 就绪后 stdio 插件的 uvx 调用由 spawn 层自动改写到该路径。
#[tauri::command]
pub async fn ensure_uv_runtime(app: tauri::AppHandle) -> Result<String, String> {
    let path = crate::agent::uv_runtime::ensure_uv(&app).await?;
    Ok(path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_batch_mcp_payload_handles_stdio_remote_headers_and_urls() {
        let json_payload = r#"{
            "mcpServers": {
                "playwright": {
                    "command": "npx",
                    "args": ["-y", "@playwright/mcp@latest", "--browser", "chrome"],
                    "env": { "DEBUG": "1" }
                },
                "remote-headers": {
                    "url": "https://mcp.example.com/sse",
                    "headers": {
                        "X-API-Key": "secret-key",
                        "Authorization": "raw-token"
                    },
                    "token": "ignored-when-auth-header-present"
                },
                "remote-token": {
                    "url": "https://mcp2.example.com/mcp",
                    "bearer_token": "tok-123"
                }
            }
        }"#;
        let parsed = parse_batch_mcp_payload(json_payload).expect("should parse valid json");
        assert_eq!(parsed.len(), 3);

        let pw = parsed.iter().find(|p| p.name == "playwright").unwrap();
        assert_eq!(pw.command, "npx");
        assert_eq!(pw.args, vec!["-y", "@playwright/mcp@latest", "--browser", "chrome"]);
        assert_eq!(pw.env.get("DEBUG").map(String::as_str), Some("1"));
        assert!(pw.url.is_none());

        let rh = parsed.iter().find(|p| p.name == "remote-headers").unwrap();
        assert_eq!(rh.url.as_deref(), Some("https://mcp.example.com/sse"));
        assert_eq!(rh.headers.get("X-API-Key").map(String::as_str), Some("secret-key"));
        assert_eq!(rh.headers.get("Authorization").map(String::as_str), Some("Bearer raw-token"));

        let rt = parsed.iter().find(|p| p.name == "remote-token").unwrap();
        assert_eq!(rt.headers.get("Authorization").map(String::as_str), Some("Bearer tok-123"));

        let line_payload = "https://api.foo.com/mcp my-secret custom-foo";
        let line_parsed = parse_batch_mcp_payload(line_payload).expect("should parse http line");
        assert_eq!(line_parsed.len(), 1);
        assert_eq!(line_parsed[0].name, "custom-foo");
        assert_eq!(line_parsed[0].url.as_deref(), Some("https://api.foo.com/mcp"));
        assert_eq!(
            line_parsed[0].headers.get("Authorization").map(String::as_str),
            Some("Bearer my-secret")
        );

        assert!(parse_batch_mcp_payload("   ").is_err());
        assert!(parse_batch_mcp_payload("not json and not url").is_err());
    }

    #[tokio::test]
    async fn ensure_stdio_runtime_skips_non_uv_non_node_commands() {
        assert!(ensure_stdio_runtime_for_command(None, "python3").await.is_ok());
        assert!(ensure_stdio_runtime_for_command(None, "/usr/local/bin/my-mcp").await.is_ok());
    }
}
