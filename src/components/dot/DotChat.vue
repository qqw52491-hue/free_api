<template>
    <section class="dot-chat" aria-label="Dot 聊天" :class="{ empty: ready && !messages.length, quiet: !motion }"
        @keydown.esc="closeMenu" @click="menu = null" @dragover.prevent @drop.prevent="dropFiles">
        <header class="dot-head">
            <button type="button" class="dot-id" title="聊天设置" aria-label="Dot 聊天设置"
                :aria-expanded="menu === 'settings' || menu === 'models'" @click.stop="toggle('settings')">
                <span ref="face" class="dot-avatar"><DotFace :thinking="active && busy" /></span>
                <span class="dot-label">Dot<svg viewBox="0 0 16 16"><path d="m6 4 4 4-4 4"/></svg></span>
            </button>
            <button type="button" class="dot-tray" aria-label="子任务和独立 Work" :aria-expanded="menu === 'works'"
                :class="{ waiting: hasWait }" @click.stop="toggle('works')">
                <svg viewBox="0 0 24 24"><rect x="3" y="7" width="18" height="14" rx="3"/><path d="M8 7V5a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2M3 12q9 5 18 0M12 13v3"/></svg>
                <span>后台</span><b v-if="live.length" :key="live.length">{{ live.length }}</b>
            </button>
        </header>
        <Transition name="dot-menu" mode="out-in">
            <aside v-if="menu === 'settings'" class="dot-popup settings" aria-label="聊天设置" @click.stop>
                <div class="dot-popup-head"><strong>聊天模型</strong><button @click="emit('models')">管理模型</button></div>
                <ModelSelectDropdown v-model="preferredModel" :models="models" :auto-fetch="false" size="sm"
                    clear-option-label="跟随执行模型" placeholder="跟随执行模型" />
                <ModelEffortPicker v-model="chatTier" :models="models" :model-id="currentModel" class="dot-chat-tier" />
                <button v-if="supportsWorkModels" class="work-model-settings" type="button" @click="menu = 'models'">
                    后台模型
                    <span>{{ modelStatus }} <svg viewBox="0 0 16 16"><path d="m6 4 4 4-4 4"/></svg></span>
                </button>
                <p v-else>后台默认跟随 Agent。点输入框旁的 ＋ 可以只为这次工作选择模型和档位。</p>
                <label class="dot-setting">消息回弹
                    <input type="checkbox" v-model="motion" aria-label="消息回弹" />
                </label>
                <p v-if="systemReduced === 'reduce'">系统已开启减少动态效果。</p>
                <label class="dot-setting">后台判断交给 Dot
                    <input type="checkbox" v-model="delegate" aria-label="后台判断交给 Dot" />
                </label>
                <p>仅影响新建的子任务和 Work。普通问题和终审故障会交给这里的聊天模型判断或复核，可能产生额外调用。审批仍由你确认。</p>
            </aside>
            <DotWorkModels v-else-if="menu === 'models'" class="dot-popup settings model-settings"
                :catalog="catalog" v-model:paused="autoPaused" @back="menu = 'settings'" @close="closeMenu" />
            <aside v-else-if="menu === 'works'" ref="drawer" class="dot-popup work-drawer" aria-label="Dot 发起的工作" @click.stop>
                <div class="dot-popup-head">
                    <div v-if="supportsSubtasks" class="tray-groups" role="group" aria-label="任务分类">
                        <button type="button" :aria-pressed="!!tray?.subtasks" @click="showTray(true)">子任务</button>
                        <button type="button" :aria-pressed="!tray?.subtasks" @click="showTray(false)">独立 Work</button>
                    </div>
                    <strong v-else>后台工作</strong>
                    <div>
                        <button v-if="works.length > 1" class="compare-toggle" @click="toggleCompare">{{ choosing ? "取消" : "对比" }}</button>
                        <button @click="refresh">刷新</button>
                    </div>
                </div>
                <div v-if="choosing" class="dot-compare">
                    <small>{{ files.length ? '请先移除待发附件' : '选 2 至 6 项，只读对比' }}</small>
                    <button type="button" :disabled="chosen.length < 2 || !!files.length" @click="compareSelected">对比 {{ chosen.length }} 项</button>
                </div>
                <p v-if="promoteError" role="alert">{{ promoteError }}</p>
                <p v-if="!trayRows.length">{{ tray?.subtasks ? '聊天里的搜索和小任务会出现在这里。' : '独立工作会出现在这里。' }}</p>
                <div v-for="work in trayRows" :key="work.work_id" class="dot-work" :data-work="work.work_id">
                    <button v-if="choosing" type="button" class="compare-check" role="checkbox"
                        :aria-label="'选择' + workName(work)" :aria-checked="isChosen(work)"
                        :disabled="!isChosen(work) && chosen.length >= 6" @click="choose(work)">
                        <svg v-if="isChosen(work)" viewBox="0 0 20 20"><path d="m4 10 4 4 8-8"/></svg>
                    </button>
                    <button class="work-open" :title="workTitle(work)" @click="choosing ? choose(work) : open(work)">
                        <span class="status-light" :class="work.status"></span>
                        <span>{{ workName(work) }}<small v-if="work.work_model" class="work-model">{{ modelLabel(work) }}</small></span>
                        <small>{{ workLabels[work.status] }}</small>
                    </button>
                    <button v-if="!choosing && canAdd(work)" class="work-add" @click="supplement(work)">补充</button>
                    <button v-if="!choosing && work.status === 'succeeded'" class="work-add continue-work" @click="continueWork(work)">接着做</button>
                    <button v-if="!choosing && work.dot_activity" type="button" class="work-promote"
                        title="转为独立 Work，放到左侧任务列表" :aria-label="'将' + workName(work) + '转为独立 Work'"
                        :disabled="!!promoting" @click="promote(work)">
                        <svg viewBox="0 0 24 24"><path d="M13 5h6v6m0-6-9 9m-1-8H6a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-3"/></svg>
                    </button>
                </div>
                <button v-if="tray && trayPage?.subtasks === tray.subtasks && trayPage.more"
                    type="button" class="dot-older tray-more" @click="showTray(tray.subtasks, true)">查看更多</button>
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
                        <button v-for="job in row.subtasks" :key="job.work_id" type="button"
                            class="dot-activity" :class="job.status" :data-work="job.work_id"
                            :title="'查看子任务 · ' + workTitle(job, job.status === 'running' ? activityLabel(job) : workName(job))" @click="open(job)">
                            <svg aria-hidden="true" :key="job.status" viewBox="0 0 24 24">
                                <path v-if="job.status === 'succeeded'" d="m4 12 5 5L20 6"/>
                                <path v-else-if="job.status === 'failed' || job.status === 'cancelled'" d="m6 6 12 12M6 18 18 6"/>
                                <path v-else-if="job.status === 'waiting_human'" d="M4 5h16v11h-9l-5 4v-4H4zM9 10h.2m2.8 0h.2m2.8 0h.2"/>
                                <g v-else-if="job.status === 'queued'"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></g>
                                <g v-else-if="job.dot_activity === 'search'" class="activity-search"><circle cx="10" cy="10" r="6.5"/><path d="m15 15 5 5"/></g>
                                <path v-else class="activity-spin" d="M21 12a9 9 0 1 1-9-9"/>
                            </svg>
                            <span role="status">{{ activityLabel(job) }}</span>
                            <svg aria-hidden="true" viewBox="0 0 16 16"><path d="m6 4 4 4-4 4"/></svg>
                        </button>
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
                            <button class="work-open" @click="open(work)" :title="workTitle(work, work.title)">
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
                            :clear-option-label="workDefault" :placeholder="workDefault" />
                        <ModelEffortPicker v-if="workModel" v-model="workTier" :models="models" :model-id="workModel" class="dot-chat-tier" />
                        <small v-if="workModel">仅本条消息新建的 Work 使用。视觉与审查沿用原设置。</small>
                        <small v-else-if="autoSelect && !target && !files.length">选下方目标会直接派发，未指定模型时跟随 Agent。</small>
                    </div>
                    <div class="dot-one-title">新建独立 Work</div>
                    <button @click="dispatchTo()">独立临时目录</button>
                    <button v-for="project in projects" :key="project.id" @click="dispatchTo(project)">
                        {{ project.name }}<small>{{ project.root_path }}</small>
                    </button>
                </aside>
            </Transition>
            <div class="dot-input" ref="composer">
                <div v-if="target || files.length" class="dot-target">
                    <span>{{ target?.label || (supportsSubtasks ? '附件交给 Dot 子任务' : '附件交给后台 · 独立临时目录') }}</span>
                    <button v-if="target" aria-label="取消指定目标" @click="clearTarget">×</button>
                    <button v-else class="change-target" @click.stop="toggle('projects')">选项目</button>
                </div>
                <div v-if="quote" class="dot-target dot-quoted">
                    <span>引用 · {{ quote.content }}</span><button aria-label="取消引用" @click="quote = undefined">×</button>
                </div>
                <div v-if="workModel" class="dot-target">
                    <span>本次 Work · {{ overrideName }} · {{ workTier === 'auto' ? '自动' : workTier }}</span>
                    <button :aria-label="'恢复' + workDefault" @click="workModel = ''">×</button>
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
import DotWorkModels from "./DotWorkModels.vue";
import { useDotModels } from "./useDotModels";
import { useDotThread, workLabels, workName, ongoing, type DotMessage, type DotWork, type InputReceipt } from "./useDotThread";
import { useDotDraft } from "./useDotDraft";
import { makeRoom, popMessage, tap } from "./motion";

const props = defineProps<{ active: boolean; models: AgentModelOption[] }>();
const emit = defineEmits<{ open: [item: TreeSessionItem]; models: [] }>();
const following = ref(true);
const {
    text, target, quote, files, isSupplement, workModel, workTier, overrideName, draftError, fileError, readingPaste,
    chosen, choosing, isChosen, choose, toggleCompare, compareSelected, quoteRow, clearTarget,
    continueWork, supplement, dispatchTo, attachFiles, removeFile, pickFiles, pasteFiles, dropFiles, takeDraft,
} = useDotDraft(() => props.models, closeMenu);
const { messages, ready, works, before, paging, byId, busy, error, delegate, refresh, send, older, retry,
    tray, trayPage, trayRows, showTray, supportsSubtasks, supportsWorkModels, autoPaused } = useDotThread(toRef(props, "active"), following, chosen);
const catalog = useDotModels();
const autoSelect = computed(() => supportsWorkModels.value && !autoPaused.value && catalog.count.value > 0);
const modelStatus = computed(() => catalog.error.value ? "查看设置" : catalog.loading.value ? "加载中"
    : autoSelect.value ? `Dot 自选 · ${catalog.count.value} 个` : "跟随 Agent");
const workDefault = computed(() => autoSelect.value && !target.value && !files.value.length ? "Dot 自选" : "跟随 Agent");
function modelLabel({ work_model: model }: DotWork) {
    if (!model) return "";
    return [model.source === "dot" ? "Dot 选择" : "手动指定", model.name, model.effort === "auto" ? "自动" : model.effort].join(" · ");
}
function workTitle(work: DotWork, title = workName(work)) {
    return work.work_model ? title + "\n" + modelLabel(work) + " · " + work.work_model.platform : title;
}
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
const drawer = ref<HTMLElement | null>(null);
const thread = ref<HTMLElement | null>(null);
const menu = ref<"projects" | "settings" | "models" | "works" | "questions" | null>(null);
watch([menu, supportsWorkModels], ([current, supported]) => {
    if (supported && (current === "settings" || current === "projects")) void catalog.load();
});
const projects = ref<AgentProject[]>([]);
const live = computed(() => works.value.filter(ongoing));
const hasWait = computed(() => live.value.some(w => w.status === "waiting_human"));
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

// A subtask has one line. Fold routine progress into it and keep it with
// the eventual answer, even if other chats or searches finished in between.
const activityUpdates = computed(() => {
    const reports = new Map<string, string>();
    const milestones = new Map<string, string>();
    const folded = new Set<string>();
    for (const row of messages.value) {
        if (row.role !== "assistant" || row.links.length !== 1) continue;
        const link = row.links[0];
        const work = byId.value.get(link.work_id);
        if (!work?.dot_activity || work.run_id !== link.run_id) continue;
        if (row.id.startsWith("work-report-")) reports.set(work.work_id, row.id);
        if (row.id.startsWith("dot-progress-") && link.finding_kind === "milestone") {
            milestones.set(work.work_id, row.content);
            folded.add(row.id);
        }
    }
    return { reports, milestones, folded };
});
const timeline = computed(() => {
    // Independent Work cards stay at their earliest loaded reference.
    const shown = new Set<string>();
    const { reports, folded } = activityUpdates.value;
    const sources = new Map(messages.value.map(m => [m.id, m.content]));
    const receipts = new Map(works.value.flatMap(w => w.recent_inputs || []).map(r => [r.input_id, r]));
    return messages.value.flatMap(row => {
        const linked = row.links.flatMap(link => {
            const work = byId.value.get(link.work_id);
            return work && work.run_id === link.run_id ? [work] : [];
        });
        const cards = linked.filter(work => {
            const report = reports.get(work.work_id);
            if (report && report !== row.id) return false;
            if (shown.has(work.work_id)) return false;
            shown.add(work.work_id);
            return true;
        });
        let content = folded.has(row.id) ? "" : row.content;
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
        const finding = kind && content ? { kind, label: findingLabels[kind] || "工作进展",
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
        return [{ ...row, cards: cards.filter(w => !w.dot_activity), subtasks: cards.filter(w => w.dot_activity),
            content, finding, receipt, references }];
    });
});
function canAdd(w: DotWork) { return w.status === "running" || w.status === "queued"; }
function activityLabel(w: DotWork) {
    const name = workName(w);
    const search = w.dot_activity === "search";
    if (w.status === "running") {
        const milestone = activityUpdates.value.milestones.get(w.work_id);
        if (milestone) return name + " · " + milestone;
        return (search ? "我正在搜索「" : "我在处理「") + name + "」…";
    }
    if (w.status === "succeeded" && search) return "搜索完成 · " + name;
    if (w.status === "failed") return (search ? "搜索未完成 · " : "未完成 · ") + name;
    return workLabels[w.status] + " · " + name;
}
const promoting = ref(false);
const promoteError = ref("");
async function promote(work: DotWork) {
    if (promoting.value) return;
    promoting.value = true;
    promoteError.value = "";
    try {
        await invoke("dot_promote_work", { workId: work.work_id, runId: work.run_id });
        if (menu.value === "works") showTray(false);
        else void refresh();
    } catch (e) {
        promoteError.value = String(e);
        void refresh();
    } finally {
        promoting.value = false;
    }
}
watch(menu, current => {
    if (current !== "works") {
        tray.value = undefined;
        promoteError.value = "";
    }
});
watch(() => tray.value?.subtasks, () => {
    if (drawer.value) drawer.value.scrollTop = 0;
});
function open(w: DotWork) {
    menu.value = null;
    emit("open", { id: w.session_id, title: w.title, projectId: w.project_id ?? undefined,
        isDraft: false, dotSubtask: !!w.dot_activity });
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
    if (menu.value === "works") {
        const first = live.value.find(w => w.status === "waiting_human") ?? live.value[0] ?? works.value[0];
        showTray(supportsSubtasks.value && (!first || !!first.dot_activity));
    }
    if (menu.value === "questions") void refresh();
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
