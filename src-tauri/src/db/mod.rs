use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{Connection, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub type ReadPool = Pool<SqliteConnectionManager>;

static READ_POOL: OnceLock<ReadPool> = OnceLock::new();

/// 全局 DbState 句柄：Tauri manage() 之外的兜底访问通道。
/// 供无上下文打点（mark_stage 落库）等场景使用——只在启动时 set 一次。
static GLOBAL_DB: OnceLock<DbState> = OnceLock::new();

/// 启动时登记全局句柄；重复调用安全（OnceLock 只取第一次）。
pub fn set_global_db(state: &DbState) {
    let _ = GLOBAL_DB.set(state.clone());
}

/// 取全局句柄；未初始化（如纯单元测试）返回 None。
pub fn global_db() -> Option<&'static DbState> {
    GLOBAL_DB.get()
}

/// 读连接持有包装器（自动解引用为 Connection，借用结束自动归还池中）
pub enum DbReaderConnection<'a> {
    Pooled(r2d2::PooledConnection<SqliteConnectionManager>),
    Locked(std::sync::MutexGuard<'a, Connection>),
}

impl<'a> std::ops::Deref for DbReaderConnection<'a> {
    type Target = Connection;
    fn deref(&self) -> &Self::Target {
        match self {
            DbReaderConnection::Pooled(conn) => conn.deref(),
            DbReaderConnection::Locked(guard) => guard.deref(),
        }
    }
}

/// 全局数据库状态 (Tauri managed state)
/// 架构设计：Single-Writer Multi-Reader (SWMR) 模式
/// - `.0`: 独占写连接互斥锁（所有写入、事务排队，杜绝 SQLITE_BUSY 并发锁冲突）
/// - `reader()`: 并发只读连接池（独立只读连接，在 WAL 模式下多读完全并行，与写操作互不阻塞）
#[derive(Clone)]
pub struct DbState(pub Arc<Mutex<Connection>>);

impl DbState {
    /// 取得专职写连接（独占锁，排队写入，杜绝 SQLITE_BUSY 冲突）
    #[inline]
    pub fn writer(&self) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        self.0.lock().map_err(|e| format!("获取数据库写锁失败: {e}"))
    }

    /// 有界写锁：std Mutex 的 lock() 在持锁者冻结时会无限阻塞调用方线程——
    /// 在 tokio worker 上等于把整个任务焊死（实弹：child_reviewer 派发冻结，
    /// 超时/看门狗全部失效因为任务从不 yield）。
    /// try_lock + yield 循环把无界等待变为有界失败，且保持任务可被取消。
    pub async fn writer_bounded(
        &self,
        max_wait: std::time::Duration,
    ) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        let deadline = std::time::Instant::now() + max_wait;
        loop {
            // try_lock 的 Result<MutexGuard> 不能活着跨过 await（MutexGuard !Send 会
            // 把整条 async 链传染成 !Send）——先在独立作用域里消费掉再睡。
            let busy = {
                match self.0.try_lock() {
                    Ok(g) => return Ok(g),
                    Err(std::sync::TryLockError::Poisoned(e)) => return Err(e.to_string()),
                    Err(std::sync::TryLockError::WouldBlock) => true,
                }
            };
            let _ = busy;
            if std::time::Instant::now() >= deadline {
                return Err(format!(
                    "数据库写锁等待超过 {:?}，按失败处理避免会话冻结",
                    max_wait
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// 取得并发只读连接（优先从 r2d2 读连接池借出，多读完全并发，0 锁争用；
    /// 若连接池未配置/测试环境下未初始化，自动平滑降级为互斥锁）
    #[inline]
    pub fn reader(&self) -> Result<DbReaderConnection<'_>, String> {
        if let Some(pool) = READ_POOL.get() {
            // 池耗尽时 get() 会无限阻塞在 condvar 上（实弹卡死疑似路径之一：
            // 全部连接被长查询/泄漏的借用占住，后续读全部冻死）。
            // 给获取加封顶，超时回退写互斥锁，读路径永不永久阻塞。
            match pool.get_timeout(std::time::Duration::from_secs(10)) {
                Ok(conn) => Ok(DbReaderConnection::Pooled(conn)),
                Err(_) => self
                    .0
                    .lock()
                    .map(DbReaderConnection::Locked)
                    .map_err(|e| format!("获取数据库连接失败: {e}")),
            }
        } else {
            self.0
                .lock()
                .map(DbReaderConnection::Locked)
                .map_err(|e| format!("获取数据库连接失败: {e}"))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Platform {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub key_round_robin: bool,
    pub shared_rate_limit: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    pub name: String,
    pub context_window: i64,
    pub max_tokens: i64,
    pub supports_thinking: bool,
    pub default_temperature: f64,
    pub description: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub platform_id: String,
    pub name: String,         // 模型标识，如 google/gemini-2.0-flash
    pub display_name: String, // 显示名称
    pub max_tokens: i64,
    pub temperature: f64,
    pub enabled: bool,
    pub status: String, // unknown, online, offline, testing
    pub latency_ms: i64,
    /// 模型上下文窗口大小（tokens）。用于 Agent 历史压缩水位计算。
    /// 0 表示未配置，运行时使用 `DEFAULT_MODEL_CONTEXT_WINDOW`。
    #[serde(default)]
    pub context_window: i64,
    /// 每模型的 provider 能力配置（JSON）。空对象表示仅使用通用 OpenAI 兼容字段。
    #[serde(default = "default_provider_capabilities")]
    pub provider_capabilities: String,
    /// 0 沿用各调用路径的默认时限，正数按模型覆盖（秒）。
    #[serde(default)]
    pub request_timeout_secs: u32,
}

fn default_provider_capabilities() -> String {
    "{}".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSession {
    pub id: String,
    pub title: String,
    pub model_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub attachments: Option<String>,
    pub created_at: String,
    pub model_id: Option<String>,
    pub run_id: Option<String>,
}

pub fn get_db_path() -> PathBuf {
    // 评测/并行实例隔离：设置 FREE_API_DB_PATH 时使用独立数据库副本，
    // 避免与用户正在使用的日常实例争抢 SQLite 锁（曾导致评测实例启动挂死）。
    if let Ok(path) = std::env::var("FREE_API_DB_PATH") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = dirs_next::data_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join("free-api-chat").join("data_v2.db")
}

mod maintenance;
mod init;
mod model_specs;

pub use maintenance::*;
pub use init::*;
pub use model_specs::*;

#[cfg(test)]
mod migration_tests;
