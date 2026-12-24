<template>
  <div ref="root" class="rich-content-stream" :class="{ 'is-live-streaming': renderState.streaming }" @pointerdown="trackSelectionGesture" @click="handleCopyClick">
    <template v-for="(block, idx) in displayBlocks" :key="idx">
      <div
        v-if="block.type === 'markdown'"
        class="markdown-segment markdown-content"
        v-html="getBlockHtml(block, idx)"
      ></div>
      <MarkdownImageGallery
        v-else-if="block.type === 'images'"
        :images="block.images || []"
      />
      <EChartsBlock
        v-else-if="block.type === 'echarts'"
        :code="block.content"
      />
      <MermaidBlock
        v-else-if="block.type === 'mermaid'"
        :code="block.content"
      />
    </template>
  </div>
</template>

<script lang="ts">
import DOMPurify from "dompurify";
import { renderMarkdown } from "../agent/format";

const sanitizeCache = new Map<string, string>();
const MAX_SANITIZE_CACHE = 800;
const MAX_SANITIZE_LENGTH = 60000;

function renderSegmentMarkdown(segment: string, cache: boolean): string {
  const cacheable = cache && segment.length <= MAX_SANITIZE_LENGTH;
  const cached = cacheable ? sanitizeCache.get(segment) : undefined;
  if (cached !== undefined) {
    sanitizeCache.delete(segment);
    sanitizeCache.set(segment, cached);
    return cached;
  }
  const sanitized = DOMPurify.sanitize(renderMarkdown(segment, { cache }), {
    FORBID_TAGS: ["form", "iframe", "object", "embed", "script", "style"],
    USE_PROFILES: { html: true, svg: true, mathMl: true },
  });
  if (cacheable) {
    if (sanitizeCache.size >= MAX_SANITIZE_CACHE) {
      const oldestKeys = Array.from(sanitizeCache.keys()).slice(0, 100);
      for (const k of oldestKeys) sanitizeCache.delete(k);
    }
    sanitizeCache.set(segment, sanitized);
  }
  return sanitized;
}

function renderMarkdownPreview(segment: string): string {
  // A draft can still grow when the typing animation is paused or skipped.
  return DOMPurify.sanitize(renderMarkdown(segment, { cache: false }), {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ["form", "iframe", "object", "embed", "script", "style", "img", "video", "audio", "source"],
    FORBID_ATTR: ["style", "href", "src", "srcset"],
  });
}
</script>

<script setup lang="ts">
import { computed, defineAsyncComponent, onBeforeUnmount, ref, shallowRef, watch } from "vue";
import { marked } from "marked";
import { copyPlainText } from "../../utils/clipboard";
import { getSelectionIn } from "../../utils/selection";
import { resolvePreviewImages } from "./previewImages";
import MarkdownImageGallery from './MarkdownImageGallery.vue';
import { standaloneImages, type MarkdownImage } from './markdownImages';

const EChartsBlock = defineAsyncComponent(() => import("./EChartsBlock.vue"));
const MermaidBlock = defineAsyncComponent(() => import("./MermaidBlock.vue"));

interface ContentBlock {
  type: "markdown" | "echarts" | "mermaid" | "images";
  content: string;
  html?: string;
  images?: MarkdownImage[];
}

const props = withDefaults(
  defineProps<{
    content: string;
    compactHtml?: boolean;
    artifactId?: string;
    streaming?: boolean;
    markdownPreview?: boolean;
  }>(),
  {
    compactHtml: false,
    streaming: false,
    markdownPreview: false,
  }
);

const root = ref<HTMLElement | null>(null);
const renderInput = computed(() => ({
  content: props.content,
  streaming: props.streaming,
  markdownPreview: props.markdownPreview,
}));
const renderState = shallowRef(renderInput.value);
let selectionPointerId: number | null = null;

function hasContentSelection(): boolean {
  return !!(root.value && getSelectionIn(root.value));
}

function updateRenderedContent() {
  if (selectionPointerId !== null || renderState.value === renderInput.value) return;
  // Replacing v-html detaches the text nodes that anchor the browser's selection.
  if (hasContentSelection()) {
    document.addEventListener("selectionchange", updateRenderedContent);
    return;
  }
  document.removeEventListener("selectionchange", updateRenderedContent);
  renderState.value = renderInput.value;
}

function trackSelectionGesture(event: PointerEvent) {
  if (!event.isPrimary || event.button !== 0 || selectionPointerId !== null) return;
  if (event.target instanceof Element && event.target.closest("button, a, input, textarea, select")) return;
  selectionPointerId = event.pointerId;
  window.addEventListener("pointerup", finishSelectionGesture, true);
  window.addEventListener("pointercancel", finishSelectionGesture, true);
  window.addEventListener("blur", finishSelectionGesture);
}

function clearSelectionGesture() {
  selectionPointerId = null;
  window.removeEventListener("pointerup", finishSelectionGesture, true);
  window.removeEventListener("pointercancel", finishSelectionGesture, true);
  window.removeEventListener("blur", finishSelectionGesture);
}

function finishSelectionGesture(event: Event) {
  if (event instanceof PointerEvent && event.pointerId !== selectionPointerId) return;
  clearSelectionGesture();
  updateRenderedContent();
}

watch(renderInput, updateRenderedContent);
onBeforeUnmount(() => {
  clearSelectionGesture();
  document.removeEventListener("selectionchange", updateRenderedContent);
});

async function handleCopyClick(event: MouseEvent) {
  if (!(event.target instanceof Element)) return;
  const btn = event.target.closest<HTMLButtonElement>(".code-block-header > button.code-copy-btn[data-code]");
  if (!btn?.closest(".code-block-wrapper") || (event.detail > 0 && hasContentSelection())) return;

  const rawCode = btn.getAttribute("data-code");
  if (!rawCode) return;
  let codeText = rawCode;
  try {
    codeText = decodeURIComponent(rawCode);
  } catch { /* Preserve unencoded content. */ }

  const label = btn.dataset.copyLabel ?? btn.textContent ?? "复制";
  btn.dataset.copyLabel = label;
  const copied = await copyPlainText(codeText);
  const feedback = copied ? "已复制" : "复制失败";
  btn.textContent = feedback;
  setTimeout(() => {
    if (btn.textContent === feedback) btn.textContent = label;
  }, 1800);
}

defineEmits<{
  "open-preview": [code: string];
}>();

// 常见 Mermaid 图表开头，用于识别未加反引号围栏的残缺段落
const MERMAID_KEYWORDS = /^(?:flowchart|graph|sequenceDiagram|classDiagram|stateDiagram|erDiagram|gantt|mindmap|pie|gitGraph|journey|quadrantChart|xychart-beta|packet-beta|architecture-beta|kanban)/i;

const parsedBlocks = computed<ContentBlock[]>(() => {
  const { content: text, streaming, markdownPreview } = renderState.value;
  if (!text) return [];
  if (markdownPreview) {
    return [{
      type: "markdown",
      content: text,
      html: renderMarkdownPreview(text),
    }];
  }

  // 使用 marked.lexer 解析顶级 AST Token，完全遵循 Markdown 规范，杜绝代码块穿透
  let tokens: any[] = [];
  try {
    tokens = marked.lexer(text);
  } catch {
    tokens = [];
  }

  if (!tokens || tokens.length === 0) {
    return [{ type: "markdown", content: text, html: renderSegmentMarkdown(text, !streaming) }];
  }

  const blocks: ContentBlock[] = [];
  let accumulatedMarkdown = "";

  function flushMarkdown() {
    const trimmed = accumulatedMarkdown.trim();
    if (trimmed) {
      blocks.push({
        type: "markdown",
        content: trimmed,
        html: renderSegmentMarkdown(trimmed, !streaming),
      });
    }
    accumulatedMarkdown = "";
  }

  for (let i = 0; i < tokens.length; i++) {
    const token = tokens[i];

    const images = standaloneImages(token);
    if (images) {
      flushMarkdown();
      const previous = blocks[blocks.length - 1];
      if (previous?.type === 'images') previous.images!.push(...images);
      else blocks.push({ type: 'images', content: token.raw, images });
      continue;
    }
    if (token.type === 'space' && !accumulatedMarkdown && blocks[blocks.length - 1]?.type === 'images') continue;

    // 1. 顶级代码块 token (```lang ... ```)
    if (token.type === "code") {
      const lang = (token.lang || "").trim().toLowerCase();
      const code = (token.text || "").trim();

      if (lang === "mermaid") {
        flushMarkdown();
        blocks.push({ type: "mermaid", content: code });
        continue;
      } else if (lang === "echarts" || lang === "chart") {
        flushMarkdown();
        blocks.push({ type: "echarts", content: code });
        continue;
      }
    }

    // 2. 顶级段落自愈容错：针对模型漏掉头部反引号或结尾转义为 ``n 的破损图表块
    if (token.type === "paragraph" && token.raw) {
      const rawParagraph = token.raw.trim();
      // 检查是否以 mermaid 裸词开头，且紧跟合法图表语法
      const bareMermaidMatch = rawParagraph.match(/^(?:`*\s*)mermaid[\r\n]+([\s\S]+)$/i);
      if (bareMermaidMatch) {
        let innerCode = bareMermaidMatch[1].trim();
        // 剥离尾部破损的 ``n 或 ``` 标记
        innerCode = innerCode.replace(/[\r\n]+`{2,3}n?$/i, "").trim();
        if (MERMAID_KEYWORDS.test(innerCode)) {
          flushMarkdown();
          blocks.push({ type: "mermaid", content: innerCode });
          continue;
        }
      }
    }

    // 其余普通 token 保持原始文本拼装到 markdown 渲染段中
    accumulatedMarkdown += token.raw || "";
  }

  flushMarkdown();
  return blocks.length ? blocks : [{ type: "markdown", content: text, html: renderSegmentMarkdown(text, !streaming) }];
});

function decorateStreamingTail(html: string): string {
  if (!html || typeof window === "undefined" || !window.DOMParser) return html;
  if (typeof document !== "undefined" && document.hidden) return html;
  try {
    const parser = new DOMParser();
    const doc = parser.parseFromString(html, "text/html");

    const walker = doc.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT);
    let lastTextNode: Text | null = null;
    while (walker.nextNode()) {
      const node = walker.currentNode as Text;
      if (node.textContent && node.textContent.trim().length > 0) {
        lastTextNode = node;
      }
    }

    if (!lastTextNode || !lastTextNode.textContent) {
      return html;
    }

    const fullText = lastTextNode.textContent;
    const trimmed = fullText.trimEnd();
    const trailingSpaces = fullText.slice(trimmed.length);

    // 末尾字符呈现纯透明度渐显阶梯（0.92 -> 0.14）：
    // 上一句完全凝实，新字平滑浮现；仅用纯 opacity 避免 WebKit/Wayland 下 blur 滤镜软光栅化开销
    const opacities = [0.92, 0.80, 0.66, 0.52, 0.38, 0.25, 0.14];
    const tailCount = Math.min(opacities.length, trimmed.length);
    if (tailCount <= 0) return html;

    const activeOpacities = opacities.slice(opacities.length - tailCount);
    const prefix = trimmed.slice(0, trimmed.length - tailCount);
    const tailChars = Array.from(trimmed.slice(trimmed.length - tailCount));

    const parent = lastTextNode.parentNode;
    if (!parent) return html;

    const frag = doc.createDocumentFragment();
    if (prefix) {
      frag.appendChild(doc.createTextNode(prefix));
    }

    for (let i = 0; i < tailChars.length; i++) {
      const span = doc.createElement("span");
      span.className = "stream-tail-fade";
      span.style.opacity = String(activeOpacities[i]);
      span.textContent = tailChars[i];
      frag.appendChild(span);
    }

    if (trailingSpaces) {
      frag.appendChild(doc.createTextNode(trailingSpaces));
    }

    parent.replaceChild(frag, lastTextNode);
    return doc.body.innerHTML;
  } catch {
    return html;
  }
}

// Keep temporary URLs out of both shared Markdown caches. Normal chat and
// streaming previews have no artifact id and keep the existing rendering path.
const resolvedBlocks = shallowRef<ContentBlock[]>();
watch(() => props.artifactId ? { id: props.artifactId, blocks: parsedBlocks.value } : null,
  (source, _, cleanup) => {
    resolvedBlocks.value = undefined;
    if (!source) return;
    cleanup(resolvePreviewImages(source.id, source.blocks, blocks => { resolvedBlocks.value = blocks; }));
  }, { immediate: true, flush: "sync" });
const displayBlocks = computed(() => resolvedBlocks.value ?? parsedBlocks.value);

function getBlockHtml(block: ContentBlock, idx: number): string {
  const { streaming } = renderState.value;
  const baseHtml = block.html ?? renderSegmentMarkdown(block.content, !streaming);
  if (!streaming || idx !== parsedBlocks.value.length - 1) {
    return baseHtml;
  }
  return decorateStreamingTail(baseHtml);
}
</script>

<style scoped>
.rich-content-stream {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 10px;
  width: 100%;
}

.markdown-segment {
  min-width: 0;
  width: 100%;
  color: var(--theme-md-body, #cccccc);
  line-height: 1.7;
  font-size: var(--agent-body, 14px);
  font-family: -apple-system, BlinkMacSystemFont, "Inter", "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif;
  letter-spacing: 0.004em;
  -webkit-font-smoothing: antialiased;
  -moz-osx-font-smoothing: grayscale;
}

.markdown-segment :deep(strong),
.markdown-segment :deep(b) {
  color: var(--theme-text-primary, #f0f0f2);
  font-weight: 600;
}

/* 🌟 类似 ChatGPT 的自然平滑流式渐入微动效（极快但有丝滑渐显质感） */
@keyframes chatgpt-stream-fade-in {
  0% {
    opacity: 0;
    transform: translateY(3px);
  }
  100% {
    opacity: 1;
    transform: translateY(0);
  }
}

.markdown-segment :deep(p),
.markdown-segment :deep(li),
.markdown-segment :deep(pre),
.markdown-segment :deep(blockquote),
.markdown-segment :deep(table),
.markdown-segment :deep(h1),
.markdown-segment :deep(h2),
.markdown-segment :deep(h3),
.markdown-segment :deep(h4) {
  animation: chatgpt-stream-fade-in 0.16s cubic-bezier(0.16, 1, 0.3, 1);
}

/* 真流式期间：每个 chunk 都整体重建 innerHTML，若保留逐元素入场动画
   所有元素会反复重放 = 全文闪烁。改为关掉块级动画 +
   给最后一个 markdown 段挂"底部渐显遮罩"——新流入的文字落在
   半透明区、随内容生长逐渐凝实，形成"字从淡到浓浮出来"的流动感 */
.rich-content-stream.is-live-streaming .markdown-segment :deep(p),
.rich-content-stream.is-live-streaming .markdown-segment :deep(li),
.rich-content-stream.is-live-streaming .markdown-segment :deep(pre),
.rich-content-stream.is-live-streaming .markdown-segment :deep(blockquote),
.rich-content-stream.is-live-streaming .markdown-segment :deep(table),
.rich-content-stream.is-live-streaming .markdown-segment :deep(h1),
.rich-content-stream.is-live-streaming .markdown-segment :deep(h2),
.rich-content-stream.is-live-streaming .markdown-segment :deep(h3),
.rich-content-stream.is-live-streaming .markdown-segment :deep(h4) {
  animation: none !important;
}

/* 🌟 新流入文字纯透明度过渡：无颜色渐变，文字颜色天然继承，上一句完全凝实，末端纯透明度 100% -> 0% 阶梯 */
.markdown-segment :deep(.stream-tail-fade) {
  display: inline !important;
  color: inherit !important;
  transition: opacity 0.12s linear;
}

/* 标题样式：拉开上下段落呼吸感与层级区分 */
.markdown-segment :deep(h1),
.markdown-segment :deep(h2),
.markdown-segment :deep(h3),
.markdown-segment :deep(h4),
.markdown-segment :deep(h5),
.markdown-segment :deep(h6) {
  margin: 22px 0 10px;
  color: var(--theme-text-primary, #ededf0);
  font-weight: 600;
  line-height: 1.4;
  letter-spacing: -0.012em;
}
.markdown-segment :deep(h1:first-child),
.markdown-segment :deep(h2:first-child),
.markdown-segment :deep(h3:first-child),
.markdown-segment :deep(h4:first-child) {
  margin-top: 2px;
}
.markdown-segment :deep(h1) { font-size: calc(var(--agent-body, 14px) + 5px); font-weight: 650; }
.markdown-segment :deep(h2) { font-size: calc(var(--agent-body, 14px) + 3px); font-weight: 620; }
.markdown-segment :deep(h3) { font-size: calc(var(--agent-body, 14px) + 1.5px); font-weight: 600; }
.markdown-segment :deep(h4) { font-size: calc(var(--agent-body, 14px) + 0px); font-weight: 600; }

/* 分割线 (弱化水平分割线) */
.markdown-segment :deep(hr) {
  border: none;
  height: 1px;
  background: rgba(var(--theme-foreground-rgb), 0.08);
  margin: 16px 0;
}

/* 段落与列表（支持多级嵌套圆点与舒适行距） */
.markdown-segment :deep(p) {
  margin: 0 0 12px;
  line-height: 1.7;
}
.markdown-segment :deep(p:last-child) {
  margin-bottom: 0;
}
.markdown-segment :deep(ul),
.markdown-segment :deep(ol) {
  margin: 8px 0 14px;
  padding-left: 22px;
}
.markdown-segment :deep(ul) {
  list-style-type: disc;
}
.markdown-segment :deep(li) {
  margin: 5px 0;
  line-height: 1.66;
  padding-left: 2px;
}
.markdown-segment :deep(li::marker) {
  color: var(--theme-text-muted, #7c7f87);
}
.markdown-segment :deep(li > ul),
.markdown-segment :deep(li > ol) {
  margin: 6px 0 8px;
  padding-left: 24px;
}
.markdown-segment :deep(li > ul) {
  list-style-type: disc;
}
.markdown-segment :deep(li > ul > li),
.markdown-segment :deep(li > ol > li) {
  margin: 4px 0;
}

/* 引用块 */
.markdown-segment :deep(blockquote) {
  margin: 10px 0;
  padding: 6px 14px;
  border-left: 3px solid #fbbf24;
  background: rgba(251, 191, 36, 0.05);
  border-radius: 0 6px 6px 0;
  color: var(--theme-text-secondary, #a1a1aa);
}

/* 表格 (Codex 极简无竖线横表 + 双列右对齐 + 状态圆标) */
.markdown-segment :deep(table) {
  width: 100%;
  margin: 14px 0 18px;
  border-collapse: collapse;
  border-spacing: 0;
  border: none;
  font-size: var(--agent-secondary, 13.5px);
}
.markdown-segment :deep(th) {
  padding: 9px 12px 9px 0;
  background: transparent;
  color: var(--theme-text-secondary, #a1a1aa);
  font-weight: 600;
  font-size: var(--agent-secondary, 12.5px);
  text-align: left;
  border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.12);
  border-right: none;
}
.markdown-segment :deep(td) {
  padding: 10px 12px 10px 0;
  background: transparent;
  color: var(--theme-md-body, #d4d4d8);
  border-bottom: 1px solid rgba(var(--theme-foreground-rgb), 0.07);
  border-right: none;
  vertical-align: middle;
}
.markdown-segment :deep(th:last-child),
.markdown-segment :deep(td:last-child) {
  padding-right: 0;
}
/* 双列表格（如 内容 ↔ 大小）末列自动右对齐等宽数字 */
.markdown-segment :deep(table tr > th:nth-child(2):last-child),
.markdown-segment :deep(table tr > td:nth-child(2):last-child) {
  text-align: right;
  font-variant-numeric: tabular-nums;
}
.markdown-segment :deep(tr:hover td) {
  background: rgba(var(--theme-foreground-rgb), 0.02);
}

/* Codex 表格状态矢量圆标 (✅ / ❌ / ⚠️) */
.markdown-segment :deep(.codex-check-badge) {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 16px;
  height: 16px;
  vertical-align: middle;
}
.markdown-segment :deep(.codex-check-badge svg) {
  width: 15px;
  height: 15px;
}
.markdown-segment :deep(.codex-check-badge.is-pass) {
  color: var(--theme-status-success, #22c55e);
}
.markdown-segment :deep(.codex-check-badge.is-fail) {
  color: var(--theme-status-danger, #ef4444);
}
.markdown-segment :deep(.codex-check-badge.is-warn) {
  color: var(--theme-status-warning, #f59e0b);
}

/* Codex 行内状态胶囊 (如 服务器文件已核实 / SHA256 校验通过) */
.markdown-segment :deep(.codex-status-pill) {
  display: inline-flex;
  align-items: center;
  padding: 2px 9px;
  margin: 1px 2px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 550;
  line-height: 1.45;
  letter-spacing: 0.01em;
  vertical-align: baseline;
}
.markdown-segment :deep(.codex-status-pill.is-success) {
  color: var(--theme-status-success, #34d399);
  background: color-mix(in srgb, var(--theme-status-success, #22c55e) 14%, transparent);
  border: 1px solid color-mix(in srgb, var(--theme-status-success, #22c55e) 26%, transparent);
}
.markdown-segment :deep(.codex-status-pill.is-warning) {
  color: var(--theme-status-warning, #fbbf24);
  background: color-mix(in srgb, var(--theme-status-warning, #f59e0b) 14%, transparent);
  border: 1px solid color-mix(in srgb, var(--theme-status-warning, #f59e0b) 26%, transparent);
}
.markdown-segment :deep(.codex-status-pill.is-danger) {
  color: var(--theme-status-danger, #f87171);
  background: color-mix(in srgb, var(--theme-status-danger, #ef4444) 14%, transparent);
  border: 1px solid color-mix(in srgb, var(--theme-status-danger, #ef4444) 26%, transparent);
}

/* Codex 数据指标卡 & 分段体积构成卡片 */
.markdown-segment :deep(.codex-metric-card) {
  margin: 14px 0 16px;
  padding: 16px 18px;
  border-radius: 14px;
  border: 1px solid rgba(var(--theme-foreground-rgb), 0.1);
  background: var(--theme-inset-bg, rgba(var(--theme-foreground-rgb), 0.025));
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.markdown-segment :deep(.codex-card-title) {
  font-size: 13.5px;
  font-weight: 600;
  color: var(--theme-text-primary, #f4f4f5);
  line-height: 1.35;
}
.markdown-segment :deep(.codex-stacked-bar) {
  display: flex;
  align-items: stretch;
  width: 100%;
  height: 12px;
  border-radius: 999px;
  overflow: hidden;
  gap: 2px;
  background: rgba(var(--theme-foreground-rgb), 0.08);
  margin-top: 2px;
}
.markdown-segment :deep(.codex-bar-seg) {
  display: block;
  height: 100%;
  min-width: 4px;
}
.markdown-segment :deep(.codex-bar-legend) {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 6px 14px;
  font-size: 12px;
  color: var(--theme-text-secondary, #a1a1aa);
}
.markdown-segment :deep(.codex-legend-item) {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-variant-numeric: tabular-nums;
}
.markdown-segment :deep(.codex-legend-dot) {
  display: inline-block;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  flex-shrink: 0;
}
.markdown-segment :deep(.codex-hero-value) {
  font-size: 26px;
  font-weight: 700;
  line-height: 1.2;
  letter-spacing: -0.02em;
  color: var(--theme-text-primary, #f4f4f5);
  font-variant-numeric: tabular-nums;
  margin-top: 2px;
}
.markdown-segment :deep(.codex-hero-value.is-green) {
  color: var(--theme-status-success, #34d399);
}
.markdown-segment :deep(.codex-hero-sub) {
  font-size: 12px;
  color: var(--theme-text-muted, #8b93a1);
  line-height: 1.4;
  margin-top: -2px;
}
.markdown-segment :deep(.codex-card-extras) {
  display: flex;
  flex-direction: column;
  gap: 7px;
  margin-top: 2px;
}
.markdown-segment :deep(.codex-card-kv) {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 13px;
}
.markdown-segment :deep(.codex-card-kv.is-split) {
  flex-direction: row;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
.markdown-segment :deep(.codex-kv-k) {
  color: var(--theme-text-secondary, #a1a1aa);
}
.markdown-segment :deep(.codex-kv-v) {
  color: var(--theme-text-primary, #f4f4f5);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}
.markdown-segment :deep(.codex-card-pill-row) {
  margin-top: 2px;
}

/* 行内代码（暖琥珀金微胶囊） */
.markdown-segment :deep(code:not(pre code)) {
  padding: 1.5px 6px;
  margin: 0 1px;
  border-radius: 5px;
  color: var(--theme-md-code-fg, #e2b86b);
  background: var(--theme-md-code-bg, rgba(226, 184, 107, 0.085));
  border: 1px solid var(--theme-md-code-border, rgba(226, 184, 107, 0.12));
  font-family: "JetBrains Mono", "Fira Code", ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  font-size: 12.5px;
  font-weight: 450;
  letter-spacing: -0.01em;
}

/* 行内文件引用（语言图标 + 银白半粗体路径） */
.markdown-segment :deep(.markdown-file-ref),
.markdown-segment :deep(a.markdown-file-ref) {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 1px 4px;
  margin: 0 1px;
  border-radius: 4px;
  color: var(--theme-text-primary, #e2e4e9);
  background: transparent;
  border: none !important;
  font-family: -apple-system, BlinkMacSystemFont, "Inter", "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif;
  font-size: 13.5px;
  font-weight: 600;
  line-height: 1.45;
  letter-spacing: -0.005em;
  text-decoration: none !important;
  vertical-align: baseline;
  transition: background 0.14s ease, color 0.14s ease;
}
.markdown-segment :deep(a.markdown-file-ref:hover),
.markdown-segment :deep(.markdown-file-ref:hover) {
  color: var(--theme-text-primary, #ffffff);
  background: rgba(var(--theme-foreground-rgb), 0.07);
  text-decoration: none !important;
}
.markdown-segment :deep(.md-file-icon) {
  width: 14px;
  height: 14px;
  flex-shrink: 0;
}
</style>
