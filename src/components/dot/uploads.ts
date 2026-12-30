import { invoke } from "@tauri-apps/api/core";
import { newDesktopId } from "../../utils/desktopId";

export interface FileSummary { name: string; size_bytes?: number }
interface Upload extends FileSummary { id: string; digest: string }
export type AttachmentSource = File | string | { dataUrl: string };
const imageName = /\.(png|jpe?g|webp|gif|bmp)$/i;
export interface DraftFile extends FileSummary {
    id: string;
    source: AttachmentSource;
    preview?: string;
    staged?: Upload;
}

export function draftFile(source: AttachmentSource): DraftFile {
    if (typeof source === "string") {
        return { id: newDesktopId(), name: source.split(/[/\\]/).at(-1) || "文件", source };
    }
    if ("dataUrl" in source) {
        const extension = source.dataUrl.match(/^data:image\/([a-z0-9]+);base64,/i)?.[1] || "png";
        const len = source.dataUrl.length - source.dataUrl.indexOf(",") - 1;
        const padding = source.dataUrl.endsWith("==") ? 2 : source.dataUrl.endsWith("=") ? 1 : 0;
        return { id: newDesktopId(), name: "粘贴图片." + extension, source, size_bytes: len * 3 / 4 - padding };
    }
    const extension = source.type.match(/^image\/([a-z0-9]+)$/i)?.[1];
    const name = extension && !source.name.includes(".") ? "粘贴图片." + extension : source.name || "文件";
    return { id: newDesktopId(), name, size_bytes: source.size, source };
}

export function sizeError(item: FileSummary) {
    const limit = imageName.test(item.name) ? 10 : 50;
    return (item.size_bytes ?? 0) > limit * 1024 * 1024 ? `附件「${item.name}」超过 ${limit} MB。` : "";
}

// Preview only raster images, locally. Keep the bytes shown to the user
// for staging so a file replaced while they type cannot change the image.
export async function previewImage(item: DraftFile) {
    if (!imageName.test(item.name)) return;
    const source = item.source;
    let dataUrl: string | null;
    if (typeof source === "string") {
        const image = await invoke<{ image_data_url: string | null; size_bytes: number }>(
            "parse_attachment_file", { path: source });
        item.size_bytes = image.size_bytes;
        dataUrl = image.image_data_url;
    } else {
        dataUrl = "dataUrl" in source ? source.dataUrl : await pasted(source);
    }
    if (dataUrl && /^data:image\/(png|jpeg|webp|gif|bmp);base64,/i.test(dataUrl)) {
        item.source = { dataUrl };
        item.preview = dataUrl;
    }
}

function pasted(file: File) {
    return new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onerror = () => reject(new Error("附件读取失败。"));
        reader.onabort = () => reject(new Error("附件读取已取消。"));
        reader.onload = () => resolve(String(reader.result));
        reader.readAsDataURL(file);
    });
}

// No disk copies while editing. An IPC retry reuses the exact handles already
// staged for this message. The serialized Dot request contains no path or data URL.
export async function stage(files: DraftFile[]) {
    const uploads: Upload[] = [];
    for (const item of files) {
        if (!item.staged) {
            const error = sizeError(item);
            if (error) throw new Error(error);
            const source = typeof item.source === "string"
                ? { kind: "local", path: item.source }
                : { kind: "pasted", name: item.name, data: "dataUrl" in item.source ? item.source.dataUrl : await pasted(item.source) };
            item.staged = await invoke<Upload>("dot_stage_attachment", { source });
        }
        uploads.push(item.staged);
    }
    return uploads;
}
