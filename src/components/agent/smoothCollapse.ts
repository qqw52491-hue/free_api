const activeAnimations = new WeakMap<HTMLElement, Animation>();

export function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

function clearInlineStyles(el: HTMLElement | null | undefined) {
  if (el?.style) el.style.overflow = "";
}

function cancelActiveAnimation(el: HTMLElement | null | undefined) {
  if (!el) return;
  const existing = activeAnimations.get(el);
  if (existing) {
    activeAnimations.delete(el);
    existing.cancel();
  }
  clearInlineStyles(el);
}

function measureEnterTarget(el: HTMLElement): number {
  const rawMax = getComputedStyle(el).maxHeight;
  const maxH = parseFloat(rawMax);
  const full = el.scrollHeight;
  return Number.isFinite(maxH) && maxH > 0 ? Math.min(full, maxH) : full;
}

export const smoothCollapseHooks = {
  onEnter(element: Element, done: () => void) {
    const el = element as HTMLElement;
    cancelActiveAnimation(el);
    if (!el.isConnected || !el.animate || prefersReducedMotion()) {
      clearInlineStyles(el);
      done();
      return;
    }
    const target = measureEnterTarget(el);
    if (target <= 0) {
      clearInlineStyles(el);
      done();
      return;
    }
    el.style.overflow = "hidden";
    const anim = el.animate(
      [
        { height: "0px", opacity: 0, transform: "translateY(-4px)" },
        { height: `${target}px`, opacity: 1, transform: "translateY(0)" },
      ],
      { duration: 200, easing: "cubic-bezier(.2, .8, .2, 1)" },
    );
    activeAnimations.set(el, anim);
    anim.onfinish = () => {
      if (activeAnimations.get(el) === anim) {
        activeAnimations.delete(el);
        clearInlineStyles(el);
      }
      done();
    };
    anim.oncancel = () => {
      if (activeAnimations.get(el) === anim) {
        activeAnimations.delete(el);
        clearInlineStyles(el);
      }
    };
  },

  onLeave(element: Element, done: () => void) {
    const el = element as HTMLElement;
    cancelActiveAnimation(el);
    if (!el.isConnected || !el.animate || prefersReducedMotion()) {
      clearInlineStyles(el);
      done();
      return;
    }
    const start = el.getBoundingClientRect().height;
    if (start <= 0) {
      clearInlineStyles(el);
      done();
      return;
    }
    el.style.overflow = "hidden";
    const anim = el.animate(
      [
        { height: `${start}px`, opacity: 1, transform: "translateY(0)" },
        { height: "0px", opacity: 0, transform: "translateY(-4px)" },
      ],
      { duration: 180, easing: "cubic-bezier(.2, .8, .2, 1)" },
    );
    activeAnimations.set(el, anim);
    anim.onfinish = () => {
      if (activeAnimations.get(el) === anim) {
        activeAnimations.delete(el);
        clearInlineStyles(el);
      }
      done();
    };
    anim.oncancel = () => {
      if (activeAnimations.get(el) === anim) {
        activeAnimations.delete(el);
        clearInlineStyles(el);
      }
    };
  },

  onEnterCancelled(element: Element) {
    cancelActiveAnimation(element as HTMLElement);
  },

  onLeaveCancelled(element: Element) {
    cancelActiveAnimation(element as HTMLElement);
  },
};

export function animateContainerResize(
  el: HTMLElement | null,
  fromHeight: number,
  duration = 220,
): void {
  if (!el) return;
  cancelActiveAnimation(el);
  if (!el.isConnected || !el.animate || prefersReducedMotion()) return;
  const toHeight = el.getBoundingClientRect().height;
  if (Math.abs(toHeight - fromHeight) < 2) return;
  el.style.overflow = "hidden";
  const anim = el.animate(
    [{ height: `${fromHeight}px` }, { height: `${toHeight}px` }],
    { duration, easing: "cubic-bezier(.2, .8, .2, 1)" },
  );
  activeAnimations.set(el, anim);
  anim.onfinish = () => {
    if (activeAnimations.get(el) === anim) {
      activeAnimations.delete(el);
      clearInlineStyles(el);
    }
  };
  anim.oncancel = () => {
    if (activeAnimations.get(el) === anim) {
      activeAnimations.delete(el);
      clearInlineStyles(el);
    }
  };
}
