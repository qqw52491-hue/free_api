import { computed, ref, watch, type ComputedRef, type Ref } from "vue";
import { historicalWorkerSnapshot, type ChildTaskSnapshot } from "./delegatedTaskState";
import { formatStepOperation } from "./diffUtils";
import { formatWorkerName, workerStatusText } from "./workerUtils";
import type { ConversationReference } from "./conversationReferences";
import type { AgentStepItem, AgentToolStatus, AgentWorkerItem, FileDiffPayload, WorkerTraceLoader } from "./types";

export type WorkerTraceSnapshot = Awaited<ReturnType<WorkerTraceLoader>>;
export type WorkerView = {
    top?: number;
    plans: Record<string, boolean>;
    trace?: WorkerTraceSnapshot;
    traceSettled?: boolean;
};
export type WorkerTab = {
    kind: "worker";
    key: string;
    id: string;
    source?: AgentWorkerItem;
    view: WorkerView;
    preview?: boolean;
    touchedAt: number;
};
export type StepTab = {
    kind: "step";
    key: string;
    step: AgentStepItem;
    part: "thought" | "tool";
    owner?: AgentWorkerItem;
    run?: string | null;
    members: AgentWorkerItem[];
    top: number;
    preview?: boolean;
    touchedAt: number;
};
type PreviewContent = import("../../types/artifact").PreviewContent;
export type PanelTabKind = "context" | "resources" | "team" | "preview" | "diff" | "conversations";
export type PanelTab = {
    kind: PanelTabKind;
    key: string;
    label: string;
    conversation?: ConversationReference;
    conversationQuery?: string;
    diff?: FileDiffPayload;
    owner?: string;
    preview?: PreviewContent;
    top?: number;
    isPreviewSlot?: boolean;
    touchedAt: number;
};
export type InspectorTab = WorkerTab | StepTab | PanelTab;
export type InspectorActiveTab = "detail" | PanelTabKind;

export interface OpenTabOptions {
    preview?: boolean;
}

export const MAX_OPEN_TABS = 16;
export const MAX_CACHED_WORKER_TRACES = 6;
export const DIFF_SCROLL_SELECTOR = ".diff-all-files-scroll, .diff-viewport.unified-view, .split-column";

const TAB_NAMES: Record<PanelTabKind, string> = {
    context: "上下文",
    resources: "资源",
    conversations: "其他对话",
    team: "协作总览",
    preview: "成果预览",
    diff: "代码变更",
};

type ElRef = { readonly value: HTMLElement | undefined };

export interface UseInspectorTabsOptions {
    sessionId: () => string | undefined;
    mainRunId: () => string | null | undefined;
    collapsed: () => boolean | undefined;
    steps: () => AgentStepItem[];
    selectedStepProp: () => AgentStepItem | null;
    selectedSubpartProp: () => "thought" | "tool" | null;
    teamStep: () => AgentStepItem | null | undefined;
    childTasks: () => ChildTaskSnapshot[] | undefined;
    activePreviewContent: () => PreviewContent;
    displayedWorkersList: ComputedRef<AgentWorkerItem[]>;
    effectiveDiffPayload: () => FileDiffPayload | null;
    customDiffPayload: Ref<FileDiffPayload | null>;
    allFilesFromSteps: ComputedRef<FileDiffPayload[]>;
    extractSubagents: (step: AgentStepItem | null, steps: AgentStepItem[], workers: AgentWorkerItem[]) => AgentWorkerItem[];
    emitSelectStep: (stepId: string) => void;
    panes: {
        stepPane: ElRef;
        previewPane: ElRef;
        teamPane: ElRef;
        contextPane: ElRef;
        resourcesPane: ElRef;
        diffPane: ElRef;
        tabStrip: ElRef;
    };
}

function isPreviewTab(tab: InspectorTab): boolean {
    if (tab.kind === "step" || tab.kind === "worker") return Boolean(tab.preview);
    return Boolean(tab.isPreviewSlot);
}

function setPreviewTab(tab: InspectorTab, value: boolean) {
    if (tab.kind === "step" || tab.kind === "worker") tab.preview = value;
    else tab.isPreviewSlot = value;
}

function isVisibleContainer(el?: HTMLElement): el is HTMLElement {
    return Boolean(el && el.clientHeight > 0 && el.clientWidth > 0);
}

export function useInspectorTabs(opts: UseInspectorTabsOptions) {
    const selectedAgentId = ref("master");
    const activeTab = ref<InspectorActiveTab>("detail");
    const opened = ref<InspectorTab[]>([]);
    const activeKey = ref("");
    let previewSerial = 0;
    let touchTick = 0;
    const nextTouch = () => ++touchTick;

    const currentTab = computed(() => opened.value.find(t => t.key === activeKey.value));
    const activeStep = computed(() => (currentTab.value?.kind === "step" ? currentTab.value : undefined));

    function resolveStepTab(tab: StepTab): AgentStepItem {
        if (!tab.owner) {
            if (tab.run && tab.run === opts.mainRunId()) {
                return opts.steps().find(step => step.id === tab.step.id) ?? tab.step;
            }
            return tab.step;
        }
        const ownerId = tab.owner.id;
        const workerTab = opened.value.find((item): item is WorkerTab => item.kind === "worker" && item.id === ownerId);
        const savedStep = workerTab?.view.trace?.steps.find(step => step.id === tab.step.id || step.stepId === tab.step.stepId);
        const liveWorker = opts.displayedWorkersList.value.find(w => w.id === ownerId);
        const liveWorkerStep = liveWorker?.steps?.find(st => st.stepNumber - 1 === tab.step.stepId);
        if (savedStep && (!liveWorker || liveWorker.status !== "running")) return savedStep;
        if (liveWorkerStep) {
            const base = savedStep ?? tab.step;
            return {
                ...base,
                outputId: liveWorkerStep.outputId ?? base.outputId,
                description: liveWorkerStep.description || liveWorkerStep.title || base.description,
                tool: liveWorkerStep.tool || liveWorkerStep.action || liveWorkerStep.title || base.tool,
                action: liveWorkerStep.action || liveWorkerStep.tool || liveWorkerStep.title || base.action,
                status: liveWorkerStep.status,
                params: liveWorkerStep.params ?? base.params,
                result: liveWorkerStep.result ?? liveWorkerStep.output ?? base.result,
                view: liveWorkerStep.view ?? base.view,
                metrics: liveWorkerStep.metrics ?? base.metrics,
                durationMs: liveWorkerStep.durationMs ?? base.durationMs,
                thought: liveWorkerStep.thought ?? base.thought,
                timestamp: liveWorkerStep.timestamp ?? base.timestamp,
            };
        }
        return savedStep ?? tab.step;
    }

    const selectedStep = computed(() => {
        const tab = activeStep.value;
        if (!tab) return opts.selectedStepProp();
        return resolveStepTab(tab);
    });
    const selectedSubpart = computed(() => activeStep.value?.part ?? opts.selectedSubpartProp());

    const currentStepSubagents = computed(() => {
        const tab = activeStep.value;
        const workers = opts.displayedWorkersList.value;
        if (!tab) return opts.extractSubagents(selectedStep.value, opts.steps(), workers);
        if (!tab.owner && tab.run && tab.run === opts.mainRunId()) {
            return opts.extractSubagents(selectedStep.value, opts.steps(), workers);
        }
        const live = new Map(workers.map(w => [w.id, w]));
        return tab.members.map(member => live.get(member.id) ?? member);
    });

    function activeScrollTarget(tab?: InspectorTab): HTMLElement | undefined {
        if (!tab || tab.kind === "worker") return undefined;
        if (tab.kind === "step") return opts.panes.stepPane.value;
        if (tab.kind === "preview") return opts.panes.previewPane.value;
        if (tab.kind === "team") return opts.panes.teamPane.value;
        if (tab.kind === "context") return opts.panes.contextPane.value;
        if (tab.kind === "resources") return opts.panes.resourcesPane.value;
        if (tab.kind === "diff") {
            return opts.panes.diffPane.value?.querySelector<HTMLElement>(DIFF_SCROLL_SELECTOR) ?? undefined;
        }
        return undefined;
    }

    function saveCurrentScroll() {
        const tab = currentTab.value;
        if (!tab || tab.kind === "worker") return;
        const el = activeScrollTarget(tab);
        if (isVisibleContainer(el)) tab.top = el.scrollTop;
    }

    function recordActiveScroll(event: Event) {
        const tab = currentTab.value;
        if (!tab || tab.kind === "worker") return;
        const target = event.target as HTMLElement | null;
        if (!target || !isVisibleContainer(target)) return;
        if (tab.kind === "diff") {
            if (!target.matches(DIFF_SCROLL_SELECTOR)) return;
        } else if (target !== activeScrollTarget(tab)) {
            return;
        }
        tab.top = target.scrollTop;
    }

    function pruneCachesAndOverflow() {
        // Evict oldest inactive settled worker traces beyond MAX_CACHED_WORKER_TRACES.
        const cachedWorkers = opened.value
            .filter((t): t is WorkerTab => t.kind === "worker" && Boolean(t.view.trace) && t.key !== activeKey.value)
            .sort((a, b) => a.touchedAt - b.touchedAt);
        while (cachedWorkers.length > MAX_CACHED_WORKER_TRACES) {
            const victim = cachedWorkers.shift();
            if (!victim) break;
            victim.view.trace = undefined;
            victim.view.traceSettled = false;
        }
        // Keep total tab strip bounded: evict oldest inactive preview tab first, then oldest inactive tab.
        while (opened.value.length > MAX_OPEN_TABS) {
            const candidates = opened.value
                .filter(t => t.key !== activeKey.value)
                .sort((a, b) => {
                    const pDiff = Number(isPreviewTab(b)) - Number(isPreviewTab(a));
                    return pDiff !== 0 ? pDiff : a.touchedAt - b.touchedAt;
                });
            const victim = candidates[0];
            if (!victim) break;
            const idx = opened.value.indexOf(victim);
            if (idx >= 0) opened.value.splice(idx, 1);
        }
    }

    function activate(key: string) {
        saveCurrentScroll();
        const next = opened.value.find(tab => tab.key === key);
        if (next) next.touchedAt = nextTouch();
        activeKey.value = next?.key ?? "";
        selectedAgentId.value = next?.kind === "worker" ? next.id : "master";
        activeTab.value = !next || next.kind === "step" ? "detail" : next.kind === "worker" ? "team" : next.kind;
        opts.customDiffPayload.value = next?.kind === "diff" ? next.diff ?? null : null;
        pruneCachesAndOverflow();
    }

    function showTab(tab: InspectorTab, options?: OpenTabOptions) {
        const wantsPreview = Boolean(options?.preview);
        const existing = opened.value.find(t => t.key === tab.key);
        if (existing) {
            if (existing.kind === "step" && tab.kind === "step") {
                existing.step = tab.step;
                existing.members = tab.members;
            } else if (existing.kind === "worker" && tab.kind === "worker") {
                if (tab.source) existing.source = tab.source;
            } else if (existing.kind !== "step" && existing.kind !== "worker" && tab.kind !== "step" && tab.kind !== "worker") {
                const { touchedAt: _t, isPreviewSlot: _p, ...rest } = tab;
                Object.assign(existing, rest);
            } else {
                Object.assign(existing, tab);
            }
            // Re-opening never demotes a pinned tab; an explicit non-preview open pins a preview tab.
            if (!wantsPreview) setPreviewTab(existing, false);
            existing.touchedAt = nextTouch();
            activate(existing.key);
            return;
        }

        setPreviewTab(tab, wantsPreview);
        tab.touchedAt = nextTouch();
        if (wantsPreview) {
            const slotIndex = opened.value.findIndex(t => isPreviewTab(t));
            if (slotIndex >= 0) {
                opened.value.splice(slotIndex, 1, tab);
                activate(tab.key);
                return;
            }
        }
        opened.value.push(tab);
        activate(tab.key);
    }

    function pinTab(key: string) {
        const tab = opened.value.find(t => t.key === key);
        if (!tab) return;
        setPreviewTab(tab, false);
    }

    function togglePinTab(key: string) {
        const tab = opened.value.find(t => t.key === key);
        if (!tab) return;
        setPreviewTab(tab, !isPreviewTab(tab));
    }

    function reorderTab(fromKey: string, toKey: string) {
        if (!fromKey || !toKey || fromKey === toKey) return;
        const fromIndex = opened.value.findIndex(t => t.key === fromKey);
        const toIndex = opened.value.findIndex(t => t.key === toKey);
        if (fromIndex < 0 || toIndex < 0) return;
        const [moved] = opened.value.splice(fromIndex, 1);
        opened.value.splice(toIndex, 0, moved);
    }

    function closeTab(key: string) {
        const index = opened.value.findIndex(t => t.key === key);
        if (index < 0) return;
        opened.value.splice(index, 1);
        if (activeKey.value === key) activate((opened.value[index] ?? opened.value[index - 1])?.key ?? "");
    }

    function closeOtherTabs(keepKey = activeKey.value) {
        if (!keepKey) {
            closeAllTabs();
            return;
        }
        const keep = opened.value.find(t => t.key === keepKey);
        if (!keep) return;
        opened.value = [keep];
        activate(keep.key);
    }

    function closeAllTabs() {
        opened.value = [];
        activate("");
    }

    function switchTab(tab: "detail" | PanelTabKind) {
        if (tab === "detail") return activate("");
        if (tab === "diff") {
            const currentDiff = opts.effectiveDiffPayload();
            if (currentDiff) return openDiff(currentDiff);
        }
        if (tab === "preview") {
            const preview = opts.activePreviewContent();
            const existing = opened.value.find(t => {
                if (t.kind !== "preview") return false;
                const previous = t.preview;
                if (typeof previous !== "object" || typeof preview !== "object") return previous === preview;
                return previous.artifactId === preview.artifactId && previous.localPath === preview.localPath
                    && previous.format === preview.format && previous.text === preview.text;
            });
            if (existing) return activate(existing.key);
            const serial = ++previewSerial;
            return showTab({
                kind: tab,
                key: "preview-" + serial,
                label: TAB_NAMES.preview + " " + serial,
                preview,
                touchedAt: nextTouch(),
            });
        }
        showTab({ kind: tab, key: tab, label: TAB_NAMES[tab], touchedAt: nextTouch() });
    }

    function openConversation(item?: ConversationReference, query?: string) {
        if (!item) return switchTab("conversations");
        showTab({
            kind: "conversations", key: "conversation-" + item.session_id,
            label: item.title || "未命名对话", conversation: item, conversationQuery: query, touchedAt: nextTouch(),
        });
    }

    function openStep(
        step: AgentStepItem,
        part: StepTab["part"],
        owner?: AgentWorkerItem,
        run?: string | null,
        steps: AgentStepItem[] = [],
        options?: OpenTabOptions,
    ) {
        const key = JSON.stringify(["step", owner?.id, run, step.id, part]);
        const members = opts.extractSubagents(step, steps, opts.displayedWorkersList.value);
        showTab({ kind: "step", step, part, owner, run, key, members, top: 0, touchedAt: nextTouch() }, options);
    }

    function openDiff(payload: FileDiffPayload, owner?: string, run?: string | null, options?: OpenTabOptions) {
        const key = JSON.stringify(["diff", owner, run ?? owner ?? opts.mainRunId(), payload.stepId, payload.filePath, payload.viewAll]);
        const label = payload.viewAll ? "全部变更" : "变更 · " + (payload.fileName || payload.filePath?.split(/[\\/]/).pop() || "代码");
        const diff = owner && !payload.allFiles ? { ...payload, allFiles: [payload] } : payload;
        showTab({ kind: "diff", key, label, diff, owner, touchedAt: nextTouch() }, options);
    }

    function openWorkerDiff(payload: FileDiffPayload) {
        openDiff(payload, activeWorkerTab.value?.id);
    }

    function handleDiffFileSelect(file: FileDiffPayload) {
        opts.customDiffPayload.value = {
            ...file,
            allFiles: opts.customDiffPayload.value?.allFiles || opts.allFilesFromSteps.value,
            viewAll: false,
        };
        if (currentTab.value?.kind === "diff") {
            currentTab.value.diff = opts.customDiffPayload.value;
            currentTab.value.label = "变更 · " + (file.fileName || file.filePath?.split(/[\\/]/).pop() || "代码");
            currentTab.value.top = 0;
            const el = activeScrollTarget(currentTab.value);
            if (el) el.scrollTop = 0;
        }
        if (file.stepId && !(currentTab.value?.kind === "diff" && currentTab.value.owner)) {
            opts.selectedStepProp()?.id !== file.stepId && opts.emitSelectStep(file.stepId);
        }
    }

    function handleCloseDiff() {
        closeTab(activeKey.value);
    }

    function selectWorker(workerId: string, source?: AgentWorkerItem, options?: OpenTabOptions) {
        if (!workerId || workerId === "master") return switchTab("team");
        const worker = source
            ?? opts.displayedWorkersList.value.find(w => w.id === workerId)
            ?? (opts.teamStep() ? opts.extractSubagents(opts.teamStep()!, opts.steps(), opts.displayedWorkersList.value).find(w => w.id === workerId) : undefined);
        showTab(
            { kind: "worker", key: JSON.stringify(["worker", workerId]), id: workerId, source: worker, view: { plans: {} }, touchedAt: nextTouch() },
            options,
        );
    }

    const workerTabs = computed(() => {
        if (!opened.value.length) return [];
        const live = new Map(opts.displayedWorkersList.value.map(w => [w.id, w]));
        const tasks = new Map(opts.childTasks()?.map(t => [t.child_run_id, t]));
        return opened.value.filter((tab): tab is WorkerTab => tab.kind === "worker").map(tab => {
            const task = tasks.get(tab.id);
            const source: AgentWorkerItem = live.get(tab.id) ?? tab.source ?? {
                id: tab.id,
                name: task?.task || task?.role_label || "子任务",
                role: "worker",
                roleLabel: task?.role_label || "子任务",
                status: "pending",
                progress: 0,
                startedAt: 0,
            };
            const worker = task && !live.has(tab.id) ? historicalWorkerSnapshot(source, task) : source;
            const count = Math.max(task?.total_steps ?? 0, worker.steps?.length ?? 0, task?.recent_steps?.length ?? 0);
            const status = task?.execution_status === "cancelled" ? "已停止"
                : worker.waitingForHuman || task?.human_request ? "等待回答"
                : worker.externalWaitReason ? "等待中"
                : worker.extra?.hostTaskState || workerStatusText(worker.status);
            return { ...tab, worker, task, count, status };
        });
    });

    const activeWorkerTab = computed(() => workerTabs.value.find(t => t.key === activeKey.value));
    const childWorkers = computed(() => {
        const id = activeWorkerTab.value?.id;
        return id ? opts.displayedWorkersList.value.filter(w => w.parentWorkerId === id && w.id !== id) : [];
    });

    const tabs = computed(() => {
        const members = new Map(workerTabs.value.map(t => [t.key, t]));
        return opened.value.map(t => {
            const member = members.get(t.key);
            const preview = isPreviewTab(t);
            if (member) {
                return { key: t.key, label: formatWorkerName(member.worker.name), title: member.worker.name, member, preview };
            }
            if (t.kind === "step") {
                const liveStep = resolveStepTab(t);
                const name = t.owner ? formatWorkerName(t.owner.name) : "主";
                const action = t.part === "thought" ? "思考" : formatStepOperation(liveStep).badgeLabel || liveStep.tool;
                const label = name + " · " + (liveStep.stepId + 1) + " " + action;
                return { key: t.key, label, title: label + " · " + liveStep.description, member, preview };
            }
            const label = t.kind === "worker" ? t.id : t.label;
            return { key: t.key, label, title: label, member, preview };
        });
    });

    const focusedWorker = computed(() => {
        const tab = activeWorkerTab.value;
        if (!tab) return;
        const { worker, task } = tab;
        const recorded = worker.steps ?? [];
        const last = recorded[recorded.length - 1]?.stepNumber ?? 0;
        const recent = task?.recent_steps?.filter(st => st.seq > last);
        if (!recent?.length) return worker;
        return {
            ...worker,
            steps: [...recorded, ...recent.map(st => ({
                stepNumber: st.seq,
                title: st.description || st.tool,
                tool: st.tool,
                description: st.target || undefined,
                status: (["succeeded", "running", "failed", "challenged"].includes(st.status || "") ? st.status : "pending") as AgentToolStatus,
            }))],
        };
    });

    watch(opts.steps, steps => {
        const runId = opts.mainRunId();
        if (!runId || !opened.value.length) return;
        for (const tab of opened.value) {
            if (tab.kind !== "step" || tab.owner || tab.run !== runId) continue;
            const latest = steps.find(step => step.id === tab.step.id);
            if (latest) {
                tab.step = latest;
                tab.members = opts.extractSubagents(latest, steps, opts.displayedWorkersList.value);
            }
        }
    });

    watch([activeKey, opts.collapsed], () => {
        if (opts.collapsed()) return;
        const tab = currentTab.value;
        if (tab && tab.kind !== "worker") {
            const el = activeScrollTarget(tab);
            if (el) el.scrollTop = tab.top ?? 0;
        }
        opts.panes.tabStrip.value?.querySelector(".worker-tab.active")?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }, { flush: "post" });

    watch(opts.sessionId, (next, prev) => {
        // Promoting a draft conversation to a persisted session keeps the user's open tabs intact.
        if (prev?.startsWith("draft-") && next && !next.startsWith("draft-")) return;
        opened.value = [];
        previewSerial = 0;
        activate("");
    });

    return {
        selectedAgentId,
        activeTab,
        opened,
        activeKey,
        currentTab,
        activeStep,
        selectedStep,
        selectedSubpart,
        currentStepSubagents,
        workerTabs,
        activeWorkerTab,
        childWorkers,
        tabs,
        focusedWorker,
        resolveStepTab,
        activeScrollTarget,
        saveCurrentScroll,
        recordActiveScroll,
        activate,
        showTab,
        pinTab,
        togglePinTab,
        reorderTab,
        switchTab,
        openConversation,
        openStep,
        openDiff,
        openWorkerDiff,
        handleDiffFileSelect,
        handleCloseDiff,
        selectWorker,
        closeTab,
        closeOtherTabs,
        closeAllTabs,
    };
}
