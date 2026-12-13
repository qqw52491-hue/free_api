<template>
    <div class="context-pane-inner">
        <div class="context-heading">
            <div>
                <h3>运行时上下文</h3>
                <p>大模型在每一轮规划时接收的完整上下文与三明治状态卡。</p>
            </div>
            <span v-if="logContext" class="log-disk-badge" title="调试模式开启时，日志将自动同步写入本地 agent_logs/ 目录">📁 已同步落盘</span>
        </div>

        <div v-if="llmParseErrors && llmParseErrors.length" class="context-card parse-error-card">
            <div class="card-header">
                <span class="tag-badge danger">💥 模型输出格式异常与原始返回 ({{ llmParseErrors.length }})</span>
            </div>
            <div class="parse-error-list">
                <div v-for="(err, idx) in llmParseErrors" :key="idx" class="parse-error-item">
                    <div class="parse-error-meta">
                        <strong>步骤 #{{ err.stepId + 1 }} · 尝试第 {{ err.tryIndex }} 次</strong>
                        <button type="button" class="btn-copy small" @click="$emit('copy', err.rawResponse, `原始返回#${idx + 1}`)">
                            {{ copiedKey === `原始返回#${idx + 1}` ? '已复制 ✓' : '复制原始返回' }}
                        </button>
                    </div>
                    <div class="parse-error-reason">
                        <b>❌ 解析报错:</b> <span>{{ err.error }}</span>
                    </div>
                    <div v-if="err.thinkingText" class="parse-error-thinking">
                        <b>🧠 当时思考:</b>
                        <pre class="pre-block">{{ err.thinkingText }}</pre>
                    </div>
                    <div class="parse-error-raw">
                        <b>📄 模型原始输出 (Raw Output):</b>
                        <pre class="pre-block">{{ err.rawResponse }}</pre>
                    </div>
                </div>
            </div>
        </div>

        <div class="context-card budget-status-card">
            <div class="budget-header">
                <div class="budget-title">
                    <span class="budget-icon">📊</span>
                    <strong>Token 预算与归档监控</strong>
                </div>
                <span class="budget-tag" :class="compactionCardsCount > 0 ? 'compacted' : 'safe'">
                    {{ compactionCardsCount > 0 ? `📦 已归档 (${compactionCardsCount} 张归档卡)` : `🟢 容量健康 (${tokenUsagePercent}%)` }}
                </span>
            </div>
            <div class="budget-progress-bar">
                <div
                    class="progress-fill"
                    :style="{ width: `${tokenUsagePercent}%` }"
                    :class="{ 'near-limit': tokenUsagePercent > 75, compacted: compactionCardsCount > 0 }"
                ></div>
            </div>
            <div class="budget-meta-row">
                <span>当前历史: <b>~{{ estimatedHistoryTokens.toLocaleString() }}</b> Tokens</span>
                <span>80% 触发线: <b>{{ highWatermarkTokens.toLocaleString() }}</b> Tokens</span>
                <span>窗口总量: <b>{{ Math.round(contextWindowTokens / 1000) }}k</b></span>
            </div>
            <div v-if="compactionCardsCount > 0" class="compaction-notice">
                ℹ️ 当前会话已触发自适应归档压缩，早期历史已提炼为归档摘要卡，释放了大量上下文空间。
            </div>
        </div>

        <div class="context-card goal-card">
            <div class="card-header">
                <span class="tag-badge">🎯 当前目标</span>
                <button v-if="effectiveGoal" type="button" class="btn-copy" @click="$emit('copy', effectiveGoal, '目标')">
                    {{ copiedKey === '目标' ? '已复制 ✓' : '复制' }}
                </button>
            </div>
            <p class="card-text">{{ effectiveGoal || '暂无任务目标' }}</p>
        </div>

        <div v-if="failedAttempts.length" class="context-card failure-card">
            <div class="card-header">
                <span class="tag-badge danger">⚠️ 避坑教训库 ({{ failedAttempts.length }})</span>
            </div>
            <div class="failure-list">
                <div v-for="(attempt, idx) in failedAttempts" :key="idx" class="failure-item">
                    <strong>步骤 #{{ attempt.step_id }}: {{ attempt.tool }}/{{ attempt.action }}</strong>
                    <p>{{ attempt.error_summary }}</p>
                </div>
            </div>
        </div>

        <div v-if="memoriesList.length" class="context-card memory-card">
            <div class="card-header">
                <span class="tag-badge memory">📌 核心事实便签 ({{ memoriesList.length }})</span>
            </div>
            <div class="memory-grid">
                <div v-for="item in memoriesList" :key="item.key" class="memory-item">
                    <span class="mem-key">{{ item.key }}</span>
                    <p class="mem-val">{{ item.value }}</p>
                </div>
            </div>
        </div>

        <div class="context-turns-section">
            <div class="section-title-row">
                <h4>提示词消息流水 ({{ contextTurnsList.length }} 条)</h4>
                <button v-if="contextTurnsList.length" type="button" class="btn-copy" @click="copyAllMessages">
                    {{ copiedKey === '全部消息' ? '已复制 ✓' : '复制全部上下文' }}
                </button>
            </div>

            <div v-if="contextTurnsList.length" class="context-filter-pills">
                <button
                    type="button"
                    class="filter-pill"
                    :class="{ active: messageFilter === 'dialog' }"
                    @click="messageFilter = 'dialog'"
                >
                    💬 对话与执行观测 ({{ dialogTurnsCount }})
                </button>
                <button
                    type="button"
                    class="filter-pill"
                    :class="{ active: messageFilter === 'all' }"
                    @click="messageFilter = 'all'"
                >
                    全部流水 ({{ contextTurnsList.length }})
                </button>
                <button
                    v-if="systemTurnsCount"
                    type="button"
                    class="filter-pill"
                    :class="{ active: messageFilter === 'system' }"
                    @click="messageFilter = 'system'"
                >
                    ⚙️ 系统提示词 ({{ systemTurnsCount }})
                </button>
            </div>

            <div v-if="!filteredTurnsList.length" class="empty-context-tip">
                当前筛选下无消息内容。
            </div>

            <article
                v-for="msg in filteredTurnsList"
                :key="msg.originalIndex"
                class="turn-message-card"
                :class="[isArchiveMessage(msg.content) ? 'role-archive' : `role-${msg.role}`, { collapsed: collapsedMessages[`msg-${msg.originalIndex}`] }]"
            >
                <header class="turn-header" @click="toggleMessageCollapse(`msg-${msg.originalIndex}`)">
                    <div class="role-badge" :class="isArchiveMessage(msg.content) ? 'badge-archive' : `badge-${msg.role}`">
                        <span class="collapse-arrow">{{ collapsedMessages[`msg-${msg.originalIndex}`] ? '▶' : '▼' }}</span>
                        <span v-if="isArchiveMessage(msg.content)">📦 历史归档卡片</span>
                        <span v-else>{{ msg.role.toUpperCase() }}</span>
                        <small>#{{ msg.originalIndex + 1 }} · {{ messageCharCount(msg.content) }} 字</small>
                    </div>
                    <div class="turn-header-actions" @click.stop>
                        <button
                            type="button"
                            class="btn-copy small"
                            @click="$emit('copy', formatMessageContent(msg.content), `消息#${msg.originalIndex + 1}`)"
                        >
                            {{ copiedKey === `消息#${msg.originalIndex + 1}` ? '已复制 ✓' : '复制' }}
                        </button>
                    </div>
                </header>

                <div
                    v-if="collapsedMessages[`msg-${msg.originalIndex}`]"
                    class="turn-body-snippet"
                    @click="toggleMessageCollapse(`msg-${msg.originalIndex}`)"
                >
                    {{ formatMessageContent(msg.content).slice(0, 140) }}… <span class="snippet-expand">（点击展开）</span>
                </div>

                <pre v-else class="turn-body">{{ formatMessageContent(msg.content) }}</pre>
            </article>
        </div>
    </div>
</template>

<script setup lang="ts">
import { computed, ref } from "vue";
import type { LlmParseErrorItem } from "./types";

const props = withDefaults(
    defineProps<{
        latestContext?: Record<string, unknown> | null;
        currentGoal?: string;
        logContext?: boolean;
        llmParseErrors?: LlmParseErrorItem[];
        copiedKey?: string | null;
    }>(),
    {
        latestContext: null,
        currentGoal: "",
        logContext: false,
        llmParseErrors: () => [],
        copiedKey: null,
    },
);

const emit = defineEmits<{
    copy: [text: string, label: string];
}>();

const effectiveGoal = computed(() => {
    if (props.currentGoal) return props.currentGoal;
    if (props.latestContext) {
        const ctx = props.latestContext;
        return String(ctx.user_goal || (ctx.context as Record<string, unknown>)?.user_goal || "");
    }
    return "";
});

const failedAttempts = computed(() => {
    if (!props.latestContext) return [];
    const ctx = props.latestContext;
    const list = ctx.failed_attempts || (ctx.context as Record<string, unknown>)?.failed_attempts;
    return Array.isArray(list) ? list : [];
});

const memoriesList = computed(() => {
    if (!props.latestContext) return [];
    const ctx = props.latestContext;
    const mems = ctx.memories || (ctx.context as Record<string, unknown>)?.memories;
    if (mems && typeof mems === "object" && !Array.isArray(mems)) {
        return Object.entries(mems).map(([key, value]) => ({ key, value: String(value) }));
    }
    return [];
});

interface TurnMessage {
    role: string;
    content: unknown;
}

const contextTurnsList = computed<TurnMessage[]>(() => {
    if (!props.latestContext) return [];
    const ctx = props.latestContext;
    const list = ctx.turns_history || (ctx.context as Record<string, unknown>)?.turns_history;
    const res: TurnMessage[] = [];
    const systemPrompt = ctx.system_prompt || (ctx.context as Record<string, unknown>)?.system_prompt;
    if (systemPrompt && typeof systemPrompt === "string" && systemPrompt.trim()) {
        res.push({ role: "system", content: systemPrompt.trim() });
    }
    if (Array.isArray(list)) {
        for (const item of list) {
            if (item && typeof item === "object") {
                const role = String((item as Record<string, unknown>).role || "user");
                const content = (item as Record<string, unknown>).content;
                res.push({ role, content });
            }
        }
    }
    return res;
});

function formatMessageContent(content: unknown): string {
    if (typeof content === "string") return content;
    try {
        return JSON.stringify(content, null, 2);
    } catch {
        return String(content);
    }
}

function messageCharCount(content: unknown): number {
    if (typeof content === "string") return content.length;
    return JSON.stringify(content).length;
}

const contextWindowTokens = computed(() => {
    const ctx = props.latestContext;
    if (!ctx) return 128000;
    const rawVal = ctx.context_window_tokens || (ctx.context as Record<string, unknown>)?.context_window_tokens;
    const num = Number(rawVal);
    return num > 0 ? num : 128000;
});

const estimatedHistoryTokens = computed(() => {
    let total = 0;
    for (const msg of contextTurnsList.value) {
        total += Math.ceil(formatMessageContent(msg.content).length * 0.65);
    }
    return total;
});

const highWatermarkTokens = computed(() => {
    const w = contextWindowTokens.value;
    const reserved = 4096 + 3000 + 1000 + Math.ceil(w * 0.15);
    const maxAllowed = Math.max(2048, w - reserved);
    return Math.floor(maxAllowed * 0.8);
});

const tokenUsagePercent = computed(() => {
    if (!highWatermarkTokens.value) return 0;
    return Math.min(100, Math.round((estimatedHistoryTokens.value / highWatermarkTokens.value) * 100));
});

function isArchiveMessage(content: unknown): boolean {
    const text = typeof content === "string" ? content : JSON.stringify(content);
    return text.includes("【历史早期执行归档卡片");
}

const compactionCardsCount = computed(() => contextTurnsList.value.filter(m => isArchiveMessage(m.content)).length);
const messageFilter = ref<"all" | "dialog" | "system">("dialog");
const collapsedMessages = ref<Record<string, boolean>>({ "msg-0": true });

function toggleMessageCollapse(key: string) {
    collapsedMessages.value[key] = !collapsedMessages.value[key];
}

const filteredTurnsList = computed(() => {
    const list = contextTurnsList.value.map((msg, idx) => ({ ...msg, originalIndex: idx }));
    if (messageFilter.value === "dialog") return list.filter(m => m.role !== "system");
    if (messageFilter.value === "system") return list.filter(m => m.role === "system");
    return list;
});

const dialogTurnsCount = computed(() => contextTurnsList.value.filter(m => m.role !== "system").length);
const systemTurnsCount = computed(() => contextTurnsList.value.filter(m => m.role === "system").length);

function copyAllMessages() {
    const full = contextTurnsList.value.map(m => `=== [${m.role.toUpperCase()}] ===\n${formatMessageContent(m.content)}`).join("\n\n");
    emit("copy", full, "全部消息");
}
</script>

<style scoped>
.context-pane-inner { display: flex; flex-direction: column; gap: 12px; }
.context-heading { display: flex; align-items: flex-start; justify-content: space-between; gap: 8px; }
.context-heading h3 { margin: 0; color: var(--theme-text-primary, #f4f4f5); font-size: var(--agent-body, 14px); font-weight: 650; }
.context-heading p { margin: 3px 0 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); }
.log-disk-badge { font-size: var(--agent-caption, 12px); padding: 2px 7px; border-radius: 999px; color: var(--theme-status-success, #4ade80); background: rgba(74, 222, 128, 0.12); border: 1px solid rgba(74, 222, 128, 0.25); white-space: nowrap; }
.context-card { padding: 10px 12px; border: 1px solid rgba(var(--theme-foreground-rgb), 0.08); border-radius: 8px; background: var(--theme-bg-panel, #1f1f23); }
.budget-status-card { border-color: rgba(56, 189, 248, 0.2); background: linear-gradient(180deg, rgba(56, 189, 248, 0.04) 0%, var(--theme-bg-panel, rgba(31, 31, 35, 1)) 100%); }
.budget-header { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
.budget-title { display: flex; align-items: center; gap: 6px; font-size: var(--agent-secondary, 13px); color: var(--theme-text-primary, #f4f4f5); }
.budget-icon { font-size: var(--agent-body, 14px); }
.budget-tag { padding: 2px 7px; border-radius: 10px; font-size: var(--agent-caption, 12px); font-weight: 650; }
.budget-tag.safe { color: var(--theme-status-success, #4ade80); background: rgba(74, 222, 128, 0.12); border: 1px solid rgba(74, 222, 128, 0.25); }
.budget-tag.compacted { color: var(--theme-status-warning, #fbbf24); background: rgba(251, 191, 36, 0.12); border: 1px solid rgba(251, 191, 36, 0.25); }
.budget-progress-bar { height: 4px; width: 100%; border-radius: 2px; background: rgba(var(--theme-foreground-rgb), 0.08); overflow: hidden; margin-bottom: 8px; }
.progress-fill { height: 100%; border-radius: 2px; background: linear-gradient(90deg, #38bdf8, #818cf8); transition: width 0.3s ease; }
.progress-fill.near-limit { background: linear-gradient(90deg, #fbbf24, #ff4757); }
.progress-fill.compacted { background: linear-gradient(90deg, #a78bfa, #fbbf24); }
.budget-meta-row { display: flex; align-items: center; justify-content: space-between; font-size: var(--agent-caption, 12px); color: var(--theme-text-secondary, #a1a1aa); }
.budget-meta-row b { color: var(--theme-text-primary, #d4d4d8); }
.compaction-notice { margin-top: 8px; padding: 5px 8px; border-radius: 5px; background: rgba(251, 191, 36, 0.08); border: 1px solid rgba(251, 191, 36, 0.18); color: var(--theme-status-warning, #fbbf24); font-size: var(--agent-caption, 12px); line-height: 1.45; }
.context-card .card-header { display: flex; align-items: center; justify-content: space-between; margin-bottom: 6px; }
.tag-badge { font-size: var(--agent-caption, 12px); font-weight: 650; color: var(--theme-status-info, #38bdf8); }
.tag-badge.danger { color: var(--theme-status-danger, #ff4757); }
.tag-badge.memory { color: var(--theme-status-warning, #fbbf24); }
.card-text { margin: 0; color: var(--theme-text-primary, #d4d4d8); font-size: var(--agent-secondary, 13px); line-height: 1.6; white-space: pre-wrap; overflow-wrap: anywhere; }
.failure-list { display: grid; gap: 6px; }
.failure-item { padding: 6px 8px; border-radius: 6px; background: rgba(255, 71, 87, 0.06); border: 1px solid rgba(255, 71, 87, 0.15); }
.failure-item strong { color: var(--theme-status-danger, #ff6b81); font-size: var(--agent-secondary, 13px); display: block; }
.failure-item p { margin: 3px 0 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); line-height: 1.45; }
.memory-grid { display: grid; gap: 6px; }
.memory-item { padding: 6px 8px; border-radius: 6px; background: rgba(251, 191, 36, 0.05); border: 1px solid rgba(251, 191, 36, 0.15); }
.mem-key { color: var(--theme-status-warning, #fbbf24); font-size: var(--agent-caption, 12px); font-weight: 600; display: block; }
.mem-val { margin: 2px 0 0; color: var(--theme-text-primary, #d4d4d8); font-size: var(--agent-secondary, 13px); line-height: 1.45; white-space: pre-wrap; overflow-wrap: anywhere; }
.context-turns-section { display: grid; gap: 8px; margin-top: 6px; }
.section-title-row { display: flex; align-items: center; justify-content: space-between; margin-bottom: 6px; }
.section-title-row h4 { margin: 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-secondary, 13px); font-weight: 600; letter-spacing: .04em; }
.btn-copy { display: inline-flex; align-items: center; gap: 4px; padding: 3px 8px; border: 1px solid rgba(var(--theme-foreground-rgb), 0.12); border-radius: 4px; background: rgba(var(--theme-foreground-rgb), 0.05); color: var(--theme-text-primary, #d4d4d8); font-size: var(--agent-caption, 12px); font-weight: 550; cursor: pointer; transition: all 0.15s ease; }
.btn-copy:hover { border-color: rgba(var(--theme-foreground-rgb), 0.25); background: rgba(var(--theme-foreground-rgb), 0.12); color: var(--theme-text-primary, #ffffff); }
.btn-copy.small { padding: 2px 6px; font-size: var(--agent-caption, 12px); }
.empty-context-tip { padding: 16px 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-secondary, 13px); text-align: center; line-height: 1.6; }
.turn-message-card { border: 1px solid rgba(var(--theme-foreground-rgb), 0.08); border-radius: 7px; background: var(--theme-bg-base, #141416); overflow: hidden; }
.turn-message-card.role-system { border-color: rgba(167, 139, 250, 0.25); background: rgba(167, 139, 250, 0.03); }
.turn-message-card.role-user { border-color: rgba(56, 189, 248, 0.2); background: rgba(56, 189, 248, 0.02); }
.turn-message-card.role-assistant { border-color: rgba(74, 222, 128, 0.2); background: rgba(74, 222, 128, 0.02); }
.turn-message-card.role-archive { border-color: rgba(251, 191, 36, 0.35); background: linear-gradient(180deg, rgba(251, 191, 36, 0.06) 0%, var(--theme-bg-base, rgba(20, 20, 22, 1)) 100%); box-shadow: inset 0 0 12px rgba(251, 191, 36, 0.04); }
.context-filter-pills { display: flex; flex-wrap: wrap; gap: 6px; margin: 4px 0 8px; }
.filter-pill { padding: 3px 9px; border: 1px solid rgba(var(--theme-foreground-rgb), 0.1); border-radius: 12px; background: rgba(var(--theme-foreground-rgb), 0.03); color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); font-weight: 500; cursor: pointer; transition: all 0.15s ease; }
.filter-pill:hover { color: var(--theme-text-primary, #f4f4f5); background: rgba(var(--theme-foreground-rgb), 0.08); }
.filter-pill.active { border-color: rgba(56, 189, 248, 0.4); background: rgba(56, 189, 248, 0.12); color: var(--theme-status-info, #38bdf8); font-weight: 650; }
.turn-header { display: flex; align-items: center; justify-content: space-between; padding: 6px 10px; border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.05); background: rgba(var(--theme-foreground-rgb), 0.02); cursor: pointer; user-select: none; transition: background 0.15s ease; }
.turn-header:hover { background: rgba(var(--theme-foreground-rgb), 0.04); }
.collapse-arrow { font-size: var(--agent-caption, 12px); color: var(--theme-text-secondary, #a1a1aa); width: 10px; display: inline-block; }
.turn-body-snippet { padding: 7px 10px; color: var(--theme-text-secondary, #a1a1aa); font: var(--agent-code, 13px)/1.65 ui-monospace, SFMono-Regular, Menlo, monospace; cursor: pointer; background: var(--theme-inset-bg, rgba(0, 0, 0, 0.2)); transition: background 0.15s ease; }
.turn-body-snippet:hover { background: rgba(var(--theme-foreground-rgb), 0.03); color: var(--theme-text-secondary, #a1a1aa); }
.snippet-expand { color: var(--theme-status-info, #38bdf8); font-size: var(--agent-caption, 12px); }
.role-badge { display: flex; align-items: center; gap: 6px; font-size: var(--agent-secondary, 13px); font-weight: 600; }
.badge-system span { color: var(--theme-status-accent, #a78bfa); }
.badge-user span { color: var(--theme-status-info, #38bdf8); }
.badge-assistant span { color: var(--theme-status-success, #4ade80); }
.badge-archive span { color: var(--theme-status-warning, #fbbf24); font-weight: 800; }
.role-badge small { color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); font-weight: normal; }
.turn-body { margin: 0; padding: 10px; max-height: 280px; overflow-y: auto; color: var(--theme-text-primary, #d4d4d8); font: var(--agent-code, 13px)/1.65 ui-monospace, SFMono-Regular, Menlo, monospace; white-space: pre-wrap; overflow-wrap: anywhere; }
.parse-error-card { border-color: rgba(239, 68, 68, 0.35); background: rgba(239, 68, 68, 0.05); }
.parse-error-list { display: flex; flex-direction: column; gap: 12px; margin-top: 8px; }
.parse-error-item { padding: 10px; border-radius: 8px; border: 1px solid rgba(239, 68, 68, 0.2); background: var(--theme-inset-bg, rgba(0, 0, 0, 0.35)); display: flex; flex-direction: column; gap: 8px; }
.parse-error-meta { display: flex; align-items: center; justify-content: space-between; font-size: var(--agent-secondary, 13px); color: var(--theme-status-danger, #fca5a5); }
.parse-error-reason { font-size: var(--agent-secondary, 13px); color: var(--theme-status-danger, #ef4444); line-height: 1.5; }
.parse-error-reason b { color: var(--theme-status-danger, #f87171); }
.parse-error-thinking b, .parse-error-raw b { display: block; font-size: var(--agent-caption, 12px); color: var(--theme-text-secondary, #a1a1aa); margin-bottom: 4px; }
.parse-error-item .pre-block { max-height: 220px; overflow-y: auto; background: var(--theme-bg-deep, #09090b); border-color: rgba(239, 68, 68, 0.2); margin: 0; padding: 8px; border-radius: 6px; font: var(--agent-code, 13px)/1.55 ui-monospace, SFMono-Regular, Menlo, monospace; white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
