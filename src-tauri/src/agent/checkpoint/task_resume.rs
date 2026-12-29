//! 同一任务的显式续跑：业务契约保留，失效的运行等待状态清理。
use super::*;

impl AgentCheckpoint {
    /// A newly imported user requirement supersedes a delivery that has only been prepared.
    pub(crate) fn invalidate_delivery_after_supplement(&mut self, context: &SandwichContext) -> bool {
        self.pending_finalization = None;
        self.clear_final_review_finish_draft();
        let prepared_delivery = self.phase == AgentPhase::RunTool && self.pending.is_none()
            && self.prepared_instruction.as_ref().is_some_and(|instruction| {
                instruction.prepare_finish.is_some() || crate::agent::dispatcher::is_finish_instruction(instruction)
            });
        if prepared_delivery {
            self.begin_planning(self.step_id, context);
        }
        prepared_delivery
    }

    /// Restart may cancel the old run without advancing its checkpoint to Failed.
    /// Retire a saved wait only when every member belongs to an earlier run in
    /// this session and ended without leaving a receipt.
    pub(crate) fn retire_interrupted_plan_wait(
        &mut self,
        db: &DbState,
        current_run: &str,
        context: &mut SandwichContext,
    ) -> Result<bool, String> {
        let Some(batch) = self.plan_review_batch_id.as_ref() else { return Ok(false); };
        if self.plan_phase.is_approved()
            || (self.plan_mode == PlanExecutionMode::Auto
                && !crate::agent::plan_gate::submitted_review_active(self)
                && !crate::agent::plan_gate::plan_discussion_required(self))
        {
            return Ok(false);
        }
        let members = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            let mut statement = conn.prepare(
                "SELECT id, parent_session_id=?2 AND parent_run_id<>?3
                       AND kind IN ('review','reviewer','child_reviewer')
                       AND status IN ('interrupted', 'cancelled')
                       AND result_json IS NULL AND consumed_at IS NULL AND applied_at IS NULL
                 FROM agent_child_runs WHERE batch_id=?1",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(rusqlite::params![batch, self.run_id, current_run], |row|
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            ).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?
        };
        if members.is_empty() || members.len() < self.plan_review_expected_count as usize
            || members.iter().any(|(_, interrupted)| !interrupted)
        {
            return Ok(false);
        }

        self.reset_plan_review_wait();
        self.plan_reviewer_consumed = false;
        self.auto_plan_approval_pending = false;
        self.pending_finalization = None;
        context.add_host_feedback("【方案审查续跑】上一轮方案审查已中断，未留下可回收结论。旧任务 ID 无法由本轮等待。原方案和审查要求仍有效，请沿用原证据重新 submit_plan；如有已裁决的升级要求，按原要求重新派发审查。");

        let stale_wait = self.prepared_instruction.as_ref().is_some_and(|instruction| {
            if !matches!(instruction.get_tool().as_str(), "wait_jobs" | "wait_for_jobs") {
                return false;
            }
            let params = instruction.get_params();
            params.get("job_ids").and_then(serde_json::Value::as_array).is_some_and(|ids| {
                !ids.is_empty() && ids.iter().all(|id|
                    id.as_str().is_some_and(|id| members.iter().any(|(member, _)| member == id))
                )
            })
        });
        if self.phase == AgentPhase::RunTool && self.pending.is_none() && stale_wait {
            self.begin_planning(self.step_id, context);
        } else {
            self.refresh_context(context);
        }
        Ok(true)
    }

    fn reset_plan_review_wait(&mut self) {
        if self.plan_review_batch_id.is_some() {
            self.plan_review_dispatch_failures.clear();
        }
        self.plan_review_batch_id = None;
        self.plan_review_expected_count = 0;
        self.plan_reviewer_retry_count = 0;
        self.plan_reviewer_failover_count = 0;
        self.plan_reviewer_last_dispatch = None;
        self.plan_review_batch = PlanReviewBatchState::default();
    }

    /// 被取消且尚未消费的阶段批次没有有效结论，不应继续占预算或把派发当覆盖。
    /// 只读台账；真实成功结论/问题不退款，不改变历史任务归属。
    pub(crate) fn retire_stopped_stage_wait(&mut self, db: &DbState) -> Result<(), String> {
        let Some(batch) = self.stage_review_batch_id.as_ref() else {
            return Ok(());
        };
        let (pending, delivered): (i64, i64) = db.0.lock().map_err(|e| e.to_string())?
            .query_row(
                "SELECT COALESCE(SUM(CASE WHEN consumed_at IS NULL THEN 1 ELSE 0 END),0),
                        COALESCE(SUM(CASE WHEN status='succeeded' AND consumed_at IS NOT NULL THEN 1 ELSE 0 END),0)
                 FROM agent_child_runs WHERE batch_id=?1 AND COALESCE(purpose,'') != 'rebuttal'",
                rusqlite::params![batch], |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(|e| e.to_string())?;
        if pending > 0 && delivered == 0 && self.stage_batch_without_delivery() {
            self.stage_review_budget_used = self.stage_review_budget_used.saturating_sub(1);
            self.stage_review_baseline_side_effects = self.data.inherited_side_effects_count as u32;
            self.stage_review_shell_baseline = 0;
        }
        Ok(())
    }

    /// 所有同任务入口共用恢复路径；用户补充不是新的任务题面。
    pub(crate) fn restore_task_for_entry(&mut self, context: &mut SandwichContext, reply: &str) {
        let chat_tail = std::mem::take(&mut context.turns_history);
        let cursor = context.conversation_cursor.take();
        self.restore_context(context);
        // 与入口的 pending_live_goals 逐项对应，恢复前的历史长度以实际恢复结果为准。
        let start = context.turns_history.len();
        context.goal_history_slots.extend(chat_tail.iter().enumerate()
            .filter(|(_, m)| m.role == "user" && m.content.is_string())
            .map(|(i, _)| start + i));
        context.turns_history.extend(chat_tail);
        if cursor.is_some() {
            context.conversation_cursor = cursor;
            context.acknowledged_chat_ids.clear();
        }
        if self.phase == AgentPhase::Failed {
            self.resume_failed_task(context, reply);
        } else {
            if !reply.trim().is_empty() && reply != context.current_goal {
                context.add_host_feedback(&format!("【人类回复】{}", reply));
            }
            if self.phase == AgentPhase::WaitUser && self.pending.is_none()
                && !self.waiting_for_gate_intervention()
                && !self.auto_plan_approval_pending
                && !self.is_waiting_for_manual_final_review()
                && self.stage_arbitration.is_none() {
                self.begin_planning(self.step_id, context);
            }
        }
    }

    pub(crate) fn apply_entry_execution_mode(
        &mut self,
        resuming: bool,
        mode: Option<&str>,
        auto_pilot: bool,
    ) {
        // An explicit request cannot alter the policy of an existing task.
        if !resuming {
            self.set_execution_mode(PlanExecutionMode::from_str_or_auto_pilot(mode, auto_pilot));
        }
    }

    /// Freeze review routing for a new task; restore it on resume. Legacy
    /// checkpoints do not contain this snapshot, so adopt the current values once.
    pub(crate) fn bind_task_review_routing(
        &mut self, resuming: bool, routing: &mut crate::agent::router::ModelRoutingConfig,
    ) -> bool {
        let legacy = resuming && self.task_review_routing.is_none();
        if !resuming || legacy {
            self.task_review_routing = Some(TaskReviewRouting {
                stage_reviewer_override: routing.stage_reviewer_override.clone(),
                stage_review_committee: routing.stage_review_committee,
            });
        }
        if let Some(snapshot) = &self.task_review_routing {
            routing.stage_reviewer_override = snapshot.stage_reviewer_override.clone();
            routing.stage_review_committee = snapshot.stage_review_committee;
        }
        legacy
    }

    pub(crate) fn resume_failed_task(&mut self, context: &mut SandwichContext, reply: &str) {
        let stopped_reason = self.last_error.clone().unwrap_or_default();
        // 失败/取消不是审查通过；已落账的真实结论、blocking 和人工裁决一律保留。
        if !self.plan_phase.is_approved() {
            // 无人启动的失败事实可在续跑后继续交人工仲裁；旧在途批次则须重新派发。
            self.reset_plan_review_wait();
        }
        // 阶段批次的旧后台任务不会被新 run 轮询，不能继续假装在途。
        // 已审出的问题及其来源仍有效，可继续对质；仅清等待句柄。
        self.stage_review_batch_id = None;
        self.stage_review_run_id = None;
        self.stage_review_run_ids.clear();
        self.stage_review_rebuttal_run_id = None;
        // 失败续跑会清理旧的在途审查；不能把它当成本次已收齐并自动批准。
        self.auto_plan_approval_pending = false;
        self.retry_count = 0;
        self.recent_gate_block_step = None;
        self.reset_gate_rejections();
        self.gate_human_escape_directed = false;
        // 终态预检需重新确认运行期条件；不是免审收据。
        self.pending_finalization = None;
        self.pending_task_failure = None;
        self.retain_delivered_stage_dispatches();
        self.prepared_instruction = None;
        self.pending_manual_final_review = None;
        self.pending_final_review_takeover = None;
        self.last_error = None;
        // 尚无确定结果的副作用只恢复人工核实入口，绝不自动重放。
        self.phase = if self.pending.is_some() {
            AgentPhase::WaitUser
        } else {
            AgentPhase::CallLlm
        };

        context.add_host_feedback(&format!(
            "【同一任务续跑】已恢复原目标、方案、契约和审查要求。上次停止原因：{}\n本次用户说明：{}\n旧运行的后台等待句柄不再沿用；失败/取消不算审查通过。",
            stopped_reason, reply,
        ));
        if self.manual_final_review_at.is_some() {
            context.add_host_feedback("【用户已接管终审】续跑本任务时由用户最终验收。请保留已有审查发现和实际验证状态，核对剩余事项后正常提交 finish，并披露尚未核验的内容。");
            for (id, issue) in self.open_manual_final_review_findings() {
                context.add_host_feedback(&format!("终审问题 FR-{id} 尚未关闭：[{}] {}。原修复要求：{}。完成修复后用 ask_human(kind: manual_final_review_finding, finding_id: {id}, evidence: 修复和证据说明) 请求人工确认。", issue.file, issue.issue, issue.requirement));
            }
        }
        if self.stages.stage_review == Some(false) {
            context.add_host_feedback("本任务已关闭后续阶段审查。已有阶段审查发现仍保留；方案审查、终审及验证各按本任务设置执行。");
        }
        if self.plan_mode == PlanExecutionMode::Auto && self.submitted_plan.is_some()
            && !crate::agent::plan_gate::submitted_review_active(self)
            && !crate::agent::plan_gate::plan_discussion_required(self)
        {
            context.add_host_feedback(&format!("【已登记方案】{}。登记本身不要求送审，按当前配置继续。",
                serde_json::to_string(&self.submitted_plan).unwrap_or_default()));
        } else if !self.plan_phase.is_approved() {
            if let Some(plan) = &self.submitted_plan {
                context.add_host_feedback(&format!(
                    "【已保存的待审方案】此前尚未获得放行，不能等待已取消的旧审查。可沿用现有证据与以下方案重新提交审查；真实驳回意见仍在任务状态中。\n{}",
                    serde_json::to_string(plan).unwrap_or_default(),
                ));
            }
        }
        self.refresh_context(context);
    }
}
