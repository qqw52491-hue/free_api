export function getSelectionIn(element: Element): Selection | null {
    const selection = element.ownerDocument.getSelection();
    if (!selection || selection.isCollapsed) return null;
    if (element.contains(selection.anchorNode) || element.contains(selection.focusNode)) return selection;
    for (let index = 0; index < selection.rangeCount; index++) {
        if (selection.getRangeAt(index).intersectsNode(element)) return selection;
    }
    return null;
}

function isPlainPrimaryClick(event: MouseEvent) {
    return event.button === 0 && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey;
}

/** Keep native text dragging, but clear retained ranges on an ordinary click. */
export function bindChatSelection(scope: HTMLElement): () => void {
    const document = scope.ownerDocument;
    const view = document.defaultView;
    const capture = { capture: true };
    let press: { id: number; x: number; y: number; dragged: boolean; blocksSelection: boolean } | null = null;

    function trackMovement(event: PointerEvent) {
        if (press?.id === event.pointerId && (Math.abs(event.clientX - press.x) > 3 || Math.abs(event.clientY - press.y) > 3)) {
            press.dragged = true;
            document.removeEventListener("pointermove", trackMovement, capture);
        }
    }

    function resetPress() {
        press = null;
        document.removeEventListener("pointermove", trackMovement, capture);
    }

    function startPress(event: PointerEvent) {
        if (event.pointerType !== "mouse" || !event.isPrimary) return;
        resetPress();
        if (!isPlainPrimaryClick(event)) return;
        const selection = getSelectionIn(scope);
        const target = event.target;
        const inChat = target instanceof Element && scope.contains(target);
        if (!selection && !inChat) return;
        const blocksSelection = inChat && (
            target === scope || target.hasAttribute("data-selection-gutter") || view?.getComputedStyle(target).userSelect === "none"
        );
        press = { id: event.pointerId, x: event.clientX, y: event.clientY, dragged: false, blocksSelection };
        document.addEventListener("pointermove", trackMovement, { capture: true, passive: true });
        selection?.removeAllRanges();
    }

    function endPress(event: PointerEvent) {
        if (press?.id !== event.pointerId) return;
        trackMovement(event);
        press.blocksSelection = false;
        document.removeEventListener("pointermove", trackMovement, capture);
    }

    function cancelPress(event: PointerEvent) {
        if (press?.id === event.pointerId) resetPress();
    }

    function preventSelectionFromGutter(event: Event) {
        // WebKit can start a range in the adjacent text despite user-select: none on the press target.
        if (press?.blocksSelection) event.preventDefault();
    }

    function finishClick(event: MouseEvent) {
        const clicked = press && !press.dragged && event.detail === 1 && isPlainPrimaryClick(event);
        resetPress();
        if (clicked) getSelectionIn(scope)?.removeAllRanges();
    }

    document.addEventListener("pointerdown", startPress, capture);
    document.addEventListener("pointerup", endPress, capture);
    document.addEventListener("pointercancel", cancelPress, capture);
    document.addEventListener("selectstart", preventSelectionFromGutter, capture);
    document.addEventListener("click", finishClick, capture);
    view?.addEventListener("blur", resetPress);
    return () => {
        resetPress();
        document.removeEventListener("pointerdown", startPress, capture);
        document.removeEventListener("pointerup", endPress, capture);
        document.removeEventListener("pointercancel", cancelPress, capture);
        document.removeEventListener("selectstart", preventSelectionFromGutter, capture);
        document.removeEventListener("click", finishClick, capture);
        view?.removeEventListener("blur", resetPress);
    };
}

/** Dragging across selectable text can dispatch a click on its enclosing row. */
export function stopSelectionClick(event: MouseEvent) {
    if (event.detail === 0 || !(event.target instanceof Element)) return;
    if (event.target.closest("button, a, input, textarea, select, [contenteditable]")) return;
    if (getSelectionIn(event.target)) event.stopPropagation();
}
