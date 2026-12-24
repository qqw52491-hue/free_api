// ReviewScorecard 由 Rust 端 ts-rs 生成，唯一事实源：src-tauri/src/agent/child_reviewer.rs
// 同步方式：npm run sync:types（cargo test -- export_bindings 后拷贝到 src/types/generated/）
export type { ReviewScorecard } from "../../types/generated/ReviewScorecard";
import type { ReviewScorecard } from "../../types/generated/ReviewScorecard";

export interface ParsedAttachment {
    file_name: string;
    file_path: string;
    size_bytes: number;
    content_type: string;
    prompt_text: string;
    image_data_url?: string | null;
    raw_preview?: string | null;
    is_pasted_snippet?: boolean;
    /** 落盘失败标记：附件仅以内存数据随本条消息发送，历史记录中无法按路径回显 */
    upload_failed?: boolean;
}

export interface AgentModelOption {
    id: string;
    name: string;
    display_name: string;
    platform_id: string;
    platform_name: string;
}

export type AgentRunState =
    | "idle"
    | "preparing"
    | "planning"
    | "executing"
    | "waiting_for_human"
    | "recovering"
    | "finalizing"
    | "succeeded"
    | "failed"
    | "cancelled";

export type PlanExecutionMode = "auto" | "cross_review" | "plan_approval";

export type AgentTimelineKind = "system" | "planning" | "tool" | "success" | "error" | "human" | "recovery";
export type AgentToolStatus = "running" | "succeeded" | "failed" | "pending" | "challenged";
export type AgentDetailSection = "params" | "result";

export interface AgentRunStateMeta {
    label: string;
    category: string;
    description: string;
}

export interface AgentTokenUsage {
    prompt_tokens: number;
    completion_tokens: number;
    total_tokens: number;
    cached_tokens?: number;
    cache_hit_rate?: number;
    context_window: number;
    usage_percent: number;
    ttft_ms?: number;
    total_duration_ms?: number;
    tokens_per_second?: number;
}

export interface AgentSessionTelemetry {
    stepCount: number;
    completedToolCount: number;
    failedToolCount: number;
    elapsedLabel: string;
    actionPhase?: string;
    lastTtftMs?: number;
    lastToolDurationMs?: number;
    totalToolDurationMs: number;
    tokensPerSecond?: number;
    promptTokens: number;
    completionTokens: number;
    totalTokens: number;
    cachedTokens: number;
    cacheHitRate?: number;
    contextWindow: number;
    contextUsagePercent: number;
}
export type AgentHumanFormKind = "single_select" | "multi_select" | "confirm" | "file_picker" | "text" | "custom_html" | "plan_approval" | "gate_intervention" | "stage_review_arbitration" | "manual_final_review_finding" | "final_review_takeover";
export interface AgentHumanFormOption {
    id: string;
    label: string;
    description?: string;
}
export interface AgentHumanForm {
    kind: AgentHumanFormKind;
    requestId?: string;
    title: string;
    description?: string;
    placeholder?: string;
    options: AgentHumanFormOption[];
    defaultValue?: string | string[] | boolean;
    html?: string;
}

/** 一次人工干预应答的记录：回答内容 + 应答时刻 + 触发它的步骤快照 */
export interface AgentHumanIntervention {
    message: string;
    timestamp: number;
    messageId?: string;
    /** 发起本次 ask_human 挂起的步骤 id（agent_paused 时快照），供时间线把答复回填进步骤内 */
    stepId?: string;
    /** 挂起时向用户展示的提问原文（pauseReason 快照），供标记行内联"问→答"上下文 */
    question?: string;
}

export interface AgentToolCall {
    name: string;
    action: string;
    source: "内部" | "MCP";
    status: AgentToolStatus;
    durationMs?: number;
    params?: unknown;
    result?: unknown;
    rawParams?: unknown;
    rawResult?: unknown;
}

export interface AgentSubAction {
    id: string;
    actionId: number;
    title: string;
    explanation?: string;
    reflection?: string;
    icon?: string;
    tool: string;
    action: string;
    source: "内部" | "MCP";
    status: AgentToolStatus;
    durationMs?: number;
    params?: unknown;
    result?: unknown;
    rawParams?: unknown;
    rawResult?: unknown;
    timestamp: number;
}

export interface AgentMilestoneGoal {
    id: string;
    goalId: number;
    title: string;
    status: AgentToolStatus;
    subActions: AgentSubAction[];
    expanded?: boolean;
}

export interface AgentStepMetrics {
    promptTokens?: number;
    completionTokens?: number;
    totalTokens?: number;
    cachedTokens?: number;
    cacheHitRate?: number;
    tokensPerSecond?: number;
    ttftMs?: number;
    thinkingDurationMs?: number;
    toolDurationMs?: number;
    totalDurationMs?: number;
}

/** 工具直供的结构化视图（kind 判别联合）：有值时渲染类型化卡片，无值回退文本启发式 */
export interface SearchToolView {
    kind: "search";
    query: string;
    resolved_root?: string | null;
    total_hits: number;
    truncated: boolean;
    hits: Array<{ kind?: string; path: string; snippet?: string }>;
    notes?: string[];
    errors?: string[];
}

export interface SearchCacheToolView {
    kind: "search-cache";
    step_id: number;
    output_id?: string | null;
    total_hits: number;
    top_paths: string[];
}

export interface ReadToolView {
    kind: "read";
    path: string;
    start_line: number;
    end_line: number;
    total_lines: number;
    preview?: string;
    preview_truncated?: boolean;
}

export interface DiffToolView {
    ranges?: Array<{ index: number; start_line: number; end_line: number }>;
    kind: "diff";
    path: string;
    start_line: number;
    end_line: number;
    removed_lines: string[];
    added_lines: string[];
    removed_total?: number;
    added_total?: number;
    truncated?: boolean;
}

export interface WriteToolView {
    kind: "write";
    path: string;
    size_bytes: number;
    is_tmp?: boolean;
}

export interface TerminalToolView {
    kind: "terminal";
    outcome?: string;
    exit_scope?: "shell_process";
    verification_status?: "not_assessed";
    status_note?: string;
    command: string;
    cwd?: string;
    exit_code: number;
    duration_ms?: number;
    truncated?: boolean;
    output_tail?: string;
    spawn_error?: string;
}

export interface HumanReplyToolView {
    kind: "human_reply";
    message_id: string;
}

export type ToolView = SearchToolView | SearchCacheToolView | ReadToolView | DiffToolView | WriteToolView | TerminalToolView | HumanReplyToolView | ({ kind: string } & Record<string, unknown>);

export interface AgentStepItem {
    historyOutput?: {
        sessionId: string;
        runId: string;
        seq: number;
        outputId: string;
        loading?: boolean;
        error?: string;
        value?: string;
    };
    id: string;
    outputId?: string;
    stepId: number;
    description: string;
    planId: string;
    planTitle: string;
    modelTier?: string;
    reflection?: string;
    thought?: string;
    /** 模型推理全文（reasoning stream 落库回放用，不进模型上下文） */
    thinking?: string;
    explanation?: string;
    tool: string;
    action: string;
    source: "内部" | "MCP";
    status: AgentToolStatus;
    /** Confirmed by a successful run completion or its persisted terminal record. */
    deliveryCommitted?: boolean;
    durationMs?: number;
    params?: unknown;
    result?: unknown;
    rawParams?: unknown;
    rawResult?: unknown;
    view?: ToolView;
    metrics?: AgentStepMetrics;
    finding?: string;
    findingKind?: "breakthrough" | "warning" | "milestone" | "summary" | "start" | "blocker" | (string & {});
    timestamp: number;
}

export interface AgentLogEntry {
    id: string;
    message: string;
    level: "info" | "warn" | "error" | "route" | "thought";
    timestamp: number;
}

export interface AgentTimelineItem {
    id: string;
    kind: AgentTimelineKind;
    title: string;
    detail?: string;
    timestamp: number;
    status?: "running" | "succeeded" | "failed";
    tool?: AgentToolCall;
}

export interface AgentTaskResource {
    resourceId: string;
    kind: string;
    label: string;
    rowCount?: number | string;
    status: string;
    summary?: string;
    cursor?: string;
}

export interface AgentTaskRecord {
    key: string;
    data: unknown;
    updatedAt: string;
}

export interface AgentTaskRecordPage {
    resourceId: string;
    records: AgentTaskRecord[];
    offset: number;
    limit: number;
    total: number;
    hasMore: boolean;
}

export interface LlmParseErrorItem {
    stepId: number;
    tryIndex: number;
    error: string;
    rawResponse: string;
    thinkingText?: string;
    timestamp: number;
}

export const AGENT_RUN_STATE_CATALOG: Record<AgentRunState, AgentRunStateMeta> = {
    idle: { label: "Idle", category: "就绪", description: "等待新的任务目标。" },
    preparing: { label: "Preparing", category: "准备", description: "正在初始化会话、模型路由和运行上下文。" },
    planning: { label: "Planning", category: "规划", description: "正在分析目标并生成下一步行动。" },
    executing: { label: "Executing", category: "执行", description: "正在调用工具并处理执行结果。" },
    waiting_for_human: { label: "WaitingForHuman", category: "等待输入", description: "Agent 暂停执行，等待人工确认或补充信息。" },
    recovering: { label: "Recovering", category: "恢复", description: "正在处理异常、重试或恢复任务状态。" },
    finalizing: { label: "Finalizing", category: "收尾", description: "正在整理结果、资源和最终任务状态。" },
    succeeded: { label: "Succeeded", category: "完成", description: "任务已成功结束。" },
    failed: { label: "Failed", category: "失败", description: "任务因错误而结束。" },
    cancelled: { label: "Cancelled", category: "已取消", description: "任务已停止。" },
};

export const AGENT_TASK_PRESETS = [
    { label: "创建笔记", goal: "在桌面创建一个名为 notes.txt 的文件，写入当前日期和时间，然后显示文件内容。" },
    { label: "查看桌面", goal: "列出桌面上所有文件和文件夹，并统计数量。" },
    { label: "磁盘信息", goal: "查看当前磁盘使用情况，以及 CPU 和内存占用信息。" },
    { label: "整理下载", goal: "列出下载文件夹中最近修改的 5 个文件，以及其大小。" },
    { label: "系统信息", goal: "获取系统版本、主机名、当前用户名和 IP 地址。" },
] as const;

export type ContextBudgetMode = "deep_coding" | "cost_saving" | "ultra_fast";

export interface ContextBudgetModeOption {
    id: ContextBudgetMode;
    label: string;
    icon: string;
    tag: string;
    description: string;
    tooltip: string;
}

export const CONTEXT_BUDGET_MODES: ContextBudgetModeOption[] = [
    {
        id: "deep_coding",
        label: "长程",
        icon: "🚀",
        tag: "历史上限 300K",
        description: "长程沉浸 (推荐)",
        tooltip: "历史预算为窗口的 75%，最高 300K。达到预算上限的 85% 时归档（最高档约为 255K），满额配置下归档目标约 35K，优先保留最近约 20K 原文，其余用于摘要和回执索引。系统提示词和状态卡另计，小窗口按比例缩放。",
    },
    {
        id: "cost_saving",
        label: "省流",
        icon: "💰",
        tag: "50% 窗口",
        description: "省流均衡",
        tooltip: "💰 省流均衡模式：50% 窗口 / 75% 触发 / 35% 回落，默认使用精简状态卡",
    },
    {
        id: "ultra_fast",
        label: "极速",
        icon: "🏎️",
        tag: "35% 窗口",
        description: "极致响应",
        tooltip: "🏎️ 极致响应模式：35% 窗口 / 65% 触发 / 25% 回落，默认使用精简状态卡",
    },
];

export type ReasoningEffort = "auto" | "off" | "low" | "medium" | "high";

export type RoutingMode = "rules" | "scored";

/** 尾部状态卡携带量，独立于历史压缩策略。 */
export type StateCardLevel = "auto" | "off" | "minimal" | "full";

export const DEFAULT_STATE_CARD_LEVEL: StateCardLevel = "minimal";

export interface StateCardLevelOption {
    id: StateCardLevel;
    label: string;
    description: string;
}

export const STATE_CARD_LEVELS: StateCardLevelOption[] = [
    { id: "auto", label: "跟随模式", description: "跟随压缩策略，当前三种模式均使用精简卡" },
    { id: "off", label: "极简", description: "保留目标变更、路径边界、契约、验证和审批等必要信息" },
    { id: "minimal", label: "精简", description: "默认档位，另含当前计划、目标块、定位线索和待办" },
    { id: "full", label: "全量", description: "适合需要更多提示的模型，增加失败记录、台账、记忆和资源" },
];

export interface ModelRouting {
    stages?: StageSettings;
    reasoning_effort_version: 2;
    // 缺省允许初始化推荐值，空串表示用户清空了这个槽位。
    pro?: string;
    flash?: string;
    vision?: string;
    pro_reasoning_effort: ReasoningEffort;
    flash_reasoning_effort: ReasoningEffort;
    vision_reasoning_effort: ReasoningEffort;
    context_budget_mode: ContextBudgetMode;
    /** 状态卡携带量覆盖：undefined/"auto" = 跟随预算模式；off/minimal/full = 显式档位 */
    state_card_level?: StateCardLevel;
    /** 路由模式：rules = 规则分流（默认）；scored = 难度打分制 */
    routing_mode: RoutingMode;
    /** 角色档位覆盖：角色 → ""(跟随自动) | "pro"/"flash"/"vision"(档位别名) | 具体模型 UUID */
    role_models: Record<string, string>;
    /** 阶段审查门禁覆盖：undefined/null/"" = 跟随全局默认；"disabled"/"none" = 免审直通；其他 = 角色卡名称 */
    stage_reviewer_override?: string;
    /** 人数选择：方案/终审及适用的阶段审查最多 3 位；保留旧字段名兼容存储。 */
    stage_review_committee?: boolean;
    /** 审查失败时仅尝试此模型；空串/缺省不启用备用 */
    reviewer_backup_model?: string;
    /** 本会话排除/休眠的角色卡名称列表（无需修改全局工坊，即可在当前会话动态启闭某专家） */
    disabled_role_cards?: string[];
}

export interface StageSettings { plan?: boolean; plan_review?: boolean; stage_review?: boolean; final_review?: boolean }
export interface TaskWorkflowSnapshot {
    workspace_moved?: boolean;
    version?: number;
    can_take_over_final_review?: boolean;
    can_disable_stage_review?: boolean;
    manual_final_review_at?: string | null;
    plan_mode?: string | null;
    stages?: StageSettings | null;
    task_review_routing?: { stage_reviewer_override: string | null; stage_review_committee: boolean } | null;
}

export interface RoleCard {
    id: string;
    name: string;
    label: string;
    model_id: string;
    model_locked?: boolean;
    persona_prompt: string;
    scope_hints: string;
    default_test_command: string;
    allowed_kinds: string;
    max_concurrency: number;
    enabled: boolean;
    is_system?: boolean;
    custom_schema?: string;
    focus_domains?: string;
    input_schema?: string;
}

export type WorkerTraceLoader = (id: string) => Promise<{
    goal: string;
    summary: string;
    steps: AgentStepItem[];
} | undefined>;

export interface AgentWorkerStep {
    outputId?: string;
    stepNumber: number;
    title: string;
    tool?: string;
    action?: string;
    status: AgentToolStatus;
    description?: string;
    summary?: string;
    durationMs?: number;
    output?: string;
    view?: ToolView;
    params?: unknown;
    result?: unknown;
    metrics?: AgentStepMetrics;
    fileName?: string;
    lineRange?: string;
    badgeLabel?: string;
    additions?: number;
    deletions?: number;
    isIntercepted?: boolean;
    diffPayload?: string;
    thought?: string;
    timestamp?: number;
}

export interface ContractFieldDef {
    name: string;
    field_type: "string" | "string[]" | "number" | "boolean";
    description: string;
    required?: boolean;
    allowed_values?: string[];
}

export interface ContractSchema {
    fields: ContractFieldDef[];
    strict_closed_set?: boolean;
}

export interface AgentExternalWorker {
    id?: string;
    name: string;
    kind: "codex";
}

export interface AgentWorkerItem {
    id: string;
    /** null means the main run is the recorded parent. */
    parentWorkerId?: string | null;
    waitingForHuman?: boolean;
    externalAgent?: AgentExternalWorker;
    externalWaitReason?: string;
    name: string;
    role: "reviewer" | "coder" | "researcher" | "master" | "worker";
    roleLabel: string;
    model?: string;
    status: AgentToolStatus;
    reviewStopped?: boolean;
    currentStep?: string;
    currentTool?: string;
    progress: number; // 0 - 100
    durationMs?: number;
    startedAt: number;
    thought?: string;
    output?: string;
    // UI-only incremental preview; complete thought/output remain unchanged.
    livePreview?: { text: string; lineKey: number; totalLines: number; streamType: "thinking" | "content" };
    summary?: string;
    findings?: string[];
    scorecard?: ReviewScorecard;
    evidenceRefs?: string[];
    confidence?: string;
    steps?: AgentWorkerStep[];
    extra?: Record<string, any>;
    customSchema?: ContractSchema;
}

export interface AgentTeamState {
    masterStatus: AgentToolStatus;
    activeWorkerCount: number;
    completedWorkerCount: number;
    workers: AgentWorkerItem[];
    masterRunId?: string;
    masterWaitingForHuman?: boolean;
    waitingOn?: readonly AgentTeamWait[];
    waitTargetNames?: ReadonlyMap<string, string>;
    receipts?: ReadonlyMap<string, AgentTeamReceipt>;
}

export interface AgentTeamWait {
    waiter_run_id: string;
    target_ids: string[];
    kind: "jobs" | "inbox";
}

export interface AgentTeamReceipt {
    child_run_id: string;
    parent_run_id?: string;
    execution_status?: string;
    result_available?: boolean;
    collected_at?: string | null;
    finished_at?: string | null;
    summary?: string;
}

export type StageState = "pending" | "running" | "collapsed" | "manual_expanded";

export interface DeliveryEvidenceItem {
    title: string;
    detail: string;
    outputIds: string[];
}

export interface DeliveryFacts {
    /** Optional author-provided appendix, separate from host verification. */
    evidenceItems?: DeliveryEvidenceItem[];
    receipt: string;
    handoff: boolean;
    verification: { status: string; evidence?: string; reason?: string };
    review: { status: string; model_id?: string; summary?: string; blocking_count?: number };
    host?: { step: number; at: string; checks: { id: string; exit: string }[] } | null;
    notices: string[];
}

export interface ReviewerVerdict {
    verdict: "pass" | "fail";
    score?: number;
}

export interface FileChangeChip {
    path: string;
    fileName: string;
    displayLabel: string;
    actionKind: "modify" | "create" | "delete";
    additions: number;
    deletions: number;
    oldContent?: string;
    newContent?: string;
    rawDiff?: string;
    startLine?: number;
    stepId?: string;
    isIntercepted?: boolean;
}

export interface FileDiffPayload {
    filePath: string;
    fileName?: string;
    oldContent?: string;
    newContent?: string;
    rawDiff?: string;
    startLine?: number;
    additions?: number;
    deletions?: number;
    stepId?: string;
    isIntercepted?: boolean;
    allFiles?: FileDiffPayload[];
    viewAll?: boolean;
    activeIndex?: number;
}
export interface RunningPreviewLine1 {
    icon: string;
    text: string;
    duration?: string;
}

export interface RunningPreviewLine2 {
    icon: string;
    text: string;
    duration?: string;
    fullThought?: string;
}

export interface RunningPreviewLine3 {
    icon: string;
    text: string;
    actionKind: "write" | "read" | "search" | "command" | "review" | "think" | "other";
    lineKey?: number;
}

export interface StageRunningPreview {
    line1?: RunningPreviewLine1;
    line2?: RunningPreviewLine2;
    line3: RunningPreviewLine3;
}

export type StageActionCapsuleKind =
    | "code"
    | "excel"
    | "doc"
    | "reviewer"
    | "wait"
    | "command"
    | "search"
    | "read"
    | "other";

export interface StageActionCapsule {
    id: string;
    kind: StageActionCapsuleKind;
    icon: string;
    label: string;
    detail?: string;
    additions?: number;
    deletions?: number;
    isIntercepted?: boolean;
    stepId?: string;
    chip?: FileChangeChip;
    score?: number;
    verdict?: "pass" | "fail";
    tooltip?: string;
}

