use super::AgentCheckpoint;
use crate::agent::finalization::{FinalizationReceipt, ReceiptReview};
use crate::agent::reviewer_gatekeeper::{BlockingIssue, ReviewResult};
use crate::agent::types::AgentInstruction;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct FinalReviewFinishDraft {
    goal: String,
    payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ManualFinalReviewRequest {
    id: String,
    finding_id: usize,
    evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ManualFinalReviewDecision {
    request_id: String,
    pub(crate) finding_id: usize,
    original_finding: BlockingIssue,
    submitted_evidence: String,
    pub(crate) confirmed_fixed: bool,
    decided_at: String,
}

impl AgentCheckpoint {
    pub(super) fn can_request_final_review_takeover(&self) -> bool {
        !self.data.history_task_id.is_empty()
            && self.manual_final_review_at.is_none()
            && self.last_review_result.as_ref().is_some_and(|review| review.is_service_failure())
    }

    pub(super) fn accept_final_review_takeover(&mut self) {
        self.manual_final_review_at = Some(chrono::Utc::now().to_rfc3339());
        // Recheck acceptance and verification; the original draft is stored separately.
        self.pending_finalization = None;
    }

    pub(crate) fn record_final_review_finish(
        &mut self, goal: &str, receipt: &FinalizationReceipt, review: Option<&ReviewResult>,
    ) {
        self.final_review_finish_draft = (matches!(receipt.review, ReceiptReview::Failed { .. })
            && review.is_some_and(ReviewResult::is_service_failure))
            .then(|| FinalReviewFinishDraft { goal: goal.to_owned(), payload: receipt.finish_payload.clone() });
    }

    pub(crate) fn clear_final_review_finish_draft(&mut self) {
        self.final_review_finish_draft = None;
    }

    /// Only a blocked formal finish can schedule a handover or resume the original delivery.
    pub(crate) fn final_review_followup(&self, goal: &str) -> Option<AgentInstruction> {
        let draft = self.final_review_finish_draft.as_ref().filter(|draft| draft.goal == goal)?;
        if self.manual_final_review_at.is_some() {
            return Some(AgentInstruction {
                tool: Some("finish".into()),
                params: Some(draft.payload.clone()),
                description: "继续提交人工接管前的交付草稿".into(),
                ..Default::default()
            });
        }
        if self.can_request_final_review_takeover()
            && !self.final_review_takeover_offered
            && self.pending_final_review_takeover.is_none()
        {
            return Some(AgentInstruction {
                tool: Some("ask_human".into()),
                params: Some(json!({"kind":"final_review_takeover"})),
                description: "请用户决定是否接管终审".into(),
                ..Default::default()
            });
        }
        None
    }

    pub(crate) fn request_final_review_takeover(&mut self) -> Result<Value, String> {
        if !self.can_request_final_review_takeover() {
            return Err("当前没有等待接管的失败终审，或用户已经接管；未发起新请求。".into());
        }
        if self.pending_final_review_takeover.is_some() {
            return Err("已有接管请求在等待用户决定。".into());
        }
        if self.final_review_takeover_offered {
            return Err("本任务已询问过终审接管。已有人工决定或未获确认，未重复发起。".into());
        }
        self.pending_final_review_takeover = Some(uuid::Uuid::new_v4().to_string());
        self.final_review_takeover_offered = true;
        Ok(self.manual_final_review_form().expect("new takeover request has a form"))
    }

    pub(crate) fn is_waiting_for_manual_final_review(&self) -> bool {
        self.pending_final_review_takeover.is_some() || self.pending_manual_final_review.is_some()
    }

    pub(crate) fn open_manual_final_review_findings(&self) -> impl Iterator<Item = (usize, &BlockingIssue)> {
        self.last_final_review_blockers.iter().enumerate().filter_map(|(index, issue)| {
            let id = index + 1;
            (!self.manual_final_review_decisions.iter().any(|decision| {
                decision.finding_id == id && decision.confirmed_fixed
            })).then_some((id, issue))
        })
    }

    pub(crate) fn request_manual_final_review_finding(&mut self, finding_id: usize, evidence: &str) -> Result<Value, String> {
        if self.manual_final_review_at.is_none() {
            return Err("本任务尚未转人工验收，未发起人工复核。".into());
        }
        if self.pending_manual_final_review.is_some() {
            return Err("当前复核仍在等待用户决定，未替换原卡片。".into());
        }
        let evidence = evidence.trim();
        if evidence.is_empty() {
            return Err("终审人工复核需要非空 evidence，请说明已做的修复和可核对的证据。".into());
        }
        let (_, original) = self.open_manual_final_review_findings().find(|(id, _)| *id == finding_id)
            .ok_or_else(|| format!("终审问题 FR-{finding_id} 不存在或已关闭，未发起人工复核。"))?;
        let request = ManualFinalReviewRequest {
            id: uuid::Uuid::new_v4().to_string(),
            finding_id,
            evidence: evidence.into(),
        };
        let form = request.form(original);
        self.pending_manual_final_review = Some(request);
        Ok(form)
    }

    pub(crate) fn manual_final_review_form(&self) -> Option<Value> {
        if let Some(id) = &self.pending_final_review_takeover {
            let review = self.last_review_result.as_ref()?;
            return Some(json!({
                "kind": "final_review_takeover",
                "request_id": id,
                "title": "接管本任务终审",
                "description": format!("AI 终审没有取得结论。确认后，本任务由你验收，Agent 可继续收尾。已有验证、审查发现和其他审查设置继续生效。\n\n终审诊断\n{}", review.summary),
            }));
        }
        let request = self.pending_manual_final_review.as_ref()?;
        let (_, original) = self.open_manual_final_review_findings().find(|(id, _)| *id == request.finding_id)?;
        Some(request.form(original))
    }

    /// Only the decision from the current host-issued card changes review state.
    pub(crate) fn apply_manual_final_review_reply(&mut self, reply: &str) -> Option<String> {
        if let Some(id) = self.pending_final_review_takeover.take() {
            if reply.trim() == format!("【终审接管】确认转人工验收。\n<!--final-review-takeover:{id}-->")
                && self.can_request_final_review_takeover()
            {
                self.accept_final_review_takeover();
                return Some("【用户已接管终审】本任务由用户验收；按原要求验证，并对已有 FR 问题逐条请求人工复核。可正常收尾，无需重新派子审查替代终审。".into());
            }
            return Some("未记录终审接管，本任务仍按原终审要求执行。".into());
        }
        let request = self.pending_manual_final_review.take()?;
        let finding_id = request.finding_id;
        let confirmed_fixed = match reply.trim() {
            reply if reply == format!("【终审复核】确认已修复。\n<!--final-review-fixed:{}-->", request.id) => true,
            reply if reply == format!("【终审复核】保留未解决。\n<!--final-review-open:{}-->", request.id) => false,
            _ => return Some(format!("FR-{finding_id} 未收到匹配的人工决定，问题仍未关闭。")),
        };
        let original_finding = self.open_manual_final_review_findings().find(|(id, _)| *id == finding_id)
            .map(|(_, issue)| issue.clone())?;
        self.manual_final_review_decisions.push(ManualFinalReviewDecision {
            request_id: request.id,
            finding_id,
            original_finding,
            submitted_evidence: request.evidence,
            confirmed_fixed,
            decided_at: chrono::Utc::now().to_rfc3339(),
        });
        self.pending_finalization = None;
        Some(if confirmed_fixed {
            format!("用户确认 FR-{finding_id} 已修复，已关闭此条终审问题。")
        } else {
            format!("用户保留 FR-{finding_id} 为未解决。可补充证据后重新申请复核。")
        })
    }
}

impl ManualFinalReviewRequest {
    fn form(&self, original: &BlockingIssue) -> Value {
        json!({
            "kind": "manual_final_review_finding",
            "request_id": self.id,
            "title": format!("复核终审问题 FR-{}（{}）", self.finding_id, original.label()),
            "description": format!("原审查意见\n{}\n{}\n\n原修复要求\n{}\n\nAgent 提交的修复证据\n{}",
                original.file, original.issue, original.requirement, self.evidence),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::checkpoint::{recovery_decision, AgentCheckpointSummary, RecoveryDecision};
    use crate::agent::context::SandwichContext;

    #[test]
    fn final_review_takeover_requires_confirmation_from_the_current_card() {
        let ctx = SandwichContext::new("system".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("session".into(), &ctx);
        assert!(cp.request_final_review_takeover().is_err());
        cp.last_review_result = Some(crate::agent::reviewer_gatekeeper::ReviewResult::failed_open("timeout", "mock", "diff"));
        cp.stages.stage_review = Some(true);
        cp.stages.final_review = Some(true);
        let payload = json!({"summary":"原摘要","details":"原正文","role_output":{"key":"value"}});
        cp.final_review_finish_draft = Some(FinalReviewFinishDraft {
            goal: ctx.effective_goal().to_owned(),
            payload: payload.clone(),
        });
        assert!(cp.final_review_followup("改成新目标").is_none());
        let automatic = cp.final_review_followup(ctx.effective_goal()).unwrap();
        assert_eq!(automatic.get_params()["kind"], "final_review_takeover");
        let form = cp.request_final_review_takeover().unwrap();
        assert_eq!(form["kind"], "final_review_takeover");
        cp.wait_for_human("接管本任务终审".into(), &ctx);
        let mut restored: AgentCheckpoint = serde_json::from_value(json!(cp)).unwrap();
        assert_eq!(AgentCheckpointSummary::from_checkpoint(restored.clone()).form, Some(form.clone()));
        let mut unconfirmed = restored.clone();
        unconfirmed.apply_manual_final_review_reply("同意").unwrap();
        assert!(unconfirmed.manual_final_review_at.is_none());
        assert!(unconfirmed.request_final_review_takeover().is_err());
        assert!(unconfirmed.final_review_followup(ctx.effective_goal()).is_none());

        let id = form["request_id"].as_str().unwrap();
        let reply = format!("【终审接管】确认转人工验收。\n<!--final-review-takeover:{id}-->");
        let mut resume_context = SandwichContext::new("system".into(), "resume".into());
        restored.restore_task_for_entry(&mut resume_context, &reply);
        assert_eq!(recovery_decision(&restored), RecoveryDecision::ResumeWaiting);
        assert!(restored.apply_manual_final_review_reply(&reply).unwrap().contains("用户已接管终审"));
        assert!(restored.manual_final_review_at.is_some());
        let replay = restored.final_review_followup(resume_context.effective_goal()).unwrap();
        assert_eq!(replay.get_tool(), "finish");
        assert_eq!(crate::agent::finalization::delivery_payload(&replay), payload);
        assert_eq!(restored.stages, cp.stages);
        assert!(restored.last_review_result.as_ref().unwrap().is_service_failure());
        assert!(restored.apply_manual_final_review_reply(&reply).is_none());
        assert!(restored.request_final_review_takeover().is_err());
        restored.clear_final_review_finish_draft();
        assert!(restored.final_review_followup(resume_context.effective_goal()).is_none());
    }

    #[test]
    fn manual_final_review_replies_close_only_the_matching_finding_across_restore() {
        let ctx = SandwichContext::new("system".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("session".into(), &ctx);
        assert!(cp.request_manual_final_review_finding(1, "evidence").is_err());
        cp.manual_final_review_at = Some("now".into());
        cp.last_final_review_blockers = ["A", "B"].into_iter().map(|name| BlockingIssue {
            correction: name == "A",
            file: format!("{name}.rs"), issue: format!("问题 {name}"), requirement: format!("修复 {name}"),
        }).collect();
        assert!(cp.request_manual_final_review_finding(1, " ").is_err());
        assert!(cp.request_manual_final_review_finding(3, "evidence").is_err());

        let form = cp.request_manual_final_review_finding(1, "修复证据 A").unwrap();
        assert!(form["title"].as_str().unwrap().contains("事实纠正"));
        let first_request = form["request_id"].as_str().unwrap();
        assert!(cp.request_manual_final_review_finding(2, "修复证据 B").is_err());
        cp.wait_for_human("复核 A".into(), &ctx);
        let mut restored: AgentCheckpoint = serde_json::from_value(json!(cp)).unwrap();
        assert_eq!(AgentCheckpointSummary::from_checkpoint(restored.clone()).form, Some(form.clone()));
        let approve = format!("【终审复核】确认已修复。\n<!--final-review-fixed:{first_request}-->");
        let mut resumed_context = SandwichContext::new("system".into(), "resume".into());
        restored.restore_task_for_entry(&mut resumed_context, &approve);
        assert_eq!(recovery_decision(&restored), RecoveryDecision::ResumeWaiting);
        assert!(restored.apply_manual_final_review_reply(&approve).unwrap().contains("已关闭"));
        assert_eq!(restored.open_manual_final_review_findings().map(|(id, _)| id).collect::<Vec<_>>(), [2]);
        assert!(restored.request_manual_final_review_finding(1, "证据重复").is_err());

        restored.request_manual_final_review_finding(2, "修复证据 B").unwrap();
        assert!(restored.apply_manual_final_review_reply(&approve).unwrap().contains("仍未关闭"));
        let form = restored.request_manual_final_review_finding(2, "补充证据 B").unwrap();
        let second_request = form["request_id"].as_str().unwrap();
        let reject = format!("【终审复核】保留未解决。\n<!--final-review-open:{second_request}-->");
        restored.apply_manual_final_review_reply(&reject).unwrap();
        assert_eq!(restored.open_manual_final_review_findings().map(|(id, _)| id).collect::<Vec<_>>(), [2]);
        assert_eq!(restored.last_final_review_blockers.len(), 2);
        assert_eq!(restored.manual_final_review_decisions.len(), 2);
        let approved = &restored.manual_final_review_decisions[0];
        assert!(approved.confirmed_fixed);
        assert_eq!(approved.original_finding.issue, "问题 A");
        assert_eq!(approved.submitted_evidence, "修复证据 A");
        assert!(!restored.manual_final_review_decisions[1].confirmed_fixed);
    }
}
