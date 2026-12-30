//! Process-local routing. Only key fingerprints are retained beyond a request.
//! A lease accounts for in-flight work even when the future is cancelled.
use super::ModelConfig;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Default, Debug, Clone)]
pub(crate) struct Routing {
    pub platform: String,
    pub round_robin: bool,
    pub shared_limit: bool,
    pub session: String,
}

type Id = [u8; 32];
type Shared = Arc<Mutex<Pool>>;
static POOLS: LazyLock<Mutex<HashMap<(String, String), Shared>>> = LazyLock::new(Default::default);
const MAX_SESSIONS: usize = 8192;

#[derive(Default)]
struct Pool {
    cursor: usize,
    calls: HashMap<Id, u64>,
    recent: HashMap<String, (Id, Instant)>,
    active: HashMap<Id, usize>,
    bindings: HashMap<Id, (Id, Instant)>,
    cooling: HashMap<Option<Id>, Instant>, // None = platform
}

pub(crate) struct Keys {
    pool: Shared,
    session: Option<Id>,
    session_name: String,
    round_robin: bool,
    shared_limit: bool,
    entries: Vec<(Id, String)>,
}

pub(crate) struct Lease<'a> {
    keys: &'a Keys,
    pub index: usize,
}

pub(crate) fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    let value = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    let delay = match value.parse::<u64>() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => httpdate::parse_http_date(value)
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    };
    Some(delay.max(Duration::from_secs(1)))
}

impl ModelConfig {
    pub(crate) fn for_session(mut self, session: &str) -> Self {
        self.routing.session = session.to_owned();
        self
    }

    /// A configured deadline is shared by all keys and includes reading the response.
    /// Unconfigured probes and auxiliary requests retain their old per-key limits.
    pub(super) fn remaining_http_timeout(&self, started: Instant, fallback: u64) -> Result<Duration, String> {
        if self.request_timeout_secs == 0 {
            return Ok(Duration::from_secs(fallback));
        }
        let total = Duration::from_secs(u64::from(self.request_timeout_secs));
        let remaining = total.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(format!("模型调用超时，已用完 {} 秒。", self.request_timeout_secs));
        }
        Ok(remaining)
    }

    // Auxiliary, non-streaming requests have their own outer timeouts.
    pub(crate) async fn post_json(
        &self,
        body: &serde_json::Value,
    ) -> Result<reqwest::Response, String> {
        let started = Instant::now();
        let client = self.build_client()?;
        let keys = Keys::new(self)?;
        let mut tried = Vec::new();
        loop {
            let lease = keys.acquire(&tried, None).map_err(cooling_message)?;
            if tried.contains(&lease.index) {
                return Err("可用 Key 已尝试完毕".into());
            }
            let remaining = self.remaining_http_timeout(started, 300)?;
            lease.record_request();
            let resp = client
                .post(self.endpoint_url())
                .headers(self.auth_headers_for_key(lease.key()))
                .timeout(remaining)
                .json(body)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            if resp.status().is_success() {
                lease.success();
                return Ok(resp);
            }
            let shared = lease.failure(status, retry_after(&resp));
            tried.push(lease.index);
            if shared
                || !keys.has_untried(&tried)
                || !super::is_key_rotatable_error(Some(status), "")
            {
                return Ok(resp);
            }
        }
    }
}

pub(crate) fn cooling_message(wait: Duration) -> String {
    format!(
        "平台可用 Key 均在冷却，约 {} 秒后可重试",
        wait.as_secs_f64().ceil()
    )
}

impl Keys {
    pub fn new(config: &ModelConfig) -> Result<Self, String> {
        Self::from_platform(
            &config.routing,
            &config.base_url,
            &config.api_key,
            &config.platform_name,
        )
    }

    pub fn from_platform(
        route: &Routing,
        url: &str,
        raw: &str,
        name: &str,
    ) -> Result<Self, String> {
        let mut entries = Vec::new();
        for key in super::parse_api_keys(raw) {
            let id = key_id(&key);
            if !entries.iter().any(|(k, _)| *k == id) {
                entries.push((id, key));
            }
        }
        if entries.is_empty() {
            if raw.trim().is_empty() {
                entries.push(([0; 32], String::new()));
            } else {
                return Err(format!("平台 [{}] 当前没有可用或处于启用状态的 API Key，请在【LLM 管理】中开启至少一个 Key",name));
            }
        }
        let pool = POOLS
            .lock()
            .unwrap()
            .entry((route.platform.clone(), url.trim_end_matches('/').to_owned()))
            .or_insert_with(|| {
                // Seed once per platform, after disabled and duplicate keys are removed.
                let cursor = if entries.len() == 1 {
                    0
                } else {
                    uuid::Uuid::new_v4().as_u128() as usize % entries.len()
                };
                Arc::new(Mutex::new(Pool {
                    cursor,
                    ..Pool::default()
                }))
            })
            .clone();
        Ok(Self {
            pool,
            entries,
            round_robin: route.round_robin,
            shared_limit: route.shared_limit,
            session_name: route.session.clone(),
            session: (!route.round_robin && !route.session.is_empty())
                .then(|| Sha256::digest(route.session.as_bytes()).into()),
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn has_untried(&self, tried: &[usize]) -> bool {
        let pool = self.pool.lock().unwrap();
        let now = Instant::now();
        self.entries.iter().enumerate().any(|(index, (id, _))| {
            !tried.contains(&index)
                && !pool
                    .cooling
                    .get(&Some(*id))
                    .is_some_and(|until| *until > now)
        })
    }

    pub fn acquire(
        &self,
        tried: &[usize],
        preferred: Option<usize>,
    ) -> Result<Lease<'_>, Duration> {
        let mut pool = self.pool.lock().unwrap();
        let now = Instant::now();
        pool.cooling.retain(|_, until| *until > now);
        if let Some(until) = pool.cooling.get(&None) {
            return Err(*until - now);
        }
        let bound = self
            .session
            .and_then(|s| pool.bindings.get(&s).map(|b| b.0));
        let mut wait = Duration::MAX;
        let mut best = None;
        for offset in 0..self.len() {
            let i = (pool.cursor + offset) % self.len();
            let id = self.entries[i].0;
            if let Some(until) = pool.cooling.get(&Some(id)) {
                wait = wait.min(*until - now);
                continue;
            }
            let busy = if self.round_robin {
                0
            } else {
                pool.active.get(&id).copied().unwrap_or(0)
            };
            let rank = (
                tried.contains(&i),
                Some(i) != preferred,
                Some(id) != bound,
                busy,
                offset,
                i,
            );
            best = Some(best.map_or(rank, |prior| std::cmp::min(prior, rank)));
        }
        let index = best.ok_or(wait)?.5;
        let id = self.entries[index].0;
        if preferred.is_none() && bound != Some(id) {
            pool.cursor = (index + 1) % self.len();
        }
        // Reserve the initial binding under the same lock as selection. A
        // failed alternative must not displace an existing successful key.
        if let Some(session) = self.session {
            if bound.is_none() || bound == Some(id) {
                if bound.is_none() && pool.bindings.len() >= MAX_SESSIONS {
                    if let Some(oldest) = pool
                        .bindings
                        .iter()
                        .min_by_key(|(_, v)| v.1)
                        .map(|(s, _)| *s)
                    {
                        pool.bindings.remove(&oldest);
                    }
                }
                pool.bindings.insert(session, (id, now));
            }
        }
        *pool.active.entry(id).or_default() += 1;
        Ok(Lease { keys: self, index })
    }
}

impl Lease<'_> {
    fn id(&self) -> Id {
        self.keys.entries[self.index].0
    }
    pub fn key(&self) -> &str {
        &self.keys.entries[self.index].1
    }
    // Count send attempts, including retries. Reserving a key or inspecting
    // its cooldown does not mean a request was made.
    pub fn record_request(&self) {
        let mut pool = self.keys.pool.lock().unwrap();
        *pool.calls.entry(self.id()).or_default() += 1;
        let session = &self.keys.session_name;
        if session.is_empty() {
            return;
        }
        if pool.recent.len() >= MAX_SESSIONS && !pool.recent.contains_key(session) {
            if let Some(old) = pool
                .recent
                .iter()
                .min_by_key(|(_, v)| v.1)
                .map(|(k, _)| k.clone())
            {
                pool.recent.remove(&old);
            }
        }
        pool.recent
            .insert(session.clone(), (self.id(), Instant::now()));
    }

    pub fn success(&self) {
        if let Some(session) = self.keys.session {
            let mut pool = self.keys.pool.lock().unwrap();
            if !pool.cooling.contains_key(&Some(self.id())) {
                if let Some(binding) = pool.bindings.get_mut(&session) {
                    *binding = (self.id(), Instant::now());
                }
            }
        }
    }

    // Never shorten an existing cooldown due to a late concurrent response.
    pub fn failure(&self, status: u16, after: Option<Duration>) -> bool {
        let shared =
            (status == 429 && self.keys.shared_limit) || (status == 503 && after.is_some());
        let delay = match status {
            401 | 402 => after.unwrap_or(Duration::from_secs(900)),
            429 => after.unwrap_or(Duration::from_secs(60)),
            _ => match after {
                Some(d) => d,
                None => return false,
            },
        };
        let now = Instant::now();
        let until = now
            .checked_add(delay)
            .unwrap_or_else(|| now + Duration::from_secs(31536000));
        self.keys
            .pool
            .lock()
            .unwrap()
            .cooling
            .entry((!shared).then(|| self.id()))
            .and_modify(|old| *old = (*old).max(until))
            .or_insert(until);
        shared
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut pool = self.keys.pool.lock().unwrap();
        let id = self.id();
        if let Some(n) = pool.active.get_mut(&id) {
            *n -= 1;
            if *n == 0 {
                pool.active.remove(&id);
            }
        }
    }
}

fn key_id(key: &str) -> Id {
    Sha256::digest(key.strip_prefix("Bearer ").unwrap_or(key).as_bytes()).into()
}

#[derive(serde::Serialize)]
pub(crate) struct Usage {
    keys: Vec<KeyRow>,
    sessions: Vec<SessionRow>,
    shared_seconds: u64,
    round_robin: bool,
}

#[derive(serde::Serialize)]
struct KeyRow {
    number: usize,
    masked: String,
    enabled: bool,
    calls: u64,
    active: usize,
    seconds: u64,
}

#[derive(serde::Serialize)]
struct SessionRow {
    id: String,
    title: Option<String>,
    last: Option<usize>,
    bound: Option<usize>,
}

// Read only. Opening the panel must not allocate a pool or advance its cursor.
pub(crate) fn usage(conn: &rusqlite::Connection, platform: &str) -> rusqlite::Result<Usage> {
    snapshot(conn, platform, true)
}

pub(crate) fn platform_totals(conn: &rusqlite::Connection, platform: &str) -> rusqlite::Result<Usage> {
    snapshot(conn, platform, false)
}

fn snapshot(conn: &rusqlite::Connection, platform: &str, include_sessions: bool) -> rusqlite::Result<Usage> {
    let (url, raw, round_robin) = conn.query_row(
        "SELECT base_url, api_key, key_round_robin FROM platforms WHERE id=?1",
        [platform],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        },
    )?;
    let mut numbers = HashMap::new();
    let mut keys: Vec<KeyRow> = Vec::new();
    for (i, item) in super::parse_all_api_key_items(&raw).into_iter().enumerate() {
        let id = key_id(&item.key);
        if let Some(&index) = numbers.get(&id) {
            let row: &mut KeyRow = &mut keys[index];
            row.enabled |= item.enabled;
            continue;
        }
        numbers.insert(id, keys.len());
        keys.push(KeyRow {
            number: i + 1,
            masked: super::mask_api_key(item.key.strip_prefix("Bearer ").unwrap_or(&item.key)),
            enabled: item.enabled,
            calls: 0,
            active: 0,
            seconds: 0,
        });
    }
    let mut result = Usage {
        keys,
        sessions: Vec::new(),
        shared_seconds: 0,
        round_robin,
    };
    let shared = POOLS
        .lock()
        .unwrap()
        .get(&(platform.to_owned(), url.trim_end_matches('/').to_owned()))
        .cloned();
    let Some(shared) = shared else {
        return Ok(result);
    };
    let mut recent = {
        let pool = shared.lock().unwrap();
        let now = Instant::now();
        let seconds = |scope| {
            pool.cooling.get(&scope).map_or(0, |until| {
                until.saturating_duration_since(now).as_secs_f64().ceil() as u64
            })
        };
        result.shared_seconds = seconds(None);
        for (&id, &index) in &numbers {
            let row = &mut result.keys[index];
            row.calls = pool.calls.get(&id).copied().unwrap_or(0);
            row.active = pool.active.get(&id).copied().unwrap_or(0);
            row.seconds = seconds(Some(id));
        }
        if !include_sessions { return Ok(result); }
        pool.recent
            .iter()
            .map(|(session, &(last, time))| {
                let hash: Id = Sha256::digest(session.as_bytes()).into();
                let bound = pool.bindings.get(&hash).map(|v| v.0);
                (time, session.clone(), last, bound)
            })
            .collect::<Vec<_>>()
    };
    recent.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
    if recent.is_empty() {
        return Ok(result);
    }
    let ids = serde_json::json!(recent.iter().map(|r| &r.1).collect::<Vec<_>>());
    let mut query = conn.prepare_cached(
        "SELECT id, title FROM chat_sessions WHERE id IN (SELECT value FROM json_each(?1))",
    )?;
    let mut titles = query
        .query_map([ids.to_string()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    for (_, id, last, bound) in recent {
        let title = titles.remove(&id);
        let row = |key: &Id| numbers.get(key).map(|&index| &result.keys[index]);
        let bound = bound
            .as_ref()
            .and_then(row)
            .filter(|k| k.enabled && !round_robin)
            .map(|k| k.number);
        result.sessions.push(SessionRow {
            id,
            title,
            last: row(&last).map(|k| k.number),
            bound,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(platform: &str, session: &str, round_robin: bool) -> Keys {
        Keys::from_platform(
            &Routing {
                platform: platform.into(),
                session: session.into(),
                round_robin,
                ..Default::default()
            },
            "https://unit.test",
            r#"["a","Bearer a",{"key":"disabled","enabled":false},"b"]"#,
            platform,
        )
        .unwrap()
    }

    #[test]
    fn concurrent_sessions_reserve_once_and_release_on_drop() {
        let one = pool("active", "one", false);
        assert_eq!(one.len(), 2);
        let hold = one.acquire(&[], None).unwrap();
        let start = hold.index;
        assert_eq!(one.acquire(&[], None).unwrap().index, start);
        for session in ["two", "three"] {
            assert_eq!(
                pool("active", session, false)
                    .acquire(&[], None)
                    .unwrap()
                    .index,
                1 - start
            );
        }
        drop(hold);
        assert_eq!(
            pool("active", "four", false)
                .acquire(&[], None)
                .unwrap()
                .index,
            start
        );
        assert!(one.pool.lock().unwrap().active.is_empty());
    }

    #[test]
    fn per_request_rotation_is_independent_per_platform() {
        let platforms = ["p1", "p2"];
        let starts =
            platforms.map(|name| pool(name, "same", true).acquire(&[], None).unwrap().index);
        for step in 1..=4 {
            for (name, start) in platforms.into_iter().zip(starts) {
                let keys = pool(name, "same", true);
                assert_eq!(
                    keys.acquire(&[], None).unwrap().index,
                    (start + step) % keys.len()
                );
            }
        }
    }

    #[test]
    fn disabled_keys_never_fall_back_to_raw_json_and_cooldowns_expire() {
        assert!(Keys::from_platform(
            &Routing::default(),
            "http://localhost",
            r#"[{"key":"a","enabled":false}]"#,
            "test"
        )
        .is_err());
        let keys = pool("cool", "one", false);
        let first = keys.acquire(&[], None).unwrap();
        first.failure(429, None);
        first.failure(429, Some(Duration::from_secs(1)));
        let other = keys.acquire(&[], None).unwrap();
        assert_ne!(other.key(), first.key());
        other.failure(402, None);
        let wait = keys.acquire(&[], None).err().unwrap();
        assert!(wait > Duration::from_secs(55) && wait <= Duration::from_secs(60));
        keys.pool
            .lock()
            .unwrap()
            .cooling
            .insert(Some(first.id()), Instant::now());
        assert_eq!(keys.acquire(&[], None).unwrap().key(), first.key());
    }
}
