use super::{parse_provider_capabilities_param, ResolvedModelRow};
use serde_json::{json, Value};

// RFC 7396 applies to the stored profile, never to the wire request.
// Explicit null removes a configuration member; arrays are replaced whole.
fn merge(target: &mut Value, patch: &Value) {
    let Some(fields) = patch.as_object() else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = json!({});
    }
    let object = target.as_object_mut().unwrap();
    for (name, value) in fields {
        if value.is_null() {
            object.remove(name);
        } else {
            merge(object.entry(name.clone()).or_insert(Value::Null), value);
        }
    }
}

fn drops_members(old: &Value, new: &Value) -> bool {
    old.as_object().is_some_and(|obj| {
        obj.iter()
            .any(|(k, v)| new.get(k).is_none_or(|n| drops_members(v, n)))
    })
}

pub(super) fn candidate(current: &str, params: &Value, writing: bool) -> Result<String, String> {
    let full = parse_provider_capabilities_param(params)?;
    let patch = params.get("capabilities_patch");
    let replace = match params.get("replace_capabilities") {
        Some(v) => v.as_bool().ok_or("replace_capabilities 必须为布尔值")?,
        None => false,
    };
    if patch.is_some() && (full.is_some() || replace) {
        return Err(
            "capabilities_patch 不能与 provider_capabilities 或整份替换同时使用，未写入".into(),
        );
    }
    if replace && full.is_none() {
        return Err("整份替换需要 provider_capabilities，未写入".into());
    }
    if patch.is_none() && full.is_none() {
        return Ok(current.to_string());
    }
    let existing = || {
        serde_json::from_str::<Value>(current)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| "已有能力配置不是合法 JSON 对象，无法安全合并，未写入".to_string())
    };
    if let Some(raw) = full {
        if writing
            && !replace
            && drops_members(
                &existing()?,
                &serde_json::from_str(&raw).map_err(|e| e.to_string())?,
            )
        {
            return Err("provider_capabilities 整份替换会移除已有配置项，未写入。局部修改请改用 capabilities_patch；明确需要完整替换时传 replace_capabilities:true".into());
        }
        return Ok(raw);
    }
    let patch = patch.unwrap();
    if !patch.is_object() {
        return Err("capabilities_patch 必须为 JSON 对象，未写入".into());
    }
    // A malformed container such as {"tiers":[]} would replace every tier.
    for group in ["tiers", "tier_options", "base", "thinking"] {
        let Some(value) = patch.get(group).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(items) = value.as_object() else {
            return Err(format!("capabilities_patch.{group} 需要对象，未写入"));
        };
        if matches!(group, "tiers" | "tier_options") {
            for (name, item) in items {
                if !item.is_null() && !item.is_object() {
                    return Err(format!(
                        "capabilities_patch.{group}.{name} 需要对象，未写入"
                    ));
                }
            }
        }
    }
    let mut result = existing()?;
    merge(&mut result, patch);
    Ok(result.to_string())
}

pub(super) fn limits(row: &ResolvedModelRow, params: &Value) -> Result<(i64, i64, f64), String> {
    let positive = |name: &str, default: i64| match params.get(name) {
        Some(v) if !v.is_null() => v
            .as_i64()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("{name} 必须是大于 0 的整数")),
        _ => Ok(default),
    };
    let temp = match params.get("temperature") {
        Some(v) if !v.is_null() => v.as_f64().ok_or("temperature 必须是数字")?,
        _ => row.temperature,
    };
    Ok((
        positive("context_window", row.context_window)?,
        positive("max_tokens", row.max_tokens)?,
        temp,
    ))
}
