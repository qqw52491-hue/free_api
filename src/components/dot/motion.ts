// A damped spring sampled only when a bubble arrives. Layout and scroll stay
// at their final positions throughout. No per-frame UI work or queued timers.
export function reducedMotion() {
    return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

function spring(t: number, damping: number) {
    if (t === 1) return 1;
    const phase = t * 12;
    return 1 - Math.exp(-damping * t) * (Math.cos(phase) + damping / 12 * Math.sin(phase));
}

export function popMessage(element: HTMLElement, from?: DOMRect) {
    if (reducedMotion() || !element.animate) return;
    const box = element.getBoundingClientRect();
    if (!box.width || !box.height) return;
    const outgoing = Boolean(from);
    const large = box.height > 108;
    // Keep the travel local even with a tall draft, an open keyboard, or a
    // very long markdown answer. Never move someone's reading position.
    const dy = from
        ? Math.min(84, Math.max(20, from.top + from.height / 2 - box.bottom))
        : large ? 9 : 19;
    const dx = from ? Math.min(28, Math.max(0, from.right - box.right)) : -6;
    const frames = Array.from({ length: 31 }, (_, index) => {
        const t = index / 30;
        const offset = 1 - spring(t, outgoing ? 7.8 : 9.2);
        const squash = 1 - spring(t, 7.1);
        const scaleX = 1 - squash * (large ? .018 : outgoing ? .24 : .12);
        const scaleY = 1 - offset * (large ? .025 : outgoing ? .36 : .21);
        return {
            transform: "translate3d(" + dx * offset + "px," + dy * offset + "px,0) scale(" + scaleX + "," + scaleY + ")",
            opacity: Math.min(1, .15 + t * 6),
        };
    });
    return element.animate(frames, { duration: large ? 280 : outgoing ? 430 : 365 });
}

const impulses = new WeakMap<HTMLElement, Animation>();

function remember(element: HTMLElement, animation: Animation) {
    impulses.set(element, animation);
    animation.onfinish = animation.oncancel = () => {
        if (impulses.get(element) === animation) impulses.delete(element);
    };
    return animation;
}

// The scroller stays at its true position. Ease just the visible, displaced
// rows into place. During rapid sends start at the current visual position.
export function makeRoom(thread: HTMLElement, delta: number, top: number) {
    if (delta < 1 || delta > 140 || reducedMotion() || !thread.animate) return [];
    const lines: [HTMLElement, number][] = [];
    for (let line = thread.lastElementChild; line instanceof HTMLElement; line = line.previousElementSibling) {
        if (!line.dataset.dotId && !line.classList.contains("dot-typing")) continue;
        if (line.offsetTop + line.offsetHeight < top - delta) break;
        const last = impulses.get(line);
        const transform = last ? getComputedStyle(line).transform : "none";
        const rest = transform === "none" ? 0 : new DOMMatrixReadOnly(transform).m42;
        lines.push([line, rest + delta]);
    }
    return lines.map(([line, distance]) => {
        impulses.get(line)?.cancel();
        return remember(line, line.animate([
            { transform: "translate3d(0," + distance + "px,0)" },
            { transform: "none" },
        ], { duration: 235, easing: "cubic-bezier(.2,.8,.3,1)" }));
    });
}

export function tap(element: HTMLElement | null) {
    if (!element?.animate || reducedMotion()) return;
    const last = impulses.get(element);
    const start = last ? getComputedStyle(element).transform : "none";
    last?.cancel();
    const next = element.animate([
        { transform: start },
        { transform: "scale(.83, .79)", offset: .19 },
        { transform: "scale(1.10, 1.13)", offset: .49 },
        { transform: "scale(.98)", offset: .79 },
        { transform: "none" },
    ], { duration: 320, easing: "ease-out" });
    return remember(element, next);
}
