use crate::agent::change_verification::ChangeVerification;
use crate::agent::context::resource_scope::ResourceScopeContract;
use crate::agent::review_contract::ReviewContract;
use crate::agent::task_store::TaskResourceRef;
use crate::agent::types::{AgentInstruction, TodoItem};
use crate::llm::ModelConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: serde_json::Value, // 支持 String 或 Array (多模态)
}

/// 取证回执条目（展示台账）：按「形态|目标|范围」聚合的已执行取证事实。
/// 脱水/压缩后原文离场，模型更需要「读过什么 + 按何句柄取回」的索引。
/// 纯事实投影：不拦截、不催办、不评判证据是否足够。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceReceiptEntry {
    pub count: u32,
    pub first_step: usize,
    pub last_step: usize,
    /// 最近一次结果的持久化句柄（get_step_output 可按此取回完整原文）
    #[serde(default)]
    pub output_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<String>,
}

/// 方案门禁状态投影：由 checkpoint 每轮规划前生成，注入底部状态卡，
/// 让模型在「决策前可见」当前执行模式与放行条件，避免靠写入被拒学习门禁规则。
/// 纯瞬态投影：不入持久化捕获，每轮从 checkpoint 事实状态重算。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct PlanGateProjection {
    /// 执行模式："auto" | "cross_review" | "plan_approval"
    pub mode: String,
    /// 方案阶段："exploring" | "reviewing" | "awaiting_approval" | "approved"
    pub phase: String,
    /// 是否已派发过方案审查子 Agent
    pub reviewer_dispatched: bool,
    /// 审查结论是否已消费（注入过主 Agent 上下文）
    pub reviewer_consumed: bool,
    /// 批准前审查预算：已用 / 上限
    pub reviewer_budget_used: u32,
    pub reviewer_budget_max: u32,
    /// 未闭合的 Blocking 缺陷数量
    #[serde(default)]
    pub blocking_count: u32,
    /// 未闭合 Blocking 缺陷的紧凑摘要清单 (例如 "[F1] case-transfer-widget.js:1062")
    #[serde(default)]
    pub blocking_summary: Option<String>,
    /// 并发审查员批次是否仍在推演中未齐套（齐套屏障生效中）
    #[serde(default)]
    pub batch_incomplete: bool,
    /// 并发审查员已回传数量
    #[serde(default)]
    pub delivered_reviewers: usize,
    /// 并发审查员预期总数
    #[serde(default)]
    pub expected_reviewers: usize,
    /// 审查预算是否已耗尽（达到最大重试上限）
    #[serde(default)]
    pub budget_exhausted: bool,
    /// 是否已获人工审批/豁免特批放行
    #[serde(default)]
    pub human_waived: bool,
    /// 当前是否仍需规划工位。仅登记的任务保存方案后即可切回执行工位。
    #[serde(default)]
    pub plan_required: bool,
    /// 正式方案尚未保存或经人工批准，复用交付层的判定。
    #[serde(default)]
    pub formal_plan_missing: bool,
    /// 显式关闭后不再提示主动送审。
    #[serde(default)]
    pub plan_review_off: bool,
    /// 方案在无任何成功审查结论时被放行（人工批准/仲裁兜底）。
    /// 交付层据此强制披露「未经独立审查」，不许静默交付。
    #[serde(default)]
    pub unreviewed_release: bool,
    #[serde(default)]
    pub pending_human_reply: Option<crate::agent::human_reply::PendingHumanReply>,
    /// 普通委派子任务：任一上级任务要求方案且尚未通过时的原因（瞬态，随上级已保存 checkpoint 动态更新）
    #[serde(default)]
    pub ancestor_plan_pending: Option<String>,
}

/// 失败教训记录（用于防止大模型在长任务中重复尝试已知失败的方法）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FailedAttempt {
    pub step_id: usize,
    pub tool: String,
    pub action: String,
    /// 规范化参数的稳定指纹；旧 checkpoint 缺失时保持空串以兼容恢复。
    #[serde(default)]
    pub params_fingerprint: String,
    pub error_summary: String,
    #[serde(default)]
    pub output_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SideEffectRecord {
    pub step_id: usize,
    pub tool: String,
    pub description: String,
    pub timestamp: String,
    #[serde(default)]
    pub affected_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_report: Option<crate::agent::types::SideEffectReport>,
}

pub(crate) fn new_history_task_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// 阶段计划状态机：自包含管理计划 ID、标题与自增编号
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanState {
    pub active_id: Option<String>,
    pub active_title: Option<String>,
    pub next_index: usize,
    #[serde(default)]
    pub titles: BTreeMap<String, String>,
}

pub fn clip_plan_title(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or("").trim();
    let normalized = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    let candidate = if normalized.is_empty() {
        "执行任务"
    } else {
        normalized.as_str()
    };
    let clipped: String = candidate.chars().take(40).collect();
    if candidate.chars().count() > 40 {
        format!("{}…", clipped)
    } else {
        clipped
    }
}

impl PlanState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 推进或激活指定计划（支持显式 new_plan 标志与 plan_id 回显，防止标题微小抖动导致 Episode 碎片化）
    pub fn resolve_plan_explicit(
        &mut self,
        requested_id: Option<String>,
        requested_title: Option<String>,
        is_new_plan: bool,
        default_title: &str,
    ) -> (String, String) {
        let default_clean = clip_plan_title(default_title);
        let requested_title = requested_title.map(|t| clip_plan_title(&t));

        // 1. 如果模型明确指定了 ID
        if let Some(id) = requested_id {
            let title = requested_title
                .or_else(|| self.titles.get(&id).cloned())
                .or_else(|| (self.active_id.as_ref() == Some(&id)).then(|| self.active_title.clone()).flatten())
                .unwrap_or(default_clean);
            if let Some(index) = id.strip_prefix("plan-").and_then(|s| s.parse::<usize>().ok()) {
                self.next_index = self.next_index.max(index);
            }
            self.titles.insert(id.clone(), title.clone());
            self.active_id = Some(id.clone());
            self.active_title = Some(title.clone());
            return (id, title);
        }

        // 2. 如果模型显式申明开启新阶段 (new_plan: true)
        if is_new_plan {
            self.next_index = self.next_index.saturating_add(1);
            let id = format!("plan-{}", self.next_index);
            let title = requested_title
                .or_else(|| self.active_title.clone())
                .unwrap_or(default_clean);
            self.active_id = Some(id.clone());
            self.active_title = Some(title.clone());
            self.titles.insert(id.clone(), title.clone());
            return (id, title);
        }

        // 3. 如果已有活跃阶段，且未显式声明 new_plan，则保持当前 ID，仅平滑更新标题（防止措辞微调导致 Episode 碎片化）
        if let Some(existing_id) = self.active_id.clone() {
            let title = requested_title
                .or_else(|| self.active_title.clone())
                .unwrap_or(default_clean);
            self.active_title = Some(title.clone());
            self.titles.insert(existing_id.clone(), title.clone());
            return (existing_id, title);
        }

        // 4. 初次启动自动分配 plan-1
        self.next_index = self.next_index.saturating_add(1);
        let id = format!("plan-{}", self.next_index);
        let title = requested_title.unwrap_or(default_clean);
        self.active_id = Some(id.clone());
        self.active_title = Some(title.clone());
        self.titles.insert(id.clone(), title.clone());
        (id, title)
    }

    /// 兼容旧版调用入口
    pub fn resolve_plan(
        &mut self,
        requested_id: Option<String>,
        requested_title: Option<String>,
        default_title: &str,
    ) -> (String, String) {
        self.resolve_plan_explicit(requested_id, requested_title, false, default_title)
    }
}

/// 核心三明治上下文总控结构体 (State Root)
/// 严格遵循三明治分层拓扑，将静态不可变前缀、只追加对话流水与动态尾部状态卡解耦。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandwichContext {
    /// Host fact: model that produced the current instruction, saved in checkpoint data.
    #[serde(default)]
    pub last_execution_model: Option<String>,
    /// Provider model name captured from the same successful request.
    #[serde(default)]
    pub last_execution_model_name: Option<String>,
    #[serde(default)]
    pub(crate) last_request_usage: Option<crate::agent::types::RequestUsageSnapshot>,
    #[serde(skip)]
    pub(crate) last_parent_request_prefix: Option<std::sync::Arc<crate::agent::task_context::ParentRequestPrefix>>,
    #[serde(skip)]
    pub(crate) inherited_final_review_prefix: Option<std::sync::Arc<crate::agent::task_context::ParentRequestPrefix>>,
    #[serde(skip)]
    pub(crate) delegated_context: Option<std::sync::Arc<crate::agent::task_context::DelegatedContext>>,
    // ════════════════════════════════════════════════════════════════════
    // 🍞 1. 顶层面包 (Static Prefix Zone - 100% 静态，锁死前缀缓存)
    // ════════════════════════════════════════════════════════════════════
    /// 系统核心契约与安全规则 (core_logic.md + 内置工具索引)
    pub system_prompt: String,
    /// The selected role belongs to the current submission, outside the cached epoch baseline.
    #[serde(skip)]
    pub(crate) active_role_context: String,
    /// 用户的终极任务目标 (如 "部署 Rust + PostgreSQL 项目并在 8080 启动")
    /// ⚠️ M1 静态锚点：跨轮次刻意保持为首轮目标以稳定前缀缓存，
    ///    审查/验收类消费点必须用 `effective_goal()`（当前轮目标），禁止直接读此字段。
    pub user_goal: String,
    /// 当前轮次的任务目标（每轮随新用户消息更新；与 M1 锚点分离，
    /// 终审/阶段审查/方案门等"本任务是什么"的判定以此为准）。
    #[serde(default)]
    pub current_goal: String,
    /// 当前目标中已按聊天身份接入的历史位置。仅用于本周期结束时收起重复正文。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) goal_history_slots: Vec<usize>,
    /// 宿主生成的任务归属；同任务恢复保留，新任务不继承，不发送给模型。
    #[serde(default = "new_history_task_id")]
    pub history_task_id: String,
    /// 当前按需展开的活跃工具/Skill 规格详情 (通过 next_tool_hint 懒加载，其余时间为空)
    pub active_tool_detail: String,

    // ════════════════════════════════════════════════════════════════════
    // 🥩 2. 中间夹心 (Append-Only Conversation Stream - 线性追加流水)
    // ════════════════════════════════════════════════════════════════════
    /// 历史对话回合流 (仅包含 action_brief 与脱水采样后的 execution feedback)
    pub turns_history: Vec<ChatMessage>,
    #[serde(default)]
    pub(crate) receipt_refs: crate::agent::context::receipt_refs::ReceiptRefs,
    /// 已持久化、尚未进入一次成功执行请求的协作材料。与普通 output_id 分开。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending_handoffs: Vec<crate::agent::context::handoffs::PendingHandoff>,
    // Transient, never part of an LLM message. Completed links live on ledger events.
    #[serde(skip)]
    pub(crate) dispatch_id: Option<String>,
    /// 附件图片的宿主观察回执；原图历史不改，发送投影由此决定。
    #[serde(default)]
    pub(crate) image_observations: BTreeMap<String, crate::agent::attachment_vision::ImageObservation>,
    /// 已导入聊天的位置不随摘要/脱水变化；不发送给模型。
    #[serde(default)]
    pub conversation_cursor: Option<crate::agent::conversation::ConversationCursor>,
    /// 运行期单独消费的人工回答；入口合并前不能用它们跳过其他未消费的消息。
    #[serde(default)]
    pub acknowledged_chat_ids: BTreeSet<String>,
    /// 本轮已消费、等待随下次 checkpoint 或终态事务原子写入 `chat_messages.run_id` 的消息 ID。
    /// 不序列化：若提交前崩溃，游标尚未持久化，恢复时应保留 `run_id IS NULL` 由接手轮次认领。
    #[serde(skip)]
    pub pending_claim_chat_ids: Vec<String>,

    // ════════════════════════════════════════════════════════════════════
    // 🍞 3. 底层面包 (Dynamic Tail State Card - 动态聚合状态卡，压在最末端)
    // ════════════════════════════════════════════════════════════════════
    /// 活动计划状态机 (聚合 plan_id, title 与自增计数器)
    #[serde(default)]
    pub plan_state: PlanState,
    /// 核心事实便签库 (严格 BTreeMap 字典序，保证序列化字节绝对确定)
    pub memories: BTreeMap<String, String>,
    /// 避坑指南 (记录近期失败原因与规避策略，最多保留 6 条)
    pub failed_attempts: Vec<FailedAttempt>,
    /// 不可逆外部操作安全台账 (记录 shell_exec/文件修改等写操作)
    pub side_effects: Vec<SideEffectRecord>,
    /// shell 批改探针：CallLlm+RunTool 阶段开始前的 git 脏文件数快照（None=非 git 或未测）。
    /// 主循环在步骤结束后取差值入账，使 shell_exec 批量改文件无法绕过阶段审查的文件数阈值。
    #[serde(default)]
    pub shell_probe_pre_dirty: Option<u32>,
    /// 同探针的路径级快照：步骤结束后 post−pre 差集 = 本 shell 步真实触碰的文件，
    /// 供副作用台账 affected_paths 入账（shell 参数里没有 path 字段，提不出路径）。
    #[serde(default)]
    pub shell_probe_pre_dirty_paths: Option<Vec<String>>,
    /// 同探针快照：步骤开始前的 HEAD sha 与 stash 条数——
    /// 「曾脏现净」消失分类的事实基准（HEAD 前移=疑似被提交；stash 增长=疑似被收纳）。
    #[serde(default)]
    pub shell_probe_pre_head: Option<String>,
    #[serde(default)]
    pub shell_probe_pre_stash_count: Option<usize>,
    /// 上一步 shell 触碰出的新增脏文件（post−pre 差集），record_side_effect 消费后清空。
    #[serde(default)]
    pub shell_touched_paths: Vec<String>,
    /// 本 session 写入文件的内容指纹台账：工作区相对路径 → 写入时刻 git blob sha。
    /// 「我写的被删/还原」与「被提交」的区分必须比内容——porcelain 只看脏净。
    #[serde(default)]
    pub written_file_digests: std::collections::BTreeMap<String, String>,
    /// 检测层台账：「曾脏现净」事件（未提交内容消失），带分类标签
    /// （committed/stashed/reverted/deleted/unknown）。合法消失与破坏在
    /// 事实层靠 HEAD/内容指纹区分；仍存疑的进台账归审查语义判。
    #[serde(default)]
    pub git_dirty_lost: Vec<String>,
    /// 本次运行从之前任务继承的副作用数量（用于区分本轮是否有新增副作用）
    #[serde(default)]
    pub inherited_side_effects_count: usize,
    /// view_image 一次性视觉注入队列（text_note, data_url）：图片不落
    /// turns_history——落历史会让其后的每一次调用都占视觉档位并重复烧图
    /// token。队列仅在下一次消息组装时随请求出现，该请求返回即清空
    /// （核销点=载荷真实离手处，与派发顺序无关）；
    /// "从图里看到了什么"由模型写进步骤文本自行沉淀（文本才持久）。
    /// serde skip：base64 载荷永不进 checkpoint。
    #[serde(skip, default)]
    pub pending_view_images: Vec<(String, String)>,
    #[serde(skip)]
    pub(crate) review_images: Option<std::sync::Arc<crate::agent::review_visual::Batch>>,
    /// 当前任务待办清单 (Todo items)
    pub todo_list: Vec<TodoItem>,
    /// 复杂审查、诊断或研究任务的可审计完成契约；普通任务保持 None。
    #[serde(default)]
    pub review_contract: Option<ReviewContract>,
    /// 目标块状态机与管理器（粗粒度任务单元）
    #[serde(default)]
    pub block_manager: crate::agent::target_block::BlockManager,
    /// 最近一批真实写入的验证状态；每次新的成功写入都会自动清空。
    #[serde(default)]
    pub change_verification: Option<ChangeVerification>,
    /// 全局阶段进度与策略宏观摘要 (~100 tokens，每轮更新)
    pub progress_summary: String,
    /// 活跃资源作用域契约；独立于历史压缩，持续投影到每轮上下文。
    #[serde(default)]
    pub resource_scope: ResourceScopeContract,
    /// 项目受管文件清单与可操作路径边界契约（会话入口一次定型、epoch 内不变
    /// → 挂在 M1 后静态前缀吃缓存；此前放尾部状态卡导致 Minimal 档整段丢失
    /// 且每步全价重发 ~1.9KB 静态散文）
    #[serde(default)]
    pub project_resource_manifest: Option<String>,
    /// 路径边界速记：尾部状态卡保留的一行指针（任何档位渲染），完整契约在
    /// 前缀；保留决策时可见性的同时把静态散文从全价尾部挪走。
    #[serde(default)]
    pub path_scope_pointer: Option<String>,
    /// 当前纪元（Epoch）锁定的 M0 顶层系统提示词基线（保住跨轮次长前缀缓存）
    #[serde(default)]
    pub epoch_system_prompt: Option<String>,
    /// 入口重新组装的系统提示词，仅在真正归档历史后替换前缀，恢复时重新构建。
    #[serde(skip)]
    pub(crate) next_epoch_system_prompt: Option<String>,
    /// 服务端回传的最近一次完整 Agent prompt tokens（总口径：system+goal+历史+尾部）。
    /// 它必须与同一完整请求发送时的历史估算快照成对使用；隔离 JSON 修复请求
    /// 不覆盖这组基线，避免将短修复 prompt 误用于下一次完整上下文的水位校准。
    #[serde(default)]
    pub last_reported_prompt_tokens: Option<usize>,
    /// 与 `last_reported_prompt_tokens` 同一完整请求发送时的历史保守估算。
    /// 下次水位只追加 `当前历史 - 此快照` 的正向增量，不再反扣本地静态段或
    /// 依赖固定单步余量。
    #[serde(default)]
    pub last_reported_history_estimate_tokens: Option<usize>,
    /// 同一请求静态区与尾部的估算，校准时补入后续增长。
    #[serde(default)]
    pub last_reported_fixed_tokens: Option<usize>,
    /// 已事件化写入历史的进度摘要全文（write-once）：变化才追加完整版进
    /// 历史，尾部状态卡此后只携带首行摘要+版本指针，削减每轮全量重发。
    #[serde(default)]
    pub last_persisted_summary: Option<String>,
    /// 当前执行器的固定环节说明。每次入口按实际配置重建，审查子执行器使用专属说明。
    #[serde(skip)]
    pub(crate) stage_notice: Option<String>,
    /// 写入后验证的完整规则文案是否已作为一次性历史事件注入。
    /// 事件化后尾部只投影一行待闭合状态；压缩清空历史时重置以便重发。
    #[serde(default)]
    pub verification_rules_emitted: bool,
    /// 审查契约的闭合规则文案是否已作为一次性历史事件注入。
    #[serde(default)]
    pub contract_rules_emitted: bool,
    /// 进度摘要的历史事件版本号。
    #[serde(default)]
    pub persisted_summary_revision: u64,
    /// 外部独立任务数据区目录引用 (轻量 schema 与行数，完整数据行在 SQLite)
    #[serde(default)]
    pub task_resources: Vec<TaskResourceRef>,
    /// 结构化路由信号：最近一次工具步骤是否失败（宿主按 DispatchResult 写入，
    /// 替代对反馈文本里 ❌ 字符串的脆弱匹配）。
    #[serde(default)]
    pub last_step_failed: bool,
    /// 结构化路由信号：连续失败步数（成功步清零）。供路由的难度打分与升维决策使用。
    #[serde(default)]
    pub consecutive_failures: u32,
    /// 取证台账（事实投影）：本 run 已执行的读取/列目录/检索/句柄回查，
    /// 键 = "形态|目标|范围"。跨压缩保留（压缩只动 turns_history）——
    /// 正是脱水后模型最需要的「读过什么、去哪取回」索引。
    #[serde(default)]
    pub evidence_ledger: BTreeMap<String, EvidenceReceiptEntry>,
    /// 当前步号（宿主每步规划前写入；状态卡遥测与回执记账共用此口径，
    /// 与 run_trace 步骤 id、避坑台账 Step N 同基准）。
    #[serde(default)]
    pub current_step_id: usize,
    /// 新主任务的分阶段进展提示。恢复、子任务和审查不继承。
    #[serde(skip)]
    pub(crate) new_main_task: bool,
    /// 本 run 累计 LLM 用量（含被门禁打回的步骤；随 checkpoint 持久化，
    /// 崩溃恢复后继续累计，比重启即零的局部变量口径更真）。
    #[serde(default)]
    pub run_prompt_tokens: u64,
    #[serde(default)]
    pub run_completion_tokens: u64,
    /// 连续批量派发未成功计数（仅用于建议）
    #[serde(default)]
    pub consecutive_batch_dispatch_errors: usize,
    /// wait_jobs 同批连等计数：同一 job 集合连续等待时窗口自适应放大——
    /// 实测单场 21 次 wait_jobs×45s 纯轮询，每圈烧一整次 LLM 往返。
    /// 键 = 排序后的 job_ids 串；换批即清零。
    #[serde(default)]
    pub wait_jobs_streak: u32,
    #[serde(default)]
    pub wait_jobs_last_key: String,
    /// 旧检查点的批量冷却值；恢复后清除，不再阻止派发
    #[serde(default)]
    pub batch_dispatch_circuit_breaker_remaining: usize,
    /// 当前最新一次工具执行的环境观测结果 (Observation)
    pub current_observation: String,

    // ════════════════════════════════════════════════════════════════════
    // ⚙️ 4. 运行时调度元数据 (Runtime Metadata)
    // ════════════════════════════════════════════════════════════════════
    pub active_tool: Option<String>,
    /// 尾部轻量可用工具快速索引（~50 tokens，紧邻模型输出端强化注意力防幻觉）
    #[serde(default)]
    pub compact_tools_index: Option<String>,
    pub carry_memories: bool,
    /// 当前任务所用模型的上下文窗口（tokens）
    #[serde(default)]
    pub context_window_tokens: usize,
    /// 同一历史可能交给不同档位，每对为该档位的 (窗口, 请求输出上限)。入口重新解析。
    #[serde(skip)]
    pub(crate) route_limits: Vec<(usize, usize)>,
    /// 首次交接请求可能临时改走较小的角色或视觉窗口。仅本次投影使用。
    #[serde(skip)]
    pub(crate) handoff_route: Option<(usize, usize)>,
    /// 已加载并写入历史的工具手册集合（字典序 BTreeSet 保证确定性序列化）
    #[serde(default)]
    pub fetched_tools: BTreeSet<String>,
    /// 沿用历史序列化位置保存状态卡设置，压缩预算由运行时推导。
    #[serde(default)]
    pub budget_config: crate::agent::context::budget::ContextBudgetConfig,
    /// 压缩引擎专用 LLM 配置（运行时注入，不参与 checkpoint 序列化）
    #[serde(skip)]
    pub compaction_model_config: Option<ModelConfig>,
    /// 方案门禁状态投影（每轮由 checkpoint 重算注入，瞬态，不序列化）
    #[serde(skip)]
    pub plan_gate: Option<PlanGateProjection>,
}

impl SandwichContext {
    pub(crate) fn queue_claim_chat_id(&mut self, id: String) {
        if !id.is_empty() && !self.pending_claim_chat_ids.iter().any(|existing| existing == &id) {
            self.pending_claim_chat_ids.push(id);
        }
    }

    pub(crate) fn acknowledge_chat(
        &mut self,
        cursor: Option<crate::agent::conversation::ConversationCursor>,
    ) {
        if let Some(cursor) = cursor {
            self.queue_claim_chat_id(cursor.id.clone());
            self.acknowledged_chat_ids.insert(cursor.id);
        }
    }

    pub fn new(system_prompt: String, user_goal: String) -> Self {
        Self {
            last_execution_model: None,
            last_execution_model_name: None,
            last_request_usage: None,
            last_parent_request_prefix: None,
            inherited_final_review_prefix: None,
            delegated_context: None,
            system_prompt,
            active_role_context: String::new(),
            current_goal: user_goal.clone(),
            history_task_id: new_history_task_id(),
            user_goal,

            memories: BTreeMap::new(),
            failed_attempts: Vec::new(),
            side_effects: Vec::new(),
            shell_probe_pre_dirty: None,
            shell_probe_pre_dirty_paths: None,
            shell_probe_pre_head: None,
            shell_probe_pre_stash_count: None,
            shell_touched_paths: Vec::new(),
            written_file_digests: std::collections::BTreeMap::new(),
            git_dirty_lost: Vec::new(),
            inherited_side_effects_count: 0,
            pending_view_images: Vec::new(),
            review_images: None,
            todo_list: Vec::new(),
            review_contract: None,
            block_manager: crate::agent::target_block::BlockManager::new(),
            change_verification: None,
            turns_history: Vec::new(),
            receipt_refs: Default::default(),
            pending_handoffs: Vec::new(),
            goal_history_slots: Vec::new(),
            dispatch_id: None,
            image_observations: BTreeMap::new(),
            conversation_cursor: None,
            acknowledged_chat_ids: BTreeSet::new(),
            pending_claim_chat_ids: Vec::new(),
            current_observation: String::new(),
            progress_summary: String::new(),
            plan_state: PlanState::new(),
            resource_scope: ResourceScopeContract::default(),
            project_resource_manifest: None,
            path_scope_pointer: None,
            epoch_system_prompt: None,
            next_epoch_system_prompt: None,
            last_reported_prompt_tokens: None,
            last_persisted_summary: None,
            stage_notice: None,
            verification_rules_emitted: false,
            contract_rules_emitted: false,
            persisted_summary_revision: 0,
            last_reported_history_estimate_tokens: None,
            last_reported_fixed_tokens: None,
            task_resources: Vec::new(),
            last_step_failed: false,
            consecutive_failures: 0,
            evidence_ledger: BTreeMap::new(),
            current_step_id: 0,
            new_main_task: false,
            run_prompt_tokens: 0,
            run_completion_tokens: 0,
            consecutive_batch_dispatch_errors: 0,
            wait_jobs_streak: 0,
            wait_jobs_last_key: String::new(),
            batch_dispatch_circuit_breaker_remaining: 0,
            active_tool: None,
            compact_tools_index: None,
            active_tool_detail: String::new(),
            carry_memories: false,
            context_window_tokens: 0,
            route_limits: Vec::new(),
            handoff_route: None,
            fetched_tools: BTreeSet::new(),
            budget_config: crate::agent::context::budget::ContextBudgetConfig::default(),
            compaction_model_config: None,
            plan_gate: None,
        }
    }

    /// 当前轮次的任务目标：`current_goal` 非空时优先，旧 checkpoint 无此字段
    /// 时回退 M1 锚点 `user_goal`（旧数据二者本就一致，语义等价）。
    /// 终审/阶段审查/方案门等需要"本任务是什么"的判定一律走此访问器，
    /// 禁止直接读 `user_goal`——那是跨轮冻结的 M1 前缀缓存锚点。
    pub fn effective_goal(&self) -> &str {
        if self.current_goal.is_empty() {
            &self.user_goal
        } else {
            &self.current_goal
        }
    }

    /// 宿主在每个工具步骤收尾后调用：结构化记录成功/失败，供路由难度打分使用。
    pub fn record_step_outcome(&mut self, success: bool) {
        self.last_step_failed = !success;
        if success {
            self.consecutive_failures = 0;
        } else {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        }
    }

    /// 连续批量派发未成功时建议缩小批次，不将历史失败当作新批次无效的依据。
    pub fn record_batch_dispatch_outcome(&mut self, success: bool) -> Option<String> {
        self.batch_dispatch_circuit_breaker_remaining = 0;
        if success {
            self.consecutive_batch_dispatch_errors = 0;
            return None;
        }
        self.consecutive_batch_dispatch_errors = self.consecutive_batch_dispatch_errors.saturating_add(1);
        (self.consecutive_batch_dispatch_errors == 2).then(||
            "【批量派发提示】最近两批均未成功启动任务。建议核对各项错误，必要时缩小批次或单独派发；修正后的批次仍可立即执行。".into())
    }

    /// 获取当前活跃的目标块
    pub fn active_target_block(&self) -> Option<&crate::agent::target_block::TargetBlock> {
        self.block_manager.active_block()
    }

    /// 获取当前活跃的目标块可变引用
    pub fn active_target_block_mut(&mut self) -> Option<&mut crate::agent::target_block::TargetBlock> {
        self.block_manager.active_block_mut()
    }

    /// 旧检查点可能带有批量冷却值；恢复时清除并提示，不拒绝当前批次。
    pub fn batch_dispatch_notice(&mut self, has_dispatches: bool) -> Option<String> {
        let previous = std::mem::take(&mut self.batch_dispatch_circuit_breaker_remaining);
        (has_dispatches && previous > 0).then(||
            "【批量派发提示】历史检查点带有批量冷却记录，已清除；本次仅按当前参数、权限与并发容量校验。".into())
    }

    /// 读取窗口参数 → 紧凑展示标签：L1-150 / head=N / tail=N / offset+limit / 整读。
    fn receipt_window_label(params: &Value) -> String {
        let num = |k: &str| {
            params.get(k).and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            })
        };
        let start = num("start_line").or_else(|| num("startLine"));
        let end = num("end_line").or_else(|| num("endLine"));
        match (start, end) {
            (Some(s), Some(e)) => return format!("L{}-{}", s, e),
            (Some(s), None) => return format!("L{}-", s),
            (None, Some(e)) => return format!("L1-{}", e),
            _ => {}
        }
        if let Some(h) = num("head") {
            return format!("head={}", h);
        }
        if let Some(t) = num("tail") {
            return format!("tail={}", t);
        }
        if let (Some(o), Some(l)) = (num("offset"), num("limit")) {
            return format!("offset={}+{}", o, l);
        }
        "整读".to_string()
    }

    /// 取证成功后记一条展示回执（纯事实投影，不拦截、不评判证据是否足够）。
    /// 覆盖：读文件 / 列目录 / 检索 / 句柄回查；写操作与其余工具忽略——
    /// 写入归副作用台账管辖，语义不同源。
    pub fn note_evidence_receipt(
        &mut self,
        step_id: usize,
        instruction: &crate::agent::types::AgentInstruction,
        output_id: &str,
    ) {
        let tool_raw = instruction.get_tool().to_lowercase();
        let tool = tool_raw.rsplit('/').next().unwrap_or(&tool_raw);
        let params = instruction.get_params();
        // 与 dispatcher 同一归一口径：action 缺省或等于工具名时取 params.action
        let mut action = instruction.get_action().to_lowercase();
        if action == tool || action.is_empty() {
            if let Some(act) = params.get("action").and_then(|v| v.as_str()) {
                action = act.to_lowercase();
            }
        }
        let str_param = |keys: &[&str]| -> Option<String> {
            keys.iter()
                .find_map(|k| params.get(*k).and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        };

        const READ_TOOLS: &[&str] = &[
            "read_text_file", "read_file", "get_file_content", "get_code_snippet",
        ];
        let (kind, target, detail): (&str, String, String) = if tool == "local_file" {
            let Some(path) = str_param(&["path", "filePath", "file_path"]) else {
                return;
            };
            if action.starts_with("list") {
                let depth = params
                    .get("depth")
                    .map(|v| format!("depth={}", v))
                    .unwrap_or_default();
                ("list", path, depth)
            } else if action.starts_with("read") || action == tool {
                // 白名单：只认 read 与缺省同名形态（实弹里 action="local_file"
                // 且带行窗参数的就是读）；write/edit/delete/move 等一律不记
                ("read", path, Self::receipt_window_label(&params))
            } else {
                return;
            }
        } else if READ_TOOLS.iter().any(|t| tool.contains(t)) {
            let Some(path) = str_param(&["path", "filePath", "file_path"]) else {
                return;
            };
            ("read", path, Self::receipt_window_label(&params))
        } else if tool.contains("search") {
            let Some(query) = str_param(&["query", "pattern", "keyword"]) else {
                return;
            };
            let scope =
                str_param(&["path", "scope", "directory"]).unwrap_or_else(|| ".".to_string());
            let q: String = query.chars().take(60).collect();
            ("search", q, format!("@ {}", scope))
        } else if tool == "get_step_output"
            || (tool == "task_store" && action.contains("output"))
        {
            let Some(oid) = str_param(&["output_id", "id", "resource_id"]) else {
                return;
            };
            ("retrieve", oid, String::new())
        } else {
            return;
        };

        let key = format!("{}|{}|{}", kind, target, detail);
        let entry = self
            .evidence_ledger
            .entry(key)
            .or_insert(EvidenceReceiptEntry {
                count: 0,
                first_step: step_id,
                last_step: step_id,
                output_id: None,
                branch_id: None,
            });
        entry.count = entry.count.saturating_add(1);
        entry.last_step = step_id;
        if entry.first_step > step_id {
            entry.first_step = step_id;
        }
        if !output_id.is_empty() {
            entry.output_id = Some(output_id.to_string());
            entry.branch_id = None;
        }
    }

    pub fn active_plan_id(&self) -> Option<&str> {
        self.plan_state.active_id.as_deref()
    }

    pub fn active_plan_title(&self) -> Option<&str> {
        self.plan_state.active_title.as_deref()
    }

    pub fn resolve_plan(&mut self, instruction: &AgentInstruction) -> (String, String) {
        self.ensure_plan(instruction)
    }

    pub fn ensure_plan(&mut self, instruction: &AgentInstruction) -> (String, String) {
        let requested_id = instruction
            .plan_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let requested_title = instruction
            .plan_title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let is_new_plan = instruction.new_plan.unwrap_or(false);
        let default_title = self.effective_goal().to_string();

        self.plan_state.resolve_plan_explicit(
            requested_id,
            requested_title,
            is_new_plan,
            &default_title,
        )
    }

    pub fn set_task_resources(&mut self, resources: Vec<TaskResourceRef>) {
        self.task_resources = resources;
    }

    pub fn update_memory(&mut self, key: String, value: String) -> Result<(), &'static str> {
        crate::agent::context::memory::MemoryManager::is_safe_memory(&key, &value)?;
        crate::agent::context::memory::MemoryManager::check_capacity(
            self.memories.len(),
            &key,
            &self.memories,
        )?;
        self.memories.insert(key, value);
        Ok(())
    }

    pub fn update_memories(
        &mut self,
        updates: Vec<crate::agent::types::MemoryItem>,
    ) -> Vec<String> {
        let mut rejections = Vec::new();
        for item in updates {
            if let Err(reason) =
                crate::agent::context::memory::MemoryManager::is_safe_memory(&item.key, &item.value)
            {
                println!("⚠️ 记忆项写入被安全拦截: {} (key: '{}')", reason, item.key);
                rejections.push(format!("记忆项 '{}' 未保存: {}", item.key, reason));
                continue;
            }
            if let Err(reason) = crate::agent::context::memory::MemoryManager::check_capacity(
                self.memories.len(),
                &item.key,
                &self.memories,
            ) {
                println!("⚠️ 记忆项容量拦截: {} (key: '{}')", reason, item.key);
                rejections.push(format!("记忆项 '{}' 未保存: {}", item.key, reason));
                continue;
            }
            self.memories.insert(item.key, item.value);
        }
        rejections
    }

    fn failed_attempt_params_fingerprint(params: &serde_json::Value) -> String {
        crate::agent::context::determinism::sha256_hex(&crate::agent::context::determinism::canonical_json(params.clone()))
    }

    pub fn record_failed_attempt(
        &mut self,
        step_id: usize,
        tool: String,
        action: String,
        params: &serde_json::Value,
        error_summary: String,
        output_id: Option<String>,
    ) {
        let params_fingerprint = Self::failed_attempt_params_fingerprint(params);
        let short_error: String = error_summary.chars().take(160).collect();
        if let Some(existing) = self.failed_attempts.iter_mut().rev().find(|attempt| {
            attempt.step_id == step_id
                && attempt.tool.eq_ignore_ascii_case(&tool)
                && attempt.action.eq_ignore_ascii_case(&action)
                && attempt.params_fingerprint == params_fingerprint
        }) {
            existing.error_summary = short_error;
            if output_id.is_some() {
                existing.output_id = output_id;
            }
            return;
        }
        self.failed_attempts.push(FailedAttempt {
            step_id,
            tool,
            action,
            params_fingerprint,
            error_summary: short_error,
            output_id,
        });
        if self.failed_attempts.len() > 6 {
            self.failed_attempts.remove(0);
        }
    }

    pub fn record_side_effect(&mut self, step_id: usize, tool: String, description: String) {
        self.record_side_effect_with_paths(step_id, tool, description, Vec::new());
    }

    pub fn record_side_effect_with_paths(
        &mut self,
        step_id: usize,
        tool: String,
        description: String,
        affected_paths: Vec<String>,
    ) {
        // 旧验证只能覆盖其前已知的写入；新的真实写入必须重新验证或豁免。
        self.change_verification = None;
        self.side_effects.push(SideEffectRecord {
            step_id,
            tool,
            description,
            timestamp: chrono::Utc::now().to_rfc3339(),
            affected_paths,
            model_report: None,
        });
    }

    /// 检查本轮（自 inherited_side_effects_count 之后）发生的真实写入，是否全部为纯 UI 界面或静态文档改动
    pub fn is_only_ui_or_doc_side_effects(&self) -> bool {
        let new_effects = if self.side_effects.len() > self.inherited_side_effects_count {
            &self.side_effects[self.inherited_side_effects_count..]
        } else {
            return false;
        };
        if new_effects.is_empty() {
            return false;
        }
        let mut all_paths = Vec::new();
        for effect in new_effects {
            if effect.affected_paths.is_empty() {
                return false;
            }
            all_paths.extend(effect.affected_paths.clone());
        }
        crate::agent::change_verification::are_all_paths_ui_or_doc(&all_paths)
    }

    pub(crate) fn current_effects(&self) -> &[SideEffectRecord] {
        self.side_effects.get(self.inherited_side_effects_count..).unwrap_or_default()
    }

    pub fn new_affected_paths(&self) -> Vec<String> {
        if self.side_effects.len() <= self.inherited_side_effects_count {
            return Vec::new();
        }
        let mut paths = Vec::new();
        for effect in &self.side_effects[self.inherited_side_effects_count..] {
            paths.extend(effect.affected_paths.clone());
        }
        paths
    }

    pub fn inferred_verification_command(&self) -> Option<String> {
        let paths = self.new_affected_paths();
        if paths.is_empty() {
            return None;
        }
        crate::agent::change_verification::infer_adaptive_verification_command(&paths)
    }

    pub fn has_inferrable_verification_command(&self) -> bool {
        self.inferred_verification_command().is_some()
    }

    pub fn update_observation(&mut self, obs: String) {
        self.current_observation = obs;
    }

    /// 注入截图/图片反馈信息 (多模态)
    pub fn add_image_feedback(&mut self, text: &str, base64_image: &str) {
        let url = if base64_image.starts_with("data:") {
            base64_image.to_string()
        } else {
            format!("data:image/jpeg;base64,{}", base64_image)
        };
        let msg = ChatMessage {
            role: "user".to_string(),
            content: json!([
                { "type": "text", "text": text },
                {
                    "type": "image_url",
                    "image_url": {
                        "url": url
                    }
                }
            ]),
        };
        self.turns_history.push(msg);
    }

    /// 注入 AI 原始输出记录（用于保存失败时的错误输出，避免 AI 失忆死循环）
    pub fn add_assistant_raw_message(&mut self, text: &str) {
        let msg = ChatMessage {
            role: "assistant".to_string(),
            content: json!(text),
        };
        self.turns_history.push(msg);
    }

    /// 中性宿主反馈：状态通知或真实验证结果，不附加 JSON 格式错误指控。
    /// 每条有界；契约验证逐义务注入，足以保留各自的命令、目录与诊断摘录。
    pub fn add_host_feedback(&mut self, text: &str) {
        let text = if text.chars().count() > 8000 {
            let head: String = text.chars().take(5000).collect();
            let tail: String = text.chars().rev().take(2000).collect::<String>().chars().rev().collect();
            format!("{}\n[宿主反馈较长，已截断中间 {} 字符]\n{}", head, text.chars().count() - 7000, tail)
        } else {
            text.to_string()
        };
        self.turns_history.push(ChatMessage {
            role: "user".to_string(),
            content: json!(format!("【宿主反馈】\n{}", text)),
        });
    }

    /// 仅在模型未返回合法指令时要求修正格式。
    pub fn add_error_feedback(&mut self, error_msg: &str) {
        self.append_failure(error_msg, true, "");
    }

    pub(crate) fn add_execution_failure(&mut self, error_msg: &str) {
        self.append_failure(error_msg, false, "");
    }

    /// 仅用于本步内的中间尝试。结束本步的调用由主循环统一记录。
    pub(crate) fn add_retry_failure(&mut self, instruction: &AgentInstruction, error_msg: &str, id: &str, step_id: usize) {
        self.append_history_action(instruction, id);
        if instruction.parallel.is_some() && !id.is_empty() {
            let report = error_msg.strip_prefix("【❌ 执行失败】: ").unwrap_or(error_msg);
            if let Some(text) = self.parallel_receipt(report, id, step_id) {
                self.push_receipt(text, id);
                self.maybe_compact_history();
                return;
            }
        }
        self.append_failure(error_msg, false, id);
    }

    fn append_failure(&mut self, error_msg: &str, invalid_instruction: bool, id: &str) {
        let trimmed_msg = if error_msg.chars().count() > 3000 {
            let head: String = error_msg.chars().take(1500).collect();
            let tail: String = error_msg
                .chars()
                .rev()
                .take(1000)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("{}\n\n... [⚠️ 错误详情较长，已截断中间 {} 字符。请重点依据上述错误原因与最后输出进行修正] ...\n\n{}", head, error_msg.chars().count() - 2500, tail)
        } else {
            error_msg.to_string()
        };

        let text = if invalid_instruction {
            format!("【指令格式错误】\n{trimmed_msg}")
        } else {
            format!("【工具执行失败】\n{trimmed_msg}")
        };
        self.push_receipt(text, id);
    }

    /// 检查历史流或当前会话中是否已注入过同一份工具/插件手册。
    ///
    /// MCP 服务目录只说明可用能力，不等同于任一子工具的 JSON Schema。
    /// 因此 `remote-http-mcp` 与 `remote-http-mcp/read_text_file` 必须按不同键去重：
    /// 前者可防止重复注入整个服务目录，后者则允许在首次调用失败时追加一次精确参数契约。
    /// 更新全局进度摘要；内容变化时把完整版作为 write-once 历史事件追加。
    /// 状态卡尾部此后只携带首行摘要+版本指针（见 assembler），实测该块
    /// 占状态卡 ~86% 体积且 18 轮仅变化 3 次，事件化收益显著。
    pub fn set_progress_summary(&mut self, summary: &str) {
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            self.progress_summary = summary.to_string();
            return;
        }
        let unchanged = self.last_persisted_summary.as_deref() == Some(trimmed);
        if !unchanged {
            self.persisted_summary_revision = self.persisted_summary_revision.saturating_add(1);
            self.turns_history.push(ChatMessage {
                role: "user".to_string(),
                content: serde_json::json!(format!(
                    "【全局进度与策略摘要 v{}（write-once 历史事件，后续轮次以此为准）】\n{}",
                    self.persisted_summary_revision, trimmed
                )),
            });
            self.last_persisted_summary = Some(trimmed.to_string());
        }
        self.progress_summary = trimmed.to_string();
    }

    /// 只与最近一次配置比对，配置改回旧值或历史被压缩后仍须补发。
    pub(crate) fn ensure_stage_notice(&mut self) {
        let Some(notice) = self.stage_notice.as_deref() else { return };
        let last = self.turns_history.iter().rev()
            .filter(|m| m.role == "user")
            .filter_map(|m| m.content.as_str()?.strip_prefix("【宿主反馈】\n"))
            .find(|s| s.starts_with("【宿主固定环节配置】"));
        if last != Some(notice) {
            self.turns_history.push(ChatMessage {
                role: "user".into(),
                content: json!(format!("【宿主反馈】\n{notice}")),
            });
        }
    }

    /// 规则文案事件化（write-once）：门禁类固定说明只在首次激活时作为
    /// 历史事件注入一次，此后进缓存前缀；尾部状态卡只投影动态状态行。
    /// 每步 LLM 调用前由 call_llm_phase reconcile——首次激活、会话恢复
    /// 缺事件、压缩排空后（标志位被重置）三种场景在同一点补齐。
    /// 未走该路径的调用方保持旧行为：尾部照常渲染完整规则文案。
    pub fn ensure_rule_events(&mut self) {
        self.ensure_stage_notice();
        // 写入后验证：存在待闭合写入时才需要完整闭合规则
        let verification_pending = crate::agent::change_verification::change_verification_blocker(
            self.current_effects().len(),
            self.change_verification.as_ref(),
        )
        .is_some();
        if verification_pending && !self.verification_rules_emitted {
            self.append_rule_once(
                "【写入后验证规则卡（一次性历史事件，后续轮次以此为准）】",
                crate::agent::context::render::VERIFICATION_RULES_TEXT,
            );
            self.verification_rules_emitted = true;
        }
        // 审查契约：契约存在时注入一次闭合规则
        if self.review_contract.is_some() && !self.contract_rules_emitted {
            self.append_rule_once(
                "【审查契约规则卡（一次性历史事件，后续轮次以此为准）】",
                crate::agent::context::render::CONTRACT_RULES_TEXT,
            );
            self.contract_rules_emitted = true;
        }
    }

    fn append_rule_once(&mut self, header: &str, body: &str) {
        // 恢复与压缩会重置标记，受保护的近期历史仍可能保留整张卡。
        let text = format!("{header}\n{body}");
        if !self.turns_history.iter().any(|m| m.role == "user" && m.content.as_str() == Some(&text)) {
            self.turns_history.push(ChatMessage {
                role: "user".into(),
                content: serde_json::json!(text),
            });
        }
    }

    pub fn has_tool_manual(&self, tool_key: &str) -> bool {
        let clean_key = tool_key.trim();
        if clean_key.is_empty() {
            return false;
        }
        if self.fetched_tools.contains(clean_key) {
            return true;
        }
        let header = format!("【工具/Skill 操作手册: {}】", clean_key);
        self.turns_history.iter().any(|m| match &m.content {
            serde_json::Value::String(s) => m.role == "user" && s.starts_with(&header),
            _ => false,
        })
    }

    /// 从已有的历史消息流水中反向扫描并同步已加载的手册集合（防止会话续接或重跑时重复注入 20k 文档）
    pub fn sync_fetched_tools_from_history(&mut self) {
        for msg in &self.turns_history {
            if msg.role != "user" {
                continue;
            }
            if let Some((key, _)) = msg.content.as_str()
                .and_then(|s| s.strip_prefix("【工具/Skill 操作手册: "))
                .and_then(|s| s.split_once('】'))
            {
                if !key.trim().is_empty() {
                    self.fetched_tools.insert(key.trim().to_owned());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod evidence_tests;
