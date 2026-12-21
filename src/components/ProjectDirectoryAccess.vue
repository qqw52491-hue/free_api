<template>
  <section class="directory-access" aria-label="项目目录权限">
    <div class="directory-access-heading">
      <div><h3>{{ sessionId ? "当前对话 · 目录权限" : "附加目录权限" }}</h3><p>参考其他项目代码，或授权跨目录修改。</p></div>
      <div class="directory-access-actions">
        <button type="button" :disabled="busy || loading" :aria-expanded="workspacePickerOpen" @click="toggleWorkspacePicker">选择已有工作区</button>
        <button type="button" :disabled="busy || loading" @click="addDirectory">选择本机目录</button>
      </div>
    </div>
    <div v-if="workspacePickerOpen" class="workspace-picker" aria-label="已有工作区">
      <p class="directory-access-note">选择已登记的项目目录，添加后默认只读。</p>
      <p v-if="workspacesLoading" role="status" class="directory-access-note">正在加载已有工作区…</p>
      <p v-else-if="workspacesError" role="alert" class="directory-access-error">{{ workspacesError }} <button type="button" @click="loadWorkspaces">重试</button></p>
      <p v-else-if="!availableWorkspaces.length" class="directory-access-note">暂无其他已登记的工作区，可以使用“选择本机目录”。</p>
      <div v-else class="workspace-picker-list">
        <button v-for="workspace in availableWorkspaces" :key="workspace.id" type="button" class="workspace-picker-option" :disabled="busy || loading || isDirectoryAdded(workspace.root_path) || inherited.some(d => d.path === workspace.root_path)" @click="addWorkspace(workspace)">
          <span class="workspace-picker-title">{{ workspace.name }} <span v-if="isDirectoryAdded(workspace.root_path)">已添加</span><span v-else-if="inherited.some(d => d.path === workspace.root_path)">项目共享</span></span>
          <code :title="workspace.root_path">{{ workspace.root_path }}</code>
        </button>
      </div>
    </div>
    <div class="directory-access-row primary">
      <code :title="primaryPath">{{ primaryPath }}</code><span>{{ sessionId ? "会话工作区" : "主工作区" }} · 可读写</span>
    </div>
    <template v-if="sessionId && inherited.length">
      <div v-for="directory in inherited" :key="'shared:'+directory.path" class="directory-access-row">
        <code :title="directory.path">{{ directory.path }}</code>
        <small v-if="isDirectoryAdded(directory.path)">同路径已单独添加，按下方授权</small>
        <select v-else :value="inheritanceMode(directory.path)" :disabled="busy || loading"
          :aria-label="`${directory.path} 的项目共享权限`" @change="changeInheritance(directory.path, $event)">
          <option value="follow">跟随项目 · {{ directory.access === "read_write" ? "可读写" : "只读" }}</option>
          <option value="read_only">本对话只读</option>
          <option value="read_write">本对话可读写</option>
          <option value="exclude">本对话不继承此项{{ parentAccess(directory.path) }}</option>
        </select>
      </div>
      <p class="directory-access-note">以上设置只影响本对话，移动后不保留。取消继承仅移除这一项，上级目录的授权仍生效。</p>
    </template>
    <div v-for="directory in directories" :key="directory.path" class="directory-access-row">
      <code :title="directory.path">{{ directory.path }}</code>
      <small v-if="coveredByPrimary(directory.path)">已纳入主目录 · 可读写</small>
      <select v-else :value="directory.access" :disabled="busy || loading" :aria-label="`${directory.path} 的权限`" @change="changeAccess(directory.path, $event)">
        <option value="read_only">只读</option><option value="read_write">可读写</option>
      </select>
      <button type="button" :disabled="busy || loading" :aria-label="`移除 ${directory.path} 授权`" @click="removeDirectory(directory.path)">{{ inherited.some(d => d.path === directory.path) ? "恢复共享设置" : "移除" }}</button>
    </div>
    <p v-if="loading" class="directory-access-note">正在加载目录权限…</p>
    <p v-else-if="!directories.length && !error" class="directory-access-note">{{ inherited.length ? "暂无对话专属目录。" : "尚未添加参考目录，新增默认只读。" }}</p>
    <p class="directory-access-note">{{ sessionId ? "专属目录仅当前对话有效，重新打开后保留。" : "按项目保存，同一项目的对话共享。" }}运行中可调整。重叠目录以最深规则为准，主工作区始终可读写。移除只撤销授权，不删除磁盘文件。</p>
    <p class="directory-access-note">本地文件、搜索、看图按权限校验。Shell 的 cwd 仅接受可写目录；任意脚本与外部 MCP 不是只读沙箱，MCP 需服务端另行授权。</p>
    <div v-if="sessionId" class="move-section">
      <button type="button" :disabled="busy || loading || isRunning" :aria-expanded="moving" @click="toggleMove">
        {{ moving ? "取消移动" : "移动到其他项目" }}
      </button>
      <span v-if="isRunning" class="directory-access-note"> 任务结束后可移动</span>
      <div v-if="moving" class="workspace-picker">
        <p class="directory-access-note">保留聊天记录和对话专属授权，切换主目录和项目共享权限。原项目文件不搬迁，下一条消息开始新任务。</p>
        <p v-if="workspacesLoading" role="status">正在加载项目…</p>
        <p v-else-if="workspacesError" role="alert">{{ workspacesError }}</p>
        <p v-else-if="!availableWorkspaces.length" class="directory-access-note">暂无其他项目，请先在侧栏添加项目。</p>
        <template v-else>
          <select v-model="moveTarget" aria-label="目标项目" :disabled="busy">
            <option value="" disabled>选择目标项目</option>
            <option v-for="w in availableWorkspaces" :key="w.id" :value="w.id">{{ w.name }}</option>
          </select>
          <button type="button" :disabled="!destination || busy || isRunning" @click="moveSession">确认移动</button>
          <code v-if="destination">{{ destination.root_path }}</code>
        </template>
      </div>
    </div>
    <p v-if="error" role="alert" class="directory-access-error">{{ error }} <button v-if="!busy && !loading" type="button" @click="loadDirectories">重试加载</button></p>
    <p v-if="notice" role="status" class="directory-access-notice">{{ notice }}</p>
  </section>
</template>

<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

type DirectoryAccess = "read_only" | "read_write";
interface ProjectDirectory { path: string; access: DirectoryAccess }
interface AgentProject { id: string; name: string; root_path: string }
const props = defineProps<{ projectId?: string; rootPath?: string; sessionId?: string; isRunning?: boolean }>();
const emit = defineEmits<{ moved: [sessionId: string, projectId: string] }>();
const moving = ref(false);
const moveTarget = ref("");
interface SessionConfig {
  root_path: string;
  directories: ProjectDirectory[];
  inherited?: ProjectDirectory[];
  overrides?: Partial<Record<string, DirectoryAccess | null>>;
}
const inherited = ref<ProjectDirectory[]>([]);
const overrides = ref<NonNullable<SessionConfig["overrides"]>>({});
function applySessionConfig(config: SessionConfig) {
  primaryPath.value = config.root_path;
  directories.value = config.directories;
  inherited.value = config.inherited ?? [];
  overrides.value = config.overrides ?? {};
}
function inheritanceMode(path: string) {
  const access = overrides.value[path];
  return access === null ? "exclude" : access ?? "follow";
}
function parentAccess(path: string) {
  const separator = path.startsWith("/") ? "/" : "\\";
  const grants = new Map<string, DirectoryAccess>();
  for (const d of inherited.value) {
    const mode = inheritanceMode(d.path);
    if (mode !== "exclude") grants.set(d.path, mode === "follow" ? d.access : mode);
  }
  for (const d of directories.value) grants.set(d.path, d.access);
  const parent = [...grants.keys()].filter(p => path !== p && path.startsWith(p.endsWith(separator) ? p : p + separator))
    .sort((a,b) => b.length - a.length)[0];
  return parent ? (grants.get(parent) === "read_write" ? " · 上级可读写" : " · 上级只读") : "";
}
async function changeInheritance(path: string, event: Event) {
  const select = event.target as HTMLSelectElement;
  const version = generation;
  busy.value = true;
  error.value = notice.value = "";
  try {
    const config = await invoke<SessionConfig>("set_agent_session_inheritance", {
      sessionId: props.sessionId, projectId: props.projectId, path, mode: select.value,
    });
    if (version === generation) {
      applySessionConfig(config);
      notice.value = "已更新当前对话的共享目录设置。";
    }
  } catch (e) {
    if (version === generation) {
      select.value = inheritanceMode(path);
      error.value = `保存共享设置失败：${String(e)}`;
    }
  } finally { busy.value = false; }
}
const primaryPath = ref(props.rootPath || "");
function ownerParams() { return props.sessionId ? { sessionId: props.sessionId } : { projectId: props.projectId }; }
function mutationCommand(action: string) { return props.sessionId ? action.replace("_project_", "_session_") : action; }
const directories = ref<ProjectDirectory[]>([]);
const busy = ref(false);
const loading = ref(false);
const error = ref("");
const notice = ref("");
const workspacePickerOpen = ref(false);
const workspaces = ref<AgentProject[]>([]);
const workspacesLoading = ref(false);
const workspacesError = ref("");
const availableWorkspaces = computed(() => workspaces.value.filter(
  project => project.id !== props.projectId && project.root_path !== primaryPath.value,
));
const destination = computed(() => availableWorkspaces.value.find(w => w.id === moveTarget.value));
async function toggleMove() {
  workspacePickerOpen.value = false;
  moving.value = !moving.value;
  moveTarget.value = "";
  if (moving.value) await loadWorkspaces();
}
async function moveSession() {
  const sessionId = props.sessionId;
  const target = destination.value;
  if (!sessionId || !target || busy.value || props.isRunning || !moving.value) return;
  const version = generation;
  busy.value = true;
  error.value = notice.value = "";
  try {
    await invoke("move_agent_session_to_project", { sessionId, previousProjectId: props.projectId ?? null, projectId: target.id });
    emit("moved", sessionId, target.id);
  } catch (e) {
    if (version === generation) error.value = String(e);
  } finally { busy.value = false; }
}
let generation = 0;
let workspaceRequest = 0;

// A previous personal grant can be inside the new project after a move.
function coveredByPrimary(path: string) {
  const root = primaryPath.value;
  if (!props.sessionId || !props.projectId || !root) return false;
  const separator = root.includes("\\") && !root.startsWith("/") ? "\\" : "/";
  return path === root || path.startsWith(root.endsWith(separator) ? root : root + separator);
}

function isDirectoryAdded(path: string) {
  return directories.value.some(directory => directory.path === path);
}

async function loadWorkspaces() {
  const version = generation;
  const request = ++workspaceRequest;
  workspaces.value = [];
  workspacesLoading.value = true;
  workspacesError.value = "";
  try {
    const result = await invoke<AgentProject[]>("list_agent_projects");
    if (version === generation && request === workspaceRequest) workspaces.value = result;
  } catch (e) {
    if (version === generation && request === workspaceRequest) workspacesError.value = `加载已有工作区失败：${String(e)}`;
  } finally {
    if (version === generation && request === workspaceRequest) workspacesLoading.value = false;
  }
}

async function toggleWorkspacePicker() {
  moving.value = false;
  workspacePickerOpen.value = !workspacePickerOpen.value;
  if (workspacePickerOpen.value) await loadWorkspaces();
}

async function addWorkspace(workspace: AgentProject) {
  // 已授权的目录不能被默认只读的快捷添加意外降权。
  if (busy.value || loading.value || isDirectoryAdded(workspace.root_path) || inherited.value.some(d => d.path === workspace.root_path)) return;
  if (await mutate("set_agent_project_directory", { path: workspace.root_path, access: "read_only" })) {
    workspacePickerOpen.value = false;
  }
}

async function loadDirectories() {
  const version = ++generation;
  moving.value = false;
  inherited.value = [];
  overrides.value = {};
  const owner = ownerParams();
  primaryPath.value = props.rootPath || "";
  ++workspaceRequest;
  workspacePickerOpen.value = false;
  workspaces.value = [];
  workspacesLoading.value = false;
  workspacesError.value = "";
  directories.value = [];
  error.value = "";
  notice.value = "";
  loading.value = true;
  try {
    if (props.sessionId) {
      const config = await invoke<SessionConfig>("get_agent_session_directory_config", owner);
      if (version === generation) applySessionConfig(config);
    } else {
      const result = await invoke<ProjectDirectory[]>("list_agent_project_directories", owner);
      if (version === generation) directories.value = result;
    }
  } catch (e) {
    if (version === generation) error.value = `加载目录权限失败：${String(e)}`;
  } finally {
    if (version === generation) loading.value = false;
  }
}

async function mutate(action: string, params: Record<string, unknown>) {
  const version = generation;
  const owner = ownerParams();
  busy.value = true;
  error.value = "";
  notice.value = "";
  try {
    const result = await invoke<ProjectDirectory[]>(mutationCommand(action), { ...owner, ...params });
    if (version === generation) {
      directories.value = result;
      notice.value = "已保存。后续受控工具调用使用新权限，Agent 下一步骤刷新目录清单；不重置原任务和审查。已开始的操作不被中断。";
      return true;
    }
  } catch (e) {
    if (version === generation) error.value = `保存目录权限失败：${String(e)}`;
  } finally { busy.value = false; }
  return false;
}

async function addDirectory() {
  const version = generation;
  busy.value = true;
  error.value = "";
  try {
    const path = await open({ directory: true, multiple: false, title: "添加参考目录（默认只读）", defaultPath: props.sessionId ? undefined : primaryPath.value || undefined });
    if (typeof path === "string" && version === generation) {
      if (isDirectoryAdded(path)) {
        notice.value = "已添加该目录，保留原来的权限。";
        return;
      }
      if (inherited.value.some(d => d.path === path)) {
        notice.value = "该目录已在项目共享列表中，请直接调整本对话的共享设置。";
        return;
      }
      await mutate("set_agent_project_directory", { path, access: "read_only" });
    }
  } catch (e) {
    if (version === generation) error.value = `选择目录失败：${String(e)}`;
  } finally { busy.value = false; }
}

async function changeAccess(path: string, event: Event) {
  const select = event.target as HTMLSelectElement;
  const access = select.value as DirectoryAccess;
  await mutate("set_agent_project_directory", { path, access });
  // 原生 select 已提前改变值，保存失败时恢复服务端最后确认的权限。
  const saved = directories.value.find(directory => directory.path === path);
  if (saved) select.value = saved.access;
}
async function removeDirectory(path: string) { await mutate("remove_agent_project_directory", { path }); }
watch(() => [props.projectId, props.sessionId], loadDirectories, { immediate: true });
</script>

<style scoped>
.move-section { margin-top: 12px; }
.move-section .workspace-picker { margin-top: 8px; }
.move-section select { max-width: 64%; margin: 8px 8px 8px 0; }
.move-section code { display: block; overflow-wrap: anywhere; font-size: 12px; }
.directory-access-row span { white-space: nowrap; }
.directory-access { padding: 18px; border: 1px solid var(--border-color, #30333b); border-radius: 12px; background: var(--bg-secondary, #1b1d23); margin-bottom: 18px; }
.directory-access-heading { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 12px; margin-bottom: 12px; }
.directory-access-actions { display: flex; flex-wrap: wrap; gap: 8px; }
.workspace-picker { padding: 10px; margin-bottom: 12px; border: 1px solid var(--border-color, #30333b); border-radius: 8px; }
.workspace-picker-list { display: flex; flex-direction: column; gap: 6px; margin-top: 8px; max-height: 240px; overflow-y: auto; }
.workspace-picker-option { display: flex; flex-direction: column; gap: 4px; text-align: left; }
.workspace-picker-option:not(:disabled):hover { border-color: var(--text-secondary, #a1a5b3); }
.workspace-picker-option code { overflow-wrap: anywhere; color: var(--text-secondary, #a1a5b3); }
.workspace-picker-title { display: flex; justify-content: space-between; gap: 10px; }
.workspace-picker-title > span { color: var(--text-secondary, #a1a5b3); white-space: nowrap; }
h3 { margin: 0 0 5px; font-size: 14px; } p { margin: 0; }
.directory-access-heading p, .directory-access-note { font-size: 12px; color: var(--text-secondary, #a1a5b3); line-height: 1.6; }
.directory-access-row { display: flex; align-items: center; gap: 10px; padding: 8px 0; border-top: 1px solid var(--border-color, #30333b); font-size: 12px; }
.directory-access-row code { flex: 1; min-width: 0; overflow-wrap: anywhere; }
.primary span { color: var(--text-secondary, #a1a5b3); white-space: nowrap; }
button, select { border: 1px solid var(--border-color, #454955); border-radius: 6px; background: var(--bg-primary, #23262e); color: inherit; font-size: 12px; padding: 6px 9px; cursor: pointer; }
button:disabled, select:disabled { opacity: .5; cursor: default; }
.directory-access-note { margin-top: 8px; }
.directory-access-error { margin-top: 10px; font-size: 12px; color: var(--theme-status-danger, #f28b82); }
.directory-access-notice { margin-top: 10px; font-size: 12px; color: var(--theme-status-success, #70cba6); }
@media (max-width: 600px) { .directory-access-row { flex-wrap: wrap; } .directory-access-row code { flex-basis: 100%; } }
</style>
