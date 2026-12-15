<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'

interface KeyRow {
  number: number
  masked: string
  enabled: boolean
  calls: number
  active: number
  seconds: number
}
interface Usage {
  keys: KeyRow[]
  sessions: { id: string; title: string | null; last: number | null; bound: number | null }[]
  shared_seconds: number
  round_robin: boolean
}

const props = defineProps<{ platformId: string; name: string }>()
const dialog = ref<HTMLDialogElement>()
const data = ref<Usage>()
const error = ref('')
const query = ref('')
const selected = ref<number>()
const limit = ref(50)
const sessions = computed(() => {
  const term = query.value.trim().toLowerCase()
  return (data.value?.sessions ?? []).filter(s =>
    (selected.value == null || s.last === selected.value || s.bound === selected.value)
    && (!term || s.id.toLowerCase().includes(term) || s.title?.toLowerCase().includes(term)))
})
const total = computed(() => data.value?.keys.reduce((sum, key) => sum + key.calls, 0) ?? 0)
function remaining(seconds: number) {
  const mins = Math.floor(seconds / 60)
  return mins ? mins + ' 分 ' + seconds % 60 + ' 秒' : seconds + ' 秒'
}

let generation = 0
let timer: number | undefined
function stop() {
  generation++
  window.clearTimeout(timer)
}
async function refresh() {
  stop()
  const token = generation
  try {
    const snapshot = await invoke<Usage>('get_platform_key_usage', { platformId: props.platformId })
    if (token !== generation) return
    data.value = snapshot
    error.value = ''
  } catch (e) {
    if (token !== generation) return
    error.value = String(e)
    data.value = undefined
  }
  if (token === generation && dialog.value?.open) {
    const cooling = data.value?.shared_seconds || data.value?.keys.some(k => k.seconds)
    timer = window.setTimeout(refresh, cooling ? 1000 : 3000)
  }
}
function open() {
  query.value = ''
  selected.value = undefined
  limit.value = 50
  data.value = undefined
  error.value = ''
  dialog.value?.showModal()
  void refresh()
}
onBeforeUnmount(stop)
</script>

<template>
  <button class="btn btn-ghost btn-sm" type="button" @click="open" aria-haspopup="dialog">
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">
      <path d="M3 3v18h18M8 16v-5m5 5V5m5 11V8"/>
    </svg>
    Key 使用情况
  </button>
  <Teleport to="body">
    <dialog class="usage" ref="dialog" @close="stop" aria-labelledby="usage-title">
      <header>
        <h2 id="usage-title">{{ name }} · Key 使用情况</h2>
        <button class="btn btn-ghost btn-sm" type="button" @click="refresh">刷新</button>
        <button class="btn-icon" type="button" aria-label="关闭" @click="dialog?.close()">✕</button>
      </header>
      <p v-if="error" role="alert">读取失败 · {{ error }}</p>
      <p v-else-if="!data">正在读取使用情况…</p>
      <template v-else>
        <div class="summary">
          <strong>{{ total.toLocaleString() }} 次请求</strong>
          <span>{{ data.round_robin ? '逐次轮询' : '会话固定' }}</span>
          <span>本次启动以来 · 自动刷新</span>
        </div>
        <p v-if="data.shared_seconds" class="cool">整个平台正在冷却，剩余 {{ remaining(data.shared_seconds) }}</p>
        <div class="scroll">
          <table aria-label="各 Key 使用情况">
            <thead><tr><th>Key</th><th>调用次数</th><th>进行中</th><th>调度状态</th></tr></thead>
            <tbody>
              <tr v-for="k in data.keys" :key="k.number" :class="{ chosen: selected === k.number }">
                <td><button type="button" class="key" :aria-pressed="selected === k.number"
                  title="筛选对应会话" @click="selected = selected === k.number ? undefined : k.number; limit = 50">
                  #{{ k.number }} · {{ k.masked }}
                </button></td>
                <td>{{ k.calls.toLocaleString() }}</td><td>{{ k.active }}</td>
                <td>
                  <span v-if="!k.enabled">已禁用</span>
                  <span v-else-if="k.seconds || data.shared_seconds" class="cool">
                    {{ data.shared_seconds >= k.seconds ? '平台冷却' : '冷却' }} · {{ remaining(Math.max(k.seconds, data.shared_seconds)) }}
                  </span>
                  <span v-else class="ready">可用</span>
                </td>
              </tr>
            </tbody>
          </table>
          <p v-if="!data.keys.length">未配置 Key</p>
        </div>
        <p>按请求尝试计数，包含重试、检测和拉取模型。重复 Key 合并到首个编号，点击编号筛选会话。</p>
        <div class="filters">
          <h3>会话 · {{ sessions.length }}</h3>
          <button v-if="selected" class="btn btn-ghost btn-sm" type="button" @click="selected = undefined">Key #{{ selected }} ×</button>
          <input class="form-input" type="search" aria-label="搜索会话" placeholder="搜索会话标题或 ID" v-model="query" @input="limit = 50" />
        </div>
        <div class="scroll sessions">
          <table v-if="sessions.length" aria-label="会话使用的 Key">
            <thead><tr><th>会话</th><th>当前绑定</th><th>最近请求</th></tr></thead>
            <tbody>
              <tr v-for="s in sessions.slice(0, limit)" :key="s.id">
                <td><div class="title" :title="s.title || s.id">{{ s.title || '未命名会话' }}</div><code>{{ s.id }}</code></td>
                <td>{{ data.round_robin ? '逐次轮询' : s.bound ? '#' + s.bound : '无可用绑定' }}</td>
                <td>{{ s.last ? '#' + s.last : '已移除' }}</td>
              </tr>
            </tbody>
          </table>
          <p v-else>{{ query || selected ? '没有符合条件的会话' : '本次启动后，该平台还没有带会话 ID 的请求。' }}</p>
          <button v-if="sessions.length > limit" class="btn btn-ghost btn-sm" type="button" @click="limit += 50">显示更多</button>
        </div>
        <p>最近请求包含失败尝试。仅保留最近 8192 个会话，重启后清空统计和冷却状态。</p>
      </template>
    </dialog>
  </Teleport>
</template>

<style scoped>
.usage { margin: auto; width: min(760px, 94vw); max-height: 90vh; padding: 20px; background: var(--bg-1); border: 1px solid var(--border-2); border-radius: 16px; color: var(--text-1); font-size: 13px; box-shadow: var(--shadow-lg); }
.usage::backdrop { background: rgb(0 0 0 / 48%); }
header, .summary, .filters { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
h2 { font-size: 16px; margin-right: auto; overflow-wrap: anywhere; }
h3 { font-size: 14px; }
.summary, .filters { margin: 18px 0 10px; }
.summary span, p, code { color: var(--text-2); font-size: 12px; }
.filters input { margin-left: auto; width: min(250px, 100%); font-size: 13px; }
p { margin-top: 9px; line-height: 1.6; }
.scroll { overflow: auto; max-height: 26vh; border: 1px solid var(--border-1); border-radius: 10px; }
.sessions { max-height: 32vh; }
.scroll > p { margin: 16px; text-align: center; }
table { border-spacing: 0; width: 100%; text-align: left; font-variant-numeric: tabular-nums; white-space: nowrap; }
th, td { padding: 10px 12px; }
th { position: sticky; top: 0; background: var(--bg-2); color: var(--text-2); font-size: 12px; }
td { border-top: 1px solid var(--border-1); }
.key { font-family: monospace; color: var(--accent-light); cursor: pointer; background: none; border: none; }
.key:hover { text-decoration: underline; }
.chosen { background: var(--accent-glow); }
.title { max-width: min(380px, 45vw); overflow: hidden; text-overflow: ellipsis; margin-bottom: 3px; }
.ready { color: var(--theme-status-success, #34d399); }
.cool { color: var(--theme-status-warning, #fbbf24); }
</style>
