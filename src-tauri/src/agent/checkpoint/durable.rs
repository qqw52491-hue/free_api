//! DurableAgentContext 与提示词差分/合并辅助。

use super::*;
use crate::agent::context::SandwichContext;
use crate::agent::control::HumanControl;
use crate::agent::types::{AgentInstruction, DispatchResult};
use crate::db::DbState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tauri::AppHandle;

/// 只保存继续任务所需的事实；system prompt、连接、工具详情和大对象都在恢复时重建。
#[derive(Debug, Clone, Serialize, Deserialize)]

pub struct DurableAgentContext {
    #[serde(default)]
    pub last_execution_model: Option<String>,
    #[serde(default)]
    pub last_execution_model_name: Option<String>,
    #[serde(default)]
    pub(crate) last_request_usage: Option<crate::agent::types::RequestUsageSnapshot>,
    pub user_goal: String,
    /// 当前轮次任务目标（与 M1 锚点 user_goal 分离；旧 checkpoint 缺字段时
    /// 恢复回退 user_goal，二者在单轮语义下本就一致）。
    #[serde(default)]
    pub current_goal: String,
    #[serde(default = "crate::agent::context::types::new_history_task_id")]
    pub history_task_id: String,
    #[serde(default)]
    pub plan_state: crate::agent::context::types::PlanState,
    pub memories: std::collections::BTreeMap<String, String>,
    /// 同一任务下一次决策需要的事实卡。新任务只继承事实本身。
    #[serde(default)]
    pub(crate) carry_memories: bool,
    /// 任务数据区目录，数据行仍由 agent_task_records 独立实时持久化。
    #[serde(default)]
    pub task_resources: Vec<TaskResourceRef>,
    pub todo_list: Vec<TodoItem>,
    #[serde(default)]
    pub review_contract: Option<ReviewContract>,
    /// 最近一批真实写入的验证状态；旧 checkpoint 缺字段时默认 None。
    #[serde(default)]
    pub change_verification: Option<ChangeVerification>,
    pub turns_history: Vec<ChatMessage>,
    #[serde(default)]
    pub(crate) receipt_refs: crate::agent::context::receipt_refs::ReceiptRefs,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending_handoffs: Vec<crate::agent::context::handoffs::PendingHandoff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) goal_history_slots: Vec<usize>,
    #[serde(default)]
    pub(crate) image_observations:
        BTreeMap<String, crate::agent::attachment_vision::ImageObservation>,
    #[serde(default)]
    pub conversation_cursor: Option<crate::agent::conversation::ConversationCursor>,
    #[serde(default)]
    pub acknowledged_chat_ids: BTreeSet<String>,
    /// 避坑教训；嵌入字段以兼容旧 checkpoint JSON。
    #[serde(default)]
    pub failed_attempts: Vec<FailedAttempt>,
    #[serde(default)]
    pub side_effects: Vec<SideEffectRecord>,
    #[serde(default)]
    pub inherited_side_effects_count: usize,
    pub progress_summary: String,
    pub observation_summary: String,
    pub active_tool: Option<String>,
    #[serde(default)]
    pub epoch_system_prompt: Option<String>,
    #[serde(default)]
    pub last_reported_prompt_tokens: Option<usize>,
    #[serde(default)]
    pub last_reported_history_estimate_tokens: Option<usize>,
    /// 同一请求静态区与尾部的估算，校准时补入后续增长。
    #[serde(default)]
    pub last_reported_fixed_tokens: Option<usize>,
    #[serde(default)]
    pub last_persisted_summary: Option<String>,
    #[serde(default)]
    pub persisted_summary_revision: u64,
    /// 取证台账（展示投影）：崩溃/恢复后仍要知道「读过什么、句柄在哪」，
    /// 否则恢复后上下文已脱水、索引又丢，退化回重复读取。
    #[serde(default)]
    pub evidence_ledger: BTreeMap<String, crate::agent::context::types::EvidenceReceiptEntry>,
    /// 本 run 累计 LLM 用量（恢复后继续累计，不重置为零）。
    #[serde(default)]
    pub run_prompt_tokens: u64,
    #[serde(default)]
    pub run_completion_tokens: u64,
    #[serde(default)]
    pub needs_observation_refresh: bool,
    /// 会话可操作路径边界契约与尾部速记：崩溃恢复后必须原样带回——
    /// 它现在挂在 M1 静态前缀，丢了等于恢复会话丧失全部边界上下文。
    #[serde(default)]
    pub project_resource_manifest: Option<String>,
    #[serde(default)]
    pub path_scope_pointer: Option<String>,
}

impl DurableAgentContext {
    pub fn capture(context: &SandwichContext) -> Self {
        Self {
            user_goal: context.user_goal.clone(),
            current_goal: context.effective_goal().to_string(),
            history_task_id: context.history_task_id.clone(),
            last_execution_model: context.last_execution_model.clone(),
            last_execution_model_name: context.last_execution_model_name.clone(),
            last_request_usage: context.last_request_usage,
            plan_state: context.plan_state.clone(),
            memories: context.memories.clone(),
            carry_memories: context.carry_memories,
            task_resources: context.task_resources.clone(),
            todo_list: context.todo_list.clone(),
            review_contract: context.review_contract.clone(),
            change_verification: context.change_verification.clone(),
            turns_history: context.turns_history.clone(),
            receipt_refs: context.receipt_refs.clone(),
            pending_handoffs: context.pending_handoffs.clone(),
            goal_history_slots: context.goal_history_slots.clone(),
            image_observations: context.image_observations.clone(),
            conversation_cursor: context.conversation_cursor.clone(),
            acknowledged_chat_ids: context.acknowledged_chat_ids.clone(),
            failed_attempts: context.failed_attempts.clone(),
            side_effects: context.side_effects.clone(),
            inherited_side_effects_count: context.inherited_side_effects_count,
            progress_summary: context.progress_summary.clone(),
            observation_summary: truncate_chars(
                &context.current_observation,
                MAX_OBSERVATION_CHARS,
            ),
            active_tool: context.active_tool.clone(),
            epoch_system_prompt: context
                .epoch_system_prompt
                .clone()
                .or_else(|| Some(context.system_prompt.clone())),
            last_reported_prompt_tokens: context.last_reported_prompt_tokens,
            last_reported_history_estimate_tokens: context.last_reported_history_estimate_tokens,
            last_reported_fixed_tokens: context.last_reported_fixed_tokens,
            last_persisted_summary: context.last_persisted_summary.clone(),
            persisted_summary_revision: context.persisted_summary_revision,
            evidence_ledger: context.evidence_ledger.clone(),
            run_prompt_tokens: context.run_prompt_tokens,
            run_completion_tokens: context.run_completion_tokens,
            // 浏览器/DOM 可能已变化，恢复后不能相信旧观测。
            needs_observation_refresh: !context.current_observation.is_empty(),
            project_resource_manifest: context.project_resource_manifest.clone(),
            path_scope_pointer: context.path_scope_pointer.clone(),
        }
    }

    /// 续接和恢复共享同一前缀。当前组装结果只在下一次完整归档时生效，
    /// 避免每次重新进入会话都覆盖新版提示词，或重复追加相同的更新通知。
    fn restore_prompt_epoch(&self, context: &mut SandwichContext) {
        context.next_epoch_system_prompt = None;
        let Some(baseline) = self.epoch_system_prompt.as_ref().filter(|s| !s.trim().is_empty()) else {
            context.epoch_system_prompt = Some(context.system_prompt.clone());
            return;
        };
        context.epoch_system_prompt = Some(baseline.clone());
        const HEADER: &str = "【系统能力/规约更新事件】\n";
        let last = context.turns_history.iter().rev()
            .filter(|m| m.role == "user")
            .filter_map(|m| m.content.as_str())
            .find(|s| s.starts_with(HEADER));
        if context.system_prompt.trim().is_empty() {
            context.system_prompt = baseline.clone();
            return;
        }
        let event = if baseline == &context.system_prompt {
            if last.is_none() { return; }
            format!("{HEADER}已恢复本周期顶部系统规约，之前的规约更新事件已失效。")
        } else {
            let incoming = std::mem::replace(&mut context.system_prompt, baseline.clone());
            let mut diff = generate_prompt_diff_summary(baseline, &incoming);
            if diff.is_empty() {
                diff = format!("规约顺序或格式变化，当前全文如下：\n{incoming}");
            }
            context.next_epoch_system_prompt = Some(incoming);
            format!("{HEADER}以下为相对顶部系统规约的完整差异，取代此前更新事件。\n{diff}")
        };
        if last != Some(event.as_str()) {
            context.turns_history.push(ChatMessage {
                role: "user".into(),
                content: json!(event),
            });
        }
    }

    pub fn restore_into(&self, context: &mut SandwichContext) {
        context.user_goal = self.user_goal.clone();
        // 旧 checkpoint 无 current_goal 字段（反序列化为空串）→ 回退锚点，语义等价
        context.current_goal = if self.current_goal.is_empty() {
            self.user_goal.clone()
        } else {
            self.current_goal.clone()
        };
        context.history_task_id = self.history_task_id.clone();
        context.last_execution_model = self.last_execution_model.clone();
        context.last_execution_model_name = self.last_execution_model_name.clone();
        context.last_request_usage = self.last_request_usage;
        context.plan_state = self.plan_state.clone();
        context.memories = self.memories.clone();
        context.carry_memories = self.carry_memories;
        context.task_resources = self.task_resources.clone();
        context.todo_list = self.todo_list.clone();
        context.review_contract = self.review_contract.clone();
        context.change_verification = self.change_verification.clone();
        context.turns_history = self.turns_history.clone();
        context.goal_history_slots = self.goal_history_slots.clone();
        context.pending_handoffs = self.pending_handoffs.clone();
        context.handoff_route = None;
        context.receipt_refs = self.receipt_refs.clone();
        context.image_observations = self.image_observations.clone();
        context.conversation_cursor = self.conversation_cursor.clone();
        context.acknowledged_chat_ids = self.acknowledged_chat_ids.clone();
        context.failed_attempts = self.failed_attempts.clone();
        context.side_effects = self.side_effects.clone();
        context.inherited_side_effects_count = self.inherited_side_effects_count;
        context.progress_summary = self.progress_summary.clone();
        context.current_observation = self.observation_summary.clone();
        context.active_tool = self.active_tool.clone();
        context.last_reported_prompt_tokens = self.last_reported_prompt_tokens;
        context.last_reported_history_estimate_tokens = self.last_reported_history_estimate_tokens;
        context.last_reported_fixed_tokens = self.last_reported_fixed_tokens;
        context.last_persisted_summary = self.last_persisted_summary.clone();
        context.persisted_summary_revision = self.persisted_summary_revision;
        context.evidence_ledger = self.evidence_ledger.clone();
        context.run_prompt_tokens = self.run_prompt_tokens;
        context.run_completion_tokens = self.run_completion_tokens;
        if let Some(manifest) = &self.project_resource_manifest {
            context.project_resource_manifest = Some(manifest.clone());
        }
        if let Some(pointer) = &self.path_scope_pointer {
            context.path_scope_pointer = Some(pointer.clone());
        }

        self.restore_prompt_epoch(context);

        // 工具说明书是派生缓存，必须依照当前 Runtime 重新加载。
        context.active_tool_detail.clear();
        context.sync_fetched_tools_from_history();

        // 恢复后离线压缩；已配置摘要模型时在下次发起请求前异步压缩。
        context.maybe_compact_history();

        if self.needs_observation_refresh {
            context.add_host_feedback(
                "【系统恢复提示】任务从 checkpoint 恢复。请确认当前工作区状态并继续执行。",
            );
        }
    }

    /// 同一 session 上一轮已 finish 后，新用户消息仍 append 脱水夹心（Claude/Codex 会话内继承）。
    ///
    /// 不恢复旧 `user_goal` / todo / progress / observation（那是新任务）。
    /// 恢复：`turns_history`（入口已按消息游标筛选新消息）、memories、
    /// failed_attempts、side_effects。工具正文仍以磁盘 / output_id 为准。
    pub fn inherit_filling_into(&self, context: &mut SandwichContext) {
        // 保持 M1 静态目标锚点不变（跨轮前缀 100% 缓存命中），新提问已作为 user 消息追加在 chat_tail 尾部。
        // 注意：只回写锚点 user_goal，绝不动 current_goal——新轮上下文已携带本轮新目标，
        // 若一并继承会把终审/阶段审查的"当前任务"错绑回旧任务（实测导致拿任务1目标审任务2产物）。
        if !self.user_goal.is_empty() {
            context.user_goal = self.user_goal.clone();
        }
        let chat_tail = std::mem::take(&mut context.turns_history);
        context.turns_history = self.turns_history.clone();
        context.receipt_refs = self.receipt_refs.clone();
        // 仅定位本次导入、由 mark_new_goal 标注的开场。旧任务中同文的发言仍是独立事件。
        context.goal_history_slots.clear();
        context.pending_handoffs.clear();
        context.carry_memories = false;
        context.handoff_route = None;
        if let Some(offset) = chat_tail.iter().rposition(|m| {
            m.role == "user" && m.content.as_str().and_then(|s| s.strip_prefix(crate::agent::conversation::OPENING_GOAL))
                == Some(context.effective_goal())
        }) {
            context.goal_history_slots.push(context.turns_history.len() + offset);
        }
        // 同会话新任务继承历史附件观察，身份映射到新任务；不再次发送旧原图。
        let old_prefix = format!("{}:", self.history_task_id);
        for (key, record) in &self.image_observations {
            if let Some(source) = key.strip_prefix(&old_prefix) {
                context.image_observations.insert(
                    format!("{}:{source}", context.history_task_id),
                    record.for_history(),
                );
            }
        }
        context.turns_history.extend(chat_tail);
        if context.conversation_cursor.is_none() {
            context.conversation_cursor = self.conversation_cursor.clone();
        }

        self.restore_prompt_epoch(context);

        for (key, value) in &self.memories {
            context
                .memories
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }

        if context.failed_attempts.is_empty() {
            context.failed_attempts = self.failed_attempts.clone();
        }
        if context.side_effects.is_empty() {
            let mut effects = self.side_effects.clone();
            if effects.len() > MAX_INHERITED_SIDE_EFFECTS {
                let skip = effects.len() - MAX_INHERITED_SIDE_EFFECTS;
                effects.drain(..skip);
            }
            context.inherited_side_effects_count = effects.len();
            context.side_effects = effects;
        }

        context.sync_fetched_tools_from_history();
        context.maybe_compact_history();
    }
}

pub(crate) fn generate_prompt_diff_summary(old_p: &str, new_p: &str) -> String {
    let old_lines: std::collections::HashSet<&str> = old_p
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let new_lines: std::collections::HashSet<&str> = new_p
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();

    let mut added: Vec<&str> = new_p
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !old_lines.contains(*l))
        .collect();
    let mut removed: Vec<&str> = old_p
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !new_lines.contains(*l))
        .collect();

    added.dedup();
    removed.dedup();

    if added.is_empty() && removed.is_empty() {
        return String::new();
    }

    let mut parts = Vec::new();

    if !added.is_empty() {
        let block = added
            .iter()
            .map(|l| format!("  + {}", l))
            .collect::<Vec<_>>()
            .join("\n");
        parts.push(format!("【新增/变更规约】\n{}", block));
    }

    if !removed.is_empty() {
        let block = removed
            .iter()
            .map(|l| format!("  - {}", l))
            .collect::<Vec<_>>()
            .join("\n");
        parts.push(format!("【已移除规约】\n{}", block));
    }

    parts.join("\n\n")
}
