import { computed, ref } from 'vue'
import { formatRequestJson, inspectProfile, isJsonObject } from '../utils/modelCapabilities'

// The full profile is the only saved draft. Keep the text of the current
// fragment separate so typing half an object never corrupts a sibling tier.
export function useModelProfileEditor(initial: string) {
  const raw = ref(initial)
  const profile = computed(() => inspectProfile(raw.value))
  const root = computed(() => profile.value.editable)
  const scope = ref('')
  const fragment = ref('')
  const currentTier = computed(() => scope.value.startsWith('tier:') ? scope.value.slice(5) : '')
  const tiers = computed(() => isJsonObject(root.value?.tiers) ? root.value.tiers : {})
  const options = computed(() => isJsonObject(root.value?.tier_options) ? root.value.tier_options : {})
  const names = computed(() => [...new Set([...Object.keys(tiers.value), ...Object.keys(options.value)])]
    .filter(key => key.trim() && (!Object.prototype.hasOwnProperty.call(tiers.value, key) || isJsonObject(tiers.value[key]))))
  const canEdit = computed(() => !!root.value &&
    (root.value.tiers === undefined || isJsonObject(root.value.tiers)) &&
    (root.value.tier_options === undefined || isJsonObject(root.value.tier_options)))
  const canEditBase = computed(() => root.value?.base === undefined || isJsonObject(root.value.base))
  const history = ref<Array<{ raw: string; label: string }>>([])
  const undoLabel = computed(() => history.value[history.value.length - 1]?.label)
  const fragmentError = computed(() => {
    if (!scope.value) return ''
    const part = inspectProfile(fragment.value)
    return part.error || (part.editable ? '' : '大整数请在完整 JSON 中填写，以保留原值')
  })
  const error = computed(() => profile.value.error || fragmentError.value)
  const text = computed({
    get: () => scope.value ? fragment.value : raw.value,
    set: (value: string) => {
      if (!scope.value) { raw.value = value; return }
      fragment.value = value
      const part = inspectProfile(value).editable
      if (!part || !root.value) return
      const patch = currentTier.value
        ? { tiers: { ...tiers.value, [currentTier.value]: part } }
        : { base: part }
      raw.value = formatRequestJson({ ...root.value, ...patch })
    },
  })

  function selectScope(next: string) {
    scope.value = next
    if (!next) { fragment.value = ''; return }
    const tier = currentTier.value
    const patch = tier ? (Object.prototype.hasOwnProperty.call(tiers.value, tier) ? tiers.value[tier] : {})
      : root.value?.base
    fragment.value = formatRequestJson(patch ?? {})
  }

  function replace(source: string, label: string) {
    if (source !== raw.value) history.value.push({ raw: raw.value, label })
    raw.value = source
    selectScope('')
  }

  function addTier(name: string) {
    if (!canEdit.value || error.value || !name.trim() || name === 'default'
      || Object.prototype.hasOwnProperty.call(tiers.value, name)
      || Object.prototype.hasOwnProperty.call(options.value, name)) return false
    replace(formatRequestJson({ ...root.value, tiers: { ...tiers.value, [name]: {} } }), '撤回新增')
    selectScope('tier:' + name)
    return true
  }

  function removeTier() {
    const key = currentTier.value
    if (!key || !canEdit.value || error.value) return
    const next = { ...root.value }
    for (const group of ['tiers', 'tier_options']) {
      const map = next[group]
      if (!isJsonObject(map) || !Object.prototype.hasOwnProperty.call(map, key)) continue
      const copy = { ...map }
      delete copy[key]
      if (Object.keys(copy).length) next[group] = copy
      else delete next[group]
    }
    replace(formatRequestJson(next), '撤回删除')
  }

  function undo() {
    const last = history.value.pop()
    if (last) raw.value = last.raw
    selectScope('')
  }

  function reset() {
    raw.value = initial
    history.value = []
    selectScope('')
  }

  return {
    raw, profile, text, error, fragmentError, scope, currentTier, names, canEdit, canEditBase,
    selectScope, replace, addTier, removeTier, undoLabel, undo, reset,
  }
}
