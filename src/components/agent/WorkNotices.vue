<template>
    <section v-if="notice" class="work-notice" aria-label="后台任务通知" :data-status="notice.status">
        <button class="work-open" type="button" :title="notice.title" @click="open(notice)">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M8 7V5a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2M3 12c5 3 13 3 18 0M12 13v3"/>
                <rect x="3" y="7" width="18" height="14" rx="3"/>
            </svg>
            <span class="work-title">{{ notice.title }}</span>
            <span class="work-state" role="status">{{ labels[notice.status] }}</span>
            <span class="work-action">{{ notice.status === 'waiting_human' ? '去回答' : '查看' }} ›</span>
        </button>
        <button v-if="items.length > 1" type="button" class="work-next" title="下一条后台通知" @click="next">
            {{ index + 1 }} / {{ items.length }} ›
        </button>
        <button type="button" class="work-dismiss" aria-label="收起本条通知" title="收起本条通知" @click="dismiss(notice)">
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" aria-hidden="true">
                <path d="m4 4 8 8m0-8-8 8"/>
            </svg>
        </button>
    </section>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { createSerialRefresher } from "./delegatedTaskState";
import type { TreeSessionItem } from "../ProjectSidebarTree.vue";

const labels = { waiting_human: "等你回答", succeeded: "已完成", failed: "执行失败", cancelled: "已停止" };
interface Notice {
    work_id: string;
    event_id: string;
    session_id: string;
    dot_activity?: "search" | "task";
    project_id?: string | null;
    title: string;
    status: keyof typeof labels;
}

const emit = defineEmits<{ open: [session: TreeSessionItem] }>();
const items = ref<Notice[]>([]);
const selected = ref("");
const index = computed(() => Math.max(0, items.value.findIndex(n => n.event_id === selected.value)));
const notice = computed(() => items.value[index.value]);
const refresh = createSerialRefresher(async () => {
    try {
        const rows = await invoke<Notice[]>("agent_work_notices");
        if (!Array.isArray(rows)) return;
        items.value = rows;
        if (!rows.some(n => n.event_id === selected.value)) selected.value = "";
    } catch (error) {
        console.warn("读取后台任务通知失败", error);
    }
}).request;

function next() {
    selected.value = items.value[(index.value + 1) % items.value.length].event_id;
}

async function dismiss(item: Notice) {
    try {
        await invoke("dismiss_agent_work_notice", { workId: item.work_id, eventId: item.event_id });
    } catch (error) {
        console.warn("收起后台任务通知失败", error);
    }
    await refresh();
}

function open(item: Notice) {
    // Only navigate. The existing conversation fetches the live question and
    // scopes the user's answer to its own run and wait identity.
    emit("open", { id: item.session_id, title: item.title, projectId: item.project_id ?? undefined,
        isDraft: false, dotSubtask: !!item.dot_activity });
    void dismiss(item);
}

onMounted(refresh);
defineExpose({ refresh });
</script>

<style scoped>
.work-notice {
    --signal: var(--v3-accent, var(--theme-text-primary));
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    flex: none;
    min-width: 0;
    padding: 4px 12px;
    background: color-mix(in srgb, var(--signal) 7%, var(--theme-bg-base));
    border-bottom: 1px solid color-mix(in srgb, var(--signal) 16%, transparent);
    font-size: 12px;
    color: var(--theme-text-primary);
}
.work-notice[data-status="waiting_human"] { --signal: #cc8d27; }
.work-notice[data-status="failed"] { --signal: #d96363; }
.work-notice button {
    background: transparent;
    border: 0;
    border-radius: 6px;
    padding: 5px 7px;
    font: inherit;
    color: inherit;
    display: inline-flex;
    gap: 9px;
    align-items: center;
    cursor: pointer;
    white-space: nowrap;
}
.work-notice button:hover { background: color-mix(in srgb, currentColor 7%, transparent); }
.work-open { min-width: 0; }
.work-open svg { flex: none; color: var(--signal); }
.work-title { max-width: 46ch; overflow: hidden; text-overflow: ellipsis; }
.work-notice .work-dismiss, .work-notice .work-next, .work-state { color: var(--theme-text-secondary); }
.work-action { font-weight: 600; }
</style>
