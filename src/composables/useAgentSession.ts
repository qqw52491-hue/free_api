import { computed, nextTick, onMounted, onUnmounted, ref, shallowReactive, shallowRef, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useAgentTaskResources } from "./useAgentTaskResources";
import { useModelRoutingPreferences } from "./useModelRoutingPreferences";
import { usePersistedAgentConversation, type PersistedConversationMessage } from "./usePersistedAgentConversation";
import type { ArtifactDescriptor, AgentArtifactInput } from "../types/artifact";
import { listSessionArtifacts, normalizeArtifactList } from "../utils/artifact";
import { legacyPipelineArtifactReferences, mergeRunArtifacts, registeredStepArtifacts } from "../components/agent/stepArtifacts";
import { finishSummaryText } from "../utils/agentCompletionText";
import { activeReviewAnchor, applyReviewProgress, type ReviewProgressItem } from "../components/agent/reviewProgress";
import { historicalReviewer, updateReviewWorkerSteps } from "../components/agent/reviewWorkerSteps";
import { isDeliveryCheckStep, isFinishStep, markCommittedDelivery } from "../components/agent/deliveryDisplay";
import type { DeliveryFacts } from "../components/agent/types";

function committedFacts(output: Record<string, unknown> | null): DeliveryFacts | undefined {
    const facts = output?.delivery_facts as DeliveryFacts | undefined;
    if (!facts || typeof facts.receipt !== "string" || !facts.receipt || facts.receipt !== output?.finalization_receipt
        || typeof facts.verification?.status !== "string" || typeof facts.review?.status !== "string"
        || !Array.isArray(facts.notices) || !facts.notices.every(note => typeof note === "string")
        || (facts.host && (!Array.isArray(facts.host.checks) || !Number.isInteger(facts.host.step)
            || !facts.host.checks.every(check => typeof check?.id === "string" && typeof check.exit === "string")))) return;
    const items = output?.evidence_items;
    if (!Array.isArray(items)) return facts;
    const text = (value: unknown) => typeof value === "string" ? value.trim() : "";
    const evidenceItems = items.flatMap(item => {
        const title = text(item?.title);
        const detail = text(item?.detail) || text(item);
        if (!title && !detail) return [];
        const ids: unknown[] = Array.isArray(item?.output_ids) ? item.output_ids : [item?.output_id];
        return [{ title, detail, outputIds: [...new Set(ids.map(text).filter(Boolean))] }];
    });
    return { ...facts, evidenceItems };
}

export interface AgentHistoryTurn {
    deliveryFacts?: DeliveryFacts;
    id: string;
    goal: string;
    goalMessageId?: string;
    status: string;
    steps: AgentStepItem[];
    reviewers?: AgentWorkerItem[];
    messages: Array<PersistedConversationMessage & { timestamp: number }>;
    summary: string;
    artifacts: ArtifactDescriptor[];
    startedAt: number;
    completedAt: number;
}
interface HistoryRunSnapshot extends Omit<AgentHistoryTurn, "messages"> { }

type HumanWaitTarget =
    | { kind: "live"; runId: string; waitId: string }
    | { kind: "saved"; version: number };

interface AgentExecutionSnapshot {
    active: {
        run_id: string;
        work_queued?: boolean;
        goal?: string | null;
        started_at?: string | null;
        wait_id?: string | null;
        question?: string | null;
        form?: unknown;
    } | null;
    waiting_checkpoint: {
        version: number;
        user_goal: string;
        last_error?: string | null;
        form?: unknown;
    } | null;
}

export function isMessageInsideRunInterval(
    timestamp: number,
    run: Pick<HistoryRunSnapshot, "startedAt" | "completedAt">,
): boolean {
    return timestamp >= run.startedAt && timestamp <= run.completedAt;
}

export function findRunReplyMessageOwners(
    runs: readonly Pick<HistoryRunSnapshot, "id" | "steps">[],
): Map<string, string | null> {
    const owners = new Map<string, string | null>();
    for (const run of runs) {
        for (const step of run.steps) {
            const view = step.view as { kind?: string; message_id?: string } | undefined;
            if (view?.kind !== "human_reply" || typeof view.message_id !== "string" || !view.message_id) continue;
            const existing = owners.get(view.message_id);
            if (existing === undefined) {
                owners.set(view.message_id, run.id);
            } else if (existing !== run.id) {
                owners.set(view.message_id, null);
            }
        }
    }
    return owners;
}

export function findRunGoalMessageIds(
    messages: readonly PersistedConversationMessage[],
    runs: readonly Pick<HistoryRunSnapshot, "id" | "goal" | "goalMessageId" | "startedAt" | "completedAt">[],
    replyOwners?: ReadonlyMap<string, string | null>,
): Set<string> {
    const firstUserByRun = new Map<string, PersistedConversationMessage>();
    // Saved messages arrive in creation order. Prefer explicit run_id first, then fallback to
    // the first user message inside a single actual run interval without time tolerance.
    for (const message of messages) {
        if (message.role !== "user") continue;
        if (replyOwners?.has(message.id)) continue;
        if (message.run_id) {
            const owner = runs.find(run => run.id === message.run_id);
            if (owner && !firstUserByRun.has(owner.id)) firstUserByRun.set(owner.id, message);
            continue;
        }
        const timestamp = Date.parse(message.created_at);
        const owners = runs.filter(run => isMessageInsideRunInterval(timestamp, run));
        if (owners.length !== 1) continue;
        const run = owners[0];
        if (!firstUserByRun.has(run.id)) firstUserByRun.set(run.id, message);
    }
    const ids = new Set<string>();
    for (const run of runs) {
        if (run.goalMessageId) {
            ids.add(run.goalMessageId);
            continue;
        }
        const message = firstUserByRun.get(run.id);
        if (message && message.content.trim() === run.goal.trim()) ids.add(message.id);
    }
    return ids;
}

function parsePersistedMessageTimestamp(value: unknown, fallback = 0): number {
    const parsed = Date.parse(String(value ?? ""));
    return Number.isFinite(parsed) ? parsed : fallback;
}

export function selectMessagesForRun(
    messages: readonly PersistedConversationMessage[],
    run: Pick<HistoryRunSnapshot, "id" | "summary" | "startedAt" | "completedAt">,
    allRuns: readonly Pick<HistoryRunSnapshot, "id" | "startedAt" | "completedAt">[],
    goalMessageIds: ReadonlySet<string>,
    replyOwners: ReadonlyMap<string, string | null>,
    normalizeAssistantSummary: (text: string) => string = (text) => text,
): PersistedConversationMessage[] {
    const normalizedSummary = run.summary.trim();
    return messages.filter((message) => {
        if (message.id.startsWith("work-report-")) return false;
        if (goalMessageIds.has(message.id)) return false;
        const explicitReplyOwner = replyOwners.get(message.id);
        if (message.run_id) {
            if (message.run_id !== run.id) return false;
        } else if (explicitReplyOwner !== undefined) {
            if (explicitReplyOwner !== run.id) return false;
        } else {
            const timestamp = parsePersistedMessageTimestamp(message.created_at, 0);
            if (!isMessageInsideRunInterval(timestamp, run)) return false;
            if (allRuns.filter(candidate => isMessageInsideRunInterval(timestamp, candidate)).length !== 1) return false;
        }
        const content = message.content.trim();
        if (message.role !== "user" && normalizedSummary && normalizeAssistantSummary(content).trim() === normalizedSummary) return false;
        return true;
    });
}

export function selectLegacyConversationMessages(
    messages: readonly PersistedConversationMessage[],
    allRuns: readonly Pick<HistoryRunSnapshot, "id" | "startedAt" | "completedAt">[],
    goalMessageIds: ReadonlySet<string>,
    replyOwners: ReadonlyMap<string, string | null>,
    activeState: { isRunning: boolean; activeRunId?: string | null; runStartedAt?: number | null; now?: number },
): PersistedConversationMessage[] {
    const knownRunIds = new Set(allRuns.map(run => run.id));
    const activeRun = activeState.activeRunId
        ? allRuns.find(run => run.id === activeState.activeRunId)
        : undefined;
    const effectiveRunStart = activeRun?.startedAt ?? activeState.runStartedAt ?? null;
    const now = activeState.now ?? Date.now();
    return messages.filter((message) => {
        // Work reports are independent assistant messages even when their
        // timestamps coincide with the end or start of a foreground run.
        if (message.id.startsWith("work-report-")) return true;
        if (goalMessageIds.has(message.id)) return false;
        if (
            message.run_id
            && (knownRunIds.has(message.run_id) || (activeState.isRunning && message.run_id === activeState.activeRunId))
        ) {
            return false;
        }
        if (replyOwners.get(message.id)) return false;
        const timestamp = parsePersistedMessageTimestamp(message.created_at, 0);
        const matchingRuns = allRuns.filter(run => isMessageInsideRunInterval(timestamp, run));
        if (matchingRuns.length === 1) return false;
        if (matchingRuns.length > 1) return true;
        if (activeState.isRunning) {
            if (effectiveRunStart != null) {
                if (timestamp >= effectiveRunStart) return false;
            } else {
                // 若刚从 checkpoint 恢复或启动边界导致 runStartedAt 未初始化，兜底判定：有活跃任务时，任何在 10 分钟内的消息都不算早期遗留消息
                if (timestamp >= now - 600000) return false;
            }
        }
        return true;
    });
}

export function findPausedStepId(
    steps: readonly Pick<AgentStepItem, "id" | "status" | "tool" | "action">[],
): string | undefined {
    let activeFallback: string | undefined;
    for (let i = steps.length - 1; i >= 0; i--) {
        const step = steps[i];
        if (step.status !== "running" && step.status !== "pending") continue;
        const probe = `${step.tool || ""} ${step.action || ""}`.toLowerCase();
        if (probe.includes("ask_human") || probe.includes("human")) return step.id;
        if (!activeFallback) activeFallback = step.id;
    }
    return activeFallback;
}

import {
    AGENT_RUN_STATE_CATALOG,
    type AgentHumanForm,
    type AgentHumanFormKind,
    type AgentHumanIntervention,
    type AgentLogEntry,
    type AgentRunState,
    type AgentStepItem,
    type AgentTokenUsage,
    type AgentSessionTelemetry,
    type AgentToolStatus,
    type AgentTeamState,
    type AgentTeamReceipt,
    type AgentTeamWait,
    type AgentWorkerItem,
    type LlmParseErrorItem,
    type ParsedAttachment,
    type ModelRouting,
    type PlanExecutionMode,
    type TaskWorkflowSnapshot,
} from "../components/agent/types";
import { asRecord, numberOrUndefined, toText, toTimestamp } from "../components/agent/format";
import { extractWorkerDetails, parseWorkerArtifacts } from "../components/agent/workerUtils";
import { stripPlanDecisionMarker } from "../components/agent/planDecision";
import { getStepJobIds, isWorkerStep, parseChildJobReceipts, stepWorkerTool } from "../components/agent/workerAssociation";
import { mergeSnapshot, settleWithRetry, type ChildTaskListSnapshot, type ChildTaskSnapshot } from "../components/agent/delegatedTaskState";
import { createIncrementalThoughtPreview } from "../components/agent/liveThoughtPreview";

const MAX_LOGS = 600;

export interface RunDoneMatchInput {
    isDeletedSession: boolean;
    awaitingRunStart: boolean;
    stopRequested: boolean;
    activeLocalRunCount: number;
    stoppingRunId: string | null;
    activeRunId: string | null;
    doneRunId: string;
}

export interface RunDoneMatchDecision {
    acceptRunEnd: boolean;
    releaseStop: boolean;
}

export function evaluateRunDoneEvent(input: RunDoneMatchInput): RunDoneMatchDecision {
    if (input.awaitingRunStart) {
        return { acceptRunEnd: false, releaseStop: false };
    }
    if (input.isDeletedSession) {
        return { acceptRunEnd: true, releaseStop: true };
    }
    if (input.stopRequested) {
        const matchedStopRun = Boolean(input.stoppingRunId)
            && Boolean(input.doneRunId)
            && input.doneRunId === input.stoppingRunId;
        if (!matchedStopRun) {
            // 目标 ID 尚未取得或与完成事件 ID 不一致时，绝不因旧任务结束而提前放行
            return { acceptRunEnd: false, releaseStop: false };
        }
        return {
            acceptRunEnd: true,
            releaseStop: input.activeLocalRunCount === 0,
        };
    }
    if (input.activeRunId) {
        const matchedActive = Boolean(input.doneRunId) && input.doneRunId === input.activeRunId;
        return { acceptRunEnd: matchedActive, releaseStop: false };
    }
    if (input.activeLocalRunCount > 0) {
        // 本地任务在途但尚未取得 started run_id：不接受无匹配目标的旧结束事件
        return { acceptRunEnd: false, releaseStop: false };
    }
    return {
        acceptRunEnd: Boolean(input.doneRunId),
        releaseStop: false,
    };
}

function normalizeState(value: unknown): AgentRunState {
    const normalized = String(value || "")
        .replace(/[\s-]/g, "_")
        .replace(/([a-z])([A-Z])/g, "$1_$2")
        .toLowerCase();
    const aliases: Record<string, AgentRunState> = {
        idle: "idle",
        preparing: "preparing",
        starting: "preparing",
        planning: "planning",
        executing: "executing",
        waiting_for_human: "waiting_for_human",
        waitingforhuman: "waiting_for_human",
        awaiting_human: "waiting_for_human",
        recovering: "recovering",
        rescuing: "recovering",
        finalizing: "finalizing",
        begin_finalizing: "finalizing",
        beginfinalizing: "finalizing",
        succeeded: "succeeded",
        success: "succeeded",
        failed: "failed",
        cancelled: "cancelled",
        canceled: "cancelled",
    };
    return aliases[normalized] || "executing";
}

function sourceFrom(route: unknown, name: string): "内部" | "MCP" {
    return /mcp/i.test(`${toText(route)} ${name}`) ? "MCP" : "内部";
}
export function normalizeHumanForm(raw: unknown, fallbackTitle: string): AgentHumanForm | null {
    const data = asRecord(raw);
    const rawKind = toText(data.kind).toLowerCase();
    const aliases: Record<string, AgentHumanFormKind> = {
        single: "single_select", select: "single_select", single_select: "single_select", radio: "single_select",
        multi: "multi_select", multiple: "multi_select", multi_select: "multi_select", checkbox: "multi_select",
        confirm: "confirm", confirmation: "confirm", text: "text", input: "text",
        file: "file_picker", file_picker: "file_picker", upload: "file_picker", files: "file_picker",
        custom_html: "custom_html", html: "custom_html", custom: "custom_html",
        gate_intervention: "gate_intervention",
        stage_review_arbitration: "stage_review_arbitration",
        manual_final_review_finding: "manual_final_review_finding",
        final_review_takeover: "final_review_takeover",
        plan_approval: "plan_approval", plan: "plan_approval", approval: "plan_approval",
    };
    const htmlCode = toText(data.html || data.custom_html || (rawKind === "custom_html" || rawKind === "html" ? data.description : ""));
    const kind = aliases[rawKind] || (htmlCode ? "custom_html" : undefined);
    if (!kind) return null;
    const options = (Array.isArray(data.options) ? data.options : []).slice(0, 12).map((item, index) => {
        const option = asRecord(item);
        const id = toText(option.id || option.value || index + 1).slice(0, 80);
        const label = toText(option.label || option.title || option.name || id).slice(0, 160);
        const description = toText(option.description || option.detail).slice(0, 300);
        return description ? { id, label, description } : { id, label };
    }).filter((item) => item.id && item.label);
    if ((kind === "single_select" || kind === "multi_select") && !options.length) return null;
    const defaultRaw = data.default ?? data.default_value ?? data.value;
    const defaultValue = kind === "multi_select"
        ? (Array.isArray(defaultRaw) ? defaultRaw.map((item) => toText(item)).filter(Boolean).slice(0, 12) : undefined)
        : kind === "confirm" ? (typeof defaultRaw === "boolean" ? defaultRaw : undefined)
            : toText(defaultRaw) || undefined;
    return {
        kind,
        requestId: toText(data.request_id) || undefined,
        title: toText(data.title || data.label || fallbackTitle) || fallbackTitle,
        description: kind === "custom_html" ? undefined : (toText(data.description || data.help) || undefined),
        placeholder: toText(data.placeholder).slice(0, 160) || undefined,
        options,
        defaultValue,
        html: htmlCode || undefined,
    };
}

function normalizeUsage(payload: Record<string, unknown>): AgentTokenUsage | null {
    const usage = asRecord(payload.usage || payload.token_usage || payload.tokens || (payload.type === "token_usage" ? payload : {}));
    if (!Object.keys(usage).length) return null;
    const total = numberOrUndefined(usage.total_tokens ?? usage.total);
    const contextWindow = numberOrUndefined(usage.context_window ?? usage.contextWindow ?? usage.max_tokens);
    if (total === undefined) return null;
    const prompt = numberOrUndefined(usage.prompt_tokens ?? usage.prompt) ?? 0;
    const cached = numberOrUndefined(usage.cached_tokens ?? usage.cached);
    const cacheHitRate = numberOrUndefined(usage.cache_hit_rate ?? usage.cacheHitRate) ?? (prompt > 0 && cached !== undefined ? (cached / prompt) * 100 : undefined);
    return {
        prompt_tokens: prompt,
        completion_tokens: numberOrUndefined(usage.completion_tokens ?? usage.completion) ?? 0,
        total_tokens: total,
        cached_tokens: cached,
        cache_hit_rate: cacheHitRate,
        context_window: contextWindow ?? 0,
        usage_percent: contextWindow ? (total / contextWindow) * 100 : numberOrUndefined(usage.usage_percent ?? usage.usagePercent) ?? 0,
        ttft_ms: numberOrUndefined(usage.ttft_ms ?? usage.ttft),
        total_duration_ms: numberOrUndefined(usage.total_duration_ms ?? usage.totalDurationMs),
        tokens_per_second: numberOrUndefined(usage.tokens_per_second ?? usage.tokensPerSecond),
    };
}

export interface UseAgentSessionOptions {
    projectId?: string | (() => string | undefined);
    onPromote?: (oldId: string, newId: string, title: string, projectId?: string) => void;
}

export function extractSmartTitle(text: string): string {
    const trimmed = text.trim();
    if (!trimmed) return "";
    const clean = trimmed
        .replace(/^[\{\[\"\'\s#\->`]+/, "")
        .replace(/^(你好[呀啊吗~！!，,]*|请问[一下]*|请帮我[一下]*|帮我[一下]*|我想[要]*|请[您]*)+/i, "")
        .replace(/[\r\n]+/g, " ")
        .trim();
    if (!clean) return trimmed.slice(0, 18);
    if (clean.length <= 20) return clean;
    return `${clean.slice(0, 19)}…`;
}

export interface QueuedAgentGoal {
    id: string;
    text: string;
    attachments?: ParsedAttachment[];
    createdAt: number;
}

function newDesktopId(): string {
    // Available in desktop webviews without a secure web origin.
    const bytes = crypto.getRandomValues(new Uint8Array(16));
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
    return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

export function useAgentSession(sessionId: string, options?: UseAgentSessionOptions) {
    const activeSessionId = ref(sessionId);
    let disposed = false;
    let initialExecutionSync: Promise<void> | null = null;
    let executionRevision = 0;
    let executionSnapshotRequest = 0;
    const modelRouting = useModelRoutingPreferences();
    const disabledRoleCards = ref<string[]>();
    const sessionModelRouting = computed<ModelRouting>(() => disabledRoleCards.value === undefined
        ? modelRouting.value
        : { ...modelRouting.value, disabled_role_cards: disabledRoleCards.value });
    function updateModelRouting({ disabled_role_cards, ...preferences }: ModelRouting) {
        disabledRoleCards.value = disabled_role_cards;
        modelRouting.value = preferences;
    }
    function modelRoutingForRun() {
        const { pro = "", flash = "", vision = "", ...options } = sessionModelRouting.value;
        return { ...options, pro, flash, vision };
    }
    const logContext = ref(false);
    const latestContext = ref<Record<string, unknown> | null>(null);
    const goalInput = ref("");
    const currentGoal = ref("");
    const sessionTitle = ref("");
    const runState = ref<AgentRunState>("idle");
    const statusDescription = ref(AGENT_RUN_STATE_CATALOG.idle.description);
    const isRunning = ref(false);
    const pauseReason = ref("");
    // agent_paused 时快照发起挂起的步骤 id——人工应答后回填到该步骤行内，
    // 让"问→答"在时间线上同位可见，而不是孤零零沉到底部。
    const pausedStepId = ref<string | undefined>(undefined);
    const humanWait = ref<HumanWaitTarget | null>(null);
    const humanWaitKey = computed(() => {
        const wait = humanWait.value;
        if (!wait) return null;
        return wait.kind === "live" ? `live:${wait.runId}:${wait.waitId}` : `saved:${wait.version}`;
    });
    const humanForm = ref<AgentHumanForm | null>(null);
    const humanInput = ref("");
    const pendingReplacementGoal = ref<{
        text: string;
        attachments?: ParsedAttachment[];
        afterStop?: boolean;
        awaitingReceipt?: boolean;
    } | null>(null);
    const queuedGoals = ref<QueuedAgentGoal[]>([]);
    interface CancelAgentRunResult {
        delivered: boolean;
        has_active_run: boolean;
        active_run_id: string | null;
    }

    const isSendingHuman = ref(false);
    const stopRequested = ref(false);
    let pendingStopCommand: Promise<CancelAgentRunResult | null> | null = null;
    let activeLocalRunCount = 0;
    const activeRunId = ref<string | null>(null);
    const liveStepsRunId = ref<string | null>(null);
    const confirmedDeliveryRunId = ref<string | null>(null);
    let stoppingRunId: string | null = null;
    const completedRunIds = new Set<string>();
    const elapsedSeconds = ref(0);
    const runStartedAt = ref<number | null>(null);

    // 结构化对话状态（解决反复添加和闪烁的关键数据结构）
    // 当前实时运行与已完成回合分开保存；新任务只重置实时数组。
    const steps = ref<AgentStepItem[]>([]);
    const historyRuns = ref<HistoryRunSnapshot[]>([]);
    const taskWorkflowSnapshot = ref<TaskWorkflowSnapshot | null>(null);
    let checkpointRequest = 0;
    let runTraceRequest = 0;
    watch(activeSessionId, () => { checkpointRequest++; taskWorkflowSnapshot.value = null; });
    async function refreshTaskWorkflowSnapshot(session: string) {
        const request = ++checkpointRequest;
        taskWorkflowSnapshot.value = null;
        try {
            const cp = await invoke<TaskWorkflowSnapshot | null>("get_agent_checkpoint", { sessionId: session });
            if (!disposed && request === checkpointRequest && session === activeSessionId.value) taskWorkflowSnapshot.value = cp;
        } catch (error) {
            if (request === checkpointRequest && session === activeSessionId.value) console.warn("读取原任务流程失败", error);
        }
    }
    watch(() => typeof options?.projectId === "function" ? options.projectId() : options?.projectId, () => {
        if (!activeSessionId.value.startsWith("draft-")) void refreshTaskWorkflowSnapshot(activeSessionId.value);
    });
    const canResumeTask = computed(() => {
        if (taskWorkflowSnapshot.value?.workspace_moved) return false;
        if (isRunning.value || stopRequested.value || runState.value === "succeeded") return false;
        const latest = historyRuns.value[historyRuns.value.length - 1];
        if (!latest || (liveStepsRunId.value ?? latest.id) === confirmedDeliveryRunId.value) return false;
        return ["failed", "cancelled", "running", "waiting_human"].includes(latest.status);
    });
    async function changeSavedReview(expected: TaskWorkflowSnapshot, action: "take_over_saved_final_review" | "disable_saved_stage_review") {
        const session = activeSessionId.value;
        const available = action === "take_over_saved_final_review" ? expected.can_take_over_final_review : expected.can_disable_stage_review;
        if (disposed || isRunning.value || stopRequested.value || !canResumeTask.value ||
            taskWorkflowSnapshot.value !== expected || expected.version === undefined || !available) {
            throw new Error("任务状态已变化，请重新查看后再确认。");
        }
        try {
            await invoke(action, { sessionId: session, checkpointVersion: expected.version });
        } finally {
            if (!disposed && session === activeSessionId.value) await refreshTaskWorkflowSnapshot(session);
        }
    }
    const displayedSteps = computed(() => [...historyTurns.value.flatMap((turn) => turn.steps), ...steps.value]);
    const selectedStepId = ref<string | null>(null);
    const thought = ref("");
    const isThinking = ref(false);
    const thinkingCollapsed = ref(false);
    const thinkingStartTime = ref<number | null>(null);
    const thinkingDurationMs = ref(0);
    const logs = ref<AgentLogEntry[]>([]);
    const humanInterventions = ref<AgentHumanIntervention[]>([]);
    const llmParseErrors = ref<LlmParseErrorItem[]>([]);
    const teamWorkers = ref<AgentWorkerItem[]>([]);
    const childTaskSnapshots = ref<ChildTaskSnapshot[]>([]);
    const teamReceipts = shallowReactive(new Map<string, AgentTeamReceipt>());
    const teamWaitingOn = shallowRef<AgentTeamWait[]>([]);
    const teamFocus = shallowRef<{ run: string; roots: Set<string> } | null>(null);
    watch(activeSessionId, () => {
        childTaskSnapshots.value = [];
        teamReceipts.clear();
        teamWaitingOn.value = [];
        teamFocus.value = null;
    });
    const workerPreviewStreams = new Map<string, {
        thinking: ReturnType<typeof createIncrementalThoughtPreview>;
        content: ReturnType<typeof createIncrementalThoughtPreview>;
    }>();

    // Workers are registered by exact child id. Keep reactive item identity stable:
    // spreading them here subscribed the whole list to every thought/output token.
    const latestTeamRun = computed(() => activeRunId.value ?? liveStepsRunId.value
        ?? ((!isRunning.value || runState.value === "waiting_for_human") ? historyRuns.value.at(-1)?.id : undefined));
    const derivedWorkers = computed<AgentWorkerItem[]>(() => {
        const run = latestTeamRun.value;
        if (!run) return teamWorkers.value;
        const roots = teamFocus.value?.run === run ? teamFocus.value.roots : new Set([run]);
        const known = new Set(teamWorkers.value.map(worker => worker.id));
        const restored = childTaskSnapshots.value.flatMap(task => {
            if (!task.root_run_id || !roots.has(task.root_run_id) || known.has(task.child_run_id)) return [];
            return [workerFromTaskSnapshot(task)];
        });
        return restored.length ? [...teamWorkers.value, ...restored] : teamWorkers.value;
    });

    const teamState = computed<AgentTeamState>(() => {
        const workers = derivedWorkers.value;
        const activeCount = workers.filter((w) => w.status === "running" || w.status === "pending").length;
        const completedCount = workers.filter((w) => w.status === "succeeded").length;
        let masterStatus: AgentToolStatus = "pending";
        if (isRunning.value) {
            masterStatus = "running";
        } else if (hasError.value) {
            masterStatus = "failed";
        } else if (steps.value.length > 0) {
            masterStatus = "succeeded";
        } else if (workers.length && latestTeamRun.value === historyRuns.value.at(-1)?.id) {
            masterStatus = traceStepStatus(historyRuns.value.at(-1)?.status);
        }
        return {
            masterStatus,
            activeWorkerCount: activeCount,
            completedWorkerCount: completedCount,
            workers,
            masterRunId: latestTeamRun.value,
            masterWaitingForHuman: runState.value === "waiting_for_human",
            receipts: teamReceipts,
            waitingOn: teamWaitingOn.value,
            waitTargetNames: reviewWaitTargetNames.value,
        };
    });

    const tokenUsage = ref<AgentTokenUsage | null>(null);
    const liveSpeed = ref<number | null>(null);
    const liveTtft = ref<number | null>(null);
    const liveShellOutput = ref<{ command: string; tail: string; elapsedMs: number; done: boolean } | null>(null);
    let liveShellToken = 0;

    const savedRetries = Number(localStorage.getItem("agent_llm_retries"));
    const retryAttempts = ref<number>(
        Number.isFinite(savedRetries) && savedRetries >= 0 && savedRetries <= 100 ? savedRetries : 3
    );
    watch(retryAttempts, (val) => {
        try {
            localStorage.setItem("agent_llm_retries", String(val));
        } catch {
            // Ignore storage errors
        }
    });

    const savedPlanMode = localStorage.getItem("free_api_plan_mode");
    const savedAutoPilot = localStorage.getItem("free_api_auto_pilot");
    const initialPlanMode: PlanExecutionMode =
        savedPlanMode === "cross_review" || savedPlanMode === "plan_approval" || savedPlanMode === "auto"
            ? savedPlanMode
            : savedAutoPilot === "false"
                ? "plan_approval"
                : "auto";

    const planMode = ref<PlanExecutionMode>(initialPlanMode);
    const autoPilot = ref<boolean>(initialPlanMode !== "plan_approval");

    watch(planMode, (val) => {
        try {
            localStorage.setItem("free_api_plan_mode", val);
            localStorage.setItem("free_api_auto_pilot", String(val !== "plan_approval"));
        } catch {
            // Ignore storage errors
        }
        autoPilot.value = val !== "plan_approval";
    });

    watch(autoPilot, (val) => {
        try {
            localStorage.setItem("free_api_auto_pilot", String(val));
        } catch {
            // Ignore storage errors
        }
        if (!val && planMode.value !== "plan_approval") {
            planMode.value = "plan_approval";
        } else if (val && planMode.value === "plan_approval") {
            planMode.value = "auto";
        }
    });

    function setPlanMode(mode: PlanExecutionMode) {
        planMode.value = mode;
    }

    function setAutoPilot(val: boolean) {
        autoPilot.value = val;
    }

    const activeStepNumber = ref<number>(1);
    const actionPhaseText = ref<string>("");
    const reviewProgress = ref<ReviewProgressItem[]>([]);
    const reviewWaitTargetNames = computed(() => {
        const targets = new Set(teamWaitingOn.value.flatMap(wait => wait.target_ids));
        const names = new Map<string, string>();
        if (!targets.size) return names;
        for (const member of reviewProgress.value) {
            if (member.childRunId && targets.has(member.childRunId)) names.set(member.childRunId, member.label);
        }
        return names;
    });
    const stoppedReviewIds = new Set<string>();
    const reviewProgressStartedAt = ref(0);
    const reviewRunId = ref('');
    const lastRunTelemetry = ref<AgentSessionTelemetry | null>(null);
    const completionMessage = ref("");
    const { conversationMessages, isConversationLoading, loadConversation, invalidateConversationLoad } = usePersistedAgentConversation(
        () => activeSessionId.value,
        (message) => appendLog(`[会话历史加载失败] ${message}`),
    );
    // Messages sent from another client can arrive before the first trace
    // snapshot, or while this tab is closed. Merge by persisted identity.
    const timelineInterventions = computed<AgentHumanIntervention[]>(() => {
        const run = activeRunId.value;
        const live = humanInterventions.value;
        if (!run) return live;
        const received = new Set(live.map(item => item.messageId));
        const remote = conversationMessages.value.filter(message =>
            message.role === "user" && message.id.startsWith("inbox-")
            && message.run_id === run && !received.has(message.id));
        return remote.length ? [...live, ...remote.map(message => ({
            messageId: message.id, message: message.content, timestamp: traceTimestamp(message.created_at),
        }))] : live;
    });
    const runReplyMessageOwners = computed(() => findRunReplyMessageOwners(historyRuns.value));
    const runGoalMessageIds = computed(() => findRunGoalMessageIds(conversationMessages.value, historyRuns.value, runReplyMessageOwners.value));
    const historyTurns = computed<AgentHistoryTurn[]>(() => historyRuns.value.map((run) => ({
        ...run,
        artifacts: normalizeArtifactList(run.artifacts),
        messages: messagesForRun(run).map((message) => ({ ...message, timestamp: traceTimestamp(message.created_at) })),
    })));
    // 仅保留没有任何运行轨迹可归属的早期旧消息；有轨迹的消息由对应回合原位显示。
    // 若任务正在执行中，当前运行期间产生的任何消息（如人工干预回复）均属于当前活跃回合，绝不泄漏为早期旧消息。
    const legacyConversationMessages = computed(() => selectLegacyConversationMessages(
        conversationMessages.value,
        historyRuns.value,
        runGoalMessageIds.value,
        runReplyMessageOwners.value,
        {
            isRunning: isRunning.value,
            activeRunId: activeRunId.value,
            runStartedAt: runStartedAt.value,
        },
    ));
    const finishOutput = ref<Record<string, unknown> | null>(null);
    const hasError = ref(false);
    // 每次运行只有首次终态可改变 UI；终态后的异步流事件必须被丢弃，
    // 避免“已完成”之后又显示思考中、工具执行中或新的失败步骤。
    const runTerminal = ref(true);
    const scrollContainerElement = ref<HTMLElement | null>(null);

    const planGate = computed(() => {
        const ctx = latestContext.value;
        if (!ctx) return null;
        const raw = (ctx.plan_gate || asRecord(ctx.context).plan_gate || asRecord(ctx.data).plan_gate) as Record<string, unknown> | undefined;
        if (!raw || typeof raw !== "object") return null;
        return {
            mode: toText(raw.mode),
            phase: toText(raw.phase),
            reviewerDispatched: Boolean(raw.reviewer_dispatched),
            reviewerConsumed: Boolean(raw.reviewer_consumed),
            blockingCount: Number(raw.blocking_count) || 0,
            blockingSummary: toText(raw.blocking_summary) || null,
            batchIncomplete: Boolean(raw.batch_incomplete),
            deliveredReviewers: Number(raw.delivered_reviewers) || 0,
            expectedReviewers: Number(raw.expected_reviewers) || 0,
            budgetExhausted: Boolean(raw.budget_exhausted),
            humanWaived: Boolean(raw.human_waived),
        };
    });

    const {
        resources,
        isResourcesLoading,
        resourceLoadError,
        selectedResource,
        isRecordsLoading,
        recordLoadError,
        recordPage,
        mergeContextResources,
        refreshResources,
        scheduleResourceRefresh,
        openResourcePreview,
        closeResourcePreview,
        loadPreviousRecordPage,
        loadNextRecordPage,
        clearResources,
        disposeResources,
    } = useAgentTaskResources(() => activeSessionId.value);

    let elapsedTimer: ReturnType<typeof setInterval> | null = null;
    let unlisteners: UnlistenFn[] = [];
    let listenerGeneration = 0;
    let streamDisplayTimer: ReturnType<typeof setTimeout> | null = null;
    let streamDisplayRaf: number | null = null;
    let pendingThought: string | undefined;

    function clearStreamDisplay() {
        if (streamDisplayTimer !== null) clearTimeout(streamDisplayTimer);
        if (streamDisplayRaf !== null && typeof cancelAnimationFrame === "function") cancelAnimationFrame(streamDisplayRaf);
        streamDisplayTimer = null;
        streamDisplayRaf = null;
        pendingThought = undefined;
    }

    function flushStreamDisplay() {
        if (streamDisplayTimer !== null) clearTimeout(streamDisplayTimer);
        if (streamDisplayRaf !== null && typeof cancelAnimationFrame === "function") cancelAnimationFrame(streamDisplayRaf);
        streamDisplayTimer = null;
        streamDisplayRaf = null;
        if (pendingThought !== undefined) thought.value = pendingThought;
        pendingThought = undefined;
    }

    function queueThoughtDisplay(text: string) {
        // 合并思考显示赋值，不合并步骤或控制事件；前台对齐刷新帧，后台回退定时器。
        pendingThought = text;
        if (streamDisplayTimer !== null || streamDisplayRaf !== null) return;
        if (typeof requestAnimationFrame === "function" && (typeof document === "undefined" || !document.hidden)) {
            streamDisplayRaf = requestAnimationFrame(flushStreamDisplay);
        } else {
            streamDisplayTimer = setTimeout(flushStreamDisplay, 32);
        }
    }
    let logSequence = 0;
    let runGeneration = 0;
    // 启动窗口标记：新一代 runAgent 的 invoke 在途且 channel-run-started 未到期间为 true，
    // 用于识别"迟到的旧代 run-done"——该事件自身不携带代数，无法靠代数比对识别自己已过期。
    let awaitingRunStart = false;
    let startingDesktopRunId: string | null = null;
    // A second Enter may arrive during draft promotion, before the host has
    // registered the first run. Only the matching start event can release it.
    const pendingStart = shallowRef<{ id: string; ready: Promise<boolean>; resolve: (ok: boolean) => void }>();
    const messageRunId = computed(() => pendingStart.value?.id ?? activeRunId.value);
    function settleStart(id: string, ok: boolean) {
        if (pendingStart.value?.id !== id) return;
        pendingStart.value.resolve(ok);
        pendingStart.value = undefined;
    }
    let deferredStopRunId: string | null = null;

    const stateMeta = computed(() => AGENT_RUN_STATE_CATALOG[runState.value]);
    const isWaitingForHuman = computed(() => runState.value === "waiting_for_human");
    const elapsedLabel = computed(() => {
        const minutes = Math.floor(elapsedSeconds.value / 60);
        const seconds = elapsedSeconds.value % 60;
        return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
    });
    const canStart = computed(() => Boolean(!isRunning.value && goalInput.value.trim()));
    // Reuse the run key from normalizeRunTrace. Looking up a selection should
    // never flatten all turns or subscribe to every saved step.
    const selectedTurn = computed(() => {
        const id = selectedStepId.value;
        if (!id?.startsWith("history-")) return undefined;
        const runId = id.slice("history-".length, id.lastIndexOf("-step-"));
        return historyTurns.value.find(turn => turn.id === runId);
    });
    const selectedStep = computed(() => {
        const id = selectedStepId.value;
        if (!id) return null;
        return (selectedTurn.value?.steps ?? steps.value).find(item => item.id === id) ?? null;
    });
    const completedToolCount = computed(() => steps.value.filter((item) => item.status === "succeeded").length);
    const failedToolCount = computed(() => steps.value.filter((item) => item.status === "failed").length);

    const sessionTelemetry = computed<AgentSessionTelemetry>(() => {
        if (runTerminal.value && lastRunTelemetry.value) return lastRunTelemetry.value;
        const currentSteps = steps.value;
        const lastTool = [...currentSteps].reverse().find(s => s.durationMs !== undefined && s.durationMs >= 0);
        const usage = tokenUsage.value;
        const streaming = isRunning.value && !runTerminal.value;
        return {
            stepCount: Math.max(isRunning.value ? activeStepNumber.value : 0, currentSteps.length),
            completedToolCount: completedToolCount.value,
            failedToolCount: failedToolCount.value,
            elapsedLabel: elapsedLabel.value,
            actionPhase: actionPhaseText.value,
            lastTtftMs: (streaming ? liveTtft.value : null) ?? usage?.ttft_ms,
            lastToolDurationMs: lastTool?.durationMs,
            totalToolDurationMs: currentSteps.reduce((acc, s) => acc + (s.durationMs ?? 0), 0),
            tokensPerSecond: (streaming ? liveSpeed.value : null) ?? usage?.tokens_per_second,
            promptTokens: usage?.prompt_tokens ?? 0,
            completionTokens: usage?.completion_tokens ?? 0,
            totalTokens: usage?.total_tokens ?? 0,
            cachedTokens: usage?.cached_tokens ?? 0,
            cacheHitRate: usage?.cache_hit_rate,
            contextWindow: usage?.context_window ?? 0,
            contextUsagePercent: usage?.usage_percent ?? 0,
        };
    });

    const finalSummary = computed(() => {
        const output = finishOutput.value || {};
        const summary = finishSummaryText(toText(output.summary || output.message || output.result || output.content || ""));
        const details = finishSummaryText(toText(output.details || ""));
        let combined = summary;
        if (summary && details && summary !== details) {
            combined = `${summary}\n\n${details}`;
        } else if (!summary && details) {
            combined = details;
        }
        return combined;
    });
    // 运行中只展示验收状态；最终正文仅来自宿主已提交的 complete 事件。
    const completionPending = computed(() => {
        if (!isRunning.value || completionMessage.value) return false;
        const lastStep = steps.value[steps.value.length - 1];
        return Boolean(lastStep && isDeliveryCheckStep(lastStep)
            && (lastStep.status === "pending" || lastStep.status === "running"
                || (isFinishStep(lastStep) && lastStep.status === "succeeded")));
    });
    const finalArtifacts = computed<ArtifactDescriptor[]>(() => {
        return mergeRunArtifacts([
            ...steps.value.flatMap(registeredStepArtifacts),
            ...artifactPaths(finishOutput.value || {}),
        ]);
    });
    function traceStepStatus(value: unknown): AgentToolStatus {
        const normalized = toText(value).toLowerCase();
        if (normalized === "failed" || normalized === "error") return "failed";
        if (normalized === "succeeded" || normalized === "success" || normalized === "complete") return "succeeded";
        if (normalized === "finish_challenged" || normalized === "challenged") return "challenged";
        if (normalized === "running") return "running";
        return "pending";
    }
    function traceTimestamp(value: unknown, fallback = Date.now()) {
        const parsed = Date.parse(toText(value));
        return Number.isFinite(parsed) ? parsed : fallback;
    }
    function isLegacySystemSummary(path: string) {
        return /(?:^|[/\\])task_summaries(?:[/\\]|$)/i.test(path) || /task[_ -]?summary.*\.md$/i.test(path);
    }
    function artifactPaths(value: Record<string, unknown>): ArtifactDescriptor[] {
        const candidates = [value.artifacts, value.files, value.created_files, value.paths];
        const flatList: AgentArtifactInput[] = candidates
            .flatMap((candidate) => Array.isArray(candidate) ? candidate : candidate ? [candidate] : [])
            .filter((item) => {
                if (typeof item === "string") return !isLegacySystemSummary(item);
                if (item && typeof item === "object") {
                    const path = (item as any).localPath || (item as any).local_path || (item as any).path || (item as any).name || "";
                    return !isLegacySystemSummary(String(path));
                }
                return true;
            });

        return normalizeArtifactList(flatList);
    }
    function sanitizePlanTitle(title?: string, fallbackGoal?: string): string {
        const candidate = toText(title).trim() || toText(fallbackGoal).trim() || "执行任务";
        const firstLine = candidate.split("\n")[0].trim().replace(/\s+/g, " ");
        return firstLine.length > 40 ? firstLine.slice(0, 38) + "…" : firstLine;
    }
    function normalizeRunTrace(value: unknown): HistoryRunSnapshot {
        const trace = asRecord(value);
        const runId = toText(trace.id) || "unknown-run";
        const goal = toText(trace.goal) || "历史任务";
        const startedAt = traceTimestamp(trace.started_at);
        const updatedAt = traceTimestamp(trace.updated_at, startedAt);
        const completedAt = traceTimestamp(trace.completed_at, updatedAt);
        const completion = asRecord(trace.completion);
        const rawSteps = Array.isArray(trace.steps) ? trace.steps : [];
        const steps = rawSteps.map((rawStep, index): AgentStepItem => {
            const step = asRecord(rawStep);
            const stepId = numberOrUndefined(step.step_id) ?? numberOrUndefined(step.id) ?? index;
            const tool = toText(step.tool || step.action) || "action";
            const sourcePlanId = toText(step.plan_id || step.planId) || "plan-default";
            const planTitle = sanitizePlanTitle(toText(step.plan_title || step.planTitle), toText(goal));
            const delivery = isDeliveryCheckStep({ tool, action: toText(step.action) });
            const params = delivery ? undefined : step.command ?? step.params;
            // Keep diagnostics on blocked checks, not a second copy of the answer.
            const result = delivery && isFinishStep({ tool, action: toText(step.action) })
                && traceStepStatus(step.status) === "succeeded" ? undefined : step.output ?? step.result;
            return {
                id: `history-${runId}-step-${stepId}-${index}`,
                outputId: toText(step.output_id) || undefined,
                historyOutput: typeof step.detail_seq === "number" && typeof step.output_id === "string"
                    ? { sessionId: activeSessionId.value, runId, seq: step.detail_seq, outputId: step.output_id }
                    : undefined,
                stepId,
                description: toText(step.description) || "已执行步骤",
                planId: `history-run-${runId}-${sourcePlanId}`,
                planTitle,
                modelTier: toText(step.model_tier || step.modelTier) || undefined,
                reflection: toText(step.reflection) || undefined,
                thought: toText(step.thought) || undefined,
                thinking: toText(step.thinking) || undefined,
                explanation: toText(step.explanation) || undefined,
                finding: toText(step.finding) || undefined,
                findingKind: (step.finding_kind || step.findingKind) as any || undefined,
                tool,
                action: toText(step.action) || tool,
                source: sourceFrom(step.route, tool),
                status: traceStepStatus(step.status),
                params,
                result,
                rawParams: params,
                rawResult: result,
                view: (step.view && typeof step.view === "object" ? step.view : undefined) as AgentStepItem["view"],
                metrics: (() => {
                    const rawM = asRecord(step.metrics || step.token_usage);
                    if (!Object.keys(rawM).length) return undefined;
                    return {
                        promptTokens: numberOrUndefined(rawM.prompt_tokens ?? rawM.promptTokens),
                        completionTokens: numberOrUndefined(rawM.completion_tokens ?? rawM.completionTokens),
                        totalTokens: numberOrUndefined(rawM.total_tokens ?? rawM.totalTokens),
                        cachedTokens: numberOrUndefined(rawM.cached_tokens ?? rawM.cachedTokens),
                        cacheHitRate: numberOrUndefined(rawM.cache_hit_rate ?? rawM.cacheHitRate),
                        tokensPerSecond: numberOrUndefined(rawM.tokens_per_second ?? rawM.tokensPerSecond),
                        ttftMs: numberOrUndefined(rawM.ttft_ms ?? rawM.ttftMs),
                        thinkingDurationMs: numberOrUndefined(rawM.thinking_duration_ms ?? rawM.thinkingDurationMs),
                        toolDurationMs: numberOrUndefined(rawM.tool_duration_ms ?? rawM.toolDurationMs),
                        totalDurationMs: numberOrUndefined(rawM.total_duration_ms ?? rawM.totalDurationMs),
                    };
                })(),
                timestamp: numberOrUndefined(step.timestamp) ?? startedAt,
            };
        });
        if (trace.status === "succeeded" && Object.keys(completion).length) markCommittedDelivery(steps.at(-1));
        return {
            id: runId,
            goal,
            goalMessageId: toText(trace.goal_message_id) || undefined,
            status: toText(trace.status) || "running",
            steps,
            deliveryFacts: trace.status === "succeeded" ? committedFacts(completion) : undefined,
            reviewers: Array.isArray(trace.reviewers) ? trace.reviewers.flatMap(value => historicalReviewer(value) ?? []) : [],
            summary: (() => {
                const s = finishSummaryText(toText(completion.summary || completion.message || completion.result || completion.content));
                const d = finishSummaryText(toText(completion.details || ""));
                if (s && d && s !== d) return `${s}\n\n${d}`;
                return s || d || "";
            })(),
            artifacts: mergeRunArtifacts([...artifactPaths(completion), ...steps.flatMap(registeredStepArtifacts)]),
            startedAt,
            completedAt,
        };
    }
    // Only resolve sessions returned by the host for this conversation's child tree.
    async function loadWorkerTrace(childId: string) {
        const sessionId = activeSessionId.value;
        if (!childTaskSnapshots.value.some(task => task.child_run_id === childId)) return;
        const result = await invoke<{ child_run_id: string; child_session_id: string; delivery?: { output?: string; summary?: string } }>(
            "control_child_task", { sessionId, action: "result", params: { child_run_id: childId } },
        );
        if (sessionId !== activeSessionId.value || result.child_run_id !== childId
            || result.child_session_id !== "task-" + childId) return;
        const traces = await invoke<{ id: string }[]>("get_session_run_traces", { sessionId: result.child_session_id });
        if (sessionId !== activeSessionId.value) return;
        const raw = traces.find(trace => trace.id === childId);
        if (!raw) return;
        const trace = normalizeRunTrace(raw);
        const summary = result.delivery?.output || trace.summary || result.delivery?.summary;
        return { steps: trace.steps, summary: typeof summary === "string" ? summary : "",
            goal: trace.goal.split("【宿主提供")[0].trim() };
    }
    function isMessageInsideRun(message: PersistedConversationMessage, run: HistoryRunSnapshot) {
        return isMessageInsideRunInterval(traceTimestamp(message.created_at, 0), run);
    }
    function messagesForRun(run: HistoryRunSnapshot) {
        return selectMessagesForRun(
            conversationMessages.value,
            run,
            historyRuns.value,
            runGoalMessageIds.value,
            runReplyMessageOwners.value,
            finishSummaryText,
        );
    }
    function summaryFromConversation(run: HistoryRunSnapshot) {
        const assistantMessages = conversationMessages.value.filter((message) => {
            if (message.role === "user" || message.id.startsWith("work-report-") || !message.content.trim()) return false;
            return message.run_id ? message.run_id === run.id : isMessageInsideRun(message, run);
        });
        return assistantMessages.length ? finishSummaryText(assistantMessages[assistantMessages.length - 1].content.trim()) : "";
    }
    function dedupeHistoryRuns(runs: HistoryRunSnapshot[]): HistoryRunSnapshot[] {
        const byId = new Map<string, HistoryRunSnapshot>();
        for (const run of runs) {
            const existing = byId.get(run.id);
            if (existing) {
                const combined = { ...existing, ...run };
                combined.steps = run.steps && run.steps.length ? run.steps : existing.steps;
                combined.artifacts = run.artifacts && run.artifacts.length ? run.artifacts : existing.artifacts;
                combined.summary = run.summary || existing.summary;
                byId.set(run.id, combined);
                continue;
            }
            byId.set(run.id, run);
        }
        return [...byId.values()].sort((a, b) => a.startedAt - b.startedAt || a.id.localeCompare(b.id));
    }
    async function loadRunTraces() {
        if (disposed) return;
        const request = ++runTraceRequest;
        if (activeSessionId.value.startsWith("draft-")) {
            historyRuns.value = [];
            return;
        }
        const session = activeSessionId.value;
        const isCurrent = () => !disposed && request === runTraceRequest && session === activeSessionId.value;
        void refreshTaskWorkflowSnapshot(session);
        try {
            const traces = await invoke<unknown[]>("get_session_run_traces", { sessionId: session, compact: true });
            if (!isCurrent()) return;
            const normalized = (Array.isArray(traces) ? traces : []).map((trace) => normalizeRunTrace(trace));
            const legacy = normalized.flatMap(run => {
                const references = run.steps.flatMap(legacyPipelineArtifactReferences);
                return references.length ? [{ run, references }] : [];
            });
            if (legacy.length) {
                const ledger = await listSessionArtifacts(session);
                if (!isCurrent()) return;
                const byId = new Map(ledger.map(record => [record.artifactId, record]));
                for (const { run, references } of legacy) {
                    const verified = references.flatMap(reference => {
                        const record = byId.get(reference.artifactId);
                        return record?.status === "ready" && record.localPath === reference.localPath ? [record] : [];
                    });
                    run.artifacts = mergeRunArtifacts([...run.artifacts, ...verified]);
                }
            }
            normalized.forEach((run) => {
                if (!run.summary && ["succeeded", "failed", "cancelled"].includes(run.status)) {
                    run.summary = summaryFromConversation(run);
                }
            });
            historyRuns.value = dedupeHistoryRuns(normalized);
            // 历史卡片不能只依赖派发回执；主动从宿主加载本会话任务树的结算状态。
            void invoke<ChildTaskListSnapshot>("control_child_task", { sessionId: session, action: "list", params: {} })
                .then((result) => {
                    if (!isCurrent()) return;
                    updateChildTaskList(result);
                })
                .catch(() => { /* 查询失败保持未知状态，不推断成功或失败 */ });
        } catch (error) {
            if (isCurrent()) appendLog(`[过程历史加载失败] ${toText(error)}`);
        }
    }
    function setScrollElement(element: HTMLElement | null) {
        scrollContainerElement.value = element;
    }

    function autoScrollToBottom(smooth = true) {
        nextTick(() => {
            const el = scrollContainerElement.value;
            if (el) {
                el.scrollTo({
                    top: el.scrollHeight,
                    behavior: smooth ? "smooth" : "auto",
                });
            }
        });
    }

    function setRunState(nextState: AgentRunState, description?: string) {
        if (["succeeded", "failed", "cancelled"].includes(nextState)) flushStreamDisplay();
        runState.value = nextState;
        let cleanDesc = description?.trim();
        if (cleanDesc) {
            // 防止长 JSON 或巨型错误报告撑爆顶栏，仅保留首行简要
            const firstLine = cleanDesc.split("\n")[0].trim();
            cleanDesc = firstLine.length > 80 ? `${firstLine.slice(0, 77)}...` : firstLine;
        }
        statusDescription.value = cleanDesc || AGENT_RUN_STATE_CATALOG[nextState].description;
        const terminal = ["succeeded", "failed", "cancelled"].includes(nextState);
        if (terminal) {
            if (nextState === "succeeded" && liveStepsRunId.value) {
                confirmedDeliveryRunId.value = liveStepsRunId.value;
            }
            runTerminal.value = true;
            isRunning.value = false;
            if (nextState !== "succeeded") {
                finishOutput.value = null;
                completionMessage.value ||= description?.trim()
                    || (nextState === "cancelled" ? "任务已手动停止，尚未交付。" : "任务未能完成。");
                for (const worker of teamWorkers.value) {
                    if (["running", "pending"].includes(worker.status)) {
                        worker.status = "failed";
                        worker.extra = { ...worker.extra, stoppedByParent: true, stopReason: "父任务已停止" };
                    }
                }
            }
            finishLiveShellOutput();
            stopElapsedTimer();
            if (isThinking.value) {
                isThinking.value = false;
                thinkingCollapsed.value = true;
            }
        }
    }

    function startElapsedTimer() {
        stopElapsedTimer();
        elapsedTimer = setInterval(() => {
            if (runStartedAt.value) {
                elapsedSeconds.value = Math.max(0, Math.floor((Date.now() - runStartedAt.value) / 1000));
            }
            if (isThinking.value && thinkingStartTime.value) {
                thinkingDurationMs.value = Date.now() - thinkingStartTime.value;
            }
        }, 1000);
    }

    function stopElapsedTimer() {
        if (elapsedTimer) clearInterval(elapsedTimer);
        elapsedTimer = null;
    }

    function appendLog(rawMessage: unknown) {
        const message = toText(typeof rawMessage === "string" ? rawMessage : asRecord(rawMessage).message || rawMessage);
        if (!message) return;
        let level: AgentLogEntry["level"] = "info";
        const lower = message.toLowerCase();
        if (/error|failed|失败|错误|exception/.test(lower)) level = "error";
        else if (/warn|警告|retry|重试|熔断/.test(lower)) level = "warn";
        else if (/\[网关\]|route|路由/.test(lower)) level = "route";
        else if (/🧠|思考|反思/.test(lower)) level = "thought";

        logs.value.push({
            id: `log-${Date.now()}-${logSequence++}`,
            message,
            level,
            timestamp: Date.now(),
        });
        if (logs.value.length > MAX_LOGS) {
            logs.value.splice(0, logs.value.length - MAX_LOGS);
        }
    }

    function belongsToActiveRun(payload: Record<string, unknown>): boolean {
        const eventRunId = toText(payload.run_id || payload.runId);
        const expectedRunId = activeRunId.value ?? (awaitingRunStart ? startingDesktopRunId : null);
        return !eventRunId || !expectedRunId || eventRunId === expectedRunId;
    }

    function handleRunState(payload: Record<string, unknown>) {
        if (!belongsToActiveRun(payload)) return;
        flushStreamDisplay();
        if (runTerminal.value) return;
        const state = normalizeState(payload.state);
        const message = toText(payload.message || payload.description);
        if (activeRunId.value) executionRevision++;
        setRunState(state, message || undefined);
        if (state === "waiting_for_human") {
            pauseReason.value = message || AGENT_RUN_STATE_CATALOG.waiting_for_human.description;
        } else {
            clearHumanWait();
        }
        if (state === "failed" || state === "cancelled") {
            hasError.value = state === "failed";
        }
        appendLog(`[状态变更] ${AGENT_RUN_STATE_CATALOG[state].label}${message ? `: ${message}` : ""}`);
    }

    function clearLiveShellOutput() {
        liveShellToken += 1;
        liveShellOutput.value = null;
    }

    function finishLiveShellOutput() {
        const current = liveShellOutput.value;
        if (!current || current.done) return;
        liveShellOutput.value = { ...current, done: true };
        const token = ++liveShellToken;
        setTimeout(() => {
            if (token === liveShellToken) liveShellOutput.value = null;
        }, 1200);
    }

    function syncWorkersFromStep(stepItem: AgentStepItem) {
        if (!isWorkerStep(stepItem)) return;
        const tool = stepWorkerTool(stepItem);
        const receipts = parseChildJobReceipts(stepItem);
        const ids = getStepJobIds(stepItem);
        let rawStepParams = stepItem.rawParams ?? stepItem.params;
        if (typeof rawStepParams === "string") { try { rawStepParams = JSON.parse(rawStepParams); } catch { rawStepParams = {}; } }
        const stepParamsObj = asRecord(rawStepParams);
        const childTaskAction = String(stepParamsObj.action || stepItem.action || "dispatch").toLowerCase();
        const isChildTaskDispatch = tool === "child_task" && (childTaskAction === "dispatch" || childTaskAction === "resume" || childTaskAction === "child_task");
        const isDispatch = ["child_worker", "child_reviewer", "child_writer", "resume_child"].includes(tool) || isChildTaskDispatch;
        // The temporary dispatch row is not a child and must disappear once the receipt arrives.
        teamWorkers.value = teamWorkers.value.filter(w => !(w.extra?.dispatchPlaceholder === true &&
            w.extra?.parentStepId === stepItem.id && (ids.length > 0 || stepItem.status !== "running" && stepItem.status !== "pending")));
        if (isDispatch && !ids.length && (stepItem.status === "running" || stepItem.status === "pending")) {
            const id = `dispatch-${stepItem.id}`;
            if (!teamWorkers.value.some(w => w.id === id)) {
                const details = extractWorkerDetails(stepItem);
                teamWorkers.value.push({ id, name: details.name, role: details.role, roleLabel: details.roleLabel,
                    model: details.model,
                    status: "pending", currentStep: "正在派发，等待子任务编号…", currentTool: tool, progress: 0,
                    startedAt: stepItem.timestamp, extra: { parentStepId: stepItem.id, dispatchPlaceholder: true } });
            }
        }
        for (const id of ids) {
            const receipt = receipts.find(r => r.id === id);
            const childTool = receipt?.tool || (isDispatch && tool !== "resume_child" ? tool : "child_worker");
            let rawParams = stepItem.rawParams ?? stepItem.params;
            if (typeof rawParams === "string") { try { rawParams = JSON.parse(rawParams); } catch { rawParams = {}; } }
            const params = asRecord(rawParams);
            const predecessorId = tool === "resume_child" ? toText(params.child_run_id || params.id) : "";
            const predecessor = predecessorId ? teamWorkers.value.find(w => w.id === predecessorId) : undefined;
            const dispatches = Array.isArray(params.dispatches) ? params.dispatches : [];
            const childParams = receipt?.dispatchIndex != null ? dispatches[receipt.dispatchIndex] : params;
            const details = extractWorkerDetails({ ...stepItem, tool: childTool, action: childTool, params: childParams });
            let worker = teamWorkers.value.find(w => w.id === id);
            if (!worker && !receipt?.tool && !isDispatch) continue;
            if (!worker) {
                worker = { id, name: details.name, role: details.role, roleLabel: details.roleLabel,
                    model: details.model || predecessor?.model || receipt?.model,
                    status: receipt?.status || "running", currentStep: "正在后台独立处理任务…", currentTool: childTool,
                    progress: receipt?.status === "succeeded" ? 100 : 35, startedAt: stepItem.timestamp || Date.now() };
                teamWorkers.value.push(worker);
            }
            if (details.model && !worker.model) worker.model = details.model;
            if (predecessor?.model && !worker.model) worker.model = predecessor.model;
            if (receipt?.model && !worker.model) worker.model = receipt.model;
            // Dispatch success only means launched; it never completes the child.
            if (receipt && isDispatch) {
                worker.name = predecessor?.name || details.name;
                worker.role = predecessor?.role || details.role;
                worker.roleLabel = predecessor?.roleLabel || details.roleLabel;
                worker.parentWorkerId ??= null;
                worker.extra = { ...worker.extra, parentStepId: stepItem.id,
                    ...(predecessorId ? { predecessorId, resumed: true } : {}) };
            } else if (receipt?.tool) {
                worker.role = details.role;
                // A wait receipt identifies the job type, not a replacement for its custom role label.
                if (!worker.roleLabel || ["Worker", "侦察", "审查员", "写入员"].includes(worker.roleLabel)) worker.roleLabel = details.roleLabel;
            }
            if (receipt?.status && !(worker.extra?.settledByHost && (receipt.status === "running" || receipt.status === "pending"))) {
                worker.status = receipt.status;
                worker.durationMs = receipt.durationMs;
                worker.currentStep = receipt.status === "succeeded" ? "任务已完成并回收结论"
                    : receipt.status === "failed" ? "子任务失败，查看错误详情" : worker.currentStep;
                if (receipt.status === "succeeded" || receipt.status === "failed") worker.progress = 100;
                if (receipt.output != null) {
                    worker.output = receipt.output;
                    const arts = parseWorkerArtifacts(receipt.output);
                    for (const [key, value] of Object.entries(arts)) {
                        if (value == null || (key === "steps" && worker.extra?.reviewExecutor)) continue;
                        if (key === "extra") worker.extra = { ...value as Record<string, unknown>, ...worker.extra };
                        else (worker as any)[key] = value;
                    }
                }
            }
        }
    }

    function applySettledChildTaskToWorker(taskRecord: Record<string, unknown>, target?: AgentWorkerItem) {
        const id = toText(taskRecord.child_run_id);
        if (!id) return;
        const worker = target ?? teamWorkers.value.find((w) => w.id === id);
        if (!worker) return;
        const ended = taskRecord.execution_ended === true || ["succeeded", "failed", "cancelled"].includes(toText(taskRecord.execution_status));
        // 已见终态单向：迟到的“运行中”查询结果不得覆盖已结算状态。
        if (worker.extra?.settledByHost === true && !ended) return;
        if (ended && worker.extra?.settledByHost !== true) worker.extra = { ...worker.extra, settledByHost: true };
        worker.waitingForHuman = !ended && Object.keys(asRecord(taskRecord.human_request)).length > 0;
        const externalAgent = asRecord(taskRecord.external_agent);
        const externalName = toText(externalAgent.name);
        const connectionId = toText(externalAgent.id) || worker.externalAgent?.id;
        if (externalAgent.kind === "codex" && externalName
            && (worker.externalAgent?.name !== externalName || worker.externalAgent?.id !== connectionId)) {
            worker.externalAgent = { kind: "codex", name: externalName, ...(connectionId ? { id: connectionId } : {}) };
        }
        if (worker.externalAgent) {
            worker.externalWaitReason = ended ? undefined : toText(taskRecord.external_wait_reason) || undefined;
        }
        const model = toText(taskRecord.model_id);
        if (model && !worker.model) worker.model = model;
        const roleLabel = toText(taskRecord.role_label);
        if (roleLabel && (!worker.roleLabel || ["Worker", "侦察", "子任务", "审查员", "写入员"].includes(worker.roleLabel))) {
            worker.roleLabel = roleLabel;
        }
        const duration = numberOrUndefined(taskRecord.duration_ms);
        if (duration !== undefined) worker.durationMs = duration;
        const latestTool = toText(taskRecord.latest_tool);
        if (latestTool) worker.currentTool = latestTool;
        const execStatus = toText(taskRecord.execution_status);
        const deliveryAccepted = taskRecord.delivery_accepted === true;
        const handoffAccepted = taskRecord.handoff_accepted === true;
        const summary = toText(taskRecord.summary);
        const latestStep = toText(taskRecord.latest_step);
        const humanReq = asRecord(taskRecord.human_request);
        if (Object.keys(humanReq).length > 0 && !ended) {
            const msg = toText(humanReq.message);
            worker.status = "running";
            worker.currentStep = msg ? `⏸️ 等待回答: ${msg.split(/\r?\n/)[0].slice(0, 96)}` : "⏸️ 等待人工回答";
            return;
        }
        if (!ended) {
            worker.status = "running";
            if (latestStep) worker.currentStep = latestStep.split(/\r?\n/)[0].slice(0, 120);
            return;
        }
        worker.status = deliveryAccepted || handoffAccepted ? "succeeded" : "failed";
        worker.progress = 100;
        if (deliveryAccepted) {
            worker.currentStep = summary ? `子目标已交付 · ${summary.split(/\r?\n/)[0]}` : "子目标已正式交付";
        } else if (handoffAccepted) {
            const label = worker.externalAgent ? "结果已返回" : "已交接";
            worker.currentStep = summary ? `${label} · ${summary.split(/\r?\n/)[0]}` : worker.externalAgent ? label : "已交接回父任务";
        } else if (execStatus === "cancelled") {
            worker.currentStep = "已停止";
        } else {
            worker.currentStep = summary ? `未完成 · ${summary.split(/\r?\n/)[0]}` : "子任务未完成正式交付";
        }
    }

    function applyWorkerSnapshot(worker: AgentWorkerItem, task: ChildTaskSnapshot) {
        if (task.depth === 1) worker.parentWorkerId = null;
        else if (task.depth && task.parent_session_id?.startsWith("task-")) {
            worker.parentWorkerId = task.parent_session_id.slice(5);
        }
        applySettledChildTaskToWorker(asRecord(task), worker);
    }

    function workerFromTaskSnapshot(task: ChildTaskSnapshot): AgentWorkerItem {
        const roleLabel = task.role_label || "子任务";
        const worker: AgentWorkerItem = {
            id: task.child_run_id,
            name: task.task?.split(/\r?\n/)[0].trim() || roleLabel,
            role: "worker",
            roleLabel,
            status: "pending",
            progress: 0,
            startedAt: 0,
        };
        applyWorkerSnapshot(worker, task);
        return worker;
    }

    function updateChildTaskSnapshots(tasks: ChildTaskSnapshot[]) {
        const previous = new Map(childTaskSnapshots.value.map((task) => [task.child_run_id, task]));
        const currentRun = activeRunId.value || liveStepsRunId.value;
        const roots = currentRun && teamFocus.value?.run === currentRun ? teamFocus.value.roots : new Set([currentRun]);
        const workers = new Map(teamWorkers.value.map(worker => [worker.id, worker]));
        for (const task of tasks) {
            if (typeof task.child_run_id !== "string") continue;
            const merged = mergeSnapshot(previous.get(task.child_run_id), task);
            previous.set(task.child_run_id, merged);
            const worker = workers.get(task.child_run_id);
            if (worker) applyWorkerSnapshot(worker, merged);
            else if (task.root_run_id && roots.has(task.root_run_id)) teamWorkers.value.push(workerFromTaskSnapshot(merged));
        }
        childTaskSnapshots.value = [...previous.values()];
    }

    function handleChildTasksSynced(e: Event) {
        const detail = (e as CustomEvent<ChildTaskListSnapshot & { sessionId: string }>).detail;
        if (!detail || detail.sessionId !== activeSessionId.value || !Array.isArray(detail.tasks)) return;
        updateChildTaskList(detail);
        const next = detail.waiting_on ?? [];
        const previous = teamWaitingOn.value;
        if (next.length !== previous.length || next.some((wait, index) => {
            const old = previous[index];
            return !old || old.waiter_run_id !== wait.waiter_run_id || old.kind !== wait.kind
                || old.target_ids.length !== wait.target_ids.length
                || wait.target_ids.some((id, i) => id !== old.target_ids[i]);
        })) teamWaitingOn.value = next;
    }

    function updateChildTaskList(snapshot: ChildTaskListSnapshot) {
        if (snapshot.focus_run_id && snapshot.focus_run_id === latestTeamRun.value) {
            const roots = new Set(snapshot.focus_run_ids ?? [snapshot.focus_run_id]);
            const previous = teamFocus.value;
            if (previous?.run !== snapshot.focus_run_id || previous.roots.size !== roots.size
                || [...roots].some(id => !previous.roots.has(id))) {
                teamFocus.value = { run: snapshot.focus_run_id, roots };
            }
        }
        if (Array.isArray(snapshot.tasks)) updateChildTaskSnapshots(snapshot.tasks);
        updateTeamReceipts(snapshot);
    }

    function updateTeamReceipts(snapshot: ChildTaskListSnapshot) {
        if (!snapshot.receipts?.length) return;
        const summaries = new Map(snapshot.tasks.map(task => [task.child_run_id, task.summary]));
        for (const receipt of snapshot.receipts) {
            const previous = teamReceipts.get(receipt.child_run_id);
            const summary = summaries.get(receipt.child_run_id) ?? previous?.summary;
            // The history read and live poll can finish out of order. A persisted
            // receipt can only advance to collected for a given child run.
            if (previous?.collected_at && !receipt.collected_at) continue;
            if (previous?.result_available && !receipt.result_available) continue;
            if (previous && previous.parent_run_id === receipt.parent_run_id &&
                previous.collected_at === receipt.collected_at && previous.finished_at === receipt.finished_at &&
                previous.summary === summary && previous.result_available === receipt.result_available &&
                previous.execution_status === receipt.execution_status) continue;
            teamReceipts.set(receipt.child_run_id, { ...receipt, summary });
        }
    }

    function handleToolEvent(payload: Record<string, unknown>) {
        if (!belongsToActiveRun(payload)) return;
        flushStreamDisplay();
        if (runTerminal.value) return;
        const eventType = String(payload.event_type || payload.type || "started").toLowerCase();
        const stepId = numberOrUndefined(payload.step_id) ?? 0;
        const name = toText(payload.tool || payload.name) || "内置工具";
        const action = toText(payload.action || payload.operation) || "执行操作";
        const durationMs = numberOrUndefined(payload.duration_ms);
        const delivery = isDeliveryCheckStep({ tool: name, action });
        const params = delivery ? undefined : payload.params_summary ?? payload.params;
        const rawParams = delivery ? undefined : payload.params ?? payload.params_summary;
        const finished = isFinishStep({ tool: name, action }) && eventType === "succeeded";
        const result = finished ? "交付已提交，正文见最终回答。" : payload.result_summary ?? payload.result;
        const rawResult = finished ? result : payload.result ?? payload.result_summary;
        const view = (payload.view && typeof payload.view === "object" ? payload.view : undefined) as AgentStepItem["view"];

        const status: AgentToolStatus = eventType === "finish_challenged" || eventType === "challenged"
            ? "challenged"
            : eventType === "succeeded" || payload.success === true
                ? "succeeded"
                : eventType === "failed" || payload.success === false
                    ? "failed"
                    : eventType === "pending"
                        ? "pending"
                        : "running";

        if (eventType === "finish_challenged" || eventType === "challenged") {
            finishOutput.value = null;
        }

        if (name === "local_shell" && (status === "succeeded" || status === "failed" || status === "challenged")) {
            finishLiveShellOutput();
        }

        // 查找最新的匹配步骤：若前一个步骤已失败/成功/被质询，而新事件重新下发，保留历史错误尝试并追加新条目
        let targetIdx = -1;
        for (let i = steps.value.length - 1; i >= 0; i--) {
            if (steps.value[i].stepId === stepId) {
                targetIdx = i;
                break;
            }
        }

        const isPreviousCompleted = targetIdx >= 0 && (steps.value[targetIdx].status === "failed" || steps.value[targetIdx].status === "succeeded" || steps.value[targetIdx].status === "challenged");
        if (targetIdx >= 0 && !isPreviousCompleted) {
            const current = steps.value[targetIdx];
            steps.value[targetIdx] = {
                ...current,
                tool: name || current.tool,
                action: action || current.action,
                source: sourceFrom(payload.route, name),
                status,
                durationMs: durationMs ?? current.durationMs,
                params: delivery ? undefined : params !== undefined ? params : current.params,
                result: result !== undefined ? result : current.result,
                rawParams: delivery ? undefined : rawParams !== undefined ? rawParams : current.rawParams,
                rawResult: rawResult !== undefined ? rawResult : current.rawResult,
                view: view !== undefined ? view : current.view,
            };
        } else {
            const fallbackPlanId = steps.value.length > 0 ? (steps.value[steps.value.length - 1].planId || "plan-default") : "plan-default";
            const fallbackPlanTitle = steps.value.length > 0 ? (steps.value[steps.value.length - 1].planTitle || "执行任务") : "执行任务";
            const newStep: AgentStepItem = {
                id: `step-${stepId}-attempt-${steps.value.length}`,
                stepId,
                description: toText(payload.description) || `${name}: ${action}`,
                planId: toText(payload.plan_id) || fallbackPlanId,
                planTitle: sanitizePlanTitle(toText(payload.plan_title), toText(currentGoal.value)) || fallbackPlanTitle,
                modelTier: toText(payload.model_tier) || undefined,
                tool: name,
                action,
                source: sourceFrom(payload.route, name),
                status,
                durationMs,
                params,
                result,
                rawParams,
                rawResult,
                view,
                timestamp: toTimestamp(payload.timestamp),
            };
            steps.value.push(newStep);
        }

        syncWorkersFromStep(steps.value[targetIdx >= 0 && !isPreviousCompleted ? targetIdx : steps.value.length - 1]);
        appendLog(`[工具执行] ${name}/${action} (${status})${durationMs ? ` ${durationMs}ms` : ""}`);
    }

    function completeRun(payload: Record<string, unknown>, succeeded: boolean) {
        flushStreamDisplay();
        if (runTerminal.value) return;
        const message = toText(payload.message) || (succeeded ? "任务已全部完成。" : "任务未能顺利完成。");
        completionMessage.value = message;
        hasError.value = !succeeded;

        // 终态前归档本轮全量遥测数据
        const currentSteps = steps.value;
        liveSpeed.value = null;
        liveTtft.value = null;

        // 失败事件中的 finish/output 可能仍是未验收的尝试，不冒充已交付正文。
        finishOutput.value = null;
        const finish = succeeded ? asRecord(payload.finish) : {};
        if (Object.keys(finish).length) {
            finishOutput.value = { ...finish, screenshot: payload.screenshot };
        } else if (succeeded && payload.output) {
            const output = toText(payload.output);
            try {
                const parsed = JSON.parse(output);
                finishOutput.value = typeof parsed === "object" && parsed ? { ...asRecord(parsed), screenshot: payload.screenshot } : { summary: output };
            } catch {
                finishOutput.value = { summary: output };
            }
            // 旧协议的 output 是模型原文，不接纳其中的宿主字段。
            if (finishOutput.value) delete finishOutput.value.delivery_facts;
        }
        const finalStep = currentSteps.at(-1);
        const committedStepId = numberOrUndefined(payload.step_id);
        // The commit can reach the UI before its tool event on a separate channel.
        if (finishOutput.value && committedStepId !== undefined && finalStep?.stepId === committedStepId
            && isFinishStep(finalStep) && (finalStep.status === "pending" || finalStep.status === "running")) {
            finalStep.status = "succeeded";
        }
        if (finishOutput.value && (committedStepId === undefined || finalStep?.stepId === committedStepId)) {
            markCommittedDelivery(finalStep);
        }

        lastRunTelemetry.value = {
            ...sessionTelemetry.value,
            actionPhase: succeeded ? "已完成" : "异常结束",
        };
        scheduleResourceRefresh();
        setRunState(succeeded ? "succeeded" : "failed", message);
        appendLog(`[任务结束] ${succeeded ? "✅ 成功" : "❌ 失败"}: ${message}`);
        autoScrollToBottom();
    }

    function handleProgress(payload: Record<string, unknown>) {
        if (!belongsToActiveRun(payload)) return;
        const displayEvent = String(payload.event_type || payload.type || payload.stage || "").toLowerCase();
        if (displayEvent !== "thinking" && displayEvent !== "content_stream" && displayEvent !== "summary_stream") flushStreamDisplay();
        // 终态通知可能晚于父任务结束；只允许已知尝试补齐诊断，不能重开任务或引入旧成员。
        const reviewEvent = String(payload.event_type || payload.type || payload.stage || '').toLowerCase() === 'finish_review_progress';
        if (runTerminal.value && (!reviewEvent || !reviewProgress.value.some(item => item.id === payload.review_id))) return;
        const usage = runTerminal.value ? undefined : normalizeUsage(payload);
        if (usage) {
            // Older step events repeat the request totals without its window.
            // Keep the full request snapshot for the header and inspector.
            const stepResult = displayEvent === "step_done" || displayEvent === "step_error";
            if (!stepResult || usage.context_window > 0 || !tokenUsage.value?.context_window) {
                tokenUsage.value = usage;
            }
            if (!stepResult) {
                liveSpeed.value = null;
                liveTtft.value = null;
            }
            if (payload.step_id !== undefined && payload.step_id !== null) {
                const stepId = Number(payload.step_id);
                const step = getLatestStep(stepId);
                if (step) {
                    step.metrics = {
                        ...step.metrics,
                        promptTokens: usage.prompt_tokens,
                        completionTokens: usage.completion_tokens,
                        totalTokens: usage.total_tokens,
                        cachedTokens: usage.cached_tokens,
                        cacheHitRate: usage.cache_hit_rate,
                        tokensPerSecond: usage.tokens_per_second,
                        ttftMs: usage.ttft_ms,
                        totalDurationMs: usage.total_duration_ms,
                    };
                }
            }
        }

        const eventType = String(payload.event_type || payload.type || payload.stage || "").toLowerCase();

        if (eventType === 'review_member_stopped') {
            const id = toText(payload.review_id);
            if (!id) return;
            if (payload.stopped === false) return;
            stoppedReviewIds.add(id);
            const worker = teamWorkers.value.find(w => w.id === id);
            if (worker) {
                worker.reviewStopped = true;
                worker.status = 'challenged';
                worker.currentStep = '已停止 · 本任务后续排除此审查模型';
                worker.currentTool = '';
            }
            reviewProgress.value = reviewProgress.value.map(review => review.id === id
                ? { ...review, phase: 'cancelled', failureKind: 'cancelled', description: '已停止 · 本任务后续排除此审查模型' } : review);
            return;
        }
        if (eventType.startsWith('child_reviewer_') && stoppedReviewIds.has(toText(payload.child_run_id))) return;

        // 终审独立进度：按成员归属，不冒充主 Agent 思考/最终判决，不用心跳刷满日志。
        if (eventType === "finish_review_progress") {
            const activeRuns = historyRuns.value.filter(run => ['running', 'waiting_human'].includes(run.status));
            const runId = toText(payload.run_id) || reviewRunId.value || (activeRuns.length === 1 ? activeRuns[0].id : '');
            const parentStepId = typeof payload.parent_step_id === "number" && Number.isSafeInteger(payload.parent_step_id) ? payload.parent_step_id : undefined;
            const anchor = activeReviewAnchor(steps.value, runId, parentStepId);
            const next = applyReviewProgress(
                reviewProgress.value,
                payload,
                Math.max(reviewProgressStartedAt.value, runStartedAt.value || 0),
                anchor,
            );
            if (next !== reviewProgress.value) {
                const current = next.find(item => item.id === payload.review_id);
                const previous = reviewProgress.value.find(item => item.id === current?.id || (
                    item.memberKey === current?.memberKey
                    && (!anchor || !item.anchor || item.anchor.stepId === anchor.stepId)
                ));
                if (current) {
                    if (!current.anchor || (previous?.id !== current.id && anchor)) current.anchor = anchor || current.anchor;
                    else if (!current.anchor.runId && runId) current.anchor = { ...current.anchor, runId };
                }
                reviewProgress.value = next;
                if (current && (previous?.phase !== current.phase || previous?.description !== current.description || previous?.id !== current.id)) {
                    appendLog(`[终审 · ${current.label} · ${current.model}] ${current.description}`);
                }
            }
            return;
        }

        // 动作阶段事件（如同步 MCP、装配系统提示词、等待首字）
        if (eventType === "action_phase") {
            const desc = toText(payload.description || payload.message);
            if (desc) {
                actionPhaseText.value = desc;
                appendLog(`[执行阶段] ${desc}`);
            }
            return;
        }

        // 🔄 异步子 Agent（审查与侦察）流式事件（实时推导中指示灯）
        if (eventType === "child_reviewer_stream" || eventType === "child_worker_stream") {
            const isWorkerStream = eventType === "child_worker_stream";
            const streamType = toText(payload.stream_type);
            const chunk = toText(payload.chunk);
            const childRunId = toText(payload.child_run_id) || (isWorkerStream ? "worker-1" : "reviewer-1");
            const explicitRoleLabel = toText(payload.role_label) || toText(payload.role);
            const reportedModel = toText(payload.model);
            const explicitModel = reportedModel || toText(payload.model_id);

            let worker = childRunId ? teamWorkers.value.find((w) => w.id === childRunId) : undefined;
            if (!worker && (!childRunId || childRunId === "reviewer-1" || childRunId === "worker-1")) {
                worker = teamWorkers.value.find((w) => w.id === (isWorkerStream ? "worker-1" : "reviewer-1"));
            }
            if (!worker) {
                const displayName = explicitRoleLabel
                    ? (isWorkerStream ? `侦察 · ${explicitRoleLabel}` : `审查 · ${explicitRoleLabel}`)
                    : (isWorkerStream ? "后台侦察工作者" : "代码质量审查员");
                worker = {
                    id: childRunId,
                    name: displayName,
                    role: isWorkerStream ? "worker" : "reviewer",
                    roleLabel: explicitRoleLabel || (isWorkerStream ? "侦察" : "审查员"),
                    model: explicitModel || undefined,
                    status: "running",
                    currentStep: isWorkerStream ? "正在后台独立检索源码并收集事实证据..." : "正在后台分析变更并审查潜在风险...",
                    currentTool: isWorkerStream ? "child_worker" : "child_reviewer",
                    progress: 35,
                    startedAt: Date.now(),
                    thought: "",
                };
                teamWorkers.value.push(worker);
            }

            if (explicitModel && !worker.model) worker.model = explicitModel;
            if (reportedModel && reportedModel !== worker.extra?.reportedModel) worker.extra = { ...worker.extra, reportedModel };
            if (explicitRoleLabel) worker.roleLabel = explicitRoleLabel;
            if (chunk) {
                let previews = workerPreviewStreams.get(childRunId);
                if (!previews) {
                    previews = {
                        thinking: createIncrementalThoughtPreview(),
                        content: createIncrementalThoughtPreview(),
                    };
                    // A resumed/restored worker may already contain an earlier prefix: seed once.
                    previews.thinking.append(worker.thought || "");
                    previews.content.append(worker.output || "");
                    workerPreviewStreams.set(childRunId, previews);
                }
                const kind = streamType === "thinking" ? "thinking" : "content";
                const preview = previews[kind].append(chunk);
                const previous = worker.livePreview;
                if (!previous || previous.streamType !== kind || previous.text !== preview.text
                    || previous.lineKey !== preview.lineKey) {
                    worker.livePreview = { ...preview, streamType: kind };
                }
            }
            if (streamType === "thinking") {
                worker.thought = (worker.thought || "") + chunk;
                worker.progress = Math.min(85, worker.progress + 1);
            } else {
                worker.output = (worker.output || "") + chunk;
                worker.progress = Math.min(95, worker.progress + 1);
            }
            return;
        }

        // 👣 异步子 Agent 单步动作通知 (动态步骤链)——worker 与 reviewer 同构
        if (eventType === "child_worker_action" || eventType === "child_reviewer_action") {
            const isReviewerAction = eventType === "child_reviewer_action";
            const childRunId = toText(payload.child_run_id);
            const stepNum = Number(payload.step) || 1;
            const action = toText(payload.action);
            const params = payload.params;
            const intent = toText(payload.intent || payload.description).trim();
            const reportedModel = toText(payload.model);
            const explicitModel = reportedModel || toText(payload.model_id);

            let worker = childRunId ? teamWorkers.value.find((w) => w.id === childRunId) : undefined;
            if (!worker && (!childRunId || childRunId === "worker-1" || childRunId === "reviewer-1")) {
                worker = teamWorkers.value.find((w) => w.id === (isReviewerAction ? "reviewer-1" : "worker-1"));
            }
            // 子任务动作先于流式卡片创建时，按真实 child id 建卡，避免丢失首个动作
            if (!worker && childRunId) {
                worker = {
                    id: childRunId,
                    name: isReviewerAction ? "代码质量审查员" : "后台侦察工作者",
                    role: isReviewerAction ? "reviewer" : "worker",
                    roleLabel: isReviewerAction ? "审查员" : "侦察",
                    model: explicitModel || undefined,
                    status: "running",
                    currentStep: isReviewerAction ? "正在审查..." : "正在后台执行…",
                    currentTool: isReviewerAction ? "child_reviewer" : "child_worker",
                    progress: 40,
                    startedAt: Date.now(),
                    thought: "",
                };
                teamWorkers.value.push(worker);
            }
            if (explicitModel && worker && !worker.model) worker.model = explicitModel;
            if (reportedModel && worker && reportedModel !== worker.extra?.reportedModel) worker.extra = { ...worker.extra, reportedModel };
            if (worker) {
                if (!worker.steps) {
                    worker.steps = [
                        {
                            stepNumber: 1,
                            title: "解析任务目标与安全作用域隔离",
                            tool: "task_init",
                            status: "succeeded",
                        },
                    ];
                }
                // 把之前的步骤置为 succeeded
                worker.steps.forEach((s) => {
                    if (s.status === "running") s.status = "succeeded";
                });

                let title = `执行 ${action}`;
                let fileName: string | undefined = undefined;
                let lineRange: string | undefined = undefined;
                let badgeLabel = "操作";
                let view: any = undefined;

                if (action === "deliberate") {
                    const rawDesc = (params as any)?.question || (params as any)?.task || (params as any)?.goal || (params as any)?.description || "";
                    const taskDesc = typeof rawDesc === "string" ? rawDesc.trim().replace(/\s+/g, " ") : "";
                    const truncatedDesc = taskDesc.length > 48 ? taskDesc.slice(0, 48) + "..." : taskDesc;
                    title = truncatedDesc ? `审查：${truncatedDesc}` : `生成审查判决`;
                    badgeLabel = "判决";
                } else if (params && typeof params === "object") {
                    const p = params as any;
                    if (p.path) {
                        fileName = p.path;
                        if (p.start_line) lineRange = `#L${p.start_line}-${p.end_line || p.start_line + 50}`;
                        if (action === "read_file" || action === "read") {
                            title = `读取 ${p.path}`;
                            badgeLabel = "读取";
                            view = {
                                kind: "read",
                                path: p.path,
                                start_line: p.start_line || 1,
                                end_line: p.end_line || 100,
                                total_lines: 100,
                            };
                        } else if (action === "edit_file" || action === "write_file") {
                            title = `修改 ${p.path}`;
                            badgeLabel = "操作";
                        } else {
                            title = `${action}: ${p.path}`;
                        }
                    } else if (p.command) {
                        title = `运行命令: ${p.command}`;
                        badgeLabel = "终端";
                        view = {
                            kind: "terminal",
                            command: p.command,
                            exit_code: 0,
                        };
                    } else if (p.query || p.pattern) {
                        const q = p.query || p.pattern;
                        title = `检索: ${q}`;
                        badgeLabel = "检索";
                        view = {
                            kind: "search",
                            query: q,
                            total_hits: 1,
                            truncated: false,
                            hits: [],
                        };
                    } else if (p.id) {
                        title = `重跑验证: ${p.id}`;
                        badgeLabel = "验证";
                    }
                }

                worker.steps.push({
                    stepNumber: Math.max(stepNum + 1, worker.steps.length + 1),
                    title,
                    description: intent || undefined,
                    tool: action,
                    action,
                    status: "running",
                    badgeLabel,
                    fileName,
                    lineRange,
                    view,
                    params,
                    timestamp: Date.now(),
                });
                // The new concrete action supersedes the preceding model stream.
                worker.livePreview = undefined;
                worker.currentStep = intent || title;
                worker.currentTool = action;
                worker.progress = Math.min(90, 20 + worker.steps.length * 15);
            }
            return;
        }

        // 等待事件不携带任务角色；未知 ID 可能是普通 shell job，不能据此虚构侦察子 Agent。
        // 已派发子 Agent 的卡片由其真实生命周期事件维护。
        if (eventType === "agent_waiting_jobs") {
            actionPhaseText.value = `⏳ ${toText(payload.message).trim() || "等待后台任务完成中..."}`;
            return;
        }

        // 大模型提炼的全局精炼任务标题更新
        if (eventType === "session_title_updated" && payload.title) {
            const newTitle = toText(payload.title);
            if (newTitle) {
                sessionTitle.value = newTitle;
            }
            return;
        }

        // 思考与流式内容事件（实时抓取每 chunk 吐字速率和首字 TTFT）
        if (payload.step_id !== undefined && payload.step_id !== null) {
            const parsedStep = Number(payload.step_id);
            if (!isNaN(parsedStep)) {
                activeStepNumber.value = Math.max(activeStepNumber.value, parsedStep + 1);
            }
        }
        if (eventType === "thinking" || eventType === "content_stream" || eventType === "summary_stream") {
            if (payload.live_speed !== undefined) {
                liveSpeed.value = Number(payload.live_speed);
            }
            if (payload.ttft_ms !== undefined) {
                liveTtft.value = Number(payload.ttft_ms);
            }
        }

        if (eventType === "shell_output_stream") {
            if (runTerminal.value) return;
            liveShellToken += 1;
            liveShellOutput.value = {
                command: toText(payload.command),
                tail: toText(payload.tail),
                elapsedMs: Number(payload.elapsed_ms) || 0,
                done: false,
            };
            return;
        }

        // Ignore unfinished prose even when attached to an older runtime.
        if (eventType === "review_format_retry_started" || eventType === "summary_stream"
            || eventType === "content_stream") return;

        if (eventType === "thinking") {
            const content = toText(payload.content);
            const done = payload.done === true;
            if (content) {
                queueThoughtDisplay(content);
            }
            if (done) {
                flushStreamDisplay();
                isThinking.value = false;
                thinkingCollapsed.value = true;
                if (thinkingStartTime.value) {
                    thinkingDurationMs.value = Date.now() - thinkingStartTime.value;
                }
            } else {
                if (!isThinking.value) {
                    isThinking.value = true;
                    thinkingStartTime.value = Date.now();
                    thinkingCollapsed.value = false;
                }
            }
            return;
        }

        // 工具事件直接走专用 handler
        if (eventType.includes("tool")) {
            handleToolEvent(payload);
            return;
        }

        // 大模型输出格式/语法错误拦截
        if (eventType === "llm_parse_error") {
            const errItem: LlmParseErrorItem = {
                stepId: numberOrUndefined(payload.step_id) ?? 0,
                tryIndex: numberOrUndefined(payload.try_index) ?? 1,
                error: toText(payload.error) || "模型未能输出合法 JSON 格式",
                rawResponse: toText(payload.raw_response) || "",
                thinkingText: toText(payload.thinking_text) || undefined,
                timestamp: Date.now(),
            };
            llmParseErrors.value.push(errItem);
            appendLog(`[⚠️ 模型格式异常·尝试${errItem.tryIndex}] ${errItem.error}`);
            return;
        }

        if (eventType === "child_task_progress") {
            const child = toText(payload.child_run_id);
            const event = asRecord(payload.event);
            const evType = toText(event.type);
            const toolName = toText(event.tool || event.action);
            const detail = toText(event.description || event.message || event.execution_status || evType);
            if (child && payload.review) {
                if (stoppedReviewIds.has(child)) return;
                const review = asRecord(payload.review);
                const parentRun = toText(review.parent_run_id);
                if (parentRun && reviewRunId.value && parentRun !== reviewRunId.value) return;
                const memberId = toText(review.member_id);
                if (memberId) {
                    reviewProgress.value = reviewProgress.value.map(member => {
                        if (member.id !== memberId || stoppedReviewIds.has(memberId)) return member;
                        const steps = updateReviewWorkerSteps(member.steps || [], event);
                        if (evType === "started" && member.phase === "preparing") {
                            return { ...member, childRunId: child, steps, phase: "waiting", description: "终审执行器已启动，等待模型响应" };
                        }
                        return { ...member, childRunId: child, steps };
                    });
                    return;
                }
                let worker = teamWorkers.value.find(item => item.id === child);
                if (!worker) {
                    const label = toText(review.label) || "审查员";
                    teamWorkers.value.push({
                        id: child, name: label, role: "reviewer", roleLabel: label, model: toText(review.model),
                        status: "running", currentStep: "审查 Agent 正在准备", progress: 0, startedAt: Date.now(),
                        extra: { reviewExecutor: true },
                    });
                    worker = teamWorkers.value[teamWorkers.value.length - 1];
                }
                worker.extra = { ...worker.extra, reviewExecutor: true };
                if (worker.extra.settledByHost) return;
                worker.steps = updateReviewWorkerSteps(worker.steps || [], event);
                const latest = worker.steps.at(-1);
                if (evType === "returned") {
                    const status = toText(event.execution_status);
                    worker.extra.settledByHost = ["succeeded", "failed", "cancelled", "invalid_output", "timed_out"].includes(status);
                    worker.status = status === "succeeded" ? "succeeded" : worker.extra.settledByHost ? "failed" : "challenged";
                    worker.currentStep = status === "succeeded" ? "已保存审查结果"
                        : status === "cancelled" ? "审查已停止"
                        : worker.extra.settledByHost ? "审查执行未完成" : "审查结果待核对";
                    if (event.duration_ms != null) worker.durationMs = numberOrUndefined(event.duration_ms);
                } else if (evType === "complete") {
                    worker.currentStep = "执行已结束，正在核对结算状态…";
                } else if (evType === "step_start" || evType === "step_done" || evType === "step_error") {
                    worker.currentTool = latest?.tool;
                    worker.currentStep = latest?.title || detail;
                } else if (evType === "action_phase" && detail) {
                    worker.currentStep = detail;
                }
                return;
            }
            if (child) {
                const worker = teamWorkers.value.find((w) => w.id === child);
                const alreadySettled = worker?.extra?.settledByHost === true;
                if (worker && !alreadySettled) {
                    if (toolName) worker.currentTool = toolName;
                    if (evType === "complete") {
                        // complete 仅表示子循环退出（无论成功或失败），不携带验收结果；终态以后台 settle 后的状态为准。
                        worker.currentStep = "执行已结束，正在核对结算状态…";
                    } else if (evType === "agent_paused") {
                        worker.currentStep = detail ? `⏸️ 等待回答: ${detail.split(/\r?\n/)[0].slice(0, 96)}` : "⏸️ 等待人工回答";
                    } else if (evType === "step_error") {
                        worker.currentStep = detail ? `⚠️ ${detail.split(/\r?\n/)[0].slice(0, 100)}` : "步骤执行异常";
                    } else if (detail && detail !== "执行操作") {
                        worker.currentStep = detail.split(/\r?\n/)[0].slice(0, 120);
                    }
                }
                if (evType === "complete" && !alreadySettled) {
                    // 结算事务可能晚于 complete 事件：未结算或查询失败时按退避重试；乱序的旧“运行中”结果由 apply 内的终态保护丢弃。
                    const sessionSnap = activeSessionId.value;
                    void settleWithRetry(
                        () => invoke<Record<string, unknown> & { child_run_id: string }>("control_child_task", {
                            sessionId: sessionSnap,
                            action: "status",
                            params: { child_run_id: child },
                        }),
                        (settled) => { if (sessionSnap === activeSessionId.value) applySettledChildTaskToWorker(settled); },
                        { shouldStop: () => sessionSnap !== activeSessionId.value },
                    );
                }
                if (typeof window !== "undefined") {
                    window.dispatchEvent(new CustomEvent("agent:child-task-progress", {
                        detail: { sessionId: activeSessionId.value, childRunId: child, event },
                    }));
                }
            }
            appendLog(`↳ 子任务 ${child}: ${detail}`);
            return;
        }

        // ask_human 暂停：只接收受控 form JSON，未知结构退回为普通文本回答。
        if (eventType === "agent_paused") {
            const message = toText(payload.message) || "Agent 正在等待你的输入。";
            const runId = toText(payload.run_id || payload.runId);
            const waitId = toText(payload.wait_id || payload.waitId);
            executionRevision++;
            setHumanWait(runId && waitId ? { kind: "live", runId, waitId } : null, message, payload.form);
            appendLog(`⏸️ [人类协助] ${message}`);
            autoScrollToBottom();
            return;
        }

        // 新规划步骤 step_new
        if (eventType === "step_new") {
            const rawStep = asRecord(payload.step);
            const stepId = numberOrUndefined(rawStep.id) ?? steps.value.length;
            const description = toText(rawStep.description) || "执行新步骤";
            const tool = toText(rawStep.tool) || "action";
            const command = rawStep.command;
            const thoughtText = toText(rawStep.thought);
            const reflection = toText(rawStep.reflection);

            let lastIdx = -1;
            for (let i = steps.value.length - 1; i >= 0; i--) {
                if (steps.value[i].stepId === stepId) {
                    lastIdx = i;
                    break;
                }
            }
            const isRetry = lastIdx >= 0 && (steps.value[lastIdx].status === "failed" || steps.value[lastIdx].status === "succeeded" || steps.value[lastIdx].status === "challenged");

            const fallbackPlanId = steps.value.length > 0 ? (steps.value[steps.value.length - 1].planId || "plan-default") : "plan-default";
            const fallbackPlanTitle = steps.value.length > 0 ? (steps.value[steps.value.length - 1].planTitle || "执行任务") : "执行任务";

            const stepItem: AgentStepItem = {
                id: isRetry ? `step-${stepId}-attempt-${steps.value.length}` : `step-${stepId}`,
                stepId,
                description,
                planId: toText(rawStep.plan_id) || fallbackPlanId,
                planTitle: sanitizePlanTitle(toText(rawStep.plan_title), toText(currentGoal.value)) || fallbackPlanTitle,
                modelTier: toText(rawStep.model_tier) || undefined,
                reflection,
                thought: thoughtText,
                thinking: toText(rawStep.thinking) || undefined,
                finding: toText(rawStep.finding) || undefined,
                findingKind: (rawStep.finding_kind || rawStep.findingKind) as any || undefined,
                tool,
                action: toText(rawStep.action) || tool,
                source: sourceFrom("", tool),
                status: "pending",
                params: isDeliveryCheckStep({ tool, action: toText(rawStep.action) }) ? undefined : rawStep.params ?? command,
                rawParams: isDeliveryCheckStep({ tool, action: toText(rawStep.action) }) ? undefined : rawStep.params ?? command,
                timestamp: Date.now(),
            };

            if (lastIdx >= 0 && !isRetry) {
                steps.value[lastIdx] = { ...steps.value[lastIdx], ...stepItem };
            } else {
                steps.value.push(stepItem);
            }
            if (!sessionTitle.value && stepItem.planTitle && stepItem.planTitle !== "执行任务" && stepItem.planTitle !== "分析项目环境") {
                sessionTitle.value = stepItem.planTitle;
            }
            syncWorkersFromStep(stepItem);
            appendLog(`[规划新步骤 #${stepId + 1}] ${description}`);
            autoScrollToBottom();
            return;
        }

        function getLatestStep(stepId: number): AgentStepItem | undefined {
            for (let i = steps.value.length - 1; i >= 0; i--) {
                if (steps.value[i].stepId === stepId) {
                    return steps.value[i];
                }
            }
            return undefined;
        }

        // 步骤开始 step_start
        if (eventType === "step_start") {
            const stepId = numberOrUndefined(payload.step_id) ?? 0;
            const existing = getLatestStep(stepId);
            if (existing?.status === "pending") {
                existing.status = "running";
                if (payload.description) existing.description = toText(payload.description);
            }
            appendLog(`[步骤开始 #${stepId + 1}] ${existing?.description || ""}`);
            return;
        }

        // 步骤完成 step_done
        if (eventType === "step_done") {
            const stepId = numberOrUndefined(payload.step_id) ?? 0;
            const existing = getLatestStep(stepId);
            if (existing) {
                if (payload.output_id) existing.outputId = toText(payload.output_id);
                // A step can finish recording output while its delivery is still rejected.
                existing.status = payload.status === "finish_challenged" || existing.status === "challenged"
                    ? "challenged" : "succeeded";
                if (payload.finding) existing.finding = toText(payload.finding);
                if (payload.finding_kind || payload.findingKind) existing.findingKind = (payload.finding_kind || payload.findingKind) as any;
                if (payload.metrics || payload.token_usage) {
                    const rawM = asRecord(payload.metrics || payload.token_usage);
                    existing.metrics = {
                        ...existing.metrics,
                        promptTokens: numberOrUndefined(rawM.prompt_tokens ?? rawM.promptTokens) ?? existing.metrics?.promptTokens,
                        completionTokens: numberOrUndefined(rawM.completion_tokens ?? rawM.completionTokens) ?? existing.metrics?.completionTokens,
                        totalTokens: numberOrUndefined(rawM.total_tokens ?? rawM.totalTokens) ?? existing.metrics?.totalTokens,
                        cachedTokens: numberOrUndefined(rawM.cached_tokens ?? rawM.cachedTokens) ?? existing.metrics?.cachedTokens,
                        cacheHitRate: numberOrUndefined(rawM.cache_hit_rate ?? rawM.cacheHitRate) ?? existing.metrics?.cacheHitRate,
                        tokensPerSecond: numberOrUndefined(rawM.tokens_per_second ?? rawM.tokensPerSecond) ?? existing.metrics?.tokensPerSecond,
                        ttftMs: numberOrUndefined(rawM.ttft_ms ?? rawM.ttftMs) ?? existing.metrics?.ttftMs,
                        thinkingDurationMs: numberOrUndefined(rawM.thinking_duration_ms ?? rawM.thinkingDurationMs) ?? existing.metrics?.thinkingDurationMs,
                        toolDurationMs: numberOrUndefined(rawM.tool_duration_ms ?? rawM.toolDurationMs) ?? existing.metrics?.toolDurationMs,
                        totalDurationMs: numberOrUndefined(rawM.total_duration_ms ?? rawM.totalDurationMs) ?? existing.metrics?.totalDurationMs,
                    };
                }
                if (payload.output) {
                    existing.result = payload.output;
                    existing.rawResult = payload.output;
                }
            }
            if (existing) syncWorkersFromStep(existing);
            appendLog(`[步骤完成 #${stepId + 1}] ${existing?.description || ""}`);
            autoScrollToBottom();
            return;
        }

        // 步骤异常 step_error (单步报错重试，不是整个任务终态)
        if (eventType === "step_error") {
            const stepId = numberOrUndefined(payload.step_id) ?? 0;
            const existing = getLatestStep(stepId);
            if (existing) {
                if (payload.output_id) existing.outputId = toText(payload.output_id);
                existing.status = "failed";
                if (payload.view && typeof payload.view === "object") {
                    existing.view = payload.view as AgentStepItem["view"];
                }
                if (payload.metrics || payload.token_usage) {
                    const rawM = asRecord(payload.metrics || payload.token_usage);
                    existing.metrics = {
                        ...existing.metrics,
                        promptTokens: numberOrUndefined(rawM.prompt_tokens ?? rawM.promptTokens) ?? existing.metrics?.promptTokens,
                        completionTokens: numberOrUndefined(rawM.completion_tokens ?? rawM.completionTokens) ?? existing.metrics?.completionTokens,
                        totalTokens: numberOrUndefined(rawM.total_tokens ?? rawM.totalTokens) ?? existing.metrics?.totalTokens,
                        cachedTokens: numberOrUndefined(rawM.cached_tokens ?? rawM.cachedTokens) ?? existing.metrics?.cachedTokens,
                        cacheHitRate: numberOrUndefined(rawM.cache_hit_rate ?? rawM.cacheHitRate) ?? existing.metrics?.cacheHitRate,
                        tokensPerSecond: numberOrUndefined(rawM.tokens_per_second ?? rawM.tokensPerSecond) ?? existing.metrics?.tokensPerSecond,
                        ttftMs: numberOrUndefined(rawM.ttft_ms ?? rawM.ttftMs) ?? existing.metrics?.ttftMs,
                        thinkingDurationMs: numberOrUndefined(rawM.thinking_duration_ms ?? rawM.thinkingDurationMs) ?? existing.metrics?.thinkingDurationMs,
                        toolDurationMs: numberOrUndefined(rawM.tool_duration_ms ?? rawM.toolDurationMs) ?? existing.metrics?.toolDurationMs,
                        totalDurationMs: numberOrUndefined(rawM.total_duration_ms ?? rawM.totalDurationMs) ?? existing.metrics?.totalDurationMs,
                    };
                }
                if (payload.output) {
                    existing.result = payload.output;
                    existing.rawResult = payload.output;
                }
            }
            if (existing) syncWorkersFromStep(existing);
            appendLog(`[步骤遇到错误 #${stepId + 1}] ${existing?.description || ""}`);
            autoScrollToBottom();
            return;
        }

        // 任务终态：完成 complete / 终态失败 fatal_error
        if (eventType === "complete" || eventType === "finish") {
            const isSuccess = payload.success !== false;
            completeRun(payload, isSuccess);
            return;
        }

        if (eventType === "fatal_error" || eventType === "task_failed") {
            completeRun(payload, false);
            return;
        }

        const state = payload.state ? normalizeState(payload.state) : undefined;
        if (state) setRunState(state, toText(payload.message || payload.description) || undefined);
    }

    function handleLog(payload: unknown) {
        if (runTerminal.value) return;
        appendLog(payload);
    }

    function handleContext(payload: unknown) {
        if (runTerminal.value) return;
        const data = asRecord(payload);
        if (!belongsToActiveRun(data)) return;
        latestContext.value = data;
        const candidates = [data.resources, data.resource, asRecord(data.context).resources, asRecord(data.data).resources]
            .flatMap((entry) => Array.isArray(entry) ? entry : entry ? [entry] : []);
        const nextResources = mergeContextResources(candidates);
        if (nextResources.length) scheduleResourceRefresh();
        const summary = toText(data.summary || data.message || asRecord(data.context).summary);
        if (summary) {
            appendLog(`[上下文更新] ${summary}`);
        }
    }

    function resetRunTelemetry(keepCompleted = false) {
        if (!keepCompleted) {
            tokenUsage.value = null;
            lastRunTelemetry.value = null;
        }
        liveSpeed.value = null;
        liveTtft.value = null;
        activeStepNumber.value = 1;
        elapsedSeconds.value = 0;
    }

    function clearSession(preserveReview = false) {
        resetRunTelemetry(preserveReview);
        clearStreamDisplay();
        runTerminal.value = true;
        clearLiveShellOutput();
        steps.value = [];
        selectedStepId.value = null;
        thought.value = "";
        isThinking.value = false;
        thinkingCollapsed.value = false;
        thinkingStartTime.value = null;
        thinkingDurationMs.value = 0;
        logs.value = [];
        humanInterventions.value = [];
        llmParseErrors.value = [];
        teamWorkers.value = [];
        workerPreviewStreams.clear();
        clearResources();
        actionPhaseText.value = "";
        if (!preserveReview) {
            stoppedReviewIds.clear();
            reviewProgress.value = [];
            reviewProgressStartedAt.value = 0;
            reviewRunId.value = '';
        }
        completionMessage.value = "";

        finishOutput.value = null;
        hasError.value = false;
        currentGoal.value = "";
        clearHumanWait();
        // Input typed during ensureSession belongs to the follow-up already.
        if (!pendingStart.value) humanInput.value = "";
        stopRequested.value = false;
        activeRunId.value = null;
        liveStepsRunId.value = null;
        stoppingRunId = null;
        runStartedAt.value = null;
        setRunState("idle");
    }

    function clearHumanWait() {
        humanWait.value = null;
        pauseReason.value = "";
        pausedStepId.value = undefined;
        humanForm.value = null;
    }

    function setHumanWait(target: HumanWaitTarget | null, question: string, form: unknown) {
        humanWait.value = target;
        isRunning.value = true;
        isThinking.value = false;
        runTerminal.value = false;
        pauseReason.value = question;
        pausedStepId.value = findPausedStepId(steps.value);
        humanForm.value = normalizeHumanForm(form, question);
        setRunState("waiting_for_human", question);
    }

    function adoptLiveRun(runId: string, goal: string, startedAt: unknown) {
        if (activeRunId.value === runId) {
            if (goal && !currentGoal.value) currentGoal.value = goal;
            return;
        }
        const ownStart = awaitingRunStart && startingDesktopRunId === runId;
        const deferredStop = deferredStopRunId === runId;
        if (!ownStart) {
            resetRunTelemetry();
            runGeneration++;
            stopRequested.value = false;
            stoppingRunId = null;
            pendingReplacementGoal.value = null;
        }
        awaitingRunStart = false;
        clearStreamDisplay();
        if (liveStepsRunId.value && liveStepsRunId.value !== runId) {
            steps.value = [];
            teamWorkers.value = [];
            workerPreviewStreams.clear();
            humanInterventions.value = [];
            selectedStepId.value = null;
        }
        clearHumanWait();
        liveStepsRunId.value = runId;
        activeRunId.value = runId;
        if (ownStart) settleStart(runId, true);
        reviewProgress.value = [];
        reviewProgressStartedAt.value = Date.now();
        stoppedReviewIds.clear();
        reviewRunId.value = runId;
        if (goal || !ownStart) currentGoal.value = goal;
        runTerminal.value = false;
        completionMessage.value = "";

        finishOutput.value = null;
        isRunning.value = true;
        isThinking.value = true;
        runStartedAt.value = historyRuns.value.find(run => run.id === runId)?.startedAt
            ?? traceTimestamp(startedAt);
        startElapsedTimer();
        setRunState("executing", "Agent 正在执行任务...");
        if (deferredStop) {
            deferredStopRunId = null;
            stopRequested.value = true;
            void sendStopForRun(activeSessionId.value, runId);
        }
    }

    async function syncExecutionSnapshot() {
        const session = activeSessionId.value;
        if (disposed || session.startsWith("draft-")) return;
        const revision = executionRevision;
        const request = ++executionSnapshotRequest;
        const isCurrent = () => !disposed && session === activeSessionId.value
            && revision === executionRevision && request === executionSnapshotRequest;
        try {
            const snapshot = await invoke<AgentExecutionSnapshot>("get_agent_execution_snapshot", { sessionId: session });
            if (!isCurrent()) return;
            const active = snapshot?.active;
            if (active && !completedRunIds.has(active.run_id)) {
                adoptLiveRun(active.run_id, active.goal || "", active.started_at);
                if (runTerminal.value) return;
                if (active.wait_id) {
                    const current = humanWait.value;
                    if (current?.kind !== "live" || current.runId !== active.run_id || current.waitId !== active.wait_id) {
                        setHumanWait(
                            { kind: "live", runId: active.run_id, waitId: active.wait_id },
                            active.question || "Agent 正在等待你的输入。",
                            active.form,
                        );
                    }
                } else if (active.work_queued) {
                    isThinking.value = false;
                    setRunState("queued");
                } else if (runState.value === "queued") {
                    isThinking.value = true;
                    setRunState("preparing");
                } else if (isWaitingForHuman.value) {
                    clearHumanWait();
                    setRunState("executing");
                }
                return;
            }
            if (activeLocalRunCount > 0 || awaitingRunStart || stopRequested.value) return;
            const saved = snapshot?.waiting_checkpoint;
            if (saved) {
                activeRunId.value = null;
                currentGoal.value = saved.user_goal;
                setHumanWait(
                    { kind: "saved", version: saved.version },
                    saved.last_error || "已保存的任务正在等待你的输入。",
                    saved.form,
                );
            } else if (isRunning.value) {
                // 后台已退出时，终态事件可能还在路上。先同步历史，再开放续跑入口。
                await loadRunTraces();
                if (!isCurrent() || stopRequested.value || !isRunning.value) return;
                activeRunId.value = null;
                isRunning.value = false;
                isThinking.value = false;
                runTerminal.value = true;
                clearHumanWait();
                stopElapsedTimer();
                setRunState("idle");
            }
        } catch (error) {
            if (isCurrent()) appendLog(`[运行态同步失败] ${toText(error)}`);
        }
    }

    async function setupListeners(sid: string) {
        if (disposed) return;
        clearStreamDisplay();
        unlisteners.forEach((unlisten) => unlisten());
        unlisteners = [];
        const generation = ++listenerGeneration;
        const isCurrent = () => !disposed && generation === listenerGeneration && sid === activeSessionId.value;
        const registrations: Promise<void>[] = [];
        const register = async (channel: string, handler: (payload: unknown) => void) => {
            try {
                const unlisten = await listen<unknown>(channel, (event) => {
                    if (isCurrent()) return handler(event.payload);
                });
                if (isCurrent()) unlisteners.push(unlisten);
                else unlisten();
            } catch (error) {
                if (isCurrent()) appendLog(`[监听失败] ${channel}: ${toText(error)}`);
            }
        };
        // 会话事件中枢（notify_session_event 的桌面侧落点）：
        // message = run 中段人工应答/新消息已落库 → 立即重拉对话气泡，
        // 否则"人的回答"只在 run 边界（started/done）才刷新上屏。
        registrations.push(register("channel-session-event", async (payload: any) => {
            if (payload?.session_id !== sid) return;
            if (payload?.kind === "work_queued" || payload?.kind === "work_started") {
                await syncExecutionSnapshot();
                return;
            }
            if (payload?.kind !== "message") return;
            try {
                await loadConversation();
            } catch (error) {
                appendLog(`[消息刷新失败] ${toText(error)}`);
            }
        }));
        registrations.push(register(`agent-run-state-${sid}`, (payload) => handleRunState(asRecord(payload))));
        registrations.push(register(`agent-progress-${sid}`, (payload) => handleProgress(asRecord(payload))));
        registrations.push(register(`agent-log-${sid}`, handleLog));
        registrations.push(register(`agent-context-${sid}`, handleContext));
        registrations.push(register(`agent-tool-event-${sid}`, (payload) => handleToolEvent(asRecord(payload))));
        registrations.push(register("channel-run-started", async (payload: any) => {
            if (payload?.session_id === sid) {
                const startedRunId = toText(payload.run_id);
                if (!startedRunId || completedRunIds.has(startedRunId)) return;
                executionRevision++;
                adoptLiveRun(startedRunId, toText(payload.goal), payload.at);
                await loadRunTraces();
                if (isCurrent()) await loadConversation();
            }
        }));
        registrations.push(register("channel-run-done", async (payload: any) => {
            if (payload?.session_id === sid) {
                const doneRunId = toText(payload?.run_id);
                const doneStatus = toText(payload?.status);
                const isDeletedSession = doneStatus === "deleted";
                // 收尾通知来自已保存的终态，历史列表可能仍然显示同一轮运行中。
                if (doneRunId && doneRunId === liveStepsRunId.value && ["done", "succeeded"].includes(doneStatus)) {
                    confirmedDeliveryRunId.value = doneRunId;
                }
                const recordDoneRun = () => {
                    if (!doneRunId) return;
                    completedRunIds.add(doneRunId);
                    if (completedRunIds.size > 50) {
                        const first = completedRunIds.values().next().value;
                        if (first) completedRunIds.delete(first);
                    }
                };
                if (!awaitingRunStart && activeLocalRunCount === 0 && pendingStopCommand) {
                    await pendingStopCommand;
                }
                if (!isCurrent()) return;
                if (!isDeletedSession && humanWait.value?.kind === "saved" && !activeRunId.value) {
                    recordDoneRun();
                    await loadRunTraces();
                    if (isCurrent()) await loadConversation();
                    return;
                }
                const initialDecision = evaluateRunDoneEvent({
                    isDeletedSession,
                    awaitingRunStart,
                    stopRequested: stopRequested.value,
                    activeLocalRunCount,
                    stoppingRunId,
                    activeRunId: activeRunId.value,
                    doneRunId,
                });
                if (!initialDecision.acceptRunEnd) {
                    // 启动窗口内或非当前目标 ID（含目标 ID 尚未取得时的旧事件）：
                    // 只做数据同步，严禁重置运行态、停计时器或提前放行。
                    recordDoneRun();
                    try {
                        await loadRunTraces();
                        await loadConversation();
                    } catch (error) {
                        appendLog(`[后台同步失败] ${toText(error)}`);
                    }
                    return;
                }
                const currentGenAtDone = runGeneration;
                const finishedActiveRun = !!doneRunId && doneRunId === activeRunId.value;
                executionRevision++;
                // 目标 ID 已核对匹配，再重置运行态，避免旧任务或无 ID 事件提前清掉 isRunning。
                isRunning.value = false;
                isThinking.value = false;
                clearHumanWait();
                if (!doneRunId || activeRunId.value === doneRunId || isDeletedSession) {
                    activeRunId.value = null;
                }
                stopElapsedTimer();
                try {
                    await loadRunTraces();
                    if (isCurrent()) await loadConversation();
                } catch (error) {
                    appendLog(`[后台同步失败] ${toText(error)}`);
                } finally {
                    recordDoneRun();
                    if (isCurrent() && currentGenAtDone === runGeneration) {
                        if (activeLocalRunCount === 0 && pendingStopCommand) {
                            await pendingStopCommand;
                        }
                        if (currentGenAtDone === runGeneration && (!activeRunId.value || activeRunId.value === doneRunId)) {
                            const finalDecision = evaluateRunDoneEvent({
                                isDeletedSession,
                                awaitingRunStart,
                                stopRequested: stopRequested.value,
                                activeLocalRunCount,
                                stoppingRunId,
                                activeRunId: activeRunId.value,
                                doneRunId,
                            });
                            if (finalDecision.acceptRunEnd || initialDecision.acceptRunEnd) {
                                isRunning.value = false;
                                isThinking.value = false;
                            }
                            if (finalDecision.releaseStop) {
                                stoppingRunId = null;
                                stopRequested.value = false;
                            }
                            if (isDeletedSession) {
                                pendingReplacementGoal.value = null;
                                clearQueuedGoals();
                            } else if (finishedActiveRun && activeLocalRunCount === 0) {
                                // Work and channel runs have no local invoke().finally.
                                // Only the matching terminal event may advance this tab.
                                startNextGoal();
                            }
                        }
                    }
                }
            }
        }));
        await Promise.all(registrations);
    }

    let creatingSession: Promise<string> | null = null;
    async function ensureSession(): Promise<string> {
        if (creatingSession) return creatingSession;
        if (!activeSessionId.value.startsWith("draft-")) return activeSessionId.value;
        creatingSession = (async () => {
            const rawProjectId = typeof options?.projectId === "function" ? options.projectId() : options?.projectId;
            const initialTitle = "新对话";
            const created = await invoke<{ id: string }>(rawProjectId ? "create_agent_project_session" : "create_session", {
                ...(rawProjectId ? { projectId: rawProjectId } : {}),
                title: initialTitle,
                modelId: modelRouting.value?.pro || "",
            });
            const oldId = activeSessionId.value;
            activeSessionId.value = created.id;
            await setupListeners(created.id);
            options?.onPromote?.(oldId, created.id, initialTitle, rawProjectId);
            return created.id;
        })();
        try { return await creatingSession; }
        finally { creatingSession = null; }
    }

    async function runAgent(
        nextGoal?: string,
        attachments?: ParsedAttachment[],
        taskStartMode?: "resume" | "new",
        waitingCheckpointVersion?: number,
    ) {
        const requestedGoal = (nextGoal ?? goalInput.value).trim();
        if (!requestedGoal || pendingStart.value || disposed || isRunning.value || stopRequested.value) return;
        const desktopRunId = newDesktopId();
        let resolve!: (ok: boolean) => void;
        const ready = new Promise<boolean>(done => { resolve = done; });
        pendingStart.value = { id: desktopRunId, ready, resolve };
        if (initialExecutionSync) await initialExecutionSync;
        if (disposed || isRunning.value || stopRequested.value) return settleStart(desktopRunId, false);
        // 不按消息关键词猜意图；失败/取消后默认续跑，排队/目标替换显式新任务。
        const selectedTaskMode = taskStartMode ?? (canResumeTask.value ? "resume" : undefined);
        const requestedPlanMode = selectedTaskMode === "resume" ? undefined : planMode.value;

        let currentSessionId: string;
        try { currentSessionId = await ensureSession(); }
        catch (err) { appendLog(`[会话持久化异常] ${toText(err)}`); return settleStart(desktopRunId, false); }
        if (disposed || isRunning.value || stopRequested.value) return settleStart(desktopRunId, false);

        const currentGeneration = ++runGeneration;
        executionRevision++;
        // 关键修复：点击发送后，第一步立即重置并更新运行态，使气泡与规划指示 0ms 即刻上屏响应！
        clearSession();
        runTerminal.value = false;
        currentGoal.value = requestedGoal;
        goalInput.value = "";
        runStartedAt.value = Date.now();
        isRunning.value = true;
        isThinking.value = true;
        thought.value = "正在连接模型并深度思考规划执行步骤...";
        setRunState("planning", "正在连接模型并深度思考规划执行步骤。");
        startElapsedTimer();
        autoScrollToBottom();

        // 静默预加载历史运行轨迹，绝不阻塞用户首帧交互
        void loadRunTraces();

        // 进入启动窗口：invoke 在途且 channel-run-started 未到达期间，迟到的旧代 run-done 不得重置运行态
        startingDesktopRunId = desktopRunId;
        awaitingRunStart = true;
        activeLocalRunCount += 1;
        try {
            await invoke("run_agent_main_loop", {
                modelRouting: modelRoutingForRun(),
                goal: currentGoal.value,
                autoPilot: autoPilot.value,
                planMode: requestedPlanMode,
                taskStartMode: selectedTaskMode,
                waitingCheckpointVersion,
                desktopRunId,
                sessionId: currentSessionId,
                logContext: logContext.value,
                transientLlmRequestRetries: retryAttempts.value === 0 ? 1 : Math.min(100, Math.max(1, retryAttempts.value + 1)),
                attachments: attachments && attachments.length > 0 ? attachments : undefined,
            });
        } catch (error) {
            if (disposed || currentGeneration !== runGeneration) return;
            const message = toText(error) || "任务初始化失败。";
            completionMessage.value = message;
            hasError.value = true;
            setRunState("failed", message);
            appendLog(`[启动异常] ${message}`);
            try {
                await loadConversation();
                await loadRunTraces();
            } catch {
                // 忽略恢复时的辅助同步异常
            }
        } finally {
            activeLocalRunCount = Math.max(0, activeLocalRunCount - 1);
            settleStart(desktopRunId, false);
            if (startingDesktopRunId === desktopRunId) startingDesktopRunId = null;
            if (deferredStopRunId === desktopRunId) deferredStopRunId = null;
            if (!disposed && currentGeneration === runGeneration) {
                // 停止请求本身也要返回，避免迟到的停止信号落到下一轮。
                if (pendingStopCommand) await pendingStopCommand;
                if (currentGeneration !== runGeneration) return;
                // 本代任务终结，退出启动窗口；若已被新一代接管（else 分支），绝不触碰新代设置的标记
                awaitingRunStart = false;
                isRunning.value = false;
                isThinking.value = false;
                activeRunId.value = null;
                stoppingRunId = null;
                stopElapsedTimer();
                try {
                    await loadConversation();
                    await loadRunTraces();
                    // 关键保护：await 出让事件循环期间，若用户已触发新一代任务启动，严禁旧收尾踩踏清空新状态
                    if (currentGeneration !== runGeneration) {
                        appendLog(`[生命周期同步] 异步加载期间已由新代数任务(#${runGeneration})接管，跳过旧任务(#${currentGeneration})的清理。`);
                        return;
                    }
                    const newest = historyRuns.value[historyRuns.value.length - 1];
                    if (newest && newest.id === liveStepsRunId.value && ["succeeded", "failed", "cancelled"].includes(newest.status)) {
                        // 收尾保留本轮终审诊断；下次运行仍完整清空，且不写入真实历史。
                        clearSession(true);
                        autoScrollToBottom(false);
                    }
                } catch (syncErr) {
                    appendLog(`[收尾数据同步异常] ${toText(syncErr)}`);
                }
                if (currentGeneration !== runGeneration) {
                    return;
                }
                stopRequested.value = false;
                if (waitingCheckpointVersion !== undefined && hasError.value) {
                    await syncExecutionSnapshot();
                }
                startNextGoal();
            } else {
                appendLog(`[生命周期同步] 检测到已由新代数任务(#${runGeneration})接管，跳过旧任务(#${currentGeneration})终态清理。`);
            }
        }
    }

    function startNextGoal() {
        if (disposed || pendingStart.value || isRunning.value || activeRunId.value
            || stopRequested.value || activeLocalRunCount > 0) return;
        if (!pendingReplacementGoal.value && !queuedGoals.value.length) return;
        // A tab can briefly return to idle while its history refreshes. Keep
        // unsent text when automatically advancing to the next explicit goal.
        if (!humanInput.value && goalInput.value) humanInput.value = goalInput.value;
        if (pendingReplacementGoal.value) {
            startPendingReplacement();
            return;
        }
        const next = queuedGoals.value.shift();
        if (next) {
            appendLog(`[启动排队任务] ${next.text}`);
            void runAgent(next.text, next.attachments, "new");
        }
    }

    function startPendingReplacement() {
        const next = pendingReplacementGoal.value;
        if (!next || next.awaitingReceipt || pendingStart.value || isRunning.value || stopRequested.value || activeLocalRunCount > 0) return false;
        pendingReplacementGoal.value = null;
        void runAgent(next.text, next.attachments, "new");
        return true;
    }

    async function endTaskAndStartNew(text: string, attachments?: ParsedAttachment[]) {
        if (!text.trim() || stopRequested.value || isSendingHuman.value || pendingReplacementGoal.value) return false;
        if (!isRunning.value && activeLocalRunCount === 0) {
            void runAgent(text, attachments, "new");
            return true;
        }
        pendingReplacementGoal.value = { text, attachments, afterStop: true };
        // A terminal state event can precede the return of the desktop command.
        // Its finally block starts the replacement after the old run releases ownership.
        if (!isRunning.value) return true;
        if (!await requestStop()) return false;
        if (pendingReplacementGoal.value?.afterStop) startPendingReplacement();
        return true;
    }

    async function runReadOnlyRegression() {
        if (isRunning.value) return;
        try {
            const started = asRecord(await invoke<unknown>("start_background_agent_evaluation", {
                modelRouting: modelRoutingForRun(),
            }));
            const backgroundSessionId = toText(started.session_id || started.sessionId);
            const evaluationId = toText(started.evaluation_id || started.evaluationId);
            const minutes = numberOrUndefined(started.max_duration_minutes || started.maxDurationMinutes) ?? 30;
            if (!backgroundSessionId || !evaluationId) {
                throw new Error("后台评测启动命令未返回会话标识。");
            }
            appendLog(`[后台回归评测] 已启动独立会话 ${backgroundSessionId}（评测 ${evaluationId}，最长 ${minutes} 分钟）。运行不依赖当前页面；报告将自动写入本地评测目录。`);
        } catch (error) {
            appendLog(`[后台回归评测启动失败] ${toText(error)}`);
        }
    }
    async function stopReview(reviewId: string) {
        if (!activeSessionId.value || !isRunning.value) throw new Error('当前任务未在运行');
        const sid = activeSessionId.value;
        const outcome = await invoke<{ stopped: boolean }>('stop_review_member', { sessionId: sid, reviewId });
        if (activeSessionId.value === sid) handleProgress({ type: 'review_member_stopped', review_id: reviewId, stopped: outcome.stopped });
    }

    async function requestStop() {
        if (!isRunning.value || stopRequested.value) return false;
        const session = activeSessionId.value;
        const target = humanWait.value;
        const runId = activeRunId.value;
        if (!runId && target?.kind !== "saved" && !awaitingRunStart) return false;
        flushStreamDisplay();
        stopRequested.value = true;
        stoppingRunId = null;
        statusDescription.value = "正在安全停止当前任务...";
        appendLog("[停止请求] 正在停止当前任务。");
        if (target?.kind === "saved") {
            try {
                await invoke("cancel_agent_waiting_checkpoint", { sessionId: session, checkpointVersion: target.version });
                if (!disposed && session === activeSessionId.value && humanWait.value === target) {
                    executionRevision++;
                    clearHumanWait();
                    stopRequested.value = false;
                    setRunState("cancelled", "已停止保存的人工等待。");
                    await loadRunTraces();
                }
                return true;
            } catch (error) {
                if (!disposed && session === activeSessionId.value && humanWait.value === target) {
                    pendingReplacementGoal.value = null;
                    stopRequested.value = false;
                    appendLog(`[停止失败] ${toText(error)}`);
                    await syncExecutionSnapshot();
                }
                return false;
            }
        }
        // Existing desktop requests may still be before the run-started event.
        // Remember the click, then issue a scoped cancellation once its run ID is known.
        if (runId) return sendStopForRun(session, runId);
        deferredStopRunId = startingDesktopRunId;
        return true;
    }

    async function sendStopForRun(session: string, runId: string) {
        stoppingRunId = runId;
        const generation = runGeneration;
        const isCurrent = () => !disposed && session === activeSessionId.value
            && generation === runGeneration && stoppingRunId === runId;
        const command = invoke<CancelAgentRunResult>("cancel_agent_execution", { sessionId: session, runId })
            .catch((error) => {
                if (isCurrent()) appendLog(`[停止指令] ${toText(error)}`);
                return null;
            });
        pendingStopCommand = command;
        const outcome = await command;
        if (pendingStopCommand === command) pendingStopCommand = null;
        if (!isCurrent()) return false;
        if (completedRunIds.has(runId)) return true;
        if (outcome?.delivered && (!outcome.active_run_id || outcome.active_run_id === runId)) return true;

        if (pendingReplacementGoal.value?.afterStop) pendingReplacementGoal.value = null;
        stoppingRunId = null;
        stopRequested.value = false;
        statusDescription.value = "停止信号未送达目标任务，正在同步运行状态。";
        await syncExecutionSnapshot();
        return false;
    }

    async function answerHuman(answer: string, attachments?: ParsedAttachment[], expectedWaitKey?: string | null) {
        const message = answer.trim();
        if (!message || isSendingHuman.value || stopRequested.value || !isWaitingForHuman.value
            || (expectedWaitKey !== undefined && expectedWaitKey !== humanWaitKey.value)) return false;
        const target = humanWait.value;
        if (!target) {
            // A state transition may precede the question event. Do not guess its identity.
            await syncExecutionSnapshot();
            return false;
        }
        const session = activeSessionId.value;
        const generation = runGeneration;
        const isCurrent = () => !disposed && session === activeSessionId.value && generation === runGeneration;
        const stepId = pausedStepId.value;
        const question = pauseReason.value || undefined;
        const displayMessage = stripPlanDecisionMarker(message);
        isSendingHuman.value = true;
        try {
            if (target.kind === "saved") {
                executionRevision++;
                clearHumanWait();
                humanInput.value = "";
                isRunning.value = false;
                await runAgent(message, attachments, "resume", target.version);
                return true;
            }
            const receipt = await invoke<{ id: string } | null>("send_human_intervention", {
                sessionId: session, runId: target.runId, waitId: target.waitId, message,
            });
            if (!isCurrent() || activeRunId.value !== target.runId) return true;
            humanInterventions.value.push({ message: displayMessage, timestamp: Date.now(), messageId: receipt?.id, stepId, question });
            // The host may advance to another question before this RPC replies.
            if (humanWait.value !== target) return true;
            executionRevision++;
            clearHumanWait();
            humanInput.value = "";
            setRunState("executing", "已收到人工回答，等待 Agent 继续执行。");
            appendLog(`[人工回答] ${displayMessage}`);
            autoScrollToBottom();
            return true;
        } catch (error) {
            if (isCurrent() && humanWait.value === target) {
                appendLog(`[人工回答失败] ${toText(error)}`);
                await syncExecutionSnapshot();
            }
            return false;
        } finally {
            isSendingHuman.value = false;
        }
    }

    function removeQueuedGoal(index: number) {
        if (index >= 0 && index < queuedGoals.value.length) {
            const removed = queuedGoals.value.splice(index, 1)[0];
            if (removed) appendLog(`[已取消排队任务] ${removed.text}`);
        }
    }

    function clearQueuedGoals() {
        queuedGoals.value = [];
    }

    let messageTail = Promise.resolve();
    function sendAgentMessage(text: string, runId = messageRunId.value) {
        const message = text.trim();
        const messageId = newDesktopId();
        const starting = pendingStart.value;
        const sentAt = Date.now();
        // Per-conversation serialization preserves order even when IPC resolves
        // out of order. Never re-target a delayed message to the next run.
        const send = messageTail.then(async () => {
            if (!message || !runId || (starting && (starting.id !== runId || !await starting.ready))
                || disposed || activeRunId.value !== runId || !isRunning.value || stopRequested.value
                || isWaitingForHuman.value) throw new Error("当前任务已变化，补充消息未发送。");
            const receipt = await invoke<{ ok: boolean; id: string }>("submit_agent_message", {
                sessionId: activeSessionId.value, runId, messageId, message,
            });
            if (!receipt?.ok) throw new Error("没有收到补充消息的保存回执。");
            if (!disposed && activeRunId.value === runId && !runTerminal.value) {
                humanInterventions.value.push({ message, messageId: receipt.id, timestamp: sentAt });
                autoScrollToBottom();
            }
        });
        messageTail = send.catch(error => { if (!disposed) appendLog(`[补充消息未发送] ${toText(error)}`); });
        return send;
    }

    async function sendHumanInput(
        overrideText?: string,
        mode: "interrupt" | "queue" = "interrupt",
        attachments?: ParsedAttachment[]
    ) {
        const message = (overrideText ?? humanInput.value).trim();
        if (!message || isSendingHuman.value || stopRequested.value) return false;
        if (isWaitingForHuman.value) {
            return answerHuman(message, attachments);
        }
        isSendingHuman.value = true;
        try {
            if (mode === "queue") {
                // ⏳ 排队模式：加入排队队列，等当前任务正常执行完毕后再执行
                queuedGoals.value.push({
                    id: String(Date.now()),
                    text: message,
                    attachments,
                    createdAt: Date.now(),
                });
                appendLog(`[排队任务] 已排队后续执行：${message}`);
            } else {
                // A late replace request must never target the next run or silently create a new one.
                const starting = pendingStart.value;
                if (starting && (!await starting.ready || activeRunId.value !== starting.id)) return false;
                const session = activeSessionId.value;
                const generation = runGeneration;
                const runId = activeRunId.value;
                if (!runId || pendingReplacementGoal.value || isWaitingForHuman.value || stopRequested.value) {
                    appendLog("[目标变更未提交] 没有可切换的执行，或已有控制请求在处理。");
                    return false;
                }
                pendingReplacementGoal.value = { text: message, attachments, awaitingReceipt: true };
                const pending = pendingReplacementGoal.value;
                try {
                    await invoke("replace_agent_goal", { sessionId: session, runId, goal: message });
                    if (disposed || generation !== runGeneration || session !== activeSessionId.value
                        || pendingReplacementGoal.value !== pending) return false;
                    pending.awaitingReceipt = false;
                    appendLog(`[目标打断替换] 已请求中断当前任务并切换：${message}`);
                    startNextGoal();
                } catch (error) {
                    if (disposed || generation !== runGeneration || session !== activeSessionId.value) return false;
                    if (pendingReplacementGoal.value === pending) pendingReplacementGoal.value = null;
                    appendLog(`[输入发送失败] ${toText(error)}`);
                    await syncExecutionSnapshot();
                    if (completedRunIds.has(runId) && generation === runGeneration) startNextGoal();
                    return false;
                }
            }
            autoScrollToBottom();
            return true;
        } finally {
            isSendingHuman.value = false;
        }
    }

    function selectStep(id: string) {
        selectedStepId.value = id;
    }

    onMounted(async () => {
        if (typeof window !== "undefined") {
            window.addEventListener("agent:child-tasks-synced", handleChildTasksSynced);
        }
        const session = activeSessionId.value;
        if (session.startsWith("draft-")) return;
        initialExecutionSync = (async () => {
            await setupListeners(session);
            if (!disposed && session === activeSessionId.value) await syncExecutionSnapshot();
        })();
        await initialExecutionSync;
        initialExecutionSync = null;
        if (disposed || session !== activeSessionId.value) return;
        await Promise.all([loadConversation(), loadRunTraces()]);
        if (!disposed && session === activeSessionId.value) void refreshResources();
    });

    onUnmounted(() => {
        disposed = true;
        if (pendingStart.value) settleStart(pendingStart.value.id, false);
        listenerGeneration++;
        runGeneration++;
        invalidateConversationLoad();
        if (typeof window !== "undefined") {
            window.removeEventListener("agent:child-tasks-synced", handleChildTasksSynced);
        }
        clearStreamDisplay();
        workerPreviewStreams.clear();
        stopElapsedTimer();
        disposeResources();
        unlisteners.forEach((unlisten) => unlisten());
        unlisteners = [];
    });

    async function submitHumanForm(value: unknown) {
        if (!humanForm.value || !isWaitingForHuman.value) return;
        const response = {
            type: "human_form_response",
            kind: humanForm.value.kind,
            question: humanForm.value.title,
            value,
        };
        humanInput.value = JSON.stringify(response);
        await sendHumanInput();
    }

    return {
        activeSessionId,
        stopReview,
        ensureSession,
        modelRouting,
        sessionModelRouting,
        updateModelRouting,
        logContext,
        latestContext,
        goalInput,
        currentGoal,
        canResumeTask,
        taskWorkflowSnapshot,
        changeSavedReview,
        sessionTitle,
        runState,
        statusDescription,
        isRunning,
        pauseReason,
        humanForm,
        humanInput,
        isSendingHuman,
        stopRequested,
        elapsedSeconds,
        elapsedLabel,
        // 对话流只能接收当前回合步骤；历史回合通过 historyTurns 自行渲染，绝不混入新回合。
        steps,
        allSteps: displayedSteps,
        historyTurns,
        activeRunId,
        messageRunId,
        sendAgentMessage,
        liveStepsRunId,
        legacyConversationMessages,
        selectedStepId,
        selectedTurn,
        selectedStep,
        thought,
        isThinking,
        thinkingCollapsed,
        thinkingDurationMs,
        actionPhaseText,
        reviewProgress,
        activeStepNumber,
        logs,
        humanInterventions,
        timelineInterventions,
        llmParseErrors,
        tokenUsage,
        retryAttempts,
        planMode,
        planGate,
        setPlanMode,
        autoPilot,
        setAutoPilot,
        sessionTelemetry,
        completionMessage,
        completionPending,
        liveShellOutput,
        conversationMessages,
        isConversationLoading,
        hasError,
        stateMeta,
        teamState,
        teamWorkers,
        childTaskSnapshots,
        loadWorkerTrace,
        isWaitingForHuman,
        humanWaitKey,
        canStart,
        completedToolCount,
        failedToolCount,
        finalSummary,
        deliveryFacts: computed(() => committedFacts(finishOutput.value)),
        finalArtifacts,
        resources,
        isResourcesLoading,
        resourceLoadError,
        selectedResource,
        isRecordsLoading,
        recordLoadError,
        recordPage,
        setScrollElement,
        queuedGoals,
        removeQueuedGoal,
        clearQueuedGoals,
        runAgent,
        runReadOnlyRegression,
        requestStop,
        answerHuman,
        endTaskAndStartNew,
        sendHumanInput,
        submitHumanForm,
        clearSession,
        loadConversation,
        loadRunTraces,
        selectStep,
        refreshResources,
        openResourcePreview,
        closeResourcePreview,
        loadPreviousRecordPage,
        loadNextRecordPage,
    };
}
