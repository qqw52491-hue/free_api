<template>
    <div class="resources-pane-inner">
        <div class="resources-heading">
            <div>
                <h3>任务资源</h3>
                <p>当前会话的持久化数据。</p>
            </div>
            <button type="button" :disabled="isResourcesLoading" @click="$emit('refresh-resources')">
                {{ isResourcesLoading ? '刷新中' : '刷新' }}
            </button>
        </div>
        <p v-if="resourceLoadError" class="resource-error">{{ resourceLoadError }}</p>
        <p v-else-if="!resources.length && !isResourcesLoading" class="resource-placeholder">
            任务产生的文件、表格和中间数据会显示在这里。
        </p>
        <article v-for="resource in resources" :key="resource.resourceId" class="resource-row">
            <span>{{ resource.kind }}</span>
            <h4>{{ resource.label }}</h4>
            <p>{{ resource.summary || '暂无摘要。' }}</p>
            <footer>
                <small v-if="resource.rowCount !== undefined">{{ formatNumber(Number(resource.rowCount)) }} 条记录</small>
                <button type="button" @click="$emit('preview-resource', resource)">查看记录</button>
            </footer>
        </article>
    </div>
</template>

<script setup lang="ts">
import { formatNumber } from "./format";
import type { AgentTaskResource } from "./types";

defineProps<{
    resources: AgentTaskResource[];
    isResourcesLoading: boolean;
    resourceLoadError: string;
}>();

defineEmits<{
    "refresh-resources": [];
    "preview-resource": [resource: AgentTaskResource];
}>();
</script>

<style scoped>
.resources-heading { display: flex; align-items: flex-start; justify-content: space-between; gap: 8px; }
.resources-heading h3 { margin: 0; color: var(--theme-text-primary, #f4f4f5); font-size: var(--agent-body, 14px); font-weight: 650; }
.resources-heading p { margin: 3px 0 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); }
.resources-heading button, .resource-row button { border: 1px solid rgba(var(--theme-foreground-rgb), 0.12); border-radius: 5px; padding: 4px 8px; color: var(--theme-text-primary, #d4d4d8); cursor: pointer; background: var(--theme-bg-raised, #27272a); font: inherit; font-size: var(--agent-caption, 12px); }
.resources-heading button:hover, .resource-row button:hover { background: var(--theme-bg-muted, #3f3f46); color: var(--theme-text-primary, #fff); }
.resources-heading button:disabled { cursor: wait; opacity: .55; }
.resource-error { color: var(--theme-status-danger, #ff4757); font-size: var(--agent-secondary, 13px); line-height: 1.6; }
.resource-placeholder { padding: 22px 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-secondary, 13px); line-height: 1.7; }
.resource-row { margin-top: 10px; padding: 10px; border: 1px solid rgba(var(--theme-foreground-rgb), 0.08); border-radius: 7px; background: var(--theme-bg-panel, #1f1f23); }
.resource-row > span { color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); font-weight: 700; }
.resource-row h4 { margin: 4px 0 3px; color: var(--theme-text-primary, #f4f4f5); font-size: var(--agent-body, 14px); font-weight: 600; }
.resource-row p { margin: 0; color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); line-height: 1.5; }
.resource-row footer { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-top: 8px; }
.resource-row small { color: var(--theme-text-secondary, #a1a1aa); font-size: var(--agent-caption, 12px); }
</style>
