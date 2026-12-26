/**
 * 🌟 换行感知与动力学平滑尾随滚动指令 (v-scroll-tail)
 *
 * 核心特性：
 * 1. 挂载时从开头（0）渲染，当文本超出视口宽度时，平滑动态向右滚动至末尾；
 * 2. 避免在 Vue updated 钩子中同步读取 scrollWidth/clientWidth 触发布局抖动，统一在 rAF 内测量与推进；
 * 3. 基于帧间隔时间（delta-time）归一化阻尼插值，60Hz/120Hz/144Hz 下速度一致；
 * 4. 尊重 prefers-reduced-motion，减少动态效果时直接对齐到尾部。
 */

import { prefersReducedMotion } from "./smoothCollapse";

interface ScrollTailState {
    current: number;
    target: number;
    rafId: number | null;
    lastTime: number | null;
    dirty: boolean;
    isAccelerated: boolean;
    interruptCount: number;
    unmounted: boolean;
    scrollEl: HTMLElement;
}

const scrollStateMap = new WeakMap<HTMLElement, ScrollTailState>();

function resolveScrollElement(el: HTMLElement): HTMLElement {
    if (el.scrollWidth > el.clientWidth) {
        return el;
    }
    const parent = el.parentElement;
    if (parent && parent.scrollWidth > parent.clientWidth) {
        return parent;
    }
    return el;
}

function updateOverflowClasses(targetEl: HTMLElement, hostEl: HTMLElement, pos: number) {
    const hasOverflow = pos > 6;
    targetEl.classList.toggle("has-left-overflow", hasOverflow);
    if (hostEl !== targetEl) {
        hostEl.classList.toggle("has-left-overflow", hasOverflow);
    }
}

function ensureState(hostEl: HTMLElement): ScrollTailState {
    let state = scrollStateMap.get(hostEl);
    if (!state) {
        state = {
            current: 0,
            target: 0,
            rafId: null,
            lastTime: null,
            dirty: true,
            isAccelerated: false,
            interruptCount: 0,
            unmounted: false,
            scrollEl: hostEl,
        };
        scrollStateMap.set(hostEl, state);
    }
    return state;
}

function measureTarget(hostEl: HTMLElement, state: ScrollTailState): boolean {
    if (!hostEl.isConnected || !hostEl.getClientRects().length) {
        return false;
    }
    state.scrollEl = resolveScrollElement(hostEl);
    const scrollEl = state.scrollEl;
    const maxScroll = Math.max(0, scrollEl.scrollWidth - scrollEl.clientWidth);
    const remainingBefore = state.target - state.current;
    if (remainingBefore > 4 && maxScroll > state.target) {
        state.isAccelerated = true;
        state.interruptCount = (state.interruptCount || 0) + 1;
    }
    state.target = maxScroll;
    state.dirty = false;
    return true;
}

export function animateScrollTail(hostEl: HTMLElement) {
    if (!hostEl.isConnected) return;
    const state = ensureState(hostEl);
    if (state.unmounted) return;
    state.dirty = true;

    if (state.rafId !== null) {
        return;
    }

    function tick(now: number) {
        if (state.unmounted || !hostEl.isConnected) {
            state.rafId = null;
            state.lastTime = null;
            return;
        }
        if (state.dirty) {
            if (!measureTarget(hostEl, state)) {
                state.rafId = null;
                state.lastTime = null;
                return;
            }
        }

        const el = state.scrollEl;
        if (!el.isConnected || !hostEl.getClientRects().length) {
            state.rafId = null;
            state.lastTime = null;
            return;
        }

        if (prefersReducedMotion()) {
            state.current = state.target;
            el.scrollLeft = Math.round(state.current);
            updateOverflowClasses(el, hostEl, state.current);
            state.rafId = null;
            state.lastTime = null;
            state.isAccelerated = false;
            state.interruptCount = 0;
            return;
        }

        const remaining = state.target - state.current;
        if (Math.abs(remaining) <= 0.8 || state.target === 0) {
            state.current = state.target;
            el.scrollLeft = Math.round(state.current);
            updateOverflowClasses(el, hostEl, state.current);
            state.rafId = null;
            state.lastTime = null;
            state.isAccelerated = false;
            state.interruptCount = 0;
            return;
        }

        const dt = state.lastTime === null ? 16.67 : Math.min(48, Math.max(4, now - state.lastTime));
        state.lastTime = now;
        const scale = dt / 16.67;

        let lerp = 0.22;
        let minSpeed = 3.5;
        let maxSpeed = 16;

        if (state.interruptCount >= 2) {
            lerp = 0.85;
            minSpeed = 35;
            maxSpeed = 90;
        } else if (state.isAccelerated) {
            lerp = 0.50;
            minSpeed = 15;
            maxSpeed = 42;
        }

        if (remaining > 200) {
            lerp = Math.max(lerp, 0.70);
            minSpeed = Math.max(minSpeed, 25);
            maxSpeed = Math.max(maxSpeed, 60);
        }

        const factor = 1 - Math.pow(1 - lerp, scale);
        const scaledMin = minSpeed * scale;
        const scaledMax = maxSpeed * scale;

        let delta = remaining * factor;
        if (delta > 0) {
            delta = Math.min(Math.max(delta, scaledMin), scaledMax);
        } else if (delta < 0) {
            delta = Math.max(Math.min(delta, -scaledMin), -scaledMax);
        }

        state.current += delta;
        if (remaining > 0 && state.current > state.target) {
            state.current = state.target;
        } else if (remaining < 0 && state.current < state.target) {
            state.current = state.target;
        }

        el.scrollLeft = Math.round(state.current);
        updateOverflowClasses(el, hostEl, state.current);

        if (state.dirty || Math.abs(state.target - state.current) > 0.8) {
            state.rafId = requestAnimationFrame(tick);
        } else {
            state.current = state.target;
            el.scrollLeft = Math.round(state.current);
            state.rafId = null;
            state.lastTime = null;
            state.isAccelerated = false;
            state.interruptCount = 0;
        }
    }

    state.rafId = requestAnimationFrame(tick);
}

export const vScrollTail = {
    mounted(el: HTMLElement) {
        const state = ensureState(el);
        state.current = 0;
        state.target = 0;
        state.dirty = true;
        state.unmounted = false;
        el.scrollLeft = 0;
        updateOverflowClasses(el, el, 0);
        animateScrollTail(el);
    },
    updated(el: HTMLElement) {
        animateScrollTail(el);
    },
    unmounted(el: HTMLElement) {
        const state = scrollStateMap.get(el);
        if (state) {
            state.unmounted = true;
            if (state.rafId !== null) {
                cancelAnimationFrame(state.rafId);
                state.rafId = null;
            }
            scrollStateMap.delete(el);
        }
    },
};
