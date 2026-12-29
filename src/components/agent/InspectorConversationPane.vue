<template>
    <section class="conversation-pane" aria-label="只读查看其他对话">
        <header>
            <div class="actions">
                <button v-if="target" type="button" class="back" @click="$emit('back')">‹ 其他对话</button>
                <strong v-else>其他对话</strong>
                <button type="button" class="refresh" :disabled="loading" @click="load()">刷新</button>
                <button v-if="session" type="button" class="cite" @click="$emit('reference', session)">引用到输入框</button>
            </div>
            <h3 v-if="target" :title="target.session_id">{{ session?.title || target.title || '未命名对话' }}</h3>
            <small v-if="session">{{ session.project_name || '独立对话' }} · 只读 · {{ dateLabel(session.updated_at) }}</small>
            <form role="search" @submit.prevent="load()">
                <input type="search" v-model="search" :placeholder="target ? '在这条对话中查找原话' : '搜索标题、项目或聊天内容'"
                    :aria-label="target ? '搜索对话原话' : '搜索其他对话'" @search="clearSearch" />
                <button type="submit">搜索</button>
            </form>
        </header>

        <div ref="scroll" class="conversation-scroll" :aria-busy="loading">
            <p v-if="error" role="alert" class="error">{{ error }}</p>
            <template v-if="!target">
                <p class="hint">点开只读预览，或直接引用到当前输入框。</p>
                <div v-for="item in sessions" :key="item.session_id" class="session-row">
                    <button type="button" class="session-link" :title="item.title + ' · ' + item.session_id" @click="openResult(item)">
                        <span>{{ item.title || '未命名对话' }}</span>
                        <small>{{ item.project_name || '独立对话' }} · {{ dateLabel(item.updated_at) }}</small>
                    </button>
                    <button type="button" class="cite" :aria-label="'引用 ' + item.title" @click="$emit('reference', item)">引用</button>
                </div>
                <p v-if="!loading && !error && !sessions.length" class="empty">没有找到其他对话</p>
            </template>
            <template v-else-if="session">
                <p v-if="progressWarning" class="error" role="status">{{ progressWarning }}</p>
                <details v-if="progress" class="progress">
                    <summary>
                        <span :class="{ live: progress.active_in_process }">{{ status }}</span>
                        · 已记录 {{ progress.step_count }} 步
                    </summary>
                    <p>{{ progress.goal }}</p>
                    <small v-if="progress.stage">{{ progress.stage }}</small>
                    <div v-for="(step, index) in progress.recent_steps" :key="index" class="step">
                        {{ step.description || step.action || step.tool }} <small>{{ label(step.status) }}</small>
                    </div>
                </details>
                <p v-if="messages.length" class="hint">{{ applied ? '匹配消息' : '最近消息' }} · 从新到旧</p>
                <p v-else-if="!loading && !error" class="empty">{{ applied ? '未找到匹配消息' : '暂无已保存的聊天消息' }}</p>
                <article v-for="message in messages" :key="message.message_id" class="message">
                    <div class="byline">
                        <strong>{{ message.role === 'user' ? '你' : '助手' }}</strong>
                        <time :datetime="message.created_at">{{ dateLabel(message.created_at) }}</time>
                    </div>
                    <div class="message-text">{{ message.expanded ?? message.text }}</div>
                    <button v-if="message.truncated && message.next_offset !== null" type="button" class="read-more"
                        :disabled="message.loading" @click="expand(message)">
                        {{ message.loading ? '读取中…' : message.expanded ? '继续读取原文' : '展开原文' }}
                    </button>
                    <small v-if="message.error" role="alert" class="error">{{ message.error }}</small>
                </article>
            </template>
            <p v-if="loading" class="empty" role="status">读取中…</p>
            <button v-else-if="more" type="button" class="load-more" @click="load(true)">{{ target ? '查看更早消息' : '查看更多对话' }}</button>
        </div>
    </section>
</template>

<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { ConversationReference } from "./conversationReferences";

interface Session extends ConversationReference {
    project_name: string | null;
    updated_at: string;
}
interface Message {
    message_id: string;
    role: "user" | "assistant";
    created_at: string;
    text: string;
    truncated: boolean;
    expanded?: string;
    next_offset?: number | null;
    loading?: boolean;
    error?: string;
}
interface Progress {
    recorded_status: string;
    goal: string;
    stage: string | null;
    active_in_process: boolean;
    waiting_human: boolean;
    step_count: number;
    recent_steps: { description: string; action: string; tool: string; status: string }[];
}
interface Page {
    sessions?: Session[];
    next_offset?: number | null;
    session?: Session;
    progress?: Progress | null;
    progress_warning?: string;
    messages?: Message[];
    next_before_id?: string | null;
}

const props = defineProps<{ currentSessionId: string; target?: ConversationReference; initialQuery?: string }>();
const emit = defineEmits<{ open: [item: ConversationReference, query?: string]; back: []; reference: [item: ConversationReference] }>();
const search = ref("");
const applied = ref("");
const scroll = ref<HTMLElement>();
const loading = ref(false);
const error = ref("");
const sessions = ref<Session[]>([]);
const session = ref<Session>();
const progress = ref<Progress | null>();
const progressWarning = ref("");
const messages = ref<Message[]>([]);
const nextOffset = ref<number | null>();
const nextBefore = ref<string | null>();
const more = computed(() => props.target ? Boolean(nextBefore.value) : nextOffset.value != null);
const labels: Record<string, string> = {
    completed: "已完成", succeeded: "已完成", done: "已完成", failed: "失败",
    stopped: "已停止", cancelled: "已取消", interrupted: "已中断", paused: "已暂停",
    running: "执行中", waiting_human: "等待回答", pending: "待执行",
};
function label(value: string) { return labels[value] || value; }
const status = computed(() => {
    const p = progress.value;
    if (!p) return "";
    if (p.waiting_human) return "等待回答";
    if (!p.active_in_process && ["running", "waiting_human"].includes(p.recorded_status)) {
        return "上次记录为" + label(p.recorded_status);
    }
    return label(p.recorded_status);
});
function dateLabel(value: string) {
    const d = new Date(value);
    return Number.isNaN(d.getTime()) ? value : d.toLocaleString("zh-CN", {
        month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit",
    });
}
function browse<T>(params: object) {
    return invoke<T>("browse_agent_sessions", { currentSessionId: props.currentSessionId, params });
}

let request = 0;
async function load(append = false) {
    const ticket = ++request;
    loading.value = true;
    error.value = "";
    if (!append) {
        applied.value = search.value.trim();
        session.value = undefined;
        progress.value = undefined;
        progressWarning.value = "";
        sessions.value = [];
        messages.value = [];
        nextBefore.value = nextOffset.value = null;
        scroll.value?.scrollTo(0, 0);
    }
    try {
        const page = await browse<Page>({
            query: applied.value,
            ...(props.target ? { session_id: props.target.session_id, before_id: nextBefore.value ?? undefined }
                : { offset: nextOffset.value ?? 0 }),
        });
        if (ticket !== request) return;
        if (props.target) {
            session.value = page.session;
            if (!append) {
                progress.value = page.progress;
                progressWarning.value = page.progress_warning || "";
            }
            messages.value.push(...(page.messages || []));
            nextBefore.value = page.next_before_id;
        } else {
            const seen = new Set(sessions.value.map(item => item.session_id));
            sessions.value.push(...(page.sessions || []).filter(item => !seen.has(item.session_id)));
            nextOffset.value = page.next_offset;
        }
    } catch (e) {
        if (ticket === request) error.value = String(e);
    } finally {
        if (ticket === request) loading.value = false;
    }
}
function clearSearch() {
    if (!search.value && applied.value) void load();
}

function openResult(item: Session) {
    // A match inside the conversation may be thousands of turns back.
    const keyword = applied.value.toLowerCase();
    const metadata = [item.title, item.project_name, item.session_id];
    const byName = metadata.some(field => field?.toLowerCase().includes(keyword));
    emit("open", item, byName ? "" : applied.value);
}

async function expand(message: Message) {
    if (message.loading || !session.value) return;
    message.loading = true;
    message.error = "";
    try {
        const result = await browse<{ text: string; next_offset: number | null }>({
            session_id: session.value.session_id, message_id: message.message_id,
            offset: message.next_offset ?? 0, limit: 6000,
        });
        message.expanded = (message.expanded || "") + result.text;
        message.next_offset = result.next_offset;
    } catch (e) {
        message.error = String(e);
    } finally {
        message.loading = false;
    }
}
watch(() => [props.currentSessionId, props.target?.session_id, props.initialQuery], () => {
    search.value = props.initialQuery || "";
    void load();
}, { immediate: true });
</script>

<style scoped>
.conversation-pane {
    --line: rgba(var(--theme-foreground-rgb), .1);
    --quiet: var(--theme-text-secondary, #9ca3af);
    --accent: var(--v3-accent, #5dbca9);
    display: flex;
    flex: 1 1 0;
    min-height: 0;
    flex-direction: column;
    font-size: var(--agent-secondary, 13px);
    line-height: 1.6;
    overflow-wrap: anywhere;
}
header { padding: 12px 16px; border-bottom: 1px solid var(--line); }
.actions, form, .session-row, .byline { display: flex; align-items: center; gap: 8px; }
.actions { flex-wrap: wrap; }
h3 { font-size: var(--agent-body, 14px); line-height: 1.5; margin: 12px 0 2px; }
form { margin-top: 12px; }
input, button { font: inherit; color: inherit; border-radius: 7px; }
input { min-width: 0; flex: 1; border: 1px solid var(--line); padding: 6px 9px; background: var(--theme-bg-base, transparent); }
button { background: transparent; border: 1px solid var(--line); cursor: pointer; padding: 4px 10px; }
button:hover:not(:disabled) { background: color-mix(in srgb, currentColor 7%, transparent); }
button:disabled { opacity: .6; cursor: default; }
small, time, .hint, .empty { color: var(--quiet); font-size: var(--agent-caption, 12px); }
.refresh { margin-left: auto; }
.back, .read-more { padding-inline: 0; border-color: transparent; }
.cite, .read-more, .live { color: color-mix(in srgb, var(--accent) 65%, var(--theme-text-primary, #ddd)); }
.cite { background: color-mix(in srgb, var(--accent) 9%, transparent); flex: none; }
.conversation-scroll { flex: 1; min-height: 0; overflow-y: auto; padding: 0 16px 16px; scrollbar-width: thin; }
.session-row, article { padding: 13px 0; border-bottom: 1px solid var(--line); }
.session-link { text-align: left; flex: 1; min-width: 0; padding: 4px; border: none; }
.session-link span, .session-link small { display: block; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.session-link small { margin-top: 2px; }
.hint { margin: 12px 0 0; }
.progress { padding: 10px 12px; margin: 14px 0; border-radius: 8px; background: rgba(var(--theme-foreground-rgb), .045); }
.progress summary { cursor: pointer; }
.progress p { margin: 8px 0; }
.step { padding: 4px 0; border-top: 1px solid var(--line); }
.byline { justify-content: space-between; margin-bottom: 6px; }
.message-text { white-space: pre-wrap; line-height: 1.75; }
.empty { padding: 18px 0; text-align: center; }
.error { display: block; color: var(--theme-status-danger, #e97777); }
.load-more { width: 100%; margin-top: 14px; padding: 7px; }
</style>
