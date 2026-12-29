//! A successful inbox transaction can precede compaction and a failed/cancelled request.
//! Keep the first execution request independent of the optional semantic summary.
use super::{
    budget::conservative_token_estimate as tokens, determinism::sha256_hex, ChatMessage,
    SandwichContext,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PendingHandoff {
    source: String,
    id: String,
    metadata: String,
    preview: String,
    is_mail: bool,
}

// Match the host's actual stored bytes, never an ID or a label quoted inside user content.
fn source(message: &ChatMessage) -> Option<String> {
    if message.role != "user" {
        return None;
    }
    let text = message.content.as_str()?;
    text.starts_with("【宿主反馈】\n").then(|| sha256_hex(text))
}

fn excerpt(text: &str, cap: usize) -> String {
    let mut chars = text.trim().chars();
    let mut out = chars
        .by_ref()
        .take(cap)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

impl SandwichContext {
    pub(crate) fn add_mail_feedback(&mut self, feedback: &str, message: &Value) {
        let payload = &message["payload"];
        let answer = (message["sender_kind"] == "peer_answer")
            .then(|| payload["data"]["findings"][0].as_str())
            .flatten();
        let text = answer
            .or_else(|| payload["message"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| excerpt(s, 128))
            .unwrap_or_else(|| excerpt(&payload.to_string(), 128));
        self.add_handoff(
            feedback,
            true,
            message["message_id"].as_str().unwrap_or_default(),
            format!(
                "{} sender_run_id={} {}",
                message["sender_kind"].as_str().unwrap_or("unknown"),
                message["sender_run_id"].as_str().unwrap_or("unknown"),
                message["created_at"].as_str().unwrap_or_default()
            ),
            text,
        );
    }

    pub(crate) fn add_child_feedback(
        &mut self,
        feedback: &str,
        id: &str,
        kind: &str,
        status: &str,
        text: &str,
        deferred: bool,
    ) {
        let suffix = if deferred {
            " application_deferred=true"
        } else {
            ""
        };
        self.add_handoff(
            feedback,
            false,
            id,
            format!("{kind} execution_status={status}{suffix}"),
            excerpt(text, 128),
        );
    }

    fn add_handoff(
        &mut self,
        feedback: &str,
        is_mail: bool,
        id: &str,
        metadata: String,
        preview: String,
    ) {
        self.add_host_feedback(feedback);
        let Some(source) = self.turns_history.last().and_then(source) else {
            return;
        };
        // A deferred import can subsequently succeed. Keep the most recent state for its ID.
        self.pending_handoffs
            .retain(|h| h.is_mail != is_mail || h.id != id);
        self.pending_handoffs.push(PendingHandoff {
            source,
            id: id.to_owned(),
            metadata,
            preview,
            is_mail,
        });
    }

    pub(super) fn is_pending_handoff(&self, message: &ChatMessage) -> bool {
        !self.pending_handoffs.is_empty()
            && source(message)
                .is_some_and(|key| self.pending_handoffs.iter().any(|h| h.source == key))
    }

    /// The image projection can change how much room remains. Plain text does
    /// not need a second copy of the whole conversation to compute a recap.
    pub(super) fn history_for_handoffs(&self) -> Cow<'_, [ChatMessage]> {
        if self.pending_handoffs.is_empty() || self.image_observations.is_empty() {
            Cow::Borrowed(&self.turns_history)
        } else {
            Cow::Owned(crate::agent::attachment_vision::project_history(self))
        }
    }

    /// Both budgeting and assembly render exactly the entries no longer present in history.
    pub(super) fn handoff_recap(
        &self,
        history: &[ChatMessage],
        state: &[ChatMessage],
    ) -> Option<ChatMessage> {
        if self.pending_handoffs.is_empty() {
            return None;
        }
        let present: HashSet<_> = history.iter().filter_map(source).collect();
        let missing: Vec<_> = self
            .pending_handoffs
            .iter()
            .filter(|h| !present.contains(&h.source))
            .collect();
        if missing.is_empty() {
            return None;
        }
        // A new goal can move into the static prefix in this same compaction.
        // Use only the space left after the prefix, ordinary state and retained originals.
        let route = self.budget_with_tail(self.handoff_route, state);
        let remaining = route
            .max_allowed_history_tokens
            .saturating_sub(super::compaction::message_tokens(history));
        let budget = remaining.min((route.context_window_tokens / 8).clamp(256, 4096));
        let mail = missing.iter().filter(|h| h.is_mail).count();
        let mut header = format!(
            "【协作交接节选】消息 {mail} 条，子任务回执 {} 份。材料不代表人工批准或已核实事实。",
            missing.len() - mail
        );
        if mail > 0 {
            header.push_str("\n原信 child_task(action=receipt,message_id)");
        }
        if mail < missing.len() {
            header
                .push_str("\n原结果 child_task(action=read_agent_result,child_run_id,view=result)");
        }
        // Reduce excerpts across the entire batch before dropping any identity.
        for cap in [128, 64, 24, 0] {
            let mut body = header.clone();
            let mut left = budget.saturating_sub(tokens(&header));
            if cap == 0 {
                let overflow = "\n编号按空间展示。完整目录用 child_task(action=list,offset=0)，按顶层和 collaboration 各自的 next_offset 分页。";
                if left < tokens(overflow) {
                    return Some(ChatMessage {
                        role: "user".into(),
                        content: json!(format!("消息 {mail} 条，子任务回执 {} 份。用 child_task(action=list,offset=0) 按 next_offset 翻页。", missing.len() - mail)),
                    });
                }
                body.push_str(overflow);
                left = left.saturating_sub(tokens(overflow));
            }
            let mut shown = 0;
            for h in &missing {
                let field = if h.is_mail {
                    "message_id"
                } else {
                    "child_run_id"
                };
                let mut line = format!("\n{field}={}", h.id);
                if cap > 0 {
                    line.push_str(&format!(
                        " {} {}",
                        h.metadata,
                        json!(excerpt(&h.preview, cap))
                    ));
                }
                let cost = tokens(&line);
                if cost > left {
                    break;
                }
                left -= cost;
                body.push_str(&line);
                shown += 1;
            }
            if shown == missing.len() || cap == 0 {
                return Some(ChatMessage {
                    role: "user".to_string(),
                    content: json!(body),
                });
            }
        }
        None
    }

    /// Only called after the primary execution path returns a usable instruction.
    /// The recap was sent immediately after history. Freeze it there once, preserving that prefix.
    pub(crate) fn mark_handoffs_forwarded(&mut self) -> bool {
        if self.pending_handoffs.is_empty() {
            return false;
        }
        let recap = {
            let projected = self.history_for_handoffs();
            self.tail_parts(self.visible_history(&projected)).0
        };
        self.pending_handoffs.clear();
        self.handoff_route = None;
        if let Some(recap) = recap {
            self.turns_history.push(recap);
            return true;
        }
        false
    }
}
