<template>
    <aside aria-label="后台模型" @click.stop>
        <div class="models-head">
            <button type="button" @click="emit('back')" aria-label="返回聊天设置">
                <svg viewBox="0 0 20 20"><path d="m12 4-6 6 6 6"/></svg>
            </button>
            <strong>后台模型</strong>
            <button type="button" @click="emit('close')">完成</button>
        </div>
        <div class="models-intro">
            <template v-if="paused">已暂停，跟随 Agent。恢复后可继续用这些选择。</template>
            <template v-else>
                <span v-if="!count">未勾选时跟随 Agent。勾选模型可选中全部档位，也可以单点档位。</span>
                <span v-else>Dot 派发新任务时，只从勾选的模型和档位中选。用 ＋ 临时指定优先。</span>
                任务资料会发给所选平台。
            </template>
        </div>
        <input type="search" v-model.trim="query" class="models-search" placeholder="搜索模型或平台" aria-label="搜索模型或平台" />
        <div class="models-controls">
            <div role="group" aria-label="筛选模型">
                <button type="button" :aria-pressed="!selectedOnly" @click="selectedOnly = false">全部 {{ rows.length }}</button>
                <button type="button" :aria-pressed="selectedOnly" @click="selectedOnly = true">已选 {{ count }}</button>
            </div>
            <button v-if="count || paused" type="button" class="pause" @click="paused = !paused">{{ paused ? '恢复自选' : '暂停自选' }}</button>
        </div>
        <div v-if="error" class="models-error" role="alert">{{ error }} <button type="button" @click="load">刷新</button></div>
        <div class="models-list" :aria-busy="loading || !!saving">
            <div v-if="loading" role="status" class="models-empty">正在读取模型…</div>
            <div v-else-if="!filtered.length && !error" class="models-empty">
                {{ !rows.length ? '请先在模型管理里启用模型。' : selectedOnly && !count ? '还没有勾选模型。' : '没有匹配的模型。' }}
            </div>
            <div v-else v-for="row in filtered" :key="row.id" class="models-row" :data-model="row.id">
                <label :title="row.platform_name + ' · ' + row.name + (row.selected.length ? ' · 取消选择' : ' · 选择现有全部档位')">
                    <input type="checkbox" :checked="!!row.selected.length" :disabled="!!saving"
                        :aria-label="row.platform_name + ' · ' + row.name" @click.prevent="save(row, row.selected.length ? [] : row.effort_tiers)" />
                    <span>
                        <strong>{{ row.display_name || row.name }}</strong>
                        <small>{{ row.platform_name }}<template v-if="row.display_name && row.display_name !== row.name"> · {{ row.name }}</template></small>
                    </span>
                    <small v-if="saving === row.id" role="status">保存中</small>
                </label>
                <div class="models-tiers" v-if="row.effort_tiers.length > 1" role="group" :aria-label="row.name + ' 档位'">
                    <button v-for="tier in row.effort_tiers" :key="tier" type="button" :aria-pressed="row.selected.includes(tier)"
                        :disabled="!!saving" @click="toggleTier(row, tier)">{{ tier === "auto" ? "自动" : tier }}</button>
                </div>
            </div>
        </div>
    </aside>
</template>

<script setup lang="ts">
import { computed, ref } from "vue";
import type { DotModelOption, useDotModels } from "./useDotModels";

const props = defineProps<{ catalog: ReturnType<typeof useDotModels> }>();
const emit = defineEmits<{ back: []; close: [] }>();
const paused = defineModel<boolean>("paused", { required: true });
const { rows, count, loading, error, saving, load, save } = props.catalog;
const query = ref("");
const selectedOnly = ref(false);
const filtered = computed(() => {
    const needle = query.value.toLocaleLowerCase();
    return rows.value.filter(row => (!selectedOnly.value || row.selected.length)
        && [row.platform_name, row.name, row.display_name].some(s => s.toLocaleLowerCase().includes(needle)));
});

function toggleTier(row: DotModelOption, tier: string) {
    const next = row.selected.includes(tier) ? row.selected.filter(t => t !== tier) : [...row.selected, tier];
    void save(row, next);
}
</script>

<style scoped>
.models-head, .models-controls, .models-row label { display: flex; align-items: center; justify-content: space-between; }
.models-head strong, .models-row strong { font-weight: 550; }
button {
    appearance: none; border: 0; background: none; cursor: pointer; color: var(--dot-blue);
    font: inherit; padding: 4px 8px; border-radius: 8px;
}
button:hover { background: var(--dot-hover); }
button:focus-visible, input:focus-visible { outline: 2px solid var(--dot-blue); outline-offset: 1px; }
.models-head svg { display: block; width: 20px; height: 20px; fill: none; stroke: currentColor; stroke-width: 1.7; stroke-linecap: round; }
.models-intro, .models-empty { color: var(--dot-hint); font-size: 13px; margin: 8px 6px 12px; }
.models-search {
    width: 100%; background: var(--dot-hover); color: inherit; font: inherit; border: 0;
    border-radius: 10px; padding: 8px 12px; box-sizing: border-box;
}
.models-search::placeholder { color: var(--dot-hint); }
.models-controls { margin: 8px 0 4px; font-size: 13px; }
.models-controls [aria-pressed="false"] { color: var(--dot-hint); }
.models-controls [aria-pressed="true"] { background: var(--dot-hover); color: inherit; }
.models-error { color: var(--theme-error, #e9776d); font-size: 13px; padding: 4px; overflow-wrap: anywhere; }
.models-list { overflow-y: auto; min-height: 0; overscroll-behavior: contain; scrollbar-width: thin; }
.models-row { padding: 10px 6px; border-top: 1px solid var(--dot-hover); }
.models-row label { cursor: pointer; gap: 10px; }
.models-row label span { flex: 1; min-width: 0; }
.models-row input { margin: 0; width: 16px; height: 16px; accent-color: var(--dot-blue); cursor: pointer; }
.models-row strong, .models-row small { display: block; text-overflow: ellipsis; white-space: nowrap; overflow: hidden; }
.models-row small { font-size: 12px; color: var(--dot-hint); }
.models-tiers { display: flex; gap: 6px; padding-left: 26px; flex-wrap: wrap; margin-top: 7px; }
.models-tiers button { font-size: 12px; color: var(--dot-hint); border: 1px solid var(--dot-hover); max-width: 100%; overflow-wrap: anywhere; }
.models-tiers button[aria-pressed="true"] { color: var(--dot-blue); border-color: currentColor; background: color-mix(in srgb, var(--dot-blue) 10%, transparent); }
</style>
