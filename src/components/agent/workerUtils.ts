import { getStepJobIds, getStepWorkers, isWorkerStep, parseChildJobReceipts, stepWorkerTool } from "./workerAssociation";
import type { AgentStepItem, AgentWorkerItem, AgentWorkerStep, ReviewScorecard, ContractSchema } from "./types";

export function inferStepIntent(tool: string, rawTarget: string, explicitIntent?: string): { title: string; cleanTarget: string } {
    let clean = rawTarget.trim();
    // 移除包裹的 {"path":"..."} 或 {"command":"..."}
    if (clean.startsWith("{") && clean.endsWith("}")) {
        try {
            const parsed = JSON.parse(clean);
            if (parsed.path) clean = String(parsed.path);
            else if (parsed.command) clean = String(parsed.command);
        } catch {}
    }
    // 移除命令回显常见的前缀
    clean = clean.replace(/^(read_file|list_dir|run_command)[:：\s]*/i, "").trim();
    clean = clean.replace(/^运行命令[:：\s]*/i, "").trim();

    if (explicitIntent && explicitIntent.trim()) {
        return { title: explicitIntent.trim(), cleanTarget: clean };
    }

    const t = tool.toLowerCase();

    // 0. 原生本地文件分流 (local_file)
    if (t === "local_file" || t.endsWith("/local_file")) {
        if (clean.includes('"action":"edit"') || clean.includes("'action':'edit'") || clean.includes("edit") || clean.includes("target_content")) {
            const name = clean.split(/[\\/]/).pop() || clean;
            return { title: `精准局部替换源码文件 [${name}]`, cleanTarget: clean };
        }
        if (clean.includes('"action":"write"') || clean.includes("'action':'write'") || clean.includes("write")) {
            const name = clean.split(/[\\/]/).pop() || clean;
            return { title: `全量写入源码文件 [${name}]`, cleanTarget: clean };
        }
        if (clean.includes('"action":"list"') || clean.includes("'action':'list'") || clean.includes("list")) {
            return { title: `探测目录 [${clean}] 拓扑结构`, cleanTarget: clean };
        }
        // 默认按读取处理
        const name = clean.split(/[\\/]/).pop() || clean;
        return { title: `读取源码文件 [${name}]`, cleanTarget: clean };
    }

    // 1. 文件读取意图推导 (read_file / view_file / read_text_file)
    if (t === "read_file" || t === "view_file" || t === "read_text_file" || t === "read_text") {
        if (clean.endsWith("package.json")) return { title: "查阅工程依赖清单与构建脚本", cleanTarget: clean };
        if (clean.endsWith("Cargo.toml")) return { title: "审查 Rust 后端依赖与 crate 特性配置", cleanTarget: clean };
        if (clean.endsWith("tsconfig.json")) return { title: "审查 TypeScript 编译与路径别名配置", cleanTarget: clean };
        if (clean.endsWith("tauri.conf.json")) return { title: "检查 Tauri 应用桌面窗口与安全权限配置", cleanTarget: clean };
        if (clean.endsWith("main.ts") || clean.endsWith("index.ts")) return { title: "勘察前端主入口与全局挂载装配", cleanTarget: clean };
        if (clean.endsWith("main.rs")) return { title: "审查 Rust 应用程序后端主入口点", cleanTarget: clean };
        if (clean.endsWith("lib.rs")) return { title: "审查 Tauri 插件注册与命令暴露接口", cleanTarget: clean };
        if (clean.endsWith("App.vue")) return { title: "勘察应用根组件与顶级布局骨架", cleanTarget: clean };
        if (clean.includes("router")) return { title: "分析前端页面路由与导航映射表", cleanTarget: clean };
        if (clean.includes("wechat") || clean.includes("channel")) return { title: "深入分析微信通讯通道与桥接实现", cleanTarget: clean };
        if (clean.includes("child_worker") || clean.includes("loop_runner") || clean.includes("main_loop")) {
            return { title: "审查 Agent 调度引擎与循环状态机", cleanTarget: clean };
        }
        if (clean.endsWith(".vue")) {
            const name = clean.split(/[\\/]/).pop() || clean;
            return { title: `审查 [${name}] 视图组件结构与交互`, cleanTarget: clean };
        }
        if (clean.endsWith(".rs")) {
            const name = clean.split(/[\\/]/).pop() || clean;
            return { title: `分析后端模块 [${name}] 业务逻辑`, cleanTarget: clean };
        }
        return { title: `读取源码文件 [${clean.split(/[\\/]/).pop() || clean}]`, cleanTarget: clean };
    }

    // 2. 目录结构勘察意图推导 (list_dir / list_directory / tree)
    if (t === "list_dir" || t === "list_directory" || t === "tree") {
        if (clean === "." || clean === "") return { title: "查阅工程根目录与项目架构全貌", cleanTarget: clean || "." };
        if (clean.includes("views")) return { title: "梳理前端页面模块与视图体系", cleanTarget: clean };
        if (clean.includes("components")) return { title: "探索前端通用组件库与子组件布局", cleanTarget: clean };
        if (clean.includes("agent")) return { title: "勘察 Agent 核心引擎与调度模块目录", cleanTarget: clean };
        if (clean.includes("src-tauri/src")) return { title: "探索 Tauri 后端核心源码结构", cleanTarget: clean };
        if (clean.includes("src-tauri")) return { title: "勘察桌面端 Rust 工程架构", cleanTarget: clean };
        if (clean.includes("src")) return { title: "勘察前端应用源码根目录", cleanTarget: clean };
        if (clean.includes("wechat")) return { title: "勘察微信服务桥接子项目结构", cleanTarget: clean };
        return { title: `探测目录 [${clean}] 拓扑结构`, cleanTarget: clean };
    }

    // 3. 命令行执行意图推导 (run_command / shell_exec / bash / local_shell)
    if (t === "local_shell" || t.endsWith("/local_shell") || t === "run_command" || t === "shell_exec" || t === "bash") {
        if (clean.startsWith("find ")) return { title: "遍历定位目标源码与资源文件树", cleanTarget: clean };
        if (clean.includes("rg ") || clean.includes("grep ")) {
            if (clean.includes("pub struct") || clean.includes("struct ")) return { title: "检索核心结构体与数据模型声明", cleanTarget: clean };
            if (clean.includes("pub async fn") || clean.includes("async fn") || clean.includes("fn ")) return { title: "定位关键函数签名与异步方法实现", cleanTarget: clean };
            if (clean.includes("<script") || clean.includes("script")) return { title: "定位 Vue 单文件组件脚本代码块", cleanTarget: clean };
            if (clean.includes("wechat") || clean.includes("channel")) return { title: "全文检索微信消息相关收发链路", cleanTarget: clean };
            return { title: "代码特征全文检索与模式匹配", cleanTarget: clean };
        }
        if (clean.startsWith("sed ") || clean.startsWith("head ") || clean.startsWith("tail ")) {
            const target = clean.split(/\s+/).pop() || "";
            return { title: `截取 [${target.split(/[\\/]/).pop() || target}] 核心片段深入分析`, cleanTarget: clean };
        }
        if (clean.startsWith("git ")) {
            if (clean.includes("diff")) return { title: "核验工作区未提交的代码差异", cleanTarget: clean };
            if (clean.includes("log")) return { title: "查阅近期提交历史与代码演进", cleanTarget: clean };
            if (clean.includes("status")) return { title: "检查本地仓库工作树修改状态", cleanTarget: clean };
            return { title: "执行 Git 只读版本库状态检查", cleanTarget: clean };
        }
        return { title: `执行终端命令: ${clean.split(/\s+/)[0]}`, cleanTarget: clean };
    }

    // 4. 全网搜索与网页抓取 (web_search / web_fetch)
    if (t === "web_search") {
        return { title: clean ? `全网检索: "${clean.slice(0, 35)}"` : "执行全网实时搜索", cleanTarget: clean };
    }
    if (t === "web_fetch" || t === "fetch_url") {
        return { title: clean ? `抓取网页正文: ${clean.slice(0, 35)}` : "提取目标网页 Markdown 正文", cleanTarget: clean };
    }

    // 5. 代码特征检索 (grep_search / ripgrep_search / search)
    if (t === "grep_search" || t === "ripgrep_search" || t === "search" || t === "search_code") {
        return { title: clean ? `全文检索特征: "${clean.slice(0, 35)}"` : "检索代码与文档特征", cleanTarget: clean };
    }

    // 6. 代码修改与写入 (edit_file / write_file / replace_file_content)
    if (t.includes("write") || t.includes("edit") || t.includes("replace") || t.includes("patch")) {
        const name = clean.split(/[\\/]/).pop() || clean;
        return { title: `修改/写入源码文件 [${name}]`, cleanTarget: clean };
    }

    // 7. 挂起等待 (wait_jobs)
    if (t.includes("wait_jobs") || t.includes("wait_job")) {
        return { title: "反应式挂起等待后台协同结论", cleanTarget: clean };
    }

    // 8. 人工交互与结果提交
    if (t.includes("ask_human") || t.includes("human")) {
        return { title: clean ? `请求人工裁决: ${clean.slice(0, 35)}` : "向用户呈报方案审批与问询", cleanTarget: clean };
    }
    if (t === "finish") {
        return { title: "提交执行结果", cleanTarget: clean };
    }

    // 9. 追问子任务 (resume_child)
    if (t.includes("resume_child")) {
        return { title: clean ? `追问对质子任务: ${clean.slice(0, 35)}` : "追问对质已完成的子任务", cleanTarget: clean };
    }

    // 10. 产物、项目与微信管理
    if (t.includes("artifact")) {
        return { title: "生成并登记交付产物文档", cleanTarget: clean };
    }
    if (t.includes("project_manager")) {
        return { title: "维护工程工作区白名单", cleanTarget: clean };
    }
    if (t.includes("project_resources")) {
        return { title: "管理工程受管共享资源", cleanTarget: clean };
    }
    if (t.includes("wechat")) {
        return { title: "微信服务桥接通道调用", cleanTarget: clean };
    }

    // 默认回退
    return { title: `执行 ${tool}`, cleanTarget: clean };
}

/**
 * 安全格式化单个发现项 (Finding)，防止任何 [object Object] 泄露到 UI
 * 深度适配 child_reviewer 的 ReviewFinding 结构以及通用的键值结构
 */
export function formatFinding(item: any): string {
    if (item === null || item === undefined) return "";

    // 1. 如果已经是字符串，检查是否是残留的 [object Object] 或未解包的 JSON 字符串
    if (typeof item === "string") {
        const trimmed = item.trim();
        if (!trimmed || trimmed === "[object Object]") return "";
        if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
            try {
                const parsed = JSON.parse(trimmed);
                if (parsed && typeof parsed === "object") {
                    return formatFinding(parsed);
                }
            } catch {
                // 不是有效 JSON，直接按原字符串展示
            }
        }
        return trimmed;
    }

    if (typeof item !== "object") {
        return String(item);
    }

    // 2. 结构化对象提取（支持 child_reviewer 专属 ReviewFinding 与通用模型契约）
    const id = typeof item.id === "string" && item.id.trim() !== "[object Object]" ? item.id.trim() : "";
    const severity = typeof item.severity === "string" ? item.severity.toLowerCase().trim() : "";
    const location = (typeof item.location === "string" && item.location.trim() !== "[object Object]" ? item.location.trim() : "")
        || (typeof item.file === "string" && item.file.trim() !== "[object Object]" ? item.file.trim() : "")
        || (typeof item.path === "string" && item.path.trim() !== "[object Object]" ? item.path.trim() : "");
    const why = typeof item.why === "string" && item.why.trim() !== "[object Object]" ? item.why.trim() : "";
    const current = typeof item.current === "string" && item.current.trim() !== "[object Object]" ? item.current.trim() : "";
    const suggestion = (typeof item.suggestion === "string" && item.suggestion.trim() !== "[object Object]" ? item.suggestion.trim() : "")
        || (typeof item.fix === "string" && item.fix.trim() !== "[object Object]" ? item.fix.trim() : "")
        || (typeof item.recommendation === "string" && item.recommendation.trim() !== "[object Object]" ? item.recommendation.trim() : "");
    const title = typeof item.title === "string" && item.title.trim() !== "[object Object]" ? item.title.trim() : "";
    const detail = typeof item.detail === "string" && item.detail.trim() !== "[object Object]" ? item.detail.trim() : "";

    // 候选主要说明文本（按优先级采纳）
    const mainContent = [
        why,
        item.finding,
        item.description,
        item.text,
        item.message,
        item.claim,
        item.summary,
        item.reason,
        item.issue,
        item.content,
        current,
    ].find((v) => typeof v === "string" && v.trim().length > 0 && v.trim() !== "[object Object]")?.trim() || "";

    const parts: string[] = [];

    // 严重级别徽标 / 标识
    if (severity) {
        let sevTag = severity.toUpperCase();
        if (severity === "blocking") sevTag = "🚫 阻断";
        else if (severity === "warning") sevTag = "⚠️ 警告";
        else if (severity === "question") sevTag = "❓ 存疑";
        else if (severity === "info") sevTag = "ℹ️ 提示";
        parts.push(id ? `[${id} | ${sevTag}]` : `[${sevTag}]`);
    } else if (id) {
        parts.push(`[${id}]`);
    }

    // 定位代码行或文件
    if (location) {
        parts.push(`${location}:`);
    }

    // 主干描述与标题
    if (title) {
        if (mainContent && mainContent !== title) {
            parts.push(`${title} - ${mainContent}`);
        } else {
            parts.push(title);
        }
    } else if (mainContent) {
        parts.push(mainContent);
    } else if (detail) {
        parts.push(detail);
    }

    // 修复/改进建议
    if (suggestion) {
        parts.push(`(💡 建议: ${suggestion})`);
    }

    const assembled = parts.join(" ").trim();
    if (assembled.length > 0) {
        return assembled;
    }

    // 3. 兜底转换：转换为精简 JSON 字符串，绝不输出 [object Object]
    try {
        const json = JSON.stringify(item);
        if (json && json !== "{}" && json !== "[]") return json;
    } catch {
        // ignore
    }

    return "";
}

/**
 * 安全格式化单个 Action Log 项
 */
export function formatActionLog(item: any): string {
    if (item === null || item === undefined) return "";
    if (typeof item === "string") {
        const trimmed = item.trim();
        return trimmed === "[object Object]" ? "" : trimmed;
    }
    if (typeof item !== "object") return String(item);

    const candidate = [item.action, item.tool, item.log, item.message, item.step, item.title, item.description]
        .find((v) => typeof v === "string" && v.trim().length > 0 && v.trim() !== "[object Object]");
    if (candidate) return candidate.trim();

    try {
        const json = JSON.stringify(item);
        if (json && json !== "{}") return json;
    } catch {}
    return "";
}

/**
 * 安全格式化单个证据引用项
 */
export function formatEvidenceRef(item: any): string {
    if (item === null || item === undefined) return "";
    if (typeof item === "string") {
        const trimmed = item.trim();
        return trimmed === "[object Object]" ? "" : trimmed;
    }
    if (typeof item !== "object") return String(item);

    const candidate = [item.ref, item.id, item.path, item.file, item.source, item.name, item.url]
        .find((v) => typeof v === "string" && v.trim().length > 0 && v.trim() !== "[object Object]");
    if (candidate) return candidate.trim();

    try {
        const json = JSON.stringify(item);
        if (json && json !== "{}") return json;
    } catch {}
    return "";
}

export function parseWorkerArtifacts(raw: unknown): {
    findings?: string[];
    scorecard?: ReviewScorecard;
    actionLog?: string[];
    evidenceRefs?: string[];
    confidence?: string;
    steps?: AgentWorkerStep[];
    extra?: Record<string, any>;
    customSchema?: ContractSchema;
} {
    if (!raw) return {};
    let obj: any = raw;
    if (typeof raw === "string") {
        const trimmed = raw.trim();
        try {
            obj = JSON.parse(trimmed);
        } catch {
            // 尝试提取 ```json ... ``` 块
            const codeMatch = trimmed.match(/```(?:json)?\s*([\s\S]*?)\s*```/);
            if (codeMatch) {
                try {
                    obj = JSON.parse(codeMatch[1].trim());
                } catch {
                    const braceMatch = trimmed.match(/\{[\s\S]*\}/);
                    if (braceMatch) {
                        try { obj = JSON.parse(braceMatch[0]); } catch {}
                    }
                }
            } else {
                const braceMatch = trimmed.match(/\{[\s\S]*\}/);
                if (braceMatch) {
                    try { obj = JSON.parse(braceMatch[0]); } catch {}
                }
            }
        }
    }
    if (!obj || typeof obj !== "object") return {};

    // 格式化 findings，过滤无效项与 [object Object]
    let rawFindings: any[] = [];
    if (Array.isArray(obj.findings)) {
        rawFindings = obj.findings;
    } else if (obj.findings) {
        rawFindings = [obj.findings];
    }
    const findings: string[] = rawFindings.map(formatFinding).filter(Boolean);

    // 格式化 action_log
    let rawActionLog: any[] = [];
    if (Array.isArray(obj.action_log)) {
        rawActionLog = obj.action_log;
    } else if (obj.action_log) {
        rawActionLog = [obj.action_log];
    }
    const actionLog: string[] = rawActionLog.map(formatActionLog).filter(Boolean);

    // 格式化 evidence_refs
    let rawEvidenceRefs: any[] = [];
    if (Array.isArray(obj.evidence_refs)) {
        rawEvidenceRefs = obj.evidence_refs;
    } else if (obj.evidence_refs) {
        rawEvidenceRefs = [obj.evidence_refs];
    }
    const evidenceRefs: string[] = rawEvidenceRefs.map(formatEvidenceRef).filter(Boolean);

    const confidence = typeof obj.confidence === "string" ? obj.confidence : undefined;

    // 提取扩展字段（支持嵌套在 obj.extra 中，或扁平在 obj 顶层中的非基线字段）
    const extra: Record<string, any> = {};
    if (obj.extra && typeof obj.extra === "object" && !Array.isArray(obj.extra)) {
        Object.assign(extra, obj.extra);
    }
    const baselineKeys = new Set([
        "findings", "scorecard", "action_log", "evidence_refs", "missing_evidence",
        "confidence", "status", "child_run_id", "duration_ms", "completion_tokens",
        "prompt_tokens", "error_kind", "raw_result_json", "kind", "steps",
        "routing", "withdrawn_findings", "objection_verdicts", "steps_used",
        "task_id", "attempt_id", "extra", "custom_schema", "changed_files",
        "test_command", "test_status", "test_output_tail", "workspace_copy", "patch_ref"
    ]);
    for (const [k, v] of Object.entries(obj)) {
        if (!baselineKeys.has(k) && v !== undefined && v !== null) {
            extra[k] = v;
        }
    }

    const customSchema: ContractSchema | undefined =
        (obj.custom_schema && typeof obj.custom_schema === "object") ? obj.custom_schema : undefined;

    const steps: AgentWorkerStep[] = [];
    if (actionLog.length > 0) {
        actionLog.forEach((item, idx) => {
            let tool = "action";
            let explicitIntent: string | undefined = undefined;
            let rawTarget = item;

            // 支持 action[intent]: params 格式
            const intentMatch = item.match(/^([a-zA-Z0-9_-]+)\[([^\]]+)\]:\s*([\s\S]+)$/);
            if (intentMatch) {
                tool = intentMatch[1].trim();
                explicitIntent = intentMatch[2].trim();
                rawTarget = intentMatch[3].trim();
            } else if (item.includes(":")) {
                const parts = item.split(":");
                tool = parts[0].trim();
                rawTarget = parts.slice(1).join(":").trim();
            }

            const inferred = inferStepIntent(tool, rawTarget, explicitIntent);

            steps.push({
                stepNumber: idx + 1,
                title: inferred.title,
                tool,
                description: inferred.cleanTarget,
                status: "succeeded",
            });
        });
    }

    return {
        findings: findings.length > 0 ? findings : undefined,
        scorecard: (obj.scorecard && typeof obj.scorecard === 'object') ? {
            correctness: Number(obj.scorecard.correctness) || 0,
            risk: Number(obj.scorecard.risk) || 0,
            style: Number(obj.scorecard.style) || 0,
            test_coverage: obj.scorecard.test_coverage != null ? Number(obj.scorecard.test_coverage) : null,
            null_reason: (obj.scorecard.null_reason as string | null) ?? null,
            synthesized: Boolean(obj.scorecard.synthesized),
        } : undefined,
        actionLog: actionLog.length > 0 ? actionLog : undefined,
        evidenceRefs: evidenceRefs.length > 0 ? evidenceRefs : undefined,
        confidence,
        steps: steps.length > 0 ? steps : undefined,
        extra: Object.keys(extra).length > 0 ? extra : undefined,
        customSchema,
    };
}

export function extractWorkerDetails(step: AgentStepItem): { name: string; taskDesc: string; role: "reviewer" | "coder" | "worker"; roleLabel: string; model?: string } {
    let rawParamsObj: any = step.params || (step as any).params_summary;
    if (typeof rawParamsObj === "string") {
        try { rawParamsObj = JSON.parse(rawParamsObj); } catch { rawParamsObj = null; }
    }
    const profile = rawParamsObj && typeof rawParamsObj === "object" ? String(rawParamsObj.profile || "").toLowerCase() : "";
    const isReviewer = step.tool === "child_reviewer" || step.action === "child_reviewer" || profile === "reviewer";
    const isWriter = step.tool === "child_writer" || step.action === "child_writer" || profile === "writer";
    const isGeneralTask = (step.tool === "child_task" || step.action === "child_task") && !isReviewer && !isWriter && profile !== "worker";
    const role: "reviewer" | "coder" | "worker" = isReviewer ? "reviewer" : isWriter ? "coder" : "worker";
    const defaultLabel = isReviewer ? "代码审查员" : isWriter ? "沙箱写入员" : isGeneralTask ? "协同子任务" : "侦察工作者";
    const defaultRoleLabel = isReviewer ? "审查" : isWriter ? "写入" : isGeneralTask ? "子任务" : "侦察";

    let taskDesc = "";
    let explicitRoleLabel = "";
    let explicitRole = "";
    let model = "";

    const params = step.params || (step as any).params_summary;
    if (params) {
        let p: any = params;
        if (typeof params === "string") {
            try { p = JSON.parse(params); } catch { taskDesc = params.trim(); }
        }
        if (p && typeof p === "object") {
            taskDesc = String(p.task || p.question || p.goal || p.instruction || p.command || "").trim();
            explicitRoleLabel = String(p.role_label || p.roleLabel || p.card_label || "").trim();
            explicitRole = String(p.role || p.role_name || p.roleName || "").trim();
            model = String(p.model || p.model_id || p.modelId || "").trim();
        }
    }
    if (!model && (step as any).modelTier) {
        model = String((step as any).modelTier).trim();
    }
    if (!taskDesc && step.description && step.description !== "执行操作") {
        taskDesc = step.description.trim();
    }
    if (!taskDesc && step.action && step.action !== "执行操作") {
        taskDesc = step.action.trim();
    }

    // 智能推导：若未显式传 role_label，从任务描述或步骤描述中正则提取角色名称（如“阶段级写入审查（专家角色：🎨 前端视觉审查官）”）
    if (!explicitRoleLabel) {
        const fullSearchText = `${taskDesc} ${step.description || ""} ${step.action || ""}`;
        const match = fullSearchText.match(/(?:专家角色|挂载专家|角色)[：:]\s*([^\s，,）)\n]+)/);
        if (match && match[1]) {
            explicitRoleLabel = match[1].trim();
        }
    }

    // 优先使用明确的角色身份（例如“🎨 前端视觉与交互审查官”或“🛡️ 安全架构专家”）
    let name = explicitRoleLabel || (explicitRole ? `${defaultRoleLabel} · ${explicitRole}` : defaultLabel);
    let roleLabel = explicitRoleLabel || defaultRoleLabel;

    if (!explicitRoleLabel && !explicitRole && taskDesc) {
        const cleanDesc = taskDesc.split(/\r?\n/)[0].replace(/^[🔍⚡🛡️🔧\s]+/, "").trim();
        const shortDesc = cleanDesc.length > 18 ? cleanDesc.slice(0, 17) + "…" : cleanDesc;
        name = `${defaultRoleLabel}: ${shortDesc}`;
    }

    return {
        name,
        taskDesc: taskDesc || (isReviewer ? "深入审查代码变更与安全隐患" : isWriter ? "在隔离沙箱中编写代码与测试" : "在工作区执行独立侦察与分析"),
        role,
        roleLabel,
        model: model || undefined,
    };
}

export function extractSubagentsFromStep(
    step: AgentStepItem | null | undefined,
    allSteps: AgentStepItem[] = [],
    liveWorkers: AgentWorkerItem[] = [],
): AgentWorkerItem[] {
    if (!step || !isWorkerStep(step)) return [];
    const ids = getStepJobIds(step);
    if (!ids.length) {
        // Only an exact, explicitly registered pending dispatch placeholder is eligible.
        return allSteps.includes(step) ? getStepWorkers(step, liveWorkers) : [];
    }
    const liveById = new Map(getStepWorkers(step, liveWorkers).map(w => [w.id, w]));
    const related = new Set(ids);
    const receipts = new Map(parseChildJobReceipts(step).map(r => [r.id, r]));
    const origins = new Map<string, AgentStepItem>();
    // Resolve metadata/results by ID, not by "the closest dispatch" or the same role.
    for (const source of allSteps) for (const r of parseChildJobReceipts(source)) {
        if (related.has(r.id)) receipts.set(r.id, { ...receipts.get(r.id), ...r });
        if (r.status == null && stepWorkerTool(source) !== "wait_jobs" && stepWorkerTool(source) !== "wait_for_jobs") origins.set(r.id, source);
    }
    // A wait parameter identifies a job, not its role. Only real child receipts or live
    // child events establish Agent identity; ordinary shell jobs stay outside the team.
    return ids.filter(id => liveById.has(id) || receipts.get(id)?.tool).map(id => {
        const live = liveById.get(id);
        if (live) return live;
        const receipt = receipts.get(id);
        const source = origins.get(id) || step;
        let metadataSource = source;
        let metadataReceipt = receipt;
        const seen = new Set<string>([id]);
        // A resume's input id identifies its predecessor, while its own receipt
        // identifies the new attempt. Reuse only predecessor metadata, never output/status.
        while (stepWorkerTool(metadataSource) === "resume_child") {
            let input: any = metadataSource.rawParams ?? metadataSource.params;
            if (typeof input === "string") { try { input = JSON.parse(input); } catch { break; } }
            const previousId = input?.child_run_id || input?.id;
            const previous = typeof previousId === "string" ? origins.get(previousId) : undefined;
            if (!previous || seen.has(previousId)) break;
            seen.add(previousId);
            metadataSource = previous;
            metadataReceipt = parseChildJobReceipts(previous).find(r => r.id === previousId);
        }
        let params: any = metadataSource.rawParams ?? metadataSource.params;
        if (typeof params === "string") { try { params = JSON.parse(params); } catch { params = {}; } }
        if (metadataReceipt?.dispatchIndex != null && Array.isArray(params?.dispatches)) params = params.dispatches[metadataReceipt.dispatchIndex];
        const tool = receipt?.tool || (stepWorkerTool(source).startsWith("child_") ? stepWorkerTool(source) : "child_worker");
        const details = extractWorkerDetails({ ...metadataSource, tool, action: tool, params });
        const arts = parseWorkerArtifacts(receipt?.output);
        const status = receipt?.status || "pending";
        return { id, name: details.name, role: details.role, roleLabel: details.roleLabel,
            model: details.model || arts.extra?.model || receipt?.model || undefined,
            status,
            currentStep: status === "succeeded" ? "任务已完成并回收结论" : status === "failed" ? "子任务失败，查看错误详情"
                : receipt?.description || details.taskDesc || "尚未收到子任务结论",
            currentTool: tool, progress: status === "succeeded" || status === "failed" ? 100 : 0,
            startedAt: source.timestamp, durationMs: receipt?.durationMs, output: receipt?.output,
            findings: arts.findings, scorecard: arts.scorecard, evidenceRefs: arts.evidenceRefs,
            confidence: arts.confidence, steps: arts.steps,
            extra: stepWorkerTool(source) === "resume_child" ? { ...arts.extra, resumed: true } : arts.extra,
            customSchema: arts.customSchema,
        };
    });
}

/** Display actual invocation fields, never infer the purpose from command text. */
export function workerStepInvocation(step: AgentWorkerStep): string {
    let input: any = step.params;
    if (typeof input === "string") { try { input = JSON.parse(input); } catch { input = {}; } }
    const p = input && typeof input === "object" ? input : {};
    const action = step.action || step.tool || "";
    const branches: AgentWorkerStep[] = Array.isArray(p.parallel) ? p.parallel : Array.isArray(p.commands) ? p.commands : [];
    if (branches.length) {
        return [action, ...branches.map(branch => workerStepInvocation(branch)).filter(Boolean)].filter(Boolean).join("\n");
    }
    const command = typeof p.command === "string" ? p.command
        : typeof p.cmd === "string" ? p.cmd
        : step.view?.kind === "terminal" ? step.view.command : "";
    if (command) return action ? `${action}\n${command}` : command;
    const parts = [action];
    const path = p.path ?? p.file_path;
    if (typeof path === "string") parts.push(path);
    const query = p.query ?? p.pattern;
    if (typeof query === "string") parts.push(query);
    if (typeof p.start_line === "number") parts.push(`#L${p.start_line}${typeof p.end_line === "number" ? `-${p.end_line}` : ""}`);
    if (typeof p.output_id === "string") parts.push(`output_id=${p.output_id}`);
    return parts.filter(Boolean).join(" · ");
}

export function formatWorkerName(name: string): string {
    if (!name) return "子 Agent";
    if (/[🎨🛡️🔧⚡🔍🧠🎭🤖💻]/.test(name) || /审查官|审查员|专家|架构师|写入员|工作者|设计官/.test(name)) {
        if (name.includes("：") || name.includes(":")) {
            const parts = name.split(/[:：]/);
            if (/角色|专家|挂载/.test(parts[0]) && parts[1]?.trim()) {
                return parts[1].trim().slice(0, 14);
            }
        }
        return name.length > 14 ? name.slice(0, 13) + "…" : name;
    }
    if (name.includes("：") || name.includes(":")) {
        const prefix = name.split(/[:：]/)[0].trim();
        if (prefix.length <= 10) return prefix;
    }
    const match = name.match(/(Agent\s*[-_]?[A-Za-z0-9]+)/i);
    if (match && match[1]) {
        return match[1].replace(/[-_]/g, " ");
    }
    if (name.length > 12) {
        return name.slice(0, 11) + "…";
    }
    return name;
}

export function getRoleIcon(role: string): string {
    switch (role) {
        case "reviewer":
            return "🛡️";
        case "coder":
            return "⚡";
        case "researcher":
            return "🔍";
        case "master":
            return "👑";
        default:
            return "⚡";
    }
}

export function workerStatusText(status: string): string {
    const map: Record<string, string> = {
        running: "执行中",
        succeeded: "已完成",
        failed: "失败",
        pending: "待命中",
        challenged: "验证未闭合",
    };
    return map[status] || "待命";
}
