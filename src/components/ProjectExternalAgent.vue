<template>
  <section class="project-agent" aria-labelledby="project-external-agent-heading">
    <div class="project-agent-row">
      <div class="project-agent-copy">
        <h2 id="project-external-agent-heading">外部 Agent</h2>
        <p>勾选本项目可用的连接，再选一个默认连接。</p>
      </div>
      <div class="project-agent-actions">
        <button type="button" :disabled="saving" @click="$emit('manage')">管理连接</button>
      </div>
    </div>
    <fieldset v-if="loaded && visibleAgents.length" class="connection-selection" aria-label="本项目可用的外部 Agent" :disabled="saving">
      <div class="connection-list">
        <label v-for="agent in visibleAgents" :key="agent.id" class="connection">
          <input
            type="checkbox"
            :checked="selectedIds.includes(agent.id)"
            @change="toggle(agent.id, ($event.target as HTMLInputElement).checked)"
          />
          <span>{{ connectionLabel(agent) }}</span>
        </label>
      </div>
      <div class="project-agent-actions">
        <label v-if="selectedIds.length" class="default-connection">
          默认连接
          <select v-model="defaultId" @change="saved = false">
            <option v-for="agent in selectedAgents" :key="agent.id" :value="agent.id">{{ connectionLabel(agent) }}</option>
          </select>
        </label>
        <button type="button" class="save-selection" :disabled="!changed" @click="save">保存选择</button>
      </div>
    </fieldset>
    <p v-if="loading" class="project-agent-message" role="status">正在读取项目选择…</p>
    <div v-else-if="error" class="project-agent-error" role="alert">
      <p>{{ error }}</p>
      <button v-if="!loaded" type="button" @click="load">重试</button>
    </div>
    <p v-else-if="saving || saved" class="project-agent-message" role="status">{{ saving ? '正在保存选择…' : '已保存项目选择。' }}</p>
    <p v-else-if="loaded && !visibleAgents.length" class="project-agent-message">暂无可用连接，可以在「管理连接」里添加或启用。</p>
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { ExternalAgent } from "../types/externalAgent";

const props = defineProps<{ projectId: string; viewActive: boolean }>();
defineEmits<{ (event: "manage"): void }>();
const saving = defineModel<boolean>("saving", { required: true });
const agents = ref<ExternalAgent[]>([]);
interface ProjectAgentSelection {
  agent_ids: string[];
  default_agent_id: string | null;
}

const selectedIds = ref<string[]>([]);
const defaultId = ref("");
const persisted = ref<ProjectAgentSelection>({ agent_ids: [], default_agent_id: null });
const loading = ref(true);
const loaded = ref(false);
const saved = ref(false);
const error = ref("");
let loadGeneration = 0;

const visibleAgents = computed(() => agents.value.filter(agent => agent.enabled || persisted.value.agent_ids.includes(agent.id)));
const selectedAgents = computed(() => visibleAgents.value.filter(agent => selectedIds.value.includes(agent.id)));
const changed = computed(() =>
  (defaultId.value || null) !== persisted.value.default_agent_id
  || selectedIds.value.length !== persisted.value.agent_ids.length
  || selectedIds.value.some(id => !persisted.value.agent_ids.includes(id)),
);

function connectionLabel(agent: ExternalAgent) {
  const duplicate = visibleAgents.value.some(other => other.id !== agent.id && other.name === agent.name);
  return agent.name + (duplicate ? ` · ${agent.id.slice(0, 8)}` : "") + (agent.enabled ? "" : "（已停用）");
}

function toggle(id: string, checked: boolean) {
  if (checked) selectedIds.value = [...selectedIds.value, id];
  else selectedIds.value = selectedIds.value.filter(selected => selected !== id);
  if (!selectedIds.value.includes(defaultId.value)) {
    defaultId.value = (selectedAgents.value.find(agent => agent.enabled) ?? selectedAgents.value[0])?.id ?? "";
  }
  saved.value = false;
}

async function load() {
  const generation = ++loadGeneration;
  loading.value = true;
  loaded.value = false;
  error.value = "";
  saved.value = false;
  try {
    const [list, selection] = await Promise.all([
      invoke<ExternalAgent[]>("list_external_agents"),
      invoke<ProjectAgentSelection>("get_project_external_agents", { projectId: props.projectId }),
    ]);
    if (generation !== loadGeneration) return;
    agents.value = list;
    persisted.value = selection;
    selectedIds.value = selection.agent_ids;
    defaultId.value = selection.default_agent_id ?? "";
    loaded.value = true;
  } catch (cause) {
    if (generation === loadGeneration) error.value = `读取项目选择失败：${String(cause)}`;
  } finally {
    if (generation === loadGeneration) loading.value = false;
  }
}

async function save() {
  if (saving.value || !changed.value) return;
  const selection = { agent_ids: selectedIds.value, default_agent_id: defaultId.value || null };
  saving.value = true;
  error.value = "";
  saved.value = false;
  try {
    await invoke("set_project_external_agents", { projectId: props.projectId, selection });
    persisted.value = selection;
    saved.value = true;
  } catch (cause) {
    error.value = `保存项目选择失败：${String(cause)}`;
  } finally {
    saving.value = false;
  }
}

watch(() => props.viewActive, active => { if (active) void load(); }, { immediate: true });
onBeforeUnmount(() => {
  ++loadGeneration;
  if (saving.value) saving.value = false;
});
</script>

<style scoped>
.project-agent {
  padding: 12px 14px;
  border: 1px solid rgba(var(--theme-foreground-rgb, 255, 255, 255), .10);
  border-radius: 12px;
  background: var(--theme-bg-panel, #191c23);
  color: var(--theme-text-primary, #e6e8ef);
}
.project-agent-row, .project-agent-actions, .project-agent-error { display: flex; align-items: center; gap: 8px; }
.project-agent-row { justify-content: space-between; flex-wrap: wrap; gap: 10px 14px; }
.project-agent-copy { flex: 1 1 auto; }
.project-agent-actions { max-width: 100%; flex: 0 0 auto; flex-wrap: wrap; }
.project-agent-copy h2 { margin: 0 0 4px; font-size: 13px; }
.project-agent p { margin: 0; color: var(--theme-text-muted, #9399a8); font-size: 12px; line-height: 1.45; }
.project-agent select, .project-agent button {
  min-height: 34px;
  max-width: min(220px, 100%);
  padding: 5px 8px;
  color: inherit;
  font: inherit;
  font-size: 12px;
  white-space: nowrap;
  background: var(--theme-bg-base, #111318);
  border: 1px solid rgba(var(--theme-foreground-rgb, 255, 255, 255), .17);
  border-radius: 8px;
  cursor: pointer;
}
.connection-selection { padding: 0; margin: 10px 0 0; min-width: 0; border: 0; }
.connection-list { display: flex; flex-wrap: wrap; gap: 6px 14px; margin-bottom: 10px; }
.connection, .default-connection { display: inline-flex; align-items: center; gap: 6px; min-width: 0; font-size: 12px; }
.connection { cursor: pointer; }
.connection input { margin: 0; flex-shrink: 0; accent-color: var(--theme-status-accent, #a5b4fc); }
.connection span { overflow-wrap: anywhere; }
.default-connection select { min-width: 0; }
.project-agent .save-selection:not(:disabled) { border-color: var(--theme-status-accent, #a5b4fc); }
.project-agent button:hover:not(:disabled) { border-color: var(--theme-status-accent, #a5b4fc); }
.project-agent select:focus-visible, .project-agent button:focus-visible { outline: 2px solid #818cf8; outline-offset: 2px; }
.project-agent :disabled { opacity: .55; cursor: default; }
.project-agent p.project-agent-message, .project-agent-error { margin-top: 8px; }
.project-agent-error p { color: var(--theme-status-danger, #f2a2a2); overflow-wrap: anywhere; }
</style>
