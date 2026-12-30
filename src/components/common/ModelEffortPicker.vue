<template>
  <div v-if="tiers.length > 1" class="effort-segmented-wrap">
    <span class="effort-label">档位</span>
    <select v-if="useMenu" :value="modelValue" :disabled="disabled" aria-label="选择模型档位" :title="modelValue"
      @change="emit('update:modelValue', ($event.target as HTMLSelectElement).value)">
      <option v-for="tier in tiers" :key="tier" :value="tier">{{ tierLabel(tier, tiers) }}</option>
    </select>
    <div v-else class="effort-slider-group" role="group" aria-label="选择模型档位">
      <button v-for="tier in tiers" :key="tier" type="button" class="effort-step-btn"
        :class="{ active: modelValue === tier }" :title="tier" :aria-pressed="modelValue === tier"
        :disabled="disabled" @click="emit('update:modelValue', tier)">{{ tierLabel(tier, tiers) }}</button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { AgentModelOption } from '../agent/types'
import { tierLabel } from '../../utils/modelCapabilities'

const props = defineProps<{
  models?: AgentModelOption[]
  modelId?: string
  modelValue: string
  disabled?: boolean
}>()
const emit = defineEmits<{ 'update:modelValue': [tier: string] }>()
const tiers = computed(() => props.models?.find(m => m.id === props.modelId)?.effort_tiers ?? [])
const useMenu = computed(() => tiers.value.length > 5 || tiers.value.some(t => tierLabel(t).length > 5))
</script>

<style scoped>
.effort-segmented-wrap {
  display: inline-flex; align-items: center; min-width: 0; max-width: 100%; gap: 6px;
  color: var(--theme-text-muted, #71717a); font-size: 11px; font-weight: 550;
}
.effort-label { flex: none; }
.effort-slider-group, select {
  display: inline-flex; align-items: center; flex-wrap: wrap; gap: 2px;
  background: var(--theme-inset-bg, rgba(0, 0, 0, .4));
  border: 1px solid rgba(var(--theme-foreground-rgb), .10); border-radius: 7px; padding: 2px;
}
select {
  min-width: 0; max-width: 180px; padding-inline: 6px; height: 28px; cursor: pointer;
  color: var(--theme-text-primary); font-size: 12px; text-overflow: ellipsis;
}
option { color: var(--text-1); background: var(--bg-1); }
.effort-step-btn {
  min-width: 24px; min-height: 23px; padding: 2px 6px;
  font: inherit; font-size: 12px; line-height: 1.3;
  color: var(--theme-text-secondary); background: transparent;
  border: 0; border-radius: 5px; cursor: pointer;
}
.effort-step-btn:hover:enabled {
  color: var(--theme-text-primary); background: rgba(var(--theme-foreground-rgb), .08);
}
.effort-step-btn.active {
  color: var(--theme-text-primary); background: rgba(var(--highlight-rgb, 99, 102, 241), .3);
  box-shadow: inset 0 0 0 1px rgba(var(--highlight-rgb, 99, 102, 241), .45);
}
:disabled { cursor: not-allowed; opacity: .65; }
</style>
