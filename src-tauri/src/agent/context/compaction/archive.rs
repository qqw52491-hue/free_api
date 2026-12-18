//! 长程模式的摘要与回执索引共用归档余额，近期原文独立保留。
use super::{conservative_token_estimate as tokens, ChatMessage};

pub(super) fn summary_limit(model_limit: i64, archive_budget: Option<usize>) -> usize {
    let Some(space) = archive_budget else {
        // 其他模式保留原有摘要请求参数。
        return if (1..4096).contains(&model_limit) {
            4096
        } else {
            2048
        };
    };
    let limit = if model_limit > 0 {
        model_limit as usize
    } else {
        6144
    };
    (space / 2).clamp(128, 6144).min(limit)
}

/// 按完整行保留最近内容和开头线索；不截断回执 ID，也不把节选说成全文。
fn excerpt(text: &str, budget: usize) -> String {
    if tokens(text) <= budget {
        return text.to_owned();
    }
    let marker = "…（节选）";
    let mut available = budget.saturating_sub(tokens(marker) + 2);
    let mut lines = text.lines().peekable();
    let mut head = Vec::new();
    let reserved_tail = available * 2 / 3;
    while let Some(line) = lines.peek() {
        let cost = tokens(line) + 1;
        if cost > available.saturating_sub(reserved_tail) {
            break;
        }
        available -= cost;
        head.push(lines.next().unwrap());
    }
    let mut tail = Vec::new();
    for line in lines.rev() {
        let cost = tokens(line) + 1;
        if cost <= available {
            tail.push(line);
            available -= cost;
        }
    }
    head.push(marker);
    head.extend(tail.into_iter().rev());
    head.join("\n")
}

pub(super) fn archive_body(
    messages: &[ChatMessage],
    index: &str,
    summary: Option<&str>,
    budget: usize,
) -> String {
    const HEADING: &str = "### 🤖 AI 任务推进与状态摘要\n";
    const PREVIOUS: &str = "（上次摘要，本次未生成新摘要）\n";
    let previous = messages
        .iter()
        .rev()
        .filter(|m| m.role == "user")
        .filter_map(|m| m.content.as_str())
        .filter(|s| s.starts_with("【历史早期执行归档卡片"))
        .find_map(|s| s.split_once(HEADING))
        .and_then(|(_, body)| body.split_once("\n\n### 📋"))
        .map(|(body, _)| body.trim_start_matches(PREVIOUS));
    let mut body = String::new();
    if let Some(text) = summary.or(previous) {
        body.push_str(HEADING);
        if summary.is_none() {
            body.push_str(PREVIOUS);
        }
        // 避免模型只写一个长段落时，按整行节选把摘要全部丢掉。
        let limit = budget * 2 / 3;
        if tokens(text) <= limit {
            body.push_str(text);
        } else {
            let paragraphs = text.replace('。', "。\n");
            body.push_str(&excerpt(&paragraphs, limit));
        }
        body.push_str("\n\n");
    }
    // 完整索引放不下时把回执引用与描述分开，先保留可回查的 ID。
    let rest = budget.saturating_sub(tokens(&body));
    if tokens(index) <= rest {
        if !body.is_empty() {
            body.push_str("### 📋 历史线索索引（按 output_id 回查）\n");
        }
        body.push_str(index);
        return body;
    }
    body.push_str("### 📋 历史线索节选（按 output_id 回查）\n");
    let ids = index
        .lines()
        .filter_map(|line| {
            let (_, rest) = line.strip_prefix("- [")?.split_once("] (output_id=")?;
            let (id, _) = rest.split_once(')')?;
            Some(format!("(output_id={id})"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !ids.is_empty() {
        body.push_str(&excerpt(&ids, budget.saturating_sub(tokens(&body))));
        body.push('\n');
    }
    let left = budget.saturating_sub(tokens(&body));
    if left > 32 {
        body.push_str(&excerpt(index, left));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repeated_summary_failure_keeps_previous_decisions_and_fresh_receipts() {
        let mut card = String::from("【历史早期执行归档卡片 #1】\n### 🤖 AI 任务推进与状态摘要\n保留原始配置。\n\n### 📋 旧线索");
        for _ in 0..2 {
            let messages = [ChatMessage {
                role: "user".into(),
                content: json!(card),
            }];
            let body = archive_body(
                &messages,
                "- [user] (output_id=latest) 已重新检查",
                None,
                500,
            );
            assert!(body.contains("保留原始配置。"));
            assert!(body.contains("output_id=latest"));
            assert_eq!(body.matches("本次未生成新摘要").count(), 1);
            card = format!("【历史早期执行归档卡片 #2】\n{body}");
        }
    }

    #[test]
    fn oversized_index_and_summary_leave_room_for_each_other() {
        let text = format!("保留原始配置。{}未核验发布。", "重复检查。".repeat(5000));
        let index = (0..1000)
            .map(|i| format!("- [user] (output_id=ref-{i}) 测试步骤\n"))
            .collect::<String>();
        let body = archive_body(&[], &index, Some(&text), 5000);
        assert!(tokens(&body) <= 5000);
        for item in [
            "保留原始配置",
            "未核验发布",
            "output_id=ref-0)",
            "output_id=ref-999)",
            "节选",
        ] {
            assert!(body.contains(item), "{item}");
        }
    }
}
