import { computed, ref } from "vue";

export type WorkbenchPane = "left" | "right";

function uniqueIds(ids: string[]): string[] {
    const seen = new Set<string>();
    const out: string[] = [];
    for (const id of ids) {
        if (!id || seen.has(id)) continue;
        seen.add(id);
        out.push(id);
    }
    return out;
}

export function useSessionWorkbench() {
    const leftTabIds = ref<string[]>([]);
    const rightTabIds = ref<string[]>([]);
    const leftActiveId = ref("");
    const rightActiveId = ref("");
    const focusedPane = ref<WorkbenchPane>("left");

    const isSplit = computed(() => rightTabIds.value.length > 0);

    const activeSessionId = computed(() =>
        focusedPane.value === "right" && isSplit.value && rightActiveId.value
            ? rightActiveId.value
            : leftActiveId.value
    );

    const visibleSessionIds = computed(() => {
        const list: string[] = [];
        if (leftActiveId.value) list.push(leftActiveId.value);
        if (isSplit.value && rightActiveId.value && rightActiveId.value !== leftActiveId.value) {
            list.push(rightActiveId.value);
        }
        return list;
    });

    const allOpenTabIds = computed(() => [...leftTabIds.value, ...rightTabIds.value]);

    function normalize() {
        leftTabIds.value = uniqueIds(leftTabIds.value);
        const leftSet = new Set(leftTabIds.value);
        rightTabIds.value = uniqueIds(rightTabIds.value).filter((id) => !leftSet.has(id));

        if (leftTabIds.value.length === 0 && rightTabIds.value.length > 0) {
            leftTabIds.value = rightTabIds.value;
            leftActiveId.value = rightActiveId.value;
            rightTabIds.value = [];
            rightActiveId.value = "";
            focusedPane.value = "left";
        }

        if (!leftTabIds.value.includes(leftActiveId.value)) {
            leftActiveId.value = leftTabIds.value[0] || "";
        }

        if (!rightTabIds.value.includes(rightActiveId.value)) {
            rightActiveId.value = rightTabIds.value[0] || "";
        }

        if (rightTabIds.value.length === 0) {
            focusedPane.value = "left";
        }
    }

    function paneOf(sessionId: string): WorkbenchPane | null {
        if (!sessionId) return null;
        if (leftTabIds.value.includes(sessionId)) return "left";
        if (rightTabIds.value.includes(sessionId)) return "right";
        return null;
    }

    function focusPane(pane: WorkbenchPane) {
        focusedPane.value = pane === "right" && isSplit.value ? "right" : "left";
    }

    function moveTabToPane(sessionId: string, toPane: WorkbenchPane, toIndex?: number): boolean {
        const source = paneOf(sessionId);
        if (!source) return false;
        if (source === "left" && toPane === "right" && leftTabIds.value.length <= 1) {
            return false;
        }

        if (source === toPane) {
            if (toIndex === undefined) return true;
            const list = source === "left" ? leftTabIds.value : rightTabIds.value;
            const fromIndex = list.indexOf(sessionId);
            if (fromIndex < 0) return false;
            const clampedTo = Math.max(0, Math.min(list.length - 1, toIndex));
            return reorderTab(source, fromIndex, clampedTo);
        }

        const sourceList = source === "left" ? leftTabIds.value : rightTabIds.value;
        const removedIdx = sourceList.indexOf(sessionId);
        sourceList.splice(removedIdx, 1);
        if (source === "left" && leftActiveId.value === sessionId) {
            leftActiveId.value = sourceList[Math.min(removedIdx, sourceList.length - 1)] || "";
        } else if (source === "right" && rightActiveId.value === sessionId) {
            rightActiveId.value = sourceList[Math.min(removedIdx, sourceList.length - 1)] || "";
        }

        const destList = toPane === "left" ? leftTabIds.value : rightTabIds.value;
        const insertAt = toIndex === undefined
            ? destList.length
            : Math.max(0, Math.min(destList.length, toIndex));
        destList.splice(insertAt, 0, sessionId);

        if (toPane === "left") {
            leftActiveId.value = sessionId;
        } else {
            rightActiveId.value = sessionId;
        }
        focusedPane.value = toPane;
        normalize();
        return true;
    }

    function openSession(sessionId: string, targetPane?: WorkbenchPane) {
        if (!sessionId) return { status: "noop" as const };

        if (leftTabIds.value.includes(sessionId)) {
            if (targetPane === "right") {
                if (leftTabIds.value.length <= 1) {
                    return { status: "already_sole_left" as const };
                }
                moveTabToPane(sessionId, "right");
                return { status: "moved" as const, pane: "right" as const };
            }
            leftActiveId.value = sessionId;
            focusedPane.value = "left";
            return { status: "activated" as const, pane: "left" as const };
        }

        if (rightTabIds.value.includes(sessionId)) {
            if (targetPane === "left") {
                moveTabToPane(sessionId, "left");
                return { status: "moved" as const, pane: "left" as const };
            }
            rightActiveId.value = sessionId;
            focusedPane.value = "right";
            return { status: "activated" as const, pane: "right" as const };
        }

        const requestedPane: WorkbenchPane = targetPane ?? (isSplit.value ? focusedPane.value : "left");
        const actualPane: WorkbenchPane =
            requestedPane === "right" && leftTabIds.value.length === 0 ? "left" : requestedPane;

        if (actualPane === "left") {
            leftTabIds.value.push(sessionId);
            leftActiveId.value = sessionId;
        } else {
            rightTabIds.value.push(sessionId);
            rightActiveId.value = sessionId;
        }
        focusedPane.value = actualPane;
        normalize();
        return { status: "opened" as const, pane: actualPane };
    }

    function closeOpenTab(sessionId: string): boolean {
        const source = paneOf(sessionId);
        if (!source) return allOpenTabIds.value.length > 0;
        const list = source === "left" ? leftTabIds.value : rightTabIds.value;
        const idx = list.indexOf(sessionId);
        if (idx >= 0) {
            list.splice(idx, 1);
            if (source === "left" && leftActiveId.value === sessionId) {
                leftActiveId.value = list[Math.min(idx, list.length - 1)] || "";
            } else if (source === "right" && rightActiveId.value === sessionId) {
                rightActiveId.value = list[Math.min(idx, list.length - 1)] || "";
            }
        }
        normalize();
        return allOpenTabIds.value.length > 0;
    }

    function splitRight(fallbackSessionId?: string) {
        if (isSplit.value) {
            focusedPane.value = "right";
            return { status: "already_split" as const };
        }
        if (leftTabIds.value.length >= 2) {
            const activeIdx = leftTabIds.value.indexOf(leftActiveId.value);
            const neighborIdx =
                activeIdx >= 0 && activeIdx + 1 < leftTabIds.value.length
                    ? activeIdx + 1
                    : Math.max(0, (activeIdx >= 0 ? activeIdx : 1) - 1);
            const movedId = leftTabIds.value[neighborIdx];
            if (movedId && movedId !== leftActiveId.value) {
                leftTabIds.value.splice(neighborIdx, 1);
                rightTabIds.value.push(movedId);
                rightActiveId.value = movedId;
                focusedPane.value = "right";
                normalize();
                return { status: "split" as const, sessionId: movedId };
            }
        }
        if (fallbackSessionId && fallbackSessionId !== leftActiveId.value) {
            rightTabIds.value.push(fallbackSessionId);
            rightActiveId.value = fallbackSessionId;
            focusedPane.value = "right";
            normalize();
            return { status: "split" as const, sessionId: fallbackSessionId };
        }
        return { status: "needs_new_draft" as const };
    }

    function closeSplit(keepPane: WorkbenchPane = "left") {
        if (!isSplit.value) return;
        const preferredActive = keepPane === "right" ? rightActiveId.value : leftActiveId.value;
        leftTabIds.value = [...leftTabIds.value, ...rightTabIds.value];
        rightTabIds.value = [];
        rightActiveId.value = "";
        leftActiveId.value = preferredActive;
        focusedPane.value = "left";
        normalize();
    }

    function reorderTab(pane: WorkbenchPane, fromIndex: number, toIndex: number): boolean {
        const list = pane === "left" ? leftTabIds.value : rightTabIds.value;
        if (
            fromIndex < 0 ||
            fromIndex >= list.length ||
            toIndex < 0 ||
            toIndex >= list.length ||
            fromIndex === toIndex
        ) {
            return false;
        }
        const [moved] = list.splice(fromIndex, 1);
        list.splice(toIndex, 0, moved);
        return true;
    }

    function swapPanes() {
        if (!isSplit.value) return;
        const nextLeft = rightTabIds.value;
        const nextRight = leftTabIds.value;
        const nextLeftActive = rightActiveId.value;
        const nextRightActive = leftActiveId.value;
        leftTabIds.value = nextLeft;
        rightTabIds.value = nextRight;
        leftActiveId.value = nextLeftActive;
        rightActiveId.value = nextRightActive;
        focusedPane.value = focusedPane.value === "left" ? "right" : "left";
        normalize();
    }

    function promoteSession(oldId: string, newId: string) {
        if (!oldId || !newId || oldId === newId) return;
        leftTabIds.value = leftTabIds.value.map((id) => (id === oldId ? newId : id));
        rightTabIds.value = rightTabIds.value.map((id) => (id === oldId ? newId : id));
        if (leftActiveId.value === oldId) leftActiveId.value = newId;
        if (rightActiveId.value === oldId) rightActiveId.value = newId;
        normalize();
    }

    function pruneDeleted(sessionId: string) {
        return closeOpenTab(sessionId);
    }

    function syncAvailable(validIds: ReadonlySet<string>, fallbackId?: string) {
        leftTabIds.value = leftTabIds.value.filter((id) => validIds.has(id));
        rightTabIds.value = rightTabIds.value.filter((id) => validIds.has(id));
        normalize();
        if (leftTabIds.value.length === 0 && fallbackId && validIds.has(fallbackId)) {
            openSession(fallbackId, "left");
        }
    }

    return {
        leftTabIds,
        rightTabIds,
        leftActiveId,
        rightActiveId,
        focusedPane,
        isSplit,
        activeSessionId,
        visibleSessionIds,
        allOpenTabIds,
        paneOf,
        focusPane,
        openSession,
        closeOpenTab,
        splitRight,
        closeSplit,
        moveTabToPane,
        reorderTab,
        swapPanes,
        promoteSession,
        pruneDeleted,
        syncAvailable,
    };
}
