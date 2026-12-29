<template>
    <div class="sidebar-scrollable-body" @pointerdown="start" @click.capture="guardClick">
        <slot />
        <Teleport to="body">
            <div v-if="hint" class="session-drag-hint" :class="{ ready: hint.ready }"
                :style="{ left: hint.x + 'px', top: hint.y + 'px' }">
                {{ hint.text }}
            </div>
        </Teleport>
    </div>
</template>

<script setup lang="ts">
import { onBeforeUnmount, shallowRef } from "vue";
import type { ConversationReference } from "./conversationReferences";

const emit = defineEmits<{
    move: [id: string, previous: string | undefined, target: string | undefined];
    reference: [item: ConversationReference, destination: string];
}>();
const hint = shallowRef<{ x: number; y: number; text: string; ready: boolean }>();
let cancel: (() => void) | undefined;
let dragged = false;

function guardClick(event: MouseEvent) {
    if (dragged && event.detail > 0) {
        event.preventDefault();
        event.stopPropagation();
    }
}

// Keep touch scrolling and the desktop file-drop channel independent of sidebar moves.
function start(event: PointerEvent) {
    if (!event.isPrimary || event.button !== 0) return;
    cancel?.();
    dragged = false;
    if (event.pointerType === "touch" || !(event.target instanceof Element)
        || event.target.closest("button,input,select,textarea,a,[contenteditable]")) return;
    const row = event.target.closest<HTMLElement>("[data-move-session],[data-reference-session]");
    const id = row?.dataset.moveSession ?? row?.dataset.referenceSession;
    if (!row || !id) return;
    track(event, row, id);
}

function track(event: PointerEvent, row: HTMLElement, id: string) {
    const list = event.currentTarget as HTMLElement;
    const previous = row.dataset.fromProject;
    const { pointerId, clientX, clientY } = event;
    let x = clientX, y = clientY;
    let frame = 0;
    let target: HTMLElement | null = null;

    // WebKit can start a selection in adjacent text before pointer capture begins.
    function preventSelection(e: Event) {
        e.preventDefault();
    }
    function hit() {
        const el = document.elementFromPoint(x, y);
        const composer = el?.closest<HTMLElement>("[data-session-composer]");
        if (composer) {
            return row.dataset.referenceSession === id && composer.dataset.sessionComposer !== id ? composer : null;
        }
        if (row.dataset.moveSession !== id) return null;
        const zone = el?.closest<HTMLElement>("[data-session-target]");
        if (!zone || !list.contains(zone) || (zone.dataset.sessionTarget || undefined) === previous) return null;
        return zone;
    }
    function update() {
        const next = hit();
        if (next !== target) {
            target?.removeAttribute("data-drag-over");
            target = next;
            target?.setAttribute("data-drag-over", "");
        }
        const name = target?.dataset.projectName;
        const right = list.getBoundingClientRect().right;
        const beside = x <= right && right + 252 <= window.innerWidth;
        hint.value = {
            x: beside ? right + 8 : Math.max(4, Math.min(x + 14, window.innerWidth - 248)),
            y: Math.max(4, Math.min(y + (beside ? -16 : 14), window.innerHeight - 40)),
            ready: !!target,
            text: target?.dataset.sessionComposer ? "松开引用对话" :
                target ? (name ? "移至 " + name : "移回 Tasks · 解除项目绑定") :
                !row.dataset.moveSession ? "拖至其他对话的输入框" :
                !row.dataset.referenceSession ? "拖至目标项目" : "拖至输入框引用，拖至分组移动",
        };
    }
    function scroll() {
        frame = 0;
        const rect = list.getBoundingClientRect();
        if (x < rect.left || x > rect.right || y < rect.top || y > rect.bottom) return;
        const distance = y - rect.top < 36 ? y - rect.top - 36 : Math.max(0, y - rect.bottom + 36);
        if (!distance) return;
        const before = list.scrollTop;
        list.scrollTop += Math.sign(distance) * Math.ceil(Math.abs(distance) / 3);
        if (before !== list.scrollTop) frame = requestAnimationFrame(scroll);
    }
    function move(e: PointerEvent) {
        if (e.pointerId !== pointerId) return;
        if (!(e.buttons & 1)) return stop();
        x = e.clientX;
        y = e.clientY;
        if (!dragged) {
            if (Math.hypot(x - clientX, y - clientY) < 6) return;
            dragged = true;
            list.setPointerCapture(pointerId);
            list.addEventListener("scroll", update);
            row.setAttribute("data-drag-source", "");
        }
        update();
        if (!frame) frame = requestAnimationFrame(scroll);
    }
    function end(e: PointerEvent) {
        if (e.pointerId !== pointerId) return;
        x = e.clientX;
        y = e.clientY;
        const zone = dragged && e.type === "pointerup" ? hit() : null;
        stop();
        if (!zone || !row.isConnected) return;
        if (zone.dataset.sessionComposer && row.dataset.referenceSession === id) {
            emit("reference", { session_id: id, title: row.dataset.referenceTitle || "" }, zone.dataset.sessionComposer);
        } else if (zone.hasAttribute("data-session-target") && row.dataset.moveSession === id && row.dataset.fromProject === previous) {
            emit("move", id, previous, zone.dataset.sessionTarget || undefined);
        }
    }
    function escape(e: KeyboardEvent) {
        if (e.key === "Escape") stop();
    }
    function stop() {
        cancelAnimationFrame(frame);
        hint.value = undefined;
        target?.removeAttribute("data-drag-over");
        row.removeAttribute("data-drag-source");
        document.removeEventListener("selectstart", preventSelection, true);
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", end);
        window.removeEventListener("pointercancel", end);
        window.removeEventListener("keydown", escape);
        window.removeEventListener("blur", stop);
        list.removeEventListener("scroll", update);
        list.removeEventListener("lostpointercapture", end);
        if (list.hasPointerCapture(pointerId)) list.releasePointerCapture(pointerId);
        cancel = undefined;
    }
    cancel = stop;
    document.addEventListener("selectstart", preventSelection, true);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end);
    window.addEventListener("pointercancel", end);
    window.addEventListener("keydown", escape);
    window.addEventListener("blur", stop);
    list.addEventListener("lostpointercapture", end);
}
onBeforeUnmount(() => cancel?.());
</script>

<style scoped>
.sidebar-scrollable-body :deep([data-move-session]), .sidebar-scrollable-body :deep([data-reference-session]) { user-select: none; -webkit-user-select: none; }
.sidebar-scrollable-body :deep([data-drag-source]) { opacity: .5; }
.sidebar-scrollable-body :deep([data-drag-over]) {
    background: color-mix(in srgb, var(--v3-accent, #80d5bf) 14%, transparent);
    box-shadow: inset 0 0 0 1px var(--v3-accent, #80d5bf);
    border-radius: 7px;
    transition: none;
}
.sidebar-scrollable-body :deep([data-drag-over] .project-hover-actions) { display: none; }
.session-drag-hint {
    position: fixed;
    z-index: 10000;
    pointer-events: none;
    box-sizing: border-box;
    max-width: 236px;
    padding: 7px 11px;
    border-radius: 8px;
    font-size: 12px;
    white-space: nowrap;
    text-overflow: ellipsis;
    overflow: hidden;
    background: var(--theme-bg-raised, #27272a);
    color: var(--theme-text-primary, #eee);
    box-shadow: 0 3px 12px #0003;
}
.session-drag-hint.ready { background: var(--v3-accent, #80d5bf); color: #122120; }
</style>
