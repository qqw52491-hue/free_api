<template>
    <div v-if="items.length" class="conversation-chips" aria-label="引用的对话">
        <span v-for="item in items" :key="item.session_id" class="conversation-chip">
            <button type="button" class="reference-open" :title="'查看对话 · ' + item.title + ' · ' + item.session_id"
                @click.stop="$emit('open', item)">
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 14a3 3 0 0 1-3 3H9l-5 4V6a3 3 0 0 1 3-3h10a3 3 0 0 1 3 3zM8 8h8M8 12h5"/></svg>
                <span>{{ item.title }}</span>
            </button>
            <button v-if="removable" type="button" class="reference-remove" :aria-label="'移除引用 ' + item.title"
                title="移除引用" @click.stop="$emit('remove', item.session_id)">×</button>
        </span>
    </div>
</template>

<script setup lang="ts">
import type { ConversationReference } from "./conversationReferences";
defineProps<{ items: ConversationReference[]; removable?: boolean }>();
defineEmits<{ open: [item: ConversationReference]; remove: [id: string] }>();
</script>

<style scoped>
.conversation-chips { display: flex; flex-wrap: wrap; gap: 6px; max-width: 100%; margin: 5px 0 8px; }
.conversation-chip {
    display: inline-flex; align-items: center; max-width: min(100%, 260px); border-radius: 8px;
    background: color-mix(in srgb, var(--v3-accent, #53ad99) 10%, transparent);
    border: 1px solid color-mix(in srgb, var(--v3-accent, #53ad99) 30%, transparent);
}
.conversation-chip button {
    background: transparent; border: 0; color: inherit; cursor: pointer; font: inherit;
    font-size: 12px; line-height: 18px; border-radius: 6px; padding: 4px 8px;
}
.conversation-chip button:hover { background: color-mix(in srgb, currentColor 8%, transparent); }
.reference-open { display: flex; align-items: center; min-width: 0; gap: 6px; }
.reference-open span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.reference-open svg { width: 14px; height: 14px; fill: none; stroke: currentColor; stroke-width: 1.7; flex: none; }
.conversation-chip .reference-remove { flex: none; font-size: 15px; opacity: .8; }
</style>
