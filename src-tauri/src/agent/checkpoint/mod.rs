use crate::agent::change_verification::ChangeVerification;
use crate::agent::context::{ChatMessage, FailedAttempt, SandwichContext, SideEffectRecord};
use crate::agent::review_contract::ReviewContract;
use crate::agent::task_store::TaskResourceRef;
use crate::agent::types::{AgentInstruction, TodoItem};
use crate::db::DbState;
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::State;
use uuid::Uuid;


mod durable;
mod child_dispatch;
mod inquiry_ops;
mod manual_final_review;
mod plan_batch;
mod plan_ops;
mod review_state;
pub(crate) mod stage_state;
#[cfg(test)]
mod review_state_tests;
mod task_resume;
#[cfg(test)]
mod task_resume_tests;
mod types;

pub(crate) use durable::*;
pub use child_dispatch::ChildDispatchBatch;
pub(crate) use plan_batch::*;
pub(crate) use types::*;
pub(crate) use review_state::{ReviewDeliverySource, ReviewFindingTodo};

/// Task-level review policy, separate from model routing; absent on old checkpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskReviewRouting {
    pub stage_reviewer_override: Option<String>,
    pub stage_review_committee: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCheckpoint {
    #[serde(default)]
    pub workspace_moved: bool,
    pub schema_version: u32,
    /// ⚠️ 命名历史遗留：这里存的实际是 **session_id**（检查点按会话一份，跨多次运行覆盖），
    /// 不是 agent_run_traces.id / agent_gate_fires.run_id / agent_child_runs.parent_run_id 那种“每次运行一个”的 run id。
    /// 查询对照：agent_checkpoints.run_id == agent_run_traces.session_id。一个会话可有多条 trace。
    pub run_id: String,
    pub phase: AgentPhase,
    #[serde(default)]
    pub task_git_baseline: Option<crate::agent::reviewer_gatekeeper::GitBaseline>,
    /// 附加可写目录各自的任务起点，键为物理目录（兼容旧版仓库根键）；同任务只追加。
    #[serde(default)]
    pub task_additional_git_baselines: std::collections::BTreeMap<String, crate::agent::reviewer_gatekeeper::GitBaseline>,
    #[serde(default)]
    pub task_started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub data: DurableAgentContext,
    pub pending: Option<PendingToolCall>,
    /// LLM 已返回且已确认的结构化决策；工具开始前也必须可恢复。
    #[serde(default)]
    pub prepared_instruction: Option<AgentInstruction>,
    /// 同一任务中可供模型补报影响的 Shell 回执。消费后移除，恢复时沿用原身份。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) shell_effect_receipts: std::collections::BTreeMap<String, (usize, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stage_arbitration: Option<stage_state::StageArbitration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_dispatch_batch: Option<Box<ChildDispatchBatch>>,
    pub step_id: usize,
    pub retry_count: u32,
    /// 旧版质询标记（仅兼容历史快照）；是否允许交付由当前验收收据决定。
    #[serde(default)]
    pub finish_reviewed: bool,
    /// 终态质询累计次数（诊断统计，不作为自动放行依据）
    #[serde(default)]
    pub finish_challenge_count: u32,
    /// 终态代码审查重试次数（达到上限后熔断升级，防止死循环）
    #[serde(default)]
    pub reviewer_retry_count: u32,
    /// 上一次 finish 质询时 blocker 集合的签名（用于识别"原样重发"的空转）
    #[serde(default)]
    pub last_finish_blocker_sig: Option<u64>,
    /// 同一组 blocker 连续未变的次数（>=3 时升级指引：要求改契约引用或转 ask_human）
    #[serde(default)]
    pub repeated_blocker_count: u32,
    /// 上次审查的 Diff Hash（防重复重试相同 Diff）
    #[serde(default)]
    pub last_reviewed_diff_hash: Option<String>,
    /// 上次审查结果（审查指纹=diff+交付摘要未变时复用上次拦截，避免浪费 Token）
    #[serde(default)]
    pub last_review_result: Option<crate::agent::reviewer_gatekeeper::ReviewResult>,
    /// 后续终审请求失败时，仍保留最近一次已经核实的阻塞意见。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) last_final_review_blockers: Vec<crate::agent::reviewer_gatekeeper::BlockingIssue>,
    /// 最近一次有效打回的提交，仅用于复审差异，不能替代收据或人工授权。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rejected_draft: Option<crate::agent::finalization::RejectedDraft>,
    /// 用户通过桌面入口接管本任务的独立终审。值为确认时间，随原任务恢复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) manual_final_review_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending_manual_final_review: Option<manual_final_review::ManualFinalReviewRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending_final_review_takeover: Option<String>,
    #[serde(default)]
    final_review_takeover_offered: bool,
    #[serde(default)]
    final_review_finish_draft: Option<manual_final_review::FinalReviewFinishDraft>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) manual_final_review_decisions: Vec<manual_final_review::ManualFinalReviewDecision>,
    /// prepare_finish 沉淀的终态收据：diff/scope/契约未变时 finish 直接复用其结论，
    /// 不重复执行义务验证与终审 LLM 调用。
    #[serde(default)]
    pub pending_finalization: Option<crate::agent::finalization::FinalizationReceipt>,
    /// durable 失败请求：与回执消费同事务落账，崩溃后不能吞掉失败继续施工。
    #[serde(default)]
    pub pending_task_failure: Option<String>,
    /// 按物理 child_run_id 保存原始派发，联合会审不能借用最后一位专家的题目。
    #[serde(default)]
    pub reviewer_dispatches: std::collections::BTreeMap<String, crate::agent::child_reviewer::PlanReviewerDispatchSnapshot>,
    /// 方案制定与前置门禁阶段
    #[serde(default)]
    pub plan_phase: PlanPhase,
    /// 方案审查轮数（默认 2 轮后提醒，显式配置才限制）
    #[serde(default)]
    pub plan_reviewer_retry_count: u32,
    /// 最终批准的方案摘要（用于防方案漂移与核对）
    #[serde(default)]
    pub approved_plan_summary: Option<String>,
    /// 方案在没有任何成功审查结论的情况下被放行（人工批准/仲裁时审查全败或未派发）。
    /// 持久化披露标记：交付与报告须如实声明「未经独立审查」，不许静默放行。
    #[serde(default)]
    pub plan_unreviewed_release: bool,
    /// 人类主人明确批准的特赦/豁免指示（用于在代码审查门禁中豁免特定改动）
    #[serde(default)]
    pub human_waivers: Vec<String>,
    /// 用户停止审查后按任务排除的模型；新任务从空集合开始，同任务恢复保留。
    #[serde(default)]
    pub excluded_review_models: std::collections::BTreeSet<String>,
    /// 被变更层门禁挂起、等待人工确认的 git 破坏命令指纹
    /// （shell_safety::git_cmd_fingerprint 归一化串）。
    /// 实测事故 2026-09-25：git checkout -- 销毁他人未提交工作——
    /// 目标不全在本 session 写入台账/计划核准集的 git 破坏命令须先人工确认。
    #[serde(default)]
    pub git_destructive_pending: Vec<String>,
    /// 已在 ask_human 问题中原文引用、正在等待回复核销的指纹。
    #[serde(default)]
    pub git_destructive_asked: Vec<String>,
    /// 仅兼容旧检查点的关键词确认记录；不再用作有效授权。
    #[serde(default)]
    pub git_destructive_confirmed: Vec<String>,
    /// 当前操作的宿主目录/文件版本绑定；旧的纯文字 confirmed 不作为许可。
    #[serde(default)]
    pub git_destructive_scopes: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub git_destructive_approved_scopes: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub pending_human_reply: Option<crate::agent::human_reply::PendingHumanReply>,
    #[serde(default)]
    pub last_human_reply_resolution: Option<crate::agent::human_reply::ResolvedHumanReply>,
    /// 策略引擎核准的目标改动文件列表（用于写后真实 Git Diff 范围防逃逸比对）
    #[serde(default)]
    pub approved_target_files: Option<Vec<String>>,
    /// 策略引擎最新评估摘要（供审计与调试展示）
    #[serde(default)]
    pub policy_decision_summary: Option<String>,
    /// 运行执行模式：Auto（全自动）、CrossReview（交叉审查）、PlanApproval（方案审批）
    #[serde(default)]
    pub plan_mode: PlanExecutionMode,
    #[serde(default)]
    pub stages: crate::agent::stage_settings::StageSettings,
    #[serde(default)]
    pub task_review_routing: Option<TaskReviewRouting>,
    /// 方案审查结果是否已被主循环或 wait_jobs 消费并注入上下文（“问过”且“听过”）
    #[serde(default)]
    pub plan_reviewer_consumed: bool,
    /// 旧版方案审查批次名单：仅作旧 checkpoint 反序列化入口，
    /// 加载后经 adopt_legacy_membership 收养进台账后清空；新写入不再序列化。
    #[serde(default, skip_serializing)]
    pub plan_review_batch: PlanReviewBatchState,
    /// 1v1 方案评审是否裁决必须升级多专家联合会审（Some 时存储建议拉起的专家角色列表）
    #[serde(default)]
    pub plan_escalation_required: Option<Vec<String>>,
    /// 本轮有效分流复核次数（默认仅作成本提醒）
    #[serde(default)]
    pub retriage_used: u32,
    /// retriage 判决历史：追加式，永不覆盖原 triage_verdict（审计链完整）
    #[serde(default)]
    pub triage_revisions: Vec<crate::agent::types::TriageRevision>,
    /// 最近一次 submit_plan 落账的结构化方案（审查注册与派发的母本；重提时覆盖；
    /// Tech Lead 1v1 定稿后本字段即修订后的权威执行版本）
    #[serde(default)]
    pub submitted_plan: Option<crate::agent::types::PlanSubmission>,
    /// submitted_plan 落账时的 step_id（审计与血缘追踪）
    #[serde(default)]
    pub submitted_plan_step: Option<usize>,
    /// 已提交的正式方案尚需宿主自动交由人工批准。
    #[serde(default)]
    pub auto_plan_approval_pending: bool,
    /// 方案最终定稿人：Some("tech_lead") = Tech Lead 在 1v1 中修订定稿，
    /// submitted_plan 已是审查者版本而非提交方原版（血缘标记，供审计与回放）
    #[serde(default)]
    pub plan_finalized_by: Option<String>,
    /// 方案审查最新评分卡（正确性、破坏性风险、代码规范、测试覆盖）
    #[serde(default)]
    pub last_review_scorecard: Option<crate::agent::child_reviewer::ReviewScorecard>,
    /// 最新一轮审查中未解决的 blocking 级异议数量（评分达标但存在 blocking 时同样拦截）
    #[serde(default)]
    pub last_review_blocking_count: u32,
    /// 本轮异议动态：(新增, 撤回, 维持) —— 膨胀观测：撤回≈新增且总数不降 = 审查空转
    #[serde(default)]
    pub review_objection_added: u32,
    #[serde(default)]
    pub review_objection_withdrawn: u32,
    #[serde(default)]
    pub review_objection_maintained: u32,
    /// 基础设施失败（超时/取消/中断）已退还的审查轮次数；封顶防无限重试
    #[serde(default)]
    pub reviewer_budget_refunds: u32,
    /// 全任务累计：异议撤回数 / 维持数。撤回率 = 撤回/(撤回+维持)，是误报率的上界
    /// （含"主Agent补充证据后合理撤回"的成分）；>50% 提示该 reviewer 判定过松。
    #[serde(default)]
    pub review_total_withdrawn: u32,
    #[serde(default)]
    pub review_total_maintained: u32,
    /// ---- 阶段审查（执行方请求派发，变更计数仅提醒）----
    /// 已派发的阶段审查次数
    #[serde(default)]
    pub stage_review_budget_used: u32,
    /// ── 台账锚点：成员身份/在途/齐套全部由 agent_child_runs 的
    /// batch_id + consumed_at + status 推导，checkpoint 只记"当前批次是谁"。
    /// 手写名单退役后不再有"忘了换名字"的漂移面。
    #[serde(default)]
    pub plan_review_batch_id: Option<String>,
    /// 批次登记时的成员数（派发时刻的既定事实，标量不漂移）
    #[serde(default)]
    pub plan_review_expected_count: u32,
    /// 本次方案审查派发中未启动的角色及原因；不冒充子任务回执。
    #[serde(default)]
    pub plan_review_dispatch_failures: Vec<String>,
    /// 已交付成员的解析产物缓存（run_id → 交付数据）——内容缓存而非成员名单，
    /// 幂等去重天然由 HashMap key 承担
    #[serde(default)]
    pub plan_review_deliveries: std::collections::HashMap<String, crate::agent::child_reviewer::ReviewerDeliveryData>,
    /// 宿主解析的回执来源；供恢复后的无 DB 状态投影使用，模型不能填报。
    #[serde(default)]
    pub review_delivery_sources: std::collections::BTreeMap<String, ReviewDeliverySource>,
    /// 自动审查 TODO 的来源绑定，避免不同任务的 F1 串号；不改变公开 TODO 协议。
    #[serde(default)]
    pub review_finding_todos: std::collections::BTreeMap<usize, ReviewFindingTodo>,
    #[serde(default)]
    pub stage_review_batch_id: Option<String>,
    /// 派发时的材料索引。仅在同批所有逻辑成员的有效回执收齐后供下次取材比较。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stage_review_input: Option<Box<crate::agent::stage_review::StageInput>>,
    /// Host-recorded todo completion events not yet covered by a successful batch.
    #[serde(default)]
    pub stage_review_pending_milestones: Vec<(usize, Vec<crate::agent::types::TodoItem>)>,
    /// Existing step identity captured by the current batch, not a new counter.
    #[serde(default)]
    pub stage_review_milestone_cutoff: Option<usize>,
    /// 带宿主身份的阶段审查观察；阻塞数仅为这份记录的投影。
    #[serde(default)]
    pub(crate) stage_review_state: Option<stage_state::StageReviewState>,
    /// ── 旧版手写名单：仅作旧 checkpoint 反序列化入口，加载后经
    /// adopt_legacy_membership 一次性收养进台账并清空；新写入不再序列化。
    #[serde(default, skip_serializing)]
    pub stage_review_run_id: Option<String>,
    #[serde(default, skip_serializing)]
    pub stage_review_run_ids: Vec<String>,
    #[serde(default, skip_serializing)]
    pub stage_review_rebuttal_run_id: Option<String>,
    #[serde(default, skip_serializing)]
    pub stage_review_completed_run_ids: Vec<String>,
    /// 覆盖基线：上次成功阶段审查时的副作用台账长度（之后的新增 = 未覆盖写入）
    #[serde(default)]
    pub stage_review_baseline_side_effects: u32,
    /// 阶段审查未解决的 blocking_regardless 数（待终审核验，不限制写入）
    #[serde(default)]
    pub stage_review_blockers_open: u32,
    /// 产出当前未解决 blocker 的审查 child_run_id——run_ids 是在途表，
    /// 审查完成即被 remove_stage_review_run 清出，门禁提示需要它给 resume_child 指路
    ///（实测 goal_anchor：blocker 门禁打出 child_run_id:"" 空串，模型无处可去重试烧光预算）
    #[serde(default)]
    pub stage_review_blocker_source_run_id: Option<String>,
    /// ---- 方案审查者故障转移链（failover）----
    /// 已执行的自动故障转移次数（invalid_output 重试 1 次 + 超时切换备用审查员，封顶 2）
    #[serde(default)]
    pub plan_reviewer_failover_count: u32,
    /// 最近一次方案审查派发的完整参数快照（模型/tier/effort/persona/params），
    /// 供消费端在 reviewer 故障时自动重派，无需模型重新组织派发
    #[serde(default)]
    pub plan_reviewer_last_dispatch: Option<String>,
    /// 最近一次门禁拦截发生的 step_id（ask_human 冷却判定用）；
    /// 成功提交一个步骤即清零（模型已按拦截意见行动）
    #[serde(default)]
    pub recent_gate_block_step: Option<u64>,
    /// 门禁文案显式指示模型去 ask_human（如预算耗尽转人工）时置位：此时求助是合法的，冷却豁免
    #[serde(default)]
    pub gate_human_escape_directed: bool,
    /// 连续拒绝及其简短回执。等待期间保存，人工继续后只重置此窗口。
    #[serde(default)]
    pub consecutive_gate_blocked: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gate_rejections: Vec<String>,
    /// shell 类工具造成的文件变更累计数（git 探针实测；非 git 环境按每次调用计 1）。
    /// 防旁路：shell_exec 一条命令可改 N 个文件且全部绕过 write_file 门禁，
    /// 该计数用于阶段审查的变更提醒。
    #[serde(default)]
    pub uncovered_shell_mutations: u32,
    /// 阶段审查派发时的 shell 变更基线（派发前已存在的变更视为本轮已覆盖；
    /// 消费时不得覆盖此基线——与 baseline_side_effects 的竞态修复同语义）
    #[serde(default)]
    pub stage_review_shell_baseline: u32,
    /// final_only 级 blocking 的 carry-over（不拦截，带入收尾审查）
    #[serde(default)]
    pub stage_review_final_only: Vec<String>,
    /// 任务内已向人类发起过提问的问题列表（用于相同/高度相似问题去重）
    #[serde(default)]
    pub asked_human_questions: Vec<String>,
    /// 任务入口 LLM 分流判决（TriageVerdict）：门禁按 route 分流的权威依据。
    /// None = 未分流（旧 checkpoint 恢复或分流未执行），门禁按保守旧行为处理；
    /// 判决不推翻机械安全地板（path_guard / 删改名动作 / 多文件扩散）。
    #[serde(default)]
    pub triage_verdict: Option<crate::agent::triage::TriageVerdict>,
    /// 运行模式兼容字段：true 为全自动/自主模式，false 为方案审批模式
    #[serde(default = "default_auto_pilot")]
    pub auto_pilot: bool,
    pub last_error: Option<String>,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

fn default_auto_pilot() -> bool {
    true
}

/// Tech Lead 1v1 定稿修订产物：revised_* 扁平字段经截断/过滤后的非空部分。
/// 详见 AgentCheckpoint::plan_revision_from。
#[derive(Debug, Clone, Default)]
pub struct PlanRevision {
    pub plan_summary: Option<String>,
    pub root_cause: Option<String>,
    pub target_files: Option<Vec<String>>,
    pub intended_verification: Option<String>,
}

impl PlanRevision {
    /// 被修订字段的逗号清单（观测/通知文案用）
    pub fn describe_fields(&self) -> String {
        let mut names = Vec::new();
        if self.plan_summary.is_some() {
            names.push("plan_summary");
        }
        if self.root_cause.is_some() {
            names.push("root_cause");
        }
        if self.target_files.is_some() {
            names.push("target_files");
        }
        if self.intended_verification.is_some() {
            names.push("intended_verification");
        }
        names.join(", ")
    }
}

/// 计算两个规范化字符串的字符 Bigram Jaccard 相似度（0.0 ~ 1.0）
pub fn question_bigram_similarity(s1: &str, s2: &str) -> f64 {
    let chars1: Vec<char> = s1.chars().collect();
    let chars2: Vec<char> = s2.chars().collect();
    if chars1.len() < 2 || chars2.len() < 2 {
        return if s1 == s2 { 1.0 } else { 0.0 };
    }

    use std::collections::HashSet;
    let mut bg1 = HashSet::new();
    for window in chars1.windows(2) {
        bg1.insert((window[0], window[1]));
    }

    let mut bg2 = HashSet::new();
    for window in chars2.windows(2) {
        bg2.insert((window[0], window[1]));
    }

    let intersection = bg1.intersection(&bg2).count();
    let union = bg1.union(&bg2).count();
    if union == 0 {
        0.0
    } else {
        intersection as f64 / union as f64
    }
}

/// 单个任务允许向用户发起信息类提问的默认最大配额（防琐碎问题没完没了；审批与私密凭据类求助不受此限）
pub const DEFAULT_MAX_HUMAN_INQUIRY_BUDGET: usize = 5;

/// 识别是否属于私密凭据/鉴权类提问（密码、Token、API Key 等，无合理默认值，豁免配额熔断）
pub fn is_credential_inquiry_kind(kind: &str) -> bool {
    let k = kind.trim().to_ascii_lowercase();
    k == "missing_credential"
        || k == "credential"
        || k == "secret"
        || k == "password"
        || k == "token"
        || k == "api_key"
        || k == "auth"
}


impl AgentCheckpoint {

    pub fn new(run_id: String, context: &SandwichContext) -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            workspace_moved: false,
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            run_id,
            phase: AgentPhase::CallLlm,
            task_git_baseline: None,
            task_additional_git_baselines: Default::default(),
            task_started_at: None,
            data: DurableAgentContext::capture(context),
            pending: None,
            prepared_instruction: None,
            shell_effect_receipts: Default::default(),
            stage_arbitration: None,
            child_dispatch_batch: None,
            step_id: 0,
            retry_count: 0,
            finish_reviewed: false,
            finish_challenge_count: 0,
            reviewer_retry_count: 0,
            last_finish_blocker_sig: None,
            repeated_blocker_count: 0,
            last_reviewed_diff_hash: None,
            last_review_result: None,
            last_final_review_blockers: Vec::new(),
            rejected_draft: None,
            manual_final_review_at: None,
            pending_manual_final_review: None,
            pending_final_review_takeover: None,
            final_review_takeover_offered: false,
            final_review_finish_draft: None,
            manual_final_review_decisions: Vec::new(),
            pending_finalization: None,
            pending_task_failure: None,
            reviewer_dispatches: Default::default(),
            plan_phase: PlanPhase::Exploring,
            plan_reviewer_retry_count: 0,
            approved_plan_summary: None,
            plan_unreviewed_release: false,
            human_waivers: Vec::new(),
            excluded_review_models: Default::default(),
            git_destructive_pending: Vec::new(),
            git_destructive_asked: Vec::new(),
            git_destructive_confirmed: Vec::new(),
            git_destructive_scopes: Default::default(),
            git_destructive_approved_scopes: Default::default(),
            pending_human_reply: None,
            last_human_reply_resolution: None,
            approved_target_files: None,
            policy_decision_summary: None,
            plan_mode: PlanExecutionMode::Auto,
            stages: Default::default(),
            task_review_routing: None,
            plan_reviewer_consumed: false,
            plan_review_batch: PlanReviewBatchState::default(),
            plan_review_batch_id: None,
            plan_review_expected_count: 0,
            plan_review_dispatch_failures: Vec::new(),
            plan_review_deliveries: std::collections::HashMap::new(),
            review_delivery_sources: Default::default(),
            review_finding_todos: Default::default(),
            stage_review_batch_id: None,
            stage_review_input: None,
            stage_review_pending_milestones: Vec::new(),
            stage_review_milestone_cutoff: None,
            plan_escalation_required: None,
            retriage_used: 0,
            triage_revisions: Vec::new(),
            submitted_plan: None,
            submitted_plan_step: None,
            auto_plan_approval_pending: false,
            plan_finalized_by: None,
            last_review_scorecard: None,
            last_review_blocking_count: 0,
            review_objection_added: 0,
            review_objection_withdrawn: 0,
            review_objection_maintained: 0,
            reviewer_budget_refunds: 0,
            review_total_withdrawn: 0,
            review_total_maintained: 0,
            stage_review_budget_used: 0,
            stage_review_state: None,
            stage_review_run_id: None,
            stage_review_run_ids: Vec::new(),
            stage_review_rebuttal_run_id: None,
            stage_review_completed_run_ids: Vec::new(),
            stage_review_baseline_side_effects: 0,
            stage_review_blockers_open: 0,
            stage_review_blocker_source_run_id: None,
            plan_reviewer_failover_count: 0,
            plan_reviewer_last_dispatch: None,
            recent_gate_block_step: None,
            gate_human_escape_directed: false,
            consecutive_gate_blocked: 0,
            gate_rejections: Vec::new(),
            uncovered_shell_mutations: 0,
            stage_review_shell_baseline: 0,
            stage_review_final_only: Vec::new(),
            asked_human_questions: Vec::new(),
            triage_verdict: None,
            auto_pilot: true,
            last_error: None,
            version: 0,
            created_at: now.clone(),
            updated_at: now,
        }
    }

    pub fn refresh_context(&mut self, context: &SandwichContext) {
        self.data = DurableAgentContext::capture(context);
    }

    pub(crate) fn inherit_conversation_into(mut self, context: &mut SandwichContext) {
        if self.workspace_moved {
            // Preserve the transcript but start a fresh prompt prefix for the new workspace.
            self.data.epoch_system_prompt = Some(context.system_prompt.clone());
        }
        self.data.inherit_filling_into(context);
    }

    pub fn restore_context(&self, context: &mut SandwichContext) {
        self.data.restore_into(context);
    }

    pub(crate) fn apply_side_effect_report(
        &mut self,
        db: &DbState,
        context: &mut SandwichContext,
        report: &crate::agent::types::SideEffectReport,
    ) -> Result<bool, String> {
        let output = report.output_id.trim();
        let description = report.description.trim();
        if output.is_empty() || description.is_empty() {
            return Err("副作用补报需要原回执编号和变更说明。".into());
        }
        if context.side_effects.iter().skip(context.inherited_side_effects_count).any(|effect| {
            effect.model_report.as_ref().is_some_and(|saved| saved.output_id == output)
        }) {
            return Ok(false);
        }
        let Some((step, tool)) = self.shell_effect_receipts.get(output) else {
            return Err("原回执不属于当前任务中可补报的 Shell 执行。".into());
        };
        let verification = report.verification_output_id.as_deref().map(str::trim).filter(|id| !id.is_empty());
        {
            let conn = db.0.lock().map_err(|error| error.to_string())?;
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_step_logs WHERE session_id=?1 AND output_id=?2)",
                rusqlite::params![self.run_id, output], |row| row.get(0),
            ).map_err(|error| error.to_string())?;
            if !exists {
                return Err("原 Shell 回执已无法回查。".into());
            }
            if let Some(id) = verification {
                let belongs: bool = conn.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM agent_step_logs log WHERE log.session_id=?1 AND log.output_id=?2 AND (
                            EXISTS(SELECT 1 FROM agent_memory_nodes node
                                WHERE node.id='event-'||log.output_id AND node.session_id=log.session_id AND
                                    CASE WHEN json_valid(node.metadata_json) THEN json_extract(node.metadata_json, '$.work_group.task_id') END=?3)
                            OR EXISTS(SELECT 1 FROM agent_run_traces run JOIN agent_run_steps step ON step.run_id=run.id
                                WHERE run.session_id=log.session_id AND run.history_task_id=?3 AND
                                    CASE WHEN json_valid(step.step_json) THEN json_extract(step.step_json, '$.output_id') END=log.output_id)
                        )
                    )",
                    rusqlite::params![self.run_id, id, context.history_task_id], |row| row.get(0),
                ).map_err(|error| error.to_string())?;
                if !belongs {
                    return Err("验证回执缺少当前任务的来源记录。".into());
                }
            }
        }
        let report = crate::agent::types::SideEffectReport {
            output_id: output.to_owned(),
            verification_output_id: verification.map(str::to_owned),
            description: description.chars().take(500).collect(),
        };
        let verification_note = report.verification_output_id.as_ref()
            .map(|id| format!("；核对回执 {id}")).unwrap_or_default();
        context.record_side_effect(*step, tool.clone(), format!(
            "模型补报（原回执 {}{verification_note}）：{}", report.output_id, report.description
        ));
        context.side_effects.last_mut().unwrap().model_report = Some(report);
        self.shell_effect_receipts.remove(output);
        self.finish_reviewed = false;
        self.finish_challenge_count = 0;
        self.pending_finalization = None;
        self.refresh_context(context);
        Ok(true)
    }

    pub fn begin_planning(&mut self, step_id: usize, context: &SandwichContext) {
        self.phase = AgentPhase::CallLlm;
        self.step_id = step_id;
        self.pending = None;
        self.prepared_instruction = None;
        self.child_dispatch_batch = None;
        self.last_error = None;
        self.refresh_context(context);
    }

    /// LLM 的结构化回复已完整到达。先提交决策，再发任何工具调用。
    /// 即使工具尚未开始，崩溃恢复也能从 RunTool 直接续接该 instruction。
    pub fn record_instruction(&mut self, instruction: AgentInstruction, context: &SandwichContext) {
        self.phase = AgentPhase::RunTool;
        self.pending = None;
        self.prepared_instruction = Some(instruction);
        self.child_dispatch_batch = None;
        self.last_error = None;
        self.refresh_context(context);
    }

    /// 仅不安全调用在执行前落 pending。安全读操作崩溃后允许重新规划或重跑，不增加落盘成本。
    pub fn prepare_tool(
        &mut self,
        instruction: AgentInstruction,
        context: &SandwichContext,
    ) -> RecoveryPolicy {
        let policy = recovery_policy_for(&instruction);
        self.phase = AgentPhase::RunTool;
        self.prepared_instruction = Some(instruction.clone());
        self.refresh_context(context);
        self.last_error = None;

        if policy.requires_pending() {
            self.pending = Some(PendingToolCall::new(instruction, policy));
        } else {
            // 安全读不需要 pending；但保留已确认 instruction，崩溃后可直接续接。
            self.pending = None;
        }

        policy
    }

    /// 提交一个已完成的普通步骤，并把 durable cursor 移到下一步。
    /// 这样进程在通知前端后崩溃时，恢复不会重复已经写入上下文的工具结果。
    pub fn complete_step(&mut self, completed_step_id: usize, context: &SandwichContext) {
        self.phase = AgentPhase::CallLlm;
        self.step_id = completed_step_id.saturating_add(1);
        self.pending = None;
        self.prepared_instruction = None;
        self.child_dispatch_batch = None;
        self.last_error = None;
        // 成功提交一步 = 模型已行动（按拦截意见做了事），ask_human 冷却解除
        self.recent_gate_block_step = None;
        self.refresh_context(context);
    }

    pub fn record_recoverable_error(&mut self, error: String, context: &SandwichContext) {
        self.phase = AgentPhase::CallLlm;
        self.pending = None;
        self.prepared_instruction = None;
        self.child_dispatch_batch = None;
        self.retry_count += 1;
        self.last_error = Some(error);
        self.refresh_context(context);
    }

    pub fn wait_for_human(&mut self, reason: String, context: &SandwichContext) {
        self.phase = AgentPhase::WaitUser;
        // pending 保留给人工审计；prepared instruction 已由 pending 覆盖或不再需要。
        self.prepared_instruction = None;
        self.last_error = Some(reason);
        self.refresh_context(context);
    }

    pub fn mark_done(&mut self, context: &SandwichContext) {
        self.phase = AgentPhase::Done;
        self.pending = None;
        self.prepared_instruction = None;
        self.child_dispatch_batch = None;
        self.last_error = None;
        self.refresh_context(context);
    }

    pub fn mark_failed(&mut self, reason: String, context: &SandwichContext) {
        self.phase = AgentPhase::Failed;
        self.prepared_instruction = None;
        self.pending_manual_final_review = None;
        self.pending_final_review_takeover = None;
        self.last_error = Some(reason);
        self.refresh_context(context);
    }

    /// 恢复时先将 attempts 持久化，避免每次崩溃都无痕重试。
    pub fn begin_recovery_attempt(&mut self) {
        if let Some(pending) = self.pending.as_mut() {
            pending.attempts += 1;
        }
    }

    pub fn recovery_policy(&self) -> Option<RecoveryPolicy> {
        self.pending.as_ref().map(|pending| pending.policy)
    }
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryDecision {
    ResumePlanning,
    /// LLM instruction 已落盘，但工具尚未形成 pending；可从工具处理器直接续接。
    ResumeTool,
    ResumeWaiting,
    RetryPending,
    ProbePending,
    RequireHumanReview,
    Terminal,
}

pub fn recovery_decision(checkpoint: &AgentCheckpoint) -> RecoveryDecision {
    if checkpoint.phase.is_terminal() {
        return RecoveryDecision::Terminal;
    }

    match checkpoint.pending.as_ref().map(|pending| pending.policy) {
        Some(RecoveryPolicy::SafeRetry) | Some(RecoveryPolicy::Idempotent) => {
            RecoveryDecision::RetryPending
        }
        Some(RecoveryPolicy::Probeable) => RecoveryDecision::ProbePending,
        Some(RecoveryPolicy::HumanReview) => RecoveryDecision::RequireHumanReview,
        None if checkpoint.phase == AgentPhase::RunTool => match checkpoint.prepared_instruction.as_ref() {
            // A draft delivery with an unmet plan prerequisite cannot commit.
            // Let the next planning request see the current requirement before retrying it.
            Some(instruction)
                if (instruction.prepare_finish.is_some()
                    || crate::agent::dispatcher::is_finish_instruction(instruction))
                    && crate::agent::plan_gate::configured_plan_missing(checkpoint) =>
            {
                RecoveryDecision::ResumePlanning
            }
            Some(_) => RecoveryDecision::ResumeTool,
            None => RecoveryDecision::ResumePlanning,
        },
        None if checkpoint.phase == AgentPhase::WaitUser => RecoveryDecision::ResumeWaiting,
        None => RecoveryDecision::ResumePlanning,
    }
}

pub fn load_checkpoint(db: &DbState, run_id: &str) -> Result<Option<AgentCheckpoint>, String> {
    let conn = db.0.lock().map_err(|_| "数据库锁已中毒".to_string())?;
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT snapshot_json, version FROM agent_checkpoints WHERE run_id = ?1",
            params![run_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| error.to_string())?;

    if let Some((json, db_version)) = row {
        let mut checkpoint: AgentCheckpoint =
            serde_json::from_str(&json).map_err(|error| error.to_string())?;
        checkpoint.version = db_version;
        Ok(Some(checkpoint))
    } else {
        Ok(None)
    }
}

enum WriteOutcome {
    Saved,
    Conflict,
}

/// 在已持有的连接上做一次乐观锁写入（INSERT 首存 / UPDATE 乐观锁）。
/// 只操作调用方的候选副本；冲突或 SQL 错误不得发布为已保存状态。
/// 供 save_checkpoint（独立提交）与 save_checkpoint_and_consume（同事务附带
/// 回执 applied_at 落账）共用——两个入口的乐观锁语义必须完全一致。
fn write_checkpoint_on(
    conn: &rusqlite::Connection,
    checkpoint: &mut AgentCheckpoint,
) -> Result<WriteOutcome, String> {
    crate::agent::review_control::merge_exclusions_on(conn, checkpoint)?;
    crate::agent::reviewer_gatekeeper::merge_task_baselines_on(conn, checkpoint)?;
    if checkpoint.version == 0 {
        // snapshot JSON 与表中 revision 必须一致；否则第一次恢复会错误地再次 INSERT。
        checkpoint.version = 1;
        let snapshot_json =
            serde_json::to_string(checkpoint).map_err(|error| error.to_string())?;
        conn.execute(
            "INSERT INTO agent_checkpoints (run_id, phase, snapshot_json, version, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                checkpoint.run_id,
                checkpoint.phase.as_str(),
                snapshot_json,
                checkpoint.version,
                checkpoint.created_at,
                checkpoint.updated_at
            ],
        )
        .map_err(|error| error.to_string())?;
        Ok(WriteOutcome::Saved)
    } else {
        let previous_version = checkpoint.version;
        checkpoint.version += 1;
        let snapshot_json =
            serde_json::to_string(checkpoint).map_err(|error| error.to_string())?;
        let rows = conn
            .execute(
                "UPDATE agent_checkpoints SET phase = ?1, snapshot_json = ?2, version = ?3, updated_at = ?4 WHERE run_id = ?5 AND version = ?6",
                params![
                    checkpoint.phase.as_str(),
                    snapshot_json,
                    checkpoint.version,
                    checkpoint.updated_at,
                    checkpoint.run_id,
                    previous_version
                ],
            )
            .map_err(|error| error.to_string())?;

        if rows == 1 {
            Ok(WriteOutcome::Saved)
        } else {
            // 乐观锁冲突：数据库中的 version 已被其他保存者推进。
            checkpoint.version = previous_version;
            Ok(WriteOutcome::Conflict)
        }
    }
}

/// 版本冲突是另一保存者已提交的事实，不能拿最新版本号重交旧整包。
/// 调用方须重新读取并重新应用有明确归属的操作；这里不猜测任意字段如何合并。
pub fn save_checkpoint(db: &DbState, checkpoint: &mut AgentCheckpoint) -> Result<(), String> {
    let mut candidate = checkpoint.clone();
    candidate.updated_at = Utc::now().to_rfc3339();
    let outcome = {
        let conn = db.0.lock().map_err(|_| "数据库锁已中毒".to_string())?;
        write_checkpoint_on(&conn, &mut candidate)?
    };
    match outcome {
        WriteOutcome::Saved => { *checkpoint = candidate; Ok(()) }
        WriteOutcome::Conflict => Err("checkpoint 已被另一保存者更新；本次未覆盖，请重新加载后应用当前操作".into()),
    }
}

/// 一张已投递回执的落账记录：applied_at 随 checkpoint 在同一事务写入。
/// verdict = 消费端裁决回写（如契约违规降级为 invalid_output）——
/// 让台账 status/error_kind 与模型所见一致，不再"内存判违规、库里记成功"。
pub struct AppliedReceipt {
    pub run_id: String,
    /// (status, error_kind)；None = 按原终态仅记 applied_at
    pub verdict: Option<(String, String)>,
}

fn save_checkpoint_in_tx<F>(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    context: &crate::agent::context::SandwichContext,
    conflict_msg: &str,
    on_saved: F,
) -> Result<(), String>
where
    F: FnOnce(&rusqlite::Transaction<'_>, &str) -> Result<(), String>,
{
    let mut candidate = checkpoint.clone();
    candidate.refresh_context(context);
    candidate.updated_at = Utc::now().to_rfc3339();
    {
        let mut conn = db.0.lock().map_err(|_| "数据库锁已中毒".to_string())?;
        let tx = conn.transaction().map_err(|error| error.to_string())?;
        match write_checkpoint_on(&tx, &mut candidate)? {
            WriteOutcome::Conflict => return Err(conflict_msg.to_string()),
            WriteOutcome::Saved => {
                on_saved(&tx, &candidate.updated_at)?;
                tx.commit().map_err(|error| error.to_string())?;
            }
        }
    }
    // 只有整笔事务成功才发布新版本，SQL 错误、冲突和提交失败均保留调用方原状态。
    *checkpoint = candidate;
    Ok(())
}

/// 回执消费提交点：checkpoint 快照 + 本批回执 applied_at 标记 + 裁决回写
/// 在同一 SQLite 事务内原子落账。崩溃只可能落在事务两侧：
/// - COMMIT 前：两者一起回滚，行仍 applied_at IS NULL → 下次轮询重新投递，
///   重放到"从未见过该回执"的 checkpoint 上，效果只生效一次；
/// - COMMIT 后：两者一起持久化，永不重投。
/// 唯一绕过事务的副作用（failover 备胎 spawn）由 task_id 查重兜底。
///
/// context 先 refresh 进 checkpoint 再序列化——todo/注入文本等 context 变更
/// 必须与 applied_at 同生共死，否则"标了已落账但效果丢了"。
pub fn save_checkpoint_and_consume(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    context: &crate::agent::context::SandwichContext,
    applied: &[AppliedReceipt],
) -> Result<(), String> {
    save_checkpoint_and_consume_jobs(db, checkpoint, context, applied, "", &[])
}

pub(crate) fn save_checkpoint_and_consume_jobs(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    context: &crate::agent::context::SandwichContext,
    applied: &[AppliedReceipt],
    parent_run_id: &str,
    job_ids: &[String],
) -> Result<(), String> {
    if applied.is_empty() && job_ids.is_empty() {
        return save_checkpoint(db, checkpoint);
    }
    save_checkpoint_in_tx(
        db,
        checkpoint,
        context,
        "checkpoint 已被另一保存者更新；回执未核销，请重新加载后重新消费",
        |tx, updated_at| {
            for receipt in applied {
                if let Some((status, error_kind)) = &receipt.verdict {
                    tx.execute(
                        "UPDATE agent_child_runs SET applied_at = ?1, status = ?2, error_kind = ?3 WHERE id = ?4",
                        params![updated_at, status, error_kind, receipt.run_id],
                    ).map_err(|error| error.to_string())?;
                } else {
                    tx.execute(
                        "UPDATE agent_child_runs SET applied_at = ?1 WHERE id = ?2",
                        params![updated_at, receipt.run_id],
                    ).map_err(|error| error.to_string())?;
                }
            }
            for id in job_ids {
                tx.execute(
                    concat!("UPDATE agent_background_jobs SET consumed=1 WHERE id=?1 AND consumed=0 AND parent_run_id IN (",
                        crate::agent::run_trace::task_run_ids!("?2"), ")"),
                    params![id, parent_run_id],
                ).map_err(|error| error.to_string())?;
            }
            Ok(())
        },
    )
}

/// 与 `save_checkpoint_and_claim_chats` 同口径的只读上下文版本（供无法持有 `&mut SandwichContext` 的中断收尾使用）。
pub(crate) fn save_checkpoint_with_chat_claims(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    run_id: &str,
    context: &crate::agent::context::SandwichContext,
) -> Result<(), String> {
    if context.pending_claim_chat_ids.is_empty() {
        return save_checkpoint(db, checkpoint);
    }
    let session_id = checkpoint.run_id.clone();
    save_checkpoint_in_tx(
        db,
        checkpoint,
        context,
        "checkpoint 已被另一保存者更新；消息归属与消费游标未覆盖，请重新加载",
        |tx, _| {
            crate::agent::conversation::claim_messages_on(
                tx,
                &session_id,
                run_id,
                &context.pending_claim_chat_ids,
            )
        },
    )?;
    crate::agent::work::receipts::notify(&session_id, &context.pending_claim_chat_ids);
    Ok(())
}

/// 消费游标持久化与聊天消息 `run_id` 认领同事务提交。
/// 事务成功提交前，不清空 `context.pending_claim_chat_ids`，也不覆盖内存 `checkpoint`。
pub(crate) fn save_checkpoint_and_claim_chats(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    run_id: &str,
    context: &mut crate::agent::context::SandwichContext,
) -> Result<(), String> {
    save_checkpoint_with_chat_claims(db, checkpoint, run_id, context)?;
    context.pending_claim_chat_ids.clear();
    Ok(())
}

/// Normal steps and in-step retries both deliver the synchronous result to history.
/// Acknowledge only those results, in the same transaction as their feedback.
pub(crate) fn save_tool_feedback(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    run: &str,
    context: &mut crate::agent::context::SandwichContext,
    result: &crate::agent::types::DispatchResult,
) -> Result<(), String> {
    let mut jobs = Vec::new();
    crate::agent::dispatcher::collect_shell_result_id(&mut jobs, result);
    if jobs.is_empty() {
        return save_checkpoint_and_claim_chats(db, checkpoint, run, context);
    }
    jobs.sort_unstable();
    jobs.dedup();
    save_checkpoint_and_claim_chats_and_jobs(db, checkpoint, run, context, &jobs)
}

pub(crate) fn save_checkpoint_and_claim_chats_and_jobs(
    db: &DbState, checkpoint: &mut AgentCheckpoint, run: &str,
    context: &mut crate::agent::context::SandwichContext, jobs: &[String],
) -> Result<(), String> {
    let session = checkpoint.run_id.clone();
    save_checkpoint_in_tx(db, checkpoint, context, "检查点保存冲突，Shell 结果未确认", |tx, _| {
        crate::agent::conversation::claim_messages_on(tx, &session, run, &context.pending_claim_chat_ids)?;
        for id in jobs {
            let changed = tx.execute(
                "UPDATE agent_background_jobs SET consumed=1
                 WHERE id=?1 AND parent_run_id=?2 AND parent_session_id=?3 AND consumed=0
                   AND (status IN ('succeeded','failed') OR
                        (job_type='shell' AND status='interrupted' AND error_kind='result_unknown'))",
                params![id, run, session],
            ).map_err(|e| e.to_string())?;
            if changed != 1 { return Err(format!("Shell 结果 {id} 无法确认，检查点未保存")); }
        }
        Ok(())
    })?;
    crate::agent::work::receipts::notify(&session, &context.pending_claim_chat_ids);
    context.pending_claim_chat_ids.clear();
    Ok(())
}

/// Atomically register this physical run under the current logical task before dispatch.
pub(crate) fn bind_run_and_save_checkpoint(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    run_id: &str,
    context: &mut crate::agent::context::SandwichContext,
) -> Result<(), String> {
    let session_id = checkpoint.run_id.clone();
    // 读取独立 Work 的通知失败时，本轮仍按原目标执行。未核销的更新下次可再取。
    let updates = crate::agent::work::pending_updates(db, &session_id, context)
        .unwrap_or_else(|error| {
            eprintln!("[work] 本轮未能读取后台任务通知 {error}");
            Vec::new()
        });
    save_checkpoint_in_tx(db, checkpoint, context, "任务身份绑定冲突，请重新加载", |tx, _| {
        let updated = tx.execute(
            "UPDATE agent_run_traces SET history_task_id=?1 WHERE id=?2 AND session_id=?3 AND (history_task_id IS NULL OR history_task_id=?1)",
            params![context.history_task_id, run_id, session_id],
        ).map_err(|error| error.to_string())?;
        if updated != 1 { return Err("无法绑定当前运行的任务身份".into()); }
        crate::agent::work::record_entry(tx, &session_id, run_id, &context.history_task_id, &updates)?;
        crate::agent::conversation::claim_messages_on(tx, &session_id, run_id, &context.pending_claim_chat_ids)
    })?;
    crate::agent::work::receipts::notify(&session_id, &context.pending_claim_chat_ids);
    context.pending_claim_chat_ids.clear();
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCheckpointSummary {
    #[serde(default)]
    pub workspace_moved: bool,
    pub run_id: String,
    pub version: i64,
    pub phase: String,
    #[serde(default)]
    pub plan_phase: Option<String>,
    #[serde(default)]
    pub plan_mode: Option<String>,
    #[serde(default = "default_auto_pilot")]
    pub auto_pilot: bool,
    #[serde(default)]
    pub stages: crate::agent::stage_settings::StageSettings,
    pub can_take_over_final_review: bool,
    pub can_disable_stage_review: bool,
    pub manual_final_review_at: Option<String>,
    #[serde(default)]
    pub task_review_routing: Option<TaskReviewRouting>,
    pub step_id: usize,
    pub user_goal: String,
    pub last_error: Option<String>,
    pub is_waiting_human: bool,
    pub form: Option<serde_json::Value>,
}

#[tauri::command]
pub async fn get_agent_checkpoint(
    state: State<'_, DbState>,
    session_id: String,
) -> Result<Option<AgentCheckpointSummary>, String> {
    Ok(load_checkpoint(state.inner(), &session_id)?.map(AgentCheckpointSummary::from_checkpoint))
}

impl AgentCheckpointSummary {
    pub(crate) fn from_checkpoint(cp: AgentCheckpoint) -> Self {
        let can_take_over_final_review = !cp.workspace_moved && cp.can_take_over_final_review();
        let can_disable_stage_review = !cp.workspace_moved && cp.can_disable_stage_review();
        let form = cp.gate_intervention_form()
            .or_else(|| (cp.phase == AgentPhase::WaitUser).then(|| cp.manual_final_review_form()).flatten())
            .or_else(|| cp.stage_arbitration.as_ref()
            .filter(|_| cp.phase == AgentPhase::WaitUser)
            .map(|request| request.form(cp.last_error.as_deref().unwrap_or_default())))
            .or_else(|| cp
            .prepared_instruction
            .as_ref()
            .and_then(|inst| inst.get_params().get("form").cloned()))
            .or_else(|| {
                cp.pending
                    .as_ref()
                    .and_then(|p| p.instruction.get_params().get("form").cloned())
            });
        Self {
            workspace_moved: cp.workspace_moved,
            run_id: cp.run_id,
            version: cp.version,
            phase: cp.phase.as_str().to_string(),
            plan_phase: Some(cp.plan_phase.as_str().to_string()),
            plan_mode: Some(cp.plan_mode.as_str().to_string()),
            auto_pilot: cp.auto_pilot,
            stages: cp.stages,
            can_take_over_final_review,
            can_disable_stage_review,
            manual_final_review_at: cp.manual_final_review_at,
            task_review_routing: cp.task_review_routing,
            step_id: cp.step_id,
            user_goal: if cp.data.current_goal.is_empty() {
                cp.data.user_goal
            } else {
                cp.data.current_goal
            },
            last_error: cp.last_error,
            is_waiting_human: !cp.workspace_moved && cp.phase == AgentPhase::WaitUser,
            form: if cp.workspace_moved { None } else { form },
        }
    }
}

impl AgentCheckpoint {
    fn can_take_over_final_review(&self) -> bool {
        self.phase == AgentPhase::Failed && self.can_request_final_review_takeover()
    }

    fn can_disable_stage_review(&self) -> bool {
        self.phase == AgentPhase::Failed
            && !self.data.history_task_id.is_empty()
            && self.stages.stage_review != Some(false)
    }
}

/// 入口持有会话执行权，版本校验防止迟到的确认误用到另一任务。
pub(crate) fn take_over_saved_final_review(db: &DbState, session: &str, version: i64) -> Result<(), String> {
    let mut checkpoint = load_checkpoint(db, session)?
        .filter(|cp| cp.version == version && cp.can_take_over_final_review())
        .ok_or("终审状态已变化，或当前没有可以接管的未完成终审。请重新查看任务。")?;
    checkpoint.accept_final_review_takeover();
    save_checkpoint(db, &mut checkpoint)
}

pub(crate) fn disable_saved_stage_review(db: &DbState, session: &str, version: i64) -> Result<(), String> {
    let mut checkpoint = load_checkpoint(db, session)?
        .filter(|cp| cp.version == version && cp.can_disable_stage_review())
        .ok_or("任务状态已变化，或阶段审查已关闭。请重新查看任务。")?;
    checkpoint.stages.stage_review = Some(false);
    checkpoint.pending_finalization = None;
    save_checkpoint(db, &mut checkpoint)
}

pub(crate) fn load_waiting_checkpoint(
    db: &DbState,
    session_id: &str,
    version: i64,
) -> Result<AgentCheckpoint, String> {
    load_checkpoint(db, session_id)?
        .filter(|cp| !cp.workspace_moved && cp.version == version && cp.phase == AgentPhase::WaitUser)
        .ok_or_else(|| "已保存的人工确认已更换，操作未执行，请重新查看任务".to_string())
}

/// Called with session execution admission held. Preserve the recovery evidence.
pub(crate) fn cancel_waiting_checkpoint(db: &DbState, session_id: &str, version: i64) -> Result<(), String> {
    let mut checkpoint = load_waiting_checkpoint(db, session_id, version)?;
    let reason = "用户停止了已保存的人工等待。";
    checkpoint.phase = AgentPhase::Failed;
    checkpoint.prepared_instruction = None;
    checkpoint.pending_manual_final_review = None;
    checkpoint.pending_final_review_takeover = None;
    checkpoint.last_error = Some(reason.into());
    checkpoint.updated_at = Utc::now().to_rfc3339();
    let mut conn = db.0.lock().map_err(|error| error.to_string())?;
    let tx = conn.transaction().map_err(|error| error.to_string())?;
    if matches!(write_checkpoint_on(&tx, &mut checkpoint)?, WriteOutcome::Conflict) {
        return Err("已保存的人工确认已更换，停止未提交".into());
    }
    tx.execute(
        "UPDATE agent_run_traces SET status='cancelled', updated_at=?3, completed_at=?3, completion_json=json_object('summary',?4)
         WHERE session_id=?1 AND history_task_id=?2 AND ?2<>'' AND status IN ('running','waiting_human')",
        params![session_id, checkpoint.data.history_task_id, checkpoint.updated_at, reason],
    ).map_err(|error| error.to_string())?;
    tx.commit().map_err(|error| error.to_string())
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        let mut truncated: String = value.chars().take(max_chars).collect();
        truncated.push_str("\n[观测内容过长，恢复后必须重新读取原始资料]");
        truncated
    }
}

#[cfg(test)]
mod tests;

/// 消息注入与投递回执同事务保存；失败时不发布候选上下文，不把排队冒充已读。
pub(crate) fn save_checkpoint_and_messages(
    db: &DbState, checkpoint: &mut AgentCheckpoint,
    context: &crate::agent::context::SandwichContext, run: &str, ids: &[String],
) -> Result<(), String> {
    let session = checkpoint.run_id.clone();
    save_checkpoint_in_tx(
        db,
        checkpoint,
        context,
        "消息尚未核销：检查点版本冲突，请重新加载。",
        |tx, updated_at| {
            for id in ids {
                tx.execute(
                    concat!("UPDATE agent_messages SET delivered_at=?1 WHERE id=?2 AND target_session_id=?4
                        AND claimed_run_id IS NULL AND delivered_at IS NULL AND target_run_id IN (",
                        crate::agent::run_trace::task_run_ids!("?3", "?4"), ")"),
                    params![updated_at, id, run, session],
                ).map_err(|e| e.to_string())?;
            }
            Ok(())
        },
    )
}
