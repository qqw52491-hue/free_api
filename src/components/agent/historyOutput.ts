import { invoke } from "@tauri-apps/api/core";
import type { AgentStepItem } from "./types";

// A preview and an inspector tab may open together. Keep the request and its
// result on this exact history row so late responses cannot replace another tab.
export async function loadHistoryOutput(step?: AgentStepItem | null) {
    const detail = step?.historyOutput;
    if (!detail || detail.loading || detail.value !== undefined) return;
    detail.loading = true;
    detail.error = undefined;
    const { sessionId, runId, seq, outputId } = detail;
    try {
        const value = await invoke<string>("get_session_step_output", { sessionId, runId, seq, outputId });
        if (typeof value !== "string") throw new Error("未收到步骤原文");
        detail.value = value;
    } catch (error) {
        detail.error = String(error);
    } finally {
        detail.loading = false;
    }
}
