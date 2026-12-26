<script setup lang="ts">
import { computed, ref } from "vue";
import type { AgentStepItem, DeliveryFacts } from "./types";

const props = defineProps<{ steps: AgentStepItem[]; facts?: DeliveryFacts; failed: boolean }>();
defineEmits<{ (e: "select-step", id: string): void }>();
const open = ref(false);
const verification = computed(() => {
    const labels: Record<string, string> = {
        verified: "已登记验证依据", waived: "已豁免", not_required: "无需追加", pending: "待验证", failed: "验证失败",
    };
    return labels[props.facts?.verification.status || ""] || "无记录";
});
const review = computed(() => {
    const r = props.facts?.review;
    if (!r) return "无记录";
    if (r.status === "passed") {
        if (r.model_id === "triage:mechanical_only") return "仅机械校验";
        if (r.model_id === "none") return "免审";
        return "通过";
    }
    const labels: Record<string, string> = {
        taken_over_by_user: "人工接管", delivered_with_warnings: "带警告交付",
        not_required: "未要求", pending: "待审", failed: "未通过",
    };
    return labels[r.status] || "无记录";
});

// 只统计主任务的结构化回执，不从命令文本、回答或文件名推断测试通过。
const records = computed(() => {
    const paths = new Set<string>();
    let failed = 0;
    const rows = [];
    for (const step of props.steps) {
        const v = step.view;
        const error = step.status === "failed";
        const challenged = step.status === "challenged";
        if (error) failed++;
        let label = step.description || step.tool;
        let outcome = error ? "失败" : challenged ? "曾被打回" : "";
        if (v?.kind === "terminal") {
            if (typeof v.command === "string" && v.command) label = v.command;
            if (v.spawn_error) outcome = "启动失败";
            else if (Number.isInteger(v.exit_code)) {
                const search = v.outcome === "no_matches" && v.exit_code === 1 ? "检索未命中" : "";
                outcome = [outcome, search, "退出码 " + v.exit_code].filter(Boolean).join(" · ");
            }
        } else if ((v?.kind === "diff" || v?.kind === "write") && typeof v.path === "string" && v.path) {
            label = v.path;
            if (step.status === "succeeded") {
                paths.add(v.path);
                outcome = v.kind === "diff" ? "修改" : "写入";
            }
        }
        if (outcome) rows.push({ id: step.id, number: step.stepId + 1, label, outcome, error: error || challenged });
    }
    return { rows, files: paths.size, failed };
});
const attention = computed(() => Boolean(props.facts?.notices.length)
    || props.facts?.review.status === "delivered_with_warnings" || props.facts?.verification.status === "waived");
</script>

<template>
    <details class="delivery" @toggle="open = ($event.target as HTMLDetailsElement).open">
        <summary>
            <strong>{{ failed ? '执行记录' : facts?.handoff ? '交接记录' : '交付记录' }}</strong>
            <span v-if="records.files">写入 {{ records.files }} 个路径</span>
            <span v-if="records.failed" class="warning">{{ records.failed }} 步曾失败</span>
            <template v-if="facts">
                <span>验证 · {{ verification }}</span>
                <span v-if="facts.host">宿主执行 {{ facts.host.checks.length }} 项</span>
                <span>终审 · {{ review }}</span>
                <span v-if="attention" class="warning">有披露</span>
            </template>
            <span v-else>未附收据详情</span>
            <span class="arrow" aria-hidden="true">›</span>
        </summary>
        <div v-if="open" class="body">
            <template v-if="facts">
                <div v-for="(note, i) in facts.notices" :key="i" class="warning">{{ note }}</div>
                <strong>验证依据 · {{ verification }}</strong>
                <div v-if="facts.verification.reason">{{ facts.verification.reason }}</div>
                <div v-if="facts.verification.evidence">{{ facts.verification.evidence }}</div>
                <template v-if="facts.host">
                    <div>宿主执行于 {{ facts.host.at }} · 步骤 #{{ facts.host.step + 1 }}</div>
                    <div v-for="(check, i) in facts.host.checks" :key="i">{{ check.id }} · 退出码 {{ check.exit }}</div>
                </template>
                <div v-else>收据未附宿主验证命令结果。</div>
                <strong>终审 · {{ review }}</strong>
                <div v-if="facts.review.model_id && !['none','triage:mechanical_only'].includes(facts.review.model_id)">{{ facts.review.model_id }}</div>
                <div v-if="facts.review.summary">{{ facts.review.summary }}</div>
                <div v-if="facts.review.blocking_count" class="warning">审查记录有 {{ facts.review.blocking_count }} 项阻塞意见</div>
                <small>收据 {{ facts.receipt }}</small>
            </template>
            <div v-else>这轮未附可展示的收据详情，无法确认验证与终审结论。</div>
            <template v-if="records.rows.length">
                <strong>主任务步骤 · 点击查看详情</strong>
                <div class="rows">
                    <button v-for="row in records.rows" :key="row.id" type="button" :title="row.label" @click="$emit('select-step', row.id)">
                        <span>#{{ row.number }}</span><code>{{ row.label }}</code>
                        <span :class="{warning: row.error}">{{ row.outcome }} ›</span>
                    </button>
                </div>
                <small>仅列出有结构化写入、命令结果或失败、打回记录的步骤。退出码只反映进程结果，曾失败的步骤可能已在后续处理。</small>
            </template>
        </div>
    </details>
</template>

<style scoped>
.delivery { margin: 12px 0 4px; border: 1px solid var(--theme-border, #8884); border-radius: 10px; font-size: var(--agent-secondary, 13px); line-height: 1.6; min-width: 0; }
summary, button { display: flex; gap: 6px 14px; align-items: center; cursor: pointer; padding: 9px 12px; }
summary { flex-wrap: wrap; list-style: none; }
summary::-webkit-details-marker { display: none; }
summary:hover, button:hover { background: #8881; }
.arrow { margin-left: auto; font-size: 18px; line-height: 1; transition: transform var(--motion-normal, 180ms) var(--motion-ease, cubic-bezier(.2, .8, .2, 1)); }
[open] .arrow { transform: rotate(90deg); }
.body { padding: 0 12px 12px; overflow-wrap: anywhere; white-space: pre-wrap; }
@media (prefers-reduced-motion: no-preference) {
    .body { animation: delivery-fade var(--motion-normal, 180ms) var(--motion-ease, cubic-bezier(.2, .8, .2, 1)); }
}
@keyframes delivery-fade { from { opacity: 0; } to { opacity: 1; } }
.body strong { display: block; margin: 10px 0 3px; }
.rows { max-height: 252px; overflow: auto; }
button { width: 100%; font: inherit; color: inherit; border: 0; background: none; padding: 6px 0; text-align: left; }
code { flex: 1; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
small { display: block; color: var(--theme-text-muted, inherit); font-size: var(--agent-caption, 12px); margin-top: 5px; }
.warning { color: var(--theme-status-warning, #b2781f); }
</style>
