//! 阶段审查只保存观察事实；待核验项从成员历史推导，不限制写入。
use super::*;
use crate::agent::child_reviewer::{ReviewFinding, ReviewerDeliveryData};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StageArbitration {
    pub id: String,
    pub findings: Vec<(String, String, String, String)>,
}

impl StageArbitration {
    pub(crate) fn form(&self, message: &str) -> serde_json::Value {
        let issues = self.findings.iter().map(|(_, run, id, detail)| {
            format!("- 审查 `{run}` · `{id}` · {detail}")
        }).collect::<Vec<_>>().join("\n");
        serde_json::json!({
            "kind": "stage_review_arbitration",
            "title": "将这些争议交给终审核对？",
            "description": format!("{issues}\n\n{message}\n\n批准后，上列问题移交终审核对。"),
            "request_id": self.id,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct StageReviewState {
    #[serde(default)]
    arbitrated: BTreeMap<String, BTreeMap<String, String>>,
    receipts: BTreeMap<String, StageReceipt>,
    // 无法从旧台账还原归属的计数不能被任意成员的撤回扣掉。
    legacy_blockers: u32,
    cleared_through: BTreeMap<String, u32>,
    /// 已投影到移交清单的宿主来源行；只替换这些行，不按 F 编号删除历史文字。
    #[serde(default)]
    final_only_projection: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StageReceipt {
    source: ReviewDeliverySource,
    delivery: ReviewerDeliveryData,
    rebuttal: bool,
}

#[derive(Default)]
struct Member {
    findings: BTreeMap<String, ReviewFinding>,
    origins: BTreeMap<String, String>,
    withdrawn: BTreeSet<String>,
    latest_run: String,
    latest_source: Option<ReviewDeliverySource>,
}

fn clip(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn task_key(source: &ReviewDeliverySource) -> String {
    serde_json::to_string(&(&source.batch_id, &source.task_id)).expect("string identity serializes")
}

fn is_blocking(finding: &ReviewFinding) -> bool {
    finding.severity.eq_ignore_ascii_case("blocking")
        && !finding.finality.eq_ignore_ascii_case("final_only")
}

impl StageReviewState {
    fn view(&self) -> (u32, Option<String>, Vec<String>) {
        let mut view = self.reduce(false, &mut Vec::new());
        if !self.cleared_through.is_empty() {
            // 兼容旧清账快照，不能丢掉跨阶段移交。
            view.2 = self.reduce(true, &mut Vec::new()).2;
        }
        view
    }

    fn members(&self, include_cleared: bool) -> BTreeMap<String, Member> {
        let mut history: Vec<_> = self.receipts.iter().collect();
        history.sort_by(|a, b| a.1.source.cmp(&b.1.source).then(a.0.cmp(b.0)));
        let mut members: BTreeMap<String, Member> = BTreeMap::new();

        for (run, receipt) in history {
            let key = task_key(&receipt.source);
            if !include_cleared && self
                .cleared_through
                .get(&key)
                .is_some_and(|attempt| *attempt >= receipt.source.attempt_id)
            {
                continue;
            }
            let member = members.entry(key).or_default();
            member.latest_run = run.clone();
            member.latest_source = Some(receipt.source.clone());
            let mut withdrawn: BTreeSet<_> = receipt
                .delivery
                .withdrawn_findings
                .iter()
                .cloned()
                .collect();
            withdrawn.extend(
                receipt
                    .delivery
                    .objection_verdicts
                    .iter()
                    .filter(|v| {
                        v.verdict.eq_ignore_ascii_case("withdraw")
                            || v.verdict.eq_ignore_ascii_case("withdrawn")
                    })
                    .map(|v| v.finding_id.clone()),
            );
            for id in &withdrawn {
                member.withdrawn.insert(id.clone());
                member.findings.remove(id);
                member.origins.remove(id);
            }
            for (index, finding) in receipt.delivery.findings.iter().enumerate() {
                if withdrawn.contains(&finding.id) {
                    continue;
                }
                let id = if finding.id.is_empty() {
                    format!("{run}:anonymous:{index}")
                } else {
                    finding.id.clone()
                };
                member.withdrawn.remove(&id);
                member.origins.insert(id.clone(), run.clone());
                member.findings.insert(id, finding.clone());
            }
        }
        members
    }

    fn reduce(&self, include_cleared: bool, open_findings: &mut Vec<(String, String, String, String)>) -> (u32, Option<String>, Vec<String>) {
        let members = self.members(include_cleared);
        let mut final_only = BTreeSet::new();
        let mut count = self.legacy_blockers;
        let mut source = None;
        for (key, member) in members {
            let Some(owner) = &member.latest_source else { continue };
            for (id, finding) in &member.findings {
                if !finding.severity.eq_ignore_ascii_case("blocking") { continue; }
                let arbitrated = self.arbitrated.get(&key).and_then(|ids| ids.get(id)) == Some(&member.latest_run);
                if is_blocking(finding) && !arbitrated {
                    open_findings.push((key.clone(), member.latest_run.clone(), id.clone(), finding.display_line()));
                    count += 1;
                    source = Some(member.latest_run.clone());
                } else {
                    let kind = if arbitrated { "人工仲裁移交终审" } else { "阶段审查移交" };
                    final_only.insert(format!(
                        "【{kind}】[批次 {} / 审查任务 {} / 回执 {}] {}",
                        owner.batch_id.as_deref().unwrap_or("来源未知"), owner.task_id,
                        member.latest_run, finding.display_line(),
                    ));
                }
            }
        }
        (count, source, final_only.into_iter().collect())
    }

    fn clear(&mut self) {
        for receipt in self.receipts.values() {
            self.cleared_through
                .entry(task_key(&receipt.source))
                .and_modify(|attempt| *attempt = (*attempt).max(receipt.source.attempt_id))
                .or_insert(receipt.source.attempt_id);
        }
        self.legacy_blockers = 0;
    }
}

impl AgentCheckpoint {
    pub(crate) fn apply_stage_arbitration_reply(&mut self, reply: &str) -> Option<usize> {
        let request = self.stage_arbitration.as_ref()?;
        let approved = reply.trim_end().ends_with(&format!("<!--stage-review-approval:{}-->", request.id));
        if !approved && !matches!(reply.trim(), "【阶段仲裁】不批准继续修复。" | "【阶段仲裁】保留原记录。") {
            return None;
        }
        let request = self.stage_arbitration.take().unwrap();
        Some(if approved { self.defer_arbitrated_findings(&request.findings) } else { 0 })
    }

    pub(crate) fn hydrate_stage_arbitration_findings(&mut self, db: &DbState) {
        if self.stage_review_state.is_none() {
            if let Some(run) = self.stage_review_resume_hint(db) {
                let source = ReviewDeliverySource::from_run(db, &run);
                self.stage_review_state = Some(self.hydrate_stage_review_state(db, "", &source));
            }
        }
    }

    pub(crate) fn has_stage_member(&self, source: &ReviewDeliverySource) -> bool {
        self.stage_review_state.as_ref().is_some_and(|state| state.receipts.values()
            .any(|receipt| receipt.source.same_task(source)))
    }

    pub(crate) fn stage_arbitration_findings(&self) -> Vec<(String, String, String, String)> {
        let mut findings = Vec::new();
        if let Some(state) = &self.stage_review_state {
            state.reduce(false, &mut findings);
        }
        findings
    }

    pub(crate) fn defer_arbitrated_findings(&mut self, approved: &[(String, String, String, String)]) -> usize {
        let current = self.stage_arbitration_findings();
        let Some(state) = self.stage_review_state.as_mut() else { return 0 };
        let mut applied = 0;
        for (member, run, id, _) in current.iter().filter(|finding| approved.contains(finding)) {
            state.arbitrated.entry(member.clone()).or_default().insert(id.clone(), run.clone());
            applied += 1;
        }
        let (count, source, final_only) = state.view();
        self.stage_review_blockers_open = count;
        self.stage_review_blocker_source_run_id = source;
        self.stage_review_final_only.retain(|line| !state.final_only_projection.contains(line));
        state.final_only_projection = final_only.iter().cloned().collect();
        self.stage_review_final_only.extend(final_only);
        applied
    }

    /// 仅旧检查点首次遇到后续回执时尝试收养同批已消费的有效历史。
    fn hydrate_stage_review_state(
        &self,
        db: &DbState,
        incoming: &str,
        source: &ReviewDeliverySource,
    ) -> StageReviewState {
        let mut state = StageReviewState::default();
        if self.stage_review_blockers_open == 0 {
            return state;
        }
        let batch = self
            .stage_review_batch_id
            .as_ref()
            .or(source.batch_id.as_ref());
        let rows: Vec<(String, String, String)> =
            db.0.lock()
                .ok()
                .and_then(|conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, COALESCE(purpose,''), result_json FROM agent_child_runs
                 WHERE batch_id=?1 AND id!=?2 AND consumed_at IS NOT NULL AND status='succeeded'
                   AND error_kind IS NULL AND result_json IS NOT NULL
                   AND purpose IN ('stage_review','rebuttal')",
                        )
                        .ok()?;
                    let values = stmt
                        .query_map(rusqlite::params![batch, incoming], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        })
                        .ok()?;
                    Some(values.flatten().collect())
                })
                .unwrap_or_default();
        for (run, purpose, raw) in rows {
            if let Ok(delivery) = serde_json::from_str::<ReviewerDeliveryData>(&raw) {
                state.receipts.insert(
                    run.clone(),
                    StageReceipt {
                        source: ReviewDeliverySource::from_run(db, &run),
                        delivery,
                        rebuttal: purpose == "rebuttal",
                    },
                );
            }
        }
        let known = state.view().0;
        if known > self.stage_review_blockers_open {
            // 旧版本可能已有人工裁决/清账；不能根据原始历史恢复被解除的阻塞。
            state.clear();
            state.legacy_blockers = self.stage_review_blockers_open;
        } else {
            state.legacy_blockers = self.stage_review_blockers_open - known;
        }
        state
    }

    pub(crate) fn record_stage_review_receipt(
        &mut self,
        db: &DbState,
        receipt: &crate::agent::protocol::DeliveryReceipt,
        rebuttal: bool,
    ) -> String {
        let source = ReviewDeliverySource::from_run(db, &receipt.child_run_id);
        if self.stage_review_state.is_none() {
            self.stage_review_state =
                Some(self.hydrate_stage_review_state(db, &receipt.child_run_id, &source));
        }
        let state = self.stage_review_state.as_mut().unwrap();
        const LEGACY_CARRY: &str = "【历史移交参考，来源未逐项绑定】";
        let mut legacy_carry = false;
        self.stage_review_final_only.retain(|line| !state.final_only_projection.contains(line));
        for line in &mut self.stage_review_final_only {
            legacy_carry = true;
            if !line.starts_with(LEGACY_CARRY) {
                *line = format!("{LEGACY_CARRY}{line}");
            }
        }
        if let Some(delivery) = receipt.as_reviewer_delivery() {
            state
                .receipts
                .entry(receipt.child_run_id.clone())
                .or_insert(StageReceipt {
                    source,
                    delivery,
                    rebuttal,
                });
        }
        let (count, source_run, final_only) = state.view();
        self.stage_review_blockers_open = count;
        self.stage_review_blocker_source_run_id = source_run.or_else(|| {
            (state.legacy_blockers > 0)
                .then(|| self.stage_review_blocker_source_run_id.clone())
                .flatten()
        });
        state.final_only_projection = final_only.iter().cloned().collect();
        self.stage_review_final_only.extend(final_only);
        let carry_note = if legacy_carry {
            "\n旧移交文字缺少逐项来源绑定，已保留为历史参考，未按 F 编号自动删除；终审请结合当前回执核对。"
        } else { "" };
        if state.legacy_blockers > 0 {
            format!("\n旧阶段审查中有 {} 条阻塞的来源尚无法完整还原，本次未按撤回条数扣减这些旧项；可回查原审查或请求人工处理。{}", state.legacy_blockers, carry_note)
        } else {
            carry_note.into()
        }
    }

    /// 续跑不复用旧派发任务，但终审核对已收到的阶段发现仍需模型和角色来源。
    pub(super) fn retain_delivered_stage_dispatches(&mut self) {
        let state = self.stage_review_state.as_ref();
        self.reviewer_dispatches.retain(|run, _| state.is_some_and(|s| s.receipts.contains_key(run)));
    }

    /// 旧批次留下的待核验问题不占用新批次的故障退款。旧快照无法确定归属时保留原计数。
    pub(super) fn stage_batch_without_delivery(&self) -> bool {
        let Some(state) = &self.stage_review_state else {
            return self.stage_review_blockers_open == 0;
        };
        state.legacy_blockers == 0 && !state.receipts.values().any(|receipt| {
            !receipt.rebuttal && receipt.source.batch_id == self.stage_review_batch_id
        })
    }

    /// 用户只看仍待核验的问题。旧移交文本可能含内部标识和证据，不能原样展示。
    pub(crate) fn stage_issue_summaries(&self) -> (usize, Vec<String>) {
        let count = self.stage_review_blockers_open as usize + self.stage_review_final_only.len();
        let mut lines = Vec::new();
        if count == 0 {
            return (0, lines);
        }
        if let Some(state) = &self.stage_review_state {
            // 与终审共用撤回、降级后的视图。人工移交和 final_only 项仍待独立核验。
            for member in state.members(false).into_values() {
                for finding in member.findings.into_values() {
                    if !finding.severity.eq_ignore_ascii_case("blocking") {
                        continue;
                    }
                    let Some(text) = [finding.why, finding.current, finding.suggestion]
                        .into_iter().find(|s| !s.trim().is_empty()) else { continue };
                    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    lines.push(clip(&text, 160));
                }
            }
        }
        let missing = count.saturating_sub(lines.len());
        if missing > 0 {
            lines.push(format!("有 {missing} 项问题暂无摘要，仍需核验。"));
        }
        (count, lines)
    }

    /// 投递早于父检查点落账。须有同一批次、同一逻辑成员的有效落账回执；
    /// 技术失败可由该成员的备用尝试补齐，对质不单独计人。
    pub(crate) fn stage_input_applied(&self, db: &DbState, batch: &str, expected: usize) -> Option<bool> {
        let receipts = &self.stage_review_state.as_ref()?.receipts;
        let conn = db.reader().ok()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, task_id, status, applied_at, error_kind, purpose
             FROM agent_child_runs WHERE batch_id=?1",
            )
            .ok()?;
        let mut rows = stmt.query([batch]).ok()?;
        let mut members = BTreeSet::new();
        let mut delivered = BTreeSet::new();
        while let Some(row) = rows.next().ok()? {
            let run: String = row.get(0).ok()?;
            let task: String = row.get(1).ok()?;
            let status: String = row.get(2).ok()?;
            let applied: String = row.get(3).ok()?;
            if applied.is_empty() || matches!(status.as_str(), "queued" | "running") {
                return Some(false);
            }
            if row.get::<_, String>(5).ok()? != "stage_review" {
                continue;
            }
            members.insert(task.clone());
            if status == "succeeded"
                && row.get::<_, Option<String>>(4).ok()?.is_none()
                && receipts.get(&run).is_some_and(|r| {
                    !r.rebuttal && r.source.task_id == task && r.source.batch_id.as_deref() == Some(batch)
                })
            {
                delivered.insert(task);
            }
        }
        Some(members.len() == expected && members == delivered)
    }

    /// 复用仲裁和终审的有效投影，跨批次保留待核验项。只提供索引，不改裁决。
    pub(crate) fn stage_recheck_index(&self) -> String {
        let lines = self.stage_review_lines(true);
        if lines.is_empty() {
            return String::new();
        }
        format!(
            "阶段待核验 {} 项，移交终审 {} 项。按回执 read_child_result(child_run_id) 回查。\n{}",
            self.stage_review_blockers_open,
            self.stage_review_final_only.len(),
            lines.join("\n")
        )
    }

    /// 复用回执历史生成终审材料。旧快照只有计数时披露缺口，不虚构问题或认定已解决。
    pub(crate) fn stage_handoff(&self) -> Vec<String> {
        self.stage_review_lines(false)
    }

    fn stage_review_lines(&self, compact: bool) -> Vec<String> {
        let mut lines = self.stage_review_final_only.clone();
        let mut pending = Vec::new();
        let mut identified = 0;
        if let Some(state) = &self.stage_review_state {
            // 仅替换宿主生成的摘要，保留无法定位来源的历史文字。
            lines.retain(|line| !state.final_only_projection.contains(line));
            for (key, member) in state.members(true) {
                for (id, finding) in member.findings {
                    if !finding.severity.eq_ignore_ascii_case("blocking") {
                        continue;
                    }
                    let run = &member.origins[&id];
                    let arbitrated = state.arbitrated.get(&key).and_then(|ids| ids.get(&id)) == Some(&member.latest_run);
                    let kind = if arbitrated {
                        "人工仲裁移交终审"
                    } else if !is_blocking(&finding) {
                        "阶段审查移交"
                    } else {
                        // 旧快照清账只保留跨阶段移交，不能复活已清除的普通阻塞。
                        if state.cleared_through.get(&key).is_some_and(|attempt|
                            *attempt >= state.receipts[run].source.attempt_id) {
                            continue;
                        }
                        identified += 1;
                        "阶段待核验"
                    };
                    if compact {
                        // 后一次对质可能只回答了其他问题。回查指向仍生效的原始发现。
                        let text = [&finding.why, &finding.current, &finding.suggestion].into_iter()
                            .find(|s| !s.trim().is_empty()).map(String::as_str).unwrap_or("");
                        let line = format!("【{kind}】回执 {run} · {} · {} {}",
                            clip(&id, 48), clip(&finding.location, 60), clip(text, 120));
                        if !arbitrated && is_blocking(&finding) {
                            pending.push(line);
                        } else {
                            lines.push(line);
                        }
                        continue;
                    }
                    let delivery = &state.receipts[run].delivery;
                    let mut detail = serde_json::json!({
                        "finding": finding,
                        "evidence_refs": delivery.evidence_refs,
                        "missing_evidence": delivery.missing_evidence,
                        "latest_verdicts": state.receipts[&member.latest_run].delivery.objection_verdicts,
                    });
                    if let Some(snapshot) = self.reviewer_dispatches.get(run) {
                        detail["model"] = serde_json::json!(snapshot.model);
                        detail["role"] = snapshot.params["role"].clone();
                    }
                    lines.push(format!("【{kind}】[批次/任务 {key} · 回执 {run} · {id} · 最新 {}] {detail}", member.latest_run));
                }
            }
        }
        let unknown = self.stage_review_blockers_open.saturating_sub(identified);
        if unknown > 0 {
            lines.push(format!("旧阶段审查有 {unknown} 项重大问题待核验，详情未完整恢复，来源回执 {}。",
                self.stage_review_blocker_source_run_id.as_deref().unwrap_or("未知")));
        }
        if compact {
            pending.extend(lines.iter().map(|s| clip(s, 260)));
            return pending;
        }
        lines
    }
}

impl AgentCheckpoint {
    /// Only a reviewer can decide if a later edit actually fixed an issue.
    /// Use the same task/attempt reduction as the gate, even after a batch reset.
    pub(crate) fn review_followup(
        &self,
        context: &crate::agent::context::SandwichContext,
    ) -> Option<String> {
        let mut rows = Vec::new();
        let baseline = if let Some(batch) = self.stage_review_batch_id.as_ref() {
            if let Some(state) = &self.stage_review_state {
                for (key, member) in state.members(true) {
                    if member
                        .latest_source
                        .as_ref()
                        .and_then(|s| s.batch_id.as_ref())
                        != Some(batch)
                    {
                        continue;
                    }
                    rows.push(format!("上批审查 {}", member.latest_run));
                    for id in &member.withdrawn {
                        rows.push(format!("[{id}] 已撤回"));
                    }
                    for (id, f) in &member.findings {
                        let status = if state.arbitrated.get(&key).and_then(|items| items.get(id))
                            == Some(&member.latest_run)
                        {
                            "人工移交终审"
                        } else if f.finality.eq_ignore_ascii_case("final_only") {
                            "留待终审核对"
                        } else {
                            "按当前证据复核"
                        };
                        let detail = [&f.current, &f.why, &f.suggestion]
                            .into_iter().find(|s| !s.is_empty()).map(String::as_str).unwrap_or("");
                        rows.push(format!(
                            "[{id} {} · {status}] {} {}",
                            f.severity,
                            clip(&f.location, 70),
                            clip(detail, 90)
                        ));
                    }
                }
            }
            self.stage_review_baseline_side_effects as usize
        } else {
            for (source, f) in self.current_review_finding_states() {
                let status = self
                    .review_finding_todos
                    .iter()
                    .find_map(|(id, binding)| {
                        if !source.same_task(&binding.source) || binding.finding_id != f.id {
                            return None;
                        }
                        context
                            .todo_list
                            .iter()
                            .find(|t| t.id == *id && t.description == binding.description)
                            .map(|t| format!("待办 {} {}", t.id, t.status))
                    })
                    .unwrap_or_else(|| "未关联待办".into());
                rows.push(format!(
                    "方案审查 {} · {} · {} {}",
                    source.task_id, f.severity, status,
                    clip(&f.display_line(), 130)
                ));
            }
            context.inherited_side_effects_count
        };
        if rows.is_empty() {
            return None;
        }
        let changes = context.side_effects.iter()
            .skip(baseline.max(context.inherited_side_effects_count));
        let count = changes.len();
        let mut locations = changes.rev().take(4).map(|effect| {
            let target = if effect.affected_paths.is_empty() {
                effect.description.clone()
            } else {
                effect.affected_paths.join(", ")
            };
            format!("step_{} {} {}", effect.step_id, effect.tool, clip(&target, 100))
        });
        let since = if self.stage_review_batch_id.is_some() {
            "上批派发后"
        } else {
            "本轮"
        };
        let mut lines = vec![
            "【复核线索】结合新证据说明旧问题的变化，仍成立时保留依据。写入和待办状态不证明已修复。".to_owned(),
            format!("{since}新增变更记录 {count} 条"),
        ];
        if let Some(last) = locations.next() {
            lines.push(format!("最近一条 {last}"));
        }
        lines.extend(rows);
        if count > 1 {
            lines.push("其他近期变更节选".to_owned());
            lines.extend(locations);
        }
        Some(clip(&lines.join("\n"), 1800))
    }
}
