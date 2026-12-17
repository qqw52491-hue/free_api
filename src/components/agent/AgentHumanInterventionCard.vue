<template>
  <section class="human-intervention-card" :class="{ 'is-plan-approval': formKind === 'plan_approval' }" aria-label="需要用户协助与确认">
    <div class="card-top-row">
      <div class="card-badge" :class="{ 'plan-badge': formKind === 'plan_approval' }">
        <span class="pulse-dot"></span>
        <span>{{ formKind === 'plan_approval' ? '📋 架构方案审查与审批' : '需要人类协助' }}</span>
      </div>
      <span class="card-prompt-type">{{ formTypeLabel }}</span>
    </div>

    <div v-if="renderedTitle" class="intervention-title-md md-content" v-html="renderedTitle"></div>
    <h3 v-else class="intervention-title">{{ formTitle }}</h3>
    <div v-if="(isManualFinalReview || formKind === 'gate_intervention') && formDescription" class="intervention-desc-wrapper manual-review-evidence" v-text="formDescription"></div>
    <div v-else-if="renderedDescription" class="intervention-desc-wrapper" :class="{ 'is-plan': formKind === 'plan_approval' }">
      <button
        v-if="formKind === 'plan_approval'"
        type="button"
        class="copy-plan-btn"
        :class="{ copied: isPlanCopied }"
        :title="isPlanCopied ? '已复制到剪贴板' : '复制技术方案 Markdown 原文'"
        @click="handleCopyPlan"
      >
        <span class="copy-icon">{{ isPlanCopied ? '✓' : '📋' }}</span>
        <span>{{ isPlanCopied ? '已复制' : '复制方案' }}</span>
      </button>
      <div class="intervention-desc md-content" v-html="renderedDescription"></div>
    </div>

    <!-- 0. 架构方案审查与审批 (Plan Approval) -->
    <div v-if="formKind === 'plan_approval'" class="options-container plan-approval-box">
      <div class="plan-approval-banner">
        <span class="banner-icon">🛡️</span>
        <div class="banner-text">
          <strong>请确认方案与审查情况</strong>
          <span>请审阅上述方案和已有审查情况。批准后 Agent 将继续执行；如需重试审查或修改方案，可提出意见并打回。</span>
        </div>
      </div>

      <!-- 如果有子选项（例如可选架构路径），支持选择 -->
      <div v-if="formOptions.length > 0" class="list-box plan-options-list">
        <div
          v-for="opt in formOptions"
          :key="opt.id"
          class="option-item"
          :class="{ selected: singleSelectedId === opt.id }"
          @click="singleSelectedId = opt.id"
        >
          <div class="radio-circle">
            <div class="radio-inner" v-if="singleSelectedId === opt.id"></div>
          </div>
          <div class="option-text-wrap">
            <span class="option-label">{{ opt.label }}</span>
            <small v-if="opt.description" class="option-sub">{{ opt.description }}</small>
          </div>
        </div>
      </div>

      <!-- 快速决策操作栏 -->
      <div class="plan-decision-actions">
        <button
          type="button"
          class="choice-btn approve-btn"
          :disabled="isSending"
          @click="handlePlanApprove"
        >
          <span class="choice-icon">✅</span>
          <span>{{ isSending ? '提交中…' : '批准方案并开始执行' }}</span>
        </button>

        <button
          type="button"
          class="choice-btn revise-btn"
          :class="{ active: showRevisionInput }"
          :disabled="isSending"
          @click="toggleRevisionInput"
        >
          <span class="choice-icon">🔄</span>
          <span>{{ showRevisionInput ? '收起修改建议' : '提出修改建议 / 打回推演' }}</span>
        </button>
      </div>

      <!-- 打回修改建议输入区 (展开/显式) -->
      <div v-if="showRevisionInput" class="plan-revision-wrap">
        <label class="revision-label" for="plan-revision-field">
          <span>修改建议与打回意见（提交后将打回 AI 重新推演方案）:</span>
        </label>
        <textarea
          id="plan-revision-field"
          ref="planRevisionRef"
          v-model="customWriteInText"
          class="intervention-textarea revision-textarea"
          placeholder="例如：请考虑边界情况下的并发性能，并补充单元测试方案后再重新审查..."
          rows="3"
        />
        <div class="revision-actions">
          <button
            type="button"
            class="submit-revision-btn"
            :disabled="!customWriteInText.trim() || isSending"
            @click="handlePlanRejectAndRevise"
          >
            <span>{{ isSending ? '提交中…' : '打回并要求重新推演方案' }}</span>
          </button>
        </div>
      </div>
    </div>

    <div v-if="formKind === 'gate_intervention'" class="options-container text-input-box">
      <button v-if="keepPaused" type="button" class="choice-btn" @click="keepPaused = false">已暂停 · 查看处理选项</button>
      <template v-else>
        <textarea v-model="customWriteInText" class="intervention-textarea" rows="3"
          placeholder="可补充处理指令，留空则让模型调整做法" />
        <div class="plan-decision-actions">
          <button type="button" class="choice-btn approve-btn" :disabled="isSending"
            @click="submitAnswer(customWriteInText.trim() || '【门禁介入】继续执行，请调整处理方式。')">
            {{ customWriteInText.trim() ? '补充指令并继续' : '继续执行' }}
          </button>
          <button type="button" class="choice-btn" :disabled="isSending" @click="keepPaused = true">保持暂停</button>
          <button type="button" class="choice-btn revise-btn" :disabled="isSending"
            @click="submitAnswer('【门禁介入】结束任务。')">结束任务</button>
        </div>
      </template>
    </div>

    <div v-if="formKind === 'stage_review_arbitration'" class="plan-decision-actions">
      <button type="button" class="choice-btn approve-btn" :disabled="isSending || !humanForm?.requestId" @click="approveStageRepair">
        移交终审核对
      </button>
      <button type="button" class="choice-btn revise-btn" :disabled="isSending" @click="submitAnswer('【阶段仲裁】保留原记录。')">
        保留原记录
      </button>
    </div>

    <div v-if="isManualFinalReview" class="plan-decision-actions">
      <button type="button" class="choice-btn approve-btn" :disabled="isSending || !humanForm?.requestId" @click="submitFinalReviewDecision(true)">
        {{ isFinalReviewTakeover ? '确认接管终审' : '确认这条已修复' }}
      </button>
      <button type="button" class="choice-btn revise-btn" :disabled="isSending || !humanForm?.requestId" @click="submitFinalReviewDecision(false)">
        {{ isFinalReviewTakeover ? '保留 AI 终审' : '保留为未解决' }}
      </button>
    </div>

    <!-- 1. 二次确认 (Confirm) -->
    <div v-if="formKind === 'confirm'" class="options-container confirm-box">
      <button
        type="button"
        class="choice-btn confirm-btn"
        :class="{ active: confirmValue === true }"
        @click="confirmValue = true"
      >
        <span class="choice-icon">✓</span>
        <span>确认执行</span>
      </button>
      <button
        type="button"
        class="choice-btn cancel-btn"
        :class="{ active: confirmValue === false }"
        @click="confirmValue = false"
      >
        <span class="choice-icon">✕</span>
        <span>取消并终止</span>
      </button>
    </div>

    <!-- 2. 单选 (Single Select) -->
    <div v-else-if="formKind === 'single_select'" class="options-container list-box">
      <div
        v-for="opt in formOptions"
        :key="opt.id"
        class="option-item"
        :class="{ selected: singleSelectedId === opt.id }"
        @click="singleSelectedId = opt.id"
      >
        <div class="radio-circle">
          <div class="radio-inner" v-if="singleSelectedId === opt.id"></div>
        </div>
        <div class="option-text-wrap">
          <span class="option-label">{{ opt.label }}</span>
          <small v-if="opt.description" class="option-sub">{{ opt.description }}</small>
        </div>
      </div>
    </div>

    <!-- 3. 多选 (Multi Select) -->
    <div v-else-if="formKind === 'multi_select'" class="options-container list-box">
      <div class="multi-select-toolbar">
        <span>已选 {{ multiSelectedIds.length }}/{{ formOptions.length }} 项</span>
        <div class="toolbar-actions">
          <button type="button" class="mini-btn" @click="selectAll">全选</button>
          <button type="button" class="mini-btn" @click="clearAll">清空</button>
        </div>
      </div>
      <div
        v-for="opt in formOptions"
        :key="opt.id"
        class="option-item"
        :class="{ selected: multiSelectedIds.includes(opt.id) }"
        @click="toggleMultiOption(opt.id)"
      >
        <div class="checkbox-box" :class="{ checked: multiSelectedIds.includes(opt.id) }">
          <svg v-if="multiSelectedIds.includes(opt.id)" viewBox="0 0 24 24"><polyline points="20 6 9 17 4 12"/></svg>
        </div>
        <div class="option-text-wrap">
          <span class="option-label">{{ opt.label }}</span>
          <small v-if="opt.description" class="option-sub">{{ opt.description }}</small>
        </div>
      </div>
    </div>

    <!-- 4. 本地文件/文件夹选择器 (File Picker) -->
    <div v-else-if="formKind === 'file_picker'" class="options-container file-box">
      <div class="file-picker-trigger" @click="handlePickFile">
        <span class="picker-icon">📁</span>
        <div class="picker-hint">
          <strong>点击选择本地文件或目录</strong>
          <span>支持 CSV, JSON, TXT, Excel, 代码文件等</span>
        </div>
        <button type="button" class="btn-picker-action">浏览文件…</button>
      </div>
      <div v-if="selectedFilePaths.length" class="selected-files-list">
        <div v-for="(path, idx) in selectedFilePaths" :key="idx" class="file-chip">
          <span class="file-chip-name">{{ path }}</span>
          <button type="button" class="file-chip-del" @click.stop="removeFile(idx)">×</button>
        </div>
      </div>
    </div>

    <!-- 5. 纯文本问答输入 (Text Prompt / 问答) -->
    <div v-else-if="formKind === 'text'" class="options-container text-input-box">
      <textarea
        ref="textInputRef"
        v-model="customWriteInText"
        class="intervention-textarea"
        :placeholder="props.humanForm?.placeholder || '请输入你的回复或指示… (按 Enter 提交，Shift+Enter 换行)'"
        rows="3"
        @keydown.enter.exact.prevent="handleFormSubmit"
      />
    </div>

    <!-- 6. 极致灵活自定义 HTML 交互微应用 (Custom HTML Mini-App) -->
    <div v-else-if="formKind === 'custom_html' || customHtmlCode" class="options-container custom-html-box">
      <HtmlPreviewBlock
        :code="customHtmlCode"
        :height="360"
        @agent-submit="handleCustomHtmlSubmit"
        @agent-cancel="handleCustomHtmlCancel"
      />
    </div>

    <!-- 7. 兜底/附加补充输入框 (在选择题/确认题下方提供可选补充说明) -->
    <div
      v-if="formKind !== 'custom_html' && formKind !== 'text' && formKind !== 'plan_approval' && formKind !== 'stage_review_arbitration' && formKind !== 'gate_intervention' && !isManualFinalReview && !customHtmlCode"
      class="write-in-wrap"
      @click="focusWriteInInput"
    >
      <label class="write-in-label" for="intervention-write-in-field">
        <span>补充说明 / 自定义要求（可选）:</span>
      </label>
      <input
        id="intervention-write-in-field"
        ref="writeInInputRef"
        v-model="customWriteInText"
        type="text"
        class="write-in-input"
        placeholder="如果以上选项不符合，可在此输入补充意见后提交…"
        @keydown.enter.prevent="handleFormSubmit"
      />
    </div>

    <!-- 提交动作栏 (非自定义 HTML 时展示标准提交按钮) -->
    <div v-if="formKind !== 'custom_html' && formKind !== 'plan_approval' && formKind !== 'stage_review_arbitration' && formKind !== 'gate_intervention' && !isManualFinalReview && !customHtmlCode" class="intervention-actions">
      <button
        type="button"
        class="submit-intervention-btn"
        :disabled="!canSubmit || isSending"
        @click="handleFormSubmit"
      >
        <span>{{ isSending ? '提交中…' : '提交反馈' }}</span>
        <svg viewBox="0 0 24 24"><path d="M5 12h14M12 5l7 7-7 7"/></svg>
      </button>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from "vue";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { AgentHumanForm, AgentHumanFormKind } from "./types";
import { renderMarkdown } from "./format";
import { withPlanDecision } from "./planDecision";
import HtmlPreviewBlock from "../charts/HtmlPreviewBlock.vue";

const props = defineProps<{
  humanForm: AgentHumanForm | null;
  waitKey?: string | null;
  pauseReason?: string;
  isSending?: boolean;
}>();

const emit = defineEmits<{
  submit: [answer: string, waitKey?: string | null];
  cancel: [];
}>();

function submitAnswer(answer: string) {
  emit("submit", answer, props.waitKey);
}

const keepPaused = ref(false);
const formKind = computed<AgentHumanFormKind>(() => {
  if (props.humanForm?.kind) return props.humanForm.kind;
  if (props.humanForm?.html) return "custom_html";
  if (props.humanForm?.options && props.humanForm.options.length > 0) return "single_select";
  return "text";
});

const formTitle = computed(() => props.humanForm?.title || props.pauseReason || "请提供反馈或确认下一步");
const isFinalReviewTakeover = computed(() => formKind.value === "final_review_takeover");
const isManualFinalReview = computed(() => formKind.value === "manual_final_review_finding" || isFinalReviewTakeover.value);
const formDescription = computed(() => props.humanForm?.description || "");
const formOptions = computed(() => props.humanForm?.options || []);
const customHtmlCode = computed(() => props.humanForm?.html || (props.humanForm?.kind === "custom_html" ? props.humanForm.description || "" : ""));

const renderedTitle = computed(() => {
  const t = formTitle.value;
  if (t && (t.includes("\n") || t.startsWith("#") || t.includes("**") || t.includes("- ") || t.includes("`") || t.length > 80)) {
    return renderMarkdown(t);
  }
  return "";
});

const renderedDescription = computed(() => {
  if (!formDescription.value) return "";
  return renderMarkdown(formDescription.value);
});

const isPlanCopied = ref(false);
let copyPlanTimer: ReturnType<typeof setTimeout> | null = null;

async function handleCopyPlan() {
  const content = formDescription.value || "";
  if (!content) return;

  let success = false;
  if (navigator.clipboard && window.isSecureContext) {
    try {
      await navigator.clipboard.writeText(content);
      success = true;
    } catch {
      success = false;
    }
  }

  if (!success) {
    try {
      const textarea = document.createElement("textarea");
      textarea.value = content;
      textarea.style.position = "fixed";
      textarea.style.opacity = "0";
      textarea.style.left = "-9999px";
      document.body.appendChild(textarea);
      textarea.focus();
      textarea.select();
      success = document.execCommand("copy");
      document.body.removeChild(textarea);
    } catch {
      success = false;
    }
  }

  if (success) {
    isPlanCopied.value = true;
    if (copyPlanTimer) clearTimeout(copyPlanTimer);
    copyPlanTimer = setTimeout(() => {
      isPlanCopied.value = false;
      copyPlanTimer = null;
    }, 2000);
  }
}

onUnmounted(() => {
  if (copyPlanTimer) {
    clearTimeout(copyPlanTimer);
    copyPlanTimer = null;
  }
});

const formTypeLabel = computed(() => {
  switch (formKind.value) {
    case "confirm": return "操作确认";
    case "single_select": return "单项选择";
    case "multi_select": return "多项选择";
    case "file_picker": return "文件上传";
    case "custom_html": return "自定义交互应用";
    case "gate_intervention": return "门禁介入";
    case "stage_review_arbitration": return "阶段审查仲裁";
    case "manual_final_review_finding": return "终审逐条复核";
    case "final_review_takeover": return "终审接管";
    case "plan_approval": return "方案审查与审批";
    case "text": return "问答输入";
    default: return "问答输入";
  }
});

// 状态与引用
const textInputRef = ref<HTMLTextAreaElement | null>(null);
const writeInInputRef = ref<HTMLInputElement | null>(null);
const planRevisionRef = ref<HTMLTextAreaElement | null>(null);
const showRevisionInput = ref(false);

function toggleRevisionInput() {
  showRevisionInput.value = !showRevisionInput.value;
  if (showRevisionInput.value) {
    nextTick(() => {
      planRevisionRef.value?.focus();
    });
  }
}

function approveStageRepair() {
  const id = props.humanForm?.requestId;
  if (!id || props.isSending) return;
  submitAnswer(`【阶段仲裁】问题移交终审核对。\n<!--stage-review-approval:${id}-->`);
}

function submitFinalReviewDecision(confirmedFixed: boolean) {
  const id = props.humanForm?.requestId;
  if (!id || props.isSending) return;
  if (isFinalReviewTakeover.value) {
    submitAnswer(confirmedFixed
      ? `【终审接管】确认转人工验收。\n<!--final-review-takeover:${id}-->`
      : "【终审接管】保留 AI 终审。");
    return;
  }
  submitAnswer(confirmedFixed
    ? `【终审复核】确认已修复。\n<!--final-review-fixed:${id}-->`
    : `【终审复核】保留未解决。\n<!--final-review-open:${id}-->`);
}

function handlePlanApprove() {
  if (props.isSending) return;
  const parts: string[] = ["【方案已批准】批准方案，请开始执行后续写入与测试步骤。"];
  if (formOptions.value.length > 0 && singleSelectedId.value) {
    const matched = formOptions.value.find((o) => o.id === singleSelectedId.value);
    parts.push(`【所选方案选项】: ${matched?.label || singleSelectedId.value}`);
  }
  if (customWriteInText.value.trim()) {
    parts.push(`【补充执行要求】: ${customWriteInText.value.trim()}`);
  }
  submitAnswer(withPlanDecision(parts.join("\n"), true));
}

function handlePlanRejectAndRevise() {
  if (!customWriteInText.value.trim() || props.isSending) return;
  const note = customWriteInText.value.trim();
  const feedback = `【方案打回修改】请重新审视并按以下意见修改方案后再提交审查：\n${note}`;
  submitAnswer(withPlanDecision(feedback, false));
}

const confirmValue = ref<boolean | null>(
  typeof props.humanForm?.defaultValue === "boolean" ? props.humanForm.defaultValue : true
);
const singleSelectedId = ref<string>(
  typeof props.humanForm?.defaultValue === "string"
    ? props.humanForm.defaultValue
    : formOptions.value[0]?.id || ""
);
const multiSelectedIds = ref<string[]>(
  Array.isArray(props.humanForm?.defaultValue) ? props.humanForm.defaultValue : []
);
const selectedFilePaths = ref<string[]>([]);
const customWriteInText = ref(
  formKind.value === "text" && typeof props.humanForm?.defaultValue === "string"
    ? props.humanForm.defaultValue
    : ""
);

function focusWriteInInput() {
  writeInInputRef.value?.focus();
}

onMounted(() => {
  nextTick(() => {
    if (formKind.value === "text") {
      textInputRef.value?.focus();
    }
  });
});

function toggleMultiOption(id: string) {
  const index = multiSelectedIds.value.indexOf(id);
  if (index >= 0) {
    multiSelectedIds.value.splice(index, 1);
  } else {
    multiSelectedIds.value.push(id);
  }
}

function selectAll() {
  multiSelectedIds.value = formOptions.value.map((o) => o.id);
}

function clearAll() {
  multiSelectedIds.value = [];
}

async function handlePickFile() {
  try {
    const selected = await openDialog({
      multiple: true,
      directory: false,
      title: "请选择要提供给 Agent 的文件",
    });
    if (selected) {
      if (Array.isArray(selected)) {
        selectedFilePaths.value = [...new Set([...selectedFilePaths.value, ...selected])];
      } else {
        selectedFilePaths.value = [...new Set([...selectedFilePaths.value, selected])];
      }
    }
  } catch (e) {
    console.error("打开文件选择器失败:", e);
  }
}

function removeFile(index: number) {
  selectedFilePaths.value.splice(index, 1);
}

const canSubmit = computed(() => {
  if (formKind.value === "text") return customWriteInText.value.trim().length > 0;
  if (customWriteInText.value.trim()) return true;
  if (formKind.value === "confirm") return confirmValue.value !== null;
  if (formKind.value === "single_select") return !!singleSelectedId.value;
  if (formKind.value === "multi_select") return multiSelectedIds.value.length > 0;
  if (formKind.value === "file_picker") return selectedFilePaths.value.length > 0;
  return true;
});

function handleFormSubmit() {
  if (!canSubmit.value || props.isSending) return;

  if (formKind.value === "text") {
    submitAnswer(customWriteInText.value.trim());
    return;
  }

  const parts: string[] = [];

  if (formKind.value === "confirm") {
    parts.push(`【确认状态】: ${confirmValue.value ? "确认执行" : "取消操作"}`);
  } else if (formKind.value === "single_select") {
    const matched = formOptions.value.find((o) => o.id === singleSelectedId.value);
    parts.push(`【选择项】: ${matched?.label || singleSelectedId.value}`);
  } else if (formKind.value === "multi_select") {
    const labels = multiSelectedIds.value.map((id) => {
      const opt = formOptions.value.find((o) => o.id === id);
      return opt?.label || id;
    });
    parts.push(`【已选项】: ${labels.join(", ")}`);
  } else if (formKind.value === "file_picker") {
    parts.push(`【已选文件路径】:\n${selectedFilePaths.value.map((p) => `- ${p}`).join("\n")}`);
  }

  if (customWriteInText.value.trim()) {
    parts.push(`【补充说明】: ${customWriteInText.value.trim()}`);
  }

  submitAnswer(parts.join("\n"));
}

function handleCustomHtmlSubmit(data: any) {
  let text = "";
  if (typeof data === "string") {
    text = data;
  } else {
    try {
      text = JSON.stringify(data, null, 2);
    } catch {
      text = String(data);
    }
  }
  submitAnswer(text);
}

function handleCustomHtmlCancel(reason: string) {
  submitAnswer(`【用户取消了操作】: ${reason}`);
}
</script>

<style scoped>
.manual-review-evidence {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.human-intervention-card {
  margin: 12px 0;
  padding: 16px 18px;
  border: 1px solid rgba(251, 191, 36, 0.3);
  border-radius: 12px;
  background: var(--theme-bg-panel, #18181b);
  box-shadow: var(--theme-shadow, 0 4px 24px rgba(0, 0, 0, 0.4));
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
}

.card-top-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 10px;
}

.card-badge {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 2px 8px;
  border-radius: 99px;
  background: rgba(251, 191, 36, 0.12);
  border: 1px solid rgba(251, 191, 36, 0.25);
  color: var(--theme-status-warning, #fbbf24);
  font-size: 11px;
  font-weight: 600;
}

.pulse-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #fbbf24;
  box-shadow: 0 0 8px #fbbf24;
}

.card-prompt-type {
  color: var(--theme-text-secondary, #8e8e93);
  font-size: 11px;
}

.intervention-title {
  margin: 0 0 6px 0;
  color: var(--theme-text-primary, #f4f4f5);
  font-size: 14.5px;
  font-weight: 650;
  line-height: 1.4;
}

.intervention-title-md {
  margin: 0 0 10px 0;
  color: var(--theme-text-primary, #f4f4f5);
  font-size: 13.5px;
  line-height: 1.6;
}

.intervention-title-md :deep(h1),
.intervention-title-md :deep(h2),
.intervention-title-md :deep(h3),
.intervention-title-md :deep(h4) {
  margin: 8px 0 4px 0;
  color: var(--theme-text-primary, #f4f4f5);
  font-size: 14px;
  font-weight: 650;
}

.intervention-title-md :deep(p) {
  margin: 4px 0;
}

.intervention-title-md :deep(ul),
.intervention-title-md :deep(ol) {
  margin: 4px 0;
  padding-left: 20px;
}

.intervention-title-md :deep(li) {
  margin: 2px 0;
}

.intervention-desc-wrapper {
  position: relative;
  width: 100%;
}

.copy-plan-btn {
  position: absolute;
  top: 0;
  right: 0;
  z-index: 2;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 3px 8px;
  font-size: 11.5px;
  font-weight: 500;
  color: var(--theme-text-secondary, #a1a1aa);
  background: rgba(var(--theme-foreground-rgb), 0.06);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
  border-radius: 6px;
  cursor: pointer;
  transition: all 0.2s ease;
  user-select: none;
  backdrop-filter: blur(4px);
}

.copy-plan-btn:hover {
  color: var(--theme-text-primary, #e4e4e7);
  background: rgba(var(--theme-foreground-rgb), 0.12);
  border-color: rgba(var(--theme-foreground-rgb), 0.2);
}

.copy-plan-btn.copied {
  color: var(--theme-status-success, #34d399);
  background: rgba(52, 211, 153, 0.12);
  border-color: rgba(52, 211, 153, 0.3);
}

.copy-plan-btn .copy-icon {
  font-size: 12px;
  line-height: 1;
}

.is-plan-approval .intervention-desc-wrapper.is-plan .intervention-desc {
  padding-right: 88px;
}

.intervention-desc {
  margin: 0 0 12px 0;
  color: var(--theme-text-secondary, #a1a1aa);
  font-size: 12.5px;
  line-height: 1.5;
}

.intervention-desc :deep(p) {
  margin: 4px 0;
}

.intervention-desc :deep(ul),
.intervention-desc :deep(ol) {
  margin: 4px 0;
  padding-left: 20px;
}

.intervention-desc :deep(li) {
  margin: 2px 0;
}

.options-container {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-bottom: 12px;
}

/* 确认按钮组 */
.confirm-box {
  flex-direction: row;
  gap: 10px;
}

.choice-btn {
  flex: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 10px 16px;
  border-radius: 8px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
  background: var(--theme-bg-panel, #1f1f23);
  color: var(--theme-text-secondary, #a1a1aa);
  font-size: 13px;
  font-weight: 600;
  cursor: pointer;
  transition: all 0.15s;
}

.confirm-btn.active {
  background: rgba(46, 213, 115, 0.15);
  border-color: #2ed573;
  color: var(--theme-status-success, #2ed573);
}

.cancel-btn.active {
  background: rgba(255, 71, 87, 0.15);
  border-color: #ff4757;
  color: var(--theme-status-danger, #ff4757);
}

/* 选项列表 */
.list-box {
  gap: 6px;
}

.multi-select-toolbar {
  display: flex;
  justify-content: space-between;
  align-items: center;
  color: var(--theme-text-secondary, #8e8e93);
  font-size: 11.5px;
  margin-bottom: 2px;
}

.mini-btn {
  border: 0;
  color: var(--theme-text-secondary, #a1a1aa);
  background: transparent;
  cursor: pointer;
  padding: 2px 6px;
  font-size: 11.5px;
  border-radius: 4px;
}
.mini-btn:hover { color: var(--theme-text-primary, #fff); background: rgba(var(--theme-foreground-rgb), 0.08); }

.option-item {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 12px;
  border-radius: 8px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.08);
  background: var(--theme-bg-panel, #1f1f23);
  cursor: pointer;
  transition: all 0.12s;
}

.option-item:hover {
  background: var(--theme-bg-raised, #27272a);
  border-color: rgba(var(--theme-foreground-rgb), 0.15);
}

.option-item.selected {
  background: rgba(108, 99, 255, 0.12);
  border-color: var(--accent);
}

.radio-circle {
  width: 16px;
  height: 16px;
  border-radius: 50%;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.3);
  display: grid;
  place-items: center;
}
.option-item.selected .radio-circle {
  border-color: var(--accent);
}
.radio-inner {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--accent);
}

.checkbox-box {
  width: 16px;
  height: 16px;
  border-radius: 4px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.3);
  display: grid;
  place-items: center;
}
.checkbox-box.checked {
  background: var(--accent);
  border-color: var(--accent);
}
.checkbox-box svg {
  width: 11px;
  height: 11px;
  stroke: var(--on-accent);
  stroke-width: 2.5;
  fill: none;
}

.option-text-wrap {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.option-label {
  color: var(--theme-text-primary, #f4f4f5);
  font-size: 13px;
  font-weight: 550;
}
.option-sub {
  color: var(--theme-text-secondary, #8e8e93);
  font-size: 11.5px;
}

/* 文件选择器 */
.file-picker-trigger {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 12px 14px;
  border: 1px dashed rgba(var(--theme-foreground-rgb), 0.2);
  border-radius: 8px;
  background: var(--theme-bg-base, #141416);
  cursor: pointer;
  transition: all 0.15s;
}
.file-picker-trigger:hover {
  border-color: var(--accent);
  background: rgba(108, 99, 255, 0.04);
}
.picker-icon { font-size: 20px; }
.picker-hint { flex: 1; display: flex; flex-direction: column; gap: 2px; }
.picker-hint strong { color: var(--theme-text-primary, #f4f4f5); font-size: 12.5px; }
.picker-hint span { color: var(--theme-text-muted, #71717a); font-size: 11px; }
.btn-picker-action {
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.15);
  border-radius: 6px;
  padding: 5px 12px;
  color: var(--theme-text-primary, #f4f4f5);
  background: var(--theme-bg-raised, #27272a);
  font-size: 12px;
  cursor: pointer;
}

.selected-files-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 6px;
}
.file-chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 3px 8px;
  background: var(--theme-bg-panel, #1f1f23);
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
  border-radius: 6px;
  font-size: 11.5px;
  color: var(--theme-text-primary, #e4e4e7);
}
.file-chip-name {
  max-width: 320px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.file-chip-del {
  border: 0;
  background: transparent;
  color: var(--theme-text-muted, #71717a);
  cursor: pointer;
  font-size: 14px;
  line-height: 1;
}
.file-chip-del:hover { color: var(--theme-status-danger, #ff4757); }

/* 纯文本问答输入框 */
.text-input-box {
  margin-bottom: 8px;
}
.intervention-textarea {
  width: 100%;
  padding: 10px 12px;
  border-radius: 8px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.15);
  background: var(--theme-bg-base, #121214);
  color: var(--theme-text-primary, #f4f4f5);
  font-family: inherit;
  font-size: 13.5px;
  line-height: 1.5;
  outline: none;
  resize: vertical;
  min-height: 76px;
  box-sizing: border-box;
  transition: all 0.15s ease;
}
.intervention-textarea:focus {
  border-color: #fbbf24;
  box-shadow: 0 0 0 2px rgba(251, 191, 36, 0.15);
}
.intervention-textarea::placeholder {
  color: var(--theme-text-muted, #71717a);
}

/* 自定义补充输入 */
.write-in-wrap {
  margin-top: 10px;
  display: flex;
  flex-direction: column;
  gap: 4px;
  cursor: text;
}
.write-in-label {
  color: var(--theme-text-secondary, #8e8e93);
  font-size: 11px;
  cursor: pointer;
  user-select: none;
}
.write-in-input {
  display: block;
  width: 100%;
  padding: 8px 10px;
  border-radius: 6px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
  background: var(--theme-bg-base, #121214);
  color: var(--theme-text-primary, #f4f4f5);
  font-family: inherit;
  font-size: 12.5px;
  line-height: 1.5;
  min-height: 36px;
  outline: none;
  box-sizing: border-box;
  transition: all 0.15s ease;
}
.write-in-input:focus {
  border-color: #fbbf24;
  box-shadow: 0 0 0 2px rgba(251, 191, 36, 0.12);
}

/* 提交按钮 */
.intervention-actions {
  display: flex;
  justify-content: flex-end;
  margin-top: 14px;
}

.submit-intervention-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 6px 16px;
  border-radius: 6px;
  border: 0;
  background: var(--theme-inverse-bg, #f4f4f5);
  color: var(--theme-on-inverse, #18181b);
  font-size: 12.5px;
  font-weight: 600;
  cursor: pointer;
  transition: all 0.15s;
}
.submit-intervention-btn svg {
  width: 14px;
  height: 14px;
  stroke: currentColor;
  stroke-width: 2;
  fill: none;
}
.submit-intervention-btn:hover:not(:disabled) {
  background: var(--theme-inverse-bg, #ffffff);
  transform: translateY(-1px);
}
.submit-intervention-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

/* 📋 架构方案审查与审批卡片专用美化 */
.human-intervention-card.is-plan-approval {
  border: 1px solid rgba(99, 102, 241, 0.4);
  background: linear-gradient(180deg, var(--theme-bg-panel, #181822) 0%, var(--theme-bg-base, #121217) 100%);
  box-shadow: var(--theme-shadow, 0 6px 28px rgba(0, 0, 0, 0.55), 0 0 20px rgba(99, 102, 241, 0.1));
}

.card-badge.plan-badge {
  background: rgba(99, 102, 241, 0.15);
  border: 1px solid rgba(99, 102, 241, 0.4);
  color: var(--theme-status-accent, #a5b4fc);
}

.card-badge.plan-badge .pulse-dot {
  background: #818cf8;
  box-shadow: 0 0 8px #818cf8;
}

.plan-approval-banner {
  display: flex;
  gap: 12px;
  align-items: flex-start;
  padding: 12px 14px;
  border-radius: 8px;
  background: rgba(99, 102, 241, 0.08);
  border: 1px solid rgba(99, 102, 241, 0.25);
  margin-bottom: 14px;
}

.banner-icon {
  font-size: 20px;
  flex-shrink: 0;
  line-height: 1.2;
}

.banner-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.banner-text strong {
  font-size: 13px;
  color: var(--theme-text-primary, #e0e7ff);
}

.banner-text span {
  font-size: 12px;
  color: var(--theme-status-info, #94a3b8);
  line-height: 1.4;
}

.plan-options-list {
  margin-bottom: 14px;
}

.plan-decision-actions {
  display: flex;
  gap: 12px;
  margin-top: 14px;
  flex-wrap: wrap;
}

.approve-btn {
  flex: 1;
  min-width: 200px;
  background: linear-gradient(135deg, #10b981 0%, #059669 100%) !important;
  color: #fff !important;
  border: none !important;
  font-weight: 650;
  padding: 10px 18px;
  box-shadow: 0 2px 12px rgba(16, 185, 129, 0.35);
  transition: all 0.2s ease;
}

.approve-btn:hover:not(:disabled) {
  background: linear-gradient(135deg, #059669 0%, #047857 100%) !important;
  transform: translateY(-1px);
  box-shadow: 0 4px 16px rgba(16, 185, 129, 0.45);
}

.revise-btn {
  background: rgba(var(--theme-foreground-rgb), 0.05) !important;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.15) !important;
  color: var(--theme-text-primary, #cbd5e1) !important;
  padding: 10px 16px;
  transition: all 0.2s ease;
}

.revise-btn:hover:not(:disabled) {
  background: rgba(var(--theme-foreground-rgb), 0.1) !important;
  border-color: rgba(245, 158, 11, 0.4) !important;
  color: var(--theme-status-warning, #fbbf24) !important;
}

.revise-btn.active {
  border-color: #f59e0b !important;
  background: rgba(245, 158, 11, 0.12) !important;
  color: var(--theme-status-warning, #f59e0b) !important;
}

.plan-revision-wrap {
  margin-top: 12px;
  padding: 12px;
  border-radius: 8px;
  background: var(--theme-inset-bg, rgba(0, 0, 0, 0.35));
  border: 1px solid rgba(245, 158, 11, 0.3);
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.revision-label {
  font-size: 12px;
  font-weight: 600;
  color: var(--theme-status-warning, #fbbf24);
}

.revision-textarea {
  width: 100%;
  resize: vertical;
  background: var(--theme-bg-base, #111113);
  border: 1px solid var(--theme-border, #27272a);
  border-radius: 6px;
  padding: 8px 10px;
  color: var(--theme-text-primary, #f4f4f5);
  font-size: 12.5px;
  line-height: 1.5;
}

.revision-textarea:focus {
  border-color: #f59e0b;
  outline: none;
}

.revision-actions {
  display: flex;
  justify-content: flex-end;
}

.submit-revision-btn {
  background: #f59e0b;
  color: #18181b;
  border: none;
  border-radius: 6px;
  padding: 7px 16px;
  font-size: 12px;
  font-weight: 650;
  cursor: pointer;
  transition: all 0.15s ease;
}

.submit-revision-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.submit-revision-btn:hover:not(:disabled) {
  background: #fbbf24;
  transform: translateY(-1px);
}
</style>
