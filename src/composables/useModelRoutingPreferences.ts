import { effectScope, ref, watch } from "vue";
import {
    DEFAULT_STATE_CARD_LEVEL,
    STATE_CARD_LEVELS,
    type AgentModelOption,
    type ModelRouting,
    type ReasoningEffort,
} from "../components/agent/types";

const STORAGE_KEY = "free-api.agent.model-routing.v1";

function migrateEffort(value: unknown, fallback: ReasoningEffort, legacy: boolean): ReasoningEffort {
    if (legacy) {
        if (value === "none") return "off";
        if (value === "max") return "high";
        if (value === "high") return "medium";
    }
    return typeof value === "string" && value.trim() ? value : fallback;
}

function loadPreferences(): ModelRouting {
    const defaults: ModelRouting = {
        reasoning_effort_version: 2,
        pro_reasoning_effort: "auto",
        flash_reasoning_effort: "auto",
        vision_reasoning_effort: "auto",
        state_card_level: DEFAULT_STATE_CARD_LEVEL,
        routing_mode: "rules",
        role_models: {},
        stage_review_committee: false,
        reviewer_backup_model: "",
    };
    try {
        const stored = JSON.parse(localStorage.getItem(STORAGE_KEY) || "{}") as Partial<ModelRouting> & { reasoning_effort?: unknown };
        const legacy = stored.reasoning_effort_version !== 2;
        const sharedEffort = migrateEffort(stored.reasoning_effort, "auto", legacy);
        return {
            reasoning_effort_version: 2,
            pro: typeof stored.pro === "string" ? stored.pro : undefined,
            flash: typeof stored.flash === "string" ? stored.flash : undefined,
            vision: typeof stored.vision === "string" ? stored.vision : undefined,
            pro_reasoning_effort: migrateEffort(stored.pro_reasoning_effort, sharedEffort, legacy),
            flash_reasoning_effort: migrateEffort(stored.flash_reasoning_effort, sharedEffort, legacy),
            vision_reasoning_effort: migrateEffort(stored.vision_reasoning_effort, sharedEffort, legacy),
            state_card_level: STATE_CARD_LEVELS.find(level => level.id === stored.state_card_level)?.id ?? defaults.state_card_level,
            routing_mode: stored.routing_mode === "scored" ? "scored" : "rules",
            role_models: stored.role_models && typeof stored.role_models === "object" && !Array.isArray(stored.role_models)
                ? Object.fromEntries(Object.entries(stored.role_models).filter(([, model]) => typeof model === "string"))
                : defaults.role_models,
            stage_reviewer_override: typeof stored.stage_reviewer_override === "string" ? stored.stage_reviewer_override : undefined,
            stage_review_committee: stored.stage_review_committee === true,
            stages: stored.stages && typeof stored.stages === "object" ? Object.fromEntries(
                (["plan", "plan_review", "stage_review", "final_review"] as const)
                    .filter(key => typeof stored.stages?.[key] === "boolean")
                    .map(key => [key, stored.stages?.[key]]),
            ) : undefined,
            reviewer_backup_model: typeof stored.reviewer_backup_model === "string" ? stored.reviewer_backup_model.trim() : "",
        };
    } catch {
        return defaults;
    }
}

const modelRouting = ref(loadPreferences());
// Preferences outlive the first panel that starts using them.
effectScope(true).run(() => {
    watch(modelRouting, (value) => {
        try { localStorage.setItem(STORAGE_KEY, JSON.stringify(value)); }
        catch { /* The open workspace can still share in-memory preferences. */ }
    }, { deep: true, flush: "sync" });
});

export function useModelRoutingPreferences() {
    return modelRouting;
}

// Only a known catalog entry can invalidate a saved tier. A missing model may
// have been disabled, so don't silently send an existing task to a different one.
export function reconcileModelTiers(routing: ModelRouting, models: AgentModelOption[] = []): ModelRouting {
    const next = { ...routing };
    for (const role of ["pro", "flash", "vision"] as const) {
        const field = `${role}_reasoning_effort` as const;
        const model = models.find(item => item.id === next[role]);
        if (!next[role] || (model && !model.effort_tiers?.includes(next[field]))) next[field] = "auto";
    }
    return next;
}

export function fillDefaultModelRoutes(models: AgentModelOption[]) {
    const first = models[0]?.id;
    if (!first) return;
    const current = modelRouting.value;
    const next = reconcileModelTiers({
        ...current,
        pro: current.pro ?? first,
        flash: current.flash ?? first,
        vision: current.vision ?? first,
    }, models);
    if ((["pro", "flash", "vision"] as const).some(role =>
        next[role] !== current[role] || next[`${role}_reasoning_effort`] !== current[`${role}_reasoning_effort`])) {
        modelRouting.value = next;
    }
}
