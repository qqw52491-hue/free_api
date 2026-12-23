//! Structured receipt IDs remain in the checkpoint even when only part of the
//! index fits in the visible archive. Never pick up IDs quoted in free text.
use super::ChatMessage;
use crate::agent::context::receipt_refs::{clean_id, legacy_id, ReceiptRefs};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct RuleIndex {
    pub text: String,
    pub ids: Vec<String>,
}

fn previous_ids(text: &str) -> impl Iterator<Item = &str> {
    let index = text.split_once("\n### 📋").map_or(text, |(_, index)| index);
    index.lines().filter_map(|line| {
        let value = line
            .strip_prefix("- [user] (output_id=")
            .or_else(|| line.strip_prefix("(output_id="))?;
        clean_id(value.split_once(')')?.0)
    })
}

impl RuleIndex {
    pub fn build(messages: &[ChatMessage], refs: &ReceiptRefs) -> Self {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        let mut lines = Vec::new();
        let mut action = None;
        for msg in messages {
            let raw;
            let text = match msg.content.as_str() {
                Some(s) => s,
                None => {
                    raw = msg.content.to_string();
                    &raw
                }
            };
            let first = text.lines().next().unwrap_or("").trim();
            if first.is_empty() {
                continue;
            }
            let mut label = String::new();
            let previous_action = action.take();
            if msg.role == "assistant" {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
                    action = v["description"]
                        .as_str()
                        .or_else(|| v["tool"].as_str())
                        .map(|s| s.chars().take(80).collect::<String>());
                }
            }
            if msg.role == "user" {
                let saved = refs.get(text);
                if text.starts_with("【历史早期执行归档卡片") {
                    // If no semantic summary exists, retain the previous rule-based
                    // user excerpts as historical material, not as fresh requests.
                    if !text.contains(super::archive::HEADING) {
                        lines.extend(
                            text.lines()
                                .filter(|line| {
                                    line.starts_with("- [user] ")
                                        && !line.starts_with("- [user] (output_id=")
                                })
                                .map(str::to_owned),
                        );
                    }
                    let old = saved
                        .map(|v| v.iter().map(String::as_str).collect::<Vec<_>>())
                        .unwrap_or_else(|| previous_ids(text).collect());
                    for id in old {
                        if seen.insert(id.to_owned()) {
                            ids.push(id.to_owned());
                            // Previous IDs remain in ReceiptRefs. Re-emitting them without
                            // labels consumes the new archive budget on every rollover.
                        }
                    }
                    continue;
                }
                if let Some(id) = saved
                    .and_then(|v| v.first())
                    .map(String::as_str)
                    .or_else(|| legacy_id(text))
                {
                    if seen.insert(id.to_owned()) {
                        ids.push(id.to_owned());
                        label = format!(" (output_id={id})");
                    }
                }
            }
            let preview = if text.starts_with("【历史工具回执（节选）】") {
                let excerpt = text
                    .split_once("原文节选:\n")
                    .map(|(_, body)| {
                        body.rsplit_once("\n(")
                            .filter(|(_, footer)| {
                                footer.starts_with("可通过 output_id=")
                                    || footer.starts_with("完整详细数据")
                            })
                            .map(|(excerpt, _)| excerpt)
                            .unwrap_or(body)
                    })
                    .unwrap_or(first);
                if excerpt.chars().count() > 140 {
                    let head: String = excerpt.chars().take(60).collect();
                    let tail: String = excerpt
                        .chars()
                        .rev()
                        .take(80)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    format!("[原文节选，结果可能不完整] {head} … {tail}")
                } else {
                    format!("[原文节选] {excerpt}")
                }
            } else {
                let detail = text
                    .lines()
                    .skip(1)
                    .map(str::trim)
                    .find(|s| !s.is_empty() && !s.starts_with("output_id:"));
                if !label.is_empty() && first.starts_with('【') && first.ends_with('】') {
                    format!("{first} {}", detail.unwrap_or_default())
                        .chars()
                        .take(140)
                        .collect()
                } else {
                    first.chars().take(140).collect()
                }
            };
            // Keep an ID and its description on one line so excerpting cannot separate them.
            let preview = preview.replace(['\n', '\r'], " ");
            let hint = previous_action
                .filter(|_| !label.is_empty())
                .map(|s| format!("调用说明 {} · ", s.replace(['\n', '\r'], " ")))
                .unwrap_or_default();
            lines.push(format!("- [{}]{} {hint}{}", msg.role, label, preview));
        }
        Self {
            text: lines.join("\n"),
            ids,
        }
    }
}
