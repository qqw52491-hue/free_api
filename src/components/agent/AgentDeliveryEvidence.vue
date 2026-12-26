<script setup lang="ts">
import { computed, ref } from "vue";
import type { AgentStepItem, DeliveryEvidenceItem } from "./types";

const props = defineProps<{ items: DeliveryEvidenceItem[]; steps: AgentStepItem[] }>();
defineEmits<{ (e: "select-step", id: string): void }>();
const open = ref(false);

// Resolve only exact, unique receipts in this turn. A missing reference is not a failed check.
const rows = computed(() => {
    const byOutput = new Map<string, AgentStepItem | null>();
    for (const step of props.steps) {
        if (step.outputId) byOutput.set(step.outputId, byOutput.has(step.outputId) ? null : step);
    }
    return props.items.map(item => {
        const steps = item.outputIds.flatMap(id => byOutput.get(id) ?? []);
        return { ...item, steps, unmatched: item.outputIds.length - steps.length };
    });
});
</script>

<template>
    <details class="delivery-evidence" @toggle="open = ($event.target as HTMLDetailsElement).open">
        <summary>
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                <path d="m6 4 4 4-4 4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
            </svg>
            {{ open ? "收起依据" : "查看依据" }}<span>{{ items.length }} 项</span>
        </summary>
        <div v-if="open" class="evidence-list">
            <div v-for="(item, i) in rows" :key="i" class="evidence-item">
                <strong v-if="item.title">{{ item.title }}</strong>
                <div v-if="item.detail" class="evidence-detail">{{ item.detail }}</div>
                <div v-if="item.outputIds.length" class="sources">
                    <button v-for="step in item.steps" :key="step.id" type="button"
                        :title="step.description || step.tool" @click="$emit('select-step', step.id)">
                        查看步骤 {{ step.stepId + 1 }}
                    </button>
                    <span v-if="item.unmatched">{{ item.unmatched }} 条引用未匹配到本轮步骤</span>
                </div>
            </div>
        </div>
    </details>
</template>

<style scoped>
.delivery-evidence { margin-top: 10px; font-size: var(--agent-secondary, 13px); line-height: 1.6; min-width: 0; }
summary { display: flex; align-items: center; gap: 5px; width: fit-content; cursor: pointer; color: var(--theme-text-secondary, #999); padding: 3px 0; list-style: none; }
summary::-webkit-details-marker { display: none; }
summary:hover { color: inherit; }
summary span, .sources { font-size: var(--agent-caption, 12px); color: var(--theme-text-muted, #999); }
summary svg { transition: transform var(--motion-normal, 180ms) var(--motion-ease, cubic-bezier(.2, .8, .2, 1)); }
[open] svg { transform: rotate(90deg); }
.evidence-list { margin: 6px 0 2px 6px; padding-left: 14px; border-left: 2px solid var(--theme-border, #8884); overflow-wrap: anywhere; }
@media (prefers-reduced-motion: no-preference) {
    .evidence-list { animation: evidence-fade var(--motion-normal, 180ms) var(--motion-ease, cubic-bezier(.2, .8, .2, 1)); }
}
@keyframes evidence-fade { from { opacity: 0; } to { opacity: 1; } }
.evidence-item + .evidence-item { margin-top: 12px; }
strong { font-weight: 600; }
.evidence-detail { white-space: pre-wrap; opacity: .88; }
.sources { display: flex; flex-wrap: wrap; gap: 2px 12px; margin-top: 2px; }
button { color: var(--accent-light, #599ad8); font: inherit; padding: 0; background: none; border: 0; cursor: pointer; }
button:hover { text-decoration: underline; }
</style>
