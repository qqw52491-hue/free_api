export interface ConfigurableModel {
  id: string;
  name: string;
  display_name: string;
  max_tokens: number;
  context_window: number;
  provider_capabilities: string;
  request_timeout_secs?: number;
}

// Labels are presentation only. A configured name (including "max" or
// "none") is always passed to the backend verbatim.
function translatedTier(tier: string) {
  switch (tier) {
    case 'auto': return '默认'
    case 'off': return '关闭'
    case 'low': return '低'
    case 'medium': return '中'
    case 'high': return '高'
    default: return tier
  }
}

export function tierLabel(tier: string, available: readonly string[] = []) {
  const translated = translatedTier(tier)
  // A custom key such as “高” can coexist with “high” in the same profile.
  return translated !== tier && available.includes(translated) ? tier : translated
}

// Templates only seed the editor. Saved profiles (including legacy thinking
// maps and vendor extensions) never round-trip through a second form schema.
export const MODEL_REQUEST_TEMPLATES = [
  { id: 'auto', label: '仅基础参数', profile: {} },
  { id: 'json', label: '指定 JSON 输出', profile: { base: { response_format: { type: 'json_object' } } } },
  {
    id: 'json-no-effort', label: 'JSON 输出，不传推理档位',
    profile: {
      max_tokens_field: 'max_completion_tokens',
      response_format: { type: 'json_object' },
      remove_fields: ['temperature', 'top_p', 'reasoning_effort'],
    },
  },
  {
    id: 'effort', label: '按档位设置推理强度',
    profile: {
      max_tokens_field: 'max_completion_tokens',
      remove_fields: ['temperature', 'top_p'],
      tiers: {
        auto: { reasoning_effort: 'medium' },
        off: { reasoning_effort: 'none' },
        low: { reasoning_effort: 'low' },
        medium: { reasoning_effort: 'medium' },
        high: { reasoning_effort: 'high' },
      },
    },
  },
  {
    id: 'switch', label: '推理开关',
    profile: { tiers: { default: { thinking: true }, off: { thinking: false } } },
  },
  {
    id: 'budget', label: '按档位设置思考预算',
    profile: {
      tiers: {
        off: { thinking: { type: 'disabled' } },
        low: { thinking: { type: 'enabled', budget_tokens: 1024 } },
        default: { thinking: { type: 'enabled', budget_tokens: 4096 } },
        high: { thinking: { type: 'enabled', budget_tokens: 8192 } },
      },
      remove_fields: ['temperature', 'top_p'],
    },
  },
  {
    id: 'custom', label: '自定义档位示例',
    profile: {
      base: { temperature: 0.3 },
      tiers: {
        '快速': { max_tokens: 4096 },
        '深度': { reasoning_effort: 'high', max_tokens: 16384 },
      },
      tier_options: { '深度': { max_tokens_field: 'max_completion_tokens', remove_fields: ['temperature', 'top_p'] } },
    },
  },
] as const

// Short arrays and leaf objects (typically one tier) fit on a single line.
// Use the JSON encoder for every key and primitive, including escaped strings.
export function formatRequestJson(value: unknown, indent = ''): string {
  if (value === null || typeof value !== 'object') return JSON.stringify(value)
  const array = Array.isArray(value)
  const [open, close] = array ? ['[', ']'] : ['{', '}']
  const entries = Object.entries(value)
  if (!entries.length) return open + close
  const next = indent + '  '
  const parts = entries.map(([key, item]) =>
    (array ? '' : JSON.stringify(key) + ': ') + formatRequestJson(item, next))
  const row = parts.join(', ')
  if (indent && row.length <= 78 && !row.includes('\n')
    && (array || entries.every(([, item]) => item === null || typeof item !== 'object'))) {
    return array ? `[${row}]` : `{ ${row} }`
  }
  return open + '\n' + next + parts.join(',\n' + next) + '\n' + indent + close
}

type JsonObject = Record<string, unknown>

export function isJsonObject(value: unknown): value is JsonObject {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function inspectProfile(raw: string): { error: string; formatted: string; editable?: JsonObject } {
  const source = raw.trim() || '{}'
  try {
    // Don't rewrite a large integer (e.g. a 64-bit seed) through JS Number.
    let unsafeNumber = false
    const value = JSON.parse(source, (_, v) => {
      if (typeof v === 'number' && (!Number.isFinite(v) || (Number.isInteger(v) && !Number.isSafeInteger(v)))) {
        unsafeNumber = true
      }
      return v
    })
    if (isJsonObject(value)) {
      return unsafeNumber ? { error: '', formatted: source }
        : { error: '', formatted: formatRequestJson(value), editable: value }
    }
    return { error: '请求 JSON 须为对象，例如 {}', formatted: source }
  } catch (error) {
    const position = /position (\d+)/i.exec(String(error))
    if (position) {
      const lines = source.slice(0, Number(position[1])).split('\n')
      return { error: `JSON 格式错误，第 ${lines.length} 行第 ${lines[lines.length - 1].length + 1} 列`, formatted: source }
    }
    return { error: 'JSON 格式错误，请检查引号、逗号和括号', formatted: source }
  }
}

export interface ModelDiagnostics {
  endpoint_url: string
  method: string
  headers: Record<string, string>
  payload: Record<string, unknown>
  http_status: number | null
  upstream_status: number | null
  response_body: string
  raw_error: string | null
  latency_ms: number
  effort: string
}

export interface ModelTestResult {
  status: 'online' | 'offline'
  latency_ms: number
  message: string
  reply: string
  warnings: string[]
  diagnostics: ModelDiagnostics
}

export interface ModelPreview {
  request_timeout_secs: number
  http_timeout_secs: number
  call_budget_secs: number
  tiers: string[]
  warnings: string[]
  exact_json?: Record<string, string>
  requests: Record<string, Record<string, unknown>>
  diagnostics: Record<string, {
    matched_tier: string | null
    matched_options: string | null
    profile_applied: boolean
    token_fields: Record<string, unknown>
  }>
}
