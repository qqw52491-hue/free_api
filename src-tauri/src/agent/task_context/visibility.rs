use crate::agent::execution::runtime::ExecutionConfig;
/// Uses the same alias/action rules as runtime authorization, not a second allowlist.
pub(crate) fn tool(config: &ExecutionConfig, name: &str) -> bool {
    let normalized = name.to_ascii_lowercase();
    let name = normalized.as_str();
    config.permits(name)
        // Action aliases such as send_message map to child_task.send at runtime.
        // Only check business actions here: wait is an always-available control
        // and would expose the index even when no business tools were granted.
        || (name == "child_task"
            && ["send", "ask"]
                .iter()
                .any(|action| config.permits(&format!("{name}.{action}"))))
        || ["read", "list", "write", "edit", "multi_edit", "execute"]
            .iter()
            .any(|action| config.permits(&format!("{name}.{action}")))
        || config
            .allowed_tools
            .as_ref()
            .is_some_and(|tools| tools.iter().any(|t| t.starts_with(&format!("{name}."))))
}
pub(crate) fn restricted_menu(config: &ExecutionConfig) -> String {
    if config.allowed_tools.is_none() {
        return "\n【审查权限】使用本次审查材料列明的取证工具及 finish；不提供普通实施或委派工具。"
            .into();
    }
    format!("\n【启动时业务权限快照（每次执行仍由宿主核验）】{}\n仅使用上述精确工具/动作；结果提交和宿主允许的控制动作仍可用。工具发现不扩大权限。",config.allowed_tools.as_ref().map(|t|t.join("、")).unwrap_or_default())
}

/// Metadata for the review adapter's supported tools; runtime still authorizes
/// each call. Self model metadata is available alongside result submission.
fn reviewer_tools(config: &ExecutionConfig, budget: u32, verify: bool) -> Vec<&'static str> {
    let mut names = vec!["finish", "current_model", "context_usage"];
    if budget > 0 {
        names.extend([
            "read_file",
            "view_image",
            "list_dir",
            "grep_search",
            "git_diff",
            "git_log",
            "run_command",
            "python",
            "get_step_output",
            "read_step_output",
            "search_step_output",
            "list_execution_steps",
            "list_child_runs",
            "list_task_tree",
            "read_child_result",
            "evidence_find",
            "evidence_inspect",
            "evidence_compare",
        ]);
        if verify {
            names.push("verify");
        }
    }
    names
        .into_iter()
        .filter(|name| config.permits(name))
        .collect()
}

pub(crate) fn reviewer_index(config: &ExecutionConfig, budget: u32, verify: bool) -> String {
    reviewer_tools(config, budget, verify).join(", ")
}
pub(crate) fn reviewer_menu(config: &ExecutionConfig, budget: u32, verify: bool) -> String {
    let names = reviewer_tools(config, budget, verify);
    let mut menu = format!("\n【当前 Reviewer 内置工具（配置上限与只读适配器的交集）】{}\n内置工具不提供实施或委派能力；MCP 以另列的父任务授权为准，调用仍由宿主检查权限和预算。", names.join(", "));
    if names.contains(&"view_image") {
        menu.push_str(r#"
可按需用 {"tool":"view_image","params":{"output_id":"原回执编号","image_indices":[0,2]}} 回看 MCP 内嵌图。按保存顺序从 0 编号，单张用 image_index，省略编号看全部。默认查父任务，后代回执带 run_id。历史图片仅下一轮可见，不能证明当前画面。"#);
    }
    if names.contains(&"list_task_tree") {
        menu.push_str("\n需要了解其他分支时，用 {\"tool\":\"list_task_tree\",\"params\":{\"offset\":0,\"limit\":30}} 读取同树成员简报。has_more 为 true 时把 next_offset 传为 offset。详细证据仍按本次审查范围授权。");
    }
    if names.contains(&"list_child_runs") {
        menu.push_str("\n本审查范围内的成员目录用 list_child_runs(limit?, after_id?)；有下一页时用 next_after_id 续查。");
    }
    if names.contains(&"list_execution_steps") {
        menu.push_str("\n用 list_execution_steps(run_id?, after_seq?, limit?) 查步骤。省略 run_id 查询直接父任务当前执行；同一执行用 next_after_seq 翻页，同任务前次执行用 previous_parent_request 作为参数。");
    }
    if names.contains(&"read_child_result") {
        menu.push_str("\n用 read_child_result(child_run_id, offset?, limit?) 查看有权访问的子执行交付；有下一页时用 next_offset 续查。");
    }
    if names.iter().any(|name| !matches!(*name, "finish" | "verify" | "current_model" | "context_usage")) {
        menu.push_str("\n可自行将互不依赖的取证调用放进同一个 {\"parallel\":[{\"tool\":\"工具名\",\"params\":{...}},...]}。按取证需要决定分支数量，无需为并发拆批。宿主自动排队调度，按输入顺序统一返回。每个分支单独校验和计入取证预算。verify 和 finish 单独调用。");
    }
    menu
}
