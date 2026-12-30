import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch, type Ref } from "vue";
import { useStorage } from "@vueuse/core";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { createSerialRefresher } from "../agent/delegatedTaskState";
import { useModelRoutingPreferences } from "../../composables/useModelRoutingPreferences";
import { newDesktopId } from "../../utils/desktopId";
import { stage, type DraftFile, type FileSummary } from "./uploads";

export type WorkLink = { work_id: string; run_id: string; input_id?: string; finding_kind?: string };
interface WorkDetail extends WorkLink {
    findings: { kind: string; text: string; created_at: string }[];
    result?: string;
    reason?: string;
    truncated: boolean;
    step_count: number;
}
export interface DotDraft {
    files?: DraftFile[];
    quote?: string;
    based_on?: WorkLink;
    compare?: WorkLink[];
    workModel?: string;
    workTier?: string;
}
export interface InputReceipt {
    input_id: string;
    state: "queued" | "delivered" | "context" | "ended" | "unavailable";
}
export type DotAction = { kind: "chat" } | { kind: "subtask" } | { kind: "work"; project_id?: string }
    | ({ kind: "supplement" } & WorkLink);
export interface DotQuestion {
    session_id: string;
    run_id: string;
    wait_id: string;
    question: string;
    can_reply: boolean;
    child: boolean;
}
export interface DotWork extends WorkLink {
    title: string;
    session_id: string;
    project_id?: string;
    dot_activity?: "search" | "task";
    work_model?: { source: "dot" | "manual"; name: string; platform: string; effort: string };
    status: "queued" | "running" | "waiting_human" | "succeeded" | "failed" | "cancelled";
    questions?: DotQuestion[];
    recent_inputs?: InputReceipt[];
}
export interface DotMessage {
    id: string;
    content: string;
    report_preview?: string;
    role: "user" | "assistant";
    created_at: string;
    links: WorkLink[];
    attachments?: FileSummary[];
    supplement?: InputReceipt;
    supplement_to?: WorkLink;
    quote?: string;
    based_on?: WorkLink;
    compare?: WorkLink[];
    chat_only?: boolean;
    interrupted?: boolean;
    failed?: string;
}
interface Snapshot {
    messages: DotMessage[];
    works: DotWork[];
    next_before_id?: string;
    busy: boolean;
    subtasks_supported?: boolean;
    work_models_supported?: boolean;
    tray?: { subtasks: boolean; ids: string[]; more: boolean; detail?: WorkDetail };
}

export const workLabels: Record<DotWork["status"], string> = {
    queued: "排队中", running: "进行中", waiting_human: "等你回答",
    succeeded: "已完成", failed: "未完成", cancelled: "已停止",
};
export const ongoing = (work: DotWork) => ["queued", "running", "waiting_human"].includes(work.status);
export const workName = (work: DotWork) => work.title.replace(/^Work · /, "");

function submission(text: string, action: DotAction, model: string, effort: string, delegate: boolean, draft: DotDraft, auto: boolean) {
    // Freeze the routing snapshot for retries. A temporary model changes
    // only this launch's planner and executor. Vision and reviews keep their settings.
    const preferences = useModelRoutingPreferences().value;
    const routing = JSON.parse(JSON.stringify(preferences)) as typeof preferences;
    let workMode = auto && action.kind === "chat" && !draft.compare?.length ? "auto" : "agent";
    if (draft.workModel && action.kind !== "supplement" && !draft.compare?.length) {
        workMode = "manual";
        routing.pro = routing.flash = draft.workModel;
        routing.pro_reasoning_effort = routing.flash_reasoning_effort = draft.workTier || "auto";
        // Explicit role bindings outrank the ordinary planning/execution slots.
        routing.role_models = { ...routing.role_models, planner: draft.workModel, executor: draft.workModel };
    }
    const saved = localStorage.getItem("free_api_plan_mode");
    const planMode = saved === "cross_review" || saved === "plan_approval" || saved === "auto"
        ? saved : localStorage.getItem("free_api_auto_pilot") === "false" ? "plan_approval" : "auto";
    const retries = Number(localStorage.getItem("agent_llm_retries"));
    return {
        id: newDesktopId(), text, action: { ...action }, model, effort, delegate, plan_mode: planMode,
        draft, workMode,
        retries: Number.isInteger(retries) && retries >= 0 && retries <= 100 ? Math.min(100, retries + 1) : 4,
        routing: { ...routing, pro: routing.pro ?? "", flash: routing.flash ?? "", vision: routing.vision ?? "" },
    };
}

export function useDotThread(active: Ref<boolean>, following: Ref<boolean>, chosen: Ref<DotWork[]>) {
    const delegate = useStorage("free-api.dot.delegate", true);
    const autoPaused = useStorage("free-api.dot.work-models-paused", false);
    const supportsWorkModels = ref(false);
    const messages = shallowRef<DotMessage[]>([]);
    const works = shallowRef<DotWork[]>([]);
    const byId = computed(() => new Map(works.value.map(w => [w.work_id, w])));
    const supportsSubtasks = ref(false);
    const tray = shallowRef<{ subtasks: boolean; limit: number; expanded?: WorkLink }>();
    const trayPage = shallowRef<Snapshot["tray"]>();
    const expandedWork = computed(() => {
        const selected = tray.value?.expanded;
        const work = selected && byId.value.get(selected.work_id);
        return work && work.run_id === selected?.run_id && !!work.dot_activity === tray.value?.subtasks ? work : undefined;
    });
    const workDetail = computed(() => {
        const detail = trayPage.value?.detail;
        const work = expandedWork.value;
        return detail && work && detail.work_id === work.work_id && detail.run_id === work.run_id ? detail : undefined;
    });
    const trayRows = computed(() => {
        const group = tray.value;
        if (!group) return [];
        const page = trayPage.value;
        const rows = works.value.filter(w => !!w.dot_activity === group.subtasks);
        if (page?.subtasks !== group.subtasks) return rows;
        // Keep all live jobs visible, then follow the session order of this page.
        return rows.filter(ongoing).concat(page.ids.flatMap(id => {
            const work = byId.value.get(id);
            return work && !!work.dot_activity === group.subtasks && !ongoing(work) ? [work] : [];
        }));
    });
    const before = ref<string>();
    const busy = ref(false);
    const ready = ref(false);
    const error = ref("");
    const paging = ref(false);
    const sending = new Map<string, ReturnType<typeof submission>>();
    let disposed = false;
    let loadOlder = false;
    let newestSavedId: string | undefined;
    let delivery = Promise.resolve();
    const releases: UnlistenFn[] = [];

    // A refresh reconciles server ids with optimistic ones. Keep older pages
    // and newer unsaved bubbles, including a draft sent during this request.
    const refresh = createSerialRefresher(async () => {
        const cursor = loadOlder ? before.value : undefined;
        loadOlder = false;
        try {
            // A selected older job can be outside both the chat and the next tray page.
            const linkedWorkIds = [...new Set([
                ...chosen.value.map(w => w.work_id),
                ...messages.value.flatMap(m => [...m.links, ...(m.compare || []), m.based_on, m.supplement_to]
                    .flatMap(link => link ? [link.work_id] : [])),
            ])];
            const data = await invoke<Snapshot>("dot_snapshot", { beforeId: cursor, linkedWorkIds, tray: tray.value });
            if (disposed) return;
            const incoming = new Set(data.messages.map(m => m.id));
            for (const id of incoming) sending.delete(id);
            const kept = messages.value.filter(row => !incoming.has(row.id));
            if (cursor) {
                messages.value = [...data.messages, ...kept];
                before.value = data.next_before_id;
            } else {
                // More than a page may arrive while the thread is hidden. A gap
                // must have a real pagination cursor, never splice across it.
                const continuous = newestSavedId && incoming.has(newestSavedId);
                const newest = data.messages.at(-1)?.id;
                let earlier = continuous ? kept.filter(m => !sending.has(m.id)) : [];
                // A permanent chat can be open for days. While following new
                // messages, release a whole page at a time. Never prune while
                // someone is reading history, paging or retrying an unsaved row.
                if (!continuous || (following.value && !paging.value && newest !== newestSavedId
                    && data.next_before_id && earlier.length >= data.messages.length)) {
                    earlier = [];
                    before.value = data.next_before_id;
                }
                messages.value = [...earlier, ...data.messages, ...kept.filter(m => sending.has(m.id))];
                newestSavedId = newest;
            }
            works.value = data.works;
            supportsSubtasks.value = data.subtasks_supported === true;
            supportsWorkModels.value = data.work_models_supported === true;
            trayPage.value = data.tray;
            busy.value = data.busy;
            ready.value = true;
            error.value = "";
        } catch (e) {
            if (!disposed) error.value = String(e);
        }
    }).request;

    function showTray(subtasks: boolean, more = false) {
        tray.value = { subtasks, limit: more && tray.value ? tray.value.limit + 30 : 30,
            expanded: more ? tray.value?.expanded : undefined };
        void refresh();
    }

    function toggleWork(work: DotWork) {
        if (!tray.value) return;
        const expanded = expandedWork.value === work ? undefined : { work_id: work.work_id, run_id: work.run_id };
        tray.value = { ...tray.value, expanded };
        if (expanded) void refresh();
    }

    async function older() {
        if (paging.value || !before.value) return;
        paging.value = loadOlder = true;
        await refresh();
        paging.value = false;
    }

    function deliver(id: string) {
        const input = sending.get(id);
        if (!input) return;
        // Only serialize admission. Model generation and Work run outside IPC.
        delivery = delivery.then(async () => {
            try {
                // Keep the strict message envelope readable by a running
                // desktop build while the development UI is hot-reloaded.
                const { delegate: enabled, draft, workMode, ...message } = input;
                const { files, quote, based_on, compare } = draft;
                const attachments = files?.length ? await stage(files) : undefined;
                const request = attachments || quote || based_on || compare?.length
                    ? { ...message, options: { attachments, quote, based_on, compare } } : message;
                await invoke("dot_send", { input: request, delegate: enabled, workMode });
                void refresh();
            } catch (e) {
                if (!sending.has(id)) return;
                messages.value = messages.value.map(row =>
                    row.id === id ? { ...row, failed: String(e) } : row);
            }
        });
    }
    function send(text: string, action: DotAction, model: string, effort: string, draft: DotDraft = {}) {
        // A hot-reloaded UI can still be connected to a pre-subtask desktop.
        if (action.kind === "subtask" && !supportsSubtasks.value) action = { kind: "work" };
        const input = submission(text, action, model, effort, delegate.value, draft, supportsWorkModels.value && !autoPaused.value);
        const id = "dot-user-" + input.id;
        sending.set(id, input);
        messages.value = [...messages.value, {
            id, role: "user", content: text, created_at: new Date().toISOString(), links: [],
            attachments: draft.files?.map(({name, size_bytes}) => ({name, size_bytes})),
            supplement_to: action.kind === "supplement" ? action : undefined,
            quote: draft.quote, based_on: draft.based_on, compare: draft.compare,
        }];
        deliver(id);
        return id;
    }
    function retry(id: string) {
        messages.value = messages.value.map(row => row.id === id ? { ...row, failed: undefined } : row);
        deliver(id);
    }

    function onFocus() {
        if (active.value && !document.hidden) void refresh();
    }
    onMounted(async () => {
        window.addEventListener("focus", onFocus);
        document.addEventListener("visibilitychange", onFocus);
        try {
            const stop = await listen<{session_id: string; kind: string}>("channel-session-event", ({ payload }) => {
                if (!active.value || disposed || payload.kind === "progress" || payload.kind === "state") return;
                if (payload.session_id === "dot-home" || works.value.some(w => w.session_id === payload.session_id
                    || w.questions?.some(q => q.session_id === payload.session_id))) {
                    void refresh();
                }
            });
            if (disposed) stop();
            else releases.push(stop);
        } finally {
            if (!disposed) void refresh();
        }
    });
    watch(active, visible => { if (visible) void refresh(); });
    onBeforeUnmount(() => {
        disposed = true;
        releases.forEach(stop => stop());
        window.removeEventListener("focus", onFocus);
        document.removeEventListener("visibilitychange", onFocus);
    });
    return { messages, works, byId, ready, busy, error, before, paging, delegate, refresh, older, send, retry,
        tray, trayPage, trayRows, showTray, expandedWork, workDetail, toggleWork,
        supportsSubtasks, supportsWorkModels, autoPaused };
}
