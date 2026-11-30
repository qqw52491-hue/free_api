<template>
    <details
        class="preview-payload"
        :class="{ 'is-empty': !hasContent, 'is-danger': section.tone === 'danger' }"
        :data-section="section.id"
        :open="open"
        @toggle="setOpen"
    >
        <summary>
            <span class="payload-chevron" aria-hidden="true">›</span>
            <span class="payload-label">{{ section.label }}</span>
            <span class="payload-meta">{{ metaLabel }}</span>
            <button
                v-if="hasContent"
                type="button"
                class="payload-copy"
                :aria-label="`复制${section.label}`"
                @click.stop.prevent="copyPayload"
            >
                {{ copied ? "已复制 ✓" : "复制" }}
            </button>
        </summary>
        <template v-if="open">
            <pre
                v-if="hasContent"
                ref="payloadText"
                tabindex="0"
                :aria-label="section.label"
                :style="preStyle"
            >{{ visibleText }}</pre>
            <p v-else class="preview-empty">{{ section.emptyText }}</p>
            <button v-if="hasContent && visibleText.length < text.length" type="button" class="more-output" @click="showMore">
                显示更多（剩余 {{ text.length - visibleText.length }} 字符）
            </button>
        </template>
    </details>
</template>

<script lang="ts">
export interface AgentPreviewSection {
    id: string;
    label: string;
    value: unknown;
    emptyText: string;
    defaultOpen?: boolean;
    maxHeight?: string;
    tone?: "danger";
}
</script>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, useTemplateRef, watch } from "vue";
import { formatPayload } from "./format";

const props = defineProps<{ section: AgentPreviewSection }>();
const initialChunkSize = 8_000;
const loadStepSize = 16_000;

function hasMeaningfulValue(value: unknown): boolean {
    if (value === null || value === undefined) return false;
    if (typeof value === "string") return value.trim().length > 0;
    if (Array.isArray(value)) return value.length > 0;
    if (typeof value === "object") return Object.keys(value as Record<string, unknown>).length > 0;
    return true;
}

const hasContent = computed(() => hasMeaningfulValue(props.section.value));
const userToggled = ref(false);
const open = ref(Boolean(props.section.defaultOpen && hasContent.value));
const limit = ref(initialChunkSize);
const copied = ref(false);
let copyTimer = 0;
const payloadText = useTemplateRef("payloadText");

watch(hasContent, (next, prev) => {
    if (next && !prev && props.section.defaultOpen && !userToggled.value) {
        open.value = true;
    }
});

const text = computed(() => (hasContent.value ? formatPayload(props.section.value, Infinity) : ""));
const visibleText = computed(() => {
    if (!text.value) return "";
    if (text.value.length <= limit.value) return text.value;
    const next = text.value.charCodeAt(limit.value);
    const last = text.value.charCodeAt(limit.value - 1);
    const splitsPair = last >= 0xd800 && last <= 0xdbff && next >= 0xdc00 && next <= 0xdfff;
    return text.value.slice(0, limit.value - Number(splitsPair));
});

const metaLabel = computed(() => {
    if (!hasContent.value) return "无";
    const chars = text.value.length;
    const lines = text.value ? text.value.split("\n").length : 0;
    const sizeText = chars >= 1000 ? `${(chars / 1000).toFixed(1)}k 字` : `${chars} 字`;
    return lines > 1 ? `${lines} 行 · ${sizeText}` : sizeText;
});

const preStyle = computed(() => (props.section.maxHeight ? { "--payload-max-height": props.section.maxHeight } : undefined));

function setOpen(event: Event) {
    const next = (event.currentTarget as HTMLDetailsElement).open;
    if (next !== open.value) userToggled.value = true;
    open.value = next;
}

function showMore() {
    const nextLimit = limit.value + loadStepSize;
    if (text.value.length <= nextLimit) payloadText.value?.focus({ preventScroll: true });
    limit.value = nextLimit;
}

async function copyPayload() {
    if (!text.value) return;
    try {
        await navigator.clipboard.writeText(text.value);
        copied.value = true;
        if (copyTimer) window.clearTimeout(copyTimer);
        copyTimer = window.setTimeout(() => {
            copied.value = false;
            copyTimer = 0;
        }, 1600);
    } catch {
        // Ignore clipboard denial in restricted environments.
    }
}

onBeforeUnmount(() => {
    if (copyTimer) window.clearTimeout(copyTimer);
});
</script>

<style scoped>
.preview-payload {
    border: 1px solid var(--theme-border, #272d37);
    border-radius: 7px;
    background: color-mix(in srgb, var(--theme-bg-base, #15181e) 58%, transparent);
    overflow: hidden;
}
.preview-payload.is-danger {
    border-color: color-mix(in srgb, var(--theme-status-danger, #e77879) 46%, var(--theme-border, #272d37));
    background: color-mix(in srgb, var(--theme-status-danger, #e77879) 7%, var(--theme-bg-base, #15181e));
}
.preview-payload summary {
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
    padding: 6px 9px;
    font-weight: 600;
    font-size: 11.5px;
    line-height: 1.35;
    list-style: none;
    user-select: none;
    background: rgba(var(--theme-foreground-rgb), 0.03);
}
.preview-payload summary::-webkit-details-marker { display: none; }
.preview-payload summary:hover { background: rgba(var(--theme-foreground-rgb), 0.06); }
.preview-payload.is-empty summary {
    color: var(--theme-text-secondary, #a4a9b5);
    font-weight: 500;
}
.payload-chevron {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 12px;
    color: var(--theme-text-secondary, #a4a9b5);
    font-size: 13px;
    line-height: 1;
    transition: transform 0.14s ease;
}
.preview-payload[open] > summary .payload-chevron {
    transform: rotate(90deg);
}
.payload-label {
    color: inherit;
}
.preview-payload.is-danger .payload-label {
    color: var(--theme-status-danger, #e77879);
}
.payload-meta {
    margin-inline-end: auto;
    color: var(--theme-text-secondary, #a4a9b5);
    font-size: 10.5px;
    font-weight: 400;
}
.payload-copy {
    flex: none;
    padding: 1px 7px;
    border: 1px solid var(--theme-border, #272d37);
    border-radius: 4px;
    background: rgba(var(--theme-foreground-rgb), 0.04);
    color: var(--theme-text-secondary, #a4a9b5);
    font-size: 10.5px;
    line-height: 1.5;
    cursor: pointer;
    transition: border-color 0.12s ease, color 0.12s ease, background 0.12s ease;
}
.payload-copy:hover {
    border-color: var(--theme-status-info, #62baf4);
    color: var(--theme-text-primary, #f3f4f6);
    background: rgba(var(--theme-foreground-rgb), 0.09);
}
.preview-payload summary:focus-visible, .preview-payload pre:focus-visible, .more-output:focus-visible, .payload-copy:focus-visible {
    outline: 1px solid var(--theme-status-info, #62baf4);
    outline-offset: -1px;
}
.preview-payload pre {
    max-height: var(--payload-max-height, min(210px, 32vh));
    margin: 0;
    padding: 8px 10px;
    overflow: auto;
    overscroll-behavior: contain;
    border-top: 1px solid var(--theme-border, #272d37);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font: 11px/1.55 ui-monospace, SFMono-Regular, Consolas, monospace;
    color: var(--theme-text-primary, #f3f4f6);
}
.preview-payload.is-danger pre {
    border-top-color: color-mix(in srgb, var(--theme-status-danger, #e77879) 32%, var(--theme-border, #272d37));
}
.preview-empty { margin: 0; padding: 7px 10px; border-top: 1px solid var(--theme-border, #272d37); color: var(--theme-text-secondary, #a4a9b5); font-size: 11px; }
.more-output {
    display: block;
    width: 100%;
    padding: 5px 10px;
    border: 0;
    border-top: 1px dashed var(--theme-border, #272d37);
    background: rgba(var(--theme-foreground-rgb), 0.02);
    color: var(--theme-status-info, #62baf4);
    font-size: 11px;
    text-align: left;
    cursor: pointer;
}
.more-output:hover {
    background: rgba(var(--theme-foreground-rgb), 0.06);
}
</style>
