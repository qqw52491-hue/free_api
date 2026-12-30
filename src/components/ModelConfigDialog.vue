<template>
  <dialog ref="dialog" class="model-config-modal" aria-labelledby="model-config-title"
    :aria-busy="saving" @cancel.prevent="close" @click.self="close">
    <div class="config-shell">
      <header>
        <span class="model-mark" aria-hidden="true">
          <svg viewBox="0 0 24 24"><path d="m12 3 9 5-9 5-9-5 9-5zM3 12l9 5 9-5M3 16l9 5 9-5"/></svg>
        </span>
        <div class="identity">
          <h2 id="model-config-title" tabindex="-1" autofocus>模型配置</h2>
          <p :title="[platformName, model.name].filter(Boolean).join(' / ')">
            <span v-if="platformName">{{ platformName }}</span><code>{{ model.name }}</code>
          </p>
        </div>
        <button type="button" class="btn-icon" aria-label="关闭模型配置" :disabled="saving" @click="close">
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M6 18 18 6"/></svg>
        </button>
      </header>

      <nav role="tablist" aria-label="模型设置" @keydown="navigate">
        <button v-for="item in tabs" :id="'model-tab-' + item.id" :key="item.id"
          role="tab" type="button" :aria-selected="tab === item.id" :aria-controls="'model-panel-' + item.id"
          :tabindex="tab === item.id ? 0 : -1" @click="tab = item.id">
          {{ item.label }}
          <i v-if="(item.id === 'json' && profileError) || (item.id === 'basic' && (invalidLimit || invalidTimeout))" aria-label="有错误" />
        </button>
      </nav>

      <div class="panels" :inert="saving">
        <section v-show="tab === 'basic'" id="model-panel-basic" role="tabpanel" aria-labelledby="model-tab-basic">
          <div class="model-limits-grid model-identity-grid">
            <div class="field">
              <label for="model-display-name">显示名称</label>
              <input id="model-display-name" v-model="mForm.display_name" type="text"
                :placeholder="model.name" spellcheck="false" autocomplete="off" />
            </div>
            <div class="field">
              <div class="timeout-heading">
                <label for="request_timeout_secs">单次调用超时</label>
                <button v-if="mForm.request_timeout_secs !== ''" type="button" class="inline-link"
                  @click="mForm.request_timeout_secs = ''">恢复默认</button>
              </div>
              <div class="numeric">
                <input id="request_timeout_secs" v-model.number="mForm.request_timeout_secs"
                  type="number" step="1" min="0" max="4294967295" inputmode="numeric"
                  :disabled="model.request_timeout_secs === undefined"
                  :placeholder="model.request_timeout_secs === undefined ? '重启应用后可设置' : '跟随默认'"
                  :aria-invalid="invalidTimeout" aria-describedby="limits-help" />
                <span>秒</span>
              </div>
            </div>
          </div>
          <div class="model-limits-grid">
            <div v-for="limit in limits" :key="limit.key" class="field">
              <label :for="limit.key" :title="limit.hint">{{ limit.label }}</label>
              <div class="numeric">
                <input :id="limit.key" v-model.number="mForm[limit.key]" type="number" min="0" step="1"
                  inputmode="numeric" :placeholder="'默认 ' + limit.defaultValue"
                  :aria-invalid="invalidLimit?.key === limit.key" :aria-description="limit.hint" />
                <span>tokens</span>
              </div>
              <div class="quick-pills" role="group" :aria-label="limit.label + '快捷值'">
                <button v-for="[label, value] in limit.choices" :key="value" class="quick-pill" type="button"
                  :title="value.toLocaleString() + ' tokens'" :aria-pressed="mForm[limit.key] === value"
                  @click="mForm[limit.key] = value">{{ label }}</button>
              </div>
            </div>
          </div>
          <p class="limit-hint" id="limits-help">超时适用于本模型所有档位，含本轮重试和等待。留空沿用默认值。<br>
            上下文窗口决定何时压缩历史，最大输出限制回复长度。</p>
          <button class="profile-link" type="button" @click="tab = 'json'">
            <span>
              <strong>请求参数</strong>
              <small v-if="profileError">JSON 格式有误</small>
              <small v-else-if="profile.formatted === '{}'">仅基础参数</small>
              <small v-else :title="tierSummary">{{ tierSummary }}</small>
            </span>
            <span>编辑 JSON <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m9 6 6 6-6 6"/></svg></span>
          </button>
        </section>

        <section v-show="tab === 'json'" id="model-panel-json" role="tabpanel" aria-labelledby="model-tab-json">
          <div class="editor-tools">
            <div class="select-wrap">
              <select id="model-template" aria-label="常用模板" aria-describedby="template-hint"
                :disabled="!!fragmentError" @change="applyTemplate">
                <option value="" disabled selected>常用模板</option>
                <option v-for="item in MODEL_REQUEST_TEMPLATES" :key="item.id" :value="item.id">{{ item.label }}</option>
              </select>
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>
            </div>
            <p id="template-hint">模板会替换完整 JSON</p>
            <button v-if="undoLabel" type="button" :disabled="!!fragmentError" class="inline-link undo-template"
              @click="undo(); addingTier = false">{{ undoLabel }}</button>
            <button type="button" class="inline-link" :disabled="!!profileError"
              @click="editorText = inspectProfile(editorText).formatted">格式化</button>
          </div>
          <div v-if="addingTier" class="scope-tools">
            <input id="model-tier-name" ref="nameInput" v-model="newTierName" aria-label="新档位名称"
              spellcheck="false" autocomplete="off" placeholder="档位名称，例如 快速、max"
              @keydown.enter.prevent="createTier" @keydown.esc.prevent.stop="addingTier = false" />
            <button class="inline-link" type="button" :disabled="!newTierName.trim() || !!nameIssue" @click="createTier">添加</button>
            <button class="inline-link subtle" type="button" @click="addingTier = false">取消</button>
          </div>
          <div v-else class="scope-tools">
            <div class="select-wrap">
              <select id="model-edit-scope" :value="scope" aria-label="编辑范围" :disabled="!canEdit || !!fragmentError"
                @change="chooseScope(($event.target as HTMLSelectElement).value)">
                <option value="">完整 JSON</option>
                <option value="base" :disabled="!canEditBase">公共参数 · base</option>
                <option v-for="name in names" :key="name" :value="'tier:' + name">
                  {{ name === 'default' ? '兜底' : '档位' }} · {{ name }}
                </option>
              </select>
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>
            </div>
            <button v-if="fragmentError" type="button" class="inline-link" @click="selectScope(scope)">恢复有效内容</button>
            <template v-else>
              <button type="button" class="inline-link" :disabled="!canEdit" @click="startTier">＋ 新增档位</button>
              <button v-if="currentTier" type="button" class="inline-link subtle" title="删除本档及其 tier_options，可撤回"
                @click="removeTier">删除本档</button>
            </template>
          </div>
          <textarea id="model-raw-json" v-model="editorText" class="capability-json-input"
            aria-label="请求 JSON" aria-describedby="profile-help" :aria-invalid="!!profileError" :readonly="addingTier"
            spellcheck="false" autocorrect="off" autocapitalize="off" autocomplete="off" placeholder="{}" />
          <p v-if="addingTier" id="profile-help" role="status" :class="{ error: nameIssue }">
            {{ nameIssue || '名称会出现在模型选择器里。添加后直接填写这一档要发送的 JSON。' }}
          </p>
          <p v-else-if="!canEdit && !profileError" id="profile-help">{{ profile.editable
            ? '请先把 tiers 和 tier_options 写成对象，再单独编辑档位。'
            : '为保留大整数原值，请在这里直接编辑完整 JSON。' }}</p>
          <p v-else-if="scope" id="profile-help">只填{{ currentTier ? '本档' : '各档共用' }}要增加或覆盖的字段，支持嵌套 JSON。请勿粘贴整份请求。<br>
            <code>model</code>、<code>messages</code>、<code>stream</code> 由客户端填写。按档改输出字段或移除参数请用 <code>tier_options</code>。</p>
          <p v-else id="profile-help"><code>{}</code> 只发基础参数。公共字段写在 <code>base</code>，各档差异写在 <code>tiers</code>。<br>
            用 <code>remove_fields</code> 移除字段，<code>tier_options</code> 可按档设置。</p>
        </section>

        <section v-show="tab === 'preview'" id="model-panel-preview" role="tabpanel" aria-labelledby="model-tab-preview">
          <div class="preview-tiers" role="group" aria-label="预览请求档位">
            <button v-for="eff in previewData?.tiers ?? ['auto']" :key="eff" type="button"
              :aria-pressed="previewEffort === eff" :title="eff" @click="previewEffort = eff">
              {{ tierLabel(eff, previewData?.tiers) }}
            </button>
          </div>
          <button v-if="problem" type="button" class="inline-link" @click="tab = profileError ? 'json' : 'basic'">
            修正配置后再预览
          </button>
          <p v-else-if="previewError" class="error" role="alert">{{ previewError }}</p>
          <template v-else-if="previewData && previewInfo">
            <div class="preview-meta">
              <p>
                <span v-if="previewData.request_timeout_secs">超时 {{ previewData.request_timeout_secs }} 秒</span>
                <span v-else-if="previewData.call_budget_secs">默认调用预算 {{ previewData.call_budget_secs }} 秒</span>
                <span v-if="previewInfo.matched_tier">匹配 <code>tiers.{{ previewInfo.matched_tier }}</code></span>
                <span v-if="previewInfo.matched_options">匹配 <code>tier_options.{{ previewInfo.matched_options }}</code></span>
                <span>{{ previewInfo.profile_applied ? '已应用 JSON' : '基础参数' }}</span>
              </p>
              <button type="button" class="inline-link" @click="copyPreview">{{ copyStatus || '复制请求' }}</button>
            </div>
            <div v-if="previewData.warnings.length" class="preview-warnings">
              <p v-for="warning in previewData.warnings" :key="warning" class="warning">{{ warning }}</p>
            </div>
            <pre class="request-preview-pre" tabindex="0"><code>{{ requestText }}</code></pre>
            <div class="test-row">
              <div class="test-info" role="status" aria-live="polite">
                <p v-if="testError" class="error">{{ testError }}</p>
                <template v-else-if="testResult">
                  <p :class="testResult.status === 'online' ? 'success' : 'error'">
                    {{ testResult.message }} · {{ testResult.latency_ms }} ms
                  </p>
                  <p v-if="testResult.reply">回复 <code>{{ testResult.reply }}</code></p>
                  <p v-for="warning in testResult.warnings" :key="warning" class="warning">{{ warning }}</p>
                </template>
                <p v-else-if="pendingTier !== null">正在检测「{{ tierLabel(pendingTier, previewData?.tiers) }}」档…</p>
                <p v-else>预览在本地生成。检测会按当前草稿发送上方请求，可能消耗额度。</p>
              </div>
              <button type="button" class="test-tier" :disabled="pendingTier !== null || saving" @click="testDraft">
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 12h5l3-8 4 16 3-8h5"/></svg>
                {{ pendingTier !== null ? '检测中…' : '检测当前档位' }}
              </button>
            </div>
          </template>
          <p v-else role="status">正在生成预览…</p>
        </section>
      </div>

      <footer>
        <div class="feedback">
          <span v-if="problem || saveError" role="alert" class="error">{{ problem || saveError }}</span>
          <button v-if="dirty" type="button" class="inline-link" :disabled="saving" @click="restore">
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 10a8 8 0 1 1 1 7M4 4v6h6"/></svg>撤销修改
          </button>
        </div>
        <button type="button" class="btn btn-ghost" :disabled="saving" @click="close">取消</button>
        <button type="button" class="btn btn-primary" :disabled="saving || !!problem || addingTier" @click="save">
          {{ saving ? '保存中…' : '保存更改' }}
        </button>
      </footer>
    </div>
  </dialog>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { useModelProfileEditor } from '../composables/useModelProfileEditor'
import { copyPlainText } from '../utils/clipboard'
import { DEFAULT_MODEL_CONTEXT_WINDOW, DEFAULT_MODEL_MAX_TOKENS } from '../utils/modelConfigTransfer'
import {
  MODEL_REQUEST_TEMPLATES, tierLabel, inspectProfile, formatRequestJson,
  type ConfigurableModel, type ModelPreview, type ModelTestResult,
} from '../utils/modelCapabilities'

const props = defineProps<{ model: ConfigurableModel; platformName?: string }>()
const emit = defineEmits<{ close: []; saved: [model: ConfigurableModel, requestChanged: boolean] }>()

const tabs = [
  { id: 'basic', label: '基础设置' },
  { id: 'json', label: '请求 JSON' },
  { id: 'preview', label: '请求预览' },
] as const
type Tab = typeof tabs[number]['id']
const limits = [
  {
    key: 'context_window', label: '上下文窗口', defaultValue: DEFAULT_MODEL_CONTEXT_WINDOW,
    hint: '模型可容纳的上下文长度，也用于决定何时压缩历史。',
    choices: [['32K', 32768], ['64K', 65536], ['128K', 128000], ['200K', 200000], ['256K', DEFAULT_MODEL_CONTEXT_WINDOW], ['1M', 1048576]],
  },
  {
    key: 'max_tokens', label: '单次最大输出', defaultValue: DEFAULT_MODEL_MAX_TOKENS,
    hint: '单次请求允许模型生成的 token 数量。',
    choices: [['4K', 4096], ['8K', 8192], ['16K', DEFAULT_MODEL_MAX_TOKENS], ['32K', 32768], ['64K', 65536]],
  },
] as const
// The parent keys the dialog by model ID. Only a successful save updates the list.
const model = props.model
const initial = {
  display_name: model.display_name || model.name,
  request_timeout_secs: (model.request_timeout_secs || '') as number | '',
  max_tokens: model.max_tokens > 0 ? model.max_tokens : DEFAULT_MODEL_MAX_TOKENS,
  context_window: model.context_window > 0 ? model.context_window : DEFAULT_MODEL_CONTEXT_WINDOW,
}
const mForm = ref({ ...initial })
const initialProfile = inspectProfile(model.provider_capabilities || '{}').formatted
const {
  raw, profile, text: editorText, error: profileError, fragmentError, scope, currentTier, names, canEdit, canEditBase,
  selectScope, replace, addTier, removeTier, undoLabel, undo, reset,
} = useModelProfileEditor(initialProfile)
const tierSummary = computed(() => {
  const custom = names.value.filter(name => name !== 'default' && name !== 'auto')
  return custom.length ? '自定义档位 · ' + custom.join('、') : '自定义 JSON'
})
const addingTier = ref(false)
const nameInput = ref<HTMLInputElement>()
const newTierName = ref('')
const nameIssue = computed(() => {
  const name = newTierName.value.trim()
  if (name === 'default') return 'default 是未匹配时的兜底配置，请换一个名称。'
  if (names.value.includes(name) || Object.prototype.hasOwnProperty.call(profile.value.editable?.tiers ?? {}, name)) {
    return '档位名称已存在，请换一个名称。'
  }
  return ''
})
const dialog = ref<HTMLDialogElement>()
const tab = ref<Tab>(profileError.value ? 'json' : 'basic')
watch(tab, () => { addingTier.value = false })
const saving = ref(false)
const saveError = ref('')
const dirty = computed(() => !!fragmentError.value || raw.value !== initialProfile
  || JSON.stringify(mForm.value) !== JSON.stringify(initial))
const invalidLimit = computed(() => limits.find(({ key }) => {
  const value = mForm.value[key]
  return value && (!Number.isSafeInteger(value) || value < 0)
}))
const invalidTimeout = computed(() => {
  const seconds = mForm.value.request_timeout_secs
  return seconds !== '' && (!Number.isInteger(seconds) || seconds < 0 || seconds > 4294967295)
})
const problem = computed(() => {
  if (profileError.value) return profileError.value
  if (invalidLimit.value) return invalidLimit.value.label + '应为非负整数'
  if (invalidTimeout.value) return '超时应为非负整数秒，留空恢复默认'
  return ''
})

onMounted(() => dialog.value?.showModal())
onBeforeUnmount(() => {
  dialog.value?.close()
  window.clearTimeout(copyTimer)
})

function close() {
  if (!saving.value) emit('close')
}

function restore() {
  mForm.value = { ...initial }
  reset()
  addingTier.value = false
  previewEffort.value = 'auto'
  saveError.value = ''
}

function navigate(event: KeyboardEvent) {
  if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return
  event.preventDefault()
  const count = tabs.length
  const current = tabs.findIndex(t => t.id === tab.value)
  const offset = event.key === 'ArrowLeft' ? -1 : 1
  const index = event.key === 'Home' ? 0 : event.key === 'End' ? count - 1 : (current + offset + count) % count
  tab.value = tabs[index].id
  dialog.value?.querySelector<HTMLButtonElement>('#model-tab-' + tab.value)?.focus()
}

function applyTemplate(event: Event) {
  const select = event.target as HTMLSelectElement
  const choice = MODEL_REQUEST_TEMPLATES.find(item => item.id === select.value)
  select.value = ''
  if (!choice) return
  addingTier.value = false
  replace(formatRequestJson(choice.profile), '撤回模板')
}

function chooseScope(value: string) {
  selectScope(value)
  if (currentTier.value && currentTier.value !== 'default') previewEffort.value = currentTier.value
}

async function startTier() {
  newTierName.value = ''
  addingTier.value = true
  await nextTick()
  nameInput.value?.focus()
}

async function createTier(event: Event) {
  if ((event as KeyboardEvent).isComposing || !addTier(newTierName.value.trim())) return
  addingTier.value = false
  previewEffort.value = currentTier.value
  await nextTick()
  const input = dialog.value?.querySelector<HTMLTextAreaElement>('#model-raw-json')
  input?.focus()
  input?.setSelectionRange(1, 1)
}

// All three commands consume the same draft, including unsaved limit changes.
const draft = computed(() => ({
  providerCapabilities: raw.value.trim() || '{}',
  maxTokens: mForm.value.max_tokens || DEFAULT_MODEL_MAX_TOKENS,
  contextWindow: mForm.value.context_window || DEFAULT_MODEL_CONTEXT_WINDOW,
  requestTimeoutSecs: mForm.value.request_timeout_secs || 0,
}))
const previewEffort = ref('auto')
const previewData = ref<ModelPreview>()
const previewError = ref('')
const previewInfo = computed(() => previewData.value?.diagnostics[previewEffort.value])
const requestText = computed(() => {
  const data = previewData.value
  if (!data) return ''
  const exact = data.exact_json?.[previewEffort.value]
  return typeof exact === 'string' ? exact : formatRequestJson(data.requests[previewEffort.value])
})
watch(() => tab.value === 'preview' && !problem.value ? { id: props.model.id, ...draft.value } : null,
  (input, _, onCleanup) => {
    previewData.value = undefined
    previewError.value = ''
    if (!input?.id) return
    let current = true
    const timer = window.setTimeout(async () => {
      try {
        const result = await invoke<ModelPreview>('preview_model_request', input)
        if (!current) return
        if (!result.tiers.includes(previewEffort.value)) previewEffort.value = 'auto'
        previewData.value = result
      } catch (error) {
        if (current) previewError.value = String(error)
      }
    }, 180)
    onCleanup(() => { current = false; window.clearTimeout(timer) })
  })

const copyStatus = ref('')
let copyTimer: number | undefined
watch(requestText, () => { copyStatus.value = '' })
async function copyPreview() {
  const text = requestText.value
  const copied = await copyPlainText(text)
  if (text !== requestText.value) return
  copyStatus.value = copied ? '已复制' : '请手动复制'
  window.clearTimeout(copyTimer)
  copyTimer = window.setTimeout(() => { copyStatus.value = '' }, 1800)
}

// Keep results for other tiers of this exact draft. Never attach a late
// provider reply to new settings or to whichever tier is now selected.
const pendingTier = ref<string | null>(null)
const checks = ref(new Map<string, { result?: ModelTestResult; error?: string }>())
const testResult = computed(() => checks.value.get(previewEffort.value)?.result)
const testError = computed(() => checks.value.get(previewEffort.value)?.error)
watch(draft, () => checks.value.clear())
async function testDraft() {
  if (pendingTier.value !== null || saving.value || problem.value || !previewInfo.value) return
  const effort = previewEffort.value
  const snapshot = draft.value
  pendingTier.value = effort
  checks.value.delete(effort)
  try {
    const result = await invoke<ModelTestResult>('test_model', { modelId: model.id, effort, draft: snapshot })
    if (snapshot === draft.value) checks.value.set(effort, { result })
  } catch (error) {
    if (snapshot === draft.value) checks.value.set(effort, { error: String(error) })
  } finally {
    pendingTier.value = null
  }
}

async function save() {
  if (saving.value || problem.value || addingTier.value) return
  const request = draft.value
  const displayName = mForm.value.display_name
  saving.value = true
  saveError.value = ''
  try {
    const changed = await invoke<boolean>('update_model', { id: model.id, displayName, ...request })
    emit('saved', {
      id: model.id, name: model.name, display_name: displayName,
      max_tokens: request.maxTokens, context_window: request.contextWindow,
      provider_capabilities: request.providerCapabilities,
      request_timeout_secs: model.request_timeout_secs === undefined ? undefined : request.requestTimeoutSecs,
    }, changed)
  } catch (error) {
    saveError.value = '保存失败，' + String(error)
  } finally {
    saving.value = false
  }
}
</script>

<style scoped src="./model-config-dialog.css"></style>
