use super::{is_protected_body_key, ModelConfig};
use serde_json::{json, Map, Value};

fn matched<'a>(map: &'a Value, effort: &str) -> Option<(&'a String, &'a Value)> {
    let map = map.as_object()?;
    map.get_key_value(effort)
        .or_else(|| map.get_key_value("default"))
        .filter(|(_, v)| v.is_object())
}

pub(super) fn tier<'a>(map: &'a Value, effort: &str) -> Option<&'a Value> {
    matched(map, effort).map(|(_, v)| v)
}

fn valid_token_field(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_protected_body_key(s))
}

pub(super) fn token_field<'a>(profile: &'a Value, effort: &str) -> Option<&'a str> {
    tier(&profile["tier_options"], effort)
        .and_then(|o| valid_token_field(&o["max_tokens_field"]))
        .or_else(|| valid_token_field(&profile["max_tokens_field"]))
}

/// Global and per-tier omissions run after all request patches.
pub(super) fn remove_fields(body: &mut Value, profile: &Value, effort: &str) -> bool {
    let Some(object) = body.as_object_mut() else { return false };
    let options = tier(&profile["tier_options"], effort);
    let mut changed = false;
    for source in std::iter::once(profile).chain(options) {
        if let Some(fields) = source["remove_fields"].as_array() {
            for key in fields.iter().filter_map(valid_token_field) {
                changed |= object.remove(key).is_some();
            }
        }
    }
    changed
}

// Identify ignored controls without copying unknown metadata into the wire body.
pub(crate) fn profile_warnings(profile: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(obj) = profile.as_object() else {
        return vec!["能力配置必须是 JSON 对象".into()];
    };
    for (name, value) in obj {
        match name.as_str() {
            "cache"
            | "mid_conversation_system"
            | "response_format"
            | "remove_fields"
            | "max_tokens_field" => (),
            "base" | "tiers" | "tier_options" | "thinking" if value.is_object() => (),
            "base" | "tiers" | "tier_options" | "thinking" => {
                out.push(format!("{name} 需要对象，已忽略"))
            }
            _ => out.push(format!(
                "顶层 {name} 未用于请求体。上游字段请放在 base 或 tiers.<档位> 中"
            )),
        }
    }
    for path in ["/thinking/field", "/thinking/effort/field"] {
        if profile
            .pointer(path)
            .and_then(Value::as_str)
            .and_then(|s| s.split('.').map(str::trim).find(|s| !s.is_empty()))
            .is_some_and(is_protected_body_key)
        {
            out.push(format!("{path} 指向受保护字段，已忽略"));
        }
    }
    let mut controls = vec![("全局".to_owned(), profile)];
    let mut patches = vec![("base".to_owned(), &profile["base"])];
    for group in ["tiers", "tier_options"] {
        if let Some(items) = profile[group].as_object() {
            for (name, item) in items {
                let path = format!("{group}.{name}");
                if !item.is_object() {
                    out.push(format!("{path} 需要对象，已忽略"));
                    continue;
                }
                if group == "tiers" {
                    patches.push((path, item));
                } else {
                    for key in item.as_object().unwrap().keys() {
                        if !matches!(key.as_str(), "remove_fields" | "max_tokens_field") {
                            out.push(format!("{path}.{key} 未识别，上游字段请放在 tiers.{name}"));
                        }
                    }
                    controls.push((path, item));
                }
            }
        }
    }
    for (path, patch) in patches {
        for key in ["remove_fields","max_tokens_field"] {
            if patch.get(key).is_some() {
                out.push(format!("{path}.{key} 会作为请求字段发送。按档控制请使用 tier_options"));
            }
        }
        for key in ["model", "messages", "stream"] {
            if patch.get(key).is_some() {
                out.push(format!("{path}.{key} 受保护，已忽略"));
            }
        }
    }
    for (path, item) in controls {
        if let Some(value) = item.get("max_tokens_field") {
            if valid_token_field(value).is_none() {
                out.push(format!("{path} 的 max_tokens_field 无效或受保护"));
            }
        }
        if let Some(fields) = item.get("remove_fields") {
            if fields
                .as_array()
                .is_none_or(|a| a.iter().any(|v| valid_token_field(v).is_none()))
            {
                out.push(format!(
                    "{path} 的 remove_fields 应为非空字段名数组，忽略无效或受保护的项"
                ));
            }
        }
    }
    out
}

/// Shared by the model picker and preview. "auto" is the default entry, even
/// for a base-only model. "default" is a fallback patch, never a selector.
pub(crate) fn profile_tiers(profile: &Value) -> Vec<&str> {
    let mut tiers = vec!["auto"];
    if profile.as_object().is_none_or(Map::is_empty) {
        return tiers;
    }
    let mut seen = std::collections::HashSet::from(["auto", "default"]);
    let thinking = &profile["thinking"];
    if thinking.get("disabled_value").is_some() || thinking.get("enabled_value").is_some() {
        seen.insert("off");
        tiers.push("off");
    }
    for (table, needs_object) in [
        (&profile["tiers"], true),
        (&profile["tier_options"], true),
        (&thinking["effort"]["map"], false),
    ] {
        if let Some(map) = table.as_object() {
            for (key, entry) in map {
                if !key.trim().is_empty() && (!needs_object || entry.is_object())
                    && seen.insert(key.as_str())
                {
                    tiers.push(key);
                }
            }
        }
    }
    tiers
}

impl ModelConfig {
    // The preview is also the exact input of a manual connection test.
    // Keep it independent of the active conversation, including in JSON mode.
    pub(crate) fn diagnostic_messages() -> [Value; 1] {
        [json!({"role":"user","content":r#"请只回 JSON {"ok":true}"#})]
    }

    pub(crate) fn preview_requests(&self, effort: Option<&str>) -> Value {
        let profile = self.provider_profile();
        let tiers = profile_tiers(&profile);
        let mut requests = Map::new();
        let mut diagnostics = Map::new();
        let mut warnings = profile_warnings(&profile);
        let sample = Self::diagnostic_messages();
        let selected = if effort.is_some() {
            effort.as_slice()
        } else {
            &tiers[..]
        };
        for &name in selected {
            let (body, applied) = self.construct_request(&sample, name, &profile);
            let mut fields = Map::new();
            for key in ["max_tokens", "max_completion_tokens"]
                .into_iter()
                .chain(token_field(&profile, name))
            {
                if let Some(value) = body.get(key) {
                    fields.insert(key.into(), value.clone());
                }
            }
            if let Some(value) = body.pointer("/options/num_predict") {
                fields.insert("options.num_predict".into(), value.clone());
            }
            if fields.contains_key("max_tokens") && fields.contains_key("max_completion_tokens") {
                warnings.push(format!(
                    "档位 {name} 同时发送 max_tokens 和 max_completion_tokens。若只需后者，可用 max_tokens_field 改名。"
                ));
            }
            diagnostics.insert(
                name.into(),
                json!({
                    "matched_tier": matched(&profile["tiers"],name).map(|p|p.0),
                    "matched_options": matched(&profile["tier_options"],name).map(|p|p.0),
                    "profile_applied": applied,
                    "token_fields":fields,
                }),
            );
            requests.insert(name.into(), body);
        }
        json!({"model":self.model_name,"platform":self.platform_name,"context_window":self.context_window,
            "request_timeout_secs":self.request_timeout_secs, "http_timeout_secs":self.http_timeout_secs(),
            "call_budget_secs":self.call_budget_ms()/1000,
            "max_tokens":self.max_tokens,"tiers":tiers,"requests":requests,"diagnostics":diagnostics,
            "warnings":warnings})
    }
}
