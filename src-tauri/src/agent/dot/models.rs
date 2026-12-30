//! Dot may choose only options the user enabled for automatic dispatch.
//! A short code is bound to one model and tier for one chat turn. It is
//! never looked up by position in a refreshed catalog.
use super::{Action, Input};
use crate::agent::{execution::runtime::bind_primary_model, router::ModelRoutingConfig};
use crate::commands::models::{enabled_models, EnabledModel};
use crate::db::DbState;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tauri::State;

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    #[default]
    Agent,
    Auto,
    Manual,
}

fn permissions(conn: &Connection) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut stmt = conn
        .prepare("SELECT model_id, tiers_json FROM agent_dot_models")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            let tiers: String = row.get(1)?;
            Ok((
                row.get(0)?,
                serde_json::from_str(&tiers).unwrap_or_default(),
            ))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) async fn dot_work_models(state: State<'_, DbState>) -> Result<Vec<Value>, String> {
    let conn = state.reader()?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let allowed = permissions(&tx)?;
    Ok(enabled_models(&tx, None)?
        .into_iter()
        .map(|model| {
            let selected: Vec<_> = model
                .tiers
                .iter()
                .filter(|tier| {
                    allowed
                        .get(&model.id)
                        .is_some_and(|tiers| tiers.contains(tier))
                })
                .collect();
            json!({"id":model.id,"name":model.name,"display_name":model.display_name,
            "platform_name":model.platform_name,"effort_tiers":model.tiers,"selected":selected})
        })
        .collect())
}

#[tauri::command]
pub(crate) async fn dot_set_work_model(
    state: State<'_, DbState>,
    model_id: String,
    tiers: Vec<String>,
) -> Result<(), String> {
    let mut conn = state.writer()?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    if tiers.is_empty() {
        tx.execute(
            "DELETE FROM agent_dot_models WHERE model_id=?1",
            [&model_id],
        )
        .map_err(|e| e.to_string())?;
    } else {
        let model = enabled_model(&tx, &model_id)?;
        let chosen: Vec<_> = model.tiers.iter().filter(|t| tiers.contains(t)).collect();
        if chosen.len() != tiers.len() {
            return Err("模型档位已变化或选择有重复，请刷新后重选。未更改 Dot 的设置。".into());
        }
        tx.execute(
            "INSERT INTO agent_dot_models(model_id, tiers_json) VALUES(?1,?2)
             ON CONFLICT(model_id) DO UPDATE SET tiers_json=excluded.tiers_json",
            params![model_id, json!(chosen).to_string()],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

fn enabled_model(conn: &Connection, id: &str) -> Result<EnabledModel, String> {
    enabled_models(conn, Some(&[id]))?
        .pop()
        .ok_or_else(|| "所选后台模型已停用或删除，请重新选择。".to_owned())
}

/// The only model metadata retained in the Dot tray. Old work keeps the
/// original display even after a model is renamed or removed.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Receipt {
    source: String,
    name: String,
    platform: String,
    effort: String,
}

#[derive(Clone)]
pub(super) struct Pick {
    id: String,
    platform_id: String,
    name: String,
    effort: String,
}

#[derive(Clone, Default)]
pub(super) enum Pending {
    #[default]
    Agent,
    Manual,
    Dot(Pick),
}

impl Pending {
    /// The Work admission transaction rechecks the live model and permission.
    /// Never change provider or silently broaden the allowed tiers on a race.
    pub(super) fn bind(
        &self,
        conn: &Connection,
        routing: &mut ModelRoutingConfig,
    ) -> Result<Option<Receipt>, String> {
        let (model, effort, source) = match self {
            Self::Agent => return Ok(None),
            Self::Manual => {
                let model = enabled_model(conn, &routing.pro)?;
                let effort = routing.pro_reasoning_effort.clone();
                (model, effort, "manual")
            }
            Self::Dot(pick) => {
                let model = enabled_model(conn, &pick.id)?;
                let allowed = permissions(conn)?;
                if model.name != pick.name
                    || model.platform_id != pick.platform_id
                    || !allowed
                        .get(&pick.id)
                        .is_some_and(|tiers| tiers.contains(&pick.effort))
                {
                    return Err("Dot 选定的后台模型或档位已变更，请按最新设置重新发送。".into());
                }
                (model, pick.effort.clone(), "dot")
            }
        };
        if !model.tiers.contains(&effort) {
            return Err("所选后台模型已不提供这个档位，请重新选择。".into());
        }
        bind_primary_model(routing, &model.id);
        routing.pro_reasoning_effort = effort.clone();
        routing.flash_reasoning_effort = effort.clone();
        Ok(Some(Receipt {
            source: source.into(),
            name: model.name,
            platform: model.platform_name,
            effort,
        }))
    }
}

#[derive(Default)]
pub(super) struct Menu {
    options: BTreeMap<String, Pick>,
}

impl Menu {
    pub(super) fn prepare(
        db: &DbState,
        input: &Input,
        context: &mut Value,
    ) -> Result<Self, String> {
        let mut menu = Self::default();
        if input.work_mode != Mode::Auto
            || !matches!(input.action, Action::Chat)
            || !input.options.compare.is_empty()
        {
            return Ok(menu);
        }
        let conn = db.reader()?;
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let allowed = permissions(&tx)?;
        if allowed.is_empty() {
            return Ok(menu);
        }
        let ids = allowed.keys().map(String::as_str).collect::<Vec<_>>();
        let mut entries = vec![];
        for model in enabled_models(&tx, Some(&ids))? {
            let Some(tiers) = allowed.get(&model.id) else {
                continue;
            };
            let mut choices = serde_json::Map::new();
            for tier in &model.tiers {
                if !tiers.contains(tier) {
                    continue;
                }
                let code = format!("m{}", menu.options.len() + 1);
                choices.insert(code.clone(), json!(tier));
                menu.options.insert(
                    code,
                    Pick {
                        id: model.id.clone(),
                        platform_id: model.platform_id.clone(),
                        name: model.name.clone(),
                        effort: tier.clone(),
                    },
                );
            }
            if choices.is_empty() {
                continue;
            }
            let mut entry = json!({"name":model.name, "platform":model.platform_name,
                "context_window":model.context_window, "choices":choices});
            if !model.display_name.is_empty() && model.display_name != model.name {
                entry["label"] = json!(model.display_name);
            }
            entries.push(entry);
        }
        if !entries.is_empty() {
            context["available_models"] = json!(entries);
        }
        Ok(menu)
    }

    pub(super) fn enabled(&self) -> bool {
        !self.options.is_empty()
    }

    pub(super) fn resolve(&self, code: &Value) -> Result<Pending, String> {
        if !self.enabled() {
            return Ok(Pending::Agent);
        }
        let pick = if code.is_null() && self.options.len() == 1 {
            self.options.values().next()
        } else {
            code.as_str().and_then(|id| self.options.get(id.trim()))
        };
        pick.cloned().map(Pending::Dot).ok_or_else(||
            "Dot 未选中允许的模型和档位，本轮没有提交后台操作。可点「＋」为这次任务直接指定模型。".into())
    }
}
