<template>
    <div ref="bubble" class="dot-bubble dot-answer">
        <div v-if="!expanded && shortText">{{ shortText }}</div>
        <div v-else v-html="html"></div>
        <button v-if="canExpand" type="button" class="report-more" :aria-expanded="expanded"
            @click.stop="toggle">{{ expanded ? '收起' : '展开全文' }}</button>
    </div>
</template>

<script setup lang="ts">
import { computed, ref } from "vue";

const props = defineProps<{ text: string; preview?: string; render: (text: string) => string }>();
const emit = defineEmits<{ toggle: [bubble: HTMLElement] }>();
const bubble = ref<HTMLElement>();
const expanded = ref(false);
function toggle() {
    expanded.value = !expanded.value;
    if (bubble.value) emit("toggle", bubble.value);
}
const summary = computed(() => props.preview?.trim() || props.text.trim());
// Older Work sometimes put a whole document in summary. Show a plain excerpt
// without slicing rendered HTML, a Markdown link or a code fence. The original
// is rendered from the intact message only when requested.
const shortText = computed(() => {
    const text = summary.value;
    if (text.length <= 260 && text.split("\n").length <= 8) return "";
    const template = document.createElement("template");
    template.innerHTML = props.render(text);
    template.content.querySelectorAll("td,th,br,li,p").forEach(node => node.after(" "));
    const plain = (template.content.textContent || "").replace(/\s+/gu, " ").trim();
    const chars = Array.from(plain);
    if (chars.length <= 240) return plain;
    const head = chars.slice(0, 240).join("");
    const end = Math.max(head.lastIndexOf("。"), head.lastIndexOf("！"), head.lastIndexOf("？"));
    return (end > 80 ? head.slice(0, end + 1) : head.trimEnd()) + "…";
});
const canExpand = computed(() => !!shortText.value || summary.value !== props.text.trim());
const html = computed(() => props.render(expanded.value ? props.text : summary.value));
</script>

<style scoped>
.report-more {
    display: block;
    margin-top: 5px;
    padding: 2px 0;
    border: 0;
    background: transparent;
    color: var(--dot-blue);
    font: inherit;
    font-size: 13px;
    cursor: pointer;
}
.report-more:hover { text-decoration: underline; }
.report-more:focus-visible { outline: 2px solid var(--dot-blue); outline-offset: 2px; }
</style>
