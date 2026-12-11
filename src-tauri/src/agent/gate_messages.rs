//! 前置写入门禁的拦截文案集中地。
//!
//! 拦截文案是模型行为协议的一部分：它们直接决定被拦截后的 LLM 下一轮动作，
//! 因此统一放在这里做版本化管理，避免大段中文协议字符串散落在门禁判定逻辑中。
//! 修改任何一条文案后，请同步检查 `loop_runner::check_pre_write_gatekeeper` 的
//! route 判定与相关测试是否仍然成立。

/// 方案审批模式：直接写代码 / 派发写入子 Agent / 执行变更工具被拦截
pub fn plan_approval_need_human_approval() -> String {
    "【⚠️ 门禁保护触发：写入已被拦截，目标文件未做任何修改！】\n\
     【原因】当前处于【方案审批模式】，尚未获得人工方案审批放行，禁止直接写文件、派发写入子 Agent 或执行变更工具。\n\
     【必须执行的操作】：\n\
     请先用 submit_plan 提交正式方案；宿主按配置完成方案审查后自动调用 ask_human 呈报用户；\n\
     待用户在交互界面审阅并批准方案后，门禁将自动放行修改。严禁未获批准直接假装完成或草率结项！".to_string()
}

/// 方案审批模式：通过 resume_child 恢复写入型子 Agent 被拦截
pub fn plan_approval_resume_child_blocked() -> String {
    "【⚠️ 门禁保护触发：恢复子任务已被拦截，目标文件未做任何修改！】\n\
     【原因】当前处于【方案审批模式】，尝试通过 resume_child 恢复写入型子 Agent 修改代码同样需要人工方案审批放行。\n\
     【必须执行的操作】：\n\
     请先用 submit_plan 提交正式方案；宿主按配置完成方案审查后自动调用 ask_human 呈报用户；\n\
     待用户在交互界面审阅并批准方案后，门禁将自动放行修改。严禁未获批准直接假装完成或草率结项！".to_string()
}

/// 交叉审查模式：尚未派发 child_reviewer
pub fn cross_review_need_reviewer_dispatch() -> String {
    "【⚠️ 门禁保护触发：已阻止未审查写入，目标文件未受任何修改！】\n\
     【原因】当前处于【方案审查模式】。在首次动笔修改代码前，必须先完成方案对齐推演。\n\
     【必须执行的固定流程】：\n\
     1. 推荐方式：单独输出 {\"submit_plan\": {\"plan_summary\": \"...\", \"target_files\": [...], \"evidence_refs\": [...], \"root_cause\": \"...\", \"assumptions\": [...], \"open_questions\": [...], \"intended_verification\": \"...\"}} 提交结构化方案——宿主将原子完成方案登记与方案审查派发（tech_lead 缺失时自动使用基础 reviewer 加载相同方案协议；target_files 为拟改动文件清单；纯分析/只读审查类任务可传空数组 []，交付物即结论文本；evidence_refs 建议写成 文件:起-止行（如 lib/a.js:30-80），宿主会按行号把原文取出附给审查员，审查员无需重读；非代码任务写脚本/文档/产物的路径）；\n\
        （仅当 tech_lead 卡存在且可用时的兼容方式：调用 child_reviewer 并指定 role: \"tech_lead\"，传入 custom_inputs: {plan_summary, target_files, discussion_round} 做 1v1 方案对齐；⚠️ 仍需证据三选一：evidence_refs/evidence_excerpt/resource_ids 至少一项，通常是刚读过的 target_files 本身）；\n\
     2. 随后调用 wait_jobs 等待审查裁决；\n\
     3. 严格按其返回的结构化结论（decision）行动：\n\
        - 若 approved：方案已放行，可直接执行代码写入。注意 Tech Lead 是定稿负责人——若结论携带 revised_* 修订字段，以修订后的方案为准执行，勿沿用你提交的原文；\n\
        - 若 rebuttal：根据意见调整方案并继续 1v1 讨论；\n\
        - 若 escalate：按照其指定的 escalate_roles 专家列表，并发派发多专家联合会审（通过 dispatches 数组），会审通过后方可动笔！\n\
     严禁跳过审查直接写代码或结项！".to_string()
}

/// 交叉审查模式：已派发但结论尚未回收（“问过 ≠ 听过”）
pub fn cross_review_need_wait_reviewer_jobs() -> String {
    "【⚠️ 门禁保护触发：已阻止未审查写入，目标文件未受任何修改！】\n\
     【原因】审查子 Agent 仍在异步推演中，尚未等待并接收其审查结论（“问过 ≠ 听过”）。\n\
     【必须执行的操作】：\n\
     请立即调用 wait_jobs 工具挂起等待审查专家完成对抗推演；\n\
     审查结论注入上下文后，门禁将根据交叉审查结果放行写入。严禁未回收结论强行结项！".to_string()
}

/// 交叉审查模式：派发从未真正启动（无运行中任务、无可回收结论）
pub fn cross_review_reviewer_result_missing() -> String {
    "【⚠️ 门禁保护触发：已阻止未审查写入，目标文件未受任何修改！】\n\
     【原因】未收到任何有效的审查结论（后台既无运行中审查任务，亦无可回收结论；通常因角色卡未授权、role 名称不存在或参数非法导致派发失败）。\n\
     【必须执行的操作】：\n\
     请重新调用 child_reviewer 派发有效审查（核对 role 名称），或调用 wait_jobs 收取可能已完成的结论；\n\
     收到审查结论后方可写入。严禁直接假装成功！".to_string()
}

/// 交叉审查模式：并发审查任务全部异常终止未能产出有效结论
pub fn cross_review_batch_all_failed(failure_details: &str, budget_exhausted: bool) -> String {
    let escape_guide = if budget_exhausted {
        "【审查预算已耗尽】方案审查已达最大重试轮次，无法再次派发审查子 Agent。\n\
         【解套路径（人工仲裁放行）】请调用 ask_human 工具（设置 kind: 'plan_approval'），向用户说明子审查任务异常详情及拟实施方案，申请人工审批放行：\n\
         ```json\n\
         {\n  \"tool\": \"ask_human\",\n  \"command\": {\n    \"kind\": \"plan_approval\",\n    \"message\": \"审查异常呈报与方案审批申请：...（向用户说明审查任务异常原因及方案安全性，申请人工审批）\"\n  }\n}\n\
         ```\n\
         用户批准后门禁将立即解除并允许写入！"
    } else {
        "【解套路径 1（重新派发）】请检查子任务失败原因（如模型响应超时、入参格式异常等），重新调用 child_reviewer 派发审查。\n\
         【解套路径 2（人工仲裁）】若多次审查均因基础设施异常失败，可调用 ask_human（kind: 'plan_approval'）申请用户人工核准放行。"
    };

    format!(
        "【⚠️ 门禁保护触发：已阻止未审查写入，目标文件未受任何修改！】\n\
         【原因】本批次并发审查专家均未产出有效审查结论（子任务异常终止）：\n\
         {}\n\
         【必须采取的行动】：\n\
         {}",
        failure_details, escape_guide
    )
}

/// 审查员明确要求修订，评分不参与此判定。
pub fn cross_review_revisions_required(budget_exhausted: bool) -> String {
    let next = if budget_exhausted {
        "审查预算已耗尽；可调用 ask_human(kind: 'plan_approval')，将方案与审查分歧交给用户裁决。"
    } else {
        "请根据已收到的具体审查意见修订方案，再提交 submit_plan；如有分歧，可附证据复审或向用户申请裁决。"
    };
    format!("【方案操作尚未执行】审查员的生效裁决为 rebuttal（要求修订），尚未批准当前方案。\n{}", next)
}

/// 全自动模式：首轮未完成只读排查与方案阐述即尝试写入
pub fn auto_mode_need_plan() -> String {
    "【⚠️ 门禁保护触发：写入已被拦截，目标文件未受任何修改！】\n\
     【原因】首轮未完成只读排查与方案阐述前尝试直接调用了写代码工具。\n\
     【必须执行的操作】：\n\
     1. 优先通过只读工具（如 read_file/grep_search）排查代码并排除错误假设，锁定唯一根因；\n\
     2. 输出清晰的技术方案与反证推演说明；\n\
     3. 方案成形后调用 submit_plan 报方案拿判定（无需审查即直写 / 需审查则自动派发 Tech Lead），或确认改动仅限低危文件后直接写入。\n\
     方案确认后再执行修改。严禁盲目写入或未写代码假装完成！".to_string()
}

/// 交叉审查模式：并发审查任务尚未齐套（齐套屏障拦截）
pub fn cross_review_batch_incomplete(delivered: usize, expected: usize) -> String {
    format!(
        "【⚠️ 门禁保护触发：已阻止未齐套写入，目标文件未受任何修改！】\n\
         【原因】当前处于【多审查员并发审查模式】。本批次派发了 {} 个审查任务，当前仅回传 {} 个，尚有审查专家在后台推演中（齐套屏障保护）。\n\
         【必须执行的操作】：\n\
         请调用 wait_jobs 工具挂起等待剩余 {} 个审查结论回传；\n\
         所有并发审查员全部交付并完成现场合流判定后，方可评估放行。严禁在审查未齐套时抢跑写入！",
        expected, delivered, expected.saturating_sub(delivered)
    )
}

/// 交叉审查模式：评分达标但仍有未解决的 blocking 级异议（附带具体缺陷清单）
pub fn cross_review_blocking_findings_with_details(
    count: u32,
    details: &str,
    budget_exhausted: bool,
) -> String {
    let escape_guide = if budget_exhausted {
        "【审查预算已耗尽】方案审查已达最大重试上限。\n\
         【解套路径（人工仲裁放行）】请调用 ask_human 工具（设置 kind: 'plan_approval'），将尚未闭合的 blocking 异议及你的解释呈报用户，由用户进行人工裁决：\n\
         ```json\n\
         {\n  \"tool\": \"ask_human\",\n  \"command\": {\n    \"kind\": \"plan_approval\",\n    \"message\": \"异议仲裁申请：...（向用户说明未闭合的 blocking 异议及为何方案安全或必要）\"\n  }\n}\n\
         ```\n\
         用户批准后门禁将立即解除并放行写入。"
    } else {
        "【解套路径 1（续接原审查）】用 resume_child(child_run_id, message) 续接列表中各异议的原审查任务。message 逐条给出发现编号、处理说明和证据；同一 child_run_id 的异议合并追问。用 wait_jobs 收取续接回执；同一审查的有效 withdraw 才能核销相应异议。不要新派 child_reviewer 或 child_task 代替续接，新任务的撤回不生效。若方案实质改变，或无法定位/续接旧审查，完成修订后用 submit_plan 提交新方案并等待正式审查。\n\
         【解套路径 2（人工仲裁放行）】确有未解决且需用户裁决的分歧时才调用 ask_human（kind: 'plan_approval'）；已在原审查中撤回的异议不必请求人工放行：\n\
         ```json\n\
         {\n  \"tool\": \"ask_human\",\n  \"command\": {\n    \"kind\": \"plan_approval\",\n    \"message\": \"方案与异议分歧呈报：...（申请人工裁决放行）\"\n  }\n}\n\
         ```"
    };

    let details_section = if details.trim().is_empty() {
        String::new()
    } else {
        format!("\n【🚨 待修复 Blocking 致命缺陷清单】：\n{}\n", details.trim())
    };

    format!(
        "【❌ 执行失败：代码写入已被拦截并丢弃，目标文件未做任何修改！】\n\
         【原因】审查评分虽已达标，但最新一轮审查仍有 {} 条 blocking 级异议未解决（硬门禁规则：blocking 异议必须逐条回应并修复，或经再次审查确认已解决后方可放行）。\n\
         {}\
         【必须采取的行动（严禁假装已修改或草率 finish）】：\n\
         {}",
        count, details_section, escape_guide
    )
}

/// 交叉审查模式：评分达标但仍有未解决的 blocking 级异议（简版兼容）
pub fn cross_review_blocking_findings_open(count: u32, budget_exhausted: bool) -> String {
    cross_review_blocking_findings_with_details(count, "", budget_exhausted)
}

/// 审查结论已返回但无结构化方案在案时的拦截提示：
/// investigate 直连派发可以推进方案讨论，但批准必须锚定 submit_plan 落账的契约字段。
pub fn plan_approval_requires_submission() -> String {
    "【⚠️ 方案门禁拦截：审查已有结论，但没有结构化方案在案，不能放行】\n\
     【原因】方案批准必须锚定 submit_plan 落账的契约字段（target_files / evidence_refs / root_cause / intended_verification）；\
     直接派发 investigate 审查可以推进讨论，但审查结论不构成放行依据——没有结构化方案，修订通道、证据范围对账与目标文件 diff 对账全部失去锚点。\n\
     【必须执行的操作】：\n\
     请输出 {\"submit_plan\": {\"plan_summary\": \"...\", \"target_files\": [...], \"root_cause\": \"...\", \"evidence_refs\": [...], \"intended_verification\": \"...\", \"risk_level\": \"low|medium|high\"}} 把本轮已成熟的方案结构化落账；落账后系统自动派发 Tech Lead 复核，通过后写入立即放行。".to_string()
}

/// Auto 模式：任务已被判定需要方案、尚未 submit_plan，且此前没有审查。
/// 不能沿用“审查已有结论”的文案，否则会把不存在的审查说成事实。
pub fn plan_submission_required_before_write() -> String {
    "【⚠️ 方案门禁拦截：写入前需要先提交正式方案】\n\
     【原因】本任务已被判定需要方案，当前尚未用 submit_plan 保存方案。此前的读取和调查不受影响。\n\
     【必须执行的操作】：\n\
     请输出 {\"submit_plan\": {\"plan_summary\": \"...\", \"target_files\": [...], \"root_cause\": \"...\", \"evidence_refs\": [...], \"intended_verification\": \"...\", \"risk_level\": \"low|medium|high\"}}。\
     系统按配置判断是否需要审查；不需要审查时保存后即可写入。".to_string()
}

/// 普通委派子任务：决策前动态提示上级任务方案尚未通过，调查不受限。
pub fn delegated_ancestor_plan_status(reason: &str) -> String {
    let reason = reason.trim();
    let detail = if reason.is_empty() {
        String::new()
    } else {
        format!("（上级任务{reason}）")
    };
    format!(
        "【上级方案状态】上级任务的方案尚未通过{detail}。你可以继续读取、搜索和分析，并将调查结论、拟修改位置及验证方式反馈给上级。真实写入需等待上级方案通过；状态可能变化，写入时系统会重新检查。\n\n"
    )
}

/// 普通委派子任务：上级任务方案未通过时暂停写入，调查不受限。
pub fn delegated_write_paused(reason: &str) -> String {
    format!(
        "【上级任务方案未通过，本次写入暂停】上级任务{reason}。\n\
         方案通过前可以继续只读调查和分析；需要改动时，可把调查结论和拟修改内容（文件、改法、验证方式）交回上级任务。\
         上级方案通过后可直接重试写入，无需另行申请。"
    )
}

/// 方案审查轮次预算耗尽的统一提示（常规派发与反驳对质共用）
pub fn reviewer_retry_limit() -> String {
    "【❌ 操作受限：方案审查轮数已达上限（2 轮）】\n\
     禁止继续派发审查子 Agent。\n\
     【必须执行的操作】：\n\
     请综合已有审查建议，整理最终技术方案并调用 ask_human（kind: 'plan_approval'）呈报给用户进行人工审批。\n\
     用户在界面批准后，前置门禁将立即解除并放行代码写入。".to_string()
}

/// 阶段级审查：上一阶段的 blocking_regardless 异议未解决，拦截继续写入。
/// 解套路径 = resume_child 对质（审查者撤回后自动放行），或 ask_human 人工仲裁放行。
pub fn stage_review_blocking_open(count: u32, stage_run_id: &str, final_only_summary: &str) -> String {
    let mut text = format!(
        "【❌ 执行失败：写入已被拦截，目标文件未做任何修改！】\n\
         【原因】上一阶段存在 {} 条未解决的 blocking_regardless 异议。\n\
         【必须执行的操作】：\n\
         - 路径 1（对质复核）：已有新证据表明原发现不成立或修复已生效时，调用 resume_child（child_run_id: \"{}\"），逐条提交发现编号和证据；全部阻塞异议撤回后自动放行。修复计划不代表写入已完成；\n\
         - 路径 2（人工仲裁）：若认可发现但修复写入也被拦截，或与审查者存在分歧，调用 ask_human（kind: stage_review_arbitration）向用户说明相关发现、受阻改动、修复方案及验证方法，请求裁决。\n",
        count, stage_run_id
    );
    if !final_only_summary.is_empty() {
        text.push_str(&format!("\n【final_only 记账（不拦截，但最终交付前必须解决）】\n{}\n", final_only_summary));
    }
    text
}

/// 方案审查未通过且未发生任何写入时尝试 finish 逃避代码写入的拦截提示
pub fn finish_blocked_by_unapproved_plan(reason: &str) -> String {
    format!(
        "【⚠️ 交付门禁拦截：方案未通过，finish 未生效！】\n\
         【原因】当前任务方案审查尚未通过（{}），且工作区内尚未完成任何代码写入。\n\
         严禁在未获放行的情况下擅自将代码仅以文本形式贴出并直接结束任务！\n\
         【必须采取的行动】：\n\
         1. 若审查意见属实，请修正方案并重新审查；\n\
         2. 若审查员存在过度防御阻碍了开发，请立即调用 ask_human 工具（设置 kind: 'plan_approval'）呈报用户申请人工裁决放行；\n\
         获得用户批准放行后，请真实调用写入工具写入文件并验证通过，方可提交 finish！",
        reason
    )
}
