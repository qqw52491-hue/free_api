import { inject, type InjectionKey } from "vue";
import type { AgentModelOption, AgentWorkerItem } from "./types";

type ModelLabel = (...values: unknown[]) => string;
const emptyCatalog = new Map<string, AgentModelOption>();
const modelIdPattern = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
function reference(value: unknown): string {
    return typeof value === "string" ? value.trim() : "";
}

export function resolveExecutionModelLabel(models: ReadonlyMap<string, Pick<AgentModelOption, "name" | "display_name">>, ...values: unknown[]): string {
    let hasId = false;
    for (const value of values) {
        const raw = reference(value);
        if (!raw) continue;
        const model = models.get(raw);
        if (model) {
            for (const name of [model.display_name, model.name]) {
                const label = reference(name);
                if (label && !modelIdPattern.test(label)) return label;
            }
            hasId = true;
        } else if (!modelIdPattern.test(raw)) {
            // Already a provider model name. Keep its full namespace and version.
            return raw;
        } else {
            hasId = true;
        }
    }
    return hasId ? "未记录模型名称" : "";
}

export const executionModelLabelKey: InjectionKey<ModelLabel> = Symbol("executionModelLabel");
export function useExecutionModelLabel(): ModelLabel {
    return inject(executionModelLabelKey, (...values: unknown[]) => resolveExecutionModelLabel(emptyCatalog, ...values));
}

export function workerModelReferences(worker?: AgentWorkerItem | null): unknown[] {
    return [worker?.extra?.reportedModel, worker?.extra?.model, worker?.model];
}

export function executionModelId(...values: unknown[]): string {
    return values.map(reference).find(value => modelIdPattern.test(value)) || "";
}
