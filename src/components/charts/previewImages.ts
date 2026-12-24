import { invoke } from "@tauri-apps/api/core";
import type { MarkdownImage } from "./markdownImages";

function relativeImage(src: string) {
  if (!src || /^(?:[a-z][a-z0-9+.-]*:|[\\/]|#)/i.test(src)) return;
  try {
    const path = decodeURIComponent(src.split(/[?#]/, 1)[0]);
    if (/\.(?:png|jpe?g|gif|webp)$/i.test(path)) return path;
  } catch { /* Invalid URL escapes are not file paths. */ }
}

// Work on a document-local copy of the sanitized HTML and gallery data.
// The sandbox never receives a filesystem handle or invokes a host command.
export function resolvePreviewImages<T extends { html?: string; images?: MarkdownImage[] }>(
  artifactId: string, blocks: T[], publish: (blocks: T[]) => void,
) {
  let disposed = false;
  const urls = new Map<string, string>();
  function resolve(src: string) {
    const path = relativeImage(src);
    if (!path) return src;
    if (!urls.has(path)) urls.set(path, "");
    return urls.get(path)!;
  }
  function project() {
    return blocks.map(block => {
      if (block.images) {
        return { ...block, images: block.images.map(image => ({ ...image, src: resolve(image.src) })) };
      }
      if (!block.html?.includes("<img")) return block;
      const template = document.createElement("template");
      template.innerHTML = block.html;
      for (const image of template.content.querySelectorAll("img[src]")) {
        const src = resolve(image.getAttribute("src")!);
        if (src) image.setAttribute("src", src);
        else image.removeAttribute("src");
      }
      return { ...block, html: template.innerHTML };
    });
  }
  publish(project());
  if (urls.size) {
    void Promise.all([...urls.keys()].map(async relative => {
      try {
        const data = await invoke<ArrayBuffer>("read_artifact_preview_image", { artifactId, relative });
        if (disposed) return;
        const ext = relative.split(".").pop()!.toLowerCase();
        const type = "image/" + (ext === "jpg" ? "jpeg" : ext);
        urls.set(relative, URL.createObjectURL(new Blob([data], { type })));
      } catch (error) {
        console.warn("读取报告图片失败", relative, error);
      }
    })).then(() => { if (!disposed) publish(project()); });
  }
  return () => {
    disposed = true;
    for (const url of urls.values()) if (url) URL.revokeObjectURL(url);
  };
}
