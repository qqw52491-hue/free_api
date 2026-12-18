import type { AgentStepItem } from "./types";

// The terminal detail component already renders the formatted receipt, except
// when spawn_error takes precedence. Preserve distinct diagnostics and raw data.
export function inspectorOutput(step: AgentStepItem | null, formatted: string) {
    const raw = step?.rawResult ?? step?.result;
    const terminal = step?.view?.kind === "terminal" ? step.view : undefined;
    const displayed = terminal ? String(terminal.spawn_error || formatted || terminal.output_tail || "").trim() : "";
    const failed = step?.status === "failed";
    let error = "";
    if (raw && typeof raw === "object") {
        const data = raw as Record<string, unknown>;
        error = String(data.stderr || "").trim() || String(data.error || "").trim();
    } else if (failed && typeof raw === "string") {
        error = raw.trim();
    }
    if (failed && !error && !terminal) error = "工具调用执行异常，未返回标准成功信号。";
    if (displayed && (displayed === formatted.trim() || displayed === error)) error = "";
    return { error, expandOutput: !terminal && !error };
}
