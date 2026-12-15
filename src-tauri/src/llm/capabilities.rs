use super::{is_protected_body_key, ModelConfig};
use serde_json::{json, Map, Value};

fn matched<'a>(map: &'a Value, effort: &str) -> Option<(&'a String, &'a Value)> {
    let map = map.as_object()?;
    let key = if map.contains_key(effort) {
        effort
    } else {
        "default"
    };
    map.iter().find(|(k, v)| *k == key && v.is_object())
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

impl ModelConfig {
    pub(crate) fn preview_requests(&self, effort: Option<&str>) -> Value {
        let profile: Value =
            serde_json::from_str(&self.provider_capabilities).unwrap_or(Value::Null);
        let mut tiers = vec!["auto", "off", "low", "medium", "high"];
        for table in [
            &profile["tiers"],
            &profile["tier_options"],
            &profile["thinking"]["effort"]["map"],
        ] {
            if let Some(map) = table.as_object() {
                for key in map.keys() {
                    if key != "default" && !tiers.contains(&key.as_str()) {
                        tiers.push(key);
                    }
                }
            }
        }
        let mut requests = Map::new();
        let mut diagnostics = Map::new();
        let sample = [json!({"role":"user","content":"<preview>"})];
        let selected = if effort.is_some() {
            effort.as_slice()
        } else {
            &tiers[..]
        };
        for &name in selected {
            let (body, normalized) = self.construct_request(&sample, name);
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
            diagnostics.insert(
                name.into(),
                json!({
                    "matched_tier": matched(&profile["tiers"],name).map(|p|p.0),
                    "matched_options": matched(&profile["tier_options"],name).map(|p|p.0),
                    "normalization_applied": normalized,
                    "token_fields":fields,
                }),
            );
            requests.insert(name.into(), body);
        }
        json!({"model":self.model_name,"platform":self.platform_name,"context_window":self.context_window,
            "max_tokens":self.max_tokens,"tiers":tiers,"requests":requests,"diagnostics":diagnostics,
            "warnings":profile_warnings(&profile)})
    }
}
