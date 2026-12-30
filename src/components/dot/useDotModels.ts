import { computed, ref, shallowRef } from "vue";
import { invoke } from "@tauri-apps/api/core";

export interface DotModelOption {
    id: string;
    name: string;
    display_name: string;
    platform_name: string;
    effort_tiers: string[];
    selected: string[];
}

export function useDotModels() {
    const rows = shallowRef<DotModelOption[]>([]);
    const count = computed(() => rows.value.filter(row => row.selected.length).length);
    const loading = ref(false);
    const saving = ref("");
    const error = ref("");

    async function load() {
        if (loading.value || saving.value) return;
        loading.value = true;
        error.value = "";
        try {
            rows.value = await invoke<DotModelOption[]>("dot_work_models");
        } catch (e) {
            rows.value = [];
            error.value = String(e);
        } finally {
            loading.value = false;
        }
    }

    async function save(row: DotModelOption, tiers: string[]) {
        if (saving.value || loading.value) return;
        saving.value = row.id;
        error.value = "";
        try {
            await invoke("dot_set_work_model", { modelId: row.id, tiers });
            rows.value = rows.value.map(m => m.id === row.id ? { ...m, selected: tiers } : m);
        } catch (e) {
            error.value = String(e);
        } finally {
            saving.value = "";
        }
    }
    return { rows, count, loading, saving, error, load, save };
}
