import { onMounted, onUnmounted } from "vue";
import { openPath as tauriOpenPath } from "@tauri-apps/plugin-opener";
import { openWebviewWindow } from "./useBrowserPreview";

import { localFileLink as normalizeLocalFilePath } from "../utils/localPath";
export { normalizeLocalFilePath };

/**
 * 查找元素所属的最近独立滚动容器（如 .canvas-scroll-content 或 overflow-y 为 auto/scroll 的容器）
 */
export function findScrollContainer(el: HTMLElement): HTMLElement | null {
  let parent = el.parentElement;
  while (parent && parent !== document.body && parent !== document.documentElement) {
    const style = window.getComputedStyle(parent);
    const overflowY = style.overflowY;
    if ((overflowY === "auto" || overflowY === "scroll") && parent.scrollHeight > parent.clientHeight) {
      return parent;
    }
    parent = parent.parentElement;
  }
  return null;
}

async function openLocalPath(localPath: string) {
  try {
    // 优先调用 Tauri 2 官方 opener 插件在系统资源管理器/默认程序中打开
    await tauriOpenPath(localPath);
  } catch (err) {
    console.warn("调用 tauriOpenPath 异常，尝试后端安全命令打开:", err);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("open_artifact_in_system", { path: localPath });
    } catch (invokeErr) {
      console.error("在系统中打开本地文件/目录失败:", invokeErr);
    }
  }
}

/**
 * 全局链接点击事件处理器
 */
export async function handleGlobalLinkClick(e: MouseEvent): Promise<void> {
  const target = e.target instanceof Element ? e.target.closest("a") : null;
  if (!target) return;

  // 导出下载文件等带有 download 属性的原生放行
  if (target.hasAttribute("download")) return;

  let href = target.getAttribute("href") || target.getAttribute("data-local-path") || target.getAttribute("data-url");
  if (!href || href === "javascript:" || href.startsWith("blob:") || href.startsWith("data:")) {
    return;
  }

  const scope = target.closest<HTMLElement>(".rich-content-stream, .artifact-markdown-rendered")
    ?? target.closest<HTMLElement>(".canvas-scroll-content, .manus-inspector, .markdown-segment");
  const source = scope?.dataset.documentPath?.replace(/\\/g, "/");
  const fragment = href.indexOf("#");
  if (source && fragment > 0) {
    const name = normalizeLocalFilePath(href.slice(0, fragment)).replace(/\\/g, "/").replace(/^\.\//, "");
    // Some generators include the current filename in every TOC entry.
    if (name === source || name === source.split("/").pop()) href = href.slice(fragment);
  }

  if (href.startsWith("#")) {
    e.preventDefault();
    e.stopPropagation();
    const raw = href.slice(1);
    let id = raw;
    try { id = decodeURIComponent(raw); } catch { /* Allow literal percent signs. */ }
    // A missing target in one report must not scroll another tab or message.
    const root = scope ?? document;
    const slug = (text: string) => text.toLowerCase().replace(/[^\w\u4e00-\u9fa5]+/g, "-").replace(/^-+|-+$/g, "");
    let destination: HTMLElement | null = null;
    for (const key of new Set([id, raw, slug(id)])) {
      if (!key) continue;
      const escaped = CSS.escape(key);
      destination = root.querySelector<HTMLElement>(`[id="${escaped}"], a[name="${escaped}"]`);
      if (destination) break;
    }
    if (!destination && id) {
      const key = slug(id);
      const headings = [...root.querySelectorAll<HTMLElement>("h1,h2,h3,h4,h5,h6")];
      const matches = (h: HTMLElement, value: string) => {
        const text = (h.dataset.headingText || h.textContent || "").trim();
        return text === id || (value && slug(text) === value);
      };
      destination = headings.find(h => matches(h, key)) ?? null;
      const duplicate = key.match(/^(.+)-(\d+)$/);
      if (!destination && duplicate) {
        destination = headings.filter(h => matches(h, duplicate[1]))[Number(duplicate[2])] ?? null;
      }
    }
    if (!destination) {
      if (!id || id.toLowerCase() === "top") {
        const parent = scope ? findScrollContainer(target) : document.scrollingElement;
        parent?.scrollTo({ top: 0, behavior: "smooth" });
      }
      return;
    }
    const parent = findScrollContainer(destination);
    if (parent) {
      const top = parent.scrollTop + destination.getBoundingClientRect().top - parent.getBoundingClientRect().top;
      parent.scrollTo({ top: Math.max(0, top - parent.clientTop - 12), behavior: "smooth" });
    } else if (!scope) {
      destination.scrollIntoView({ behavior: "smooth", block: "start" });
    }
    return;
  }

  if (source && !/^(?:[a-z][a-z0-9+.-]*:|[\\/])/i.test(href)) {
    // Relative links in saved documents belong to their own folder, never
    // the app's dev server or the process working directory.
    e.preventDefault();
    e.stopPropagation();
    const relative = normalizeLocalFilePath(href.split("?")[0]).replace(/\\/g, "/");
    if (!relative || relative.startsWith("/") || relative.includes(":") || relative.split("/").includes("..")) return;
    href = source.slice(0, source.lastIndexOf("/") + 1) + relative;
    await openLocalPath(href);
    return;
  }

  // 2. 本地文件与目录跳转 (file:// 或带有 .markdown-local-link 标记)
  const isLocal =
    href.startsWith("file://") ||
    target.classList.contains("markdown-local-link") ||
    target.hasAttribute("data-local-path") ||
    /^\/?[A-Za-z]:[\\/]/.test(href);

  if (isLocal) {
    e.preventDefault();
    e.stopPropagation();
    const localPath = normalizeLocalFilePath(href);
    if (!localPath) return;

    await openLocalPath(localPath);
    return;
  }

  // 3. 外部网络网页链接 (HTTP / HTTPS / MAILTO)
  if (/^https?:\/\//i.test(href) || /^mailto:/i.test(href)) {
    e.preventDefault();
    e.stopPropagation();
    const title = target.getAttribute("title") || target.textContent?.trim() || "网页预览";
    openWebviewWindow(href, title);
  }
}

/**
 * 组合式 API：注册全应用级别的统一链接拦截器
 */
export function useGlobalLinkInterceptor() {
  onMounted(() => {
    // 在捕获阶段优先捕获动态渲染的 Markdown 链接点击
    window.addEventListener("click", handleGlobalLinkClick, true);
  });

  onUnmounted(() => {
    window.removeEventListener("click", handleGlobalLinkClick, true);
  });

  return {
    handleGlobalLinkClick,
    normalizeLocalFilePath,
  };
}
