//! Finish can wait for the already registered stage panel without inventing a
//! model action. Only the existing receipt reducer can change review state.
use super::{AgentCheckpoint, SandwichContext};
use crate::agent::child_receipt::{reduce_child_receipt, ReceiptEnv};
use crate::agent::events::EngineEmit;
use serde_json::json;
use std::time::{Duration, Instant};

pub(crate) async fn collect(
    env: &ReceiptEnv<'_>,
    cp: &mut AgentCheckpoint,
    context: &mut SandwichContext,
    mut targets: Vec<String>,
) -> Result<(), String> {
    let mut interrupt = env.interrupt_rx.clone();
    let timeout = crate::agent::job_engine::wait_timeout_secs(180, 0);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    if let Some(app) = env.app {
        let _ = app.emit_agent_progress(
            env.session_id,
            json!({
                "type":"agent_waiting_jobs", "run_id":env.parent_run_id,
                "message":"交付前正在等待阶段审查，收到结果后自动复核原交付。",
                "job_ids":targets, "timeout_secs":timeout,
            }),
        );
    }
    let mut refund = false;
    while !targets.is_empty() && !interrupt.has_changed().unwrap_or(true) {
        let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
        if remaining == 0 {
            break;
        }
        let jobs = match crate::agent::job_engine::wait_for_jobs(
            env.db,
            env.parent_run_id,
            Some(&targets),
            remaining,
            Some(&mut interrupt),
        )
        .await
        {
            Ok(jobs) => jobs,
            Err(error) => {
                if let Some(app) = env.app {
                    let _ = app.emit_agent_log(
                        env.session_id,
                        format!("阶段审查自动等待结束，重新核对任务状态。{error}"),
                    );
                }
                break;
            }
        };
        if interrupt.has_changed().unwrap_or(true) {
            break;
        }
        let mut applied = Vec::new();
        for job in jobs {
            if job.job_type != "child_reviewer"
                || job.purpose.as_deref() != Some("stage_review")
                || !targets.contains(&job.job_id)
            {
                continue;
            }
            let receipt = job.to_delivery_receipt();
            let effects = reduce_child_receipt(env, cp, context, &receipt).await;
            refund |= effects.stage_refund_pending;
            if let Some(record) = effects.deliver(context, &receipt) {
                targets.retain(|id| id != &job.job_id);
                applied.push(record);
            }
            if let Some(app) = env.app {
                for notice in effects.ui_notices {
                    let _ = app.emit_agent_log(env.session_id, notice);
                }
            }
        }
        if applied.is_empty() {
            break;
        }
        if refund && cp.settle_stage_review_refund(env.db) {
            refund = false;
        }
        crate::agent::checkpoint::save_checkpoint_and_consume_jobs(
            env.db,
            cp,
            context,
            &applied,
            env.parent_run_id,
            &[],
        )?;
        super::settle_milestones(cp, env.db);
        if cp.stage_review_blockers_open > 0 || cp.pending_task_failure.is_some() {
            break;
        }
    }
    Ok(())
}
