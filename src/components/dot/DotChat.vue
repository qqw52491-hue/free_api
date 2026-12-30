<template>
    <section class="dot-chat" aria-label="Dot 聊天" :class="{ empty: ready && !messages.length, quiet: !motion }"
        @keydown.esc="closeMenu" @click="menu = null" @dragover.prevent @drop.prevent="dropFiles">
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
                <p>后台默认跟随 Agent。点输入框旁的 ＋ 可以只为这次工作选择模型和档位。</p>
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
                <div class="dot-popup-head">
                    <strong>后台工作</strong>
                    <div>
                        <button v-if="works.length > 1" class="compare-toggle" @click="toggleCompare">{{ choosing ? "取消" : "对比" }}</button>
                        <button @click="refresh">刷新</button>
                    </div>
                </div>
                <div v-if="choosing" class="dot-compare">
                    <small>{{ files.length ? '请先移除待发附件' : '选 2 至 6 项，只读对比' }}</small>
                    <button type="button" :disabled="chosen.length < 2 || !!files.length" @click="compareSelected">对比 {{ chosen.length }} 项</button>
                </div>
                <p v-if="!works.length">交给后台的工作会出现在这里。</p>
                <div v-for="work in works" :key="work.work_id" class="dot-work">
                    <button v-if="choosing" type="button" class="compare-check" role="checkbox"
                        :aria-label="'选择' + workName(work)" :aria-checked="isChosen(work)"
                        :disabled="!isChosen(work) && chosen.length >= 6" @click="choose(work)">
                        <svg v-if="isChosen(work)" viewBox="0 0 20 20"><path d="m4 10 4 4 8-8"/></svg>
                    </button>
                    <button class="work-open" @click="choosing ? choose(work) : open(work)">
                        <span class="status-light" :class="work.status"></span>
                        <span>{{ workName(work) }}</span>
                        <small>{{ workLabels[work.status] }}</small>
                    </button>
                    <button v-if="!choosing && canAdd(work)" class="work-add" @click="supplement(work)">补充</button>
                    <button v-if="!choosing && work.status === 'succeeded'" class="work-add continue-work" @click="continueWork(work)">接着做</button>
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
                        <small v-for="refText in row.references" :key="refText" class="dot-reference" :title="refText">{{ refText }}</small>
                        <div v-if="row.role === 'user'" class="dot-bubble">
                            <div v-for="(file,n) in row.attachments" :key="n" class="dot-shared-file">
                                <svg viewBox="0 0 24 24"><path d="M5 3h9l5 5v13H5ZM14 3v6h5M8 13h8M8 17h5"/></svg>
                                <span>{{ file.name }}</span>
                            </div>
                            <span>{{ row.content }}</span>
                        </div>
                        <div v-else-if="row.finding" class="dot-progress" :class="row.finding.kind">
                            <small>{{ row.finding.label }} · {{ row.finding.name }}</small>
                            <div>{{ row.content }}</div>
                        </div>
                        <div v-else-if="row.content" class="dot-bubble dot-answer" v-memo="[row.content]"
                            v-html="markup(row.content)" @click="followLink"></div>
                        <button v-if="row.content && !row.failed" type="button" class="dot-quote" title="引用" aria-label="引用这条消息" @click="quoteRow(row)">
                            <svg viewBox="0 0 20 20"><path d="M8 4 2 9l6 5V11c5 0 8 1 10 5 0-6-3-9-10-9Z"/></svg>
                        </button>
                        <small v-if="row.receipt" class="dot-input-receipt" :class="row.receipt.state">{{ receiptLabels[row.receipt.state] }}</small>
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
                            <button v-else-if="work.status === 'succeeded'" class="work-add continue-work" @click="continueWork(work)">接着做</button>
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
            <div v-if="draftError" class="dot-alert" role="alert">{{ draftError }}<button @click="draftError = ''">关闭</button></div>
            <div v-else-if="fileError" class="dot-alert" role="alert">{{ fileError }}请移除该附件后重试。</div>
            <div v-if="!available && !files.length && (!target || target.compare)" class="dot-alert">
                请选择可用的聊天模型<button @click.stop="toggle('settings')">选择模型</button>
            </div>
            <DotQuestions :works="works" :expanded="menu === 'questions'" @toggle="toggle('questions')"
                @close="closeMenu" @open="open" @refresh="refresh" />
            <Transition name="dot-menu">
                <aside v-if="menu === 'projects'" class="dot-popup dot-projects" aria-label="直接交给后台" @click.stop>
                    <div class="dot-popup-head"><strong>{{ isSupplement ? '补充给后台' : '交给后台做' }}</strong><button @click="closeMenu">完成</button></div>
                    <button class="dot-add-files" type="button" @click="pickFiles" :disabled="!!target?.compare">
                        <svg viewBox="0 0 24 24"><path d="m9 13 6-6a2 2 0 0 1 3 3l-8 8a4 4 0 1 1-6-6l9-9a6 6 0 1 1 9 9l-9 9"/></svg>
                        <span>添加图片或文件<small>也可直接粘贴或拖入</small></span>
                    </button>
                    <div v-if="!isSupplement && !target?.compare" class="dot-once">
                        <div class="dot-one-title">本次 Work 模型</div>
                        <ModelSelectDropdown v-model="workModel" :models="models" :auto-fetch="false" size="sm"
                            clear-option-label="跟随 Agent" placeholder="跟随 Agent" />
                        <ModelEffortPicker v-if="workModel" v-model="workTier" :models="models" :model-id="workModel" class="dot-chat-tier" />
                        <small v-if="workModel">仅本条消息新建的 Work 使用。视觉与审查沿用原设置。</small>
                    </div>
                    <div class="dot-one-title">新建工作</div>
                    <button @click="dispatchTo()">独立临时目录</button>
                    <button v-for="project in projects" :key="project.id" @click="dispatchTo(project)">
                        {{ project.name }}<small>{{ project.root_path }}</small>
                    </button>
                </aside>
            </Transition>
            <div class="dot-input" ref="composer">
                <div v-if="target || files.length" class="dot-target">
                    <span>{{ target?.label || '附件交给后台 · 独立临时目录' }}</span>
                    <button v-if="target" aria-label="取消指定目标" @click="clearTarget">×</button>
                    <button v-else class="change-target" @click.stop="toggle('projects')">选项目</button>
                </div>
                <div v-if="quote" class="dot-target dot-quoted">
                    <span>引用 · {{ quote.content }}</span><button aria-label="取消引用" @click="quote = undefined">×</button>
                </div>
                <div v-if="workModel" class="dot-target">
                    <span>本次 Work · {{ overrideName }} · {{ workTier === 'auto' ? '自动' : workTier }}</span>
                    <button aria-label="恢复跟随 Agent" @click="workModel = ''">×</button>
                </div>
                <div v-if="readingPaste" class="dot-target" role="status">正在读取剪贴板…</div>
                <div v-if="files.length" class="dot-files">
                    <div v-for="file in files" :key="file.id" class="dot-file">
                        <img v-if="file.preview" :src="file.preview" alt="" decoding="async" @error="file.preview = undefined" />
                        <svg v-else viewBox="0 0 24 24"><path d="M5 3h9l5 5v13H5ZM14 3v6h5M8 13h8M8 17h5"/></svg>
                        <span :title="file.name">{{ file.name }}</span>
                        <button type="button" :aria-label="'移除 ' + file.name" @click="removeFile(file.id)">×</button>
                    </div>
                </div>
                <div class="dot-compose-row">
                    <button class="dot-plus" type="button" title="添加附件、选择后台模型或项目" aria-label="添加附件、选择后台模型或项目"
                        :aria-expanded="menu === 'projects'" @click.stop="toggle('projects')">
                        <svg viewBox="0 0 24 24"><path d="M12 4v16M4 12h16"/></svg>
                    </button>
                    <textarea ref="input" v-model="text" rows="1" aria-label="发消息" :placeholder="placeholder"
                        @keydown.enter="enter" @input="resize" @paste="pasteFiles"></textarea>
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
import { useDotThread, workLabels, workName, ongoing, type DotMessage, type DotWork, type InputReceipt } from "./useDotThread";
import { useDotDraft } from "./useDotDraft";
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
const {
    text, target, quote, files, isSupplement, workModel, workTier, overrideName, draftError, fileError, readingPaste,
    chosen, choosing, isChosen, choose, toggleCompare, compareSelected, quoteRow, clearTarget,
    continueWork, supplement, dispatchTo, attachFiles, removeFile, pickFiles, pasteFiles, dropFiles, takeDraft,
} = useDotDraft(() => props.models, closeMenu);
defineExpose({ attachFiles });
const placeholder = computed(() => isSupplement.value
    ? "补充给这项工作…" : target.value?.compare ? "想对比什么？" : target.value || files.value.length ? "输入后台任务…" : "发消息");
const canSend = computed(() => !readingPaste.value && !fileError.value && (!!text.value.trim() || files.value.length > 0)
    && (!!files.value.length || (!!target.value && !target.value.compare) || available.value));
const receiptLabels: Record<InputReceipt["state"], string> = {
    queued: "已排队 · 等待任务接收", delivered: "已送达 · 等待读取",
    context: "已进入任务上下文", ended: "本次执行已结束 · 未确认读取",
    unavailable: "未找到对应的补充记录",
};
const findingLabels: Record<string, string> = {
    milestone: "阶段进展", breakthrough: "关键发现", blocker: "遇到阻塞", warning: "风险提醒",
};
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
    const sources = new Map(messages.value.map(m => [m.id, m.content]));
    const receipts = new Map(works.value.flatMap(w => w.recent_inputs || []).map(r => [r.input_id, r]));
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
        // Older versions saved this acknowledgement alongside the Work card.
        if (row.role === "assistant" && row.id.startsWith("dot-reply-")
            && row.links.length === 1 && cards.length === 1
            && content === "好，交给后台了。完成后我在这里告诉你。") {
            content = "";
        }
        // Only strip the exact host heading for a single current attempt.
        // Older attempts retain their original title and outcome in the text.
        if (row.id.startsWith("work-report-") && row.links.length === 1 && linked.length === 1) {
            const work = linked[0];
            const heading = work.title + "  ·  " + workLabels[work.status];
            if (content === heading) content = "";
            else if (content.startsWith(heading + "\n\n")) content = content.slice(heading.length + 2);
        }
        if (!content && !cards.length && !row.failed && !row.interrupted) return [];
        const source = row.links[0];
        const kind = source?.finding_kind;
        const finding = kind ? { kind, label: findingLabels[kind] || "工作进展",
            name: linked.length ? workName(linked[0]) : "历史工作" } : undefined;
        const receipt = (source?.input_id && receipts.get(source.input_id)) || row.supplement;
        const references: string[] = [];
        const target = row.supplement_to || row.based_on;
        if (target) {
            const work = byId.value.get(target.work_id);
            const label = work ? workName(work) : "较早的工作";
            references.push((row.supplement_to ? "补充给 · " : "接着做 · ") + label);
        }
        if (row.compare?.length) {
            const names = row.compare.map(link => byId.value.get(link.work_id)).map(work => work ? workName(work) : "较早的工作");
            references.push("对比 " + names.length + " 项 · " + names.join("、"));
        }
        if (row.quote) references.push("引用 · " + (sources.get(row.quote)?.slice(0, 120) || "较早的消息"));
        return [{ ...row, cards, content, finding, receipt, references }];
    });
});
function canAdd(w: DotWork) { return w.status === "running" || w.status === "queued"; }
function open(w: DotWork) {
    menu.value = null;
    emit("open", { id: w.session_id, title: w.title, projectId: w.project_id ?? undefined, isDraft: false });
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
    const { body, action, options } = takeDraft();
    const id = send(body, action, currentModel.value, chatTier.value, options);
    if (composer.value) origins.set(id, composer.value.getBoundingClientRect());
    if (motion.value) track(tap(button.value));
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
watch(text, resize, { flush: "post" });
watch(works, () => {
    chosen.value = chosen.value.filter(item => byId.value.get(item.work_id)?.run_id === item.run_id);
    if (choosing.value && works.value.length < 2) toggleCompare();
});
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
