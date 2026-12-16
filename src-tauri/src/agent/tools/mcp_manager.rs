use crate::agent::mcp_catalog::invalidate_plugin;
use crate::agent::types::DispatchResult;
use crate::db::DbState;
use serde_json::{json, Value};
mod config;
#[cfg(test)]
mod integration;
mod runtime;

/// 确定性 args 脱敏：旗标名（按完整单词）命中 token/secret/key/auth/password 等
/// 敏感词时，其值（`--flag=value` 或下一个独立参数）替换为 `[REDACTED]`；
/// `Bearer xxx` 前缀同理。只按命名约定做确定匹配，不做语义猜测。
/// 返回 (脱敏后的 args, 是否发生了脱敏)。
fn redact_sensitive_args(args: &[serde_json::Value]) -> (Vec<serde_json::Value>, bool) {
    const SENSITIVE_WORDS: [&str; 12] = [
        "token",
        "secret",
        "key",
        "apikey",
        "authorization",
        "auth",
        "password",
        "passwd",
        "credential",
        "header",
        "headers",
        "cookie",
    ];

    let flag_is_sensitive = |flag: &str| -> bool {
        let core = flag.trim_start_matches('-').to_ascii_lowercase();
        core.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| SENSITIVE_WORDS.contains(&word))
    };

    let mut out = Vec::with_capacity(args.len());
    let mut redacted_any = false;
    let mut expect_value_next = false;

    for arg in args {
        let Some(text) = arg.as_str() else {
            // 非字符串元素原样保留
            expect_value_next = false;
            out.push(arg.clone());
            continue;
        };

        if expect_value_next {
            // 上一个是敏感旗标，本参数是它的值
            out.push(serde_json::json!("[REDACTED]"));
            redacted_any = true;
            expect_value_next = false;
            continue;
        }
        expect_value_next = false;

        if text.contains("://") && (text.contains('?') || text.contains('@'))
            || text.to_ascii_lowercase().starts_with("authorization:")
        {
            out.push(json!("[REDACTED]"));
            redacted_any = true;
            continue;
        }
        if text.to_ascii_lowercase().starts_with("bearer ") {
            out.push(serde_json::json!("Bearer [REDACTED]"));
            redacted_any = true;
            continue;
        }

        if let Some((flag, _value)) = text.split_once('=') {
            if flag_is_sensitive(flag) {
                out.push(serde_json::json!(format!("{}=[REDACTED]", flag)));
                redacted_any = true;
                continue;
            }
        } else if text.starts_with('-') && flag_is_sensitive(text) {
            // 独立敏感旗标：值可能在下一个参数
            out.push(arg.clone());
            expect_value_next = true;
            continue;
        }
        out.push(arg.clone());
    }
    (out, redacted_any)
}

pub(crate) fn is_readonly_action(act: &str) -> bool {
    matches!(act, "list" | "runtime_status" | "search_registry")
}

pub(crate) fn action_name(action: &str, params: &Value) -> String {
    if action.is_empty() || action.eq_ignore_ascii_case("mcp_manager") {
        params["action"]
            .as_str()
            .unwrap_or("list")
            .to_ascii_lowercase()
    } else {
        action.to_ascii_lowercase()
    }
}

async fn operation(db: &DbState, act: &str, p: &Value) -> Result<Value, String> {
    match act {
        "ensure_runtime" => runtime::ensure(p["runtime"].as_str().unwrap_or_default()).await,
        "search_registry" => {
            let entries = crate::commands::mcp_registry::search_mcp_registry(
                p["query"].as_str().unwrap_or_default().into(),
            )
            .await?;
            Ok(json!(entries))
        }
        "install_ref" => {
            use crate::commands::mcp_ref_install as installer;
            let reference = p
                .get("reference")
                .or_else(|| p.get("package"))
                .or_else(|| p.get("url"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            let options = installer::InstallOptions {
                env: serde_json::from_value(p.get("env").cloned().unwrap_or(json!({})))
                    .map_err(|_| "env 需要字符串映射")?,
                append_args: serde_json::from_value(
                    p.get("append_args").cloned().unwrap_or(json!([])),
                )
                .map_err(|_| "append_args 需要字符串数组")?,
            };
            let r = installer::install_with_options(
                db,
                reference,
                &installer::default_repos_dir(),
                None,
                options,
            )
            .await
            .map_err(|e| {
                if e.contains("已存在，未覆盖") || e.starts_with("带环境变量或启动参数的裸包")
                {
                    e
                } else {
                    format!("引用安装失败：{}", config::diagnostic(&e))
                }
            })?;
            Ok(
                json!({"name":r.plugin_name,"resolved_kind":r.resolved_kind,"tool_count":r.tool_count,"required_env":r.required_env,"saved":true,"activation":"下一次任务同步时挂载"}),
            )
        }
        _ => config::execute(db, act, p).await,
    }
}

// 同步分发器可从阻塞线程或无 Tokio 上下文的本地入口调用。
// 在独立线程内创建运行时，避免嵌套 block_on 以及异步会话启动时缺少 reactor。
fn run_operation(db: &DbState, act: &str, p: &Value) -> Result<Value, String> {
    if act == "runtime_status" {
        return Ok(runtime::status());
    }
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())?
                    .block_on(operation(db, act, p))
            })
            .join()
            .map_err(|_| "MCP 工作线程异常，需重新查询配置状态")?
    })
}

pub fn dispatch(db: &DbState, action: &str, params: &serde_json::Value) -> DispatchResult {
    let normalized = action_name(action, params);
    let act = normalized.as_str();
    if let Some(result) =
        crate::agent::tools::input_validation::native_rejection("mcp_manager", act, params)
    {
        return result;
    }
    if !is_readonly_action(act) && params.get("dry_run").is_some_and(|v| v != false) {
        return DispatchResult{view:None,success:false,stdout:String::new(),route:"mcp_manager:dry_run".into(),
            stderr:"未执行。dry_run 不启动程序或写入；只读检查可使用 list 或 runtime_status，test 会实际执行。".into()};
    }
    match act {
        "list" => {
            let conn = match db.0.lock() {
                Ok(c) => c,
                Err(e) => return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("获取数据库锁失败: {}", e),
                    success: false,
                    route: "mcp_manager:list".to_string(),
                },
            };
            let mut stmt = match conn.prepare("SELECT id, name, command, args, env, capability_card, enabled, created_at, url, headers FROM mcp_plugins ORDER BY created_at DESC") {
                Ok(s) => s,
                Err(e) => return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("查询失败: {}", e),
                    success: false,
                    route: "mcp_manager:list".to_string(),
                },
            };
            let rows: Vec<serde_json::Value> = stmt.query_map([], |row| {
                let args_str: String = row.get(3)?;
                let env_str: String = row.get(4)?;
                // 安全边界：env 值可能包含密钥，只投影键名，绝不返回值
                let env_keys: Vec<String> = serde_json::from_str::<serde_json::Value>(&env_str)
                    .ok()
                    .and_then(|v| v.as_object().map(|o| o.keys().cloned().collect()))
                    .unwrap_or_default();
                // args 可能携带 --token xxx 之类的秘密：确定性脱敏后再投影
                let raw_args: Vec<serde_json::Value> =
                    serde_json::from_str::<serde_json::Value>(&args_str)
                        .ok()
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                let (safe_args, args_redacted) = redact_sensitive_args(&raw_args);
                let url:String=row.get(8)?;
                let headers=serde_json::from_str::<Value>(&row.get::<_,String>(9)?).unwrap_or_default();
                let mut record = serde_json::json!({
                    "transport": if url.is_empty() {"stdio"} else {"streamable-http"},
                    "header_keys":headers.as_object().map(|h|h.keys().collect::<Vec<_>>()).unwrap_or_default(),
                    "id": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "command": row.get::<_, String>(2)?,
                    "args": safe_args,
                    "env_keys": env_keys,
                    "capability_card": row.get::<_, String>(5)?,
                    "enabled": row.get::<_, i64>(6)? != 0,
                    "created_at": row.get::<_, String>(7)?,
                });
                if args_redacted {
                    record["args_redacted"] = serde_json::json!(true);
                }
                Ok(record)
            }).ok().map(|iter| iter.flatten().collect()).unwrap_or_default();

            DispatchResult { view: None,
                stdout: serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string()),
                stderr: String::new(),
                success: true,
                route: "mcp_manager:list".to_string(),
            }
        }
        "add_http" | "quick_connect" | "install_ref" | "runtime_status" | "ensure_runtime"
        | "search_registry" | "add_stdio" | "update" | "test" | "diagnose" | "list_tools" | "refresh" => {
            if let Some(transport) = params.get("transport").or_else(|| params.get("http_transport")).and_then(Value::as_str) {
                if !transport.is_empty() && !transport.trim().eq_ignore_ascii_case("streamable-http") {
                    return DispatchResult {
                        view: None,
                        success: false,
                        stdout: String::new(),
                        stderr: "不支持的传输协议，远程仅支持 streamable-http".into(),
                        route: format!("mcp_manager:{act}:unsupported_transport"),
                    };
                }
            }
            let result = run_operation(db, act, params);
            DispatchResult {
                view: None,
                success: result.is_ok(),
                route: format!("mcp_manager:{act}"),
                stdout: result.as_ref().map(Value::to_string).unwrap_or_default(),
                stderr: result.err().unwrap_or_default(),
            }
        }
        "delete" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let confirm = params.get("confirm").and_then(|v| v.as_bool()).unwrap_or(false);
            if name.is_empty() {
                return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: "❌ 缺少必填参数 name".to_string(),
                    success: false,
                    route: "mcp_manager:delete".to_string(),
                };
            }
            if !confirm {
                return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("⚠️ 警告：删除 MCP 插件 [{}] 将永久移除配置，请再次确认并在 command 中附带 confirm: true", name),
                    success: false,
                    route: "mcp_manager:delete".to_string(),
                };
            }
            let conn = match db.0.lock() {
                Ok(c) => c,
                Err(e) => return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("数据库锁获取失败: {}", e),
                    success: false,
                    route: "mcp_manager:delete".to_string(),
                },
            };
            let affected = conn.execute(
                "DELETE FROM mcp_plugins WHERE name=?1",
                rusqlite::params![name],
            );
            match affected {
                Ok(0) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: format!("❌ 未找到名为 [{}] 的 MCP 插件；请先用 list 查看现有插件", name),
                        success: false,
                        route: "mcp_manager:delete:not_found".to_string(),
                    };
                }
                Err(e) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: format!("删除插件 [{}] 写库失败: {}", name, e),
                        success: false,
                        route: "mcp_manager:delete".to_string(),
                    };
                }
                Ok(_) => {}
            }
            invalidate_plugin(name);

            DispatchResult { view: None,
                stdout: format!("✅ 已成功删除 MCP 插件 [{}]（运行中的插件将在下一次任务会话同步时卸载）", name),
                stderr: String::new(),
                success: true,
                route: "mcp_manager:delete".to_string(),
            }
        }
        // 引用式安装：包名/GitHub 地址/本地目录 → 解析+真实握手+落库。
        // 复用 UI「引用安装」同一核心；目录落点用应用数据目录的约定子路径。
        "toggle" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let enabled = params.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
            let conn = match db.0.lock() {
                Ok(c) => c,
                Err(e) => return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("数据库锁获取失败: {}", e),
                    success: false,
                    route: "mcp_manager:toggle".to_string(),
                },
            };
            let affected = conn.execute(
                "UPDATE mcp_plugins SET enabled=?1 WHERE name=?2",
                rusqlite::params![enabled as i64, name],
            );
            match affected {
                Ok(0) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: format!("❌ 未找到名为 [{}] 的 MCP 插件；请先用 list 查看现有插件", name),
                        success: false,
                        route: "mcp_manager:toggle:not_found".to_string(),
                    };
                }
                Err(e) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: format!("切换插件 [{}] 状态写库失败: {}", name, e),
                        success: false,
                        route: "mcp_manager:toggle".to_string(),
                    };
                }
                Ok(_) => {}
            }
            invalidate_plugin(name);

            DispatchResult { view: None,
                stdout: format!("✅ 插件 [{}] 已切换为 {}（将在下一次任务会话同步时生效）", name, if enabled { "启用" } else { "停用" }),
                stderr: String::new(),
                success: true,
                route: "mcp_manager:toggle".to_string(),
            }
        }
        _ => DispatchResult { view: None,
            stdout: String::new(),
            stderr: format!("❌ 未知的 mcp_manager 动作 action='{}'。支持的动作: list, runtime_status, ensure_runtime, search_registry, install_ref, add_http, quick_connect, add_stdio, update, test, diagnose, refresh, list_tools, toggle, delete", act),
            success: false,
            route: "mcp_manager:unknown".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    pub(super) fn test_db() -> DbState {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE mcp_plugins (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                command TEXT NOT NULL,
                args TEXT NOT NULL DEFAULT '[]',
                env TEXT NOT NULL DEFAULT '{}',
                capability_card TEXT NOT NULL DEFAULT '',
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL,
                url TEXT NOT NULL DEFAULT '',
                last_ok_at TEXT NOT NULL DEFAULT '',
                last_error TEXT NOT NULL DEFAULT '',
                tool_count INTEGER NOT NULL DEFAULT -1,
                headers TEXT NOT NULL DEFAULT '{}'
            );",
        )
        .unwrap();
        DbState(Arc::new(Mutex::new(conn)))
    }

    fn insert_plugin(db: &DbState, name: &str, env_json: &str) {
        let conn = db.0.lock().unwrap();
        conn.execute(
            "INSERT INTO mcp_plugins (id, name, command, args, env, capability_card, enabled, created_at, url, headers)
             VALUES ('pid-1', ?1, '', '[]', ?2, '', 1, '2026-01-01T00:00:00Z', 'https://example.com/mcp', '{}')",
            rusqlite::params![name, env_json],
        )
        .unwrap();
    }

    #[test]
    fn unknown_action_lists_only_implemented_actions() {
        let db = test_db();
        let result = dispatch(&db, "unknown", &json!({}));
        assert!(!result.success);
        // stderr 开头会回显用户传入的 action 名（合理）；
        // 关键是"支持的动作"推荐清单不得包含未实现 action
        let supported_list = result
            .stderr
            .split("支持的动作:")
            .nth(1)
            .unwrap_or_default();
        assert!(supported_list.contains("add_stdio"));
        assert!(!supported_list.contains("batch_import"));
        assert!(supported_list.contains("list"));
        assert!(supported_list.contains("add_http"));
        assert!(supported_list.contains("quick_connect"));
        assert!(supported_list.contains("install_ref"));
        assert!(supported_list.contains("toggle"));
        assert!(supported_list.contains("delete"));
    }

    #[test]
    fn tool_manual_does_not_advertise_unimplemented_actions() {
        let manual = include_str!("../../../prompts/tools/mcp_manager.md");
        for action in ["batch_import"] {
            for line in manual.lines() {
                if line.contains(action) {
                    assert!(
                        line.contains("不支持"),
                        "手册把未实现 action {} 声明为受支持动作: {}",
                        action,
                        line
                    );
                }
            }
        }
        assert!(manual.contains("`list`"));
        assert!(manual.contains("`add_http`"));
        assert!(manual.contains("`install_ref`"));
        assert!(manual.contains("`toggle`"));
        assert!(manual.contains("`delete`"));
    }

    #[test]
    fn rejects_unsupported_transport() {
        let db = test_db();
        let result = dispatch(
            &db,
            "add_http",
            &json!({
                "url": "https://example.com/mcp",
                "transport": "sse"
            }),
        );
        assert!(!result.success);
        assert!(result.stderr.contains("不支持"));
        assert!(result.stderr.contains("streamable-http"));
        assert_eq!(result.route, "mcp_manager:add_http:unsupported_transport");
    }

    #[test]
    fn delete_missing_plugin_fails_honestly() {
        let db = test_db();
        let result = dispatch(
            &db,
            "delete",
            &json!({ "name": "ghost-plugin", "confirm": true }),
        );
        assert!(!result.success);
        assert!(result.stderr.contains("未找到"));
        assert_eq!(result.route, "mcp_manager:delete:not_found");
    }

    #[test]
    fn toggle_missing_plugin_fails_honestly() {
        let db = test_db();
        let result = dispatch(
            &db,
            "toggle",
            &json!({ "name": "ghost-plugin", "enabled": false }),
        );
        assert!(!result.success);
        assert!(result.stderr.contains("未找到"));
        assert_eq!(result.route, "mcp_manager:toggle:not_found");
    }

    #[test]
    fn delete_removes_existing_plugin_with_confirm() {
        let db = test_db();
        insert_plugin(&db, "example", "{}");

        let no_confirm = dispatch(&db, "delete", &json!({ "name": "example" }));
        assert!(!no_confirm.success, "缺少 confirm 必须拒绝");

        let confirmed = dispatch(
            &db,
            "delete",
            &json!({ "name": "example", "confirm": true }),
        );
        assert!(confirmed.success);
        let conn = db.0.lock().unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM mcp_plugins", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn list_redacts_environment_values() {
        let db = test_db();
        let secret_value = "sk-super-secret-value-987654321";
        insert_plugin(
            &db,
            "example",
            &format!("{{\"API_TOKEN\": \"{}\"}}", secret_value),
        );

        let result = dispatch(&db, "list", &json!({}));
        assert!(result.success);
        assert!(
            !result.stdout.contains(secret_value),
            "env 值绝不能出现在 list 输出中"
        );
        assert!(result.stdout.contains("env_keys"));
        assert!(result.stdout.contains("API_TOKEN"));
        // 旧字段 env（含值）不再投影
        assert!(!result.stdout.contains("\"env\":"));
    }

    #[test]
    fn redact_sensitive_args_masks_flag_values() {
        // 覆盖三种形态：独立旗标 + 下一参数、=value 形式、Bearer 前缀
        let args = vec![
            json!("server-start"),
            json!("--api-key"),
            json!("sk-args-secret-abcdef"),
            json!("--token=inline-secret-123"),
            json!("--verbose"),
            json!("Bearer bearer-secret-xyz"),
            json!("--output"),
            json!("/tmp/result.json"),
        ];
        let (safe_args, redacted) = redact_sensitive_args(&args);

        assert!(redacted);
        let rendered = serde_json::to_string(&safe_args).unwrap();
        assert!(!rendered.contains("sk-args-secret-abcdef"));
        assert!(!rendered.contains("inline-secret-123"));
        assert!(!rendered.contains("bearer-secret-xyz"));
        assert!(rendered.contains("[REDACTED]"));
        // 非敏感旗标与其值必须原样保留
        assert!(rendered.contains("--verbose"));
        assert!(rendered.contains("/tmp/result.json"));
        assert!(rendered.contains("server-start"));
    }

    #[test]
    fn redact_sensitive_args_keeps_unrelated_flags() {
        // 相近词但非敏感完整单词（如 --monkey、--workspace-keyboard）不得误伤
        let args = vec![json!("--monkey"), json!("--workspace-keyboard")];
        let (safe_args, redacted) = redact_sensitive_args(&args);
        assert!(!redacted);
        assert_eq!(safe_args, args);
    }

    #[test]
    fn list_redacts_sensitive_args_values() {
        let db = test_db();
        // 构造含 token 的 args 与 env：两者都不能泄漏到模型可见输出
        let secret_in_args = "sk-args-leak-token-42";
        let env_json = "{\"API_TOKEN\": \"sk-env-leak-token-99\"}".to_string();
        let args_json = format!("[\"--token\", \"{}\"]", secret_in_args);
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO mcp_plugins (id, name, command, args, env, capability_card, enabled, created_at, url, headers)
                 VALUES ('pid-2', 'arg-leak', '', ?1, ?2, '', 1, '2026-01-01T00:00:00Z', 'https://example.com/mcp', '{}')",
                rusqlite::params![args_json, env_json],
            )
            .unwrap();
        }

        let result = dispatch(&db, "list", &json!({}));
        assert!(result.success);
        assert!(
            !result.stdout.contains(secret_in_args),
            "args 中的 token 绝不能出现在 list 输出"
        );
        assert!(!result.stdout.contains("sk-env-leak-token-99"));
        assert!(result.stdout.contains("[REDACTED]"));
        assert!(result.stdout.contains("args_redacted"));
    }
}
