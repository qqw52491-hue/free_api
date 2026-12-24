<template>
    <AgentTimelineList
        ref="historyList"
        :entries="history"
        lazy
        :scroll-element="scrollElement"
        :view-active="viewActive"
        @before-expand="$emit('before-expand')"
    >
        <template #default="{ entry }">
            <div v-if="windowed && (entry.type === 'plan' || entry.type === 'completion')"
                v-history-card class="history-card" :class="'history-' + entry.type"
                :data-history-id="entry.id">
                <slot v-if="isMounted(entry.id)" :entry="entry" />
                <div v-else :data-tl="entry.id" :style="{ height: placeholderHeight(entry) + 'px' }" />
            </div>
            <slot v-else :entry="entry" />
        </template>
    </AgentTimelineList>
    <AgentTimelineList :entries="live">
        <template #default="{ entry }"><slot :entry="entry" /></template>
    </AgentTimelineList>
</template>

<script setup lang="ts" generic="T extends { id: string; type?: string }">
import { computed, nextTick, ref, shallowReactive, watch, type ObjectDirective } from "vue";
import AgentTimelineList from "./AgentTimelineList.vue";

const props = defineProps<{
    history: readonly T[];
    live: readonly T[];
    scrollElement: HTMLElement | null;
    viewActive: boolean;
}>();
defineEmits<{ "before-expand": [] }>();
defineSlots<{ default(props: { entry: T }): unknown }>();

// Keep navigation anchors in document order. Only expensive saved plans and
// answers leave the DOM. Live steps and the user's questions are never recycled.
const windowed = computed(() => props.history.length > 12 && typeof IntersectionObserver !== "undefined");
const initialTail = computed(() => new Set(props.history.slice(-6).map(item => item.id)));
const mounted = shallowReactive(new Map<string, boolean>());
const heights = new Map<string, number>();
const cards = new Set<HTMLElement>();
function isMounted(id: string) {
    return mounted.get(id) ?? initialTail.value.has(id);
}
function placeholderHeight(entry: T) {
    return heights.get(entry.id) ?? (entry.type === "plan" ? 130 : 240);
}

let observer: IntersectionObserver | undefined;
let navigationTarget: HTMLElement | null = null;
const vHistoryCard: ObjectDirective<HTMLElement> = {
    mounted(el) {
        cards.add(el);
        observer?.observe(el);
    },
    unmounted(el) {
        cards.delete(el);
        observer?.unobserve(el);
        const id = el.dataset.historyId!;
        heights.delete(id);
        mounted.delete(id);
    },
};

watch(() => [props.scrollElement, props.viewActive, windowed.value] as const, ([root, active, enabled], _, cleanup) => {
    if (!root || !active || !enabled) return;
    // WebKit may anchor to the contents of a placeholder being replaced and
    // jump back to the bottom. Only the list should compensate for that swap.
    const originalAnchor = root.style.overflowAnchor;
    root.style.overflowAnchor = "none";
    observer = new IntersectionObserver(async (entries, source) => {
        if (source !== observer || !root.clientHeight) return;
        const bounds = root.getBoundingClientRect();
        // A jump can place the preceding placeholder partly inside the viewport.
        // Preserve the requested question, including that partial card's delta.
        const target = navigationTarget?.isConnected ? navigationTarget.getBoundingClientRect() : null;
        const top = target && target.top >= bounds.top && target.top < bounds.bottom
            ? target.top : bounds.top;
        const previous = root.scrollTop;
        const above: [HTMLElement, number][] = [];
        let changed = false;
        for (const entry of entries) {
            const el = entry.target as HTMLElement;
            if (!cards.has(el)) continue;
            const id = el.dataset.historyId!;
            const visible = entry.isIntersecting;
            if (visible === isMounted(id)) {
                // New runs change the initial tail without another intersection.
                if (!mounted.has(id)) mounted.set(id, visible);
                continue;
            }
            const rect = el.getBoundingClientRect();
            if (!visible) {
                const selection = document.getSelection();
                if (el.contains(document.activeElement) || el.querySelector("details[open]")
                    || (selection && !selection.isCollapsed && selection.containsNode(el, true))) continue;
                heights.set(id, rect.height);
            } else if (rect.bottom <= top) {
                above.push([el, rect.height]);
            }
            mounted.set(id, visible);
            changed = true;
        }
        if (!changed) return;
        await nextTick();
        if (observer !== source || !root.clientHeight) return;
        // Also restore the offset when removing a tall card briefly clamped
        // scrollTop before its same-height placeholder was inserted.
        const delta = above.reduce((sum, [el, height]) =>
            sum + (el.isConnected ? el.getBoundingClientRect().height - height : 0), 0);
        root.scrollTop = previous + delta;
    }, { root, rootMargin: "800px 0px" });
    cards.forEach(el => observer!.observe(el));
    cleanup(() => {
        observer?.disconnect();
        observer = undefined;
        root.style.overflowAnchor = originalAnchor;
    });
}, { immediate: true, flush: "post" });

const historyList = ref<{ reveal(id: string): Promise<boolean> } | null>(null);
async function reveal(id: string): Promise<boolean> {
    if (props.live.some(entry => entry.id === id)) return true;
    const found = await historyList.value?.reveal(id) ?? false;
    if (found && windowed.value && !isMounted(id)
        && props.history.some(entry => entry.id === id && (entry.type === "plan" || entry.type === "completion"))) {
        mounted.set(id, true);
        await nextTick();
    }
    navigationTarget = found && windowed.value
        ? props.scrollElement?.querySelector<HTMLElement>(`[data-tl="${CSS.escape(id)}"]`) ?? null
        : null;
    return found;
}
defineExpose({ reveal });
</script>

<style scoped>
.history-card {
    display: flow-root;
    min-width: 0;
}
</style>
