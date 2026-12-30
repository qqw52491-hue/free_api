mod profile;
use crate::agent::types::DispatchResult;
use crate::db::DbState;
use crate::llm::{model_limit_or_default, DEFAULT_MODEL_CONTEXT_WINDOW, DEFAULT_MODEL_MAX_TOKENS};

/// 与真实 handler 对齐的查询动作；不能仅因调用方声称 read/list 就放宽。
pub(crate) fn is_readonly_action(action: &str) -> bool {
    matches!(
        action,
        "list_specs" | "list_platforms" | "list_models" | "preview_request" | "key_usage"
    )
}

fn parse_provider_capabilities_param(params: &serde_json::Value) -> Result<Option<String>, String> {
    let Some(raw) = params.get("provider_capabilities") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    match raw {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                Ok(Some("{}".to_string()))
            } else {
                serde_json::to_string_pretty(raw)
                    .map(Some)
                    .map_err(|e| format!("provider_capabilities 序列化失败: {}", e))
            }
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(Some("{}".to_string()));
            }
            let parsed: serde_json::Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("❌ provider_capabilities JSON 解析失败: {}", e))?;
            match parsed.as_object() {
                Some(map) if map.is_empty() => Ok(Some("{}".to_string())),
                Some(_) => serde_json::to_string_pretty(&parsed)
                    .map(Some)
                    .map_err(|e| format!("provider_capabilities 序列化失败: {}", e)),
                None => Err(
                    "❌ provider_capabilities 必须是 JSON 对象（如 {\"base\":{},\"tiers\":{}}）"
                        .to_string(),
                ),
            }
        }
        _ => Err("❌ provider_capabilities 必须是 JSON 对象或 JSON 对象字符串".to_string()),
    }
}

struct ResolvedModelRow {
    id: String,
    platform_id: String,
    platform_name: String,
    base_url: String,
    name: String,
    display_name: String,
    context_window: i64,
    max_tokens: i64,
    temperature: f64,
    provider_capabilities: String,
    request_timeout_secs: u32,
    enabled: bool,
}

fn query_model_rows(
    conn: &rusqlite::Connection,
    sql_where: &str,
    bind: Option<&str>,
) -> Result<Vec<ResolvedModelRow>, String> {
    let sql = format!(
        "SELECT m.id, m.platform_id, p.name, p.base_url,
                m.name, m.display_name, m.context_window, m.max_tokens, m.temperature,
                COALESCE(m.provider_capabilities, '{{}}'), m.enabled, m.request_timeout_secs
         FROM models m
         JOIN platforms p ON p.id = m.platform_id
         WHERE {}
         ORDER BY m.created_at DESC",
        sql_where
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("查询模型失败: {}", e))?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bind), |row| {
            Ok(ResolvedModelRow {
                id: row.get(0)?,
                platform_id: row.get(1)?,
                platform_name: row.get(2)?,
                base_url: row.get(3)?,
                name: row.get(4)?,
                display_name: row.get(5)?,
                context_window: row.get(6)?,
                max_tokens: row.get(7)?,
                temperature: row.get(8)?,
                provider_capabilities: row.get(9)?,
                request_timeout_secs: row.get(11)?,
                enabled: row.get::<_, i64>(10)? != 0,
            })
        })
        .map_err(|e| format!("查询模型失败: {}", e))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e|format!("读取模型配置失败: {e}"))
}

fn resolve_model_row(
    conn: &rusqlite::Connection,
    params: &serde_json::Value,
) -> Result<ResolvedModelRow, String> {
    let platform_filter = params
        .get("platform_id")
        .or_else(|| params.get("platform_name"))
        .or_else(|| params.get("platform"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let model_id_param = params
        .get("model_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let model_name_param = params
        .get("model_name")
        .or_else(|| params.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(mid) = model_id_param {
        let mut by_id = query_model_rows(conn, "m.id = ?1", Some(mid))?;
        if by_id.len() == 1 {
            return Ok(by_id.remove(0));
        }
    }

    let lookup_name = model_name_param.or(model_id_param).ok_or_else(|| {
        "❌ 缺少必填参数 model_id 或 model_name。可先调用 `list_models` 查看已有模型。".to_string()
    })?;

    let mut matches = query_model_rows(conn, "m.name = ?1", Some(lookup_name))?;
    if let Some(pf) = platform_filter {
        matches.retain(|row| row.platform_id == pf || row.platform_name == pf);
    }

    match matches.len() {
        0 => Err(format!(
            "未找到模型 [{}]。请先调用 `list_models` 确认模型 ID、名称与所属平台。",
            lookup_name
        )),
        1 => Ok(matches.remove(0)),
        _ => {
            let choices: Vec<String> = matches
                .iter()
                .map(|m| format!("{} (平台: {}, model_id: {})", m.name, m.platform_name, m.id))
                .collect();
            Err(format!(
                "找到多个同名模型 [{}]：{}。请显式传 `model_id` 或附加 `platform_name` 消歧。",
                lookup_name,
                choices.join("；")
            ))
        }
    }
}

pub fn dispatch(db: &DbState, action: &str, params: &serde_json::Value) -> DispatchResult {
    let conn = match db.0.lock() {
        Ok(c) => c,
        Err(e) => {
            return DispatchResult { view: None,
                stdout: String::new(),
                stderr: format!("数据库锁获取失败: {}", e),
                success: false,
                route: "model_manager".to_string(),
            }
        }
    };

    let act = if !action.is_empty() {
        action
    } else {
        params
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("list_specs")
    };

    let invalid = |error: String| DispatchResult {
        view: None, stdout: String::new(), stderr: error, success: false,
        route: format!("model_manager:{act}"),
    };
    let timeout = match params.get("request_timeout_secs") {
        Some(value) if matches!(act, "add_model" | "update_model" | "preview_request") => {
            match value.as_u64().and_then(|v| u32::try_from(v).ok()) {
                Some(seconds) => Some(seconds),
                None => return invalid("request_timeout_secs 应为非负整数秒，0 沿用默认，未写入".into()),
            }
        }
        _ => None,
    };
    let round_robin = params.get("key_round_robin").and_then(|v| v.as_bool());
    let shared = params.get("shared_rate_limit").and_then(|v| v.as_bool());
    if matches!(act, "add_platform" | "update_platform") {
        for name in ["key_round_robin","shared_rate_limit"] {
            if params.get(name).is_some_and(|v| !v.is_boolean()) {
                return invalid(format!("{name} 必须是布尔值，未写入"));
            }
        }
        if let Some(keys) = params.get("api_keys") {
            if keys.as_array().is_none_or(|items|items.iter().any(|v|!v.is_string())) {
                return invalid("api_keys 必须是字符串数组，未写入".into());
            }
        }
    }
    match act {
        "key_usage" => {
            let Some(id) = params.get("platform_id").and_then(|v|v.as_str()) else {
                return invalid("缺少 platform_id，请用 list_platforms 获取".into());
            };
            match crate::llm::key_pool::platform_totals(&conn, id) {
                Ok(usage) => DispatchResult {view:None, success:true, stderr:String::new(),
                    stdout:serde_json::to_string_pretty(&usage).unwrap_or_default(),
                    route:"model_manager:key_usage".into()},
                Err(e)=>invalid(format!("读取平台 Key 统计失败: {e}")),
            }
        }
        "list_specs" => {
            match crate::db::get_all_model_specs(&conn) {
                Ok(specs) => DispatchResult { view: None,
                    stdout: serde_json::to_string_pretty(&specs).unwrap_or_else(|_| "[]".to_string()),
                    stderr: String::new(),
                    success: true,
                    route: "model_manager:list_specs".to_string(),
                },
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("获取模型规格列表失败: {}", e),
                    success: false,
                    route: "model_manager:list_specs".to_string(),
                },
            }
        }
        "upsert_spec" => {
            let name = match params.get("name").and_then(|v| v.as_str()) {
                Some(n) if !n.trim().is_empty() => n.trim().to_string(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 name (模型规格名称)".to_string(),
                        success: false,
                        route: "model_manager:upsert_spec".to_string(),
                    }
                }
            };
            let context_window = params
                .get("context_window")
                .and_then(|v| v.as_i64())
                .unwrap_or(DEFAULT_MODEL_CONTEXT_WINDOW);
            let max_tokens = params
                .get("max_tokens")
                .and_then(|v| v.as_i64())
                .unwrap_or(DEFAULT_MODEL_MAX_TOKENS);
            let supports_thinking = params
                .get("supports_thinking")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let default_temperature = params
                .get("default_temperature")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.7);
            let description = params
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let spec = crate::db::ModelSpec {
                id: uuid::Uuid::new_v4().to_string(),
                name: name.clone(),
                context_window,
                max_tokens,
                supports_thinking,
                default_temperature,
                description,
                created_at: chrono::Utc::now().to_rfc3339(),
            };

            match crate::db::upsert_model_spec_record(&conn, &spec) {
                Ok(_) => DispatchResult { view: None,
                    stdout: format!(
                        "✅ 成功保存模型规格 [{}] (context_window: {}, max_tokens: {}, supports_thinking: {})",
                        spec.name, spec.context_window, spec.max_tokens, spec.supports_thinking
                    ),
                    stderr: String::new(),
                    success: true,
                    route: "model_manager:upsert_spec".to_string(),
                },
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("保存模型规格失败: {}", e),
                    success: false,
                    route: "model_manager:upsert_spec".to_string(),
                },
            }
        }
        "delete_spec" => {
            let target = match params
                .get("name")
                .or_else(|| params.get("id"))
                .and_then(|v| v.as_str())
            {
                Some(t) if !t.trim().is_empty() => t.trim(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 name 或 id (要删除的模型规格)".to_string(),
                        success: false,
                        route: "model_manager:delete_spec".to_string(),
                    }
                }
            };

            let confirm = params
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !confirm {
                return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!(
                        "⚠️ 警告：删除规格 [{}] 将影响所有基于该规格引用的模型配置。如确认删除，请再次调用并传入 confirm: true。",
                        target
                    ),
                    success: false,
                    route: "model_manager:delete_spec".to_string(),
                };
            }

            match crate::db::delete_model_spec_record(&conn, target) {
                Ok(count) => {
                    if count > 0 {
                        DispatchResult { view: None,
                            stdout: format!("✅ 已成功删除模型规格 [{}]", target),
                            stderr: String::new(),
                            success: true,
                            route: "model_manager:delete_spec".to_string(),
                        }
                    } else {
                        DispatchResult { view: None,
                            stdout: String::new(),
                            stderr: format!("未找到名称或ID为 [{}] 的模型规格", target),
                            success: false,
                            route: "model_manager:delete_spec".to_string(),
                        }
                    }
                }
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("删除模型规格失败: {}", e),
                    success: false,
                    route: "model_manager:delete_spec".to_string(),
                },
            }
        }
        "list_platforms" => {
            let mut stmt = match conn.prepare(
                "SELECT id, name, base_url, created_at, key_round_robin, shared_rate_limit FROM platforms ORDER BY created_at DESC",
            ) {
                Ok(s) => s,
                Err(e) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: format!("查询平台失败: {}", e),
                        success: false,
                        route: "model_manager:list_platforms".to_string(),
                    }
                }
            };

            let platforms: Vec<serde_json::Value> = stmt
                .query_map([], |row| {
                    Ok(serde_json::json!({
                        "id": row.get::<_, String>(0)?,
                        "name": row.get::<_, String>(1)?,
                        "base_url": row.get::<_, String>(2)?,
                        "created_at": row.get::<_, String>(3)?,
                        "key_round_robin": row.get::<_,bool>(4)?,
                        "shared_rate_limit": row.get::<_,bool>(5)?,
                    }))
                })
                .ok()
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default();

            DispatchResult { view: None,
                stdout: serde_json::to_string_pretty(&platforms).unwrap_or_else(|_| "[]".to_string()),
                stderr: String::new(),
                success: true,
                route: "model_manager:list_platforms".to_string(),
            }
        }
        "add_platform" => {
            let name = match params.get("name").and_then(|v| v.as_str()) {
                Some(n) if !n.trim().is_empty() => n.trim().to_string(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 name (平台名称，如 OpenRouter)".to_string(),
                        success: false,
                        route: "model_manager:add_platform".to_string(),
                    }
                }
            };
            let base_url = match params.get("base_url").and_then(|v| v.as_str()) {
                Some(u) if !u.trim().is_empty() => u.trim().to_string(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 base_url (API 基础地址，如 https://openrouter.ai/api/v1)".to_string(),
                        success: false,
                        route: "model_manager:add_platform".to_string(),
                    }
                }
            };
            let api_key = if let Some(keys_arr) = params.get("api_keys").and_then(|v| v.as_array()) {
                let list: Vec<String> = keys_arr
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                list.join("\n")
            } else {
                params.get("api_key").and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
            };

            let parsed_keys = crate::llm::parse_api_keys(&api_key);
            let key_info = if parsed_keys.len() > 1 {
                format!("，已配置 {} 个 API Key (支持限流/欠费自动切换轮换)", parsed_keys.len())
            } else {
                String::new()
            };

            let platform_id = uuid::Uuid::new_v4().to_string();
            let now = chrono::Utc::now().to_rfc3339();

            match conn.execute(
                "INSERT INTO platforms (id, name, base_url, api_key, created_at, key_round_robin, shared_rate_limit) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![platform_id, name, base_url, api_key, now, round_robin.unwrap_or_default(), shared.unwrap_or_default()],
            ) {
                Ok(_) => DispatchResult { view: None,
                    stdout: format!(
                        "✅ 成功添加平台 [{}] (base_url: {}, ID: {}){}",
                        name, base_url, platform_id, key_info
                    ),
                    stderr: String::new(),
                    success: true,
                    route: "model_manager:add_platform".to_string(),
                },
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("添加平台失败: {}", e),
                    success: false,
                    route: "model_manager:add_platform".to_string(),
                },
            }
        }
        "update_platform" => {
            let platform_target = match params
                .get("platform_id")
                .or_else(|| params.get("platform_name"))
                .or_else(|| params.get("id"))
                .and_then(|v| v.as_str())
            {
                Some(p) if !p.trim().is_empty() => p.trim(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 platform_id 或 platform_name (要更新的平台标识)".to_string(),
                        success: false,
                        route: "model_manager:update_platform".to_string(),
                    }
                }
            };

            let platform_row: Result<(String, String, String, String), rusqlite::Error> = conn.query_row(
                "SELECT id, name, base_url, api_key FROM platforms WHERE id = ?1 OR name = ?1 LIMIT 1",
                rusqlite::params![platform_target],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            );

            let (id, cur_name, cur_base_url, cur_api_key) = match platform_row {
                Ok(vals) => vals,
                Err(_) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: format!("未找到平台 [{}]。请先调用 `list_platforms` 确认已有平台。", platform_target),
                        success: false,
                        route: "model_manager:update_platform".to_string(),
                    }
                }
            };

            let new_name = params.get("name").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or(cur_name);
            let new_base_url = params.get("base_url").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or(cur_base_url);
            let new_api_key = if let Some(keys_arr) = params.get("api_keys").and_then(|v| v.as_array()) {
                let list: Vec<String> = keys_arr
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                list.join("\n")
            } else if let Some(k) = params.get("api_key").and_then(|v| v.as_str()) {
                k.trim().to_string()
            } else {
                cur_api_key
            };

            let parsed_keys = crate::llm::parse_api_keys(&new_api_key);
            let key_info = if parsed_keys.len() > 1 {
                format!(" (共配置 {} 个 API Key，支持欠费/限流自动切换)", parsed_keys.len())
            } else {
                String::new()
            };

            match conn.execute(
                "UPDATE platforms SET name = ?1, base_url = ?2, api_key = ?3, key_round_robin = COALESCE(?5,key_round_robin), shared_rate_limit = COALESCE(?6,shared_rate_limit) WHERE id = ?4",
                rusqlite::params![new_name, new_base_url, new_api_key, id, round_robin, shared],
            ) {
                Ok(_) => DispatchResult { view: None,
                    stdout: format!(
                        "✅ 成功更新平台 [{}] (base_url: {}, ID: {}){}",
                        new_name, new_base_url, id, key_info
                    ),
                    stderr: String::new(),
                    success: true,
                    route: "model_manager:update_platform".to_string(),
                },
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("更新平台失败: {}", e),
                    success: false,
                    route: "model_manager:update_platform".to_string(),
                },
            }
        }
        "add_model" => {
            let platform_target = match params
                .get("platform_id")
                .or_else(|| params.get("platform_name"))
                .or_else(|| params.get("platform"))
                .and_then(|v| v.as_str())
            {
                Some(p) if !p.trim().is_empty() => p.trim(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 platform_id 或 platform_name".to_string(),
                        success: false,
                        route: "model_manager:add_model".to_string(),
                    }
                }
            };

            let model_name = match params
                .get("model_name")
                .or_else(|| params.get("model_id"))
                .or_else(|| params.get("name"))
                .and_then(|v| v.as_str())
            {
                Some(m) if !m.trim().is_empty() => m.trim().to_string(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 model_name (实际模型标识)".to_string(),
                        success: false,
                        route: "model_manager:add_model".to_string(),
                    }
                }
            };

            let platform_id_res: Result<String, String> = conn
                .query_row(
                    "SELECT id FROM platforms WHERE id = ?1 OR name = ?1 LIMIT 1",
                    rusqlite::params![platform_target],
                    |row| row.get(0),
                )
                .map_err(|_| format!("未找到平台 [{}]。`add_model` 只能向已有平台添加模型；请先调用 `list_platforms` 确认已有平台，或先调用 `add_platform` 创建平台。", platform_target));

            let platform_id = match platform_id_res {
                Ok(id) => id,
                Err(e) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: e,
                        success: false,
                        route: "model_manager:add_model".to_string(),
                    }
                }
            };

            let spec_name = params.get("spec_name").and_then(|v| v.as_str());
            let (mut cw, mut mt, mut temp) = (DEFAULT_MODEL_CONTEXT_WINDOW, DEFAULT_MODEL_MAX_TOKENS, 0.7);

            if let Some(sn) = spec_name {
                if let Ok((spec_cw, spec_mt, spec_temp)) = conn.query_row(
                    "SELECT context_window, max_tokens, default_temperature FROM model_specs WHERE name = ?1 OR id = ?1",
                    rusqlite::params![sn],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?)),
                ) {
                    cw = spec_cw;
                    mt = spec_mt;
                    temp = spec_temp;
                }
            }

            if let Some(val) = params.get("context_window").and_then(|v| v.as_i64()) {
                cw = val;
            }
            if let Some(val) = params.get("max_tokens").and_then(|v| v.as_i64()) {
                mt = val;
            }
            if let Some(val) = params.get("temperature").and_then(|v| v.as_f64()) {
                temp = val;
            }
            let cw = model_limit_or_default(cw, DEFAULT_MODEL_CONTEXT_WINDOW);
            let mt = model_limit_or_default(mt, DEFAULT_MODEL_MAX_TOKENS);

            let display_name = params
                .get("display_name")
                .and_then(|v| v.as_str())
                .unwrap_or(&model_name)
                .to_string();

            let provider_capabilities = match profile::candidate("{}", params, true) {
                Ok(cap) => cap,
                Err(e) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: e,
                        success: false,
                        route: "model_manager:add_model".to_string(),
                    }
                }
            };

            let warnings = crate::llm::profile_warnings(&serde_json::from_str(&provider_capabilities).unwrap_or_default());
            let model_id = uuid::Uuid::new_v4().to_string();
            let now = chrono::Utc::now().to_rfc3339();

            match conn.execute(
                "INSERT INTO models (id, platform_id, name, display_name, context_window, max_tokens, temperature, provider_capabilities, enabled, created_at, request_timeout_secs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10)",
                rusqlite::params![model_id, platform_id, model_name, display_name, cw, mt, temp, provider_capabilities, now, timeout.unwrap_or_default()],
            ) {
                Ok(_) => DispatchResult { view: None,
                    stdout: format!(
                        "✅ 成功将模型 [{}] 添加至平台 [{}] (ID: {}, 上下文窗口: {}, 最大Tokens: {}, provider_capabilities: {})\n{}",
                        model_name, platform_target, model_id, cw, mt, provider_capabilities, warnings.join("\n")
                    ),
                    stderr: String::new(),
                    success: true,
                    route: "model_manager:add_model".to_string(),
                },
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("添加模型失败: {}", e),
                    success: false,
                    route: "model_manager:add_model".to_string(),
                },
            }
        }
        "list_models" => {
            let platform_filter = params
                .get("platform_id")
                .or_else(|| params.get("platform_name"))
                .or_else(|| params.get("platform"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let rows = if let Some(pf) = platform_filter {
                query_model_rows(&conn, "p.id = ?1 OR p.name = ?1", Some(pf))
            } else {
                query_model_rows(&conn, "1", None)
            };

            match rows {
                Ok(list) => {
                    let payload: Vec<serde_json::Value> = list
                        .into_iter()
                        .map(|m| {
                            let cap_json: serde_json::Value =
                                serde_json::from_str(&m.provider_capabilities)
                                    .unwrap_or_else(|_| serde_json::json!({}));
                            serde_json::json!({
                                "id": m.id,
                                "platform_id": m.platform_id,
                                "platform_name": m.platform_name,
                                "base_url": m.base_url,
                                "name": m.name,
                                "display_name": m.display_name,
                                "context_window": m.context_window,
                                "max_tokens": m.max_tokens,
                                "temperature": m.temperature,
                                "request_timeout_secs": m.request_timeout_secs,
                                "enabled": m.enabled,
                                "provider_capabilities": cap_json,
                            })
                        })
                        .collect();
                    DispatchResult { view: None,
                        stdout: serde_json::to_string_pretty(&payload)
                            .unwrap_or_else(|_| "[]".to_string()),
                        stderr: String::new(),
                        success: true,
                        route: "model_manager:list_models".to_string(),
                    }
                }
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: e,
                    success: false,
                    route: "model_manager:list_models".to_string(),
                },
            }
        }
        "update_model" => {
            let existing = match resolve_model_row(&conn, params) {
                Ok(row) => row,
                Err(e) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: e,
                        success: false,
                        route: "model_manager:update_model".to_string(),
                    }
                }
            };

            let new_capabilities = match profile::candidate(&existing.provider_capabilities, params, true) {
                Ok(raw) => raw,
                Err(error) => return invalid(error),
            };
            let (new_context_window,new_max_tokens,new_temperature) = match profile::limits(&existing,params) {
                Ok(values) => values,
                Err(error) => return invalid(error),
            };

            let new_display_name = params
                .get("display_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| existing.display_name.clone());

            let new_timeout = timeout.unwrap_or(existing.request_timeout_secs);
            let new_enabled = match params.get("enabled") {
                Some(v) if !v.is_null() => match v.as_bool() {
                    Some(flag) => flag,
                    None => {
                        return DispatchResult { view: None,
                            stdout: String::new(),
                            stderr: "❌ enabled 必须是布尔值".to_string(),
                            success: false,
                            route: "model_manager:update_model".to_string(),
                        }
                    }
                },
                _ => existing.enabled,
            };

            match conn.execute(
                "UPDATE models
                 SET display_name = ?1,
                     context_window = ?2,
                     max_tokens = ?3,
                     temperature = ?4,
                     provider_capabilities = ?5,
                     enabled = ?6,
                     request_timeout_secs = ?8,
                     status = CASE WHEN request_timeout_secs != ?8 THEN 'unknown' ELSE status END,
                     latency_ms = CASE WHEN request_timeout_secs != ?8 THEN 0 ELSE latency_ms END
                 WHERE id = ?7",
                rusqlite::params![
                    new_display_name,
                    new_context_window,
                    new_max_tokens,
                    new_temperature,
                    new_capabilities,
                    if new_enabled { 1 } else { 0 },
                    existing.id,
                    new_timeout
                ],
            ) {
                Ok(_) => {
                    let cap_json: serde_json::Value = serde_json::from_str(&new_capabilities)
                        .unwrap_or_else(|_| serde_json::json!({}));
                    let summary = serde_json::json!({
                        "id": existing.id,
                        "platform_id": existing.platform_id,
                        "platform_name": existing.platform_name,
                        "name": existing.name,
                        "display_name": new_display_name,
                        "context_window": new_context_window,
                        "max_tokens": new_max_tokens,
                        "temperature": new_temperature,
                        "request_timeout_secs": new_timeout,
                        "enabled": new_enabled,
                        "warnings": crate::llm::profile_warnings(&cap_json),
                        "provider_capabilities": cap_json,
                    });
                    DispatchResult { view: None,
                        stdout: format!(
                            "✅ 已更新模型 [{}] ({})\n{}",
                            existing.name,
                            existing.platform_name,
                            serde_json::to_string_pretty(&summary)
                                .unwrap_or_else(|_| "{}".to_string())
                        ),
                        stderr: String::new(),
                        success: true,
                        route: "model_manager:update_model".to_string(),
                    }
                }
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("更新模型失败: {}", e),
                    success: false,
                    route: "model_manager:update_model".to_string(),
                },
            }
        }
        "preview_request" => {
            let existing = match resolve_model_row(&conn, params) {
                Ok(row) => row,
                Err(e) => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: e,
                        success: false,
                        route: "model_manager:preview_request".to_string(),
                    }
                }
            };

            let preview_capabilities = match profile::candidate(&existing.provider_capabilities, params, false) {
                Ok(raw) => raw,
                Err(error) => return invalid(error),
            };
            let (window,limit,temp) = match profile::limits(&existing,params) {
                Ok(values) => values,
                Err(error) => return invalid(error),
            };
            let mut cfg = match crate::llm::ModelConfig::from_conn_readonly(&conn, &existing.id) {
                Ok(config) => config,
                Err(error) => return invalid(error),
            };
            cfg.provider_capabilities = preview_capabilities;
            cfg.context_window = model_limit_or_default(window, DEFAULT_MODEL_CONTEXT_WINDOW);
            cfg.max_tokens = model_limit_or_default(limit, DEFAULT_MODEL_MAX_TOKENS);
            cfg.temperature = temp;
            cfg.request_timeout_secs = timeout.unwrap_or(existing.request_timeout_secs);

            let requested_effort = params
                .get("reasoning_effort")
                .or_else(|| params.get("effort"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let out = cfg.preview_requests(requested_effort);
            DispatchResult { view: None,
                stdout: serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_string()),
                stderr: String::new(),
                success: true,
                route: "model_manager:preview_request".to_string(),
            }
        }
        "delete_model" => {
            let target = match params
                .get("model_id")
                .or_else(|| params.get("model_name"))
                .and_then(|v| v.as_str())
            {
                Some(m) if !m.trim().is_empty() => m.trim(),
                _ => {
                    return DispatchResult { view: None,
                        stdout: String::new(),
                        stderr: "❌ 缺少必填参数 model_id 或 model_name".to_string(),
                        success: false,
                        route: "model_manager:delete_model".to_string(),
                    }
                }
            };

            let confirm = params
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !confirm {
                return DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!(
                        "⚠️ 警告：从渠道删除模型 [{}] 将无法在对话中选择该模型。如确认删除，请再次调用并传入 confirm: true。",
                        target
                    ),
                    success: false,
                    route: "model_manager:delete_model".to_string(),
                };
            }

            match conn.execute(
                "DELETE FROM models WHERE id = ?1 OR name = ?1",
                rusqlite::params![target],
            ) {
                Ok(count) => {
                    if count > 0 {
                        DispatchResult { view: None,
                            stdout: format!("✅ 已成功删除模型 [{}] (受影响行数: {})", target, count),
                            stderr: String::new(),
                            success: true,
                            route: "model_manager:delete_model".to_string(),
                        }
                    } else {
                        DispatchResult { view: None,
                            stdout: String::new(),
                            stderr: format!("未找到标识为 [{}] 的模型", target),
                            success: false,
                            route: "model_manager:delete_model".to_string(),
                        }
                    }
                }
                Err(e) => DispatchResult { view: None,
                    stdout: String::new(),
                    stderr: format!("删除模型失败: {}", e),
                    success: false,
                    route: "model_manager:delete_model".to_string(),
                },
            }
        }
        _ => DispatchResult { view: None,
            stdout: String::new(),
            stderr: format!(
                "❌ 未知的 model_manager 动作 action='{}'。\n💡 支持的常用动作及范例:\n  - 查平台: {{\"tool\": \"model_manager\", \"action\": \"list_platforms\"}}\n  - 查模型: {{\"tool\": \"model_manager\", \"action\": \"list_models\", \"params\": {{\"platform_name\": \"default\"}}}}\n  - 添加模型: {{\"tool\": \"model_manager\", \"action\": \"add_model\", \"params\": {{\"platform_name\": \"default\", \"model_name\": \"model-id\", \"context_window\": 256000, \"max_tokens\": 16384, \"provider_capabilities\": {{\"tiers\": {{\"high\": {{\"reasoning_effort\": \"high\"}}}}}}}}}}\n  - 更新模型: {{\"tool\": \"model_manager\", \"action\": \"update_model\", \"params\": {{\"model_name\": \"model-id\", \"capabilities_patch\": {{\"tiers\": {{\"off\": {{\"thinking\": {{\"type\": \"disabled\"}}}}, \"high\": {{\"thinking\": {{\"type\": \"enabled\", \"budget_tokens\": 16384}}}}}}}}}}}}\n  - 预览请求体: {{\"tool\": \"model_manager\", \"action\": \"preview_request\", \"params\": {{\"model_name\": \"model-id\"}}}}\n  (其余支持动作: add_platform, update_platform, key_usage, delete_model, list_specs, upsert_spec, delete_spec)",
                act
            ),
            success: false,
            route: "model_manager:unknown".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_state() -> (std::path::PathBuf, DbState) {
        let base =
            std::env::temp_dir().join(format!("free-api-model-manager-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let conn = crate::db::init_db(&base.join("test.db")).unwrap();
        (
            base,
            DbState(std::sync::Arc::new(std::sync::Mutex::new(conn))),
        )
    }

    #[test]
    fn adding_model_to_missing_platform_returns_recoverable_next_action() {
        let (base, state) = test_state();
        let result = dispatch(
            &state,
            "add_model",
            &json!({
                "platform_name": "not-configured",
                "model_name": "test-model",
            }),
        );

        assert!(!result.success);
        assert!(result.stderr.contains("未找到平台 [not-configured]"));
        assert!(result.stderr.contains("list_platforms"));
        assert!(result.stderr.contains("add_platform"));
        assert!(!result.stderr.contains("Query returned no rows"));
        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn adding_platform_then_model_satisfies_the_platform_dependency() {
        let (base, state) = test_state();
        let platform = dispatch(
            &state,
            "add_platform",
            &json!({
                "name": "test-provider",
                "base_url": "https://example.invalid/v1",
                "api_keys": ["test-key-1", "test-key-2"],
            }),
        );
        assert!(platform.success, "{}", platform.stderr);
        assert!(platform.stdout.contains("2 个 API Key"));

        let update_res = dispatch(
            &state,
            "update_platform",
            &json!({
                "platform_name": "test-provider",
                "api_keys": ["test-key-new1", "test-key-new2", "test-key-new3"],
            }),
        );
        assert!(update_res.success, "{}", update_res.stderr);
        assert!(update_res.stdout.contains("3 个 API Key"));

        let model = dispatch(
            &state,
            "add_model",
            &json!({
                "platform_name": "test-provider",
                "model_name": "test-model",
            }),
        );
        assert!(model.success, "{}", model.stderr);
        assert_eq!(model.route, "model_manager:add_model");

        let listed = dispatch(
            &state,
            "list_models",
            &json!({ "platform_name": "test-provider" }),
        );
        assert!(listed.success, "{}", listed.stderr);
        assert!(listed.stdout.contains("test-model"));
        assert!(!listed.stdout.contains("test-key-new1"));

        let invalid_update = dispatch(
            &state,
            "update_model",
            &json!({
                "platform_name": "test-provider",
                "model_name": "test-model",
                "provider_capabilities": "[1,2,3]",
            }),
        );
        assert!(!invalid_update.success);
        assert!(invalid_update.stderr.contains("JSON 对象"));

        let updated = dispatch(
            &state,
            "update_model",
            &json!({
                "platform_name": "test-provider",
                "model_name": "test-model",
                "context_window": 200000,
                "max_tokens": 32768,
                "provider_capabilities": {
                    "base": { "response_format": { "type": "json_object" } },
                    "tiers": {
                        "off": { "thinking": { "type": "disabled" } },
                        "low": { "thinking": { "type": "enabled", "budget_tokens": 2048 } },
                        "high": { "thinking": { "type": "enabled", "budget_tokens": 16384 } }
                    },
                    "remove_fields": ["temperature", "top_p"]
                }
            }),
        );
        assert!(updated.success, "{}", updated.stderr);
        assert_eq!(updated.route, "model_manager:update_model");

        let preview = dispatch(
            &state,
            "preview_request",
            &json!({
                "platform_name": "test-provider",
                "model_name": "test-model"
            }),
        );
        assert!(preview.success, "{}", preview.stderr);
        assert_eq!(preview.route, "model_manager:preview_request");
        let parsed_preview: serde_json::Value = serde_json::from_str(&preview.stdout).unwrap();
        assert_eq!(parsed_preview["requests"]["off"]["thinking"]["type"], "disabled");
        assert_eq!(parsed_preview["requests"]["low"]["thinking"]["budget_tokens"], 2048);
        assert_eq!(parsed_preview["requests"]["high"]["thinking"]["budget_tokens"], 16384);
        assert!(parsed_preview["requests"]["high"].get("temperature").is_none());

        assert!(is_readonly_action("list_models"));
        assert!(is_readonly_action("preview_request"));
        assert!(!is_readonly_action("update_model"));

        drop(state);
        let _ = std::fs::remove_dir_all(base);
    }
    #[test]
    fn manual_patch_previews_without_writing_and_preserves_unrelated_settings() {
        let (base,state) = test_state();
        let initial = json!({
            "cache":{"block_size":128},"mid_conversation_system":true,
            "tiers":{"auto":{"foo":"keep"},"high":{"extra":{"keep":42}},"xhigh":{"custom":true}},
            "base":{"parallel_tool_calls":true},"other_metadata":{"a":1}
        });
        {
            let conn=state.0.lock().unwrap();
            conn.execute("INSERT INTO platforms(id,name,base_url,api_key,created_at) VALUES ('p','P','https://example.test','private-test-token','now')",[]).unwrap();
            conn.execute("INSERT INTO models(id,platform_id,name,display_name,provider_capabilities,created_at) VALUES ('example-model-id','p','demo','demo',?1,'now')",[initial.to_string()]).unwrap();
        }
        let read = |action,params| {
            let result=dispatch(&state,action,&params);
            assert!(result.success,"{}",result.stderr);
            assert!(!result.stdout.contains("private-test-token"));
            serde_json::from_str::<serde_json::Value>(&result.stdout).unwrap()
        };
        let saved=||read("list_models",json!({}))[0]["provider_capabilities"].clone();
        let manual=include_str!("../../../prompts/tools/model_manager.md");
        let raw=manual.split_once("```json").unwrap().1.split_once("```").unwrap().0;
        let example:serde_json::Value=serde_json::from_str(raw).unwrap();
        let args=example["command"].clone();
        let before=read("preview_request",json!({"model_id":"example-model-id"}));
        let preview=read("",args.clone());
        assert_eq!(saved(),initial);
        assert_eq!(preview["requests"]["high"]["extra"]["keep"],42);
        assert_eq!(preview["requests"]["high"]["reasoning_effort"],"high");
        assert!(preview["requests"]["high"].get("temperature").is_none());
        assert_eq!(preview["requests"]["auto"],before["requests"]["auto"]);
        assert_eq!(preview["requests"]["xhigh"],before["requests"]["xhigh"]);
        let updated=dispatch(&state,"update_model",&args);
        assert!(updated.success,"{}",updated.stderr);
        assert_eq!(read("preview_request",json!({"model_id":"example-model-id"})),preview);
        let timeout_params = json!({"model_id":"example-model-id", "request_timeout_secs":600});
        let timed = read("preview_request", timeout_params.clone());
        assert_eq!(timed["call_budget_secs"], 600);
        assert_eq!(timed["http_timeout_secs"], 600);
        assert_eq!(timed["requests"], preview["requests"]);
        assert_eq!(read("list_models",json!({}))[0]["request_timeout_secs"],0);
        assert!(dispatch(&state,"update_model",&timeout_params).success);
        assert_eq!(read("preview_request",json!({"model_id":"example-model-id"})),timed);
        let now=saved();
        for k in ["cache","mid_conversation_system","base","other_metadata"] {assert_eq!(now[k], initial[k]);}
        for bad in [
            json!({"provider_capabilities":{"tiers":{"high":{}}}}),
            json!({"capabilities_patch":[]}),
            json!({"capabilities_patch":{"tiers":[]}}),
            json!({"provider_capabilities":{},"capabilities_patch":{}}),
            json!({"max_tokens":-1,"capabilities_patch":{"tiers":{"low":null}}}),
            json!({"request_timeout_secs":-1}),
            json!({"request_timeout_secs":0.5}),
        ] {
            let mut params=bad;
            params["model_id"]=json!("example-model-id");
            assert!(!dispatch(&state,"update_model",&params).success);
            assert_eq!(saved(),now);
        }
        let remove=json!({"model_id":"example-model-id","capabilities_patch":{"tiers":{"high":{"extra":null}}}});
        assert!(dispatch(&state,"update_model",&remove).success);
        assert!(saved()["tiers"]["high"].get("extra").is_none());
        assert_eq!(saved()["tiers"]["high"]["reasoning_effort"],"high");
        assert!(dispatch(&state,"update_model",&json!({"model_id":"example-model-id","provider_capabilities":{},"replace_capabilities":true})).success);
        assert_eq!(saved(),json!({}));
        assert_eq!(read("list_models",json!({}))[0]["request_timeout_secs"],600);
        assert!(dispatch(&state,"update_platform",&json!({"platform_id":"p","shared_rate_limit":true})).success);
        assert_eq!(read("list_platforms",json!({}))[0]["shared_rate_limit"],true);
        assert_eq!(read("key_usage",json!({"platform_id":"p"}))["keys"][0]["calls"],0);
        assert!(is_readonly_action("key_usage"));
        drop(state);
        let _=std::fs::remove_dir_all(base);
    }
}
