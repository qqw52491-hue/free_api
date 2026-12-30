//! 静态提示词与内置工具菜单组装。
//!
//! 从 main_loop 抽出的纯组装逻辑：核心系统提示词加载、task_store 数据区说明、
//! 内置本地工具菜单扫描。索引顺序固定，完整用法按需追加，便于前缀缓存。

use tauri::AppHandle;
use tauri::Manager;

/// 动态构建内置工具紧凑列表字符串（用于决策提示词尾部索引，避免硬编码不同步）
pub fn build_builtin_tools_compact_list() -> String {
    let mut names = BUILTIN_TOOL_SPECS
        .iter()
        .map(|s| s.name)
        .collect::<Vec<_>>();
    // 补齐项目受管资源工具别名（当存在项目时）
    if !names.contains(&"project_resources") {
        names.push("project_resources");
    }
    names.join(", ")
}

/// 加载核心系统提示词：优先资源目录，逐级回退到源码目录，最后用编译期嵌入副本。
pub fn load_base_prompt(app: &AppHandle) -> String {
    let core_logic_embedded = include_str!("../../prompts/core_logic.md");
    let prompt_path = app
        .path()
        .resource_dir()
        .unwrap_or_default()
        .join("prompts/core_logic.md");
    std::fs::read_to_string(&prompt_path)
        .or_else(|_| std::fs::read_to_string("src-tauri/prompts/core_logic.md"))
        .or_else(|_| std::fs::read_to_string("prompts/core_logic.md"))
        .unwrap_or_else(|_| core_logic_embedded.to_string())
}

#[derive(Clone, Copy)]
pub(crate) struct BuiltinToolSpec {
    pub(crate) name: &'static str,
    pub(crate) quick: &'static str,
    pub(crate) summary: &'static str,
    pub(crate) actions: &'static [&'static str],
}

/// 能力索引（capability_search）索引内置工具用的只读视图。
pub(crate) fn builtin_tool_specs() -> &'static [BuiltinToolSpec] {
    BUILTIN_TOOL_SPECS
}

/// 内置工具常驻索引和按需契约。
///
/// 它只承载稳定的工具名、动作、必填字段与确认条件；长范例、罕见边界
/// 和外部 MCP schema 仍由 tool_manual 按需加载。真实 handler 继续负责最终校验。
const BUILTIN_TOOL_SPECS: &[BuiltinToolSpec] = &[
    BuiltinToolSpec {
        name: "current_model",
        quick: "查询刚才实际调用的模型，无参数",
        summary: "按需查询自己刚才一轮实际请求的模型 ID 和名称；与可派发模型目录分开。旧记录缺少字段时返回 null。",
        actions: &[crate::llm::CURRENT_MODEL_TOOL_PROMPT],
    },
    BuiltinToolSpec {
        name: "context_usage",
        quick: "上轮输入输出、上下文占比和计量来源，无参数",
        summary: "按需查询自己刚完成请求的输入、输出、上下文窗口、占比和计量来源。",
        actions: &[crate::agent::types::CONTEXT_USAGE_TOOL_PROMPT],
    },
    BuiltinToolSpec {
        name: "fail_task",
        quick: "无法继续时单独输出 {\"fail_task\":{\"reason\":\"具体原因\"}}",
        summary: "无法继续时明确失败停止，不是成功交付：单独输出 {\"fail_task\":{\"reason\":\"具体失败原因\"}}。宿主保留已有改动/证据/TODO/审查要求并停止后台任务；无需先完成或豁免义务。不要附带写入或把未完成任务包装为 finish。",
        actions: &["fail_task(reason: non-empty string)"],
    },
    BuiltinToolSpec {
        name: "finish_patch",
        quick: "最近退稿修订(base_output_id, edits?)，照常验收",
        summary: "只用于宿主标明可修订的最近一次终审退稿。未提供的字段沿用原稿。也可直接交完整 finish。",
        actions: &[
            r#"{"tool":"finish_patch","params":{"base_output_id":"退稿回执的 output_id","edits":[{"field":"details","target_content":"全部通过","replacement_content":"本机测试通过，未在线验证"}]}}"#,
            "edits 按原文唯一且互不重叠的片段同时替换，field 为 summary 或 details。也可整段提供 summary、details 或整组替换 evidence_items、artifacts，空数组清除。仅文件变化可只传 base_output_id。",
        ],
    },
    BuiltinToolSpec {
        name: "finish",
        quick: "交付 summary、details?、evidence_items?、artifacts?，事实纠正改文，人工接管用 ask_human(kind: final_review_takeover)",
        summary: "终态交付：工作完成后优先直接调用 finish，宿主会执行与 prepare_finish 相同的适用验收，复杂任务同样适用；直接交付不表示跳过验证或审查。有终审时先由宿主验收，审过后才展示该稿；未要求终审的普通问答可直接 finish，无需再跑 prepare_finish。涉及验证时，summary 写实际检查及结果，点明影响结论的未实测环节。用户正文先给结论，不列内部回执号或工具流水；除非用户明确索要编号，不设「证据回执」清单。需要时用自然语言说明依据，原始证据留在宿主记录。较长正文放在 details，重要局限随正文展示。可选 evidence_items 单独折叠展示补充依据，按需用 output_ids 引用已有回执，不复制长日志。summary 和 details 均支持 Markdown，字符串按 JSON 规则转义。代码类任务先完成适用验证并处理已有待办与审查问题；文件产物路径放进 command.artifacts（支持 tmp/ 会话产物路径）。【直接交付示例】用户问接口能否访问，但只查了服务状态时：{\"tool\":\"finish\",\"command\":{\"summary\":\"服务状态为 active，接口能否访问尚未实测。\",\"details\":\"本轮查询了服务管理器，未向接口发送请求。\"}}。示例内容应替换为本次实际结果。【可选预检】需要先查看尚未满足的验收条件时，可单独调用 prepare_finish，并在 prepare_finish 对象内提交准备交付的 summary、details、可选 evidence_items 及适用的产物和角色输出字段；就绪后将相同交付内容放入 finish 参数，材料与验收状态未变时复用收据。正文补充或修改后需要重新核验；未就绪时按具体反馈补正后可直接 finish。只需要本次收尾审查独立上下文时，finish 参数或 prepare_finish 同级可填 inherit_parent_context:false；只影响材料传递，不跳过审查。",
        actions: &[
            "finish(summary: string, details?: string, evidence_items?: {title: string, detail: string, output_ids?: string[]}[], artifacts?: string[]) — 依据用短标题和纯文本说明，原工具回执可按 output_id 回查。",
            r#"可选依据示例：{"tool":"finish","params":{"summary":"服务正在运行，尚未验证外部访问。","evidence_items":[{"title":"服务状态","detail":"查询返回 active。","output_ids":["实际回执的 output_id"]}]}}。没有引用时省略 output_ids。"#,
            "终审分三类。阻塞缺陷修复实现或补证，事实纠正按最新证据同步修订摘要、报告和相关产物，区分影响范围与实测范围，删减无依据的说法。两者可修正后重新提交。普通建议可选。批准方案不会豁免终审。若缺人工批准，请处理当前版本的审批，重复 finish 不会取得批准。",
            "文件数量只用于提醒，阶段审查由执行方按需调用 request_stage_review。交付只待本批阶段审查时宿主自动等待并复核原稿，其他后台任务用 wait_jobs 回收。验证声明按最后相关改动核对，区分语法、功能断言、预览和真实环境。",
            "交付时自动登记或刷新同路径文件。路径已知直接填入 artifacts，无需另查。路径未知可取 artifact_manager.list_artifacts 返回的 canonical_path。示例：{\"tool\":\"finish\",\"params\":{\"summary\":\"已附上原报告\",\"artifacts\":[\"/path/to/report.md\"]}}。路径换成实际回执中的 canonical_path；也可传同会话的对象 {\"artifact_id\":\"实际编号\"}。仅重新展示时无需读取或重写正文。",
            "终审未取得结论而用户希望接管时，调用 ask_human(kind: final_review_takeover) 展示确认卡片；普通聊天答复和自行派发的子审查不改变终审状态。收到宿主接管通知后，保留验证和已有阻塞，正常收尾。",
        ],
    },
    BuiltinToolSpec {
        name: "ask_human",
        quick: "普通提问传 message，可附 form(kind,title,options?)。选择题用 form.options 数组，每项含 id、label。普通提问省略 params.kind。回复编号按当次原题或选项 ID 对照",
        summary: "请求人类输入、选择或确认；form支持 single_select|multi_select|confirm|text|file_picker|custom_html",
        actions: &[
            "ask_human(message: string, kind?: plan_approval|stage_review_arbitration|final_review_takeover|manual_final_review_finding, form?: {kind, title, options?: [{id, label}]}) — 普通询问不授予审批。方案审批须明确指定 plan_approval；阶段争议可选人工仲裁，修复无需先仲裁",
            "终审接管：{\"tool\":\"ask_human\",\"params\":{\"kind\":\"final_review_takeover\"}}。终审未取得结论时由宿主提供确认卡，用户可接管本任务并直接继续。",
            "人工接管终审后，按宿主列出的 FR 编号逐条复核。示例：{\"tool\":\"ask_human\",\"params\":{\"kind\":\"manual_final_review_finding\",\"finding_id\":1,\"evidence\":\"已修复空值处理；src/parser.rs:20，测试回执 output_id=实际ID\"}}。证据写实际修复、出处与结果。用户点确认只关闭这条，验证照常执行。",
        ],
    },
    BuiltinToolSpec {
        name: "get_step_output",
        quick: "按 output_id 回查工具原文（含 ask_human 问答），branch_id?、offset?、limit?，翻页沿用 next_offset",
        summary: "分页取回宿主已保存的工具回执；上游未返回、截断或采集失败而未保存的内容无法恢复。归档摘要是历史线索，具体事实可按 output_id 回查核实，不保证所有历史无损还原",
        actions: &["get_step_output(output_id: string, branch_id?: string [并行调用按提交顺序汇总，用回执中的原始分支 ID 展开单项，选中后 offset 在分支内计数], offset?: number, limit?: number [默认 3000，最多 6000 字符], raw?: boolean) — 旧版问答默认按唯一回执补原提问，raw=true 只读原回执。has_more 为 true 且需要继续读取时，保持 output_id、分支及 raw 设置，用返回的 next_offset 作为下一页 offset。"],
    },
    BuiltinToolSpec {
        name: "capability_search",
        quick: "查询 query，kind?=builtin|mcp|skill|instruction|role，namespace?、offset?、limit?，精确工具 ID 取规格，MCP 附运行目录与看图提示",
        summary: "统一能力检索：按动作关键词搜索时，少量 MCP 候选直接带完整 input_schema，可立即调用；精确填写插件名/工具名返回该工具完整规格。query 只填插件名则分页浏览真实动作目录；has_more 时沿 next_request 继续。已有名称和足够参数时可直接使用，不要求先查询；缺规格的候选可用 load_request 精确加载。next_tool_hint 是可选的指令顶层预加载字段，不放进 command。",
        actions: &[
            "search(query: string [动作关键词或插件名或完整工具 ID], kind?: builtin|mcp|skill|instruction|role, namespace?: string [插件名/目录名，定向搜索可用], limit?: <=40 [默认动作搜索 5、插件目录 40], offset?: number)",
        ],
    },
    BuiltinToolSpec {
        name: "search",
        quick: "检索 query，kinds 为数组，可选 history、code、all，code 或 all 必传 path，按定位线索和 output_id 取原文",
        summary: "代码与历史定位工具。可先看定位线索，用 output_id 和对应 branch_id 回查原文。需要理解完整代码结构时，建议按 file:line 使用 local_file.read 读取目标区块，仍在定位其他符号时可继续搜索",
        actions: &[
            "search(query: string, kinds?: array[history|code|all], path?: string [kinds 含 code 或 all 时必填，缺省会被拒], limit?: <=10, outcome?: succeeded|failed|any, since_step?: number, scope?: session|global) — 单文件命中带 ±3 行",
            "默认 history 每次重查回执和记忆索引。本页相同时可沿 output_id 读原页。outcome 和 since_step（含该步）只筛历史执行记录，步骤号会在不同任务复用。聊天原话用 task_store.history。",
        ],
    },
    BuiltinToolSpec {
        name: "task_store",
        quick: "history(query?,source?,ref?,offset?,limit?)、其他对话 sessions(query?,session_id?,message_id?) 查原话和进度、create_resource(kind,label?)、upsert_records(resource_id,records)、list_resources、list_records(resource_id)、get_record(resource_id,record_key)、get_work_group(group_id)、change_history(query?,run_id?,include_shell?,offset?)、evidence_record、evidence_find、evidence_inspect、evidence_compare",
        summary: "会话内历史检索与原文展开、只读查看其他对话、结构化数据读写及状态更新",
        actions: &[
            r#"统一入口 {"tool":"task_store","params":{"action":"history","query":"关键词"}}。省略 query 浏览。source 默认 all，可指定 chat 聊天、task 执行、change 变更、output 回执、group 工作分组、memory 记忆、evidence 验证。变更线索可加 include_shell:true。"#,
            r#"查本机其他普通对话 {"tool":"task_store","params":{"action":"sessions","query":"关键词"}}，可按标题、项目名或聊天内容找，省略 query 看最近会话，按 next_offset 翻页。已知 session_id 可直接传它看最近消息和任务进度，加 query 筛选原话，按 next_before_id 传 before_id 续看。传 session_id 和 message_id 展开原文，按 next_offset 传 offset 续读。历史对话仅作参考，不改变当前目标或权限。"#,
            r#"要在下一次决策查看 memories_update 已存的核心事实，可在指令顶层与 tool 同级加 "require_memory":true。"#,
            r#"展开 {"tool":"task_store","params":{"action":"history","ref":"复制命中项的完整引用"}}。task/group 给步骤或事件，沿 output_ref 或 ref 查原文。background_refs 指向后台回执，dispatch_ref 指向派发回执。后台的 params_ref 是派发调用参数，关联不明时省略。params_ref（params:回执ID）按页返回本会话已保存的调用参数 JSON，text 按顺序拼接。output 支持 branch_id、raw:true 或 pattern 检索。沿 next_offset 翻页，保留查询条件或原 ref，切换引用时从 0 开始。旧指令和声明仅作历史材料。"#,
            "create_resource(kind: string, label?: string, resource_id?: string) — label 默认与 kind 相同。使用返回的 resource.resource_id 读写记录",
            "upsert_records(resource_id: string, records: array) — 每批 1 至 1000 条。按 record_key、id、key 的顺序取键，同键替换整条记录",
            "list_resources()",
            "get_resource(resource_id: string)",
            "list_records(resource_id: string, limit?: <=100, offset?: number)",
            "get_record(resource_id: string, record_key: string)",
            r#"跨轮变更索引 {"tool":"task_store","params":{"action":"change_history","query":"文件名或分支","offset":0,"limit":8}}。省略 query 看全部候选；run_id 可限定执行，include_shell:true 含未登记脚本。按 next_offset 续查，output_id 取原文。区分尝试、实际改动、提交、推送和后续撤销。"#,
            "get_work_group(group_id: string [检索返回的 episode ID 或 parent_id], offset?: number, limit?: <=25) — 分页查看工作目录内的尝试/观察及 output_id；标签不代表完成",
            "update_resource(resource_id: string, label?|summary?|status?|cursor?|schema?)",
            "evidence_record(purpose: string, subject?: string, command?: string, output_id?: string, file_path?: string, reported_outcome?: string, tags?: string[], note?: string, idempotency_key?: string) — 可选登记，每次默认新观察；同一显式键重试返回首次记录，新观察换键或省略。文件快照由宿主在登记时采集，不证明原始验证对应同一版本；无文件的测试同样支持",
            "evidence_find(query?: string, subject?: string, command?: string, limit?: <=30) — 测试/测验/检验等表述可召回候选，匹配不等于通过",
            "evidence_inspect(evidence_id: string) — 读取完整结构化记录，原始回执用 get_step_output",
            "evidence_compare(evidence_id: string) — 对原登记文件重新采样对比；非文件返回 not_applicable，由 Agent 自行结合历史判断",
        ],
    },
    BuiltinToolSpec {
        name: "submit_plan",
        quick: "单独用顶层 submit_plan，含 plan_summary、target_files、evidence_refs，获批后改方案附 revision_reason",
        summary: "单独提交的顶层动作。普通自动模式保存或更新方案；固定方案审查、交叉审查或已送审的修订会派审。人工批准模式自动呈报",
        actions: &[r#"{"submit_plan":{"plan_summary":"拟采用的方案","target_files":[],"evidence_refs":[]}}。可附 intended_verification、assumptions、open_questions；固定审查按证据策略提供引用，获批后修订填 revision_reason。"#],
    },
    BuiltinToolSpec {
        name: "request_plan_review",
        quick: "主动送审已登记方案 request_plan_review(question?,inherit_parent_context?)，单独调用",
        summary: "主动送审最近一次 submit_plan 登记的方案，复用原方案及其证据，可补充关注点。单独调用，已派发时用 wait_jobs 收取结论。仅有局部疑问可用 child_reviewer 的 ad_hoc",
        actions: &["request_plan_review(question?: string [希望核实的问题], inherit_parent_context?: boolean)"],
    },
    BuiltinToolSpec {
        name: "request_stage_review",
        quick: "按需核对近期改动 request_stage_review(question?,inherit_parent_context?)，单独调用，文件数仅提醒",
        summary: "按需发起本任务的正式阶段审查，单独调用。可直接修复审查发现，问题保留给终审核验。可在关键接口定稿、后续修改依赖当前决定时发起，无需等文件数量提醒。已关闭时不派发。自动带上近期变更、可用证据和复核线索，派发后可继续独立工作或 wait_jobs 等待。方案审查、终审仍按原配置执行",
        actions: &["request_stage_review(question?: string [希望核实的具体问题], inherit_parent_context?: boolean [默认允许按条件复用父上下文])"],
    },
    BuiltinToolSpec {
        name: "child_reviewer",
        quick: "只读 investigate，每项必传 question，另至少传 evidence_refs 字符串数组、evidence_excerpt 字符串或 resource_ids 字符串数组之一。专项咨询显式填 review_purpose=ad_hoc",
        summary: "受限只读子调查：审查父证据包，回交带 ID/严重级别/物理行号的结构化 findings 与 routing（certain/needs_alignment/blocked）；专项咨询由你按需选择 ad_hoc，无需登记方案。正式方案审查建议先登记，已启动的正式批次需收回结论，派发全部失败保持原方案状态。根据证据决定如何处理意见。可使用宿主授权的只读取证工具，不可写入文件；支持单发或 dispatches 批量并发派发多个专家会审",
        actions: &[
            "investigate(question: string, inherit_parent_context?: boolean [默认建议复用父上下文；仅当任务完全自包含或旧历史会干扰时填 false；宿主复核权限与实际模型请求], context?: string [派发方背景，作为待核对材料], review_purpose?: ad_hoc [主动专项审查，独立结果，不参与方案审批；可引用本次调查发现的证据，引用本身不代表宿主已核实；例如 params 中填 review_purpose=ad_hoc；省略沿用方案审查], model_id?: string [仅主动专项审查；先用 child_task.models 取得精确 ID；角色默认可覆盖，用户锁定优先], role?: string [挂载专精角色卡标识], evidence_refs?: string[] [去重后合计 <=16384 字符，含分隔；无固定条数或单条长度限制], evidence_excerpt?: string <=6000 chars, resource_ids?: string[] <=2 [仅当前项目会话的受管资源；不得传路径] 【⚠️证据三选一必填：refs/excerpt/resource_ids 至少供给一项（通常为你刚读过的文件路径列表），本次调用未提供三者中的任一项会被拒】, custom_inputs?: object [专项业务参数；角色卡声明必填项必须供给；verified_facts/hard_constraints/definition_of_done 分节呈现，字段名不认证来源；入口分流另以可修正的 triage_reference 附带；注意 plan_summary 不算证据], dispatches?: Array<{question, review_purpose?, inherit_parent_context?, role?, model_id?, evidence_refs|evidence_excerpt|resource_ids 三选一必填, ...}> [每项 review_purpose 必须一致；一步批量并发派发多个审查员会审，inherit_parent_context 写在所选成员自己的参数里，不影响其他成员])",
        ],
    },
    BuiltinToolSpec {
        name: "child_writer",
        quick: "实施角色兼容入口 dispatch(task,focus_paths?,test_command?)、apply",
        summary: "实施角色兼容入口：等价 child_task.dispatch(profile=writer)，使用通用主循环并直接修改共享父工作区。apply 仅用于已有的历史隔离补丁。模型按显式派发或角色、工位默认选择，用户锁定优先；指定测试命令进入现有验证契约。",
        actions: &[
            "dispatch(task: string, model_id?: string [可覆盖角色默认模型], test_command?: string [可选单条命令；指定后须执行，未指定按实际任务选择验证], focus_paths?: string[] <=5, role?: string, context_excerpts?: {background?: string, todo_slice?: string[], file_hints?: string[], prior_findings?: string[]}, custom_inputs?: object [专项业务参数；verified_facts/hard_constraints/definition_of_done 分节呈现，字段名不认证来源；入口分流另以可修正的 triage_reference 附带], dispatches?: Array<{task, test_command?, ...}> [一步批量派发多个 writer])",
            "apply(child_run_id: string) [审阅 diff 后机械合入：宿主逐文件现算冲突指纹，全部干净才搬运，任何冲突整体拒绝；副本已回收时自动退化到补丁工件合入]",
        ],
    },
    BuiltinToolSpec {
        name: "work",
        quick: "独立后台 start(goal,workspace?=private|current_project|project,project_id?)、projects、list、status(work_id)、supplement/cancel/resume。目录冲突排队",
        summary: "普通主对话和 Work 可单独调用 work 开独立对话、管理本对话创建的 Work。需要本轮集成和回收时用 child_task。受理只表示已登记，Work 独立交付，完成或需要人工回答时另行通知。应用退出会中断执行。",
        actions: &[
            r#"独立执行 {"tool":"work","params":{"action":"start","goal":"核对报告并列出待确认项","title":"报告核对"}}。默认 private 使用独立临时目录。workspace=current_project 只用当前项目，须等本轮释放工作区，避免在本轮等待。写清独立目标、边界和约束，历史可用 task_store.sessions 回查。可选 request_id 在同一逻辑任务内重试时保持一致。"#,
            r#"projects(query?,offset?,limit?) 查已登记项目名和 ID。跨项目用 {"tool":"work","params":{"action":"start","goal":"检查最近提交","workspace":"project","project_id":"<登记ID>"}}。按返回的项目 ID 精确派发，名称和路径不能代替 ID。"#,
            r#"list(offset?,limit?) 列本对话创建的 Work。status(work_id,offset?) 查当前 run_id、进度和结果，按 next_offset 续读。waiting_human 请用户打开 Work 原问题回答。"#,
            r#"supplement(work_id,run_id,message) 给正在运行的 Work 补充要求，不代答人工问题。cancel(work_id,run_id) 请求停止。resume(work_id,run_id) 恢复已停止或失败的原任务，不改变授权。控制用最新 run_id，恢复后 work_id 不变。"#,
        ],
    },
    BuiltinToolSpec {
        name: "child_task",
        quick: "协作 dispatch(task,profile?,role?,model_id?,execution?)、models、list、status(child_run_id)、send/ask(target,至少一项 message/data/refs)、inbox、receipt(message_id)、wait(child_run_id?)、read_agent_result(child_run_id,view?)、result(child_run_id)、resume(child_run_id,message)、cancel(child_run_id)，支持项目外部 Agent",
        summary: "统一子任务入口：未指定动作时默认 dispatch，查询成员可用 params.action=list；各动作单步调用，逐次派发的任务在后台并行。profile=task/worker/writer 均使用通用执行器，worker/writer 选择调查/实施角色；reviewer 保留正式审查；role 挂载人设/模型/默认组合，任务标题不决定类型。worker/writer 也能直接通信，无需为通信改选 task。立即返回身份与结果回收方式；共享工作区可并行，相关变更需协调；普通任务最多五层（主任务为第零层）；消息不是人工授权，专用 Agent 原契约保留",
        actions: &[
            "dispatch(task: string, inherit_parent_context?: boolean [默认建议复用；任务完全自包含或历史无关时填 false；由宿主复核], model_id?: string [普通子任务或主动专项审查可用已启用模型的精确 ID；省略依次沿用角色默认、工位默认、父执行模型；用户锁定优先], context?: string [task+context <=65536 字符；可附本次任务相关的背景与文件、回执出处], role?: string, profile?: task|worker|writer|reviewer, custom_inputs?: object [普通子任务按已有事实线索、约束和完成定义分节展示], execution?: {stages?: {plan?: boolean, plan_review?: boolean, stage_review?: boolean, final_review?: boolean} [按本次子任务分别设置；省略沿用角色与子任务默认流程], allowed_tools?: string[], workflow?: {plan_mode?: auto|cross_review|plan_approval, completion?: handoff|delivery, entry_triage?: boolean}}) — 普通 task/worker/writer 可单独选择交回结果或完整交付；已有人工批准要求须保留 plan_approval 和正式方案。模型在宿主授权范围内选工具；allowed_tools 可按工具或 tool.action 进一步缩小范围，空数组禁用业务工具。reviewer 需提供 evidence_refs、evidence_excerpt 或 resource_ids；主动审查填 review_purpose=ad_hoc。正式审查由宿主选取允许的模型。返回 child_run_id",
            "dispatch(executor: project_external, task: string, context?: string, external_agent_id?: string) — 逐次派发项目内的外部只读任务。点名时先查 child_task.models，传匹配连接的 id；省略 ID 使用项目默认。等结果用 child_task.wait，取消用 child_task.cancel",
            "models(offset?: number) — 分页列出已启用模型的精确 model_id、名称和平台。configured_flash_model_id 返回本次配置的可用执行模型精确 ID（不可用时为 null）。project_external_agents 列出项目可用外部连接、默认标记和能力。普通或主动审查派发可用 model_id 显式选择；角色锁定只能由用户设置；不返回凭据",
            "status(child_run_id: string) / list(scope?: current|history, offset?: number, limit?: number) — 查同一任务树主任务及各层成员的状态和近期步骤；list 默认分页返回当前任务树及协作登记，按 next_offset 翻页，scope=history 分页查看本会话此前直接派发的成员；旧 ID 不是本轮等待句柄",
            "send(target: string [任务ID或parent], message?: string, data?: any JSON, refs?: string[], idempotency_key?: string) — 向同树主任务或 task/worker/writer 提问、回复、通知；至少一种内容，合计<=65536字符；保存后返回 message_id；成功结束的通用成员可安排只读收信，是否回复由接收者判断；失败或取消不自动唤醒；方案或阶段审查的对质用 resume_child，终审复审走正式交付入口",
            "ask(target: string [同树已成功结束的子任务ID], message?: string, data?: JSON, refs?: string[], idempotency_key?: string) — 登记一次只读补充答复，返回 request_id/reply_run_id；后台通知负责人，结果送回自己的信箱；需要等答复时用 wait()，不自动修改原成果，不复活已关闭的主任务",
            "read_agent_result(child_run_id: string, view?: result|history|checkpoint|dispatch_input|steps|step_output, offset?: number, limit?: number, after_seq?: number, output_id?: string) — steps 按 next_after_seq 分页，step_output 按同一子执行的 output_id 读回执；result/steps/step_output 也可读本会话此前直接派发的成员。读取不回收结果或改变审批",
            "inbox(child_run_id?: string, offset?: number, limit?: number [1..16]) — 省略 ID 收取自己的消息；指定已授权子任务/前次任务 ID 只分页查看其未投递材料，不核销对方信箱",
            "receipt(message_id: string) — 查自己的收发消息或宿主绑定前次任务的消息原文/投递状态；不代表模型理解或完成",
            "wait(child_run_id?: string, timeout_secs?: number [1..600，默认180]) — 省略 ID 等自己的信箱，收到消息后核对发送方与关联；指定 ID 也可在目标结束时返回。已回收的交接仅返回状态和 read_full 索引，按需用 result 或 read_agent_result 查原文。有真实人工请求时保持挂起直到回答/消息/停止，不消耗模型轮次；普通窗口结束不代表失败",
            "result(child_run_id: string, output_id?: string [可分页读该子任务原始回执]) — 查交接与验收结果，完整 result 可回收自己的已结束子任务，原文仍可回查；最终用户交付仍由父 Agent 负责",
            "resume(child_run_id: string, message: string, model_id?: string [省略沿用原模型；在角色未锁定时可指定其他模型创建新尝试，旧执行与结果保留]) — 对已结束任务追问，新建带原交接与来源的独立后续尝试；send 可直接通信；已成功结束的接收方由新的只读执行收信，原交付不变",
            "cancel(child_run_id: string) — 仅向自己派发的通用任务请求取消；实际终态随后查询",
        ],
    },
    BuiltinToolSpec {
        name: "child_worker",
        quick: "调查角色兼容入口 dispatch(task,focus_paths?,role?)",
        summary: "调查角色兼容入口：等价 child_task.dispatch(profile=worker)，使用通用主循环、共享工具/Skill/MCP、独立检查点和角色契约；默认交回结果，可传 model_id；省略沿用角色默认、探针工位或父执行模型，用户锁定优先。共享工作区可并行，相关任务由主 Agent 协调；按每项实际回执确认受理；wait_jobs 或 child_task.wait 回收结果。用户要求只读时按任务执行，需要工具硬限制可显式配置 allowed_tools。",
        actions: &[
            "dispatch(task: string [自包含侦察任务], model_id?: string [可覆盖角色默认模型], focus_paths?: string[] <=5 [工作区内路径], role?: string, context_excerpts?: {background?: string, todo_slice?: string[], file_hints?: string[], prior_findings?: string[]}, custom_inputs?: object [专项业务参数；verified_facts/hard_constraints/definition_of_done 分节呈现，字段名不认证来源；入口分流另以可修正的 triage_reference 附带], dispatches?: Array<{task, focus_paths?, role?, ...}> [一步批量派发多个 worker])",
        ],
    },
    BuiltinToolSpec {
        name: "wait_jobs",
        quick: "顶层单独等待 job_ids?、timeout_secs?，后台回执按 output_id 回查。只剩阶段审查时 finish 会自动等待并复核原稿",
        summary: "顶层单独调用，挂起等待已登记的后台命令或子任务。finish / prepare_finish 只待本批阶段审查时宿主自动等待并复核原稿，超时可续等；等待本身不调用模型，完成或中断即唤醒。默认窗口 180s，同批连续等待最多扩到 600s；窗口结束不等于任务失败，继续等待复用 job_id，不要重启任务",
        actions: &["wait_jobs(job_ids?: string[], timeout_secs?: number) — 已自动送达的任务无需再等。通知已接收不代表进程成功，result_unknown 表示退出状态未知，先核对现场再决定是否重试。按各 job_id 的执行状态判断，后台结果节选可用 get_step_output 或 search_step_output 查该项 output_id，子任务按回执的 read_full 读取。"],
    },
    BuiltinToolSpec {
        name: "job_cancel",
        quick: "中止本任务后台 Shell，传 job_id，可与独立分支并行，回收确认终态",
        summary: "中止本任务的后台 Shell（含同步超时转后台）。可单独或与独立分支并行调用。信号已发送不等于已退出，终态由 wait_jobs 或自动回收确认",
        actions: &["job_cancel(job_id: string)"],
    },
    BuiltinToolSpec {
        name: "resume_child",
        quick: "专用子任务追问、方案或阶段对质，传 child_run_id、message，附 finding ID",
        summary: "追问既有专用子任务或对质审查结论：继承原对话历史（隔离 writer 另继承工作区副本）；对方案或阶段审查请指定 finding ID，审查员可裁定 withdraw(撤回) 或 maintain(维持)。终审复审走正式交付入口。需提供 child_run_id 与追问 message",
        actions: &[
            "dispatch(child_run_id: string, message: string, test_command?: string [writer 类可重设])",
        ],
    },
    BuiltinToolSpec {
        name: "role_manager",
        quick: "专精角色与默认模型、权限、流程，list、upsert、toggle、delete",
        summary: "专精角色池维护：角色卡包含人设、模型、适用场景、输入输出契约和 execution_defaults 默认组合；派发时传 role 挂载，显式 profile/流程可调整默认值，工具列表仍是权限上限",
        actions: &[
            "list()",
            "upsert(name: string, label?: string, model_id?: string [角色默认模型；锁定由用户设置], persona_prompt?: string, scope_hints?: string, default_test_command?: string, allowed_kinds?: string [逗号分隔 task/worker/writer/reviewer], execution_defaults?: {profile?: task|worker|writer|reviewer [可省略，沿用派发入口], execution?: {stages?: {plan?: boolean, plan_review?: boolean, stage_review?: boolean, final_review?: boolean} [省略自动，false 关闭自动触发；handoff 子任务默认关闭重复环节], allowed_tools?: string[], workflow?: {plan_mode?: auto|cross_review|plan_approval, completion?: handoff|delivery}}} [省略保留原值，空字符串撤下默认组合；正式审查不填 plan_mode；共享 worker/writer 可选择完整流程])",
            "toggle(name: string)",
            "delete(name: string)",
        ],
    },
    BuiltinToolSpec {
        name: "watch_start",
        quick: "监听 kind=file|command、target、interval_secs?，仅变化时通知",
        summary: "持续监听：周期巡检工作区内文件或命令输出，仅在检测到变化时把事件自动注入上下文；finish 前必须释放全部监听",
        actions: &[
            "watch_start(kind: \"file\"|\"command\", target: string, interval_secs?: 5–600)",
        ],
    },
    BuiltinToolSpec {
        name: "watch_stop",
        quick: "交付前释放监听，省略 watch_id 停止本次全部",
        summary: "停止持续监听；省略 watch_id 时停止当前运行的全部监听",
        actions: &["watch_stop(watch_id?: string)"],
    },
    BuiltinToolSpec {
        name: "web_search",
        quick: "联网查来源，传 query",
        summary: "全网检索并返回带来源的结果",
        actions: &["web_search(query: string, max_results?: <=10)"],
    },
    BuiltinToolSpec {
        name: "web_fetch",
        quick: "网页正文转 Markdown，传 url",
        summary: "提取网页正文为 Markdown",
        actions: &["web_fetch(url: string)"],
    },
    BuiltinToolSpec {
        name: "model_manager",
        quick: "平台、模型和档位管理，list_platforms、list_models、key_usage、preview_request、update_model 等，增量用 capabilities_patch",
        summary: "维护模型配置、提供商连接与平台模型绑定",
        actions: &[
            "list_platforms()",
            "key_usage(platform_id: string) [只读脱敏调用次数、并发及冷却秒数，无会话明细]",
            "list_models(platform_id|platform_name?)",
            "add_platform(name: string, base_url: string, api_key?: string, api_keys?: string[], key_round_robin?, shared_rate_limit?) [新增提供商；成功后才能 add_model；支持多Key]",
            "update_platform(platform_id|platform_name: string, name?|base_url?|api_key?|api_keys?, key_round_robin?, shared_rate_limit?) [更新提供商配置或多Key列表]",
            "add_model(platform_id|platform_name: string, model_name: string, context_window?|max_tokens?|temperature?|request_timeout_secs?|provider_capabilities?) [仅已有平台；不得传 base_url/api_key]",
            "update_model(model_id|model_name: string, platform_name?, display_name?|context_window?|max_tokens?|temperature?|request_timeout_secs?|capabilities_patch?|provider_capabilities?|replace_capabilities?|enabled?) [改档位用 capabilities_patch 增量合并；provider_capabilities 整份替换]",
            "preview_request(model_id|model_name: string, platform_name?, capabilities_patch?|provider_capabilities?, reasoning_effort?, max_tokens?, context_window?, temperature?, request_timeout_secs?) [按供应商文档试配 base/tiers/tier_options，预览首次请求及诊断，不联网不写库]",
            "delete_model(model_id|model_name: string, confirm: true)",
            "list_specs()",
            "upsert_spec(name: string, context_window?|max_tokens?|supports_thinking?|default_temperature?|description?)",
            "delete_spec(name|id: string, confirm: true)",
        ],
    },
    BuiltinToolSpec {
        name: "mcp_manager",
        quick: "按文档增量安装配置，list、search_registry、runtime_status 只读，其余传 confirm:true，含 ensure_runtime、install_ref、add_http、add_stdio、update、diagnose、list_tools、refresh",
        summary: "按供应商文档安装、诊断和增量配置 MCP。先查已有配置。除 list/runtime_status/search_registry 外传 confirm:true，用户已委托的安装和验证不逐步追问。普通工具调用无需重连。",
        actions: &[
            "list() / runtime_status()（只读查系统、Shell、代码检索后端、Node/uv、Python、Chrome、git、rg、codex、soffice、pdftoppm、pdfinfo、ffmpeg、ffprobe 的路径，发现文件不代表已运行） / search_registry(query: string)",
            "ensure_runtime(runtime: node|npm|npx|uv|uvx)",
            "install_ref(reference: 包名|GitHub URL|本地目录|.mcpb, env?|append_args?；裸包传参用 add_stdio)",
            "add_http(url: string, name?|headers?|bearer_token?|model_id?|capability_card?)",
            "add_stdio(name: string, command: string, args?: string[], env?: object, capability_card?)",
            "update(name: string, env?|headers?|bearer_token?|append_args?|capability_card?) 仅增补，冲突不覆盖",
            "test(name 或 command+args?/url，可带 env/headers)，真实握手不保存",
            "diagnose(name) / list_tools(name) / refresh(name) 刷新目录，配置下次任务同步生效",
            "toggle(name: string, enabled: boolean) / delete(name: string, confirm: true)",
        ],
    },
    BuiltinToolSpec {
        name: "skill_manager",
        quick: "技能和自定义提示词，resolve(name) 查实际路径、list、install(url)、add(name,content)、delete(id 或 name,confirm:true)，先查重",
        summary: "管理自定义 Skill 与提示词；可从 Git 仓库/本地目录自助安装技能资产包",
        actions: &[
            r#"定位技能 {"tool":"skill_manager","params":{"action":"resolve","name":"技能名"}} 返回 directory 与 manual 绝对路径。database 为纯数据库手册，not_found 未定位，ambiguous 时查看 candidates。"#,
            "list()",
            "add(name: string, content: string, kind?|description?|model_id?)",
            "install(url: string, name?: string) —— clone/复制技能仓库到技能目录并自动登记可路由卡片（探测 SKILL.md，无则回结构清单）",
            "delete(id|name: string, confirm: true)",
        ],
    },
    BuiltinToolSpec {
        name: "schedule_manager",
        quick: "定时任务管理和微信推送，先 list 核对已有计划",
        summary: "定时任务管理：创建/维护按时间自动派发的计划任务，到点自动运行并把结果推送到主人微信",
        actions: &[
            "list()",
            "save(name: string, goal: string, kind: \"daily\"|\"interval\", time?: \"HH:MM\", minutes?: number, project_id?: string, id?: string) [id 省略=新建]",
            "toggle(id: string, enabled: boolean)",
            "delete(id: string, confirm: true)",
            "run_now(id: string) [立即执行一次，不等下一触发点]",
        ],
    },
    BuiltinToolSpec {
        name: "project_manager",
        quick: "list 列出项目，directories 查当前对话生效目录，create/delete 先获用户确认再传 confirm:true",
        summary: "项目（工作区白名单）管理：create/delete 会改变可访问文件范围，必须先向用户确认再传 confirm: true",
        actions: &[
            "list()",
            "directories() — 查询当前主工作区和合并后的附加目录权限。用户可在对话设置中单独授权、调整或取消继承共享项、移动对话。重叠路径以实际生效清单和最深规则为准。移动后以新主目录为准，旧消息中的路径不自动获得访问权。",
            "create(name: string, root_path: string, confirm: true)",
            "delete(project_id: string, confirm: true)",
            "list_resources(project_id: string)",
            "add_resource(project_id: string, path: string, label?: string)",
        ],
    },
    BuiltinToolSpec {
        name: "system_info",
        quick: "本机系统、负载、内存和磁盘余量，overview",
        summary: "本机运行状态：主机/系统、负载、内存、磁盘余量（回答机器状态类问题优先用本工具而非 shell）",
        actions: &["overview()"],
    },
    BuiltinToolSpec {
        name: "wechat_manager",
        quick: "微信通道 status、近期任务、notify 通知，需选择用 ask_human",
        summary: "微信通道：查看桥在线/登录状态与最近任务流水；notify 可在任务执行途中主动给主人微信捎话（非阻塞知会，需要用户决定仍用 ask_human）",
        actions: &[
            "status()",
            "notify(text: string)",
            "recent_runs(limit?: <=50)",
        ],
    },
    BuiltinToolSpec {
        name: "project_resources",
        quick: "仅项目会话，list_resources、read_resource(resource_id)、登记共享文件",
        summary: "仅项目会话可用：查看或读取受管文件，支持将项目内关键文件登记为跨会话共享受管资源",
        actions: &[
            "list_resources(offset?: number, limit?: <=200)",
            "read_resource(resource_id: string)",
            "register_resource(path: string, label?: string)",
        ],
    },
    BuiltinToolSpec {
        name: "artifact_manager",
        quick: "默认 create_document(title,content,format)，register_file(path) 提前登记，list_artifacts 查已登记路径，tmp/ 指会话目录",
        summary: "生成独立受管交付产物（Markdown分析报告、网页看板、数据导出）并登记持久化账本供用户预览/导出；省略 action 默认 create_document，登记已有文件须显式指定 action=register_file",
        actions: &[
            "create_document(title: string, content: string, format: md|html|json|csv|txt)",
            "register_file(path: string) — 将已生成的产物文件登记入产物账本（会话 tmp/ 目录与工作区内文件均可，tmp/ 为推荐落点；如 Excel/PDF），交付时填写 finish.artifacts 即可自动登记或刷新，无需重复登记",
            "list_artifacts() — 列出当前会话已登记的文件及 canonical_path；重新交付原件时可直接将路径传给 finish。",
            "read_artifact(artifact_id: string)",
        ],
    },
    BuiltinToolSpec {
        name: "local_file",
        quick: "默认 read(path,start_line?,end_line?) 建基线，write(path,content)、edit(path,target_content,replacement_content)、multi_edit(path,edits)",
        summary: "本地文件读写与精准局部替换（受双白名单保护与SHA256乐观并发锁防覆盖保护）：单处替换用 edit，同文件多处可用 multi_edit。注：tmp/ 相对路径自动路由到会话专属临时草稿目录",
        actions: &[
            "read(path: string, start_line?: number, end_line?: number) — 读取文件并建立并发哈希基线。长回执标注实际展示行号，按需续读或按 search 的 file:line 定位。省略 action 默认 read",
            "write(path: string, content: string, force?: boolean) — 全量写入文件。受当前执行模式、路径白名单与写入门禁约束（详见执行模式契约与当前开关），需要前置审查或人工审批时由宿主门禁判定",
            "edit(path: string, target_content: string, replacement_content: string, force?: boolean) — 精准局部替换。受当前执行模式、并发基线、路径白名单与写入门禁约束（详见执行模式契约与当前开关），需要前置审查或人工审批时由宿主门禁判定",
            "multi_edit(path: string, edits: [{target_content: string, replacement_content: string}], force?: boolean) — 同一文件按同一份原文匹配，每项唯一且互不重叠，空替换表示删除。全部通过后一次写入，失败整批不改。沿用 edit 权限与基线，返回原文行号",
            "list(path?: string, depth?: number)",
        ],
    },
    BuiltinToolSpec {
        name: "local_preview",
        quick: "本机静态预览 start(root,entry?,mounts?) / list / stop(preview_id)，自动回收",
        summary: "在当前任务内提供本机静态文件预览，随机端口，仅返回的 URL 可用。选择只包含预览所需文件的可读目录，不含隐藏文件或目录索引。多个预览可并存。",
        actions: &[
            r#"{"tool":"local_preview","params":{"action":"start","root":"tmp/site","entry":"index.html","mounts":{"assets":"dist/assets"}}}。entry 默认 index.html，mounts 可省略。页面引用 assets/app.js 等相对路径，绝对路径或模板占位可在临时副本改成相对 URL。"#,
            "用返回的 url 打开页面，分别检查资源状态、交互和截图。仅提供静态文件，未运行后端模板或接口。仅本机浏览器可用。",
            r#"{"tool":"local_preview","params":{"action":"list"}} 查看当前任务；{"tool":"local_preview","params":{"action":"stop","preview_id":"返回的 ID"}} 单独释放。任务退出自动关闭。"#,
        ],
    },
    BuiltinToolSpec {
        name: "local_shell",
        quick: "执行 command、cwd?，按本机 Shell 语法，交付目录用 SESSION_TMP_DIR，超时转后台后等原任务",
        summary: "本地工作区终端命令执行工具：执行构建、测试、代码检查与环境探针（受工作区物理边界与超时保护，工具链PATH自动补齐）。检索优先用 search，从项目范围和已知文件开始，必要时再扩大范围。读取编辑基线用 local_file.read",
        actions: &[
            "调用格式优先 {\"tool\":\"local_shell\",\"params\":{\"command\":\"cargo check\",\"cwd\":\".\"}}。兼容旧 command 参数对象及非空命令字符串简写；简写只整理参数形状，仍走同一权限/目录/审查检查，不自动添加 cwd；附加选项放 params，两个来源冲突时不执行并报具体字段。外层 args 对象或字符串是参数容器，数组是进程参数。旧 command 对象优先于 params，命令字符串可搭配 params 中的选项。",
            "exec(command: string, args?: string[], cwd?: string, timeout_secs?: number [默认 60s，同步等待窗口上限 300s——到点不杀，自动转后台 job 交你裁决], env?: object, background?: boolean) — 在项目工作区执行 shell 命令行（支持参数数组与自定义环境变量；使用本机命令环境中注明的解释器，args 按字面传递；SESSION_TMP_DIR 与 TMPDIR 指向会话产物目录）。预估超过 5 分钟的任务（视频渲染/大构建/批处理）传 background:true 或 timeout_secs>300 直接后台执行——立即返回 job_id，输出实时写日志文件，wait_jobs 挂起回收 / job_cancel 中止；同步命令跑满 300s 未结束也会自动转为后台任务（不杀进程），由你决定续等还是中止",
            "副作用补报：命令执行后可用 get_step_output 回查原回执，也可自行执行只读核对。随后随下一步在 JSON 顶层附 side_effect_report:{output_id, description, verification_output_id?}。output_id 指原 Shell 回执；verification_output_id 指可选的核对回执。宿主已观察到的写入自动记录，只读或证据不足可省略补报。",
            "执行前可用 cwd、版本探针确认目标目录和命令（如在目标机核对 docker compose version 或 docker-compose version），本机环境不代表远端。独立检索可并行，例如 grep -c 旧文案 report.md 返回 0 行、退出 1 可表示未命中。工具正常返回仍保留进程退出码。制作产物与可选检索建议分开调用，组合命令非零先核对已有产物，避免重复执行。Python 执行测试可用 subprocess.run(..., check=True) 或汇总失败后非零退出，打印 returncode 不会传递退出码。包装脚本需保留关键检查退出码，例如 POSIX sh 下可用 sh check.sh >check.log 2>&1; rc=$?; tail -n 40 check.log; exit \"$rc\"。管道、分号、|| true、后台启动或最后的 echo/tail 可能掩盖内部失败；构建与重启建议拆成独立调用，先确认构建结果再重启。set -e 对 &&/|| 条件列表并非全覆盖。元数据 success 仅指进程退出码为 0，tool_success 表示工具是否正常返回，verification_status=not_assessed 不表示编译或业务通过；远端脚本也应传回退出码",
            "⚠️【产物落点】shell 内写交付产物请用会话目录变量 SESSION_TMP_DIR（见本机命令环境）——裸相对路径 tmp/x 会落在当前执行目录下的 tmp/，既不是会话产物区也不随会话清理（系统会检测并提醒）；tmp/ 前缀路由只在 local_file/register_file 等工具参数中有效",
            "⚠️【基线提示】读取文件建议用 local_file(action: \"read\")——shell 读文件不建立乐观并发哈希基线，长命令回显可节选，优先展示 stdout/stderr，完整回执按 output_id 回查。Shell 改过文件后，先 local_file.read 重读目标区块，再按最新内容 edit/write",
        ],
    },
    BuiltinToolSpec {
        name: "view_image",
        quick: "看本地图 path 或回看 MCP 原回执 output_id，可选 image_index 或 image_indices（从 0 起），仅下一轮可见，保存成功不代表已看图",
        summary: "把本地或台账图片拉进你的下一次调用（视觉信道）：截图/渲染帧/图表/原型图生成后想看内容时用；是否查看、看哪张由你判断，非强制。图片仅当轮可见、不落历史——看到的关键信息写进步骤文本，需再看就重新调用。支持 png/jpg/jpeg/webp/gif/bmp，≤8MB；视频不能直看——自行 ffmpeg 抽帧（contact sheet 最省）后看图",
        actions: &[
            r#"回看 MCP 回执中的全部有效内嵌图用 {"tool":"view_image","params":{"output_id":"原回执编号"}}。单张加 "image_index":0，多张加 "image_indices":[0,2]，按回执保存顺序从 0 编号，按选择顺序返回。历史画面不代表当前状态。不同回执可并行回看，不会重跑原操作。"#,
            "view_image(path: string) — 图片仅注入下一次 LLM 调用；本地白名单（工作区 ∪ 会话 tmp）内路径。MCP 成功返回的内嵌位图自动进入下一轮，无需重复 view_image。阶段审查和终审可收到最近一批工具图片。页面改动后优先查看更新后的画面，结合实际点击核对控件可见性。看图时按规格优先请求内嵌位图，可省略仅用于另存的可选参数，只有路径或链接时不会自动读取。保存成功不代表已看图"],
    },
];

/// 常驻索引与按需手册使用相同的工具身份，运行时加载状态不参与前缀组装。
pub fn build_local_tools_menu() -> String {
    let mut menu = String::from("\n## 内置本地工具 (Built-in Tools)\n按工具名直接调用，动作名放 params.action。括号内为参数，? 表示可选。精确用法可用 capability_search 查询工具名，或在上一步顶层附 next_tool_hint。\n");
    for spec in BUILTIN_TOOL_SPECS {
        menu.push_str(&format!("- {}: {}\n", spec.name, spec.quick));
    }
    // 只追加固定示例。当前任务的 ID、工具加载状态和审查进度留在历史中。
    menu.push_str(include_str!("../../prompts/guides/quick_examples.md"));
    menu
}

pub(crate) fn builtin_contract(name: &str) -> Option<String> {
    let spec = BUILTIN_TOOL_SPECS.iter().find(|s| s.name == name)?;
    let mut text = format!("- {}: {}\n", spec.name, spec.summary);
    for action in spec.actions {
        text.push_str(&format!("  - {}\n", action));
    }
    Some(text)
}

/// 详细示例只走历史事件，避免挤占 capability_search 的单条回执窗口。
pub(crate) fn builtin_manual(name: &str) -> Option<String> {
    let mut text = builtin_contract(name)?;
    let guide = match name {
        "submit_plan" => include_str!("../../prompts/guides/plan.md"),
        "request_stage_review" => include_str!("../../prompts/guides/stage.md"),
        "finish" | "finish_patch" => include_str!("../../prompts/guides/delivery.md"),
        "child_task" => include_str!("../../prompts/guides/delegation.md"),
        _ => "",
    };
    text.push_str(guide);
    Some(text)
}

#[cfg(test)]
fn detailed_tools_menu() -> String {
    BUILTIN_TOOL_SPECS.iter().map(|s| builtin_contract(s.name).unwrap()).collect()
}

#[cfg(test)]
mod tests {
    use super::{detailed_tools_menu, BUILTIN_TOOL_SPECS};

    #[test]
    fn progress_examples_attach_to_the_action_and_survive_parsing() {
        use crate::agent::{types::AgentInstruction, utils::normalize_raw_instruction_value};
        let core = include_str!("../../prompts/core_logic.md");
        for (section, kind) in [("### 形态 A：", "start"), ("### 形态 B：", "breakthrough")] {
            let (_, section) = core.split_once(section).unwrap();
            let (_, block) = section.split_once("```json\n").unwrap();
            let mut raw = serde_json::from_str(block.split_once("```").unwrap().0).unwrap();
            normalize_raw_instruction_value(&mut raw);
            let inst: AgentInstruction = serde_json::from_value(raw).unwrap();
            assert_eq!(inst.finding_kind.as_deref(), Some(kind));
            assert!(inst.finding.as_deref().is_some_and(|text| !text.trim().is_empty()));
            assert!(inst.thought.is_empty());
            if kind == "start" {
                assert_eq!(inst.tool.as_deref(), Some("task_store"));
            } else {
                assert!(inst.parallel.is_some_and(|branches| !branches.is_empty()));
            }
        }
    }

    #[test]
    fn stable_menu_covers_every_builtin_without_loading_full_manuals() {
        use crate::agent::context::budget::conservative_token_estimate as estimate;
        let core = include_str!("../../prompts/core_logic.md");
        let menu = super::build_local_tools_menu();
        for spec in BUILTIN_TOOL_SPECS {
            assert!(!spec.quick.is_empty());
            assert_eq!(menu.matches(&format!("- {}: ", spec.name)).count(), 1);
            let contract = super::builtin_contract(spec.name).unwrap();
            assert!(contract.contains(spec.summary));
            for action in spec.actions {
                assert!(contract.contains(action));
            }
        }
        for term in ["next_tool_hint", "capability_search", "request_plan_review(question?",
                     "ask_human(kind: final_review_takeover)", "事实纠正", "multi_edit", "SESSION_TMP_DIR"] {
            assert!(menu.contains(term), "{term}");
        }
        assert!(menu.contains("history(query?,source?,ref?"));
        assert!(menu.contains("sessions(query?,session_id?,message_id?"));
        assert!(super::builtin_contract("task_store").unwrap().contains("next_before_id"));
        assert!(super::builtin_contract("task_store").unwrap().contains("action\":\"history"));
        assert!(super::builtin_contract("task_store").unwrap().contains("require_memory"));
        assert!(super::builtin_contract("search").unwrap().contains("since_step"));
        assert!(!menu.contains("require_memory") && !menu.contains("since_step"));
        assert!(!menu.contains("add_platform(name: string"));
        assert!(!core.contains("完整子目标交接示例"));
        assert!(core.contains("当次原题") && menu.contains("含 ask_human 问答"));
        assert!(super::builtin_contract("get_step_output").unwrap().contains("旧版问答"));
        let parallel = core.split("### 形态 B：").nth(1).unwrap().split("```json").next().unwrap();
        assert!(parallel.contains("无需为并发拆批"));
        assert!(!parallel.chars().any(|c| c.is_ascii_digit()));
        assert!(core.contains("按输入顺序统一返回") && core.contains("自动排队"));
        assert!(core.contains(r#"{"tool":"artifact_manager","params":{"action":"register_file""#));
        assert!(menu.contains("list_artifacts"));
        let fixed = estimate(&format!("{core}{menu}"));
        eprintln!("core={} menu={} fixed={fixed}", estimate(core), estimate(&menu));
        // 典型会话另有约 3.5K 目录和工作区信息。仅检查源码体积，不截断运行时内容。
        assert!(fixed <= 12_000, "fixed prompt grew to {fixed}");
    }

    #[test]
    fn child_task_manual_examples_reach_real_parameter_and_profile_parsers() {
        use crate::agent::{execution::runtime::ExecutionConfig, types::AgentInstruction};
        let core = super::builtin_manual("child_task").unwrap();
        let examples = core.split("```json").skip(1)
            .filter_map(|block| serde_json::from_str::<serde_json::Value>(block.split("```").next()?.trim()).ok())
            .filter(|value| value["tool"] == "child_task")
            .collect::<Vec<_>>();
        let mut profiles = Vec::new();
        let mut replies = 0;
        for value in examples {
            let inst: AgentInstruction = serde_json::from_value(value).unwrap();
            let params = inst.get_params();
            assert!(crate::agent::tools::input_validation::native_rejection(
                "child_task", &inst.get_action(), &params,
            ).is_none());
            if inst.get_action() == "send" {
                assert_eq!(params["data"]["in_reply_to"], "原消息ID");
                replies += 1;
                continue;
            }
            let profile = params["profile"].as_str().unwrap();
            let config = ExecutionConfig::parse(&params, profile).unwrap();
            if profile == "worker" {
                crate::agent::child_worker::parse_worker_request(&params).unwrap();
                assert!(config.permits("send_message"));
                assert!(!config.permits("run_command"));
                assert!(config.workflow.plan_mode.is_none());
            } else {
                assert_eq!(config.workflow.completion.as_deref(), Some("handoff"));
            }
            profiles.push(profile.to_string());
        }
        assert_eq!(profiles, ["worker", "task"]);
        assert_eq!(replies, 1);
    }

    #[test]
    fn builtin_contract_exposes_required_fields_and_confirmation() {
        let menu = detailed_tools_menu();
        for action in ["add_stdio", "install_ref", "runtime_status", "ensure_runtime", "search_registry", "diagnose", "list_tools", "refresh"] {
            assert!(menu.contains(&format!("{action}(")));
        }
        assert!(!menu.contains("batch_import(input_text"));
        assert!(menu.contains("add(name: string, content: string"));
        assert!(menu.contains("delete(id|name: string, confirm: true)"));
        assert!(menu.contains("upsert_records(resource_id: string, records: array) — 每批 1 至 1000 条。按 record_key、id、key 的顺序取键，同键替换整条记录"));
        assert!(menu.contains("get_step_output(output_id: string"));
        assert!(menu.contains("默认 3000，最多 6000 字符"));
        assert!(menu.contains("用返回的 next_offset 作为下一页 offset"));
        assert!(menu.contains("read_resource(resource_id: string)"));
        assert!(menu.contains("add_platform(name: string, base_url: string"));
        assert!(menu.contains("update_platform(platform_id|platform_name: string"));
        assert!(menu.lines().any(|line| line.contains("add_model(platform_id|platform_name: string, model_name: string") && line.contains("仅已有平台")));
        assert!(menu.contains("preview_request(") && menu.contains("capabilities_patch"));
        assert!(menu.contains("tier_options") && menu.contains("key_usage(platform_id: string)"));
    }

    #[test]
    fn direct_finish_example_is_an_executable_instruction_with_versioned_body() {
        use crate::agent::{checkpoint::AgentCheckpoint, context::SandwichContext,
            finalization::{acceptance_fingerprint, delivery_body}, types::AgentInstruction};
        let spec = BUILTIN_TOOL_SPECS.iter().find(|s| s.name == "finish").unwrap();
        assert!(detailed_tools_menu().contains("ask_human(kind: final_review_takeover)"));
        assert!(detailed_tools_menu().contains("request_plan_review(question?"));
        assert!(detailed_tools_menu().contains("事实纠正"));
        assert!(detailed_tools_menu().contains("finish_patch"));
        let patch = BUILTIN_TOOL_SPECS.iter().find(|s| s.name == "finish_patch").unwrap();
        let example: AgentInstruction = serde_json::from_str(patch.actions[0]).unwrap();
        assert_eq!(example.get_tool(), "finish_patch");
        assert_eq!(example.get_params()["edits"][0]["field"], "details");
        assert!(spec.summary.contains("不列内部回执号或工具流水"));
        assert!(include_str!("../../prompts/core_logic.md").contains("证据留在宿主回执和审查记录"));
        let start = spec.summary.find('{').expect("交付示例缺失");
        let value = serde_json::Deserializer::from_str(&spec.summary[start..])
            .into_iter::<serde_json::Value>().next().unwrap().unwrap();
        let inst: AgentInstruction = serde_json::from_value(value).unwrap();
        assert!(crate::agent::dispatcher::is_finish_instruction(&inst));
        assert!(inst.prepare_finish.is_none());
        let mut payload = inst.command.unwrap();
        let body = delivery_body(&payload).unwrap();
        assert!(body.contains(payload["summary"].as_str().unwrap()));
        assert!(body.contains(payload["details"].as_str().unwrap()));
        let c = SandwichContext::new("system".into(), "查询服务状态".into());
        let cp = AgentCheckpoint::new("example-run".into(), &c);
        let fingerprint = acceptance_fingerprint(&c, &cp, &payload);
        payload["details"] = serde_json::json!("服务状态尚未核实");
        assert_ne!(fingerprint, acceptance_fingerprint(&c, &cp, &payload));
    }

    #[test]
    fn existing_artifact_example_delivers_a_path_through_finish() {
        let menu = detailed_tools_menu();
        let line = menu.lines()
            .find(|line| line.contains("取 artifact_manager.list_artifacts 返回的 canonical_path"))
            .expect("已有文件交付示例缺失");
        let json_start = line.find('{').expect("缺少 JSON 示例");
        let instruction = serde_json::Deserializer::from_str(&line[json_start..])
            .into_iter::<crate::agent::types::AgentInstruction>()
            .next().unwrap().unwrap();
        assert!(crate::agent::dispatcher::is_finish_instruction(&instruction));
        assert_eq!(instruction.get_params()["artifacts"], serde_json::json!(["/path/to/report.md"]));
    }

    #[test]
    fn every_builtin_contract_has_a_summary_and_action() {
        assert!(BUILTIN_TOOL_SPECS.iter().all(|tool| {
            !tool.name.is_empty() && !tool.summary.is_empty() && !tool.actions.is_empty()
        }));
    }

    #[test]
    fn register_file_description_names_tmp_as_valid_drop() {
        // path_guard 认 tmp/ 路由，工具文案必须同步说清——上次漏写导致模型
        // 照"工作区"字面意思把会话产物拷进项目目录。
        let menu = detailed_tools_menu();
        let line = menu
            .lines()
            .find(|l| l.contains("register_file(path: string)"))
            .expect("register_file action 缺失");
        assert!(
            line.contains("tmp/"),
            "register_file 描述未提 tmp/：与 path_guard 路由/finish 对账脱节"
        );
    }

    #[test]
    fn search_and_read_actions_describe_results_and_baseline_without_counters() {
        let menu = detailed_tools_menu();
        assert!(menu.contains("单文件命中带 ±3 行"));
        assert!(menu.contains("读取文件并建立并发哈希基线"));
        assert!(menu.contains("省略 action 默认 read"));
        assert!(!menu.contains("非缓存检索") && !menu.contains("检索建议计数"));
    }

    #[test]
    fn local_shell_description_names_session_tmp_env() {
        // shell 里裸相对 tmp/ 会落到执行目录而非会话产物区（实测把订单 xlsx
        // 写进了 src-tauri/tmp 差点提交进库）——SESSION_TMP_DIR 环境变量早已注入
        // 但工具文案从未提及，模型无从知晓。此断言防文案与机制再次脱节。
        let menu = detailed_tools_menu();
        let line = menu
            .lines()
            .find(|l| l.contains("产物落点"))
            .expect("local_shell 描述未说明 SESSION_TMP_DIR 产物落点约定");
        assert!(line.contains("SESSION_TMP_DIR"), "落点说明应给出会话目录变量");
        assert!(line.contains("tmp/"), "落点说明应同时讲清 tmp/ 前缀的适用层");
    }
}

#[cfg(test)]
mod shell_params_prompt_tests {
    #[test]
    fn shell_params_menu_explains_the_canonical_container_and_compatibility() {
        let menu=super::detailed_tools_menu();
        assert!(menu.contains(r#"{"tool":"local_shell","params":{"command":"cargo check","cwd":"."}}"#));
        assert!(menu.contains("非空命令字符串简写") && menu.contains("不自动添加 cwd"));
        assert!(menu.contains("verification_status=not_assessed"));
        assert!(menu.contains("grep -c") && menu.contains("本机环境不代表远端"));
        assert!(menu.contains("check=True") && menu.contains("同步超时转后台"));
        assert!(menu.contains("Shell 改过文件后") && menu.contains("保存成功不代表已看图"));
        assert!(menu.contains("构建与重启建议拆成独立调用"));
        let core=include_str!("../../prompts/core_logic.md");
        assert!(core.contains(r#"{"tool":"local_shell","params":{"command":"cargo check","cwd":"."}}"#));
    }

    #[test]
    fn local_file_menu_defers_write_gate_to_execution_mode_contract() {
        let menu = super::detailed_tools_menu();
        assert!(menu.contains("详见执行模式契约与当前开关"));
        for prompt in [menu.as_str(), include_str!("../../prompts/core_logic.md")] {
            for term in ["multi_edit", "edits", "target_content", "replacement_content", "MCP", "内嵌位图", "output_id", "定位线索", "自动等待并复核原稿", "仅用于另存"] {
                assert!(prompt.contains(term), "missing {term}");
            }
        }
        assert!(!menu.contains("无条件拦截丢弃"));
        assert!(!menu.contains("必须已完成 child_reviewer"));
    }
}
