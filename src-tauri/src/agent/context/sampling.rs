use crate::agent::context::budget::{conservative_token_estimate, ContextBudget};
use crate::agent::context::types::{ChatMessage, SandwichContext};
use crate::agent::types::AgentInstruction;
use serde_json::json;

pub(super) mod locations;
mod native;
mod receipts;
pub(super) use receipts::PARALLEL_LABEL;

pub const SAMPLER_VERSION: u32 = 5;

fn sampling_note(output_id: &str, ingress_cap: usize) -> String {
    let lookup = if super::receipt_refs::clean_id(output_id).is_none() {
        "无可用回查句柄。"
    } else {
        "可凭上方 output_id 用 search_step_output 检索或 get_step_output 分页回查。"
    };
    format!("[仅展示采样，单条上限 {ingress_cap} tokens。{lookup}]")
}

fn serialize_ordered_json(fields: &[(&str, serde_json::Value)]) -> String {
    let mut out = String::from("{");
    for (idx, (key, value)) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string()));
        out.push(':');
        out.push_str(&serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()));
    }
    out.push('}');
    out
}

/// 把已执行的指令压成一条紧凑 JSON 写进 assistant 历史。
/// 完整记录沿用原调用结构，超长调用用明确的节选和回查引用。
/// 把 `tool` / `action` 放在最前面，与流式预览识别顺序保持一致。
fn history_action_json(instruction: &AgentInstruction, plan_title: Option<&str>, budget: usize, output_id: &str) -> String {
    use serde_json::Value;
    let mut fields: Vec<(&str, Value)> = Vec::new();
    let mut params_key: Option<(&str, Value)> = None;
    if let Some(request) = &instruction.prepare_finish {
        fields.push(("prepare_finish", json!(request)));
    } else if let Some(plan) = &instruction.submit_plan {
        fields.push(("submit_plan", json!(plan)));
    } else if let Some(par) = &instruction.parallel {
        params_key = Some(("parallel", serde_json::to_value(par).unwrap_or(Value::Null)));
    } else if let Some(tree) = &instruction.plan_tree {
        params_key = Some(("plan_tree", serde_json::to_value(tree).unwrap_or(Value::Null)));
    } else if !instruction.commands.is_empty() {
        params_key = Some(("commands", serde_json::to_value(&instruction.commands).unwrap_or(Value::Null)));
    } else {
        let tool = instruction.get_tool();
        let action = instruction.get_action();
        fields.push(("tool", json!(tool)));
        if !action.is_empty() && action != tool {
            fields.push(("action", json!(action)));
        }
        let params = instruction.get_params();
        let empty = params.is_null() || params.as_object().is_some_and(|m| m.is_empty());
        if !empty {
            params_key = Some(("params", params));
        }
    }
    if !instruction.description.is_empty() {
        fields.push(("description", json!(instruction.description)));
    }
    if let Some(t) = plan_title.filter(|t| !t.is_empty()) {
        fields.push(("plan_title", json!(t)));
    }
    // 保留已经向用户说过的进展，不挤掉本来能完整保留的参数，也不写入思考。
    if let Some(finding) = instruction.finding.as_deref().filter(|text| !text.trim().is_empty()) {
        let before = fields.len();
        fields.push(("finding", json!(finding)));
        if let Some(kind) = &instruction.finding_kind {
            fields.push(("finding_kind", json!(kind)));
        }
        let params_cost = params_key.as_ref().map_or(0, |(key, value)| {
            conservative_token_estimate(&value.to_string()) + key.len() + 4
        });
        if conservative_token_estimate(&serialize_ordered_json(&fields)) + params_cost > budget {
            fields.truncate(before);
        }
    }
    if let Some((k, v)) = params_key {
        fields.push((k, v));
        let full = serialize_ordered_json(&fields);
        // 交付原稿仍在修改中。没有可回查的索引时也不制造失效引用。
        if crate::agent::dispatcher::is_finish_instruction(instruction)
            || output_id.is_empty() || output_id == "unknown_output_id"
            || conservative_token_estimate(&full) <= budget
        {
            return full;
        }
        let (_, params) = fields.pop().unwrap();
        let raw = params.to_string();
        // 整体节选，不把截断的参数冒充成仍可执行的调用。
        if k == "parallel" {
            // 并行是顶层结构，不能把节选写成会被分发器拒绝的 tool=parallel。
            fields.push(("parallel_count", json!(params.as_array().map_or(0, Vec::len))));
        } else if k != "params" {
            fields.push(("tool", json!(instruction.get_tool())));
        }
        fields.push(("params_ref", json!(format!("params:{output_id}"))));
        let available = budget.saturating_sub(conservative_token_estimate(&serialize_ordered_json(&fields)));
        let mut keep = raw.chars().count().saturating_mul(available) / conservative_token_estimate(&raw).max(1);
        while keep > 0 {
            let head: String = raw.chars().take(keep.div_ceil(2)).collect();
            let tail: String = raw.chars().rev().take(keep / 2).collect::<String>().chars().rev().collect();
            fields.push(("params_preview", json!(format!("{head}…（中间已省略）…{tail}"))));
            let preview = serialize_ordered_json(&fields);
            if conservative_token_estimate(&preview) <= budget {
                return preview;
            }
            fields.pop();
            keep = keep * 3 / 4;
        }
    }
    serialize_ordered_json(&fields)
}

impl SandwichContext {
    /// 按当前近期保护区与剩余历史空间给整次调用分配展示预算，已写入的前缀不重算。
    pub(crate) fn append_history_action(&mut self, instruction: &AgentInstruction, output_id: &str) {
        let budget = self.current_budget();
        // 复用上一请求的估算，避免每次追加都再遍历完整历史。
        // 空间充裕时单次可用近期保护区的一半，接近压缩水位时逐渐降到四分之一。
        let used = self.last_reported_history_estimate_tokens
            .unwrap_or_else(|| self.history_estimated_tokens());
        let high = budget.high_watermark_tokens.max(1);
        let base = budget.recent_protected_tokens / 4;
        let allowance = base + base.saturating_mul(high.saturating_sub(used)) / high;
        let action = history_action_json(instruction, self.active_plan_title(), allowance, output_id);
        self.turns_history.push(ChatMessage { role: "assistant".into(), content: json!(action) });
    }

    /// 原稿与退回意见是一组待修订材料，不走工具输出的常规节选。
    pub(crate) fn add_revision_step(&mut self, instruction: &AgentInstruction, feedback: &str, output_id: &str) {
        self.append_history_action(instruction, output_id);
        self.push_receipt(format!("【宿主反馈】\noutput_id: {output_id}\n{feedback}"), output_id);
        self.maybe_compact_history();
    }

    // Process a partial batch with the same per-branch budgets as a successful batch.
    // Never derive branch identity from the abbreviated directory or rerun a sibling.
    pub(super) fn parallel_receipt(&mut self, output_summary: &str, output_id: &str, step_id: usize) -> Option<String> {
        let output_summary = output_summary.strip_prefix("❌ ").unwrap_or(output_summary);
        crate::agent::plan_tree::output::report_results(output_summary)
            .and_then(|results| {
                let nodes = results.as_array()?;
                if nodes.iter().any(serde_json::Value::is_array) {
                    return None;
                }
                let budget = self.current_budget();
                // Budget a new batch against the active history work set.
                // Above the high watermark, the normal compaction path can recover room.
                let room = budget.max_allowed_history_tokens.saturating_sub(
                    self.history_estimated_tokens().min(budget.high_watermark_tokens)
                );
                let cap = room.min(budget.max_allowed_history_tokens / 3);
                locations::parallel(self, nodes, step_id, output_id);
                receipts::record_file_reads(self, nodes, step_id, output_id);
                let lookup_scope = output_summary.rsplit_once("\n```\n")
                    .map(|(_, suffix)| suffix)
                    .filter(|suffix| suffix.starts_with("回查本批审查回执时，请同时传入 run_id="))
                    .unwrap_or_default();
                receipts::parallel(nodes, cap, output_id, lookup_scope)
            })
    }

    /// 写入工具执行结果（Append-only 线性历史追加，最大化 Prompt Cache 命中率）。
    ///
    /// 设计原则：
    /// - 历史在平时保持严格 Append-Only，避免在历史中间随机篡改而破坏前缀缓存。
    /// - 单步入口依据保守 Token 估算；超过上限时保留头尾采样，并把完整原文持久化为工件。
    /// - 截断仅表示当前证据不完整，不强迫模型通读原文；应先按符号、关键词或行范围定向核验。
    pub fn add_step(
        &mut self,
        instruction: &AgentInstruction,
        output_summary: &str,
        output_id: &str,
        step_id: usize,
    ) {
        // 历史里的动作摘要用模型自己的输出形态（JSON），而不是「计划: X | 工具: Y」纯文本：
        // 实测 976ca63b：deepseek 见到满屏纯文本的历史后会模仿它，22% 的调用解析失败。
        self.append_history_action(instruction, output_id);

        let ingress_tokens = conservative_token_estimate(output_summary);
        let ingress_cap = ContextBudget::SINGLE_OBSERVATION_INGRESS_CAP;
        let char_count = output_summary.chars().count();
        let token_char_ratio = if char_count > 0 {
            ingress_tokens as f64 / char_count as f64
        } else {
            1.0
        };

        let projected = if instruction.parallel.is_some() {
            self.parallel_receipt(output_summary, output_id, step_id)
        } else {
            let tool = instruction.get_tool();
            let header = format!("【执行输出 · 节选】\noutput_id: {output_id}\n");
            let cap = ingress_cap.saturating_sub(conservative_token_estimate(&header) + 8);
            locations::record(self, &tool, output_summary, None, step_id, output_id);
            native::project(&tool, output_summary, cap)
                .map(|body| format!("{header}{body}"))
                .or_else(|| receipts::single_page(&tool, output_summary, ingress_cap, output_id))
        };

        let feedback_str = if let Some(projected) = projected {
            projected
        } else if ingress_tokens > ingress_cap {
            let safe_cap_tokens = ingress_cap.saturating_sub(600) as f64;
            let safe_cap_chars = (safe_cap_tokens / token_char_ratio).max(100.0) as usize;
            let mut head_chars = (safe_cap_chars as f64 * 0.4) as usize;
            let mut tail_chars = (safe_cap_chars as f64 * 0.6) as usize;
            let note = sampling_note(output_id, ingress_cap);
            loop {
                let sampled = crate::agent::utils::sample_execution_log(
                    output_summary,
                    head_chars,
                    tail_chars,
                );
                let candidate = format!(
                    "【执行输出采样 (v{SAMPLER_VERSION})】\noutput_id: {output_id}\nestimated_tokens: {ingress_tokens}\ntruncated: true\n{sampled}\n\n{note}"
                );
                if conservative_token_estimate(&candidate) <= ingress_cap
                    || (head_chars <= 100 && tail_chars <= 150)
                {
                    break candidate;
                }
                head_chars = (head_chars as f64 * 0.70) as usize;
                tail_chars = (tail_chars as f64 * 0.70) as usize;
            }
        } else {
            format!(
                "【执行输出 (v{})】\noutput_id: {}\n{}",
                SAMPLER_VERSION, output_id, output_summary
            )
        };

        self.push_receipt(feedback_str, output_id);
        self.maybe_compact_history();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instr(v: serde_json::Value) -> AgentInstruction {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn partial_parallel_retry_keeps_middle_success_errors_and_branch_links() {
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        ctx.add_host_feedback("prefix");
        let before = ctx.turns_history.clone();
        let batch = instr(json!({"parallel":[
            {"tool":"local_shell","args":{"command":"a"}},
            {"tool":"local_shell","args":{"command":"b"}},
            {"tool":"local_shell","args":{"command":"c"}}
        ]}));
        let report = crate::agent::plan_tree::PlanExecutionReport {
            success:false, total_steps:3, successful_steps:2, failed_steps:1, timed_out_steps:0,
            elapsed_total_ms:1, status:"interrupted_by_error".into(), error_summary:Some("failed".into()),
            results:json!([
                {"id":"a","tool":"local_shell","ok":true,"data":{"output":"a".repeat(3500)}},
                {"id":"middle","tool":"local_shell","ok":true,"data":{"output":"中间成功的结果"}},
                {"id":"failed","tool":"local_shell","ok":false,"error":"缺少文件","data":{"output":"z".repeat(3500)}}
            ]),
        }.to_llm_feedback();
        ctx.add_retry_failure(&batch, &format!("【❌ 执行失败】: {report}\noutput_id: batch"), "batch", 42);
        assert!(ctx.turns_history.starts_with(&before));
        let text = ctx.turns_history.last().unwrap().content.as_str().unwrap();
        for needle in ["output_id: batch", "中间成功的结果", "缺少文件", r#""branch_id":"middle""#, r#""ok":false"#] {
            assert_eq!(text.matches(needle).count(), 1, "{needle}");
        }
        let branch = crate::agent::plan_tree::output::select_branch(&report,&json!({"branch_id":"middle"})).unwrap().unwrap();
        assert_eq!(branch.text, "中间成功的结果");
    }

    #[test]
    fn history_action_is_json_and_mimicking_it_stays_parseable() {
        let i = instr(json!({
            "description": "读取控制器并检索入口",
            "parallel": [
                {"tool": "local_file", "args": {"action": "read", "path": "a.java"}},
                {"tool": "search", "args": {"query": "saveCase"}}
            ]
        }));
        let s = history_action_json(&i, Some("定位入口"), 4096, "oid");
        assert!(!s.contains("计划:") && !s.contains(" | 工具:"), "{}", s);
        // 模型模仿历史形态输出时，结果仍是带 parallel 的合法指令
        let back: AgentInstruction = serde_json::from_str(&s).unwrap();
        assert_eq!(back.parallel.as_ref().map(|p| p.len()), Some(2));
        assert_eq!(back.description, "读取控制器并检索入口");
        let abbreviated = history_action_json(&i, Some("定位入口"), 0, "oid");
        let view: serde_json::Value = serde_json::from_str(&abbreviated).unwrap();
        assert!(view.get("tool").is_none() && view.get("parallel").is_none());
        assert_eq!(view["parallel_count"], 2);
        assert_eq!(view["params_ref"], "params:oid");
    }

    #[test]
    fn history_action_plain_tool_keeps_tool_action_params() {
        let i = instr(json!({
            "description": "读文件",
            "tool": "local_file",
            "action": "read",
            "params": {"path": "src/a.rs"}
        }));
        let s = history_action_json(&i, Some("分析代码"), 4096, "oid");
        assert!(s.starts_with(r#"{"tool":"local_file","action":"read""#), "{s}");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["tool"], "local_file");
        assert_eq!(v["action"], "read");
        assert_eq!(v["params"]["path"], "src/a.rs");
        assert_eq!(v["plan_title"], "分析代码");

        let s_no_title = history_action_json(&i, None, 4096, "oid");
        let v2: serde_json::Value = serde_json::from_str(&s_no_title).unwrap();
        assert!(v2.get("plan_title").is_none());
    }

    #[test]
    fn action_budget_preserves_arrays_and_samples_whole_calls_only_when_needed() {
        let edits = (0..12).map(|n| json!({"line":n, "text":"中".repeat(220)})).collect::<Vec<_>>();
        let i = instr(json!({"tool":"local_file","params":{"action":"multi_edit","edits":edits}}));
        let full = history_action_json(&i, None, 6000, "oid");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&full).unwrap()["params"], i.get_params());
        let short = history_action_json(&i, None, 550, "oid");
        let view: serde_json::Value = serde_json::from_str(&short).unwrap();
        assert_eq!(view["params_ref"], "params:oid");
        assert!(short.contains("已省略") && short.contains("multi_edit"));
        assert!(conservative_token_estimate(&short) <= 550);
        assert_eq!(history_action_json(&i, None, 550, "unknown_output_id"), full);
    }

    #[test]
    fn new_actions_use_remaining_room_without_changing_the_prefix() {
        let mut ctx = SandwichContext::new("system".into(), "goal".into());
        ctx.context_window_tokens = 1_000_000;
        let budget = ctx.current_budget();
        let inst = instr(json!({"tool":"custom/render","params":{"script":"中".repeat(6500)}}));
        ctx.append_history_action(&inst, "early");
        let prefix = ctx.turns_history.clone();
        assert!(!prefix[0].content.as_str().unwrap().contains("params_ref"));
        ctx.last_reported_history_estimate_tokens = Some(budget.high_watermark_tokens);
        ctx.append_history_action(&inst, "late");
        assert!(ctx.turns_history.starts_with(&prefix));
        assert!(ctx.turns_history[1].content.as_str().unwrap().contains("params:late"));
    }

    #[test]
    fn rejected_draft_and_review_are_appended_once_in_full() {
        let mut ctx = SandwichContext::new("system".into(), "goal".into());
        let draft = "数据首尾".repeat(700);
        let feedback = format!("{}可选建议", "核对样本".repeat(2100));
        for v in [json!({"tool":"finish","params":{"summary":draft,"details":draft}}),
                  json!({"prepare_finish":{"summary":draft,"details":draft}})] {
            let before = ctx.turns_history.clone();
            ctx.add_revision_step(&instr(v), &feedback, "oid");
            assert!(ctx.turns_history.starts_with(&before));
            let added = &ctx.turns_history[before.len()..];
            assert_eq!(added.len(), 2);
            assert_eq!(added[0].content.as_str().unwrap().matches(&draft).count(), 2);
            assert!(added[1].content.as_str().unwrap().ends_with(&feedback));
            let request = ctx.assemble_messages();
            assert!(request.windows(2).any(|pair| pair == added));
        }
    }

    #[test]
    fn sampling_note_offers_lookup_only_with_a_real_handle() {
        let note = sampling_note("out-1", 4000);
        assert!(note.contains("4000") && note.contains("仅展示采样"));
        assert!(note.contains("search_step_output") && note.contains("get_step_output"));
        for missing in ["", "unknown_output_id"] {
            let note = sampling_note(missing, 4000);
            assert!(note.contains("无可用回查句柄"));
            assert!(!note.contains("已保存") && !note.contains("get_step_output"));
        }
    }
}
