<template>
    <section class="worker-stream" :aria-label="worker.name">
        <AgentChatStream
            :worker-position="position" :worker-start="worker.startedAt || Date.parse(task?.started_at || '')"
            :worker-end="Date.parse(task?.finished_at || '')" :session-id="sessionId" :live-run-id="worker.id"
            :active-run-id="running ? worker.id : null" :current-goal="trace?.goal || task?.task || worker.name"
            :steps="steps" :selected-step-id="null" :selected-subpart="null" :selected-narrative="null"
            :legacy-messages="[]" :history-turns="[]" :human-interventions="[]" :final-artifacts="[]"
            :is-running="running" :is-thinking="running && !!worker.thought && !worker.waitingForHuman"
            :thought="running ? worker.thought || '' : ''" :state-description="worker.currentStep || ''"
            :has-error="worker.status === 'failed'" :completion-message="answer" :final-summary="answer"
            @select-step="inspectStep($event)" @select-step-thought="inspectStep($event, 'thought')"
            @open-team-deck="id => id && inspectStep(id)" :team-state="childTeam"
            @open-diff="$emit('open-diff', $event)" @open-preview="$emit('open-preview', $event)"
            @inspect-worker="(id, child) => $emit('inspect-worker', id, child)"
        >
            <template #worker-output>
                <p v-if="loadFailed" class="trace-note">完整记录暂不可用，当前显示已收到的内容。</p>
                <p v-if="count > steps.length" class="trace-note">共 {{ count }} 步，当前有 {{ steps.length }} 步记录可查看</p>
                <p v-if="worker.waitingForHuman || worker.externalWaitReason" class="trace-note">{{ worker.externalWaitReason || '等待回答' }}</p>
                <RichContentRenderer v-if="running && worker.output" :content="worker.output" streaming markdown-preview />
                <details v-if="worker.findings?.length || worker.scorecard" class="trace-note">
                    <summary>审查记录</summary>
                    <p v-for="(finding, i) in worker.findings" :key="i">{{ formatFinding(finding) }}</p>
                    <pre v-if="worker.scorecard">{{ worker.scorecard }}</pre>
                </details>
            </template>
        </AgentChatStream>
    </section>
</template>

<script setup lang="ts">
import { computed, ref, shallowRef, watch } from "vue";
import AgentChatStream from "./AgentChatStream.vue";
import RichContentRenderer from "../charts/RichContentRenderer.vue";
import { formatFinding } from "./workerUtils";
import type { AgentStepItem, AgentWorkerItem, WorkerTraceLoader, FileDiffPayload } from "./types";
import type { ChildTaskSnapshot } from "./delegatedTaskState";

type WorkerTraceSnapshot = Awaited<ReturnType<WorkerTraceLoader>>;
const props = defineProps<{
    worker: AgentWorkerItem;
    children: AgentWorkerItem[];
    task?: ChildTaskSnapshot;
    sessionId?: string;
    count: number;
    loadTrace?: WorkerTraceLoader;
    position: { top?: number; plans: Record<string, boolean>; trace?: WorkerTraceSnapshot; traceSettled?: boolean };
}>();
const emit = defineEmits<{
    "inspect-step": [step: AgentStepItem, part: "tool" | "thought", worker: AgentWorkerItem, runId: string, steps: AgentStepItem[]];
    "open-diff": [payload: FileDiffPayload];
    "open-preview": [code: import("../../types/artifact").PreviewContent];
    "inspect-worker": [id: string, worker: AgentWorkerItem];
}>();
const running = computed(() => props.worker.status === "running");
const trace = shallowRef<WorkerTraceSnapshot>(props.position.trace);
const loadFailed = ref(false);
watch([() => props.task?.child_run_id, running], async ([id], _, onCleanup) => {
    if (!id || !props.loadTrace) return;
    if (!running.value && props.position.traceSettled && props.position.trace) {
        trace.value = props.position.trace;
        loadFailed.value = false;
        return;
    }
    let stale = false;
    onCleanup(() => { stale = true; });
    loadFailed.value = false;
    try {
        const data = await props.loadTrace(id);
        if (!stale) {
            if (data) {
                trace.value = data;
                props.position.trace = data;
                if (!running.value) props.position.traceSettled = true;
                loadFailed.value = false;
            } else {
                loadFailed.value = !running.value;
            }
        }
    } catch {
        if (!stale) loadFailed.value = !running.value;
    }
}, { immediate: true });
const answer = computed(() => {
    if (running.value || props.worker.status === "pending") return "";
    return trace.value?.summary || props.worker.summary || props.task?.summary || props.worker.output || props.worker.currentStep || "";
});
const liveSteps = computed<AgentStepItem[]>(() => (props.worker.steps ?? []).map(st => ({
    id: props.worker.id + "/" + st.stepNumber,
    stepId: st.stepNumber - 1, outputId: st.outputId,
    description: st.description || st.title, planId: props.worker.id, planTitle: "执行过程",
    tool: st.tool || st.action || st.title, action: st.action || st.tool || st.title,
    source: "内部", status: st.status, params: st.params, result: st.result ?? st.output,
    view: st.view, metrics: st.metrics, durationMs: st.durationMs, thought: st.thought,
    timestamp: st.timestamp ?? 0,
})));
const steps = computed(() => {
    const saved = trace.value?.steps;
    if (!saved?.length) return liveSteps.value;
    if (!running.value && saved.length >= liveSteps.value.length) return saved;
    // Live worker numbers are one-based presentation indices, not persistent output IDs.
    if (liveSteps.value.length >= saved.length && liveSteps.value[0]?.stepId === 0 && liveSteps.value[0].timestamp) return liveSteps.value;
    return [...saved, ...liveSteps.value.filter(step => step.stepId >= saved.length)];
});
const childTeam = computed(() => ({
    masterRunId: props.worker.id, masterStatus: props.worker.status, workers: props.children,
    activeWorkerCount: props.children.filter(w => w.status === "running").length,
    completedWorkerCount: props.children.filter(w => w.status === "succeeded").length,
}));
function inspectStep(id: string, part: "tool" | "thought" = "tool") {
    const step = steps.value.find(s => s.id === id);
    if (step) emit("inspect-step", step, part, props.worker, props.worker.id, steps.value);
}
</script>

<style scoped>
.worker-stream { flex: 1; min-height: 0; display: flex; flex-direction: column; --agent-gutter: 16px; }
.worker-stream :deep(.msg-fork-btn) { display: none; }
.worker-stream :deep(.process-tree) { overscroll-behavior: contain; }
.trace-note { font-size: 13px; color: var(--theme-text-secondary); }
.worker-stream pre { white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
