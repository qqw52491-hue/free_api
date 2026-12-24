mod cancel;
pub(crate) use cancel::cancel_shell;

use crate::db::DbState;
use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

static LIVE_SHELLS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

pub(crate) struct ShellWatcher(String);

pub(crate) fn register_shell_watcher(id: &str) -> ShellWatcher {
    LIVE_SHELLS.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_owned());
    ShellWatcher(id.to_owned())
}

impl Drop for ShellWatcher {
    fn drop(&mut self) {
        LIVE_SHELLS.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// 异步后台任务描述
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackgroundJob {
    pub id: String,
    pub parent_session_id: String,
    pub parent_run_id: String,
    pub job_type: String,
    pub title: String,
    pub params_json: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub result_json: Option<String>,
    pub error_kind: Option<String>,
    pub consumed: bool,
}

/// 注入大模型上下文的已完成任务结果
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackgroundJobResult {
    pub job_id: String,
    pub job_type: String,
    pub title: String,
    pub status: String,
    pub duration_ms: u64,
    pub result_json: String,
    pub error_kind: Option<String>,
    /// 子任务的逻辑任务身份（agent_child_runs.task_id 透出；通用后台任务为 None）
    pub task_id: Option<String>,
    #[serde(skip)]
    pub(crate) purpose: Option<String>,
    /// 同逻辑任务的第几次尝试（通用后台任务恒为 1）
    pub attempt_id: u32,
}

/// 有返回结果的 wait_jobs 已将逐项回执随检查点保存。空等、查询失败照常传递原文。
pub(crate) fn step_observation<'a>(route: &str, output: &'a str) -> &'a str {
    if route == "wait_jobs:resolved" {
        "本次等待的结果见前面的后台或子任务回执。按各项状态判断，暂未接收的任务仍需回收。"
    } else {
        output
    }
}

impl BackgroundJobResult {
    /// 归一为 DeliveryReceipt：wait_jobs / 后台信箱等传输层的结果统一转成
    /// 交付回执，消费语义只由 reducer（child_receipt）决定，与运输通道无关。
    /// job_type → kind 映射：含 "writer"/"worker"/"review" 的归为对应子任务类型，
    /// 其余原样保留（reducer 对未知类型只做投影、不做状态变更）。
    pub fn to_delivery_receipt(&self) -> crate::agent::protocol::DeliveryReceipt {
        let payload = serde_json::from_str::<serde_json::Value>(&self.result_json).ok();
        let kind = if self.job_type=="child_task" {"task".to_string()} else if self.job_type.contains("writer") {
            "writer".to_string()
        } else if self.job_type.contains("worker") {
            "worker".to_string()
        } else if self.job_type.contains("review") {
            "review".to_string()
        } else {
            self.job_type.clone()
        };
        crate::agent::protocol::DeliveryReceipt {
            child_run_id: self.job_id.clone(),
            task_id: self.task_id.clone().unwrap_or_else(|| self.job_id.clone()),
            attempt_id: self.attempt_id.max(1),
            kind,
            purpose: self.purpose.clone(),
            status: self.status.clone(),
            duration_ms: self.duration_ms,
            completion_tokens: payload
                .as_ref()
                .and_then(|p| p.get("completion_tokens").and_then(|v| v.as_i64()))
                .unwrap_or(0),
            prompt_tokens: payload
                .as_ref()
                .and_then(|p| p.get("prompt_tokens").and_then(|v| v.as_i64()))
                .unwrap_or(0),
            error_kind: self.error_kind.clone(),
            payload,
            raw_text: Some(self.result_json.clone()),
        }
    }

    /// 自动收件和主动等待共用。每条独立追加，避免多任务拼接后中间整条丢失。
    /// 复用完成时按会话和 job_id 保存的观察。无分组的任务在回收时补存，不猜派发计划。
    pub(crate) fn deliver_background(
        &self, db: &DbState, session: &str, step: usize, context: &mut crate::agent::context::SandwichContext,
    ) -> String {
        let group = crate::agent::work_history::async_group(db, session, &self.job_id);
        let raw = serde_json::json!({
            "job_id": self.job_id, "status": self.status, "result": self.result_json, "error_kind": self.error_kind
        }).to_string();
        let saved = crate::agent::run_trace::save_group_observation(
            db, session, group.as_ref().map_or(step, |g| g.step_id), "async_result",
            &format!("后台回执 {}", self.job_id), &self.status, &raw, group.as_ref(), Some(&self.job_id),
        );
        let reference = match &saved {
            Ok(id) => format!("output_id: {id}"),
            Err(error) => {
                eprintln!("后台回执索引保存失败: {error}");
                "回查索引未保存，以下为本次收到的结果。".into()
            }
        };
        let mut text = format!(
            "【后台任务回执】\n{reference}\njob_id: {}\n类型: {}\n执行状态: {}\n耗时: {}ms\n任务描述: {}\n",
            self.job_id, self.job_type, self.status, self.duration_ms, self.title
        );
        if let Some(error) = &self.error_kind {
            text.push_str(&format!("异常类别: {error}\n"));
        }
        text.push_str("输出/结论:\n");
        text.push_str(&self.model_projection());
        text.push('\n');
        context.push_receipt(text.clone(), saved.as_deref().unwrap_or_default());
        text
    }

    /// 模型可见有界投影：保存与展示分离——完整 result_json 持久化在任务
    /// 账本里，模型侧只给收敛视图。writer 走结构化视图（diff 已由
    /// build_changed_files 分级降级，全量补丁经 patch_ref 工件取回）；
    /// 其余类型按字符硬上限截断，防止一个巨型回执淹掉后续所有上下文。
    /// wait_jobs 输出与主循环后台信箱倾倒共用本投影。
    pub fn model_projection(&self) -> String {
        const JOB_RESULT_PROJECTION_MAX_CHARS: usize = 16_000;
        if self.result_json.is_empty() {
            return "（无附加输出）".to_string();
        }
        if self.job_type == "child_writer" {
            if let Ok(wr) =
                serde_json::from_str::<crate::agent::child_writer::WriterResult>(&self.result_json)
            {
                return crate::agent::child_writer::writer_result_model_view(&wr);
            }
        }
        let total = self.result_json.chars().count();
        if total <= JOB_RESULT_PROJECTION_MAX_CHARS {
            return self.result_json.clone();
        }
        let head: String = self
            .result_json
            .chars()
            .take(JOB_RESULT_PROJECTION_MAX_CHARS)
            .collect();
        format!(
            "{}\n…（输出共 {} 字符，已节选，按回执 output_id 用 get_step_output 或 search_step_output 查已保存内容，job_id={}）",
            head, total, self.job_id
        )
    }
}

/// 登记并启动一个新的后台异步任务，返回 job_id
pub fn begin_job(
    db: &DbState,
    parent_run_id: &str,
    parent_session_id: &str,
    job_type: &str,
    title: &str,
    params_json: &str,
) -> Result<String, String> {
    let job_id = format!("job-{}", Uuid::new_v4());
    let now = Utc::now().to_rfc3339();
    let conn = db.0.lock().map_err(|e| e.to_string())?;

    conn.execute(
        "INSERT INTO agent_background_jobs 
         (id, parent_session_id, parent_run_id, job_type, title, params_json, status, started_at, consumed)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'running', ?7, 0)",
        params![
            job_id,
            parent_session_id,
            parent_run_id,
            job_type,
            title,
            params_json,
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    drop(conn);
    crate::agent::work_history::bind_async(db, parent_session_id, &job_id, None);
    Ok(job_id)
}

use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::watch;

/// 全局任务状态版本号：任何任务终态落盘时 +1，唤醒所有挂起等待者。
/// 基于 watch 而非 Notify：版本号持久保存最新值，等待者先标记已读版本再轮询信箱，
/// 两条路径恰好覆盖竞态窗口两侧，「初查」与「注册等待」之间完成的任务不会丢通知。
static JOB_WATCH: LazyLock<(watch::Sender<u64>, watch::Receiver<u64>)> =
    LazyLock::new(|| watch::channel(0));

/// 任务状态发生变化（完成/取消/恢复收敛）时，唤醒所有挂起等待中的协程
pub fn notify_job_state_changed() {
    JOB_WATCH.0.send_modify(|version| *version = version.wrapping_add(1));
}

pub(crate) fn job_watch_receiver() -> watch::Receiver<u64> {
    JOB_WATCH.1.clone()
}

/// 结束后台异步任务，写入完成状态与结果，并广播唤醒所有等待者
pub fn finish_job(
    db: &DbState,
    job_id: &str,
    status: &str,
    duration_ms: u64,
    result_json: Option<&str>,
    error_kind: Option<&str>,
) -> Result<(), String> {
    let now = Utc::now().to_rfc3339();
    let conn = db.0.lock().map_err(|e| e.to_string())?;

    let changed = conn.execute(
        "UPDATE agent_background_jobs 
         SET status = ?2, finished_at = ?3, duration_ms = ?4, result_json = ?5, error_kind = ?6
         WHERE id = ?1 AND status = 'running'",
        params![job_id, status, now, duration_ms as i64, result_json, error_kind],
    )
    .map_err(|e| e.to_string())?;

    let session: Option<String> = conn.query_row("SELECT parent_session_id FROM agent_background_jobs WHERE id=?1", [job_id], |r| r.get(0)).ok();
    drop(conn);
    if changed > 0 {
        if let Some(session) = session {
            let raw = serde_json::json!({"job_id":job_id,"status":status,"result":result_json,"error_kind":error_kind}).to_string();
            crate::agent::work_history::record_async_result(db, &session, job_id, status, &raw);
        }
    }

    // ⚡ 广播唤醒挂起等待中的协程
    notify_job_state_changed();

    Ok(())
}

/// 读取待消费结果；由调用方将消费标记与 checkpoint 在同一事务提交。
pub fn poll_pending_inbox(
    db: &DbState,
    parent_run_id: &str,
    max_batch: usize,
) -> Result<Vec<BackgroundJobResult>, String> {
    let runs = task_runs(db, parent_run_id)?;
    let mut results = Vec::new();
    let limit = if max_batch == 0 { 5 } else { max_batch };
    for run in runs {
        if results.len() >= limit { break; }
        results.extend(poll_pending_inbox_one(db, &run, limit - results.len())?);
    }
    Ok(results)
}

pub(crate) fn task_runs(db: &DbState, current: &str) -> Result<Vec<String>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare(concat!(
        "SELECT id FROM agent_run_traces WHERE id IN (",
        crate::agent::run_trace::task_run_ids!("?1"),
        ") ORDER BY started_at, id"
    )).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([current], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
    let mut runs = rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    if !runs.iter().any(|run| run == current) { runs.push(current.to_owned()); }
    Ok(runs)
}

fn poll_pending_inbox_one(db: &DbState, parent_run_id: &str, max_batch: usize) -> Result<Vec<BackgroundJobResult>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;

    let limit = if max_batch == 0 { 5 } else { max_batch };
    let mut stmt = conn
        .prepare(
            "SELECT id, job_type, title, status, duration_ms, result_json, error_kind 
             FROM agent_background_jobs
             WHERE parent_run_id = ?1 
               AND consumed = 0 
               AND status IN ('succeeded', 'failed', 'cancelled', 'timed_out', 'interrupted')
             ORDER BY started_at ASC
             LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;

    let rows: Vec<(String, String, String, String, Option<i64>, Option<String>, Option<String>)> = stmt
        .query_map(params![parent_run_id, limit as i64], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect();

    let mut results = Vec::new();
    for (id, job_type, title, status, duration_ms, result_json, error_kind) in rows {
        results.push(BackgroundJobResult {
            job_id: id,
            job_type,
            title,
            status,
            duration_ms: duration_ms.unwrap_or(0) as u64,
            result_json: result_json.unwrap_or_default(),
            error_kind,
            task_id: None,
            purpose: None,
            attempt_id: 1,
        });
    }

    Ok(results)
}

/// 定向读取信箱：只返回 `target_job_ids` 列表中指定 ID 的已完成任务。
///
/// 用于 `wait_jobs` 指定等待特定任务时，防止误消费与本次等待无关的后台任务结果。
pub fn poll_targeted_inbox(
    db: &DbState,
    parent_run_id: &str,
    target_job_ids: &[String],
) -> Result<Vec<BackgroundJobResult>, String> {
    let mut results = Vec::new();
    for run in task_runs(db, parent_run_id)? {
        results.extend(poll_targeted_inbox_one(db, &run, target_job_ids)?);
    }
    Ok(results)
}

fn poll_targeted_inbox_one(db: &DbState, parent_run_id: &str, target_job_ids: &[String]) -> Result<Vec<BackgroundJobResult>, String> {
    if target_job_ids.is_empty() {
        return Ok(vec![]);
    }

    let conn = db.0.lock().map_err(|e| e.to_string())?;

    let mut results = Vec::new();
    for job_id in target_job_ids {
        let row: Result<(String, String, String, String, Option<i64>, Option<String>, Option<String>), _> = conn
            .query_row(
                "SELECT id, job_type, title, status, duration_ms, result_json, error_kind \
                 FROM agent_background_jobs \
                 WHERE id = ?1 AND parent_run_id = ?2 AND consumed = 0 \
                   AND status IN ('succeeded', 'failed', 'cancelled', 'timed_out', 'interrupted')",
                params![job_id, parent_run_id],
                |row| Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                )),
            );
        if let Ok((id, job_type, title, status, duration_ms, result_json, error_kind)) = row {
            results.push(BackgroundJobResult {
                job_id: id,
                job_type,
                title,
                status,
                duration_ms: duration_ms.unwrap_or(0) as u64,
                result_json: result_json.unwrap_or_default(),
                error_kind,
                task_id: None,
                purpose: None,
                attempt_id: 1,
            });
        }
    }

    Ok(results)
}

/// 从本任务及其前次运行的登记中找出仍在途、符合本次等待范围的任务。
fn running_targets(db: &DbState, parent_run_id: &str, targets: Option<&[String]>) -> Vec<String> {
    if targets.is_some_and(<[String]>::is_empty) {
        return Vec::new();
    }
    let runs = task_runs(db, parent_run_id).unwrap_or_else(|_| vec![parent_run_id.to_owned()]);
    let Ok(conn) = db.0.lock() else { return Vec::new(); };
    let (background_status, filter) = match targets {
        Some(ids) => {
            let marks = std::iter::repeat("?").take(ids.len()).collect::<Vec<_>>().join(",");
            ("status IN ('queued','running')", format!("WHERE id IN ({marks})"))
        }
        None => ("status='running'", String::new()),
    };
    let sql = format!(
        "SELECT id FROM (
            SELECT id FROM agent_background_jobs WHERE parent_run_id=?1 AND {background_status}
            UNION ALL
            SELECT id FROM agent_child_runs WHERE parent_run_id=?1 AND status IN ('queued','running')
         ) {filter}"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else { return Vec::new(); };
    let mut matching = std::collections::BTreeSet::new();
    for run in &runs {
        let params_vec: Vec<&dyn rusqlite::ToSql> = std::iter::once(run as &dyn rusqlite::ToSql)
            .chain(targets.unwrap_or_default().iter().map(|t| t as &dyn rusqlite::ToSql))
            .collect();
        if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(params_vec), |row| row.get::<_, String>(0)) {
            matching.extend(rows.flatten());
        }
    }
    match targets {
        Some(ids) => ids.iter().filter(|id| matching.remove(*id)).cloned().collect(),
        None => matching.into_iter().collect(),
    }
}

/// 批内去重投递：同一 job_id 在一次 wait 内只入列一次。
/// 子任务回执的 applied_at 要等消费方 checkpoint 提交才写，行在此之前
/// 会在多轮收割里重复出现；信箱 consumed 置位先于返回，但兜底仍按 id 幂等。
fn push_dedup(
    collected: &mut Vec<BackgroundJobResult>,
    seen: &mut std::collections::HashSet<String>,
    jobs: Vec<BackgroundJobResult>,
) {
    for job in jobs {
        if seen.insert(job.job_id.clone()) {
            collected.push(job);
        }
    }
}

/// 将子审查/工兵/侦察终态回执映射为统一的信箱结果条目
fn collect_completed_child_results(
    db: &DbState,
    parent_run_id: &str,
    target_job_ids: Option<&[String]>,
) -> Vec<BackgroundJobResult> {
    match crate::agent::child_reviewer::poll_completed_delivery_receipts(db, parent_run_id, target_job_ids) {
        Ok(receipts) => receipts
            .into_iter()
            .map(|receipt| {
                let role_label = receipt
                    .payload
                    .as_ref()
                    .and_then(|p| p.get("role_label").or_else(|| p.get("role")).and_then(|v| v.as_str()))
                    .map(|s| s.to_string());
                let (job_type, default_title) = match receipt.kind.as_str() {
                    "writer" => ("child_writer".to_string(), "✍️ 隔离沙箱写入工兵".to_string()),
                    "worker" => ("child_worker".to_string(), "🔍 独立只读侦察专员".to_string()),
                    "task" => ("child_task".to_string(), "通用任务".to_string()),
                    _ => ("child_reviewer".to_string(), "🛡️ 跨模型综合审查官".to_string()),
                };
                let title = role_label.unwrap_or(default_title);
                let result_json = receipt
                    .raw_text
                    .clone()
                    .or_else(|| receipt.payload.as_ref().map(|p| serde_json::to_string(p).unwrap_or_default()))
                    .unwrap_or_else(|| serde_json::to_string(&receipt).unwrap_or_default());
                BackgroundJobResult {
                    result_json,
                    job_id: receipt.child_run_id.clone(),
                    job_type,
                    title,
                    status: receipt.status,
                    duration_ms: receipt.duration_ms,
                    error_kind: receipt.error_kind,
                    task_id: Some(receipt.task_id.clone()),
                    purpose: receipt.purpose,
                    attempt_id: receipt.attempt_id,
                }
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// 在向调用方交付后台任务结果瞬间，重新以主工作区真实状态现算并刷新冲突指纹（闭合 TOC/TOU 竞争窗口）
async fn enrich_and_refresh_collected_results(db: &DbState, collected: &mut [BackgroundJobResult]) {
    for job in collected.iter_mut() {
        if job.job_type == "child_writer" {
            let parent_ws_opt = {
                let Ok(conn) = db.0.lock() else { continue; };
                conn.query_row(
                    "SELECT workspace_root FROM agent_child_runs WHERE id = ?1",
                    rusqlite::params![job.job_id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
            };
            if let Some(ws_path) = parent_ws_opt {
                let parent_path = std::path::PathBuf::from(ws_path);
                if let Ok(mut writer_res) = serde_json::from_str::<crate::agent::child_writer::WriterResult>(&job.result_json) {
                    let git_available = crate::agent::child_writer::is_git_available(&parent_path).await;
                    crate::agent::child_writer::refresh_file_conflicts(&mut writer_res.changed_files, &parent_path, git_available).await;
                    if let Ok(new_json) = serde_json::to_string(&writer_res) {
                        job.result_json = new_json;
                    }
                }
            }
        }
    }
}

/// 与 wait_jobs 的自适应窗口共用上限；完成通知或用户中断会提前唤醒。
pub(crate) const MAX_WAIT_SECS: u64 = 600;

pub(crate) fn wait_timeout_secs(requested: u64, streak: u32) -> u64 {
    requested.clamp(1, MAX_WAIT_SECS)
        .saturating_mul(1u64 << streak.min(3))
        .min(MAX_WAIT_SECS)
}

/// 空回收结果只表示本次没有收到新回执；按同一 run / 同一目标范围查两类任务，
/// 不能用「没有子审查在跑」推断「后台 shell 已完成」。查询失败也不声称全部完成。
pub(crate) fn empty_wait_message(
    db: &DbState,
    parent_run_id: &str,
    targets: Option<&[String]>,
    waited_secs: u64,
) -> Result<String, String> {
    if crate::agent::agent_mailbox::has_pending(db,parent_run_id) {return Ok("收到协作消息，等待已提前返回；原后台任务继续运行，消息将在当前安全边界注入。".into())}
    let runs = task_runs(db, parent_run_id)?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare(
        "SELECT id, status, consumed, 1 FROM agent_background_jobs WHERE parent_run_id = ?1
         UNION ALL
         SELECT id, status, CASE WHEN applied_at IS NULL OR applied_at = '' THEN 0 ELSE 1 END,
                CASE WHEN result_json IS NULL THEN 0 ELSE 1 END
         FROM agent_child_runs WHERE parent_run_id = ?1"
    ).map_err(|e| e.to_string())?;
    let mut matched = std::collections::HashSet::new();
    let mut running = 0;
    let mut pending = 0;
    let mut unavailable = 0;
    for run in runs {
      let rows = stmt.query_map(params![run], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
            row.get::<_, bool>(2)?, row.get::<_, bool>(3)?))
      }).map_err(|e| e.to_string())?;
      for row in rows {
        let (id, status, consumed, has_result) = row.map_err(|e| e.to_string())?;
        if targets.is_some_and(|ids| !ids.contains(&id)) { continue; }
        matched.insert(id);
        if matches!(status.as_str(), "queued" | "running") {
            running += 1;
        } else if !consumed {
            if has_result && matches!(status.as_str(), "succeeded" | "failed" | "cancelled" | "timed_out" | "interrupted" | "invalid_output") {
                pending += 1;
            } else {
                unavailable += 1;
            }
        }
      }
    }
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(format!("仍有 {} 个目标后台任务在运行；本次等待窗口为 {}s，未收到新结果。可继续 wait_jobs 等待同一任务，或推进其他独立工作；等待窗口结束不代表任务失败，无需重新启动该任务。", running, waited_secs));
    }
    if pending > 0 {
        parts.push(format!("有 {} 个目标任务已到终态、结果尚未回收，可再次 wait_jobs 收取。", pending));
    }
    if unavailable > 0 {
        parts.push(format!("有 {} 个目标任务尚无可回收结果，不能据此确认任务完成。", unavailable));
    }
    if let Some(ids) = targets {
        let missing: std::collections::HashSet<_> = ids.iter().filter(|id| !matched.contains(*id)).collect();
        if !missing.is_empty() {
            parts.push(format!("当前 run 未找到 {} 个指定任务 ID，请核对派发返回的 ID。", missing.len()));
        }
    }
    if parts.is_empty() {
        parts.push(if matched.is_empty() {
            "当前等待范围内没有已登记的后台任务。".to_string()
        } else {
            "当前等待范围内的任务均已到终态且结果已回收；本次没有新结果，任务是否成功请以已回收的结果为准。".to_string()
        });
    }
    Ok(format!("等待结束：{}", parts.join("\n")))
}

/// 挂起当前协程等待后台异步任务完成，0 大模型 API 调用与 0 CPU 轮询消耗
///
/// 等待范围同时覆盖通用后台任务信箱与子审查（child_reviewer）终态结果：
/// - 若 `target_job_ids` 为 None：等待 parent_run 下所有任务，信箱里有任何完成的立刻返回。
/// - 若 `target_job_ids` 为 Some：**只消费指定 ID 的任务**；信箱里不相关的任务不会被 consumed，
///   保留给后续其他 wait_jobs 或信箱轮询消费，避免误吃他人结果。
pub async fn wait_for_jobs(
    db: &DbState,
    parent_run_id: &str,
    target_job_ids: Option<&[String]>,
    timeout_secs: u64,
    mut interrupt_rx: Option<&mut tokio::sync::watch::Receiver<u64>>,
) -> Result<Vec<BackgroundJobResult>, String> {
    let timeout_duration = Duration::from_secs(wait_timeout_secs(timeout_secs, 0));
    let start_time = std::time::Instant::now();

    let found_target = |results: &[BackgroundJobResult]| -> bool {
        match target_job_ids {
            None => !results.is_empty(),
            Some(targets) => results.iter().any(|job| targets.contains(&job.job_id)),
        }
    };

    // 0. 先标记通知版本为已读，再拉取信箱：任何在「初查」与「注册等待」之间完成的任务
    //    要么已被初查捞到，要么必然触发 changed()，不存在丢通知的竞态窗口。
    //    （borrow_and_update 调用瞬间即标记已读，Ref 守卫随语句结束立即释放）
    let mut job_rx = job_watch_receiver();
    let _ = job_rx.borrow_and_update();

    // 1. 初查：通用信箱 + 已到终态的子审查结果
    //    applied_at 未随 checkpoint 落账前，同一行会在本轮多次收割中重复出现
    //    （投递 ≠ 落账），按 job_id 去重保证一次等待内不重复入账。
    let mut collected = Vec::new();
    let mut seen_job_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    match target_job_ids {
        None => {
            if let Ok(immediate) = poll_pending_inbox(db, parent_run_id, 10) {
                push_dedup(&mut collected, &mut seen_job_ids, immediate);
            }
        }
        Some(targets) => {
            if let Ok(targeted) = poll_targeted_inbox(db, parent_run_id, targets) {
                push_dedup(&mut collected, &mut seen_job_ids, targeted);
            }
        }
    }
    push_dedup(
        &mut collected,
        &mut seen_job_ids,
        collect_completed_child_results(db, parent_run_id, target_job_ids),
    );

    if crate::agent::agent_mailbox::has_pending(db,parent_run_id) || found_target(&collected) {
        enrich_and_refresh_collected_results(db, &mut collected).await;
        return Ok(collected);
    }
    // 同一份登记用于早退与协作图。未指定时可在任一在途工作完成后唤醒。
    let active_targets = || running_targets(db, parent_run_id, target_job_ids);
    let initial_targets = active_targets();
    if initial_targets.is_empty() {
        enrich_and_refresh_collected_results(db, &mut collected).await;
        return Ok(collected);
    }

    // 2. 反应式休眠：监听全局版本号变更、超时与打断
    let waiting = crate::agent::child_task::team_view::WaitGuard::enter(
        parent_run_id,
        crate::agent::child_task::team_view::WaitKind::Jobs,
        &initial_targets,
    );
    while start_time.elapsed() < timeout_duration {
        let remaining = timeout_duration.saturating_sub(start_time.elapsed());
        if remaining.is_zero() {
            break;
        }

        tokio::select! {
            changed = job_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let _ = job_rx.borrow_and_update();
                match target_job_ids {
                    None => {
                        if let Ok(new_jobs) = poll_pending_inbox(db, parent_run_id, 10) {
                            push_dedup(&mut collected, &mut seen_job_ids, new_jobs);
                        }
                    }
                    Some(targets) => {
                        if let Ok(new_jobs) = poll_targeted_inbox(db, parent_run_id, targets) {
                            push_dedup(&mut collected, &mut seen_job_ids, new_jobs);
                        }
                    }
                }
                push_dedup(
                    &mut collected,
                    &mut seen_job_ids,
                    collect_completed_child_results(db, parent_run_id, target_job_ids),
                );
                if crate::agent::agent_mailbox::has_pending(db,parent_run_id)
                    || found_target(&collected) || active_targets().is_empty() {
                    break;
                }
            }
            _ = tokio::time::sleep(remaining) => {
                // 超时唤醒：未指定目标时无过滤捞全部剩余结果；定向模式只捞目标任务，
                // 其余结果保留给后续 wait_jobs 或主循环信箱轮询，不误吃。
                match target_job_ids {
                    None => {
                        if let Ok(new_jobs) = poll_pending_inbox(db, parent_run_id, 10) {
                            push_dedup(&mut collected, &mut seen_job_ids, new_jobs);
                        }
                        push_dedup(
                            &mut collected,
                            &mut seen_job_ids,
                            collect_completed_child_results(db, parent_run_id, None),
                        );
                    }
                    Some(targets) => {
                        if let Ok(new_jobs) = poll_targeted_inbox(db, parent_run_id, targets) {
                            push_dedup(&mut collected, &mut seen_job_ids, new_jobs);
                        }
                        push_dedup(
                            &mut collected,
                            &mut seen_job_ids,
                            collect_completed_child_results(db, parent_run_id, target_job_ids),
                        );
                    }
                }
                break;
            }
            res = async {
                if let Some(rx) = interrupt_rx.as_mut() {
                    rx.changed().await.ok()
                } else {
                    futures_util::future::pending().await
                }
            } => {
                if res.is_some() {
                    return Err("等待过程中收到任务中断请求".to_string());
                }
            }
        }
    }

    drop(waiting);
    enrich_and_refresh_collected_results(db, &mut collected).await;
    Ok(collected)
}

/// 检查指定 parent_run 是否仍有处于 running 状态的异步任务
pub fn has_running_jobs(db: &DbState, parent_run_id: &str) -> bool {
    let Ok(conn) = db.0.lock() else { return false; };
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM agent_background_jobs WHERE parent_run_id = ?1 AND status = 'running'",
            params![parent_run_id],
            |row| row.get(0),
        )
        .unwrap_or(0);
    count > 0
}

/// 收尾时按真实任务类型给出操作，避免把仍在运行的 reviewer 误当成 watch。
pub(crate) fn running_job_finish_blockers(
    db: &DbState,
    parent_run_id: &str,
) -> Result<Vec<String>, String> {
    let conn = db.0.lock().map_err(|error| error.to_string())?;
    let mut stmt = conn.prepare(concat!(
        "WITH task_runs(id) AS (", crate::agent::run_trace::task_run_ids!("?1"), ")
         SELECT id, job_type, title FROM agent_background_jobs
         WHERE parent_run_id IN (SELECT id FROM task_runs) AND status = 'running'
         UNION ALL
         SELECT id, 'child_' || COALESCE(NULLIF(kind, ''), 'review'), COALESCE(purpose, '')
         FROM agent_child_runs WHERE parent_run_id IN (SELECT id FROM task_runs) AND status = 'running'
         ORDER BY 1",
    )).map_err(|error| error.to_string())?;
    let rows = stmt.query_map(params![parent_run_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
    }).map_err(|error| error.to_string())?;
    let mut blockers = Vec::new();
    let mut waiting = Vec::new();
    let mut wait_ids = Vec::new();
    for row in rows {
        let (id, kind, title) = row.map_err(|error| error.to_string())?;
        if kind == "watch" {
            let call = serde_json::json!({"tool": "watch_stop", "params": {"watch_id": id}});
            blockers.push(format!(
                "持续监听仍在运行（watch_id={}）：{}。收尾前请调用 {} 释放该监听。",
                id, title, call
            ));
        } else {
            waiting.push(serde_json::json!({"job_id": id, "type": kind, "title": title}));
            wait_ids.push(id);
        }
    }
    if !waiting.is_empty() {
        let call = serde_json::json!({"tool": "wait_jobs", "params": {"job_ids": wait_ids}});
        blockers.push(format!(
            "后台任务仍在执行：{}。请调用 {} 等待并接收结论；完成后再提交 finish。watch_stop 只能释放持续监听，不能结束这些任务。",
            serde_json::Value::Array(waiting), call
        ));
    }
    Ok(blockers)
}

/// 将指定 parent_run 下所有仍处于 running 状态的后台任务标记为 cancelled
pub fn cancel_all_running_jobs(db: &DbState, parent_run_id: &str) -> Result<usize, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let pids: Vec<u32> = {
        let mut stmt = conn.prepare("SELECT params_json FROM agent_background_jobs WHERE parent_run_id=?1 AND status='running' AND job_type='shell'").map_err(|e| e.to_string())?;
        let rows = stmt.query_map(params![parent_run_id], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
        rows.filter_map(Result::ok).filter_map(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .filter_map(|v| v.get("pid").and_then(|v| v.as_u64()))
            .filter_map(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 1).collect()
    };
    let now = Utc::now().to_rfc3339();
    let rows_updated = conn
        .execute(
            "UPDATE agent_background_jobs 
             SET status = 'cancelled', finished_at = ?2, error_kind = 'cancelled' 
             WHERE parent_run_id = ?1 AND status = 'running'",
            params![parent_run_id, now],
        )
        .map_err(|e| e.to_string())?;

    drop(conn);
    // 只收停本 run 登记的 shell 进程组，不枚举用户的其他进程。
    for pid in pids { crate::agent::tools::local_shell::kill_process_group(pid, "KILL"); }
    notify_job_state_changed();
    Ok(rows_updated)
}

pub(crate) fn cancel_recovered_running_jobs(db: &DbState, parent_run_id: &str) -> Result<Vec<String>, String> {
    let jobs = {
        let conn = db.0.lock().map_err(|error| error.to_string())?;
        let mut stmt = conn.prepare(
            "SELECT id, job_type, params_json FROM agent_background_jobs
             WHERE parent_run_id = ?1 AND status = 'running'",
        ).map_err(|error| error.to_string())?;
        let rows = stmt.query_map([parent_run_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        }).map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?
    };

    let mut warnings = Vec::new();
    for (id, kind, params) in jobs {
        let result = if kind == "shell" {
            cancel_recovered_shell(db, &id, &params)
        } else {
            finish_job(db, &id, "cancelled", 0, None, Some("cancelled"))
        };
        if let Err(error) = result {
            warnings.push(format!("历史后台任务 {id}：{error}"));
        }
    }
    Ok(warnings)
}

fn cancel_recovered_shell(db: &DbState, id: &str, params: &str) -> Result<(), String> {
    use crate::shell_receipt::{self, ReceiptState};
    let params = serde_json::from_str::<serde_json::Value>(params).unwrap_or_default();

    // Only an actively held supervisor receipt corroborates a PID from an old attempt.
    if let Some(token) = params["exit_receipt_id"].as_str() {
        let database = shell_receipt::database_path(db).map_err(|error| error.to_string())?;
        match shell_receipt::inspect(&database, token).map_err(|error| error.to_string())? {
            ReceiptState::Finished(receipt) => {
                apply_shell_receipt(db, id, receipt)?;
                shell_receipt::discard(&database, token);
                return Ok(());
            }
            ReceiptState::Running => {}
            ReceiptState::Unknown => {
                mark_unknown_shell(db, id)?;
                return Err("缺少有效的退出回执，无法确认并收停原进程。".into());
            }
        }
    } else {
        mark_unknown_shell(db, id)?;
        return Err("缺少原进程存活的凭据，无法确认并收停原进程。".into());
    }
    let pid = params["pid"].as_u64()
        .and_then(|pid| i32::try_from(pid).ok())
        .filter(|pid| *pid > 1)
        .ok_or_else(|| "原进程仍有活动凭据，但缺少有效的进程组编号。".to_owned())?;

    #[cfg(unix)]
    if unsafe { libc::kill(-pid, libc::SIGKILL) } != 0 {
        return Err(format!("向原进程组发送停止信号失败：{}", std::io::Error::last_os_error()));
    }
    #[cfg(windows)]
    if !std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .status().map_err(|error| error.to_string())?.success()
    {
        return Err("终止原进程树失败。".into());
    }
    finish_job(db, id, "cancelled", 0, None, Some("cancelled"))
}

/// 会话重新启动时，将历史异常未退出的 running 任务收敛为 interrupted
pub fn recover_orphaned_jobs_on_session_start(
    db: &DbState,
    parent_session_id: &str,
) -> Result<usize, String> {
    let rows = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare(
            "SELECT id, job_type, params_json FROM agent_background_jobs
             WHERE parent_session_id=?1 AND status='running'",
        ).map_err(|e| e.to_string())?;
        let rows = stmt.query_map([parent_session_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        }).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?
    };
    let mut recovered = 0;
    for (id, kind, params) in rows {
        if shell_has_local_watcher(&id) { continue; }
        let token = serde_json::from_str::<serde_json::Value>(&params).ok()
            .and_then(|v| v["exit_receipt_id"].as_str().map(str::to_owned));
        match (kind.as_str(), token) {
            ("shell", Some(token)) => {
                let database = crate::shell_receipt::database_path(db).map_err(|e| e.to_string())?;
                match crate::shell_receipt::inspect(&database, &token)
                    .map_err(|e| format!("无法读取后台任务 {id} 的退出回执：{e}"))? {
                    crate::shell_receipt::ReceiptState::Finished(receipt) => {
                        apply_shell_receipt(db, &id, receipt)?;
                        crate::shell_receipt::discard(&database, &token);
                    }
                    crate::shell_receipt::ReceiptState::Running => {
                        watch_recovered_shell(db.clone(), id, database, token)?;
                        continue;
                    }
                    crate::shell_receipt::ReceiptState::Unknown => mark_unknown_shell(db, &id)?,
                }
            }
            ("shell", None) => mark_unknown_shell(db, &id)?,
            _ => finish_job(db, &id, "interrupted", 0, None, Some("interrupted"))?,
        }
        recovered += 1;
    }
    Ok(recovered)
}

pub(crate) fn shell_has_local_watcher(id: &str) -> bool {
    LIVE_SHELLS.lock().unwrap_or_else(|e| e.into_inner()).contains(id)
}

fn apply_shell_receipt(db: &DbState, id: &str, receipt: crate::shell_receipt::ExitReceipt) -> Result<(), String> {
    let result = serde_json::json!({
        "exit_code": receipt.exit_code,
        "exit_scope": "shell_process",
        "verification_status": "not_assessed",
        "recovered": true,
    }).to_string();
    let error = (!receipt.success).then(|| format!("exit_code:{}", receipt.exit_code.unwrap_or(-1)));
    finish_job(db, id, if receipt.success { "succeeded" } else { "failed" },
        receipt.duration_ms, Some(&result), error.as_deref())
}

fn mark_unknown_shell(db: &DbState, id: &str) -> Result<(), String> {
    let result = serde_json::json!({
        "status": "unknown",
        "message": "未取得退出回执，命令可能仍在执行或已执行完毕。请先核对进程、日志及副作用，再决定后续操作。"
    }).to_string();
    finish_job(db, id, "interrupted", 0, Some(&result), Some("result_unknown"))
}

fn watch_recovered_shell(db: DbState, id: String, database: std::path::PathBuf, token: String) -> Result<(), String> {
    static RECOVERED_WATCHERS: LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    struct Registration(String);
    impl Drop for Registration {
        fn drop(&mut self) {
            RECOVERED_WATCHERS.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
        }
    }
    let runtime = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
    if !RECOVERED_WATCHERS.lock().map_err(|e| e.to_string())?.insert(id.clone()) {
        return Ok(());
    }
    let registration = Registration(id.clone());
    runtime.spawn(async move {
        let _registration = registration;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            match crate::shell_receipt::inspect(&database, &token) {
                Ok(crate::shell_receipt::ReceiptState::Running) => continue,
                Ok(crate::shell_receipt::ReceiptState::Finished(receipt)) => {
                    if apply_shell_receipt(&db, &id, receipt).is_ok() {
                        crate::shell_receipt::discard(&database, &token);
                        break;
                    }
                }
                Ok(crate::shell_receipt::ReceiptState::Unknown) => {
                    if mark_unknown_shell(&db, &id).is_ok() { break; }
                }
                Err(error) => eprintln!("[shell-recovery] {id}: {error}"),
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn unknown_shell_notification_is_consumed_without_changing_the_outcome() {
        use crate::agent::{checkpoint, context::SandwichContext, types::DispatchResult};
        let (base, db) = setup_test_db();
        let id = begin_job(&db, "run", "session", "shell", "probe", "{}").unwrap();
        finish_job(&db, &id, "interrupted", 0, Some("unknown"), Some("result_unknown")).unwrap();
        let mut context = SandwichContext::new("system".into(), "goal".into());
        let mut cp = checkpoint::AgentCheckpoint::new("session".into(), &context);
        let result = DispatchResult {
            view: Some(serde_json::json!({"completed_shell_job_id":id})),
            route: "local_shell:result_unknown".into(),
            success: false, stdout: String::new(), stderr: "未取得 Shell 退出回执".into(),
        };
        context.add_host_feedback(&result.stderr);
        cp.record_recoverable_error(result.stderr.clone(), &context);
        assert!(checkpoint::save_tool_feedback(&db, &mut cp, "other", &mut context, &result).is_err());
        assert_eq!(poll_pending_inbox(&db, "run", 10).unwrap().len(), 1);
        checkpoint::save_tool_feedback(&db, &mut cp, "run", &mut context, &result).unwrap();
        assert!(poll_pending_inbox(&db, "run", 10).unwrap().is_empty());
        assert!(poll_targeted_inbox(&db, "run", &[id.clone()]).unwrap().is_empty());
        let preserved: bool = db.writer().unwrap().query_row(
            "SELECT consumed=1 AND status='interrupted' AND error_kind='result_unknown' AND result_json='unknown'
             FROM agent_background_jobs WHERE id=?1", [&id], |row| row.get(0)).unwrap();
        assert!(preserved);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn synchronous_results_and_checkpoint_commit_or_roll_back_together() {
        use crate::agent::checkpoint::{save_checkpoint, save_checkpoint_and_claim_chats_and_jobs, load_checkpoint, AgentCheckpoint};
        use crate::agent::context::SandwichContext;
        let (base, db) = setup_test_db();
        let first = begin_job(&db, "run", "session", "shell", "first", "{}").unwrap();
        let second = begin_job(&db, "run", "session", "shell", "second", "{}").unwrap();
        finish_job(&db, &first, "succeeded", 0, Some("first"), None).unwrap();
        finish_job(&db, &second, "failed", 0, Some("second"), None).unwrap();
        let mut context = SandwichContext::new("system".into(), "goal".into());
        let mut checkpoint = AgentCheckpoint::new("session".into(), &context);
        save_checkpoint(&db, &mut checkpoint).unwrap();
        let mut stale = checkpoint.clone();
        save_checkpoint(&db, &mut checkpoint).unwrap();
        context.add_host_feedback("both shell results");
        assert!(save_checkpoint_and_claim_chats_and_jobs(&db, &mut stale, "run", &mut context, &[first.clone(), second.clone()]).is_err());
        assert_eq!(poll_pending_inbox(&db, "run", 10).unwrap().len(), 2);
        let mut current = load_checkpoint(&db, "session").unwrap().unwrap();
        save_checkpoint_and_claim_chats_and_jobs(&db, &mut current, "run", &mut context, &[first, second]).unwrap();
        assert!(poll_pending_inbox(&db, "run", 10).unwrap().is_empty());
        assert!(serde_json::to_string(&load_checkpoint(&db, "session").unwrap().unwrap()).unwrap().contains("both shell results"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(unix)]
    #[test]
    fn restart_imports_a_saved_exit_code_and_reports_missing_receipts() {
        let (base, db) = setup_test_db();
        let path = crate::shell_receipt::database_path(&db).unwrap();
        let (token, receipt) = crate::shell_receipt::prepare(&path).unwrap();
        let params = serde_json::json!({"exit_receipt_id": token}).to_string();
        let completed = begin_job(&db, "a", "s", "shell", "saved", &params).unwrap();
        let unknown = begin_job(&db, "a", "s", "shell", "legacy", "{}").unwrap();
        assert_eq!(crate::shell_receipt::supervise(&receipt, std::ffi::OsStr::new("exit 7")).unwrap(), 7);
        drop(db);
        let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&path).unwrap())));
        assert_eq!(recover_orphaned_jobs_on_session_start(&db, "s").unwrap(), 2);
        assert_eq!(recover_orphaned_jobs_on_session_start(&db, "s").unwrap(), 0);
        let rows = poll_pending_inbox(&db, "a", 10).unwrap();
        let saved = rows.iter().find(|row| row.job_id == completed).unwrap();
        assert_eq!(saved.status, "failed");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&saved.result_json).unwrap()["exit_code"], 7);
        let uncertain = rows.iter().find(|row| row.job_id == unknown).unwrap();
        assert_eq!(uncertain.error_kind.as_deref(), Some("result_unknown"));
        drop(db);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restart_waits_for_a_supervisor_still_holding_the_receipt() {
        let (base, db) = setup_test_db();
        let path = crate::shell_receipt::database_path(&db).unwrap();
        let (token, receipt) = crate::shell_receipt::prepare(&path).unwrap();
        let params = serde_json::json!({"exit_receipt_id": token}).to_string();
        let id = begin_job(&db, "a", "s", "shell", "running", &params).unwrap();
        let supervisor = std::thread::spawn(move || {
            crate::shell_receipt::supervise(&receipt, std::ffi::OsStr::new("sleep 1; exit 0")).unwrap()
        });
        // The marker is written with the file lock already held.
        let receipt_path = base.join("shell-receipts").join(&token);
        tokio::time::timeout(Duration::from_secs(5), async {
            while std::fs::metadata(&receipt_path).unwrap().len() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert_eq!(recover_orphaned_jobs_on_session_start(&db, "s").unwrap(), 0);
        assert!(has_running_jobs(&db, "a"));
        let results = wait_for_jobs(&db, "a", None, 5, None).await.unwrap();
        assert_eq!(results[0].job_id, id);
        assert_eq!(results[0].status, "succeeded");
        assert_eq!(supervisor.join().unwrap(), 0);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn recovery_keeps_a_live_shell_watcher_until_result_is_saved() {
        let (base, db) = setup_test_db();
        let id = begin_job(&db, "a", "session", "shell", "job", "{}").unwrap();
        let watcher = register_shell_watcher(&id);
        recover_orphaned_jobs_on_session_start(&db, "session").unwrap();
        assert!(has_running_jobs(&db, "a"));
        finish_job(&db, &id, "succeeded", 1, Some("result"), None).unwrap();
        drop(watcher);
        let result = poll_pending_inbox(&db, "a", 5).unwrap();
        assert_eq!(result[0].status, "succeeded");
        let _ = std::fs::remove_dir_all(base);
    }

    fn setup_test_db() -> (std::path::PathBuf, DbState) {
        let base = std::env::temp_dir().join(format!("free-api-job-engine-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let conn = crate::db::init_db(&base.join("test.db")).unwrap();
        let state = DbState(Arc::new(Mutex::new(conn)));
        (base, state)
    }

    fn commit_jobs(db: &DbState, parent: &str, ids: &[String]) {
        let context = crate::agent::context::SandwichContext::new("system".into(), "goal".into());
        let mut checkpoint = crate::agent::checkpoint::load_checkpoint(db, parent).unwrap()
            .unwrap_or_else(|| crate::agent::checkpoint::AgentCheckpoint::new(parent.into(), &context));
        crate::agent::checkpoint::save_checkpoint_and_consume_jobs(db, &mut checkpoint, &context, &[], parent, ids).unwrap();
    }

    #[test]
    fn test_job_lifecycle_begin_finish_and_poll() {
        let (base, db) = setup_test_db();
        let parent_run = "run-100";
        let parent_session = "sess-100";

        // 1. 初始状态：无 running 任务
        assert!(!has_running_jobs(&db, parent_run));

        // 2. 派发任务
        let job_id = begin_job(&db, parent_run, parent_session, "command", "编译测试", r#"{"cmd":"cargo check"}"#).unwrap();
        assert!(has_running_jobs(&db, parent_run));

        // 3. 此时轮询信箱为空（因为任务尚未完成）
        let pending = poll_pending_inbox(&db, parent_run, 10).unwrap();
        assert_eq!(pending.len(), 0);

        // 4. 任务执行完成落盘
        finish_job(&db, &job_id, "succeeded", 120, Some(r#"{"exit_code":0}"#), None).unwrap();
        assert!(!has_running_jobs(&db, parent_run));

        // 读取不会提前消费；保存父任务状态后才确认消费。
        let pending_after = poll_pending_inbox(&db, parent_run, 10).unwrap();
        assert_eq!(pending_after.len(), 1);
        assert_eq!(pending_after[0].job_id, job_id);
        assert_eq!(pending_after[0].status, "succeeded");
        assert_eq!(pending_after[0].result_json, r#"{"exit_code":0}"#);

        assert_eq!(poll_pending_inbox(&db, parent_run, 10).unwrap().len(), 1);
        commit_jobs(&db, parent_run, &[job_id]);
        let pending_again = poll_pending_inbox(&db, parent_run, 10).unwrap();
        assert_eq!(pending_again.len(), 0);

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn test_poll_inbox_batch_limit_and_idempotency() {
        let (base, db) = setup_test_db();
        let parent_run = "run-batch";
        let parent_session = "sess-batch";

        let job_1 = begin_job(&db, parent_run, parent_session, "child_reviewer", "审测试点1", "{}").unwrap();
        let job_2 = begin_job(&db, parent_run, parent_session, "child_reviewer", "审测试点2", "{}").unwrap();
        let job_3 = begin_job(&db, parent_run, parent_session, "child_reviewer", "审测试点3", "{}").unwrap();

        finish_job(&db, &job_1, "succeeded", 100, Some("res1"), None).unwrap();
        finish_job(&db, &job_2, "succeeded", 150, Some("res2"), None).unwrap();
        finish_job(&db, &job_3, "succeeded", 200, Some("res3"), None).unwrap();

        // 限流批次拉取：每次最多拉 2 条
        let batch_1 = poll_pending_inbox(&db, parent_run, 2).unwrap();
        assert_eq!(batch_1.len(), 2);
        assert_eq!(batch_1[0].job_id, job_1);
        assert_eq!(batch_1[1].job_id, job_2);
        commit_jobs(&db, parent_run, &[job_1, job_2]);

        // 下一次拉取剩下的 1 条
        let batch_2 = poll_pending_inbox(&db, parent_run, 2).unwrap();
        assert_eq!(batch_2.len(), 1);
        assert_eq!(batch_2[0].job_id, job_3);
        commit_jobs(&db, parent_run, &[job_3]);

        // 再次拉取全空
        let batch_3 = poll_pending_inbox(&db, parent_run, 2).unwrap();
        assert_eq!(batch_3.len(), 0);

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn background_result_is_redelivered_after_checkpoint_conflict() {
        use crate::agent::checkpoint::{AgentCheckpoint, save_checkpoint, save_checkpoint_and_consume_jobs};
        use crate::agent::context::SandwichContext;
        let (_base, db) = setup_test_db();
        let id = begin_job(&db, "parent", "session", "shell", "job", "{}").unwrap();
        finish_job(&db, &id, "succeeded", 10, Some("result"), None).unwrap();
        let context = SandwichContext::new("system".into(), "goal".into());
        let mut original = AgentCheckpoint::new("session".into(), &context);
        save_checkpoint(&db, &mut original).unwrap();
        let mut stale = original.clone();
        save_checkpoint(&db, &mut original).unwrap();
        assert_eq!(poll_targeted_inbox(&db, "parent", &[id.clone()]).unwrap().len(), 1);
        assert!(save_checkpoint_and_consume_jobs(&db, &mut stale, &context, &[], "parent", &[id.clone()]).is_err());
        assert_eq!(poll_pending_inbox(&db, "parent", 5).unwrap().len(), 1);
        let mut updated = crate::agent::checkpoint::load_checkpoint(&db, "session").unwrap().unwrap();
        let mut context_with_result = context;
        let jobs = poll_pending_inbox(&db, "parent", 5).unwrap();
        jobs[0].deliver_background(&db, "session", 1, &mut context_with_result);
        save_checkpoint_and_consume_jobs(&db, &mut updated, &context_with_result, &[], "parent", &[id]).unwrap();
        assert!(poll_pending_inbox(&db, "parent", 5).unwrap().is_empty());
        let saved = crate::agent::checkpoint::load_checkpoint(&db, "session").unwrap().unwrap();
        assert!(serde_json::to_string(&saved).unwrap().contains("result"));
    }

    #[test]
    fn run_task_binding_follows_resume_and_isolates_new_task() {
        use crate::agent::checkpoint::{AgentCheckpoint, bind_run_and_save_checkpoint, load_checkpoint};
        use crate::agent::context::SandwichContext;
        let (_base, db) = setup_test_db();
        let mut context = SandwichContext::new("system".into(), "goal".into());
        let task = context.history_task_id.clone();
        let mut cp = AgentCheckpoint::new("session".into(), &context);
        for run in ["a", "b", "c"] {
            crate::agent::run_trace::upsert_snapshot(&db, run, "session", "goal", "running", &[], None).unwrap();
            bind_run_and_save_checkpoint(&db, &mut cp, run, &mut context).unwrap();
        }
        let mut next = SandwichContext::new("system".into(), "new goal".into());
        let mut fresh = AgentCheckpoint::new("session".into(), &next);
        fresh.version = load_checkpoint(&db, "session").unwrap().unwrap().version;
        crate::agent::run_trace::upsert_snapshot(&db, "d", "session", "new goal", "running", &[], None).unwrap();
        bind_run_and_save_checkpoint(&db, &mut fresh, "d", &mut next).unwrap();
        let conn = db.0.lock().unwrap();
        let count: i64 = conn.query_row("SELECT count(*) FROM agent_run_traces WHERE session_id=?1 AND history_task_id=?2", params!["session", task], |r| r.get(0)).unwrap();
        assert_eq!(count, 3);
        assert_ne!(context.history_task_id, next.history_task_id);
    }

    #[test]
    fn resumed_run_receives_old_results_once_without_crossing_tasks() {
        use crate::agent::checkpoint::{AgentCheckpoint, bind_run_and_save_checkpoint, load_checkpoint, save_checkpoint_and_consume_jobs};
        use crate::agent::context::SandwichContext;
        let (_base, db) = setup_test_db();
        let mut context = SandwichContext::new("system".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("session".into(), &context);
        for run in ["a", "b", "c"] {
            crate::agent::run_trace::upsert_snapshot(&db, run, "session", "goal", "running", &[], None).unwrap();
            bind_run_and_save_checkpoint(&db, &mut cp, run, &mut context).unwrap();
        }
        crate::agent::run_trace::upsert_snapshot(&db, "foreign", "other-session", "goal", "running", &[], None).unwrap();
        db.0.lock().unwrap().execute(
            "UPDATE agent_run_traces SET history_task_id=?1 WHERE id='foreign'", [&context.history_task_id],
        ).unwrap();
        let foreign = begin_job(&db, "foreign", "other-session", "shell", "unrelated", "{}").unwrap();
        finish_job(&db, &foreign, "succeeded", 5, Some("unrelated"), None).unwrap();
        let id = begin_job(&db, "a", "session", "shell", "work", "{}").unwrap();
        finish_job(&db, &id, "succeeded", 5, Some("evidence"), None).unwrap();
        let child = crate::agent::child_reviewer::begin_child_run(&db, "a", "session", &_base, "model", 0, "task", None).unwrap();
        db.0.lock().unwrap().execute("UPDATE agent_child_runs SET status='succeeded', result_json=?2 WHERE id=?1", params![child, r#"{"delivery_accepted":true}"#]).unwrap();
        assert_eq!(crate::agent::child_reviewer::poll_completed_delivery_receipts(&db, "c", Some(&[child.clone()])).unwrap().len(), 1);
        assert_eq!(poll_pending_inbox(&db, "c", 5).unwrap().len(), 1);
        assert_eq!(poll_targeted_inbox(&db, "c", &[id.clone()]).unwrap().len(), 1);
        context.add_host_feedback("evidence");
        save_checkpoint_and_consume_jobs(&db, &mut cp, &context, &[], "c", &[id.clone(), foreign.clone()]).unwrap();
        assert!(poll_pending_inbox(&db, "c", 5).unwrap().is_empty());
        assert_eq!(poll_pending_inbox(&db, "foreign", 5).unwrap()[0].job_id, foreign);
        let mut fresh_context = SandwichContext::new("system".into(), "new goal".into());
        let mut fresh = AgentCheckpoint::new("session".into(), &fresh_context);
        fresh.version = load_checkpoint(&db, "session").unwrap().unwrap().version;
        crate::agent::run_trace::upsert_snapshot(&db, "d", "session", "new goal", "running", &[], None).unwrap();
        bind_run_and_save_checkpoint(&db, &mut fresh, "d", &mut fresh_context).unwrap();
        let old = begin_job(&db, "a", "session", "shell", "old", "{}").unwrap();
        finish_job(&db, &old, "succeeded", 1, Some("old"), None).unwrap();
        assert!(poll_pending_inbox(&db, "d", 5).unwrap().is_empty());
        assert!(crate::agent::child_reviewer::poll_completed_delivery_receipts(&db, "d", Some(&[child])).unwrap().is_empty());
    }

    #[tokio::test]
    async fn legacy_run_ownership_keeps_background_results_and_finish_gate_exact() {
        let (_base, db) = setup_test_db();
        for run in ["old", "current"] {
            crate::agent::run_trace::upsert_snapshot(&db, run, "session", "goal", "running", &[], None).unwrap();
        }
        db.0.lock().unwrap().execute("UPDATE agent_run_traces SET history_task_id=''", []).unwrap();
        let old = begin_job(&db, "old", "session", "shell", "unrelated old work", "{}").unwrap();
        let current = begin_job(&db, "current", "session", "shell", "current work", "{}").unwrap();
        let blockers = running_job_finish_blockers(&db, "current").unwrap().join("\n");
        assert!(blockers.contains(&current));
        assert!(!blockers.contains(&old));

        finish_job(&db, &old, "succeeded", 1, Some("unrelated"), None).unwrap();
        assert!(crate::agent::agent_mailbox::replies::pending_on(&db.0.lock().unwrap(), "old").unwrap());
        finish_job(&db, &current, "succeeded", 1, Some("own result"), None).unwrap();
        let results = wait_for_jobs(&db, "current", None, 1, None).await.unwrap();
        assert_eq!(results.iter().map(|item| item.job_id.as_str()).collect::<Vec<_>>(), [current.as_str()]);

        commit_jobs(&db, "current", &[old.clone(), current]);
        assert!(poll_pending_inbox(&db, "current", 5).unwrap().is_empty());
        assert!(!crate::agent::agent_mailbox::replies::pending_on(&db.0.lock().unwrap(), "current").unwrap());
        assert_eq!(poll_pending_inbox(&db, "old", 5).unwrap()[0].job_id, old);
    }

    #[test]
    fn test_has_running_jobs_and_cancellation_cascade() {
        let (base, db) = setup_test_db();
        let parent_run = "run-cancel";
        let parent_session = "sess-cancel";

        let job_1 = begin_job(&db, parent_run, parent_session, "task", "任务1", "{}").unwrap();
        let _job_2 = begin_job(&db, parent_run, parent_session, "task", "任务2", "{}").unwrap();

        // job_1 提前完成
        finish_job(&db, &job_1, "succeeded", 80, Some("ok"), None).unwrap();

        // 此时由于 job_2 还在跑，has_running_jobs 为 true
        assert!(has_running_jobs(&db, parent_run));

        // 触发级联打断
        let cancelled = cancel_all_running_jobs(&db, parent_run).unwrap();
        assert_eq!(cancelled, 1);
        assert!(!has_running_jobs(&db, parent_run));

        // 验证 job_2 变为 cancelled 且可以被信箱拉取通知模型
        let inbox = poll_pending_inbox(&db, parent_run, 10).unwrap();
        assert_eq!(inbox.len(), 2);
        assert_eq!(inbox[0].status, "succeeded");
        assert_eq!(inbox[1].status, "cancelled");
        assert_eq!(inbox[1].error_kind.as_deref(), Some("cancelled"));

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn test_recover_orphaned_jobs_on_session_start() {
        let (base, db) = setup_test_db();
        let parent_run = "run-crash";
        let parent_session = "sess-crash";

        // 模拟断电前两个任务正在跑
        let _job_1 = begin_job(&db, parent_run, parent_session, "task", "断电前任务1", "{}").unwrap();
        let _job_2 = begin_job(&db, parent_run, parent_session, "task", "断电前任务2", "{}").unwrap();

        assert!(has_running_jobs(&db, parent_run));

        // 会话重启恢复
        let recovered = recover_orphaned_jobs_on_session_start(&db, parent_session).unwrap();
        assert_eq!(recovered, 2);
        assert!(!has_running_jobs(&db, parent_run));

        // 信箱里可以消费到 interrupted 状态，通知大模型自愈重试
        let inbox = poll_pending_inbox(&db, parent_run, 10).unwrap();
        assert_eq!(inbox.len(), 2);
        assert_eq!(inbox[0].status, "interrupted");
        assert_eq!(inbox[1].status, "interrupted");

        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn test_wait_for_jobs_immediate_when_already_finished() {
        let (base, db) = setup_test_db();
        let parent_run = "run-wait-imm";
        let parent_session = "sess-wait-imm";

        let job_1 = begin_job(&db, parent_run, parent_session, "build", "构建", "{}").unwrap();
        finish_job(&db, &job_1, "succeeded", 50, Some(r#"{"status":"ok"}"#), None).unwrap();

        let res = wait_for_jobs(&db, parent_run, Some(&[job_1.clone()]), 10, None).await.unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].job_id, job_1);
        assert_eq!(res[0].status, "succeeded");

        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn test_wait_for_jobs_reactively_woken_by_finish_job() {
        let (base, db) = setup_test_db();
        let parent_run = "run-wait-notify";
        let parent_session = "sess-wait-notify";

        let job_1 = begin_job(&db, parent_run, parent_session, "scan", "扫描", "{}").unwrap();

        let db_clone = DbState(db.0.clone());
        let job_id_clone = job_1.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            finish_job(&db_clone, &job_id_clone, "succeeded", 45, Some(r#"{"findings":2}"#), None).unwrap();
        });

        let started = std::time::Instant::now();
        let res = wait_for_jobs(&db, parent_run, Some(&[job_1.clone()]), 10, None).await.unwrap();
        let elapsed = started.elapsed();

        assert_eq!(res.len(), 1);
        assert_eq!(res[0].job_id, job_1);
        assert_eq!(res[0].status, "succeeded");
        assert!(elapsed.as_millis() >= 40 && elapsed.as_millis() < 3000);

        let _ = std::fs::remove_dir_all(base);
    }
    #[test]
    fn wait_window_agrees_with_adaptive_limit_and_handles_extreme_inputs() {
        assert_eq!(wait_timeout_secs(180, 0), 180);
        assert_eq!(wait_timeout_secs(180, 1), 360);
        assert_eq!(wait_timeout_secs(180, 2), 600);
        assert_eq!(wait_timeout_secs(600, 0), 600);
        assert_eq!(wait_timeout_secs(u64::MAX, u32::MAX), 600);
        assert_eq!(wait_timeout_secs(0, 0), 1);
    }

    #[tokio::test]
    async fn shell_wait_timeout_reports_running_then_recovers_same_job() {
        let (base, db) = setup_test_db();
        let id = begin_job(&db, "run-shell", "session", "shell", "archive check", "{}").unwrap();
        let ids = [id.clone()];
        let result = wait_for_jobs(&db, "run-shell", Some(&ids), 1, None).await.unwrap();
        assert!(result.is_empty());
        let message = empty_wait_message(&db, "run-shell", Some(&ids), 1).unwrap();
        assert!(message.contains("仍有 1 个目标后台任务在运行"), "{}", message);
        assert!(!message.contains("均已到终态"));
        assert!(!message.contains("没有已登记"));
        finish_job(&db, &id, "failed", 1010, Some(r#"{"exit_code":124}"#), None).unwrap();
        assert!(empty_wait_message(&db, "run-shell", Some(&ids), 1).unwrap().contains("结果尚未回收"));
        let result = wait_for_jobs(&db, "run-shell", Some(&ids), 600, None).await.unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].job_id, id);
        assert_eq!(result[0].status, "failed");
        assert!(result[0].result_json.contains("124"));
        commit_jobs(&db, "run-shell", &ids);
        let message = empty_wait_message(&db, "run-shell", Some(&ids), 600).unwrap();
        assert!(message.contains("均已到终态且结果已回收"));
        assert!(message.contains("是否成功请以已回收的结果为准"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn empty_wait_feedback_covers_child_and_shell_in_same_target_scope() {
        let (base, db) = setup_test_db();
        let shell = begin_job(&db, "run-mixed", "session", "shell", "archive check", "{}").unwrap();
        {
            let conn = db.0.lock().unwrap();
            for (id, kind, run) in [("review", "review", "run-mixed"), ("writer", "writer", "run-mixed"), ("other", "worker", "other-run")] {
                conn.execute("INSERT INTO agent_child_runs (id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind) VALUES (?1,?2,'session','.','fake','running',?3,?4)", params![id, run, Utc::now().to_rfc3339(), kind]).unwrap();
            }
        }
        assert!(empty_wait_message(&db, "run-mixed", None, 360).unwrap().contains("仍有 3 个目标后台任务在运行"));
        let ids = [shell.clone(), "writer".to_string(), "ghost".to_string(), "ghost".to_string(), "other".to_string()];
        let message = empty_wait_message(&db, "run-mixed", Some(&ids), 360).unwrap();
        assert!(message.contains("仍有 2 个目标后台任务在运行"), "{}", message);
        assert!(message.contains("未找到 2 个指定任务 ID"), "{}", message);
        db.0.lock().unwrap().execute("UPDATE agent_child_runs SET status='succeeded',result_json='{}' WHERE id='writer'", []).unwrap();
        let message = empty_wait_message(&db, "run-mixed", Some(&ids), 360).unwrap();
        assert!(message.contains("仍有 1 个目标后台任务在运行"));
        assert!(message.contains("有 1 个目标任务已到终态、结果尚未回收"));
        db.0.lock().unwrap().execute("UPDATE agent_child_runs SET applied_at='done' WHERE id='writer'", []).unwrap();
        let message = empty_wait_message(&db, "run-mixed", Some(&["writer".to_string()]), 360).unwrap();
        assert!(message.contains("均已到终态且结果已回收"));
        assert!(!message.contains("仍有"), "无关的 running 任务不能影响定向反馈");
        assert!(empty_wait_message(&db, "new-run", None, 180).unwrap().contains("没有已登记"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn empty_wait_feedback_does_not_report_completion_when_status_is_unavailable() {
        let (base, db) = setup_test_db();
        {
            let conn = db.0.lock().unwrap();
            conn.execute("INSERT INTO agent_child_runs (id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at) VALUES ('incomplete','run','session','.','fake','failed',?1)", params![Utc::now().to_rfc3339()]).unwrap();
        }
        let message = empty_wait_message(&db, "run", None, 180).unwrap();
        assert!(message.contains("尚无可回收结果"));
        assert!(!message.contains("均已到终态"));
        db.0.lock().unwrap().execute("DROP TABLE agent_background_jobs", []).unwrap();
        assert!(empty_wait_message(&db, "run", None, 180).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn long_wait_remains_interruptible() {
        let (base, db) = setup_test_db();
        begin_job(&db, "run-stop", "session", "shell", "archive check", "{}").unwrap();
        let (tx, mut rx) = tokio::sync::watch::channel(0u64);
        let waiting = wait_for_jobs(&db, "run-stop", None, 600, Some(&mut rx));
        let interrupt = async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            tx.send(1).unwrap();
        };
        let (result, _) = tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(waiting, interrupt) }).await.unwrap();
        assert!(result.unwrap_err().contains("中断"));
        assert!(has_running_jobs(&db, "run-stop"), "等待中断不能伪造任务成功");
        let _ = std::fs::remove_dir_all(base);
    }

}
