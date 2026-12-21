//! Checkpoint-only receipt identities. Message positions shift at resume, compaction and
//! prompt upgrades; key by immutable message bytes. Nothing here is sent as chat metadata.
use super::{determinism::sha256_hex, ChatMessage, SandwichContext};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ReceiptRefs(BTreeMap<String, Vec<String>>);

pub(crate) fn clean_id(raw: &str) -> Option<&str> {
    let id = raw.trim().trim_end_matches("（完整原文可回查）").trim();
    (!id.is_empty() && id != "unknown_output_id" && !id.contains(char::is_whitespace)).then_some(id)
}

// Old checkpoints had no metadata. Read the host header only, never a nested
// tool result, a code example, or an arbitrary output_id mentioned by the user.
pub(crate) fn legacy_id(text: &str) -> Option<&str> {
    let mut lines = text.lines();
    let header = lines.next()?;
    if !header.starts_with("【执行输出")
        && !header.starts_with("[代码阅读护栏]")
        && !matches!(
            header,
            "【历史工具回执（节选）】" | "【人类回复】" | "【后台任务回执】" | "【宿主反馈】"
        )
    {
        return None;
    }
    clean_id(lines.next()?.trim().strip_prefix("output_id: ")?)
}

impl ReceiptRefs {
    pub fn get(&self, text: &str) -> Option<&[String]> {
        if self.0.is_empty() {
            return None;
        }
        self.0.get(&sha256_hex(text)).map(Vec::as_slice)
    }

    pub fn remember(&mut self, text: &str, ids: Vec<String>) {
        if !ids.is_empty() {
            self.0.insert(sha256_hex(text), ids);
        }
    }

    pub fn replace(&mut self, old: &ChatMessage, new: &ChatMessage) {
        if old == new || old.role != "user" {
            return;
        }
        if let (Some(before), Some(after)) = (old.content.as_str(), new.content.as_str()) {
            if let Some(ids) = self.0.remove(&sha256_hex(before)) {
                self.remember(after, ids);
            }
        }
    }

    pub fn forget(&mut self, messages: &[ChatMessage]) {
        for m in messages.iter().filter(|m| m.role == "user") {
            if let Some(text) = m.content.as_str() {
                self.0.remove(&sha256_hex(text));
            }
        }
    }
}

impl SandwichContext {
    pub(crate) fn push_receipt(&mut self, text: String, id: &str) {
        if let Some(id) = clean_id(id) {
            self.receipt_refs.remember(&text, vec![id.to_owned()]);
        }
        self.turns_history.push(ChatMessage {
            role: "user".into(),
            content: text.into(),
        });
    }
}
