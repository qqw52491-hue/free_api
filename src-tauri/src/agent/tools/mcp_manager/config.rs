use crate::agent::mcp::{resolve_env_value, McpClient, McpToolDef, PluginConfig};
use crate::agent::mcp_catalog;
use crate::commands::{mcp, mcp_ref_install};
use crate::db::DbState;
use reqwest::Url;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;

// 保留原始字段做比较，网络握手期间不持有数据库锁。
struct Snapshot {
    id: String,
    command: String,
    args: String,
    env: String,
    headers: String,
    url: String,
    card: String,
}

fn snapshot(db: &DbState, name: &str) -> Result<Option<Snapshot>, String> {
    db.0.lock()
        .map_err(|e| e.to_string())?
        .query_row(
            "SELECT id,command,args,env,headers,url,capability_card FROM mcp_plugins WHERE name=?1",
            [name],
            |r| {
                Ok(Snapshot {
                    id: r.get(0)?,
                    command: r.get(1)?,
                    args: r.get(2)?,
                    env: r.get(3)?,
                    headers: r.get(4)?,
                    url: r.get(5)?,
                    card: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
}

impl Snapshot {
    fn config(&self, name: &str) -> Result<PluginConfig, String> {
        Ok(PluginConfig {
            name: name.into(),
            command: self.command.clone(),
            args: serde_json::from_str(&self.args).map_err(|_| "已有 args 格式错误，未修改")?,
            env: serde_json::from_str(&self.env).map_err(|_| "已有 env 格式错误，未修改")?,
            headers: serde_json::from_str(&self.headers)
                .map_err(|_| "已有 headers 格式错误，未修改")?,
            url: (!self.url.is_empty()).then(|| self.url.clone()),
            capability_card: (!self.card.is_empty()).then(|| self.card.clone()),
        })
    }
}

fn persist(db: &DbState, c: &PluginConfig, old: Option<&Snapshot>) -> Result<(), String> {
    let args = json!(c.args).to_string();
    let env = json!(c.env).to_string();
    let headers = json!(c.headers).to_string();
    let card = c.capability_card.as_deref().unwrap_or_default();
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let count=if let Some(s)=old{
        conn.execute("UPDATE mcp_plugins SET args=?1,env=?2,headers=?3,capability_card=?4
            WHERE name=?5 AND id=?6 AND command=?7 AND args=?8 AND env=?9 AND headers=?10 AND url=?11 AND capability_card=?12",
            params![args,env,headers,card,c.name,s.id,s.command,s.args,s.env,s.headers,s.url,s.card])
    }else{
        conn.execute("INSERT INTO mcp_plugins(id,name,command,args,env,capability_card,enabled,created_at,url,headers)
            VALUES(?1,?2,?3,?4,?5,?6,1,?7,?8,?9) ON CONFLICT(name) DO NOTHING",
            params![uuid::Uuid::new_v4().to_string(),c.name,c.command,args,env,card,chrono::Utc::now().to_rfc3339(),c.url.as_deref().unwrap_or_default(),headers])
    }.map_err(|e|format!("保存失败：{e}"))?;
    if count != 1 {
        return Err("握手期间配置已变更，未覆盖。请重新 list。".into());
    }
    Ok(())
}

fn patch(c: &mut PluginConfig, p: &Value, existing: bool) -> Result<(), String> {
    if existing
        && ["command", "url", "args", "transport"]
            .iter()
            .any(|k| p.get(k).is_some())
    {
        return Err("已有连接不替换 command、url、args 或 transport。追加参数用 append_args，更换启动目标请另起名称。".into());
    }
    if let Some(card) = p["capability_card"].as_str() {
        if c.capability_card.as_deref().is_some_and(|v| v != card) {
            return Err("已有能力卡，未覆盖。".into());
        }
        c.capability_card = Some(card.into());
    }
    if c.url.is_some() {
        if p.get("token").is_some() && p.get("bearer_token").is_some() {
            return Err("token 和 bearer_token 只需传一个".into());
        }
        if p["bearer_token"]
            .as_str()
            .or(p["token"].as_str())
            .is_some_and(|t| t.contains("${"))
        {
            return Err("引用环境变量时请用 headers.Authorization 引用完整的 Bearer 认证值".into());
        }
        if ["command", "args", "env", "append_args"]
            .iter()
            .any(|k| p.get(k).is_some())
        {
            return Err("HTTP 不接受 stdio 启动参数".into());
        }
        let updates: HashMap<String, String> =
            serde_json::from_value(p.get("headers").cloned().unwrap_or(json!({})))
                .map_err(|_| "headers 需要字符串映射")?;
        let mut additions = HashMap::new();
        mcp::apply_mcp_header_edits(
            &mut additions,
            updates.into_iter().collect(),
            vec![],
            p["bearer_token"].as_str().or(p["token"].as_str()),
        )?;
        for (k, v) in additions {
            if let Some((_, old)) = c
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&k))
            {
                if old != &v {
                    return Err(format!("请求头 {k} 已存在，未覆盖。"));
                }
            } else {
                c.headers.insert(k, v);
            }
        }
    } else {
        if [
            "headers",
            "token",
            "bearer_token",
            "transport",
            "http_transport",
            "url",
        ]
        .iter()
        .any(|k| p.get(k).is_some())
        {
            return Err("stdio 使用 env，不接受 HTTP URL、请求头和 transport".into());
        }
        let env: HashMap<String, String> =
            serde_json::from_value(p.get("env").cloned().unwrap_or(json!({})))
                .map_err(|_| "env 需要字符串映射")?;
        for (k, v) in env {
            if k.is_empty() || k.contains(['=', '\0']) || v.contains('\0') {
                return Err("环境变量格式无效".into());
            }
            if c.env.iter().any(|(key, old)| {
                (key == &k || cfg!(windows) && key.eq_ignore_ascii_case(&k)) && old != &v
            }) {
                return Err(format!("环境变量 {k} 已存在，未覆盖。"));
            }
            c.env.insert(k, v);
        }
        if !existing && p.get("append_args").is_some() {
            return Err("新增时使用 args".into());
        }
        if let Some(args) = p.get(if existing { "append_args" } else { "args" }) {
            let extra: Vec<String> =
                serde_json::from_value(args.clone()).map_err(|_| "参数需要字符串数组")?;
            if !c.args.ends_with(&extra) {
                c.args.extend(extra);
            }
        }
    }
    Ok(())
}

// 子进程 stderr、HTTP 响应、URL 和命令行可能含凭据，只回传可识别的诊断类型。
pub(super) fn diagnostic(error: &str) -> &'static str {
    let s = error.to_ascii_lowercase();
    for (needles, reason) in [
        (&["缺少 tools 数组"][..], "服务未返回 tools 数组"),
        (
            &["401", "403", "unauthorized", "forbidden"][..],
            "认证或权限失败，检查凭据和访问范围",
        ),
        (
            &["timeout", "timed out", "超时"],
            "超时，检查网络和服务启动时间",
        ),
        (
            &["cannot find module", "no module named", "module_not_found"],
            "缺少依赖模块，核对包名和运行环境",
        ),
        (
            &["os error 2)", "no such file", "not found"],
            "找不到命令或文件，检查 runtime_status 和路径",
        ),
        (
            &["connection refused", "连接被拒绝"],
            "服务拒绝连接，检查地址与端口",
        ),
        (
            &["退出", "closed", "eof"],
            "进程或连接提前结束，检查启动参数和环境变量",
        ),
    ] {
        if needles.iter().any(|needle| s.contains(needle)) {
            return reason;
        }
    }
    "请核对供应商文档中的启动命令、参数、环境变量或服务地址（原始错误可能包含凭据，已省略）"
}

async fn probe(c: &PluginConfig) -> Result<Vec<McpToolDef>, String> {
    for (key, v) in c.env.iter().chain(c.headers.iter()) {
        resolve_env_value(v).map_err(|_| format!("字段 {key} 引用的环境变量在桌面进程中未设置"))?;
    }
    if c.url.is_none() {
        mcp::ensure_stdio_runtime_for_command(None, &c.command)
            .await
            .map_err(|e| format!("准备运行时失败：{}", diagnostic(&e)))?;
    }
    let client =
        McpClient::spawn(c.clone()).map_err(|e| format!("启动失败：{}", diagnostic(&e)))?;
    tokio::time::timeout(std::time::Duration::from_secs(120), client.probe_tools())
        .await
        .map_err(|_| "MCP 握手或工具发现超过 120 秒")?
        .map_err(|e| {
            let phase = if e.starts_with("tools/list:") {
                "tools/list"
            } else {
                "初始化握手"
            };
            format!("{phase} 失败：{}", diagnostic(&e))
        })
}

async fn remote_card(db: &DbState, p: &Value, name: &str, tools: &[McpToolDef]) -> Option<String> {
    let ids = if let Some(id) = p["model_id"].as_str().filter(|s| !s.is_empty()) {
        vec![id.to_owned()]
    } else {
        let conn = db.0.lock().ok()?;
        let mut stmt=conn.prepare("SELECT m.id FROM models m JOIN platforms p ON p.id=m.platform_id WHERE m.enabled=1 ORDER BY m.created_at DESC").ok()?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).ok()?;
        rows.flatten().collect()
    };
    let cfg = ids
        .iter()
        .find_map(|id| crate::llm::ModelConfig::from_db_state(db, id).ok())?;
    mcp_catalog::generate_llm_mcp_card(name, tools, &cfg)
        .await
        .ok()
}

pub(super) async fn execute(db: &DbState, act: &str, p: &Value) -> Result<Value, String> {
    let http = matches!(act, "add_http" | "quick_connect");
    let add = http || act == "add_stdio";
    let draft = act == "test" && (p.get("url").is_some() || p.get("command").is_some());
    let remote = http || draft && p.get("url").is_some();
    let url = if remote {
        let u = Url::parse(p["url"].as_str().unwrap_or_default().trim())
            .map_err(|_| "无效 HTTP 地址")?;
        if !matches!(u.scheme(), "http" | "https")
            || u.host().is_none()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err("需要不带用户名密码的 HTTP(S) URL".into());
        }
        Some(u)
    } else {
        None
    };
    let name = p["name"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            url.as_ref()?
                .host_str()
                .map(|host| host.replace(['.', ':'], "-"))
        })
        .or_else(|| draft.then(|| "mcp-draft".to_owned()))
        .ok_or("缺少 name")?;
    let mut old = None;
    let mut c = if add || draft {
        if add {
            mcp_ref_install::require_new_plugin(db, &name)?;
        }
        let command = p["command"].as_str().unwrap_or_default().trim();
        if !remote && command.is_empty() {
            return Err("缺少 stdio command".into());
        }
        PluginConfig {
            name: name.clone(),
            command: command.into(),
            args: vec![],
            url: url.map(|u| u.to_string()),
            env: Default::default(),
            headers: Default::default(),
            capability_card: None,
        }
    } else if act == "update" {
        if mcp::scan_yaml_plugins().iter().any(|c| c.name == name) {
            return Err("同名 YAML 配置不自动修改，请使用新名称。".into());
        }
        let s = snapshot(db, &name)?.ok_or("未找到已保存的插件，请先 list")?;
        let c = s.config(&name)?;
        old = Some(s);
        c
    } else {
        mcp::load_managed_mcp_plugins(db)?
            .into_iter()
            .find(|v| v.config.name == name)
            .ok_or("未找到插件，请先 list")?
            .config
    };
    if add || act == "update" || act == "test" {
        patch(&mut c, p, !add && !draft)?;
    }
    if act == "update"
        && ![
            "env",
            "headers",
            "token",
            "bearer_token",
            "append_args",
            "capability_card",
        ]
        .iter()
        .any(|key| p.get(key).is_some())
    {
        return Err(
            "update 缺少增量字段，请传 env、headers、append_args 或 capability_card".into(),
        );
    }
    let tools = probe(&c).await?;
    let saved = add || act == "update";
    if saved {
        if http && c.capability_card.is_none() {
            c.capability_card = remote_card(db, p, &name, &tools).await;
        }
        persist(db, &c, old.as_ref())?;
    }
    if saved || act == "refresh" {
        mcp_catalog::save_catalog(db, &c, &tools);
        mcp::record_plugin_health(db, &name, Ok(tools.len()));
    }
    Ok(
        json!({"name":name,"saved":saved,"tool_count":tools.len(),"tools":tools.iter().map(|t|&t.name).collect::<Vec<_>>(),
        "catalog_refreshed":saved||act=="refresh","capability_card_present":c.capability_card.is_some(),
        "activation":if saved{Some("新配置在下一次任务同步时挂载")}else{None}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_edit_cannot_be_replaced_by_stale_probe() {
        let db = super::super::tests::test_db();
        db.0.lock().unwrap().execute("INSERT INTO mcp_plugins(id,name,command,created_at) VALUES('a','original','node','now')",[]).unwrap();
        let s = snapshot(&db, "original").unwrap().unwrap();
        let config = s.config("original").unwrap();
        db.0.lock()
            .unwrap()
            .execute(
                "UPDATE mcp_plugins SET capability_card='changed during handshake'",
                [],
            )
            .unwrap();
        assert!(persist(&db, &config, Some(&s)).is_err());
        assert!(persist(&db, &config, None).is_err());
        assert_eq!(
            snapshot(&db, "original").unwrap().unwrap().card,
            "changed during handshake"
        );
    }
}
