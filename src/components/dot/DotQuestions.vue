<template>
    <div v-if="visible" class="dot-questions" @click.stop>
        <button type="button" class="ask-notice" :aria-expanded="expanded" @click="emit('toggle')">
            <i></i>
            <strong aria-live="polite">{{ label }}</strong>
            <span>{{ preview }}</span>
            <svg viewBox="0 0 16 16"><path d="m4 10 4-4 4 4"/></svg>
        </button>
        <aside v-if="expanded" class="ask-panel" aria-label="后台待答">
            <header>
                <strong>{{ selected ? '回答后台问题' : '等你处理' }}</strong>
                <button type="button" @click="emit('close')">收起</button>
            </header>
            <article v-for="item in selected ? [selected] : pending" :key="item.key">
                <button type="button" class="ask-open" @click="emit('open', item.work)">
                    <span>{{ item.question?.child ? '子 Agent · ' : '' }}{{ workName(item.work) }}</span>
                    打开工作
                </button>
                <p v-if="item.question?.question">{{ item.question.question }}</p>
                <template v-if="selected">
                    <textarea ref="editor" v-model="draft" rows="2" aria-label="回答后台问题"
                        :placeholder="item.question?.child ? '只发给这个子 Agent…' : '只发给这项工作…'"
                        :readonly="sending || !!failure || !current" />
                    <p v-if="failure || (!sending && !current)" role="alert">
                        {{ failure || '原问题已处理或已更换，草稿未发送。' }}
                    </p>
                    <div class="ask-actions">
                        <button type="button" :disabled="sending" @click="reset">取消</button>
                        <button type="button" class="ask-submit" :disabled="!canSubmit" @click="submit">
                            {{ sending ? '发送中…' : '发送回答' }}
                        </button>
                    </div>
                </template>
                <button v-else-if="canReply(item)" type="button" class="ask-reply" @click="select(item)">在这里回答</button>
            </article>
        </aside>
    </div>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, shallowRef, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { workName, type DotQuestion, type DotWork } from "./useDotThread";

const props = defineProps<{ works: DotWork[]; expanded: boolean }>();
const emit = defineEmits<{ toggle: []; close: []; open: [work: DotWork]; refresh: [] }>();
interface Item { key: string; work: DotWork; question?: DotQuestion }
const waiting = computed(() => props.works.filter(w => w.status === "waiting_human").flatMap(work => {
    const questions = work.questions?.length ? work.questions : [undefined];
    return questions.map(question => ({
        key: JSON.stringify([work.work_id, work.run_id, question?.session_id, question?.run_id, question?.wait_id]),
        work, question,
    }));
}));
function canReply({ question: q }: Item) {
    return q?.can_reply === true && !!(q.session_id && q.run_id && q.wait_id && q.question);
}
// The reply may arrive before the snapshot drops the question. Never let
// a repeated click resubmit a wait that the host has already accepted.
const answered = ref(new Set<string>());
watch(waiting, rows => {
    for (const key of answered.value) if (!rows.some(item => item.key === key)) answered.value.delete(key);
});
const pending = computed(() => waiting.value.filter(item => !answered.value.has(item.key)));
const selected = shallowRef<Item>();
const draft = ref("");
const editor = ref<HTMLTextAreaElement[]>([]);
const sending = ref(false);
const failure = ref("");
const current = computed(() => pending.value.some(item => item.key === selected.value?.key && canReply(item)));
const canSubmit = computed(() => current.value && !sending.value && !failure.value && !!draft.value.trim());
const visible = computed(() => !!selected.value || !!pending.value.length);
watch(visible, show => { if (!show && props.expanded) emit("close"); });
const label = computed(() => {
    if (failure.value) return "请核对回答";
    if (selected.value) return current.value || sending.value ? "正在回答" : "问题已更新";
    if (pending.value.length > 1) return pending.value.length + " 项待处理";
    return pending.value[0]?.question?.child ? "子 Agent 等你回答" : "后台等你处理";
});
const preview = computed(() => {
    const item = selected.value ?? pending.value[0];
    return item.question?.question || workName(item.work);
});

async function select(item: Item) {
    selected.value = item;
    await nextTick();
    editor.value[0]?.focus();
}
function reset() {
    selected.value = undefined;
    draft.value = failure.value = "";
}
async function submit() {
    // Use the exact question the user picked. The chat composer and Work
    // supplement have separate drafts, including when a wait expires.
    const target = selected.value;
    if (!target?.question || !canSubmit.value) return;
    const { session_id, run_id, wait_id } = target.question;
    sending.value = true;
    failure.value = "";
    try {
        await invoke("send_human_intervention", {
            sessionId: session_id, runId: run_id, waitId: wait_id, message: draft.value.trim(),
        });
        answered.value.add(target.key);
        reset();
    } catch (e) {
        failure.value = String(e) + "。请打开工作核对。";
    } finally {
        sending.value = false;
        emit("refresh");
    }
}
</script>

<style scoped>
.dot-questions { position: relative; margin: 0 4px 7px; font-size: 13px; line-height: 1.5; }
button {
    background: none; border: 0; border-radius: 10px; padding: 5px 9px; font: inherit;
    color: var(--dot-blue); cursor: pointer;
}
button:hover { background: var(--dot-hover); }
button:disabled { opacity: .45; cursor: default; }
button:focus-visible, textarea:focus-visible { outline: 2px solid var(--dot-blue); outline-offset: 1px; }
.ask-notice, .ask-open { display: flex; gap: 9px; align-items: center; width: 100%; white-space: nowrap; }
button span { flex: 1; min-width: 0; text-align: left; overflow: hidden; text-overflow: ellipsis; }
strong { font-weight: 550; }
.ask-notice { color: inherit; background: var(--dot-card); border-radius: 18px; padding: 7px 13px; }
.ask-notice i { width: 7px; height: 7px; border-radius: 50%; background: #eeb451; }
.ask-notice span, header button { color: var(--dot-hint); }
.ask-notice svg { width: 15px; fill: none; stroke: currentColor; stroke-width: 1.6; }
.ask-notice[aria-expanded=true] svg { transform: rotate(180deg); }
.ask-panel {
    position: absolute; z-index: 6; bottom: calc(100% + 6px); left: 0;
    width: min(100%, 470px); max-height: min(54vh, 410px); overflow-y: auto;
    padding: 9px 14px 14px; background: var(--dot-panel); box-shadow: 0 6px 25px #0003;
    border: 1px solid var(--dot-hover); border-radius: 18px;
}
header, .ask-actions { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
.ask-actions { justify-content: flex-end; margin-top: 8px; }
.ask-submit { background: var(--dot-blue); color: white; border-radius: 15px; padding-inline: 14px; }
article { padding-top: 7px; border-top: 1px solid var(--dot-hover); }
article + article { margin-top: 9px; }
.ask-open { padding-inline: 0; }
.ask-open span { color: var(--theme-text-secondary); }
p { font-size: 14px; overflow-wrap: anywhere; white-space: pre-wrap; user-select: text; }
.ask-reply { padding-inline: 0; margin-top: 4px; }
p[role=alert] { color: var(--theme-text-secondary); font-size: 13px; }
textarea {
    display: block; resize: vertical; max-height: 28vh; width: 100%; margin: 10px 0 4px; padding: 9px 12px;
    border: 1px solid rgba(var(--theme-foreground-rgb), .15); border-radius: 12px;
    background: var(--dot-base); font: inherit; font-size: 14px; color: inherit;
}
</style>
