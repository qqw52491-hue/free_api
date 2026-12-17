//! Changed paths can inform a decision, but only a model tool call starts a batch.
use super::*;
use crate::agent::{loop_runner::DispatchCtx, types::DispatchResult};
use std::collections::BTreeSet;

pub(super) fn unavailable(
    cp: &AgentCheckpoint,
    db: &DbState,
    routing: &ModelRoutingConfig,
) -> Option<&'static str> {
    let legacy_off = routing
        .stage_reviewer_override
        .as_deref()
        .is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "disabled" | "none"));
    if cp.stages.stage_review == Some(false)
        || (cp.stages.stage_review.is_none() && (legacy_off || !stage_review_enabled()))
    {
        return Some("本任务已关闭阶段审查。方案审查和终审按原设置执行。");
    }
    if cp.stage_review_in_flight(db) {
        return Some("上一批阶段审查尚未回收，可继续独立工作或用 wait_jobs 等待。");
    }
    if cp.stage_review_blockers_open > 0 {
        return Some("还有未解决的阶段审查阻塞，可用 resume_child 提交新证据复核原发现。");
    }
    if cp.stage_review_budget_used >= stage_review_budget_max() {
        return Some("本任务的阶段审查预算已用完，后续证据可交终审核对。");
    }
    None
}

struct Changes<'a> {
    paths: Vec<(&'a Path, usize)>,
    unlocated: usize,
    shell: u32,
    after_dispatch: bool,
}

impl<'a> Changes<'a> {
    fn since(cp: &AgentCheckpoint, context: &'a SandwichContext, end: usize, shell: u32) -> Self {
        let start = context
            .inherited_side_effects_count
            .max(cp.stage_review_baseline_side_effects as usize);
        let mut seen = BTreeSet::new();
        let mut paths = Vec::new();
        let mut unlocated = 0;
        for effect in context.side_effects.iter().take(end).skip(start).rev() {
            if effect.affected_paths.is_empty()
                && !effect.tool.contains('/')
                && !effect.tool.eq_ignore_ascii_case("mcp")
            {
                unlocated += 1;
            }
            for path in &effect.affected_paths {
                let path = Path::new(path);
                if seen.insert(path) {
                    paths.push((path, effect.step_id));
                }
            }
        }
        Self {
            paths,
            unlocated,
            shell: shell.saturating_sub(cp.stage_review_shell_baseline),
            after_dispatch: cp.stage_review_batch_id.is_some() || cp.stage_review_budget_used > 0,
        }
    }

    fn current(cp: &AgentCheckpoint, context: &'a SandwichContext) -> Self {
        Self::since(
            cp,
            context,
            context.side_effects.len(),
            cp.uncovered_shell_mutations,
        )
    }

    // The Git probe can cover the very same paths as the ledger.
    fn count(&self) -> usize {
        (self.paths.len() + self.unlocated).max(self.shell as usize)
    }

    fn summary(&self) -> String {
        let mut text = format!(
            "{}，台账涉及 {} 个不同路径",
            if self.after_dispatch {
                "上次阶段派审以来"
            } else {
                "本任务开始以来"
            },
            self.paths.len()
        );
        if self.unlocated != 0 {
            text.push_str(&format!("，另有 {} 条未定位路径的原生操作", self.unlocated));
        }
        if self.shell != 0 {
            text.push_str(&format!(
                "。Git 探针累计新增脏文件约 {} 个，可能与台账重叠",
                self.shell
            ));
        }
        if !self.paths.is_empty() {
            let recent = self
                .paths
                .iter()
                .take(8)
                .map(|(path, step)| {
                    let label = path.to_string_lossy();
                    let tail = label.char_indices().rev().nth(95).map_or(0, |(i, _)| i);
                    format!(
                        "step {step} {}{}",
                        if tail > 0 { "…" } else { "" },
                        json!(&label[tail..])
                    )
                })
                .collect::<Vec<_>>()
                .join("、");
            text.push_str(&format!("。近期路径节选 {recent}"));
        }
        text
    }
}

// Compare the two sides of this step, so reads, retries and an unchanged
// checkpoint don't repeat a reminder. No extra persisted counter or model call.
pub(crate) fn reminder(
    cp: &AgentCheckpoint,
    db: &DbState,
    context: &SandwichContext,
    instruction: &AgentInstruction,
    routing: &ModelRoutingConfig,
    before: (usize, u32),
) -> Option<String> {
    if instruction.prepare_finish.is_some()
        || crate::agent::dispatcher::is_finish_instruction(instruction)
        || instruction.fail_task.is_some()
        || instruction
            .get_tool()
            .eq_ignore_ascii_case("prepare_finish")
        || before == (context.side_effects.len(), cp.uncovered_shell_mutations)
        || cp.stages.stage_review == Some(false)
    {
        return None;
    }
    let enabled = cp.stages.stage_review == Some(true);
    if !enabled
        && (cp.stage_review_batch_id.is_some()
            || cp.stage_review_budget_used > 0
            || !cp
                .triage_verdict
                .as_ref()
                .is_some_and(|v| v.fallback.is_none() && v.needs_stage_review()))
    {
        return None;
    }
    let threshold = stage_review_max_files().max(1) as usize;
    let current = Changes::current(cp, context);
    if current.count() < threshold {
        return None;
    }
    let previous = Changes::since(cp, context, before.0, before.1).count();
    if previous / threshold >= current.count() / threshold
        || (!enabled && previous >= threshold)
        || unavailable(cp, db, routing).is_some()
    {
        return None;
    }
    Some(format!(
        "【变更提醒 · 本次未派审】{}。若现在复核能避免返工，可单独调用 request_stage_review 并在 params.question 指明关注点。也可直接继续或交付，无需回复提醒。",
        current.summary()
    ))
}

pub(in crate::agent) async fn request(
    ctx: &mut DispatchCtx<'_>,
    inst: &AgentInstruction,
) -> Result<DispatchResult, String> {
    let failed = |reason: &str| DispatchResult {
        success: false,
        route: "stage_review:not_started".into(),
        stdout: String::new(),
        stderr: format!("未新派阶段审查。{reason}"),
        view: None,
    };
    let ids = match Box::pin(super::dispatch(
        Some(ctx.app),
        ctx.state.inner(),
        ctx.parent_run_id,
        ctx.final_session_id,
        ctx.workspace_dir,
        ctx.checkpoint,
        ctx.context,
        ctx.model_routing,
        ctx.step_id,
        inst,
        ctx.interrupt_rx.clone(),
    ))
    .await
    {
        Ok(ids) => ids,
        Err(err) => return Ok(failed(&err)),
    };
    ctx.checkpoint.refresh_context(ctx.context);
    crate::agent::checkpoint::save_checkpoint(ctx.state.inner(), ctx.checkpoint)?;
    Ok(DispatchResult {
        success: true,
        route: "stage_review:dispatched".into(),
        stderr: String::new(),
        view: None,
        stdout: json!({"batch_id":ctx.checkpoint.stage_review_batch_id,"child_run_ids":ids,
            "message":"阶段审查已派发，尚无结论。可继续独立工作，或用 wait_jobs 等待本批结果。"})
        .to_string(),
    })
}

pub(super) fn summary(cp: &AgentCheckpoint, context: &SandwichContext) -> String {
    Changes::current(cp, context).summary()
}
