//! 长程模式的摘要与回执索引共用归档余额，近期原文独立保留。
use super::{conservative_token_estimate as tokens, ChatMessage, RuleIndex};

pub(super) fn summary_limit(model_limit: i64, archive_budget: Option<usize>) -> usize {
    let Some(space) = archive_budget else {
        return if model_limit > 0 {
            2048.min(model_limit as usize)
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
    // Leave space for a pair of early receipt links in a small index, still
    // reserving at least a third for recent results. Prose keeps its usual split.
    let mut reserved_tail = available * 2 / 3;
    if text.starts_with("(output_id=") {
        let pair = text.lines().take(2).map(|l| tokens(l) + 1).sum::<usize>();
        reserved_tail = reserved_tail.min(available.saturating_sub(pair).max(available / 3));
    }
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

pub(super) const HEADING: &str = "### 🤖 AI 任务推进与状态摘要\n";
pub(super) const PREVIOUS: &str = "（上次摘要，本次未生成新摘要）\n";
pub(super) fn previous_summary(messages: &[ChatMessage]) -> Option<&str> {
    messages
        .iter()
        .rev()
        .filter(|m| m.role == "user")
        .filter_map(|m| m.content.as_str())
        .filter(|s| s.starts_with("【历史早期执行归档卡片"))
        .find_map(|s| s.split_once(HEADING))
        .and_then(|(_, body)| body.split_once("\n\n### 📋"))
        .map(|(body, _)| body.trim_start_matches(PREVIOUS))
}

// Only prose may be split inside a line. Keep the separate receipt index atomic.
fn summary_excerpt(text: &str, budget: usize) -> String {
    if tokens(text) <= budget {
        return text.to_owned();
    }
    let split = text.replace('。', "。\n");
    let lines = excerpt(&split, budget);
    if lines != "…（节选）" && tokens(&lines) >= budget / 2 {
        return lines;
    }
    let mark = "…（节选）…";
    let available = budget.saturating_sub(tokens(mark) + 4);
    let take = |part: &str, limit: usize, tail: bool| {
        let mut lo = 0;

        // Binary search over characters so UTF-8 and mixed scripts stay intact.
        let chars: Vec<_> = part
            .char_indices()
            .map(|(i, _)| i)
            .chain([part.len()])
            .collect();
        let mut hi = chars.len() - 1;
        let slice = |n: usize| {
            if tail {
                &part[chars[chars.len() - 1 - n]..]
            } else {
                &part[..chars[n]]
            }
        };
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if tokens(slice(mid)) <= limit {
                lo = mid
            } else {
                hi = mid - 1
            }
        }
        slice(lo).to_owned()
    };
    let head = take(text, available / 3, false);
    let tail = take(text, available - tokens(&head), true);
    format!("{head}{mark}{tail}")
}

pub(super) fn archive_body(
    messages: &[ChatMessage],
    index: &RuleIndex,
    summary: Option<&str>,
    budget: usize,
) -> String {
    let previous = previous_summary(messages);
    let mut body = String::new();
    if let Some(text) = summary.or(previous) {
        body.push_str(HEADING);
        if summary.is_none() {
            body.push_str(PREVIOUS);
        }
        // 避免模型只写一个长段落时，按整行节选把摘要全部丢掉。
        let limit = budget * 2 / 3;
        body.push_str(&summary_excerpt(text, limit));
        body.push_str("\n\n");
    }
    // 完整引用随检查点保存。仅展示一次有描述的线索，不再先铺一份裸编号清单。
    let rest = budget.saturating_sub(tokens(&body));
    let heading = "### 📋 历史线索索引（按 output_id 回查）\n";
    if tokens(&index.text) + tokens(heading) <= rest {
        if !body.is_empty() {
            body.push_str(heading);
        }
        body.push_str(&index.text);
    } else {
        body.push_str("### 📋 历史线索节选（按 output_id 回查）\n");
        let room = budget.saturating_sub(tokens(&body));
        // Keep early and recent pointers useful even on small-window routes.
        // Shorten descriptions, never split a reference or print IDs a second time.
        let mut rows = Vec::new();
        let mut lines = index.text.lines().peekable();
        while let Some(line) = lines.next() {
            if let Some((id, description)) = line
                .strip_prefix("- [user] (output_id=")
                .and_then(|row| row.split_once(") "))
            {
                let label = format!("(output_id={id}) ");
                let allowance = (room / 4).saturating_sub(tokens(&label) + 2);
                let detail = description
                    .chars()
                    .take(allowance.max(1))
                    .collect::<String>();
                rows.push(format!("{label}{detail}"));
            } else {
                let paired = line.starts_with("- [assistant] ")
                    && lines.peek().is_some_and(|next| next.starts_with("- [user] (output_id="));
                if !paired {
                    rows.push(line.to_owned());
                }
            }
        }
        body.push_str(&excerpt(&rows.join("\n"), room));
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
                &RuleIndex {
                    text: "- [user] (output_id=latest) 已重新检查".into(),
                    ids: vec!["latest".into()],
                },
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
        let index = RuleIndex {
            text: index,
            ids: (0..1000).map(|i| format!("ref-{i}")).collect(),
        };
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
