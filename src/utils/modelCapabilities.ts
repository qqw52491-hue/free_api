export type ThinkingProtocolMode =
  | 'standard'
  | 'reasoning_effort'
  | 'reasoning_effort_max'
  | 'budget_tokens'
  | 'thinking_bool'
  | 'force_only'
  | 'custom';

export interface ThinkingProtocolOption {
  value: Exclude<ThinkingProtocolMode, 'custom'>;
  label: string;
  hint: string;
}

export const THINKING_PROTOCOL_OPTIONS: ThinkingProtocolOption[] = [
  {
    value: 'standard',
    label: '标准兼容（不附加思考参数）',
    hint: '按标准 Chat Completions 请求发送，不附加额外推理开关字段。',
  },
  {
    value: 'reasoning_effort',
    label: '推理档位字段（reasoning_effort: none ~ high）',
    hint: '通过 reasoning_effort 映射 off/low/medium/high 档位，并透传开关值。',
  },
  {
    value: 'reasoning_effort_max',
    label: '推理档位字段（reasoning_effort: low ~ max）',
    hint: '将推理深度映射为 low / high / max（默认 max），适用于含 max 档位的接口。',
  },
  {
    value: 'budget_tokens',
    label: '思考对象 + Token 预算（thinking + budget_tokens）',
    hint: '发送 thinking: { type: "enabled" | "disabled" } 并按档位映射 budget_tokens。',
  },
  {
    value: 'thinking_bool',
    label: '思考布尔开关（thinking: true / false）',
    hint: '使用布尔字段 thinking 控制是否开启深度思考。',
  },
  {
    value: 'force_only',
    label: '仅声明推理模型（无开关字段）',
    hint: '保持模型默认推理行为，不附加开关字段，可配合移除冲突采样参数。',
  },
];

export const PREVIEW_EFFORT_TIERS = ['auto', 'off', 'low', 'medium', 'high'] as const;
export type PreviewEffortTier = (typeof PREVIEW_EFFORT_TIERS)[number];

export const PURE_JSON_TIERS_TEMPLATE = JSON.stringify(
  {
    base: {},
    tiers: {
      auto: {},
      off: {},
      low: {},
      medium: {},
      high: {},
    },
    remove_fields: [],
  },
  null,
  2,
);

export type EffortTierKey = 'auto' | 'off' | 'low' | 'medium' | 'high' | 'default';

export const EFFORT_TIER_FIELDS: Array<{
  key: EffortTierKey;
  label: string;
  placeholder: string;
}> = [
  { key: 'auto', label: '自动 (auto)', placeholder: '可留空' },
  { key: 'off', label: '关闭 (off)', placeholder: '如 none' },
  { key: 'low', label: '低 (low)', placeholder: '如 low / 2048' },
  { key: 'medium', label: '中 (medium)', placeholder: '如 medium / 8192' },
  { key: 'high', label: '高 (high)', placeholder: '如 high / 32768' },
  { key: 'default', label: '兜底 (default)', placeholder: '未命中时默认值' },
];

export interface CapabilityFormState {
  valid: boolean;
  thinkingMode: ThinkingProtocolMode;
  removeSampling: boolean;
  forceEnabled: boolean;
  forceJsonOutput: boolean;
  hasExtraFields: boolean;
  switchField: string;
  enabledValue: string;
  disabledValue: string;
  effortField: string;
  effortMap: Record<EffortTierKey, string>;
}

const UI_EFFORT_MAP_KEYS: Array<Exclude<EffortTierKey, 'default'>> = [
  'auto',
  'off',
  'low',
  'medium',
  'high',
];

function emptyEffortMap(): Record<EffortTierKey, string> {
  return {
    auto: '',
    off: '',
    low: '',
    medium: '',
    high: '',
    default: '',
  };
}

export function formatCapabilityScalar(value: unknown): string {
  if (value === undefined) return '';
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  return JSON.stringify(value);
}

export function parseCapabilityScalar(input: string): unknown {
  const trimmed = input.trim();
  if (!trimmed) return undefined;
  if (trimmed === 'true') return true;
  if (trimmed === 'false') return false;
  if (/^-?\d+(\.\d+)?$/.test(trimmed)) return Number(trimmed);
  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      return JSON.parse(trimmed);
    } catch {
      return trimmed;
    }
  }
  return trimmed;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function isJsonObjectResponseFormat(value: unknown): boolean {
  if (!isPlainObject(value)) return false;
  const keys = Object.keys(value);
  return keys.length === 1 && value.type === 'json_object';
}

function exactStringMapMatches(
  value: unknown,
  expected: Record<string, string | number>,
): boolean {
  if (!isPlainObject(value)) return false;
  const actualKeys = Object.keys(value);
  const expectedKeys = Object.keys(expected);
  if (actualKeys.length !== expectedKeys.length) return false;
  return expectedKeys.every((key) => value[key] === expected[key]);
}

function sameKeys(obj: Record<string, unknown>, allowed: string[]): boolean {
  const keys = Object.keys(obj);
  return keys.length === allowed.length && allowed.every((key) => key in obj);
}

function detectThinkingMode(thinking: Record<string, unknown>): ThinkingProtocolMode {
  const core: Record<string, unknown> = {};
  for (const [key, val] of Object.entries(thinking)) {
    if (key !== 'remove_sampling_when_enabled' && key !== 'force_enabled') {
      core[key] = val;
    }
  }

  if (
    sameKeys(core, ['effort']) &&
    isPlainObject(core.effort) &&
    sameKeys(core.effort, ['field', 'map', 'default']) &&
    core.effort.field === 'reasoning_effort' &&
    core.effort.default === 'max' &&
    exactStringMapMatches(core.effort.map, {
      off: 'low',
      low: 'low',
      medium: 'high',
      high: 'max',
      max: 'max',
      auto: 'max',
    })
  ) {
    return 'reasoning_effort_max';
  }

  if (
    sameKeys(core, ['field', 'enabled_value', 'disabled_value', 'effort']) &&
    core.field === 'reasoning_effort' &&
    core.enabled_value === 'medium' &&
    core.disabled_value === 'none' &&
    isPlainObject(core.effort) &&
    sameKeys(core.effort, ['field', 'map']) &&
    core.effort.field === 'reasoning_effort' &&
    exactStringMapMatches(core.effort.map, {
      off: 'none',
      low: 'low',
      medium: 'medium',
      high: 'high',
    })
  ) {
    return 'reasoning_effort';
  }

  if (
    sameKeys(core, ['field', 'enabled_value', 'disabled_value', 'effort']) &&
    core.field === 'thinking' &&
    isPlainObject(core.enabled_value) &&
    sameKeys(core.enabled_value, ['type']) &&
    core.enabled_value.type === 'enabled' &&
    isPlainObject(core.disabled_value) &&
    sameKeys(core.disabled_value, ['type']) &&
    core.disabled_value.type === 'disabled' &&
    isPlainObject(core.effort) &&
    sameKeys(core.effort, ['field', 'map']) &&
    core.effort.field === 'budget_tokens' &&
    exactStringMapMatches(core.effort.map, {
      low: 2048,
      medium: 8192,
      high: 32768,
    })
  ) {
    return 'budget_tokens';
  }

  if (
    sameKeys(core, ['field', 'enabled_value', 'disabled_value']) &&
    core.field === 'thinking' &&
    core.enabled_value === true &&
    core.disabled_value === false
  ) {
    return 'thinking_bool';
  }

  if (Object.keys(core).length === 0 && thinking.force_enabled === true) {
    return 'force_only';
  }

  return 'custom';
}

export function parseCapabilityForm(rawJson: string): CapabilityFormState {
  const text = (rawJson || '').trim() || '{}';
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return {
      valid: false,
      thinkingMode: 'custom',
      removeSampling: false,
      forceEnabled: false,
      forceJsonOutput: false,
      hasExtraFields: false,
      switchField: '',
      enabledValue: '',
      disabledValue: '',
      effortField: '',
      effortMap: emptyEffortMap(),
    };
  }

  if (!isPlainObject(parsed)) {
    return {
      valid: false,
      thinkingMode: 'custom',
      removeSampling: false,
      forceEnabled: false,
      forceJsonOutput: false,
      hasExtraFields: false,
      switchField: '',
      enabledValue: '',
      disabledValue: '',
      effortField: '',
      effortMap: emptyEffortMap(),
    };
  }

  const forceJsonOutput = isJsonObjectResponseFormat(parsed.response_format);
  const topKeys = Object.keys(parsed);
  const hasUnknownTopKeys = topKeys.some((k) => k !== 'thinking' && k !== 'response_format');
  const hasNonStandardResponseFormat =
    parsed.response_format !== undefined && !forceJsonOutput;
  const hasExtraFields = hasUnknownTopKeys || hasNonStandardResponseFormat;

  const hasPureJsonPatchKeys =
    parsed.tiers !== undefined ||
    parsed.tier_options !== undefined ||
    parsed.base !== undefined ||
    parsed.remove_fields !== undefined ||
    parsed.max_tokens_field !== undefined;

  if (parsed.thinking === undefined) {
    return {
      valid: true,
      thinkingMode: hasPureJsonPatchKeys ? 'custom' : 'standard',
      removeSampling: false,
      forceEnabled: false,
      forceJsonOutput,
      hasExtraFields: hasExtraFields || hasPureJsonPatchKeys,
      switchField: '',
      enabledValue: '',
      disabledValue: '',
      effortField: '',
      effortMap: emptyEffortMap(),
    };
  }

  if (isPlainObject(parsed.thinking)) {
    const thinkingObj = parsed.thinking;
    const effortObj = isPlainObject(thinkingObj.effort) ? thinkingObj.effort : null;
    const rawMap = effortObj && isPlainObject(effortObj.map) ? effortObj.map : {};
    const effortMap = emptyEffortMap();
    for (const key of UI_EFFORT_MAP_KEYS) {
      effortMap[key] = formatCapabilityScalar(rawMap[key]);
    }
    const rawDefault =
      effortObj && effortObj.default !== undefined ? effortObj.default : rawMap.default;
    effortMap.default = formatCapabilityScalar(rawDefault);

    return {
      valid: true,
      thinkingMode: detectThinkingMode(thinkingObj),
      removeSampling: Boolean(thinkingObj.remove_sampling_when_enabled),
      forceEnabled: Boolean(thinkingObj.force_enabled),
      forceJsonOutput,
      hasExtraFields,
      switchField: typeof thinkingObj.field === 'string' ? thinkingObj.field : '',
      enabledValue: formatCapabilityScalar(thinkingObj.enabled_value),
      disabledValue: formatCapabilityScalar(thinkingObj.disabled_value),
      effortField:
        effortObj && typeof effortObj.field === 'string' ? effortObj.field : '',
      effortMap,
    };
  }

  return {
    valid: true,
    thinkingMode: 'custom',
    removeSampling: false,
    forceEnabled: false,
    forceJsonOutput,
    hasExtraFields,
    switchField: '',
    enabledValue: '',
    disabledValue: '',
    effortField: '',
    effortMap: emptyEffortMap(),
  };
}

export function defaultTogglesForMode(
  mode: Exclude<ThinkingProtocolMode, 'custom'>,
): { removeSampling: boolean; forceEnabled: boolean } {
  switch (mode) {
    case 'standard':
      return { removeSampling: false, forceEnabled: false };
    case 'reasoning_effort':
      return { removeSampling: true, forceEnabled: false };
    case 'reasoning_effort_max':
      return { removeSampling: true, forceEnabled: true };
    case 'budget_tokens':
      return { removeSampling: true, forceEnabled: false };
    case 'thinking_bool':
      return { removeSampling: false, forceEnabled: false };
    case 'force_only':
      return { removeSampling: true, forceEnabled: true };
  }
}

function parseExistingObject(rawJson: string): Record<string, unknown> {
  const trimmed = (rawJson || '').trim();
  if (!trimmed) return {};
  try {
    const parsed = JSON.parse(trimmed);
    if (isPlainObject(parsed)) {
      return { ...parsed };
    }
  } catch {
    return {};
  }
  return {};
}

function buildPresetThinking(
  mode: Exclude<ThinkingProtocolMode, 'standard' | 'custom'>,
  removeSampling: boolean,
  forceEnabled: boolean,
): Record<string, unknown> {
  switch (mode) {
    case 'reasoning_effort':
      return {
        field: 'reasoning_effort',
        enabled_value: 'medium',
        disabled_value: 'none',
        effort: {
          field: 'reasoning_effort',
          map: {
            off: 'none',
            low: 'low',
            medium: 'medium',
            high: 'high',
          },
        },
        ...(removeSampling ? { remove_sampling_when_enabled: true } : {}),
        ...(forceEnabled ? { force_enabled: true } : {}),
      };
    case 'reasoning_effort_max':
      return {
        ...(forceEnabled ? { force_enabled: true } : {}),
        ...(removeSampling ? { remove_sampling_when_enabled: true } : {}),
        effort: {
          field: 'reasoning_effort',
          map: {
            off: 'low',
            low: 'low',
            medium: 'high',
            high: 'max',
            max: 'max',
            auto: 'max',
          },
          default: 'max',
        },
      };
    case 'budget_tokens':
      return {
        field: 'thinking',
        enabled_value: { type: 'enabled' },
        disabled_value: { type: 'disabled' },
        effort: {
          field: 'budget_tokens',
          map: {
            low: 2048,
            medium: 8192,
            high: 32768,
          },
        },
        ...(removeSampling ? { remove_sampling_when_enabled: true } : {}),
        ...(forceEnabled ? { force_enabled: true } : {}),
      };
    case 'thinking_bool':
      return {
        field: 'thinking',
        enabled_value: true,
        disabled_value: false,
        ...(removeSampling ? { remove_sampling_when_enabled: true } : {}),
        ...(forceEnabled ? { force_enabled: true } : {}),
      };
    case 'force_only':
      return {
        force_enabled: true,
        ...(removeSampling ? { remove_sampling_when_enabled: true } : {}),
      };
  }
}

export function applyThinkingPreset(
  rawJson: string,
  mode: ThinkingProtocolMode,
): string {
  const next = parseExistingObject(rawJson);
  if (mode === 'standard') {
    delete next.thinking;
  } else if (mode === 'custom') {
    const hasCustomShape =
      isPlainObject(next.thinking) ||
      isPlainObject(next.tiers) ||
      isPlainObject(next.tier_options) ||
      isPlainObject(next.base) ||
      Array.isArray(next.remove_fields) ||
      typeof next.max_tokens_field === 'string';
    if (!hasCustomShape) {
      next.thinking = {
        effort: {
          field: 'reasoning_effort',
          map: {
            low: 'low',
            medium: 'medium',
            high: 'high',
          },
        },
      };
    }
  } else {
    const defaults = defaultTogglesForMode(mode);
    next.thinking = buildPresetThinking(mode, defaults.removeSampling, defaults.forceEnabled);
  }
  return Object.keys(next).length === 0 ? '{}' : JSON.stringify(next, null, 2);
}

export type SerializeCapabilityInput = Pick<
  CapabilityFormState,
  'thinkingMode' | 'removeSampling' | 'forceEnabled' | 'forceJsonOutput'
> &
  Partial<
    Pick<
      CapabilityFormState,
      'switchField' | 'enabledValue' | 'disabledValue' | 'effortField' | 'effortMap'
    >
  >;

export function serializeCapabilityForm(
  rawJson: string,
  form: SerializeCapabilityInput,
): string {
  const next = parseExistingObject(rawJson);
  const hasFieldProps =
    form.switchField !== undefined ||
    form.effortField !== undefined ||
    form.effortMap !== undefined;

  if (form.thinkingMode === 'standard') {
    delete next.thinking;
  } else if (hasFieldProps) {
    const existingThinking = isPlainObject(next.thinking) ? next.thinking : {};
    const nextThinking: Record<string, unknown> = {};
    for (const [key, val] of Object.entries(existingThinking)) {
      if (
        key !== 'field' &&
        key !== 'enabled_value' &&
        key !== 'disabled_value' &&
        key !== 'effort' &&
        key !== 'remove_sampling_when_enabled' &&
        key !== 'force_enabled'
      ) {
        nextThinking[key] = val;
      }
    }

    const switchField = (form.switchField ?? '').trim();
    if (switchField) {
      nextThinking.field = switchField;
      const enabledVal = parseCapabilityScalar(form.enabledValue ?? '');
      if (enabledVal !== undefined) {
        nextThinking.enabled_value = enabledVal;
      }
      const disabledVal = parseCapabilityScalar(form.disabledValue ?? '');
      if (disabledVal !== undefined) {
        nextThinking.disabled_value = disabledVal;
      }
    }

    if (form.removeSampling) {
      nextThinking.remove_sampling_when_enabled = true;
    }
    if (form.forceEnabled) {
      nextThinking.force_enabled = true;
    }

    const effortField = (form.effortField ?? '').trim();
    if (effortField) {
      const existingEffort = isPlainObject(existingThinking.effort)
        ? existingThinking.effort
        : {};
      const existingRawMap = isPlainObject(existingEffort.map)
        ? existingEffort.map
        : {};
      const map: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(existingRawMap)) {
        if (
          k !== 'default' &&
          !UI_EFFORT_MAP_KEYS.includes(k as Exclude<EffortTierKey, 'default'>)
        ) {
          map[k] = v;
        }
      }

      const tierMap = form.effortMap ?? emptyEffortMap();
      for (const key of UI_EFFORT_MAP_KEYS) {
        const val = parseCapabilityScalar(tierMap[key] ?? '');
        if (val !== undefined) {
          map[key] = val;
        }
      }

      const defaultVal = parseCapabilityScalar(tierMap.default ?? '');
      nextThinking.effort = {
        field: effortField,
        ...(Object.keys(map).length > 0 ? { map } : {}),
        ...(defaultVal !== undefined ? { default: defaultVal } : {}),
      };
    }

    if (Object.keys(nextThinking).length > 0 || isPlainObject(next.thinking)) {
      next.thinking = nextThinking;
    } else {
      delete next.thinking;
    }
  } else if (form.thinkingMode === 'custom') {
    if (isPlainObject(next.thinking)) {
      const updatedThinking: Record<string, unknown> = { ...next.thinking };
      if (form.removeSampling) {
        updatedThinking.remove_sampling_when_enabled = true;
      } else {
        delete updatedThinking.remove_sampling_when_enabled;
      }
      if (form.forceEnabled) {
        updatedThinking.force_enabled = true;
      } else {
        delete updatedThinking.force_enabled;
      }
      next.thinking = updatedThinking;
    }
  } else {
    next.thinking = buildPresetThinking(
      form.thinkingMode,
      form.removeSampling,
      form.forceEnabled,
    );
  }

  if (form.forceJsonOutput) {
    next.response_format = { type: 'json_object' };
  } else if (isJsonObjectResponseFormat(next.response_format)) {
    delete next.response_format;
  }

  return Object.keys(next).length === 0 ? '{}' : JSON.stringify(next, null, 2);
}

export function summarizeCapabilityForm(form: CapabilityFormState): string {
  if (!form.valid) return 'JSON 格式错误';
  const tags: string[] = [];
  switch (form.thinkingMode) {
    case 'standard':
      tags.push('标准兼容');
      break;
    case 'reasoning_effort':
      tags.push('reasoning_effort');
      break;
    case 'reasoning_effort_max':
      tags.push('reasoning_effort (max)');
      break;
    case 'budget_tokens':
      tags.push('budget_tokens');
      break;
    case 'thinking_bool':
      tags.push('thinking 布尔开关');
      break;
    case 'force_only':
      tags.push('声明推理');
      break;
    case 'custom':
      tags.push(form.hasExtraFields ? '纯 JSON 自定义' : '自定义配置');
      break;
  }
  if (form.thinkingMode !== 'standard' && form.removeSampling) {
    tags.push('去采样');
  }
  if (form.thinkingMode !== 'standard' && form.forceEnabled) {
    tags.push('强制思考');
  }
  if (form.forceJsonOutput) {
    tags.push('JSON 输出');
  }
  if (form.hasExtraFields && form.thinkingMode !== 'custom') {
    tags.push('含扩展字段');
  }
  return tags.join(' · ');
}

// Preserve existing controls and avoid shadowing a default tier with empty overrides.
export function addTierTemplate(raw: string): string {
  const current = JSON.parse(raw.trim() || '{}')
  if (!isPlainObject(current)) throw new Error('能力配置必须为 JSON 对象')
  const template = JSON.parse(PURE_JSON_TIERS_TEMPLATE)
  if (isPlainObject(current.tiers) && !('default' in current.tiers)) {
    current.tiers = { ...template.tiers, ...current.tiers }
  }
  return JSON.stringify({ ...template, ...current }, null, 2)
}

export interface ModelPreview {
  tiers: string[]
  warnings: string[]
  requests: Record<string, Record<string, unknown>>
  diagnostics: Record<string, {
    matched_tier: string | null
    matched_options: string | null
    normalization_applied: boolean
    token_fields: Record<string, unknown>
  }>
}
