//! 持久化最后一次成功的工具发现。过期只触发刷新，失败不替换目录。
use super::{generate_rule_based_mcp_card, McpToolDef, PluginConfig};
use crate::agent::mcp::McpClient;
use crate::db::DbState;
use crate::task_registry::{TaskKind, TaskRegistry};
use chrono::Utc;
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{watch, Semaphore};

const REFRESH_MS: i64 = 4 * 60 * 60 * 1000;
static NETWORK: Semaphore = Semaphore::const_new(6);

struct Catalog {
    tools: Vec<McpToolDef>,
    card: Option<String>,
    time: i64,
}

impl Catalog {
    fn new(tools: Vec<McpToolDef>, time: i64) -> Self {
        let card = (!tools.is_empty()).then(|| generate_rule_based_mcp_card(&tools));
        Self { tools, card, time }
    }
    fn fresh(&self) -> bool {
        (0..REFRESH_MS).contains(&Utc::now().timestamp_millis().saturating_sub(self.time))
    }
}

type Waiter = Arc<watch::Receiver<()>>;
struct Slot {
    fingerprint: String,
    entry: Option<Catalog>,
    pending: Option<Waiter>,
}

fn slots() -> &'static Mutex<HashMap<String, Slot>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

// 审查授权使用原连接指纹。目录还需区分重启后指向不同凭据的同名变量。
fn fingerprint(config: &PluginConfig) -> String {
    let connection = super::fingerprint(config);
    let mut references = config
        .env
        .values()
        .chain(config.headers.values())
        .filter(|v| v.starts_with("${") && v.ends_with('}'))
        .collect::<Vec<_>>();
    if references.is_empty() {
        return connection;
    }
    references.sort_unstable();
    let mut hash = Sha256::new();
    hash.update(connection);
    for v in references {
        let value = crate::agent::mcp::resolve_env_value(v).ok();
        hash.update(serde_json::to_vec(&value).expect("可序列化的环境变量"));
    }
    format!("{:x}", hash.finalize())
}

pub(crate) fn tool_count(config: &PluginConfig) -> Option<usize> {
    read(config, |entry| entry.tools.len())
}

fn read<T>(config: &PluginConfig, f: impl FnOnce(&Catalog) -> T) -> Option<T> {
    let fp = fingerprint(config);
    let cache = slots().lock().ok()?;
    let slot = cache.get(&config.name)?;
    if slot.fingerprint != fp {
        return None;
    }
    slot.entry.as_ref().map(f)
}

pub fn cached_tools(config: &PluginConfig) -> Option<Vec<McpToolDef>> {
    read(config, |entry| entry.tools.clone())
}

pub fn cached_capability_card(config: &PluginConfig) -> Option<String> {
    config
        .capability_card
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| read(config, |entry| entry.card.clone()).flatten())
}

pub fn set_cached_capability_card(config: &PluginConfig, card: String) {
    if let Ok(mut cache) = slots().lock() {
        if let Some(slot) = cache
            .get_mut(&config.name)
            .filter(|s| s.fingerprint == fingerprint(config))
        {
            if let Some(entry) = slot.entry.as_mut() {
                entry.card = Some(card);
            }
        }
    }
}

pub(super) fn refreshed_at(config: &PluginConfig) -> Option<u128> {
    read(config, |entry| entry.time as u128)
}

pub fn invalidate_plugin(name: &str) {
    if let Ok(mut cache) = slots().lock() {
        cache.remove(name);
    }
}

pub fn restore_catalog(db: &DbState, config: &PluginConfig) {
    if read(config, |_| ()).is_some() {
        return;
    }
    let fp = fingerprint(config);
    let Ok(conn) = db.0.lock() else { return };
    let row = conn.query_row(
        "SELECT tools_json,refreshed_at_ms FROM mcp_tool_catalog_cache WHERE name=?1 AND fingerprint=?2",
        params![config.name, fp],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    );
    drop(conn);
    let Ok((raw, time)) = row else { return };
    let Ok(tools) = serde_json::from_str::<Vec<McpToolDef>>(&raw) else {
        return;
    };
    if time < 0 {
        return;
    }
    let entry = Catalog::new(tools, time);
    if let Ok(mut cache) = slots().lock() {
        let slot = cache.entry(config.name.clone()).or_insert_with(|| Slot {
            fingerprint: fp.clone(),
            entry: None,
            pending: None,
        });
        if slot.fingerprint == fp && slot.entry.is_none() {
            slot.entry = Some(entry);
        }
    }
}

// 写入顺序始终是 DB → 内存。新的配置、手动刷新或删除都会撤销旧后台任务的发布资格。
fn publish(
    db: Option<&DbState>,
    config: &PluginConfig,
    tools: &[McpToolDef],
    ticket: Option<&Waiter>,
) {
    let fp = fingerprint(config);
    let entry = Catalog::new(tools.to_vec(), Utc::now().timestamp_millis());
    let raw = db.and_then(|_| serde_json::to_string(tools).ok());
    let conn = db.and_then(|db| db.0.lock().ok());
    let Ok(mut cache) = slots().lock() else {
        return;
    };
    if let Some(ticket) = ticket {
        let current = cache
            .get(&config.name)
            .and_then(|slot| slot.pending.as_ref());
        if !current.is_some_and(|active| Arc::ptr_eq(active, ticket)) {
            return;
        }
    }
    if let (Some(conn), Some(raw)) = (conn, raw) {
        if let Err(e) = conn.execute(
            "INSERT INTO mcp_tool_catalog_cache(name,fingerprint,tools_json,refreshed_at_ms)
            VALUES(?1,?2,?3,?4) ON CONFLICT(name) DO UPDATE SET fingerprint=excluded.fingerprint,
            tools_json=excluded.tools_json,refreshed_at_ms=excluded.refreshed_at_ms",
            params![config.name, fp, raw, entry.time],
        ) {
            eprintln!("MCP 目录写入失败，仍使用内存目录: {e}");
        }
    }
    cache.insert(
        config.name.clone(),
        Slot {
            fingerprint: fp,
            entry: Some(entry),
            pending: None,
        },
    );
}

pub fn save_catalog(db: &DbState, config: &PluginConfig, tools: &[McpToolDef]) {
    publish(Some(db), config, tools, None);
}

pub fn remember_tools(config: &PluginConfig, tools: &[McpToolDef]) {
    publish(None, config, tools, None);
}

// 只有完全没有上次目录时才需要首次发现。相同插件的并发请求共享完成信号。
fn schedule(db: &DbState, client: Arc<McpClient>) -> Option<Waiter> {
    let config = &client.config;
    restore_catalog(db, config);
    let fp = fingerprint(config);
    let mut cache = slots().lock().ok()?;
    let slot = cache.entry(config.name.clone()).or_insert_with(|| Slot {
        fingerprint: fp.clone(),
        entry: None,
        pending: None,
    });
    if slot.fingerprint != fp {
        *slot = Slot {
            fingerprint: fp,
            entry: None,
            pending: None,
        };
    }
    if slot.entry.as_ref().is_some_and(Catalog::fresh) {
        return None;
    }
    let cold = slot.entry.is_none();
    if let Some(waiter) = slot.pending.as_ref().filter(|rx| rx.has_changed().is_ok()) {
        return cold.then(|| waiter.clone());
    }
    let (done, rx) = watch::channel(());
    let ticket = Arc::new(rx);
    slot.pending = Some(ticket.clone());
    drop(cache);
    let wait = cold.then(|| ticket.clone());
    let db = db.clone();
    TaskRegistry::global().spawn(
        TaskKind::McpInit,
        format!("mcp-catalog:{}", config.name),
        async move {
            let _done = done;
            let Ok(_permit) = NETWORK.acquire().await else {
                return;
            };
            let result = tokio::time::timeout(Duration::from_secs(8), async {
                match client.discover_tools().await {
                    Ok(tools) => Ok(tools),
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        client.discover_tools().await
                    }
                }
            })
            .await;
            match result {
                Ok(Ok(tools)) => publish(Some(&db), &client.config, &tools, Some(&ticket)),
                _ => eprintln!(
                    "MCP [{}] 目录刷新失败或超时，保留上次成功目录",
                    client.config.name
                ),
            }
        },
    );
    wait
}

pub async fn warm_catalogs(db: &DbState, clients: impl IntoIterator<Item = Arc<McpClient>>) {
    let cold: Vec<_> = clients
        .into_iter()
        .filter_map(|client| schedule(db, client))
        .collect();
    // 整批只等一次，超过预算后发现任务继续在后台运行。
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        for rx in cold {
            let _ = rx.as_ref().clone().changed().await;
        }
    })
    .await;
}

#[cfg(test)]
pub(super) async fn wait_for_refresh(name: &str) {
    let pending = slots()
        .lock()
        .unwrap()
        .get(name)
        .and_then(|slot| slot.pending.clone());
    if let Some(rx) = pending {
        let _ = rx.as_ref().clone().changed().await;
    }
}
