<template>
    <section class="dot-chat" aria-label="Dot 聊天" :class="{ empty: ready && !messages.length, quiet: !motion }"
        @keydown.esc="closeMenu" @click="menu = null">
        <header class="dot-head">
            <button type="button" class="dot-id" title="聊天设置" aria-label="Dot 聊天设置"
                :aria-expanded="menu === 'settings'" @click.stop="toggle('settings')">
                <span ref="face" class="dot-avatar"><DotFace :thinking="active && busy" /></span>
                <span class="dot-label">Dot<svg viewBox="0 0 16 16"><path d="m6 4 4 4-4 4"/></svg></span>
            </button>
            <button type="button" class="dot-tray" aria-label="后台工作" :aria-expanded="menu === 'works'"
                :class="{ waiting: hasWait }" @click.stop="toggle('works')">
                <svg viewBox="0 0 24 24"><rect x="3" y="7" width="18" height="14" rx="3"/><path d="M8 7V5a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2M3 12q9 5 18 0M12 13v3"/></svg>
                <span>后台</span><b v-if="live.length" :key="live.length">{{ live.length }}</b>
            </button>
        </header>
        <Transition name="dot-menu">
            <aside v-if="menu === 'settings'" class="dot-popup settings" aria-label="聊天设置" @click.stop>
                <div class="dot-popup-head"><strong>聊天模型</strong><button @click="emit('models')">管理模型</button></div>
                <ModelSelectDropdown v-model="preferredModel" :models="models" :auto-fetch="false" size="sm"
                    clear-option-label="跟随执行模型" placeholder="跟随执行模型" />
                <ModelEffortPicker v-model="chatTier" :models="models" :model-id="currentModel" class="dot-chat-tier" />
                <p>后台 Work 沿用 Agent 的模型和审查设置。</p>
                <label class="dot-setting">消息回弹
                    <input type="checkbox" v-model="motion" aria-label="消息回弹" />
                </label>
                <p v-if="systemReduced === 'reduce'">系统已开启减少动态效果。</p>
                <label class="dot-setting">后台判断交给 Dot
                    <input type="checkbox" v-model="delegate" aria-label="后台判断交给 Dot" />
                </label>
                <p>仅影响新建的 Work。普通问题和终审故障会交给这里的聊天模型判断或复核，可能产生额外调用。审批仍由你确认。</p>
            </aside>
            <aside v-else-if="menu === 'works'" class="dot-popup work-drawer" aria-label="Dot 发起的工作" @click.stop>
                <div class="dot-popup-head"><strong>后台工作</strong><button @click="refresh">刷新</button></div>
                <p v-if="!works.length">交给后台的工作会出现在这里。</p>
                <div v-for="work in works" :key="work.work_id" class="dot-work">
                    <button class="work-open" @click="open(work)">
                        <span class="status-light" :class="work.status"></span>
                        <span>{{ workName(work) }}</span>
                        <small>{{ workLabels[work.status] }}</small>
                    </button>
                    <button v-if="canAdd(work)" class="work-add" @click="supplement(work)">补充</button>
                </div>
            </aside>
        </Transition>

        <div ref="scroll" class="dot-scroll" @scroll.passive="onScroll" role="log" aria-label="消息">
            <div class="dot-thread" ref="thread">
                <button v-if="before" class="dot-older" :disabled="paging" @click="loadEarlier">{{ paging ? "加载中…" : "查看更早消息" }}</button>
                <div v-if="!messages.length && ready && !error" class="dot-empty">
                    <strong>想聊点什么？</strong>
                    <span>需要时间的事，我会放到后台做。</span>
                </div>
                <div v-for="(row, i) in timeline" :key="row.id" class="dot-line"
                    :class="row.role" :data-dot-id="row.id">
                    <time v-if="showDate(row, timeline[i - 1])" :datetime="row.created_at">{{ stamp(row.created_at) }}</time>
                    <div class="dot-bundle" :title="row.chat_only ? '这条是聊天回复，本轮未新建后台任务' : undefined">
                        <div v-if="row.role === 'user'" class="dot-bubble">{{ row.content }}</div>
                        <div v-else-if="row.content" class="dot-bubble dot-answer" v-memo="[row.content]"
                            v-html="markup(row.content)" @click="followLink"></div>
                        <small v-if="row.chat_only && i === timeline.length - 1" class="dot-chat-note">
                            仅回复 · 本轮未新建任务
                        </small>
                        <div v-for="work in row.cards" class="dot-work" :key="work.work_id" :data-work="work.work_id">
                            <button class="work-open" @click="open(work)" :title="work.title">
                                <span :key="work.status" class="status-light" :class="work.status"></span>
                                <span>{{ workName(work) }}</span>
                                <small>{{ work.status === 'waiting_human' ? '去回答' : workLabels[work.status] }}</small>
                                <svg viewBox="0 0 16 16"><path d="m6 4 4 4-4 4"/></svg>
                            </button>
                            <button v-if="canAdd(work)" class="work-add" @click="supplement(work)">补充</button>
                        </div>
                        <div v-if="row.failed" role="alert" class="dot-failure">{{ row.failed }}<button @click="retry(row.id)">重试</button></div>
                        <small v-if="row.interrupted" class="dot-failure">上次对话已中断，请核对后台工作。</small>
                    </div>
                </div>
                <div v-if="busy" class="dot-typing" role="status" aria-label="Dot 正在回复">
                    <i></i><i></i><i></i>
                </div>
            </div>
        </div>

        <footer class="dot-footer">
            <Transition name="dot-menu">
                <button v-if="!following" class="dot-bottom" @click="bottom">
                    {{ unread ? '有新消息' : '回到底部' }}<svg viewBox="0 0 16 16"><path d="M8 2v11m-5-5 5 5 5-5"/></svg>
                </button>
            </Transition>
            <div v-if="error" class="dot-alert" role="alert">{{ error }}<button @click="refresh">重试</button></div>
            <div v-if="!available && !target" class="dot-alert">
                请选择可用的聊天模型<button @click.stop="toggle('settings')">选择模型</button>
            </div>
            <DotQuestions :works="works" :expanded="menu === 'questions'" @toggle="toggle('questions')"
                @close="closeMenu" @open="open" @refresh="refresh" />
            <Transition name="dot-menu">
                <aside v-if="menu === 'projects'" class="dot-popup dot-projects" aria-label="直接交给后台" @click.stop>
                    <div class="dot-popup-head"><strong>交给后台做</strong><button @click="closeMenu">取消</button></div>
                    <button @click="dispatchTo()">独立临时目录</button>
                    <button v-for="project in projects" :key="project.id" @click="dispatchTo(project)">
                        {{ project.name }}<small>{{ project.root_path }}</small>
                    </button>
                </aside>
            </Transition>
            <div class="dot-input" ref="composer">
                <div v-if="target" class="dot-target">
                    <span>{{ target.label }}</span><button aria-label="取消指定目标" @click="target = null">×</button>
                </div>
                <div class="dot-compose-row">
                    <button class="dot-plus" type="button" title="指定后台工作或项目" aria-label="指定后台工作或项目"
                        :aria-expanded="menu === 'projects'" @click.stop="toggle('projects')">
                        <svg viewBox="0 0 24 24"><path d="M12 4v16M4 12h16"/></svg>
                    </button>
                    <textarea ref="input" v-model="text" rows="1" aria-label="发消息" :placeholder="placeholder"
                        @keydown.enter="enter" @input="resize"></textarea>
                    <button type="button" class="dot-send" ref="button" :disabled="!canSend" aria-label="发送" title="发送"
                        @click="submit">
                        <svg viewBox="0 0 24 24"><path d="M12 20V4M5 11l7-7 7 7"/></svg>
                    </button>
                </div>
            </div>
        </footer>
    </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onMounted, onBeforeUnmount, ref, toRef, watch } from "vue";
import { useStorage, usePreferredReducedMotion } from "@vueuse/core";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import DOMPurify from "dompurify";
import { Marked } from "marked";
import { useModelRoutingPreferences } from "../../composables/useModelRoutingPreferences";
import type { AgentProject, TreeSessionItem } from "../ProjectSidebarTree.vue";
import ModelEffortPicker from "../common/ModelEffortPicker.vue";
import ModelSelectDropdown from "../common/ModelSelectDropdown.vue";
import type { AgentModelOption } from "../agent/types";
import DotFace from "./DotFace.vue";
import DotQuestions from "./DotQuestions.vue";
import { useDotThread, workLabels, workName, ongoing, type DotMessage, type DotAction, type DotWork } from "./useDotThread";
import { makeRoom, popMessage, tap } from "./motion";

const props = defineProps<{ active: boolean; models: AgentModelOption[] }>();
const emit = defineEmits<{ open: [item: TreeSessionItem]; models: [] }>();
const following = ref(true);
const { messages, ready, works, before, paging, byId, busy, error, delegate, refresh, send, older, retry } = useDotThread(toRef(props, "active"), following);
const preferredModel = useStorage("free-api.dot.model", "");
const routing = useModelRoutingPreferences();
const currentModel = computed(() => preferredModel.value || routing.value.flash || routing.value.pro || "");
const selectedModel = computed(() => props.models.find(m => m.id === currentModel.value));
const available = computed(() => !!selectedModel.value);
const savedTier = useStorage("free-api.dot.tier", { model: "", tier: "auto" });
const chatTier = computed({
    get: () => savedTier.value.model === currentModel.value && selectedModel.value?.effort_tiers?.includes(savedTier.value.tier)
        ? savedTier.value.tier : "auto",
    set: (tier: string) => { savedTier.value = { model: currentModel.value, tier }; },
});
const motion = useStorage("free-api.dot.motion", true);
const systemReduced = usePreferredReducedMotion();
const input = ref<HTMLTextAreaElement | null>(null);
const composer = ref<HTMLElement | null>(null);
const button = ref<HTMLElement | null>(null);
const face = ref<HTMLElement | null>(null);
const scroll = ref<HTMLElement | null>(null);
const thread = ref<HTMLElement | null>(null);
const menu = ref<"projects" | "settings" | "works" | "questions" | null>(null);
const projects = ref<AgentProject[]>([]);
const live = computed(() => works.value.filter(ongoing));
const hasWait = computed(() => live.value.some(w => w.status === "waiting_human"));
const target = ref<{ action: DotAction; label: string } | null>(null);
const text = ref("");
const placeholder = computed(() => target.value?.action.kind === "supplement"
    ? "补充给这项工作…" : target.value ? "输入后台任务…" : "发消息");
const canSend = computed(() => !!text.value.trim() && (!!target.value || available.value));
const unread = ref(false);
const origins = new Map<string, DOMRect>();
const parse = new Marked({ breaks: true });
function markup(content: string) {
    return DOMPurify.sanitize(parse.parse(content, { async: false }), {
        ALLOWED_TAGS: ["p","br","a","strong","em","del","ol","ul","li","code","pre","blockquote",
            "h1","h2","h3","h4","h5","h6","hr","table","thead","tbody","th","tr","td"],
        ALLOWED_ATTR: ["href", "title", "start"],
    });
}
function followLink(event: MouseEvent) {
    const link = (event.target as Element).closest("a");
    if (!link) return;
    event.preventDefault();
    const href = link.getAttribute("href");
    if (href && /^https?:\/\//i.test(href)) void openUrl(href).catch(e => { error.value = String(e); });
}

const timeline = computed(() => {
    // Keep one live card at the earliest loaded reference. If the receipt is
    // on an older page, the report keeps its link until we load that page.
    const shown = new Set<string>();
    return messages.value.flatMap(row => {
        const linked = row.links.flatMap(link => {
            const work = byId.value.get(link.work_id);
            return work && work.run_id === link.run_id ? [work] : [];
        });
        const cards = linked.filter(work => {
            if (shown.has(work.work_id)) return false;
            shown.add(work.work_id);
            return true;
        });
        let content = row.content;
        // Only strip the exact host heading for a single current attempt.
        // Older attempts retain their original title and outcome in the text.
        if (row.id.startsWith("work-report-") && row.links.length === 1 && linked.length === 1) {
            const work = linked[0];
            const heading = work.title + "  ·  " + workLabels[work.status];
            if (content === heading) content = "";
            else if (content.startsWith(heading + "\n\n")) content = content.slice(heading.length + 2);
        }
        if (!content && !cards.length && !row.failed && !row.interrupted) return [];
        return [{ ...row, cards, content }];
    });
});
function canAdd(w: DotWork) { return w.status === "running" || w.status === "queued"; }
function open(w: DotWork) {
    menu.value = null;
    emit("open", { id: w.session_id, title: w.title, projectId: w.project_id ?? undefined, isDraft: false });
}
function supplement(w: DotWork) {
    target.value = {
        label: "补充给「" + workName(w) + "」",
        action: { kind: "supplement", work_id: w.work_id, run_id: w.run_id },
    };
    closeMenu();
}
function dispatchTo(project?: AgentProject) {
    target.value = {
        action: { kind: "work", project_id: project?.id },
        label: "后台 · " + (project?.name || "独立临时目录"),
    };
    closeMenu();
}
function closeMenu() {
    menu.value = null;
    input.value?.focus({ preventScroll: true });
}
async function toggle(which: NonNullable<typeof menu.value>) {
    menu.value = menu.value === which ? null : which;
    if (menu.value === "projects") {
        try { projects.value = await invoke<AgentProject[]>("list_agent_projects"); }
        catch (e) { error.value = String(e); }
    }
    if (menu.value === "works" || menu.value === "questions") void refresh();
}
function showDate(m: DotMessage, prior?: DotMessage) {
    return !prior || Date.parse(m.created_at) - Date.parse(prior.created_at) > 5 * 60_000;
}
function stamp(value: string) {
    const date = new Date(value);
    const same = date.toDateString() === new Date().toDateString();
    return (same ? "" : (date.getMonth() + 1) + "月" + date.getDate() + "日 ") +
        date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
}
function resize() {
    const el = input.value;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = Math.min(el.scrollHeight, 130) + "px";
}
function enter(e: KeyboardEvent) {
    if (e.shiftKey || e.isComposing || e.keyCode === 229) return;
    e.preventDefault();
    if (!e.repeat) submit();
}
function submit() {
    if (!canSend.value) return;
    const id = send(text.value.trim(), target.value?.action || { kind: "chat" }, currentModel.value, chatTier.value);
    if (composer.value) origins.set(id, composer.value.getBoundingClientRect());
    if (motion.value) track(tap(button.value));
    text.value = "";
    target.value = null;
    menu.value = null;
    following.value = true;
    input.value?.focus({ preventScroll: true });
    void nextTick(resize);
}
function onScroll() {
    const el = scroll.value;
    if (!props.active || !el || paging.value) return;
    following.value = el.scrollHeight - el.scrollTop - el.clientHeight < 38;
    if (following.value) unread.value = false;
}
function bottom() {
    if (scroll.value) scroll.value.scrollTop = scroll.value.scrollHeight;
    following.value = true;
    unread.value = false;
}
async function loadEarlier() {
    const el = scroll.value;
    if (!el || paging.value) return;
    // A status-only row may disappear when its original receipt arrives.
    const anchor = el.querySelector<HTMLElement>(".dot-line .dot-bubble")
        ?? el.querySelector<HTMLElement>(".dot-line .dot-bundle");
    const position = anchor?.getBoundingClientRect().top;
    await older();
    await nextTick();
    if (anchor?.isConnected && position !== undefined) el.scrollTop += anchor.getBoundingClientRect().top - position;
    onScroll();
}
let hydrated = false;
const animated = new Set<Animation>();
function track(animation?: Animation) {
    if (!animation) return;
    animated.add(animation);
    const forget = () => animated.delete(animation);
    animation.addEventListener("finish", forget, { once: true });
    animation.addEventListener("cancel", forget, { once: true });
}
function stopMotion() {
    for (const animation of animated) animation.cancel();
    animated.clear();
}
watch([motion, systemReduced], () => {
    if (!motion.value || systemReduced.value === "reduce") stopMotion();
});
watch([timeline, busy], ([rows], [previous]) => {
    const prior = new Set(previous.map(row => row.id));
    const added = rows.filter(row => !prior.has(row.id));
    const animate = hydrated && motion.value && systemReduced.value !== "reduce" && added.length <= 4;
    hydrated = ready.value;
    if (!props.active) return;
    if (!following.value) {
        if (added.length && !paging.value) unread.value = true;
        return;
    }
    if (paging.value) return;
    const top = scroll.value?.scrollTop ?? 0;
    bottom();
    if (animate && thread.value && scroll.value) {
        makeRoom(thread.value, scroll.value.scrollTop - top, scroll.value.scrollTop).forEach(track);
        for (const row of added) {
            const el = thread.value?.querySelector<HTMLElement>('[data-dot-id="' + CSS.escape(row.id) + '"] .dot-bundle');
            if (!el) continue;
            track(popMessage(el, origins.get(row.id)));
        }
        if (added.some(row => row.role === "assistant")) track(tap(face.value));
    }
    origins.clear();
}, { flush: "post" });
watch(() => props.active, active => {
    menu.value = null;
    if (!active) {
        stopMotion();
        return;
    }
    if (following.value) bottom();
    resize();
}, { flush: "post" });
let observer: ResizeObserver;
onMounted(() => {
    observer = new ResizeObserver(() => {
        if (props.active && following.value && !paging.value) bottom();
    });
    if (scroll.value) observer.observe(scroll.value);
    if (thread.value) observer.observe(thread.value);
});
onBeforeUnmount(() => {
    stopMotion();
    observer?.disconnect();
});
</script>

<style scoped src="./dot.css"></style>
