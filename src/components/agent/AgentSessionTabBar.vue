<template>
    <div
        class="session-tab-bar"
        :data-pane="pane"
        :class="{
            'is-split': isSplit,
            'is-focused': isSplit && focused,
            'is-drop-tail': isDropTail,
        }"
        @mousedown="emit('focus-pane')"
        @selectstart.prevent
    >
        <div
            ref="stripRef"
            class="session-tab-strip"
            role="tablist"
            :aria-label="pane === 'left' ? '左侧会话标签页' : '右侧会话标签页'"
            @wheel="onStripWheel"
        >
            <div
                v-for="(tab, idx) in tabs"
                :key="tab.id"
                role="tab"
                tabindex="0"
                :data-pane="pane"
                :data-tab-index="idx"
                :aria-selected="tab.id === activeId"
                class="session-tab-item"
                :class="{
                    active: tab.id === activeId,
                    'is-draft': tab.isDraft,
                    'has-project': Boolean(tab.projectName),
                    'is-drop-target': isDropTarget(idx),
                    'is-dragging': isDraggingTab(idx),
                }"
                :title="tab.projectName ? `[${tab.projectName}] ${tab.label || '新对话'}` : (tab.label || '新对话')"
                @pointerdown="onTabPointerDown($event, tab.id, idx)"
                @click="onTabClick(tab.id)"
                @keydown.enter.self.prevent="emit('select', tab.id)"
                @keydown.space.self.prevent="emit('select', tab.id)"
                @auxclick.middle.prevent="emit('close', tab.id)"
            >
                <span class="tab-dot" :class="{ running: tab.running }"></span>
                <span v-if="tab.projectName" class="tab-project-badge">{{ tab.projectName }}</span>
                <span class="tab-title">{{ tab.label || "新对话" }}</span>
                <button
                    type="button"
                    class="session-tab-close"
                    title="关闭标签页"
                    aria-label="关闭标签页"
                    @click.stop="emit('close', tab.id)"
                >
                    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round">
                        <path d="M4 4l8 8M12 4l-8 8" />
                    </svg>
                </button>
            </div>
        </div>

        <div class="session-tab-actions">
            <button
                type="button"
                class="tab-bar-btn"
                title="新建对话"
                aria-label="新建对话"
                @click.stop="emit('new-tab')"
            >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
                    <path d="M12 5v14M5 12h14" />
                </svg>
            </button>

            <button
                v-if="!isSplit"
                type="button"
                class="tab-bar-pill-btn split-toggle-btn"
                :class="{ 'is-narrow': !canSplit }"
                :aria-disabled="!canSplit"
                :title="canSplit ? '左右分屏显示两个对话' : '当前窗口偏窄（需 ≥820px），可拉宽窗口或收起左侧栏后分屏'"
                aria-label="左右分屏显示两个对话"
                @click.stop="emit('split-right')"
            >
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">
                    <rect x="3" y="4" width="18" height="16" rx="2" />
                    <path d="M12 4v16" />
                </svg>
                <span>分屏</span>
            </button>

            <template v-else>
                <button
                    v-if="activeId && (pane === 'right' || tabs.length > 1)"
                    type="button"
                    class="tab-bar-btn"
                    :title="pane === 'left' ? '将当前标签移至右侧' : '将当前标签移至左侧'"
                    :aria-label="pane === 'left' ? '将当前标签移至右侧' : '将当前标签移至左侧'"
                    @click.stop="emit('move-to-other', activeId)"
                >
                    <svg v-if="pane === 'left'" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                        <path d="M5 12h14M13 6l6 6-6 6" />
                    </svg>
                    <svg v-else width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                        <path d="M19 12H5M11 6l-6 6 6 6" />
                    </svg>
                </button>

                <template v-if="pane === 'right'">
                    <button
                        type="button"
                        class="tab-bar-btn"
                        title="交换左右分栏"
                        aria-label="交换左右分栏"
                        @click.stop="emit('swap-panes')"
                    >
                        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">
                            <path d="M7 16l-4-4 4-4M3 12h18M17 8l4 4-4 4" />
                        </svg>
                    </button>
                    <button
                        type="button"
                        class="tab-bar-pill-btn"
                        title="关闭右侧分栏，将标签页合回左侧"
                        aria-label="关闭右侧分栏"
                        @click.stop="emit('close-split')"
                    >
                        <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round">
                            <path d="M4 4l8 8M12 4l-8 8" />
                        </svg>
                        <span>合回</span>
                    </button>
                </template>
            </template>
        </div>
    </div>
</template>

<script lang="ts">
import { reactive } from "vue";

const DRAG_THRESHOLD_PX = 10;

interface ActiveTabDrag {
    sessionId: string;
    fromPane: "left" | "right";
    fromIndex: number;
    targetPane: "left" | "right" | null;
    targetIndex: number | null;
    targetTail: boolean;
}

const sharedTabDrag = reactive<{ active: ActiveTabDrag | null }>({ active: null });
const paneDropHandlers = new Map<"left" | "right", (sessionId: string, toIndex: number) => void>();
</script>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";

export interface SessionTabBarItem {
    id: string;
    label: string;
    running: boolean;
    isDraft?: boolean;
    projectId?: string;
    projectName?: string;
}

const props = defineProps<{
    pane: "left" | "right";
    tabs: SessionTabBarItem[];
    activeId: string;
    isSplit: boolean;
    focused: boolean;
    canSplit: boolean;
}>();

const emit = defineEmits<{
    "select": [id: string];
    "close": [id: string];
    "new-tab": [];
    "split-right": [];
    "close-split": [];
    "swap-panes": [];
    "move-to-other": [id: string];
    "reorder": [fromIndex: number, toIndex: number];
    "drop-from-other": [sessionId: string, toIndex: number];
    "focus-pane": [];
}>();

const stripRef = ref<HTMLElement | null>(null);
let suppressNextClick = false;
let suppressResetTimer: number | null = null;
let activePointerCleanup: (() => void) | null = null;

function handleIncomingDrop(sessionId: string, toIndex: number) {
    const clampedIndex = Math.max(0, Math.min(toIndex, props.tabs.length));
    emit("drop-from-other", sessionId, clampedIndex);
}

watch(
    () => props.pane,
    (nextPane, prevPane) => {
        if (prevPane && paneDropHandlers.get(prevPane) === handleIncomingDrop) {
            paneDropHandlers.delete(prevPane);
        }
        paneDropHandlers.set(nextPane, handleIncomingDrop);
    },
    { immediate: true },
);

const isDropTail = computed(() =>
    Boolean(
        sharedTabDrag.active &&
            sharedTabDrag.active.targetTail &&
            sharedTabDrag.active.targetPane === props.pane,
    ),
);

function isDropTarget(idx: number) {
    const active = sharedTabDrag.active;
    if (!active || active.targetPane !== props.pane || active.targetIndex !== idx) {
        return false;
    }
    return !(active.fromPane === props.pane && active.fromIndex === idx);
}

function isDraggingTab(idx: number) {
    const active = sharedTabDrag.active;
    return Boolean(active && active.fromPane === props.pane && active.fromIndex === idx);
}

function clearSuppressClickTimer() {
    if (suppressResetTimer !== null) {
        window.clearTimeout(suppressResetTimer);
        suppressResetTimer = null;
    }
}

function scheduleSuppressClickReset() {
    clearSuppressClickTimer();
    suppressResetTimer = window.setTimeout(() => {
        suppressNextClick = false;
        suppressResetTimer = null;
    }, 0);
}

function onTabClick(id: string) {
    if (suppressNextClick) {
        suppressNextClick = false;
        clearSuppressClickTimer();
        return;
    }
    const sel = typeof window !== "undefined" ? window.getSelection() : null;
    if (sel && !sel.isCollapsed && stripRef.value) {
        const anchorInTab = sel.anchorNode && stripRef.value.contains(sel.anchorNode);
        const focusInTab = sel.focusNode && stripRef.value.contains(sel.focusNode);
        if (anchorInTab || focusInTab) sel.removeAllRanges();
    }
    emit("select", id);
}

function revealActiveTab() {
    const strip = stripRef.value;
    const tab = strip?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (!strip || !tab || !strip.clientWidth) return;
    const bounds = strip.getBoundingClientRect();
    const item = tab.getBoundingClientRect();
    if (item.left < bounds.left) strip.scrollLeft += item.left - bounds.left;
    else if (item.right > bounds.right) strip.scrollLeft += item.right - bounds.right;
}

// 只跟踪影响当前标签位置和宽度的变化，避免运行状态刷新打断手动滚动。
const activeIndex = computed(() => props.tabs.findIndex(tab => tab.id === props.activeId));
const projectTabCount = computed(() =>
    props.tabs.slice(0, activeIndex.value + 1).filter(tab => tab.projectName).length,
);
watch([() => props.activeId, activeIndex, projectTabCount], revealActiveTab, { flush: "post" });

let stripObserver: ResizeObserver | undefined;
onMounted(() => {
    stripObserver = new ResizeObserver(revealActiveTab);
    if (stripRef.value) stripObserver.observe(stripRef.value);
});

function onStripWheel(event: WheelEvent) {
    const el = stripRef.value;
    if (!el || el.scrollWidth <= el.clientWidth) return;
    if (Math.abs(event.deltaY) > Math.abs(event.deltaX)) {
        el.scrollLeft += event.deltaY;
        event.preventDefault();
    }
}

function updateHitTarget(clientX: number, clientY: number) {
    const drag = sharedTabDrag.active;
    if (!drag || typeof document === "undefined") return;
    const hit = document.elementFromPoint(clientX, clientY) as HTMLElement | null;
    const tabEl = hit?.closest(".session-tab-item[data-pane][data-tab-index]") as HTMLElement | null;
    if (tabEl) {
        const targetPane = tabEl.dataset.pane;
        const rawIndex = Number(tabEl.dataset.tabIndex);
        if ((targetPane === "left" || targetPane === "right") && Number.isInteger(rawIndex)) {
            drag.targetPane = targetPane;
            drag.targetIndex = rawIndex;
            drag.targetTail = false;
            return;
        }
    }
    const barEl = hit?.closest(".session-tab-bar[data-pane]") as HTMLElement | null;
    if (barEl) {
        const targetPane = barEl.dataset.pane;
        if (targetPane === "left" || targetPane === "right") {
            drag.targetPane = targetPane;
            drag.targetIndex = null;
            drag.targetTail = true;
            return;
        }
    }
    drag.targetPane = null;
    drag.targetIndex = null;
    drag.targetTail = false;
}

function onTabPointerDown(event: PointerEvent, sessionId: string, index: number) {
    if (event.button !== 0) return;
    if ((event.target as HTMLElement | null)?.closest(".session-tab-close")) return;

    activePointerCleanup?.();
    const startX = event.clientX;
    const startY = event.clientY;
    const pointerId = event.pointerId;

    const cleanup = () => {
        window.removeEventListener("pointermove", handlePointerMove);
        window.removeEventListener("pointerup", handlePointerUp);
        window.removeEventListener("pointercancel", handlePointerCancel);
        window.removeEventListener("blur", handlePointerCancel);
        if (activePointerCleanup === cleanup) {
            activePointerCleanup = null;
        }
    };

    const handlePointerMove = (moveEvent: PointerEvent) => {
        if (moveEvent.pointerId !== pointerId) return;
        if (!sharedTabDrag.active) {
            if (Math.hypot(moveEvent.clientX - startX, moveEvent.clientY - startY) < DRAG_THRESHOLD_PX) {
                return;
            }
            sharedTabDrag.active = {
                sessionId,
                fromPane: props.pane,
                fromIndex: index,
                targetPane: null,
                targetIndex: null,
                targetTail: false,
            };
        }
        updateHitTarget(moveEvent.clientX, moveEvent.clientY);
    };

    const handlePointerUp = (upEvent: PointerEvent) => {
        if (upEvent.pointerId !== pointerId) return;
        const active = sharedTabDrag.active;
        if (active && active.fromPane === props.pane && active.fromIndex === index) {
            updateHitTarget(upEvent.clientX, upEvent.clientY);
            suppressNextClick = true;
            scheduleSuppressClickReset();
            const targetPane = active.targetPane;
            const targetIndex = active.targetIndex;
            if (targetPane === props.pane) {
                const toIndex = targetIndex !== null ? targetIndex : Math.max(0, props.tabs.length - 1);
                if (index !== toIndex) {
                    emit("reorder", index, toIndex);
                }
            } else if (targetPane && targetPane !== props.pane) {
                paneDropHandlers.get(targetPane)?.(
                    sessionId,
                    targetIndex !== null ? targetIndex : Number.MAX_SAFE_INTEGER,
                );
            }
            sharedTabDrag.active = null;
        }
        cleanup();
    };

    const handlePointerCancel = () => {
        if (sharedTabDrag.active?.fromPane === props.pane && sharedTabDrag.active?.fromIndex === index) {
            sharedTabDrag.active = null;
        }
        cleanup();
    };

    activePointerCleanup = cleanup;
    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp);
    window.addEventListener("pointercancel", handlePointerCancel);
    window.addEventListener("blur", handlePointerCancel);
}

onBeforeUnmount(() => {
    stripObserver?.disconnect();
    activePointerCleanup?.();
    clearSuppressClickTimer();
    if (paneDropHandlers.get(props.pane) === handleIncomingDrop) {
        paneDropHandlers.delete(props.pane);
    }
    if (sharedTabDrag.active?.fromPane === props.pane) {
        sharedTabDrag.active = null;
    }
});
</script>

<style scoped>
.session-tab-bar {
    height: 36px;
    min-width: 0;
    display: flex;
    align-items: stretch;
    justify-content: space-between;
    gap: 6px;
    padding: 0 8px 0 6px;
    background: var(--theme-bg-panel, #191919);
    border-bottom: 1px solid var(--theme-border, rgba(255, 255, 255, 0.08));
    -webkit-user-select: none;
    user-select: none;
    -webkit-user-drag: none;
    transition: box-shadow 0.15s ease, background-color 0.15s ease;
}
.session-tab-bar.is-focused {
    box-shadow: inset 0 2px 0 var(--v3-accent, #80d5bf);
}
.session-tab-bar.is-drop-tail {
    background: color-mix(in srgb, var(--v3-accent, #80d5bf) 10%, var(--theme-bg-panel, #191919));
}

.session-tab-strip {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: flex-end;
    gap: 3px;
    padding-top: 2px;
    overflow-x: auto;
    overflow-y: hidden;
    -webkit-user-select: none;
    user-select: none;
}
.session-tab-strip::-webkit-scrollbar {
    height: 4px;
}
.session-tab-strip::-webkit-scrollbar-thumb {
    background: var(--theme-border-strong, rgba(128, 128, 128, 0.45));
    border-radius: 4px;
}

.session-tab-item {
    position: relative;
    box-sizing: border-box;
    flex: 0 0 auto;
    width: min(168px, 100%);
    min-width: 0;
    height: 28px;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 0 7px 0 10px;
    border-radius: 7px 7px 0 0;
    border: 1px solid transparent;
    border-bottom: 0;
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: 12.5px;
    font-weight: 500;
    cursor: pointer;
    -webkit-user-select: none;
    user-select: none;
    -webkit-user-drag: none;
    transition: background-color 0.12s ease, color 0.12s ease, border-color 0.12s ease;
}
.session-tab-item.has-project {
    width: min(232px, 100%);
}
.session-tab-item:hover {
    background: var(--v3-control, rgba(255, 255, 255, 0.06));
    color: var(--theme-text-primary, #ededed);
}
.session-tab-item.active {
    background: var(--theme-bg-base, #202020);
    color: var(--theme-text-primary, #ededed);
    border-color: var(--theme-border, rgba(255, 255, 255, 0.08));
    font-weight: 600;
}
.session-tab-item.is-draft:not(.active) .tab-title {
    font-style: italic;
}
.session-tab-item.is-drop-target {
    box-shadow: inset 2px 0 0 var(--v3-accent, #80d5bf);
}
.session-tab-item.is-dragging {
    opacity: 0.55;
    cursor: grabbing;
}
.session-tab-item:focus {
    outline: none;
}
.session-tab-item:focus-visible {
    outline: 1.5px solid color-mix(in srgb, var(--v3-accent, #80d5bf) 65%, transparent);
    outline-offset: -2px;
}

.tab-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    flex-shrink: 0;
    background: var(--theme-text-dim, #71717a);
    opacity: 0.45;
}
.tab-dot.running {
    opacity: 1;
    background: var(--v3-accent, #80d5bf);
    box-shadow: 0 0 6px color-mix(in srgb, var(--v3-accent, #80d5bf) 65%, transparent);
}
.session-tab-item.active .tab-dot:not(.running) {
    opacity: 0.7;
}

.tab-title {
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    -webkit-user-select: none;
    user-select: none;
}

.tab-project-badge {
    flex-shrink: 0;
    max-width: 35%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    padding: 1px 5px;
    border-radius: 4px;
    font-size: 11px;
    font-weight: 550;
    line-height: 1.35;
    -webkit-user-select: none;
    user-select: none;
    color: var(--v3-accent, #80d5bf);
    background: var(--v3-tint, rgba(89, 198, 172, 0.13));
}

.session-tab-close {
    flex-shrink: 0;
    width: 18px;
    height: 18px;
    padding: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: var(--theme-text-muted, #888);
    cursor: pointer;
    opacity: 0;
    transition: opacity 0.12s ease, background-color 0.12s ease, color 0.12s ease;
}
.session-tab-item:hover .session-tab-close,
.session-tab-item.active .session-tab-close,
.session-tab-close:focus-visible {
    opacity: 0.85;
}
.session-tab-close:hover {
    opacity: 1;
    background: var(--v3-control, rgba(255, 255, 255, 0.1));
    color: var(--theme-text-primary, #ffffff);
}

.session-tab-actions {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 4px;
}

.tab-bar-pill-btn {
    height: 24px;
    padding: 0 8px;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 1px solid var(--theme-border, rgba(255, 255, 255, 0.1));
    border-radius: 6px;
    background: var(--v3-control, rgba(255, 255, 255, 0.04));
    color: var(--theme-text-secondary, #a1a1aa);
    font-size: 11.5px;
    font-weight: 550;
    cursor: pointer;
    white-space: nowrap;
    transition: background-color 0.12s ease, color 0.12s ease, border-color 0.12s ease, opacity 0.12s ease;
}
.tab-bar-pill-btn:hover {
    background: var(--v3-control, rgba(255, 255, 255, 0.09));
    color: var(--theme-text-primary, #ededed);
    border-color: var(--theme-border-strong, rgba(255, 255, 255, 0.2));
}
.tab-bar-pill-btn.is-narrow {
    opacity: 0.55;
}

.tab-bar-btn {
    width: 26px;
    height: 26px;
    padding: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border: 0;
    border-radius: 6px;
    background: transparent;
    color: var(--theme-text-secondary, #a1a1aa);
    cursor: pointer;
    transition: background-color 0.12s ease, color 0.12s ease, opacity 0.12s ease;
}
.tab-bar-btn:hover:not(:disabled) {
    background: var(--v3-control, rgba(255, 255, 255, 0.08));
    color: var(--theme-text-primary, #ededed);
}
.tab-bar-btn:disabled {
    opacity: 0.35;
    cursor: not-allowed;
}

@media (max-width: 768px) {
    .split-toggle-btn {
        display: none;
    }
}
</style>
