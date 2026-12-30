use super::*;
use crate::agent::types::{ChildErrorKind, TokenUsage};
use crate::commands::projects::read_project_resource_excerpts_for_session;
use crate::db::DbState;
use crate::llm::{self, ModelConfig};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;
use uuid::Uuid;


pub fn poll_completed_child_runs_filtered(
    db: &DbState,
    parent_run_id: &str,
    targets: Option<&[String]>,
) -> Result<Vec<ChildReviewResult>, String> {
    poll_child_results_with_purpose(db, parent_run_id, targets)
        .map(|rows| rows.into_iter().map(|(result, _)| result).collect())
}

fn poll_child_results_with_purpose(
    db: &DbState,
    parent_run_id: &str,
    targets: Option<&[String]>,
) -> Result<Vec<(ChildReviewResult, Option<String>)>, String> {
    // 每次收割前先巡检僵尸 running 行（panic/悬挂兜底，见 reap_stale_child_runs）
    reap_stale_child_runs(db, parent_run_id);
    let conn = db.0.lock().map_err(|error| error.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT id, result_json, kind, COALESCE(task_id, id), COALESCE(attempt_id, 1), purpose FROM agent_child_runs
             WHERE parent_run_id = ?1 AND kind != 'task' AND COALESCE(purpose,'') != 'final_review'
               AND status IN ('succeeded', 'failed', 'cancelled', 'timed_out', 'interrupted', 'invalid_output')
               AND result_json IS NOT NULL
               AND (applied_at IS NULL OR applied_at = '')",
        )
        .map_err(|error| error.to_string())?;
    let rows = stmt
        .query_map(params![parent_run_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .filter_map(|row| match row {
            Ok(row) => Some(row),
            Err(error) => {
                eprintln!("[child-reviewer] 父任务 {parent_run_id} 的回执行无法读取，保留待回收：{error}");
                None
            }
        })
        .collect::<Vec<_>>();
    let mut results = Vec::new();
    let now = chrono::Utc::now().to_rfc3339();
    for (id, json_str, kind, task_id, attempt_id, purpose) in rows {
        // 定向模式：非目标 ID 的结果不消费，保留给后续 wait_jobs 或信箱轮询
        if let Some(targets) = targets {
            if !targets.iter().any(|t| t == &id) {
                continue;
            }
        }
        match serde_json::from_str::<ChildReviewResult>(&json_str) {
            Ok(mut result) => {
                result.child_run_id.clone_from(&id);
                result.raw_result_json = Some(json_str);
                result.kind = Some(kind);
                result.task_id = Some(task_id);
                result.attempt_id = Some(attempt_id.max(1) as u32);
                results.push((result, purpose));
                // consumed_at = 已投递（信息位）；applied_at 由消费方在
                // checkpoint 落账的同一事务里写——投递与落账解耦是崩溃重放的根基。
                let _ = conn.execute(
                    "UPDATE agent_child_runs SET consumed_at = ?1 WHERE id = ?2",
                    params![now, id],
                );
            }
            Err(error) => {
                // 损坏的结果行无任何效果可落账，直接双标记退出信箱与重投集，
                // 同时保留 result_json 供排查。
                eprintln!("[child-reviewer] 结果 JSON 解析失败，跳过损坏行 {}: {}", id, error);
                let _ = conn.execute(
                    "UPDATE agent_child_runs SET consumed_at = ?1, applied_at = ?1 WHERE id = ?2",
                    params![now, id],
                );
            }
        }
    }
    Ok(results)
}

/// 轮询已完成的子审查任务，返回尚未被消费的结果（消费全部终态，供主循环自动注入）。
pub fn poll_completed_child_runs(
    db: &DbState,
    parent_run_id: &str,
) -> Result<Vec<ChildReviewResult>, String> {
    poll_completed_child_runs_filtered(db, parent_run_id, None)
}

/// 轮询已完成的子任务，返回通用交付回执列表 (DeliveryReceipt)。
pub fn poll_completed_delivery_receipts(
    db: &DbState,
    parent_run_id: &str,
    targets: Option<&[String]>,
) -> Result<Vec<crate::agent::protocol::DeliveryReceipt>, String> {
    let mut receipts = Vec::new();
    for run in crate::agent::job_engine::task_runs(db, parent_run_id)? {
        receipts.extend(poll_delivery_receipts_one(db, &run, targets)?);
    }
    Ok(receipts)
}

fn poll_delivery_receipts_one(db: &DbState, parent_run_id: &str, targets: Option<&[String]>) -> Result<Vec<crate::agent::protocol::DeliveryReceipt>, String> {
    let raw = poll_child_results_with_purpose(db, parent_run_id, targets)?;
    let mut receipts: Vec<crate::agent::protocol::DeliveryReceipt> = raw.into_iter().map(|(result, purpose)| {
        let mut receipt = crate::agent::protocol::DeliveryReceipt::from(result);
        receipt.purpose = purpose;
        receipt
    }).collect();
    let conn=db.0.lock().map_err(|e|e.to_string())?;
    let mut stmt=conn.prepare("SELECT id,COALESCE(task_id,id),attempt_id,status,duration_ms,result_json FROM agent_child_runs WHERE parent_run_id=?1 AND kind='task' AND status!='running' AND result_json IS NOT NULL AND (applied_at IS NULL OR applied_at='') ORDER BY started_at").map_err(|e|e.to_string())?;
    let rows=stmt.query_map([parent_run_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,u32>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<u64>>(4)?,r.get::<_,String>(5)?))).map_err(|e|e.to_string())?;
    for row in rows {let(id,task,attempt,status,duration,raw)=row.map_err(|e|e.to_string())?;if targets.is_some_and(|ids|!ids.contains(&id)){continue}
        receipts.push(crate::agent::protocol::DeliveryReceipt{child_run_id:id,task_id:task,attempt_id:attempt,kind:"task".into(),purpose:None,status,duration_ms:duration.unwrap_or(0),completion_tokens:0,prompt_tokens:0,error_kind:None,payload:serde_json::from_str(&raw).ok(),raw_text:Some(raw)});
    }
    Ok(receipts)
}


/// 检查当前 parent_run 是否仍有正在执行中的子审查任务
/// 运行期僵尸巡检：running 行超过对应 kind 预算的宽限上限后收敛为 timed_out，
/// 并写入可消费的 result_json。兜底「子任务 panic / spawn 任务悬挂导致行永远
/// 停在 running → 交叉审查门禁被一具僵尸锁死到重启」的死锁路径。
/// 宽限上限 = 各 kind 自身预算的数倍，正常慢任务不会误伤。
pub fn reap_stale_child_runs(db: &DbState, parent_run_id: &str) -> usize {
    let Ok(conn) = db.0.lock() else { return 0; };
    let rows: Vec<(String, Option<String>, String, Option<String>, i64)> = {
        let mut stmt = match conn.prepare(
            "SELECT c.id, c.kind, c.started_at, s.updated_at, COALESCE(m.request_timeout_secs, 0) FROM agent_child_runs c \
             LEFT JOIN models m ON m.id = c.model_id \
             LEFT JOIN agent_stage_marks s ON s.session_id = 'child:' || c.id \
             WHERE c.parent_run_id = ?1 AND c.status IN ('queued','running')",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return 0,
        };
        stmt.query_map(params![parent_run_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?, row.get::<_, i64>(4)?))
        })
        .map(|mapped| mapped.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    };
    let now = chrono::Utc::now();
    // reviewer 宽限可通过 channel-config.json 的 reviewer_reap_grace_secs 调整
    // （异构大家族模型在长上下文上推理超 10 分钟并不罕见，默认 600s 偏紧时可调高）
    // 配置不变式：reap 宽限必须严格大于 reviewer 单次超时，否则会出现
    // "超时被 reap 成 timed_out 但子进程还在跑、迟到结果被状态守卫丢弃"的边角。
    let reviewer_budget_secs: i64 = {
        let configured = crate::agent::channel::channel_config_shared()
            .read()
            .ok()
            .and_then(|cfg| cfg.reviewer_reap_grace_secs)
            .map(|v| v.min(3600) as i64)
            .unwrap_or(600);
        configured.max(max_child_timeout_secs() as i64 + 30)
    };
    let mut reaped = 0usize;
    for (child_run_id, kind, started_at, last_activity_at, model_timeout) in rows {
        // 通用任务由完整主循环的看门狗与取消路径管理，不套短审查预算。
        if kind.as_deref() == Some("task") { continue; }
        let budget_secs: i64 = match kind.as_deref() {
            Some("writer") => 1200,
            Some("worker") => 900,
            _ => reviewer_budget_secs,
        }.max(model_timeout.saturating_add(30));
        let started = chrono::DateTime::parse_from_rfc3339(&started_at)
            .map(|t| t.with_timezone(&chrono::Utc)).unwrap_or(now);
        let age_secs = (now - started).num_seconds();
        // 审查者根据最近一次真实请求/输出活动回收；旧行缺标记时仍回退起点。
        // writer/worker 的原有总时长回收语义保持不变。
        let last_activity = last_activity_at.as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|t| t.with_timezone(&chrono::Utc))
            .filter(|t| *t >= started && *t <= now)
            .unwrap_or(started);
        let quiet_secs = if matches!(kind.as_deref(), Some("writer" | "worker")) {
            age_secs
        } else {
            (now - last_activity).num_seconds()
        };
        if quiet_secs <= budget_secs {
            continue;
        }
        let _ = conn.execute(
            "UPDATE agent_child_runs SET status='timed_out', finished_at=?2, error_kind='reaped_stale', result_json=?3 WHERE id=?1 AND status IN ('queued','running')",
            params![
                child_run_id,
                now.to_rfc3339(),
                child_error_result_json(&child_run_id, "timed_out", &ChildErrorKind::ReapedStale, age_secs.max(0) as u64 * 1000, 0, 0, None)
            ],
        );
        // 清理日志：reap 只做标记不撕关联——迟到结果仍允许落库（见 finish 守卫），
        // 复盘时能看到"该行曾被收割"与"真实迟到结论"两段完整事实。
        println!(
            "[reap] child_run={} kind={:?} age={}s quiet={}s → timed_out(reaped_stale)，行保留待迟到结果落库",
            child_run_id, kind, age_secs, quiet_secs
        );
        reaped += 1;
    }
    drop(conn);
    if reaped > 0 {
        crate::agent::agent_mailbox::coordination::kick(db);
        crate::agent::job_engine::notify_job_state_changed();
    }
    reaped
}

#[cfg(test)]
mod activity_reap_tests {
    use super::*;

    #[test]
    fn active_review_is_not_reaped_by_total_age_but_stale_or_legacy_runs_still_are() {
        let root = std::env::temp_dir().join(format!("review-activity-reap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = DbState(std::sync::Arc::new(std::sync::Mutex::new(crate::db::init_db(&root.join("test.db")).unwrap())));
        let now = chrono::Utc::now();
        let old = (now - chrono::Duration::hours(2)).to_rfc3339();
        {
            let conn = db.0.lock().unwrap();
            conn.execute("INSERT INTO platforms(id,name,base_url,api_key,created_at) VALUES('p','mock','http://localhost','','now')", []).unwrap();
            conn.execute("INSERT INTO models(id,platform_id,name,display_name,created_at,request_timeout_secs)
                VALUES('custom','p','long','long','now',7200)", []).unwrap();
            conn.execute("INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,kind,started_at)
                VALUES('long-review','reap-parent','test-session','/tmp','custom','running','review',?1)", [&old]).unwrap();
            for (id, kind, stamp) in [
                ("active-review", "review", Some(now.to_rfc3339())),
                ("stale-review", "review", Some(old.clone())),
                ("legacy-review", "review", None),
                ("future-stamp", "review", Some((now + chrono::Duration::hours(1)).to_rfc3339())),
                ("old-worker", "worker", Some(now.to_rfc3339())),
            ] {
                conn.execute("INSERT INTO agent_child_runs (id,parent_run_id,parent_session_id,workspace_root,model_id,status,kind,started_at)
                    VALUES (?1,'reap-parent','test-session','/tmp','mock','running',?2,?3)", params![id, kind, old]).unwrap();
                if let Some(stamp) = stamp {
                    conn.execute("INSERT INTO agent_stage_marks(session_id,stage,updated_at) VALUES (?1,'child_task:stream_output',?2)",
                        params![format!("child:{id}"), stamp]).unwrap();
                }
            }
        }
        assert_eq!(reap_stale_child_runs(&db, "reap-parent"), 4);
        let conn = db.0.lock().unwrap();
        let long: String = conn.query_row("SELECT status FROM agent_child_runs WHERE id='long-review'", [], |r| r.get(0)).unwrap();
        assert_eq!(long,"running");
        let status: String = conn.query_row("SELECT status FROM agent_child_runs WHERE id='active-review'", [], |r| r.get(0)).unwrap();
        assert_eq!(status, "running");
        drop(conn);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}

pub fn has_running_child_runs(db: &DbState, parent_run_id: &str) -> bool {
    let Ok(conn) = db.0.lock() else { return false; };
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM agent_child_runs WHERE parent_run_id = ?1 AND status IN ('queued','running')",
            params![parent_run_id],
            |row| row.get(0),
        )
        .unwrap_or(0);
    count > 0
}

/// Only an actual plan review can occupy plan admission. Include legacy
/// unlabelled review rows; ordinary workers and stage reviews are independent.
pub(crate) fn has_running_plan_children(db: &DbState, parent_run_id: &str) -> bool {
    let Ok(conn) = db.0.lock() else { return false; };
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_child_runs
            WHERE parent_run_id=?1 AND status IN ('queued','running')
              AND COALESCE(kind,'') IN ('','review','reviewer','child_reviewer')
              AND COALESCE(purpose,'') IN ('','review','plan_review'))",
        [parent_run_id], |row| row.get(0),
    ).unwrap_or(false)
}

/// 检查当前 parent_run 是否存在「已到终态但尚未被回收」的审查结论（wait_jobs 可直接收取）。
///
/// 与 `has_running_child_runs` 互补：前者代表结论还在路上，后者代表结论已产出但还没进入主 Agent 上下文。
/// 门禁据此区分「应当挂起等待」与「应当重新派发」，避免模型对着空信箱反复 wait_jobs。
pub fn has_pending_review_results(db: &DbState, parent_run_id: &str) -> bool {
    let Ok(conn) = db.0.lock() else { return false; };
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM agent_child_runs
             WHERE parent_run_id = ?1
               AND status IN ('succeeded', 'failed', 'cancelled', 'timed_out', 'interrupted', 'invalid_output')
               AND result_json IS NOT NULL
               AND (applied_at IS NULL OR applied_at = '')
               AND COALESCE(kind,'') IN ('','review','reviewer','child_reviewer')
               AND COALESCE(purpose,'') IN ('','review','plan_review')",
            params![parent_run_id],
            |row| row.get(0),
        )
        .unwrap_or(0);
    count > 0
}

/// 将指定 parent_run 下所有仍处于 running 状态的子审查任务标记为 cancelled
pub fn cancel_running_child_runs(db: &DbState, parent_run_id: &str) -> Result<usize, String> {
    let conn = db.0.lock().map_err(|error| error.to_string())?;
    let now = chrono::Utc::now().to_rfc3339();
    let rows_updated = conn
        .execute(
            "UPDATE agent_child_runs
             SET status = 'cancelled', finished_at = ?2, error_kind = 'cancelled'
             WHERE parent_run_id = ?1 AND status IN ('queued','running')",
            params![parent_run_id, now],
        )
        .map_err(|error| error.to_string())?;
    if rows_updated > 0 {
        // 与 cancel_all_running_jobs 对齐：状态收敛必须广播，否则挂在
        // wait_for_jobs 里的协程只能靠 180s 超时兜底才能醒来。
        crate::agent::job_engine::notify_job_state_changed();
    }
    Ok(rows_updated)
}

/// 会话重新启动时，将历史异常未退出的 running 子审查任务收敛为 interrupted。
/// 与 job_engine::recover_orphaned_jobs_on_session_start 配对：进程崩溃后
/// spawn 出去的 tokio 任务已不存在，若不收敛，这些行将永远停留在 running。
pub fn recover_orphaned_child_runs_on_session_start(
    db: &DbState,
    parent_session_id: &str,
) -> Result<usize, String> {
    let stale_ids: Vec<(String, Option<String>)> = {
        let conn = db.0.lock().map_err(|error| error.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, kind FROM agent_child_runs
                 WHERE parent_session_id = ?1 AND status IN ('queued','running')",
            )
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map(params![parent_session_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        rows
    };
    let now = chrono::Utc::now().to_rfc3339();
    let mut recovered = 0;
    for (child_run_id, kind) in &stale_ids {
        if crate::agent::child_task::runtime::attached(child_run_id) {
            continue;
        }
        if kind.as_deref() == Some("task")
            && crate::agent::child_task::recover_finished(db, parent_session_id, "", child_run_id)?.is_some()
        {
            recovered += 1;
            continue;
        }
        if kind.as_deref() == Some("review") {
            if super::main_executor::load(db, child_run_id)?.is_some() {
                let terminal = {
                    let conn = db.0.lock().map_err(|error| error.to_string())?;
                    conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_run_traces WHERE id=?1 AND session_id=?2 AND status IN ('succeeded','failed','cancelled','interrupted'))",
                        params![child_run_id, format!("task-{child_run_id}")],
                        |row| row.get::<_, bool>(0),
                    ).map_err(|error| error.to_string())?
                };
                if terminal {
                    let parent_run = {
                        let conn = db.0.lock().map_err(|error| error.to_string())?;
                        conn.query_row("SELECT parent_run_id FROM agent_child_runs WHERE id=?1 AND parent_session_id=?2",
                            params![child_run_id, parent_session_id], |row| row.get::<_, String>(0))
                            .map_err(|error| error.to_string())?
                    };
                    let binding = crate::agent::child_task::TaskBinding {
                        parent_session: parent_session_id.to_owned(), parent_run,
                        child_session: format!("task-{child_run_id}"), child_run: child_run_id.clone(),
                    };
                    super::main_executor::settle(db, &binding, &Ok(()), 0)?;
                    recovered += 1;
                    continue;
                }
            }
        }
        let mut conn = db.0.lock().map_err(|error| error.to_string())?;
        let tx = conn.transaction().map_err(|error| error.to_string())?;
        let changed = tx.execute(
            "UPDATE agent_child_runs
             SET status = 'interrupted', finished_at = ?2, error_kind = 'interrupted',
                 result_json = ?3
             WHERE id = ?1 AND status IN ('queued','running')",
            params![
                child_run_id,
                now,
                child_error_result_json(child_run_id, "interrupted", &ChildErrorKind::Interrupted, 0, 0, 0, None)
            ],
        ).map_err(|error| error.to_string())?;
        if changed > 0 {
            tx.execute(
                "UPDATE agent_messages SET claimed_run_id=NULL WHERE claimed_run_id=?1 AND delivered_at IS NULL AND EXISTS (SELECT 1 FROM agent_child_runs WHERE id=?1 AND purpose='readonly_inbox' AND status='interrupted')",
                [child_run_id],
            ).map_err(|error| error.to_string())?;
        }
        tx.commit().map_err(|error| error.to_string())?;
        recovered += changed;
    }
    if recovered > 0 {
        crate::agent::job_engine::notify_job_state_changed();
    }
    // A previous root may have left unclaimed mail even if no child row needed
    // recovery in this invocation.
    crate::agent::agent_mailbox::coordination::kick(db);
    Ok(recovered)
}

/// 子任务结果的模型可见投影：强类型字段全量保留，raw_result_json 里的
/// custom_schema 扩展字段（角色特化产物，如 cve_refs/risk_level）也合并进来——
/// 投影要收窄的是体积，不是语义；强类型外字段丢失会让角色卡契约形同虚设。
pub fn result_as_dispatch_output(result: ChildReviewResult) -> String {
    let mut view = json!({
        "child_run_id": result.child_run_id,
        "kind": result.kind,
        "status": result.status,
        "findings": result.findings,
        "confidence": result.confidence,
        "evidence_refs": result.evidence_refs,
        "missing_evidence": result.missing_evidence,
        "duration_ms": result.duration_ms,
        "completion_tokens": result.completion_tokens,
        "prompt_tokens": result.prompt_tokens,
        "error_kind": result.error_kind,
        "routing": result.routing,
        "withdrawn_findings": result.withdrawn_findings,
        "objection_verdicts": result.objection_verdicts,
        "scorecard": result.scorecard,
    });
    if let (Some(raw), Some(view_map)) = (
        result.raw_result_json.as_deref(),
        view.as_object_mut(),
    ) {
        if let Ok(serde_json::Value::Object(raw_map)) = serde_json::from_str::<Value>(raw) {
            for (k, v) in raw_map {
                view_map.entry(k).or_insert(v);
            }
        }
    }
    view.to_string()
}

pub fn child_result_token_usage(result: &ChildReviewResult) -> TokenUsage {
    TokenUsage {
        prompt_tokens: result.prompt_tokens,
        completion_tokens: result.completion_tokens,
        total_tokens: result.prompt_tokens + result.completion_tokens,
        ..TokenUsage::default()
    }
}

