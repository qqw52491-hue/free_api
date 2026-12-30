import { computed, ref, shallowReactive, shallowRef, watch } from "vue";
import { open } from "@tauri-apps/plugin-dialog";
import { invoke } from "@tauri-apps/api/core";
import type { AgentModelOption } from "../agent/types";
import type { AgentProject } from "../ProjectSidebarTree.vue";
import { workName, type DotAction, type DotDraft, type DotMessage, type DotWork, type WorkLink } from "./useDotThread";
import { draftFile, previewImage, sizeError, type AttachmentSource, type DraftFile } from "./uploads";

interface Target {
    label: string;
    action: DotAction;
    based_on?: WorkLink;
    compare?: WorkLink[];
}

const link = ({ work_id, run_id }: WorkLink): WorkLink => ({ work_id, run_id });
const compareText = "请对比这些工作的结果、差异和下一步建议。";

export function useDotDraft(models: () => AgentModelOption[], close: () => void) {
    const text = ref("");
    // A target is an immutable IPC address. Leave its attempt references as
    // plain records even if a live Work card changes while the user is typing.
    const target = shallowRef<Target | null>(null);
    const quote = shallowRef<Pick<DotMessage, "id" | "content">>();
    const workModel = ref("");
    const workTier = ref("auto");
    const draftError = ref("");
    const readingPaste = ref(false);
    const files = shallowRef<DraftFile[]>([]);
    const fileError = computed(() => files.value.map(sizeError).find(Boolean));
    const chosen = ref<DotWork[]>([]);
    const choosing = ref(false);
    const isSupplement = computed(() => target.value?.action.kind === "supplement");
    const selected = computed(() => models().find(m => m.id === workModel.value));
    const overrideName = computed(() => selected.value?.display_name || selected.value?.name || "模型已不可用");
    watch(workModel, () => { workTier.value = "auto"; }, { flush: "sync" });
    watch(selected, model => {
        if (!model?.effort_tiers?.includes(workTier.value)) workTier.value = "auto";
    });

    function clearTarget() {
        if (target.value?.compare && text.value === compareText) text.value = "";
        target.value = null;
        draftError.value = "";
    }
    function address(to: Target) {
        clearTarget();
        if (to.action.kind === "supplement" || to.compare) workModel.value = "";
        if (to.action.kind === "supplement") quote.value = undefined;
        target.value = to;
        close();
    }
    function supplement(w: DotWork) {
        address({ label: "补充给「" + workName(w) + "」", action: { kind: "supplement", ...link(w) } });
    }
    function dispatchTo(project?: AgentProject) {
        address({ label: "后台 · " + (project?.name || "独立临时目录"), action: { kind: "work", project_id: project?.id } });
    }
    function continueWork(w: DotWork) {
        address({ label: "接着做「" + workName(w) + "」", action: w.dot_activity ? { kind: "subtask" } : { kind: "work" }, based_on: link(w) });
    }
    function quoteRow(row: DotMessage) {
        if (isSupplement.value) {
            draftError.value = "补充消息直接发给当前工作。要引用给 Dot，请先取消补充。";
            return;
        }
        quote.value = { id: row.id, content: row.content };
        close();
    }

    function toggleCompare() {
        chosen.value = [];
        choosing.value = !choosing.value;
    }
    const isChosen = (w: DotWork) => chosen.value.some(item => item.work_id === w.work_id && item.run_id === w.run_id);
    function choose(w: DotWork) {
        if (isChosen(w)) chosen.value = chosen.value.filter(item => item.work_id !== w.work_id);
        else if (chosen.value.length < 6) chosen.value.push(w);
    }
    function compareSelected() {
        if (chosen.value.length < 2 || files.value.length) return;
        address({ label: "只读对比 · " + chosen.value.map(workName).join("、"), action: {kind:"chat"}, compare: chosen.value.map(link) });
        if (!text.value.trim()) text.value = compareText;
        toggleCompare();
    }

    function attachFiles(sources: AttachmentSource[]) {
        if (!sources.length) return;
        if (target.value?.compare) {
            draftError.value = "对比只读取已选工作。请先取消对比，再添加附件。";
            return;
        }
        const items = sources.map(source => shallowReactive(draftFile(source)));
        const large = items.map(sizeError).find(Boolean);
        if (large) {
            draftError.value = large + "本次未添加附件。";
            return;
        }
        draftError.value = "";
        files.value = [...files.value, ...items];
        for (const item of items) {
            // A missing thumbnail still allows normal local-file staging.
            void previewImage(item).catch(() => {});
        }
        close();
    }
    function removeFile(id: string) {
        files.value = files.value.filter(f => f.id !== id);
    }
    async function pickFiles() {
        try {
            const paths = await open({ multiple: true, directory: false, title: "添加图片或文件" });
            if (paths) attachFiles(paths);
        } catch (e) { draftError.value = String(e); }
    }
    async function pasteFiles(e: ClipboardEvent) {
        const clipboard = e.clipboardData;
        const incoming = Array.from(clipboard?.files ?? []);
        if (!incoming.length) {
            for (const item of Array.from(clipboard?.items ?? [])) {
                if (item.kind !== "file" && !item.type.startsWith("image/")) continue;
                try {
                    const file = item.getAsFile();
                    if (file) incoming.push(file);
                } catch { /* WebKitGTK can advertise a file without exposing it. */ }
            }
        }
        if (incoming.length) {
            e.preventDefault();
            attachFiles(incoming);
            return;
        }
        // Keep ordinary text and web links in the browser's normal paste flow.
        // File managers sometimes provide only a file: URI list, or no data at all.
        const types = Array.from(clipboard?.types ?? []);
        const isFile = types.some(t => t === "Files" || t.startsWith("image/") || t === "x-special/gnome-copied-files")
            || (types.includes("text/uri-list") && /^file:/im.test(clipboard?.getData("text/uri-list") ?? ""));
        if (types.length && !isFile) return;
        if (isFile) e.preventDefault();
        if (readingPaste.value) return;
        readingPaste.value = true;
        try {
            const data = await invoke<{ data_urls: string[]; file_paths: string[] } | null>("read_clipboard_image");
            if (!data) return;
            // File managers can expose both the original files and a preview.
            // On Wayland the other image MIME types are alternative encodings
            // of a single selection, not separate user attachments.
            if (data.file_paths.length) {
                attachFiles([...new Set(data.file_paths)]);
            } else {
                const dataUrl = data.data_urls.find(url => /^data:image\/png;base64,/i.test(url))
                    ?? data.data_urls.find(url => /^data:image\/(jpeg|webp|gif|bmp);base64,/i.test(url));
                if (dataUrl) attachFiles([{ dataUrl }]);
                else if (data.data_urls.length) draftError.value = "剪贴板图片格式暂不支持，请用「＋」添加原文件。";
            }
        } catch (error) {
            draftError.value = "剪贴板读取失败。" + String(error);
        } finally {
            readingPaste.value = false;
        }
    }
    function dropFiles(e: DragEvent) {
        if (e.dataTransfer?.files.length) attachFiles(Array.from(e.dataTransfer.files));
    }
    function takeDraft(): { body: string; action: DotAction; options: DotDraft } {
        const action: DotAction = target.value?.action ?? (files.value.length ? { kind:"subtask" } : { kind:"chat" });
        const body = text.value.trim() || (isSupplement.value ? "请结合补充的附件继续处理。" : "请查看附件。");
        const options: DotDraft = {
            files: files.value, quote: quote.value?.id, based_on: target.value?.based_on,
            compare: target.value?.compare, workModel: workModel.value, workTier: workTier.value,
        };
        clearTarget();
        text.value = workModel.value = "";
        files.value = [];
        quote.value = undefined;
        return { body, action, options };
    }
    return {
        text, target, quote, files, isSupplement, workModel, workTier, overrideName, draftError, fileError, readingPaste,
        chosen, choosing, isChosen, choose, toggleCompare, compareSelected, quoteRow, clearTarget,
        continueWork, supplement, dispatchTo, attachFiles, removeFile, pickFiles, pasteFiles, dropFiles, takeDraft,
    };
}
