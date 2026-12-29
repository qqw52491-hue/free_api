//! 子任务交付回执统一 reducer（单一事实源）。
//!
//! 三条消费通道——主循环自动注入（poll_completed_delivery_receipts）、
//! wait_jobs 手动收取、通用后台信箱（poll_pending_inbox）——都把传输层结果
//! 归一为 DeliveryReceipt 后汇聚到这里。checkpoint 状态变更、审查者故障转移、
//! 预算退款记账、模型可见投影只在本文件出现一次，杜绝通道间语义漂移
//! （此前 wait_jobs 内联重写了阶段审查处理，且自动注入路径漏掉
//! 齐套屏障的 expected-id 替换，曾因通道分叉造成死锁级 bug）。

use crate::agent::checkpoint::{AgentCheckpoint, AppliedReceipt};
use crate::agent::context::SandwichContext;
use crate::agent::protocol::DeliveryReceipt;
use crate::agent::types::ChildErrorKind;
use crate::db::DbState;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::path::Path;
use tauri::AppHandle;
use tokio::sync::watch;

/// reducer 运行环境：派发/故障转移所需依赖打包
pub(crate) struct ReceiptEnv<'a> {
    pub app: Option<&'a AppHandle>,
    pub db: &'a DbState,
    pub parent_run_id: &'a str,
    pub session_id: &'a str,
    pub workspace_dir: &'a Path,
    pub interrupt_rx: watch::Receiver<u64>,
    pub reviewer_backup_model: &'a str,
}

/// reducer 输出：checkpoint 状态变更已就地完成，这里只承载外部可见效果。
#[derive(Debug, Default)]
pub(crate) struct ReceiptEffects {
    pub application_deferred: bool,
    /// 给模型看的完整注入块（含标题横幅，投影已按类型收敛）
    pub model_text: String,
    /// 仅在完整反馈先于首次请求被归档时使用，优先保留交接内容而非标题和成本。
    handoff_excerpt: Option<String>,
    /// 触发了审查者故障转移重派（新子任务 run_id）——旧回执结论已被取代
    pub redispatched_to: Option<String>,
    /// 阶段审查 infra 失败待结算标记：调用方在批循环结束后统一调用
    /// checkpoint.settle_stage_review_refund()（逐条结算会误判在途）
    pub stage_refund_pending: bool,
    /// 需广播到前端的 UI 通知（如 Tech Lead 定稿）
    pub ui_notices: Vec<String>,
    /// 交付契约违规：消费端裁决降级的 error_kind 值（contract_violation:...）。
    /// 调用方在提交点把它回写到台账 status/error_kind，与 applied_at 同事务落账。
    pub contract_violation: Option<String>,
}

impl ReceiptEffects {
    /// Stage one visible message before making this receipt eligible for the atomic checkpoint commit.
    pub(crate) fn deliver(
        &self,
        context: &mut SandwichContext,
        receipt: &DeliveryReceipt,
    ) -> Option<AppliedReceipt> {
        let status = if self.contract_violation.is_some() {
            "invalid_output"
        } else {
            &receipt.status
        };
        context.add_child_feedback(
            &receipt_feedback(&receipt.child_run_id, status, &self.model_text, self.application_deferred),
            &receipt.child_run_id, &receipt.kind, status,
            self.handoff_excerpt.as_deref().unwrap_or(&self.model_text), self.application_deferred,
        );
        (!self.application_deferred).then(|| AppliedReceipt {
            run_id: receipt.child_run_id.clone(),
            verdict: self
                .contract_violation
                .as_ref()
                .map(|error| ("invalid_output".to_string(), error.clone())),
        })
    }
}

fn receipt_feedback(id: &str, status: &str, text: &str, deferred: bool) -> String {
    const PREVIEW_LIMIT: usize = 3000;
    let total = text.chars().count();
    let metadata = json!({
        "child_run_id": id,
        "execution_status": status,
        "application_deferred": deferred,
        "preview_truncated": total > PREVIEW_LIMIT,
        "read_full": {
            "tool": "child_task",
            "action": "read_agent_result",
            "params": {"child_run_id": id, "view": "result"},
        },
    });
    if total <= PREVIEW_LIMIT {
        return format!("【子任务回执】\n{metadata}\n{text}");
    }
    // Truncate each body independently and keep identity and the read pointer outside the preview.
    let head: String = text.chars().take(1800).collect();
    let tail: String = text.chars().skip(total - 1100).collect();
    format!("【子任务回执】\n{metadata}\n{head}\n[中间正文已节选]\n{tail}")
}

fn task_handoff_text(body: &Value) -> String {
    let Some(summary) = body["delivery"]["summary"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return crate::agent::child_task::projection(body);
    };
    // Project only the receipt. Preserve the stored result for explicit reads.
    let preview: String = summary.chars().take(500).collect();
    let mut rest = body.clone();
    let delivery = rest["delivery"].as_object_mut().expect("summary belongs to delivery");
    delivery.remove("summary");
    if let Some(suffix) = delivery.get("output").and_then(Value::as_str)
        .and_then(|s| s.trim_start().strip_prefix(summary))
    {
        let suffix = suffix.to_owned();
        delivery.remove("output");
        if !suffix.trim().is_empty() {
            delivery.insert("output_after_summary".into(), json!(suffix));
        }
    }
    if preview.len() < summary.len() {
        delivery.insert("summary_continuation".into(), json!(&summary[preview.len()..]));
    }
    if rest["host_error"].as_str() == Some(summary) {
        if let Some(fields) = rest.as_object_mut() {
            fields.remove("host_error");
        }
    }
    format!("交接摘要：{preview}\n{}", crate::agent::child_task::projection(&rest))
}

/// Quote the reviewer's own structured fields. Batch decisions, withdrawals and
/// approval still belong to the reducer, never to this bounded display excerpt.
fn review_excerpt(receipt: &DeliveryReceipt, stage: &str) -> Option<String> {
    if !receipt.is_success() {
        return None;
    }
    let review = receipt.as_reviewer_delivery()?;
    let verdict = review.get_extra_str("decision")
        .or(review.routing.as_deref()).unwrap_or(&review.confidence);
    let detail = if let Some(objection) = review.objection_verdicts.first() {
        format!("{} {} {}", objection.finding_id, objection.verdict, objection.reason)
    } else if !review.withdrawn_findings.is_empty() {
        format!("撤回 {}", review.withdrawn_findings.join(", "))
    } else {
        review.findings.first().map(|finding| finding.display_line()).unwrap_or_default()
    };
    Some(format!("{stage}成员意见 {verdict} {detail}"))
}

/// Explicit child_task collections use the same visible handoff as automatic pickup.
pub(crate) fn collect_task(
    db: &DbState,
    session: &str,
    id: &str,
    checkpoint: &mut AgentCheckpoint,
    context: &mut SandwichContext,
) -> Result<bool, String> {
    collect_task_result(db, session, id, checkpoint, context, false)
}

/// For an explicit result read, the ordinary tool step carries the requested text.
/// Persist a recovery pointer with the import in case execution stops before that step.
pub(crate) fn collect_task_result(
    db: &DbState,
    session: &str,
    id: &str,
    checkpoint: &mut AgentCheckpoint,
    context: &mut SandwichContext,
    explicit_read: bool,
) -> Result<bool, String> {
    let already_applied = db
        .writer()?
        .query_row(
            "SELECT NULLIF(applied_at,'') FROM agent_child_runs
             WHERE id=?1 AND parent_session_id=?2 AND kind='task'
               AND status NOT IN ('queued','running') AND result_json IS NOT NULL",
            rusqlite::params![id, session],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some(already_applied) = already_applied else {
        return Ok(false);
    };
    if already_applied.is_none() {
        let body = crate::agent::child_task::result(db, session, id)?;
        let mut candidate = context.clone();
        crate::agent::child_task::import_effects(db, id, checkpoint.step_id, &mut candidate)?;
        let text = if explicit_read {
            "子任务已回收，正文见本次 result 返回值，也可按 child_run_id 再次读取。".to_owned()
        } else {
            task_handoff_text(&body)
        };
        let status = body["execution_status"].as_str().unwrap_or("unknown");
        candidate.add_child_feedback(
            &receipt_feedback(id, status, &text, false), id, "task", status, &text, false,
        );
        crate::agent::checkpoint::save_checkpoint_and_consume(
            db,
            checkpoint,
            &candidate,
            &[AppliedReceipt {
                run_id: id.into(),
                verdict: None,
            }],
        )?;
        *context = candidate;
    }
    Ok(true)
}

/// 交付契约运行时校验（三条通道汇合后的唯一关口）：
/// run 台账落库的 contract_schema 存在且交付为成功态时，校验 payload 满足
/// 扩展字段约束（必填字段/类型/枚举值/闭集白名单）；违规就地降级为
/// invalid_output，后续走既有的非法输出失败语义（reviewer→记账+可故障转移，
/// 阶段审查→未审不耗预算）。此前 custom_schema 只在派发时渲染进提示词，
/// 没有任何运行期校验。
fn enforce_delivery_contract(db: &DbState, receipt: &mut DeliveryReceipt) {
    if !receipt.is_success() {
        return;
    }
    let schema_json: Option<String> = db
        .0
        .lock()
        .ok()
        .and_then(|conn| {
            conn.query_row(
                "SELECT contract_schema FROM agent_child_runs WHERE id = ?1",
                rusqlite::params![receipt.child_run_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
        });
    let Some(schema_json) = schema_json else { return };
    let Ok(mut schema) =
        serde_json::from_str::<crate::agent::protocol::ContractSchema>(&schema_json)
    else {
        return;
    };
    // 旧审查台账可能仍要求 consumer_verdicts；仅在内存中过滤这项已退出义务。
    if matches!(receipt.kind.as_str(), "review" | "reviewer") {
        crate::agent::child_reviewer::retire_consumer_schema(&mut schema);
    }
    if schema.is_empty() {
        return;
    }
    if let Err(err) = receipt.validate_against_schema(&schema) {
        receipt.status = "invalid_output".to_string();
        receipt.error_kind =
            Some(crate::agent::types::ChildErrorKind::ContractViolation(err).db_value());
    }
}

/// 消费一张子任务交付回执：checkpoint 状态变更 + 有界模型投影。
/// 调用方职责：逐份投递、批后调用 settle_stage_review_refund、广播 ui_notices。
pub(crate) async fn reduce_child_receipt(
    env: &ReceiptEnv<'_>,
    checkpoint: &mut AgentCheckpoint,
    context: &mut SandwichContext,
    receipt: &DeliveryReceipt,
) -> ReceiptEffects {
    if receipt.kind == "task" {
        let result = crate::agent::child_task::result(env.db, env.session_id, &receipt.child_run_id)
            .and_then(|body| {
                crate::agent::child_task::import_effects(
                    env.db, &receipt.child_run_id, checkpoint.step_id, context,
                )?;
                Ok(body)
            });
        return match result {
            Ok(body) => ReceiptEffects { model_text: task_handoff_text(&body), ..Default::default() },
            Err(error) => ReceiptEffects {
                model_text: format!(
                    "子任务 {} 的实际副作用导入失败：{error}；回执尚未核销。",
                    receipt.child_run_id
                ),
                application_deferred: true,
                ..Default::default()
            },
        }
    }
    // ── 交付契约运行时校验（所有种类统一）：违规转 invalid_output ──
    let mut receipt_owned = receipt.clone();
    enforce_delivery_contract(env.db, &mut receipt_owned);
    // 降级发生的判据：原本成功 → 违规后 invalid_output。裁决随提交点回写台账。
    let contract_violation = if receipt.is_success()
        && receipt_owned.status == "invalid_output"
    {
        receipt_owned.error_kind.clone()
    } else {
        None
    };
    let receipt = &receipt_owned;

    let raw = receipt.raw_text.clone().unwrap_or_else(|| serde_json::to_string(receipt).unwrap_or_default());
    crate::agent::work_history::record_async_result(env.db, env.session_id, &receipt.child_run_id, &receipt.status, &raw);

    if receipt.purpose.as_deref() == Some("ad_hoc") {
        let findings = receipt.findings();
        let raw_excerpt: String = raw.chars().take(4000).collect();
        let truncated = raw.chars().count() > raw_excerpt.chars().count();
        let withdrawal_note = if receipt.as_reviewer_delivery().is_some_and(|delivery| {
            !delivery.withdrawn_findings.is_empty() || !delivery.objection_verdicts.is_empty()
        }) {
            "\n这是独立审查；其中的撤回或维持不改变正式审查门禁。要核销原异议，请用 resume_child 续接原正式审查，而不是把本次意见呈报为已放行。"
        } else {
            ""
        };
        return ReceiptEffects {
            handoff_excerpt: review_excerpt(receipt, "主动审查"),
            model_text: format!("【主动审查结果 (child_run_id: {})】状态：{}；结论：{}\n发现：{}\n原始结果{}：{}{}\n可用 child_task.read_agent_result 按任务 ID 分页回查完整结果。",
                receipt.child_run_id, receipt.status, receipt.confidence(),
                if findings.is_empty() { "（无）".to_string() } else { format_findings(&findings) },
                if truncated { "（节选）" } else { "" }, raw_excerpt, withdrawal_note),
            contract_violation,
            ..Default::default()
        };
    }

    let source = crate::agent::checkpoint::ReviewDeliverySource::from_run(env.db, &receipt.child_run_id);
    if matches!(receipt.kind.as_str(), "review" | "reviewer")
        && (checkpoint.plan_review_batch_id.is_some() || source.batch_id.is_some())
        && !checkpoint.is_stage_review_target(env.db, &receipt.child_run_id)
        && !checkpoint.run_belongs_to_plan_batch(env.db, &receipt.child_run_id)
    {
        return ReceiptEffects { model_text: format!("审查回执 {} 属于其他批次，已保留历史，不更新当前方案或待办。", receipt.child_run_id),
            contract_violation, ..Default::default() };
    }

    // 请求/超时/无效结构是审查通道失败，不是“方案不通过”。
    // 先尝试显式备用，再交给批次聚合；单成员不可用不能提前终止父任务或取消其他成员。
    let mut channel_failure_notice = None;
    let kind = receipt.error_kind.as_deref().map(ChildErrorKind::parse);
    let channel_failed = receipt.kind == "review" && !receipt.is_success()
        && kind.as_ref().is_some_and(|k| k.is_failover_eligible()
            || matches!(k, ChildErrorKind::ContractViolation(_)));
    if channel_failed {
        let failover = crate::agent::main_loop::try_plan_reviewer_failover(env.app, env.db,
            env.parent_run_id, env.session_id, env.workspace_dir, checkpoint,
            env.interrupt_rx.clone(), env.reviewer_backup_model, kind.as_ref().unwrap(),
            Some(&receipt.child_run_id)).await;
        match failover {
            Ok(Some(new_id)) => return ReceiptEffects {
                model_text: format!("审查通道失败（{}）；仅改用用户配置的备用重派 child_run_id={}。没有批准方案。", receipt.child_run_id, new_id),
                redispatched_to: Some(new_id), contract_violation, ..Default::default()
            },
            other => {
                let backup_note: String = match other {
                    Err(error) => {
                        eprintln!("[child-reviewer {}] 备用派发失败：{}", receipt.child_run_id, error);
                        "已配置备用，但未能启动备用审查；详情已留在诊断记录".into()
                    }
                    _ if env.reviewer_backup_model.trim().is_empty() => "未配置审查备用模型".into(),
                    _ => "配置的备用已失败或与当前模型相同，不再重派".into(),
                };
                let cause = match kind.as_ref().unwrap() {
                    ChildErrorKind::InvalidOutput => "审查输出经补正后仍未形成有效结果",
                    ChildErrorKind::ContractViolation(_) => "收到的审查结果缺少契约要求的字段或字段类型不符",
                    ChildErrorKind::Timeout => "等待审查响应超时，未取得有效结论",
                    _ => "审查请求或响应传输失败，未取得有效结论",
                };
                // 故障只属于这一成员，不写 pending_task_failure。有效结论、在途成员和
                // 全部不可用由既有批次门统一判断；没有有效结论时保留人工处理出口。
                channel_failure_notice = Some(format!(
                    "审查成员 {} 本次不可用：{}；{}。该故障不计为否决，也不计为批准，不取消其他在途成员。批次收束后按剩余有效结论判断：至少一位有效通过且没有有效阻塞/待修订裁决即可继续；全部不可用时可重试、换模型，或通过 ask_human 请用户决定。",
                    receipt.child_run_id, cause, backup_note));
            }
        }
    }

    // ── 阶段审查/对质回执：独立语义（不占方案审查预算，infra 失败视为未审）──
    // 归属判定由台账 purpose/batch_id 推导（含已交付成员——对质目标是交付过的审查员）
    if checkpoint.is_stage_review_target(env.db, &receipt.child_run_id) {
        let mut outcome =
            crate::agent::stage_review::apply_stage_receipt(checkpoint, env.db, receipt, None);
        if checkpoint.stage_review_budget_used >= crate::agent::checkpoint::MAX_STAGE_REVIEWS {
            outcome.note.push_str(&review_cost_notice(env, checkpoint, true));
        }
        return ReceiptEffects {
            handoff_excerpt: review_excerpt(receipt, "阶段审查"),
            model_text: format!(
                "【📋 阶段审查 (child_run_id: {})】\n{}{}",
                receipt.child_run_id, outcome.note,
                channel_failure_notice.as_ref().map(|note| format!("\n{note}")).unwrap_or_default()
            ),
            stage_refund_pending: outcome.refund_pending,
            contract_violation,
            ..Default::default()
        };
    }

    let mut effects = ReceiptEffects {
        contract_violation,
        ..Default::default()
    };
    match receipt.kind.as_str() {
        "writer" => {
            let mut writer_res = receipt.as_writer_result();
            if let Some(ref mut wr) = writer_res {
                effects.handoff_excerpt = wr.findings.first().cloned();
                // 消费回执的瞬间现算主工作区指纹，闭合 TOCTOU 竞争窗口
                let git_available =
                    crate::agent::child_writer::is_git_available(env.workspace_dir).await;
                crate::agent::child_writer::refresh_file_conflicts(
                    &mut wr.changed_files,
                    env.workspace_dir,
                    git_available,
                )
                .await;
                effects.model_text = format!(
                    "【🛠️ 写入工兵已完成 (child_run_id: {})】\n{}",
                    wr.child_run_id,
                    crate::agent::child_writer::writer_result_model_view(wr)
                );
            } else {
                effects.model_text = format!(
                    "【🛠️ 写入工兵已完成 (child_run_id: {})】\n结论: {}\n发现:\n- {}",
                    receipt.child_run_id,
                    receipt.confidence(),
                    format_findings(&receipt.findings())
                );
            }
        }
        "worker" => {
            if let Some(ref wrk) = receipt.as_worker_result() {
                effects.handoff_excerpt = wrk.findings.first().cloned();
                effects.model_text = format!(
                    "【🕵️ 只读侦察任务已完成 (child_run_id: {})】\n{}",
                    receipt.child_run_id,
                    crate::agent::child_worker::worker_result_model_view(wrk)
                );
            } else {
                effects.model_text = format!(
                    "【🕵️ 只读侦察任务已完成 (child_run_id: {})】\n结论: {}\n发现:\n- {}",
                    receipt.child_run_id,
                    receipt.confidence(),
                    format_findings(&receipt.findings())
                );
            }
        }
        "review" => {
            effects.handoff_excerpt = review_excerpt(receipt, "审查");
            effects.model_text = reduce_reviewer_receipt(env, checkpoint, context, receipt, &mut effects).await;
            if checkpoint.plan_reviewer_retry_count >= crate::agent::checkpoint::MAX_PLAN_REVIEWER_RETRIES {
                effects.model_text.push_str(&review_cost_notice(env, checkpoint, false));
            }
            if effects.redispatched_to.is_some() {
                return effects;
            }
        }
        _ => {
            // 未知子任务类型：不做状态变更，仅给有界投影（fail-open）
            effects.model_text = format!(
                "【子任务已完成 (child_run_id: {}, 类型: {})】\n结论: {}\n",
                receipt.child_run_id,
                receipt.kind,
                receipt.confidence()
            );
            let findings = receipt.findings();
            if !findings.is_empty() {
                effects
                    .model_text
                    .push_str(&format!("发现:\n- {}\n", format_findings(&findings)));
            }
        }
    }

    // 通用尾部：缺失证据与异常类别（阶段审查与重派路径已提前返回）
    let missing = receipt.missing_evidence();
    if !missing.is_empty() {
        effects
            .model_text
            .push_str(&format!("缺失证据/未完成项: {}\n", missing.join(", ")));
    }
    if let Some(ref err) = receipt.error_kind {
        effects.model_text.push_str(&format!(
            "异常类别: {}（子任务未正常完成，请谨慎对待输出）\n",
            err
        ));
    }
    if let Some(notice) = channel_failure_notice {
        effects.model_text.push_str(&format!("\n{notice}"));
    }
    effects
}

fn review_scorecard_description(sc: &crate::agent::child_reviewer::ReviewScorecard) -> String {
    let tc = sc.test_coverage.map_or_else(|| "N/A".to_string(), |tc| format!("{}/100", tc));
    format!("\n审查评分（仅供参考，不作为放行条件）: 综合平均 {} 分 (正确性: {}/100, 破坏性风险: {}/100, 代码规范: {}/100, 测试覆盖: {})\n", sc.average_score(), sc.correctness, sc.risk, sc.style, tc)
}

/// 审查者（review）回执处理：故障转移 → infra 记账退款 → 交付聚合。
/// 仅在到达建议轮数后附在实际回执上。多人审查按成员累计耗时，不当作墙钟时间。
fn review_cost_notice(env: &ReceiptEnv<'_>, cp: &AgentCheckpoint, stage: bool) -> String {
    let (label, rounds, limit, pending) = if stage {
        ("阶段", cp.stage_review_budget_used, crate::agent::stage_review::stage_review_limit(),
            cp.stage_review_blockers_open as usize + cp.stage_review_final_only.len())
    } else {
        ("方案", cp.plan_reviewer_retry_count, crate::agent::checkpoint::plan_review_limit(),
            cp.plan_stage_blocking_count() as usize)
    };
    let cost = env.db.0.lock().ok().and_then(|conn| conn.query_row(
        "SELECT SUM(duration_ms), SUM(prompt_tokens + completion_tokens) FROM agent_child_runs
         WHERE parent_run_id=?1 AND kind IN ('review','reviewer') AND status!='running'
         AND ((?2 AND purpose IN ('stage_review','rebuttal')) OR (NOT ?2 AND purpose IN ('plan_review','review')))",
        rusqlite::params![env.parent_run_id, stage],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    ).ok()).map(|(ms,tokens)| format!("本次运行已记录成员累计 {ms}ms、{tokens} tokens。")).unwrap_or_default();
    let next = if limit.is_some_and(|n| rounds >= n) {
        "已达配置上限。"
    } else if stage {
        "如有新风险仍可申请，也可继续修复或交终审核验。"
    } else {
        "可继续讨论，正式方案仍须形成有效结论。"
    };
    format!("\n{label}审查已计 {rounds} 轮。{cost}待核验重大问题 {pending} 项。可复用已有回执中的结论和证据。{next}")
}

async fn reduce_reviewer_receipt(
    env: &ReceiptEnv<'_>,
    checkpoint: &mut AgentCheckpoint,
    context: &mut SandwichContext,
    receipt: &DeliveryReceipt,
    effects: &mut ReceiptEffects,
) -> String {
    let findings = receipt.findings();
    let formatted_findings = format_findings(&findings);
    let routing_str = receipt.routing().unwrap_or_else(|| "certain".to_string());
    let scorecard_desc = receipt.scorecard().as_ref().map(review_scorecard_description).unwrap_or_default();
    let mut text = format!(
        "【🔍 子审查代理已完成 (child_run_id: {})】\n结论: {}\n建议路由: [{}]{}成本: 输入 {} / 输出 {} tokens, 耗时 {}ms\n发现:\n- {}\n",
        receipt.child_run_id,
        receipt.confidence(),
        routing_str,
        scorecard_desc,
        receipt.prompt_tokens,
        receipt.completion_tokens,
        receipt.duration_ms,
        formatted_findings
    );

    let receipt_kind = receipt.error_kind.as_deref().map(ChildErrorKind::parse);

    // 基础设施失败（超时/取消/中断/非法输出/请求层失败）不是实质性审查：
    // 记录批次失败 + 退还预算（零产出不烧预算）。
    if !receipt.is_success() {
        checkpoint.record_reviewer_failure_for_run(env.db, &receipt.child_run_id);
        checkpoint.refund_infra_failed_review_round(receipt_kind);
        return format!("【审查未完成：成员 {}（{}）】\n该成员本次没有有效结论，不计为批准或否决；已有有效结论和真实阻塞保持不变，不取消其他在途成员。全部不可用时可重试、换模型或 ask_human。", receipt.child_run_id, receipt.status);
    }

    // 正常交付：载荷需能解析为审查交付数据；连 JSON 都解析不出的按损坏登记失败
    // （与旧 wait_jobs 路径的 corrupted_json_output 语义一致）。
    let delivery = receipt.as_reviewer_delivery().or_else(|| {
        receipt.payload.as_ref().map(|_| {
            crate::agent::child_reviewer::ReviewerDeliveryData {
                findings: receipt.findings(),
                confidence: receipt.confidence(),
                evidence_refs: Vec::new(),
                missing_evidence: receipt.missing_evidence(),
                routing: receipt.routing(),
                withdrawn_findings: Vec::new(),
                objection_verdicts: Vec::new(),
                scorecard: receipt.scorecard(),
                extra: Default::default(),
            }
        })
    });
    let Some(delivery) = delivery else {
        checkpoint.record_reviewer_failure_for_run(env.db, &receipt.child_run_id);
        return text;
    };

    checkpoint.record_reviewer_delivery_for_run(env.db, Some(&receipt.child_run_id), &delivery);
    if checkpoint.sync_review_todos(env.db, context) {
        text.push_str("\n旧格式审查待办的来源存在歧义，本次未按 F 编号批量关闭；请按具体任务证据核对。\n");
    }
    let is_current = checkpoint.current_review_deliveries(None).iter().any(|(id, _, _)| id == &receipt.child_run_id);
    if !is_current {
        text.push_str("\n这是已被后续有效尝试取代的历史回执，当前审查结论未倒退。\n");
        return text;
    }
    if let Some(decision) = checkpoint.plan_review_deliveries.get(&receipt.child_run_id)
        .and_then(|stored| stored.get_extra_str("decision"))
    {
        text.push_str(&format!("\n方案审查生效裁决: {}\n", decision));
        if decision.eq_ignore_ascii_case("approved") && checkpoint.plan_review_batch_complete(env.db)
            && checkpoint.submitted_plan.is_some() && checkpoint.plan_stage_blocking_count() == 0
            && !checkpoint.plan_revisions_required(env.db) && checkpoint.plan_escalation_required.is_none()
        {
            text.insert_str(0, "【本批方案审查已通过】按已生效的定稿方案及既有授权流程继续执行；final_only 发现和尚待生成产物的验证结果留待交付前核销。下方成员路由、历史发现和缺失证据不单独表示需要重交方案；后续新证据导致方案变化时仍可修订。\n");
        }
    }
    // Tech Lead 定稿通知：revised_* 已覆盖 submitted_plan 对应字段，
    // 执行方必须以审查者定稿版本为准。
    if let Some(rev) = checkpoint.plan_review_deliveries.get(&receipt.child_run_id)
        .filter(|stored| stored.get_extra_str("decision").is_some_and(|d| d.eq_ignore_ascii_case("approved"))
            && stored.extra.get("plan_review_can_finalize").and_then(|v|v.as_bool()) != Some(false))
        .and_then(crate::agent::checkpoint::AgentCheckpoint::plan_revision_from)
    {
        let notice = format!(
            "📝 Tech Lead 已在 1v1 中修订并定稿方案（修订字段: {}）",
            rev.describe_fields()
        );
        text.push_str(&format!(
            "\n{}——请按定稿版本执行，勿沿用你此前提交的原文。\n",
            notice
        ));
        effects
            .ui_notices
            .push(format!("{}，submitted_plan 已切换为审查者版本", notice));
    }
    text.push_str(&format!(
        "\n📊 本轮异议动态: 新增 {} / 撤回 {} / 维持 {}（连续多轮撤回≈新增且总数不降 = 审查空转，请评估转人工）\n",
        checkpoint.review_objection_added,
        checkpoint.review_objection_withdrawn,
        checkpoint.review_objection_maintained
    ));
    if !delivery.withdrawn_findings.is_empty() {
        text.push_str(&format!(
            "\n♻️ 审查者已撤回异议: {}（以最新裁决为准，撤回理由见审查结论）\n",
            delivery.withdrawn_findings.join(", ")
        ));
    }
    text
}

fn format_findings(findings: &[crate::agent::child_reviewer::ReviewFinding]) -> String {
    if findings.is_empty() {
        "（无具体发现）".to_string()
    } else {
        findings
            .iter()
            .map(|f| f.display_line())
            .collect::<Vec<_>>()
            .join("\n- ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::child_reviewer::PlanReviewerDispatchSnapshot;
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};

    #[test]
    fn scorecard_reports_only_observation_without_release_thresholds() {
        let score = crate::agent::child_reviewer::ReviewScorecard::new(85, 75, 85, None);
        let text = review_scorecard_description(&score);
        assert!(text.contains("综合平均 81 分"));
        assert!(text.contains("仅供参考，不作为放行条件"));
        assert!(!text.contains("评分条件"));
        assert!(!text.contains("门禁状态:"));
        assert!(!text.contains("合格放行"));
        let failing = crate::agent::child_reviewer::ReviewScorecard::new(80, 40, 80, None);
        assert!(review_scorecard_description(&failing).contains("仅供参考，不作为放行条件"));
    }

    #[tokio::test]
    async fn rejected_plan_revision_is_not_announced_as_finalized() {
        let (base, db) = test_db("revision-notice");
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.submitted_plan = Some(crate::agent::types::PlanSubmission {
            plan_summary: "原方案保持等待修订".into(), ..Default::default()
        });
        cp.set_plan_review_batch("batch", 1);
        seed_run(&db, "revision", "run-1", "batch", "plan_review", "succeeded", true);
        for (decision, root) in [("rebuttal", "explains"), ("approved", "insufficient")] {
            cp.plan_review_deliveries.clear();
            let r = receipt("review", "revision", None, json!({
                "decision":decision,"root_cause_verdict":root,"confidence":"supported",
                "revised_plan_summary":"仅为修订建议，尚未定稿", "findings":[]
            }));
            let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
            assert_eq!(cp.submitted_plan.as_ref().unwrap().plan_summary, "原方案保持等待修订");
            assert!(effects.ui_notices.is_empty(), "没有定稿不能广播已切换执行方案");
            assert!(!effects.model_text.contains("请按定稿版本执行"));
            assert!(!effects.model_text.contains("【本批方案审查已通过】"));
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn approved_plan_with_final_only_findings_explains_execution_and_handoff() {
        let (base, db) = test_db("approved-final-only");
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("sys".into(), "制作新闻表格".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.plan_mode = crate::agent::checkpoint::PlanExecutionMode::CrossReview;
        cp.plan_reviewer_retry_count = 1;
        cp.submitted_plan = Some(crate::agent::types::PlanSubmission {
            plan_summary:"生成工作簿后验证实际内容".into(), ..Default::default()
        });
        cp.set_plan_review_batch("batch", 1);
        seed_run(&db, "approved-final", "run-1", "batch", "plan_review", "succeeded", true);
        let r = receipt("review", "approved-final", None, json!({
            "decision":"approved","root_cause_verdict":"na","confidence":"supported","routing":"needs_alignment",
            "revised_verification":"生成后核对实际工作簿",
            "findings":[{"id":"F1","severity":"blocking","finality":"final_only","why":"交付前确认日期"}],
            "missing_evidence":["尚待生成的工作簿和验证结果"]
        }));
        let result = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
        assert!(crate::agent::plan_gate::check_pre_write_gatekeeper(
            &mut cp, &context, &db, "run-1", 5, false
        ).is_none());
        assert!(cp.plan_phase.is_approved());
        assert_eq!(cp.plan_gate_projection().blocking_count, 0);
        assert_eq!(cp.aggregate_unwithdrawn_blockings().len(), 1);
        assert!(context.todo_list.iter().any(|todo| todo.status == "pending"), "交付义务仍在");
        assert!(result.model_text.starts_with("【本批方案审查已通过】"));
        assert!(result.model_text.contains("交付前核销") && result.model_text.contains("needs_alignment"));
        assert!(result.model_text.contains("交付前确认日期"), "保留发现，不抹除交付义务");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn blocked_review_receipt_with_high_score_is_not_described_as_gate_release() {
        let (base, db) = test_db("score-label");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &ctx);
        let delivery = receipt("review", "score-label-run", None, json!({
            "child_run_id":"score-label-run", "status":"succeeded", "confidence":"supported", "routing":"blocked",
            "findings":[{"id":"F1","severity":"blocking","finality":"regardless","location":"a.rs:1","current":"c","why":"真实阻塞项","suggestion":"s","evidence_strength":"confirmed"}],
            "evidence_refs":[], "missing_evidence":[], "duration_ms":10, "completion_tokens":5,
            "scorecard":{"correctness":85,"risk":75,"style":85,"test_coverage":null}
        }));
        let effects = reduce_child_receipt(&env, &mut cp, &mut ctx, &delivery).await;
        let text = &effects.model_text;
        assert!(text.contains("建议路由: [blocked]"), "{}", text);
        assert!(text.contains("仅供参考，不作为放行条件"), "{}", text);
        assert!(text.contains("真实阻塞项"), "{}", text);
        assert!(!text.contains("合格放行"), "{}", text);
        assert!(effects.deliver(&mut ctx, &delivery).is_some());
        ctx.turns_history.clear();
        let recap = json!(ctx.assemble_messages()).to_string();
        assert!(recap.contains("blocked") && recap.contains("真实阻塞项"));
        assert!(!recap.contains("合格放行"));
        std::fs::remove_dir_all(base).unwrap();
    }

    fn test_db(tag: &str) -> (std::path::PathBuf, DbState) {
        let base = std::env::temp_dir().join(format!(
            "free-api-receipt-{}-{}",
            tag,
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let state = DbState(Arc::new(Mutex::new(
            crate::db::init_db(&base.join("test.db")).unwrap(),
        )));
        (base, state)
    }

    fn test_env<'a>(db: &'a DbState, ws: &'a Path) -> ReceiptEnv<'a> {
        let (_tx, rx) = watch::channel(0u64);
        ReceiptEnv {
            app: None,
            db,
            parent_run_id: "run-1",
            session_id: "sess-1",
            workspace_dir: ws,
            interrupt_rx: rx,
            reviewer_backup_model: "",
        }
    }

    fn receipt(kind: &str, run_id: &str, error_kind: Option<&str>, payload: serde_json::Value) -> DeliveryReceipt {
        DeliveryReceipt {
            child_run_id: run_id.to_string(),
            task_id: run_id.to_string(),
            attempt_id: 1,
            kind: kind.to_string(),
            purpose: None,
            status: if error_kind.is_some() { "timed_out".to_string() } else { "succeeded".to_string() },
            duration_ms: 10,
            completion_tokens: 5,
            prompt_tokens: 20,
            error_kind: error_kind.map(|s| s.to_string()),
            payload: Some(payload.clone()),
            raw_text: Some(payload.to_string()),
        }
    }

    // 事故形状：approved、无 blocking、正确性 58 分，question 曾导致反复交付被拒。
    #[tokio::test]
    async fn approved_questions_allow_execution_and_finish_with_low_or_missing_scores() {
        let (base, db) = test_db("approved-questions");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        for (index, score) in [json!({"correctness":58,"risk":92,"style":78}), Value::Null].into_iter().enumerate() {
            let mut context = SandwichContext::new("sys".into(), "比较网络传输与 U 盘速度".into());
            let mut cp = AgentCheckpoint::new("run-1".into(), &context);
            cp.plan_mode = crate::agent::checkpoint::PlanExecutionMode::CrossReview;
            cp.plan_reviewer_retry_count = 1;
            cp.submitted_plan = Some(crate::agent::types::PlanSubmission {
                plan_summary: "测量网络上限并披露实际拷贝速度的不确定性".into(),
                ..Default::default()
            });
            let id = format!("review-{index}");
            let batch = format!("batch-{index}");
            seed_run(&db, &id, "run-1", &batch, "plan_review", "succeeded", true);
            cp.set_plan_review_batch(&batch, 1);
            let mut payload = json!({
                "decision":"approved", "root_cause_verdict":"na", "confidence":"supported",
                "findings":[
                    {"id":"F1","severity":"question","why":"磁盘写速尚未实测，请披露推断边界"},
                    {"id":"F2","severity":"suggestion","why":"可进一步比较不同加密算法"}
                ], "evidence_refs":[], "missing_evidence":["当前没有 U 盘，无法实测"]
            });
            if !score.is_null() { payload["scorecard"] = score; }
            // 经生产解析器与回执 reducer，验证实际状态，不只验证某个过滤函数。
            crate::agent::child_reviewer::parse_controlled_output(&payload.to_string(), &[]).unwrap();
            let effects = reduce_child_receipt(&env, &mut cp, &mut context, &receipt("review", &id, None, payload)).await;
            assert!(effects.model_text.contains("磁盘写速尚未实测"));
            assert!(context.todo_list.is_empty(), "疑问必须保留展示，但不生成硬待办");
            assert_eq!(cp.last_review_blocking_count, 0);
            let saved = serde_json::to_string(&cp).unwrap();
            let mut resumed: AgentCheckpoint = serde_json::from_str(&saved).unwrap();
            assert!(crate::agent::plan_gate::check_pre_write_gatekeeper(
                &mut resumed, &context, &db, "run-1", 5, false
            ).is_none());
            assert!(resumed.plan_phase.is_approved());
            assert!(crate::agent::finish_guard::completion_claim_blockers_with_diff(
                &context.todo_list, None, false, 0, None, None, &[]
            ).is_empty());
            assert_eq!(resumed.plan_review_deliveries[&id].findings.len(), 2);
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn explicit_global_blocking_still_blocks_execution_and_finish_without_scores() {
        let (base, db) = test_db("global-blocking");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "核验报告".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.plan_mode = crate::agent::checkpoint::PlanExecutionMode::CrossReview;
        cp.plan_reviewer_retry_count = 1;
        seed_run(&db, "blocking-1", "run-1", "b1", "plan_review", "succeeded", true);
        cp.set_plan_review_batch("b1", 1);
        let payload = json!({"decision":"approved", "confidence":"confirmed",
            "findings":[{"id":"F1","severity":"blocking","location":"", "why":"报告声称校验通过，命令输出却是失败"}],
            "evidence_refs":[],"missing_evidence":[]});
        let (findings, _, _, _, _, _, _, _) = crate::agent::child_reviewer::parse_controlled_output(&payload.to_string(), &[]).unwrap();
        assert_eq!(findings[0].severity, "blocking");
        reduce_child_receipt(&env, &mut cp, &mut context, &receipt("review", "blocking-1", None, payload)).await;
        let blocked = crate::agent::plan_gate::check_pre_write_gatekeeper(&mut cp, &context, &db, "run-1", 5, false).unwrap();
        assert_eq!(blocked.route, "plan_gatekeeper:blocking_findings_open");
        assert_eq!(context.todo_list.len(), 1);
        assert_eq!(crate::agent::finish_guard::open_todo_descriptions(&context.todo_list).len(), 1);
        std::fs::remove_dir_all(base).unwrap();
    }

    /// 名单退役版夹具：往台账插一条带 batch/purpose 盖章的子任务行。
    /// consumed=true 模拟"回执已由 poll 消费"的生产时序（reducer 跑在消费之后）。
    fn seed_run(
        db: &DbState,
        run_id: &str,
        parent_run_id: &str,
        batch: &str,
        purpose: &str,
        status: &str,
        consumed: bool,
    ) {
        db.0.lock().unwrap().execute(
            "INSERT INTO agent_child_runs (id, parent_run_id, parent_session_id, workspace_root, model_id, status, started_at, kind, task_id, attempt_id, purpose, batch_id, consumed_at)
             VALUES (?1, ?2, 'sess-1', '/tmp', 'm', ?3, 't', 'review', ?1, 1, ?4, ?5, ?6)",
            rusqlite::params![
                run_id, parent_run_id, status, purpose, batch,
                if consumed { Some("2024-01-01T00:00:00Z".to_string()) } else { None }
            ],
        ).unwrap();
    }

    #[test]
    fn review_costs_separate_stage_plan_and_ad_hoc_receipts() {
        let (base, db) = test_db("review-costs");
        let env = test_env(&db, &base);
        let context = SandwichContext::new("sys".into(), "goal".into());
        let cp = AgentCheckpoint::new("run-1".into(), &context);
        for purpose in ["stage_review", "rebuttal", "plan_review", "ad_hoc"] {
            seed_run(&db, purpose, "run-1", "batch", purpose, "succeeded", true);
        }
        db.0.lock().unwrap().execute(
            "UPDATE agent_child_runs SET duration_ms=137, prompt_tokens=21, completion_tokens=10", []
        ).unwrap();
        assert!(review_cost_notice(&env, &cp, true).contains("274ms、62 tokens"));
        assert!(review_cost_notice(&env, &cp, false).contains("137ms、31 tokens"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn only_formal_review_rows_occupy_plan_admission() {
        let (_base, db) = test_db("plan-admission");
        for (kind, purpose, expected) in [
            ("task", "worker", false), ("task", "", false),
            ("review", "ad_hoc", false), ("review", "stage_review", false),
            ("review", "rebuttal", false), ("review", "plan_review", true),
            ("review", "review", true), ("review", "", true),
        ] {
            let id = format!("{kind}-{purpose}");
            seed_run(&db, &id, &id, "batch", purpose, "running", false);
            db.0.lock().unwrap().execute("UPDATE agent_child_runs SET kind=?1 WHERE id=?2",
                [kind, id.as_str()]).unwrap();
            assert_eq!(crate::agent::child_reviewer::has_running_plan_children(&db, &id), expected);
            db.0.lock().unwrap().execute(
                "UPDATE agent_child_runs SET status='succeeded', result_json='{}' WHERE id=?1",
                [&id]).unwrap();
            assert_eq!(crate::agent::child_reviewer::has_pending_review_results(&db, &id), expected);
        }
    }

    #[tokio::test]
    async fn ad_hoc_receipts_do_not_replace_formal_batch_or_approve_plan() {
        let (base, db) = test_db("ad-hoc-separate");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        seed_run(&db, "formal", "run-1", "formal-batch", "plan_review", "running", false);
        seed_run(&db, "peer-a", "run-1", "peer-batch-a", "ad_hoc", "succeeded", true);
        seed_run(&db, "peer-b", "run-1", "peer-batch-b", "ad_hoc", "timed_out", true);
        cp.set_plan_review_batch("formal-batch", 1);
        db.0.lock().unwrap().execute("UPDATE agent_child_runs SET status='succeeded' WHERE id='formal'", []).unwrap();
        db.0.lock().unwrap().execute("UPDATE agent_child_runs SET status='running' WHERE id='peer-a'", []).unwrap();
        assert!(crate::agent::child_reviewer::has_running_child_runs(&db, "run-1"));
        assert!(!crate::agent::child_reviewer::has_running_plan_children(&db, "run-1"));
        for (id, status, error_kind, forged_id, claimed_purpose) in [
            ("peer-a", "succeeded", None, "formal", "plan_review"),
            ("peer-b", "timed_out", Some("timeout"), "peer-b", "plan_review"),
            ("formal", "succeeded", None, "formal", "ad_hoc"),
        ] {
            let result = json!({
                "child_run_id": forged_id, "status": status, "error_kind": error_kind,
                "findings": [], "confidence": "confirmed", "decision": "approved",
                "evidence_refs": [], "missing_evidence": [], "duration_ms": 1,
                "completion_tokens": 1, "purpose": claimed_purpose
            });
            db.0.lock().unwrap().execute(
                "UPDATE agent_child_runs SET status=?2, result_json=?3 WHERE id=?1",
                rusqlite::params![id, status, result.to_string()],
            ).unwrap();
        }
        cp.refresh_context(&context);
        crate::agent::checkpoint::save_checkpoint(&db, &mut cp).unwrap();
        cp = crate::agent::checkpoint::load_checkpoint(&db, "run-1").unwrap().unwrap();
        let before = serde_json::to_value(&cp).unwrap();
        let mut polled = crate::agent::child_reviewer::poll_completed_delivery_receipts(
            &db, "run-1", Some(&["peer-a".into()]),
        ).unwrap();
        assert_eq!(polled.len(), 1);
        let from_poll = polled.pop().unwrap();
        assert_eq!(from_poll.child_run_id, "peer-a");
        let from_wait = crate::agent::job_engine::wait_for_jobs(
            &db, "run-1", Some(&["peer-b".into()]), 1, None,
        ).await.unwrap();
        assert_eq!(from_wait.len(), 1);
        for result in [from_poll, from_wait[0].to_delivery_receipt()] {
            let effect = reduce_child_receipt(&env, &mut cp, &mut context, &result).await;
            assert!(effect.model_text.contains("主动审查结果"));
            assert!(effect.model_text.contains(&result.child_run_id));
            assert_eq!(serde_json::to_value(&cp).unwrap(), before);
        }
        assert_eq!(cp.plan_review_batch_id.as_deref(), Some("formal-batch"));
        // 旧行的 NULL 是合法台账值；模型声称 ad_hoc 不能改变方案归属。
        seed_run(&db, "unreadable", "run-1", "peer-batch-c", "ad_hoc", "succeeded", false);
        {
            let conn = db.0.lock().unwrap();
            conn.execute("UPDATE agent_child_runs SET purpose=NULL WHERE id='formal'", []).unwrap();
            conn.execute(
                "UPDATE agent_child_runs SET purpose=CAST('ad_hoc' AS BLOB),
                 result_json=(SELECT result_json FROM agent_child_runs WHERE id='peer-a')
                 WHERE id='unreadable'",
                [],
            ).unwrap();
        }
        let mut polled = crate::agent::child_reviewer::poll_completed_delivery_receipts(
            &db, "run-1", Some(&["formal".into(), "unreadable".into()]),
        ).unwrap();
        assert_eq!(polled.len(), 1);
        let formal = polled.pop().unwrap();
        assert_eq!(formal.child_run_id, "formal");
        let consumed: Option<String> = db.0.lock().unwrap().query_row(
            "SELECT consumed_at FROM agent_child_runs WHERE id='unreadable'", [], |row| row.get(0),
        ).unwrap();
        assert_eq!(consumed, None);
        let effect = reduce_child_receipt(&env, &mut cp, &mut context, &formal).await;
        assert!(effect.model_text.contains("formal"));
        assert!(cp.plan_review_deliveries.contains_key("formal"));
        assert!(!cp.plan_review_deliveries.contains_key("peer-a"));
        assert!(!cp.plan_review_deliveries.contains_key("peer-b"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn reviewer_delivery_records_batch_and_registers_todos() {
        let (base, db) = test_db("delivery");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        // 台账夹具：批次 b1 单成员 rev-1，回执已消费（模拟 poll 先标记的时序）
        seed_run(&db, "rev-1", "run-1", "b1", "plan_review", "succeeded", true);
        cp.set_plan_review_batch("b1", 1);

        let r = receipt(
            "review",
            "rev-1",
            None,
            json!({
                "child_run_id": "rev-1",
                "status": "succeeded",
                "findings": [{"id":"F1","severity":"blocking","finality":"regardless","location":"a.rs:1","current":"c","why":"w","suggestion":"s","evidence_strength":"confirmed"}],
                "confidence": "confirmed"
            }),
        );
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
        assert!(effects.model_text.contains("子审查代理已完成"));
        assert!(cp.plan_reviewer_consumed, "单审交付后批次齐套、应置消费完成");
        assert_eq!(cp.last_review_blocking_count, 1, "blocking 应聚合进批次");
        assert!(
            context.todo_list.iter().any(|t| t.description.contains("F1")),
            "审查发现应闭环登记为待办"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn suggestion_not_registered_and_withdrawn_finding_closes_todo() {
        let (base, db) = test_db("withdrawn");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        seed_run(&db, "rev-1", "run-1", "b1", "plan_review", "succeeded", true);
        seed_run(&db, "rev-2", "run-1", "b1", "plan_review", "succeeded", true);
        db.0.lock().unwrap().execute("UPDATE agent_child_runs SET task_id='same-review', attempt_id=CASE id WHEN 'rev-1' THEN 1 ELSE 2 END WHERE id IN ('rev-1','rev-2')", []).unwrap();
        cp.set_plan_review_batch("b1", 2);

        // 第一份：F1 blocking + F2 suggestion。只有 blocking 登记为必须闭合的待办。
        let r1 = receipt(
            "review",
            "rev-1",
            None,
            json!({
                "child_run_id": "rev-1",
                "status": "succeeded",
                "findings": [
                    {"id":"F1","severity":"blocking","finality":"regardless","location":"a.rs:1","current":"c","why":"w1","suggestion":"s","evidence_strength":"confirmed"},
                    {"id":"F2","severity":"suggestion","finality":"regardless","location":"b.rs:1","current":"c","why":"w2","suggestion":"s","evidence_strength":"confirmed"}
                ],
                "confidence": "confirmed"
            }),
        );
        reduce_child_receipt(&env, &mut cp, &mut context, &r1).await;
        assert!(context.todo_list.iter().any(|t| t.description.contains("[F1]")));
        assert!(
            !context.todo_list.iter().any(|t| t.description.contains("[F2]")),
            "suggestion 级不登记为 finish 必须闭合的待办"
        );

        // 第二份：审查者撤回 F1 → 对应待办自动关闭
        let r2 = receipt(
            "review",
            "rev-2",
            None,
            json!({
                "child_run_id": "rev-2",
                "status": "succeeded",
                "findings": [],
                "withdrawn_findings": ["F1"],
                "confidence": "confirmed"
            }),
        );
        reduce_child_receipt(&env, &mut cp, &mut context, &r2).await;
        let f1 = context.todo_list.iter().find(|t| t.description.contains("[F1]")).unwrap();
        assert_eq!(f1.status, "done", "被撤回的异议不应继续挡 finish");
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn plan_withdrawal_must_continue_the_binding_review_instead_of_asking_human() {
        let (base, db) = test_db("plan-withdrawal-continuation");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "核对两个分支的代码证据".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.plan_mode = crate::agent::checkpoint::PlanExecutionMode::Auto;
        cp.plan_reviewer_retry_count = 1;
        cp.submitted_plan = Some(crate::agent::types::PlanSubmission {
            plan_summary: "核对两个分支的代码证据".into(),
            ..Default::default()
        });
        cp.set_plan_review_batch("formal-batch", 1);
        seed_run(&db, "original", "run-1", "formal-batch", "plan_review", "succeeded", true);
        db.0.lock().unwrap().execute(
            "UPDATE agent_child_runs SET applied_at=consumed_at WHERE id='original'", [],
        ).unwrap();
        let findings = json!({"decision":"rebuttal","confidence":"confirmed","findings":[
            {"id":"F1","severity":"blocking","finality":"regardless","why":"行号缺少分支"},
            {"id":"F2","severity":"blocking","finality":"regardless","why":"断言超出分支"}
        ]});
        reduce_child_receipt(&env, &mut cp, &mut context, &receipt("review","original",None,findings)).await;
        let check = |cp: &mut AgentCheckpoint, context: &SandwichContext| {
            crate::agent::plan_gate::check_pre_write_gatekeeper(cp, context, &db, "run-1", 6, false)
        };
        let stop = check(&mut cp, &context).unwrap();
        assert_eq!(stop.route, "plan_gatekeeper:blocking_findings_open");
        assert!(stop.stderr.contains("resume_child(child_run_id, message)"));
        assert!(stop.stderr.contains("child_run_id: original"));
        assert!(stop.stderr.contains("ask_human"), "真实分歧仍可人工裁决");
        assert_eq!(cp.plan_stage_blocking_count(), 2);

        let revised = json!({"decision":"approved","confidence":"confirmed","findings":[],
            "withdrawn_findings":["F1","F2"],"objection_verdicts":[
                {"finding_id":"F1","verdict":"withdraw","reason":"引用已指向对应分支"},
                {"finding_id":"F2","verdict":"withdraw","reason":"断言已限定分支"}
            ]});
        seed_run(&db, "unrelated", "run-1", "independent-batch", "ad_hoc", "succeeded", true);
        let mut unrelated = receipt("review","unrelated",None,revised.clone());
        unrelated.purpose = Some("ad_hoc".into());
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &unrelated).await;
        assert!(effects.model_text.contains("不改变正式审查门禁"));
        assert_eq!(cp.plan_stage_blocking_count(), 2);

        seed_run(&db, "continuation", "run-1", "formal-batch", "plan_review", "succeeded", true);
        db.0.lock().unwrap().execute(
            "UPDATE agent_child_runs SET task_id='original', attempt_id=2, applied_at=consumed_at WHERE id='continuation'", [],
        ).unwrap();
        let effects = reduce_child_receipt(
            &env, &mut cp, &mut context, &receipt("review","continuation",None,revised),
        ).await;
        assert!(effects.model_text.contains("本批方案审查已通过"), "{}", effects.model_text);
        assert_eq!(cp.plan_stage_blocking_count(), 0);
        assert!(context.todo_list.iter().all(|todo| todo.status == "done"));
        assert!(check(&mut cp, &context).is_none(), "正式撤回后不需人工放行");
        assert!(cp.plan_phase.is_approved());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn reviewer_infra_failure_records_failure_and_refunds_budget() {
        let (base, db) = test_db("infra");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.plan_reviewer_retry_count = 1; // 已烧掉一轮预算
        // 台账夹具：批次成员 rev-x 已终态失败且回执已消费（失败记录 = 台账 status）
        seed_run(&db, "rev-x", "run-1", "b-x", "plan_review", "timed_out", true);
        cp.set_plan_review_batch("b-x", 1);

        // 无派发快照 → failover 返回 Ok(None) → 落入 infra 记账+退款
        let r = receipt("review", "rev-x", Some("timeout"), json!({"status":"timed_out"}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
        assert!(effects.redispatched_to.is_none());
        assert_eq!(cp.plan_review_failed_count(&db), 1, "失败记录 = 台账 status");
        assert!(cp.plan_reviewer_consumed, "批次唯一成员收口 → 齐套放行");
        assert_eq!(cp.plan_reviewer_retry_count, 0, "infra 失败应退还已烧预算");
        assert_eq!(cp.reviewer_budget_refunds, 1);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn failover_replaces_expected_run_id_in_batch() {
        // 回归：自动注入路径此前 failover 成功但漏换 expected id，
        // 旧 id 永远无法交付 → 齐套屏障死锁。收编进 failover 内部后结构性杜绝。
        let (base, db) = test_db("failover");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO platforms (id, name, base_url, api_key, created_at) VALUES ('p1','test','http://127.0.0.1:9','','2024-01-01')",
                [],
            ).unwrap();
            conn.execute(
                "INSERT INTO models (id, platform_id, name, display_name, created_at) VALUES ('m1','p1','test-model','Test','2024-01-01')",
                [],
            ).unwrap();
        }
        // 真实落一行旧 run（带逻辑身份）：备胎应继承其 task_id 且 attempt+1
        let old_identity = crate::agent::child_reviewer::ChildRunIdentity {
 dispatch_input: None,
 execution_config: None,
            task_id: "task-planreview-x".to_string(),
            attempt_id: 1,
            purpose: Some("plan_review".to_string()),
            batch_id: Some("batch-x".to_string()),
            contract_id: Some("reviewer.v1".to_string()),
            contract_schema: None,
        };
        let old_id = crate::agent::child_reviewer::begin_child_run_extended(
            &db, "run-1", "sess-1", &ws, "m1", 0, "review", None, None, None, &old_identity,
        )
        .unwrap();

        let mut env = test_env(&db, &ws);
        env.reviewer_backup_model = "m2";
        db.0.lock().unwrap().execute("INSERT INTO models (id,platform_id,name,display_name,created_at) VALUES ('m2','p1','test-backup','Backup','2024-01-01')", []).unwrap();
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.set_plan_review_batch("batch-x", 1);
        // 模拟生产时序：poll 发出回执前已把老 run 标记为终态+已消费
        db.0.lock().unwrap().execute(
            "UPDATE agent_child_runs SET status='timed_out', consumed_at='2024-01-01' WHERE id=?1",
            rusqlite::params![old_id],
        ).unwrap();
        cp.set_plan_reviewer_dispatch_snapshot(
            &PlanReviewerDispatchSnapshot::new(
                "m1",
                "flash",
                "high",
                "",
                json!({"question": "审查本方案", "evidence_excerpt": "代码摘录"}),
            )
            .with_purpose("plan_review")
            .with_batch_id("batch-x"),
        );

        cp.reviewer_dispatches.insert(old_id.clone(), cp.plan_reviewer_dispatch_snapshot().unwrap());
        // 最近一次别人的派发不应覆盖此物理 child 的原题。
        cp.set_plan_reviewer_dispatch_snapshot(&PlanReviewerDispatchSnapshot::new(
            "unrelated-model", "pro", "low", "", json!({"question":"别人的审查题目"})));

        let r = receipt("review", &old_id, Some("timed_out"), json!({"status":"timed_out"}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;

        let new_id = effects
            .redispatched_to
            .expect("failover-eligible 失败应触发重派");
        // 名单退役版断言：备胎靠 batch_id 盖章自动入批——旧成员已消费出列、
        // 新成员自动成为唯一待决，齐套屏障正确续口而不需任何"换名"动作
        assert_eq!(cp.plan_review_member_count(&db), 2, "旧成员+备胎同属一批");
        assert_eq!(cp.plan_review_pending_count(&db), 1, "唯一待决 = 备胎");
        assert!(!cp.plan_reviewer_consumed, "备胎在途 → 屏障继续拦截");
        assert_eq!(cp.plan_reviewer_failover_count, 1);
        assert!(cp.pending_task_failure.is_none());
        assert_eq!(cp.reviewer_dispatches[&new_id].params["question"], "审查本方案");
        assert_eq!(cp.reviewer_dispatches[&new_id].model, "m2");

        // 逻辑身份继承：同一道题两次作答，task_id 不变、attempt 递增、purpose/batch 沿用
        {
            let conn = db.0.lock().unwrap();
            let (new_task, new_attempt, new_purpose, new_batch): (String, i64, Option<String>, Option<String>) =
                conn.query_row(
                    "SELECT task_id, attempt_id, purpose, batch_id FROM agent_child_runs WHERE id = ?1",
                    rusqlite::params![new_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .unwrap();
            assert_eq!(new_task, "task-planreview-x", "备胎必须继承同一逻辑任务身份");
            assert_eq!(new_attempt, 2, "attempt 由落库侧自动递增");
            assert_eq!(new_purpose.as_deref(), Some("plan_review"));
            assert_eq!(new_batch.as_deref(), Some("batch-x"));
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn attempt_id_auto_derives_within_same_task() {
        // 同 (parent_run, task_id) 的多次落库 attempt 自动递增——
        // 调用方无需记忆/传递尝试序号，语义由台账保证。
        let (base, db) = test_db("attempt-derive");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let id1 = crate::agent::child_reviewer::ChildRunIdentity {
 dispatch_input: None,
 execution_config: None,
            task_id: "task-shared".to_string(),
            attempt_id: 1,
            purpose: Some("worker".to_string()),
            batch_id: None,
            contract_id: Some("worker.v1".to_string()),
            contract_schema: None,
        };
        let r1 = crate::agent::child_reviewer::begin_child_run_extended(
            &db, "run-1", "sess-1", &ws, "m1", 0, "worker", None, None, None, &id1,
        )
        .unwrap();
        // 第二次：同 task_id、调用方仍传 attempt=1 → 落库侧推导为 2
        let r2 = crate::agent::child_reviewer::begin_child_run_extended(
            &db, "run-1", "sess-1", &ws, "m1", 0, "worker", None, None, None, &id1,
        )
        .unwrap();
        let conn = db.0.lock().unwrap();
        let a1: i64 = conn
            .query_row("SELECT attempt_id FROM agent_child_runs WHERE id=?1", rusqlite::params![r1], |r| r.get(0))
            .unwrap();
        let a2: i64 = conn
            .query_row("SELECT attempt_id FROM agent_child_runs WHERE id=?1", rusqlite::params![r2], |r| r.get(0))
            .unwrap();
        assert_eq!(a1, 1);
        assert_eq!(a2, 2);
        let _ = std::fs::remove_dir_all(base);
    }

    // 真实事故形状：审查员已经给出行号和改法，阶段/对质回执却只回传统计。
    // 经三条消费通道共用的 reducer 验证模型实际收到正文，而非只测试数据库有值。
    #[tokio::test]
    async fn stage_and_rebuttal_receipts_deliver_findings_and_verdict_reasons() {
        let (base, db) = test_db("stage-review-details");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "隐藏输入输出报文".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.stage_review_batch_id = Some("details-batch".into());
        let payload = json!({
            "confidence":"confirmed", "routing":"needs_alignment",
            "findings":[
                {"id":"F1", "severity":"blocking", "finality":"regardless",
                 "location":"AuditLogAspect.java:54,76",
                 "current":"before 已隐藏，但 after 与 ex.getMessage() 仍无条件入库",
                 "why":"用户要求输入输出均不落库，成功和失败路径都漏了输出侧",
                 "suggestion":"after 和异常消息均改用 hidePayload ? null : 原值",
                 "evidence_strength":"confirmed"},
                {"id":"F2", "severity":"question", "finality":"regardless",
                 "why":"其他接口是否也需隐藏，留作范围参考"},
                {"id":"F3", "severity":"blocking", "finality":"final_only",
                 "why":"交付前补充运行验证披露"}
            ],
            "evidence_refs":["AuditLogAspect.java:31-79", "git_diff"],
            "missing_evidence":["未实测 null 字段落库行为"],
            "withdrawn_findings":[], "objection_verdicts":[]
        });
        for (id, purpose) in [("detail-stage", "stage_review"), ("detail-maintain", "rebuttal")] {
            seed_run(&db, id, "run-1", "details-batch", purpose, "succeeded", true);
            db.0.lock().unwrap().execute(
                "UPDATE agent_child_runs SET task_id='detail-task',attempt_id=?1 WHERE id=?2",
                rusqlite::params![if purpose == "rebuttal" { 2 } else { 1 }, id],
            ).unwrap();
            let mut body = payload.clone();
            if purpose == "rebuttal" {
                body["objection_verdicts"] = json!([
                    {"finding_id":"F1", "verdict":"maintain",
                     "reason":"父 Agent 的反证只覆盖 before，未回答 L54/L76"}
                ]);
            }
            let r = receipt("review", id, None, body.clone());
            let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
            let text = &effects.model_text;
            assert!(text.contains(id), "回执必须标明来源");
            let mut first_request = context.clone();
            effects.deliver(&mut first_request, &r).unwrap();
            first_request.turns_history.clear();
            let recap = json!(first_request.assemble_messages()).to_string();
            assert!(recap.contains(id) && recap.contains("needs_alignment"));
            if purpose == "rebuttal" {
                assert!(recap.contains("maintain") && recap.contains("未回答 L54/L76"));
            } else {
                assert!(recap.contains("F1") && recap.contains("AuditLogAspect.java:54,76"));
            }
            for f in body["findings"].as_array().unwrap() {
                for key in ["id", "severity", "finality", "location", "current", "why", "suggestion", "evidence_strength"] {
                    if let Some(value) = f[key].as_str().filter(|v| !v.is_empty()) {
                        assert!(text.contains(value), "漏传 {key}={value}: {text}");
                    }
                }
            }
            for value in ["AuditLogAspect.java:31-79", "git_diff", "未实测 null 字段落库行为", "needs_alignment"] {
                assert!(text.contains(value), "漏传 {value}: {text}");
            }
            if purpose == "rebuttal" {
                assert!(text.contains("maintain"));
                assert!(text.contains("父 Agent 的反证只覆盖 before，未回答 L54/L76"));
            }
            assert_eq!(cp.stage_review_blockers_open, 1, "正文透传不得改变阻塞计数");
            assert!(context.todo_list.is_empty(), "参考意见不应因展示而生成强制待办");
        }
        seed_run(&db, "detail-withdraw", "run-1", "details-batch", "rebuttal", "succeeded", true);
        db.0.lock().unwrap().execute(
            "UPDATE agent_child_runs SET task_id='detail-task',attempt_id=3 WHERE id='detail-withdraw'", [],
        ).unwrap();
        let r = receipt("review", "detail-withdraw", None, json!({
            "confidence":"confirmed", "findings":[], "withdrawn_findings":["F1"],
            "objection_verdicts":[{"finding_id":"F1", "verdict":"withdraw", "reason":"已复核两条路径均已补正"}]
        }));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
        for value in ["F1", "withdraw", "已复核两条路径均已补正"] {
            assert!(effects.model_text.contains(value), "撤回正文漏传 {value}: {}", effects.model_text);
        }
        assert_eq!(cp.stage_review_blockers_open, 0);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn stage_review_infra_failure_defers_refund_to_batch_settle() {
        // 阶段审查退款延迟结算契约：回执只标记 refund_pending，
        // 是否真退由批后 settle 依据「在途清空且无 blocker」终态判定。
        let (base, db) = test_db("stage-refund");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        // 台账夹具：阶段批次 sb 单成员 stage-1，回执已消费（终态 timed_out）
        seed_run(&db, "stage-1", "run-1", "sb", "stage_review", "timed_out", true);
        cp.stage_review_batch_id = Some("sb".to_string());
        cp.stage_review_budget_used = 1;

        let r = receipt("review", "stage-1", Some("timeout"), json!({"status":"timed_out"}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
        assert!(effects.stage_refund_pending, "infra 失败应标记待结算");
        assert!(effects.model_text.contains("阶段审查"));

        assert!(cp.settle_stage_review_refund(&db), "在途清空且无 blocker → 应退款");
        assert_eq!(cp.stage_review_budget_used, 0);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn stage_review_refund_withheld_when_blockers_remain() {
        let (base, db) = test_db("stage-norefund");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        // 台账夹具：阶段批次 sb2 两成员，回执均已消费（终态已落库）
        seed_run(&db, "stage-ok", "run-1", "sb2", "stage_review", "succeeded", true);
        seed_run(&db, "stage-bad", "run-1", "sb2", "stage_review", "timed_out", true);
        cp.stage_review_batch_id = Some("sb2".to_string());
        cp.stage_review_budget_used = 1;

        // 先交付一个带 blocker 的成功专家，再收一个 infra 失败专家：
        // 有实质产出 → settle 不退款。
        let ok = receipt(
            "review",
            "stage-ok",
            None,
            json!({
                "status": "succeeded",
                "findings": [{"id":"B1","severity":"blocking","finality":"regardless","location":"a.rs:1","current":"c","why":"w","suggestion":"s","evidence_strength":"confirmed"}],
                "confidence": "confirmed"
            }),
        );
        let eff1 = reduce_child_receipt(&env, &mut cp, &mut context, &ok).await;
        assert!(!eff1.stage_refund_pending);
        assert_eq!(cp.stage_review_blockers_open, 1);

        let bad = receipt("review", "stage-bad", Some("timeout"), json!({"status":"timed_out"}));
        let eff2 = reduce_child_receipt(&env, &mut cp, &mut context, &bad).await;
        assert!(eff2.stage_refund_pending);
        assert!(
            !cp.settle_stage_review_refund(&db),
            "已有专家交付真实 blocking → 本轮有实质产出，不得退款"
        );
        assert_eq!(cp.stage_review_budget_used, 1);

        // 下一批全部超时，旧批次的待核验项不应阻止退还这一轮。
        seed_run(&db, "stage-next", "run-1", "sb3", "stage_review", "timed_out", true);
        cp.stage_review_batch_id = Some("sb3".into());
        cp.stage_review_budget_used += 1;
        let failed = receipt("review", "stage-next", Some("timeout"), json!({"status":"timed_out"}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &failed).await;
        assert!(effects.stage_refund_pending && cp.settle_stage_review_refund(&db));
        assert_eq!(cp.stage_review_budget_used, 1);
        assert_eq!(cp.stage_review_blockers_open, 1);
        assert!(cp.stage_handoff().iter().any(|line| line.contains("stage-ok")));
        let _ = std::fs::remove_dir_all(base);
    }


    #[tokio::test]
    async fn unconfigured_or_exhausted_backup_keeps_parent_repairable_without_third_model_or_approval() {
        for (configured, current) in [("", "primary"), ("backup", "backup")] {
            let (base, db) = test_db("no-auto-backup");
            let mut env = test_env(&db, &base);
            env.reviewer_backup_model = configured;
            let mut context = SandwichContext::new("sys".into(), "goal".into());
            let mut cp = AgentCheckpoint::new("sess-1".into(), &context);
            cp.plan_mode = crate::agent::checkpoint::PlanExecutionMode::CrossReview;
            cp.plan_reviewer_retry_count = 1;
            let phase = cp.plan_phase;
            let identity = crate::agent::child_reviewer::ChildRunIdentity {
 dispatch_input: None,
 execution_config: None,
                task_id:"review-task".into(), attempt_id:1, purpose:Some("plan_review".into()),
                batch_id:Some("batch-stop".into()), contract_id:None, contract_schema:None,
            };
            let id = crate::agent::child_reviewer::begin_child_run_extended(&db,"run-1","sess-1",&base,current,0,"review",None,None,None,&identity).unwrap();
            cp.reviewer_dispatches.insert(id.clone(), PlanReviewerDispatchSnapshot::new(current,"flash","high","",json!({"question":"审查原方案"})).with_purpose("plan_review").with_batch_id("batch-stop"));
            db.0.lock().unwrap().execute("UPDATE agent_child_runs SET status='failed',consumed_at='2026-01-01' WHERE id=?1",[&id]).unwrap();
            cp.set_plan_review_batch("batch-stop",1);
            let r = receipt("review",&id,Some("request_or_stream"),json!({"error":"402 insufficient balance"}));
            let effects=reduce_child_receipt(&env,&mut cp,&mut context,&r).await;
            assert!(effects.redispatched_to.is_none());
            assert!(cp.pending_task_failure.is_none());
            assert!(effects.model_text.contains("ask_human"));
            assert_eq!(crate::agent::plan_gate::check_pre_write_gatekeeper(
                &mut cp, &context, &db, "run-1", 1, false
            ).map(|r| r.route), Some("plan_gatekeeper:reviewer_all_failed".into()));
            assert_eq!(cp.plan_phase,phase,"失败不是批准");
            let n:i64=db.0.lock().unwrap().query_row("SELECT COUNT(*) FROM agent_child_runs",[],|r|r.get(0)).unwrap();
            assert_eq!(n,1,"不能自行找第三个模型重派");
            let _=std::fs::remove_dir_all(base);
        }
    }

    // 经统一 reducer、checkpoint 恢复和实际方案门，覆盖提前失败出口。
    async fn partial_review_case(status: &str, error: Option<&str>, success_first: bool, decision: &str, blocking: bool) {
        let (base, db) = test_db("partial-review-channel");
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.plan_mode = crate::agent::checkpoint::PlanExecutionMode::CrossReview;
        cp.plan_reviewer_retry_count = 1;
        cp.submitted_plan = Some(crate::agent::types::PlanSubmission {
            plan_summary: "按有效结论执行原方案，故障成员不参与裁决".into(), ..Default::default()
        });
        for id in ["good", "bad", "cancelled"] {
            seed_run(&db, id, "run-1", "partial", "plan_review", "running", false);
        }
        db.0.lock().unwrap().execute("UPDATE agent_child_runs SET started_at=?1", [chrono::Utc::now().to_rfc3339()]).unwrap();
        cp.set_plan_review_batch("partial", 3);
        let order = if success_first { ["good", "bad", "cancelled"] } else { ["bad", "cancelled", "good"] };
        for (index, id) in order.into_iter().enumerate() {
            let (state, err) = match id { "good" => ("succeeded", None), "bad" => (status, error), _ => ("cancelled", None) };
            db.0.lock().unwrap().execute(
                "UPDATE agent_child_runs SET status=?1,error_kind=?2,consumed_at='done' WHERE id=?3",
                rusqlite::params![state, err, id]
            ).unwrap();
            // 故障载荷即使夹带 approved 也不能计为批准；取消允许缺 error_kind。
            let mut payload = json!({"decision":decision,"root_cause_verdict":"explains","routing":"certain",
                "confidence":"confirmed","findings":[],"evidence_refs":[],"missing_evidence":[]});
            if id == "good" && blocking {
                payload["findings"] = json!([{"id":"F1","severity":"blocking","finality":"regardless",
                    "location":"src/auth.rs:1","current":"missing guard","why":"真实阻塞","suggestion":"add guard","evidence_strength":"confirmed"}]);
            }
            let mut r = receipt("review", id, err, payload);
            r.status = state.into();
            reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
            assert!(cp.pending_task_failure.is_none(), "{status}/{id}: 不得提前停止父任务");
            if index < 2 {
                assert_eq!(crate::agent::plan_gate::check_pre_write_gatekeeper(
                    &mut cp, &context, &db, "run-1", 1, false
                ).unwrap().route, "plan_gatekeeper:need_wait_reviewer_jobs");
                let remaining:i64 = db.0.lock().unwrap().query_row(
                    "SELECT COUNT(*) FROM agent_child_runs WHERE status='running'", [], |r|r.get(0)
                ).unwrap();
                assert_eq!(remaining, (2-index) as i64, "故障不得取消其余成员");
            }
        }
        let mut restored: AgentCheckpoint = serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
        restored.refresh_consumed_flags(&db);
        assert_eq!(restored.plan_review_deliveries.len(), 1);
        let gate = crate::agent::plan_gate::check_pre_write_gatekeeper(&mut restored, &context, &db, "run-1", 2, false);
        if blocking {
            assert_eq!(gate.unwrap().route, "plan_gatekeeper:blocking_findings_open");
            assert_eq!(restored.last_review_blocking_count, 1);
        } else if decision == "rebuttal" {
            assert_eq!(gate.unwrap().route, "plan_gatekeeper:review_revisions_required");
        } else {
            assert!(gate.is_none(), "一位有效通过且无阻塞即可继续");
            assert!(restored.plan_phase.is_approved());
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn review_channel_one_valid_approval_survives_unavailable_members_in_either_order() {
        for (status, error) in [("failed",Some("request_or_stream")), ("timed_out",Some("timeout")),
            ("invalid_output",Some("invalid_output")), ("cancelled",None), ("interrupted",Some("interrupted"))] {
            for success_first in [true, false] {
                partial_review_case(status, error, success_first, "approved", false).await;
            }
        }
    }

    #[tokio::test]
    async fn review_channel_failures_do_not_erase_real_blockers_or_revision_decisions() {
        partial_review_case("failed",Some("request_or_stream"),true,"approved",true).await;
        partial_review_case("timed_out",Some("timeout"),false,"rebuttal",false).await;
    }

    #[tokio::test]
    async fn review_channel_old_batch_failure_cannot_stop_or_change_current_batch() {
        let (base, db) = test_db("old-channel-failure");
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        seed_run(&db,"old","run-1","old-batch","plan_review","failed",true);
        seed_run(&db,"current","run-1","current-batch","plan_review","running",false);
        cp.set_plan_review_batch("current-batch",1);
        let r=receipt("review","old",Some("request_or_stream"),json!({"status":"failed"}));
        let effects=reduce_child_receipt(&env,&mut cp,&mut context,&r).await;
        assert!(effects.model_text.contains("其他批次"));
        assert!(cp.pending_task_failure.is_none());
        assert!(!cp.plan_reviewer_consumed);
        assert!(cp.plan_review_deliveries.is_empty());
        assert!(effects.redispatched_to.is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn old_batched_reviews_cannot_change_a_reset_task() {
        let (base, db) = test_db("reset-old-batches");
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        cp.submitted_plan = Some(crate::agent::types::PlanSubmission { plan_summary: "新方案".into(), ..Default::default() });
        seed_run(&db, "old-plan", "run-1", "old-plan-batch", "plan_review", "succeeded", true);
        seed_run(&db, "old-stage", "run-1", "old-stage-batch", "stage_review", "succeeded", true);
        let plan = receipt("review", "old-plan", None, json!({"decision":"approved","revised_plan":"旧方案","confidence":"supported","findings":[]}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &plan).await;
        assert!(effects.model_text.contains("其他批次"));
        assert_eq!(cp.submitted_plan.as_ref().unwrap().plan_summary, "新方案");
        assert!(cp.plan_review_deliveries.is_empty());
        let stage = receipt("review", "old-stage", None, json!({"findings":[{"id":"F1","severity":"blocking","why":"旧阶段问题"}]}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &stage).await;
        assert!(effects.model_text.contains("旧阶段批次"));
        assert_eq!(cp.stage_review_blockers_open, 0);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn worker_failure_and_review_parameter_rejection_do_not_fail_parent_task() {
        let (base,db)=test_db("repairable");
        let env=test_env(&db,&base);
        let mut context=SandwichContext::new("sys".into(),"goal".into());
        let mut cp=AgentCheckpoint::new("sess-1".into(),&context);
        for (kind,error) in [("worker","request_or_stream"),("review","input_validation:missing_question")] {
            let r=receipt(kind,"no-row",Some(error),json!({"error":error}));
            reduce_child_receipt(&env,&mut cp,&mut context,&r).await;
            assert!(cp.pending_task_failure.is_none(),"{kind}/{error} should remain repairable");
        }
        let _=std::fs::remove_dir_all(base);
    }

    #[test]
    fn job_result_normalizes_into_delivery_receipt() {
        let job = crate::agent::job_engine::BackgroundJobResult {
            purpose: None,
            job_id: "j-1".to_string(),
            job_type: "child_reviewer".to_string(),
            title: "审查".to_string(),
            status: "succeeded".to_string(),
            duration_ms: 42,
            result_json: json!({"prompt_tokens": 11, "completion_tokens": 7, "findings": []}).to_string(),
            error_kind: None,
            task_id: None,
            attempt_id: 1,
        };
        let r = job.to_delivery_receipt();
        assert_eq!(r.child_run_id, "j-1");
        assert_eq!(r.kind, "review");
        assert_eq!(r.prompt_tokens, 11);
        assert_eq!(r.completion_tokens, 7);
        assert!(r.payload.is_some());
    }

    #[tokio::test]
    async fn contract_schema_violation_downgrades_success_to_invalid_output() {
        // 运行时校验：run 台账带 contract_schema（必填 cve_refs），
        // 交付缺失该字段 → 就地转 invalid_output + contract_violation 标记。
        // 缺必填契约字段不是有效裁决：保留违规台账，未配置备用则失败停止，不能算审查通过。
        let (base, db) = test_db("contract");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let schema = crate::agent::protocol::ContractSchema::new(vec![
            crate::agent::protocol::ContractFieldDef::must_new(
                "cve_refs",
                crate::agent::protocol::ContractFieldType::StringArray,
                "命中的 CVE 编号",
                true,
            ),
        ])
        .with_strict_closed_set(false);
        let identity = crate::agent::child_reviewer::ChildRunIdentity {
 dispatch_input: None,
 execution_config: None,
            task_id: "task-cve".to_string(),
            attempt_id: 1,
            purpose: Some("plan_review".to_string()),
            batch_id: Some("batch-cve".to_string()),
            contract_id: Some("reviewer.v1".to_string()),
            contract_schema: Some(serde_json::to_string(&schema).unwrap()),
        };
        let run_id = crate::agent::child_reviewer::begin_child_run_extended(
            &db, "run-1", "sess-1", &ws, "m1", 0, "review", None, None, None, &identity,
        )
        .unwrap();

        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        // 批次锚点（行已盖 batch-cve 章）+ 模拟回执已消费的生产时序
        cp.set_plan_review_batch("batch-cve", 1);
        db.0.lock().unwrap().execute(
            "UPDATE agent_child_runs SET status='succeeded', consumed_at='2024-01-01' WHERE id=?1",
            rusqlite::params![run_id],
        ).unwrap();

        // 成功交付但缺必填扩展字段：保留机器诊断，主运行只收到简明的未完成说明。
        let r = receipt("review", &run_id, None, json!({"findings": [], "confidence": "high"}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
        assert!(effects.contract_violation.as_deref().unwrap().contains("cve_refs"));
        assert!(effects.model_text.contains("审查未完成"));
        assert!(!effects.model_text.contains("\"findings\""));

        // 对照组：合规交付（带 cve_refs）不应出现违规标记
        let r2 = receipt(
            "review",
            &run_id,
            None,
            json!({"findings": [], "confidence": "high", "cve_refs": ["CVE-2024-1"]}),
        );
        // 注意：同一 run 已消费过的回执由幂等保护跳过副作用，这里只验证校验不触发标记
        let mut receipt2 = r2.clone();
        enforce_delivery_contract(&db, &mut receipt2);
        assert_eq!(receipt2.status, "succeeded", "合规交付不得降级");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn legacy_consumer_schema_is_ignored_at_receipt_but_other_requirements_remain() {
        use crate::agent::protocol::{ContractFieldDef, ContractFieldType, ContractSchema};
        let (base, db) = test_db("retired-consumer-schema");
        let schema = ContractSchema::new([
            ("consumer_verdicts", ContractFieldType::StringArray),
            ("evidence_scope_verdicts", ContractFieldType::StringArray),
            ("root_cause_verdict", ContractFieldType::String),
        ].into_iter().map(|(name, field_type)| ContractFieldDef {
            name: name.into(), field_type, description: name.into(), required: true, allowed_values: None,
        }).collect());
        let original = serde_json::to_string(&schema).unwrap();
        let identity = crate::agent::child_reviewer::ChildRunIdentity {
            contract_schema: Some(original.clone()),
            ..crate::agent::child_reviewer::ChildRunIdentity::fresh("review")
        };
        let id = crate::agent::child_reviewer::begin_child_run_extended(
            &db, "parent", "session", &base, "mock", 0, "review", None, None, None, &identity,
        ).unwrap();
        let payload = json!({"findings":[{"id":"F1","severity":"blocking","location":"src/a.rs:1",
            "current":"旧调用","why":"参数不匹配","suggestion":"修复调用方","evidence_strength":"confirmed"}],
            "confidence":"confirmed", "evidence_scope_verdicts":[], "root_cause_verdict":"explains"});
        let mut accepted = receipt("review", &id, None, payload.clone());
        enforce_delivery_contract(&db, &mut accepted);
        assert_eq!(accepted.status, "succeeded", "缺少旧消费点字段不应拒收");
        assert_eq!(accepted.findings().len(), 1, "真实 finding 保留");
        for field in ["evidence_scope_verdicts", "root_cause_verdict"] {
            let mut incomplete = payload.clone();
            incomplete.as_object_mut().unwrap().remove(field);
            let mut rejected = receipt("review", &id, None, incomplete);
            enforce_delivery_contract(&db, &mut rejected);
            assert_eq!(rejected.status, "invalid_output");
            assert!(rejected.error_kind.unwrap().contains(field));
        }
        let stored: String = db.0.lock().unwrap().query_row(
            "SELECT contract_schema FROM agent_child_runs WHERE id=?1", rusqlite::params![id], |r| r.get(0),
        ).unwrap();
        assert_eq!(stored, original, "不迁移或清理旧台账");
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn contract_violation_verdict_persists_to_ledger_on_commit() {
        // 消费端裁决一致性：reducer 判 invalid_output 后，提交点把裁决
        // 随 applied_at 同事务回写台账——模型所见与库中所记不得分叉。
        let (base, db) = test_db("contract-wb");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let schema = crate::agent::protocol::ContractSchema::new(vec![
            crate::agent::protocol::ContractFieldDef::must_new(
                "cve_refs",
                crate::agent::protocol::ContractFieldType::StringArray,
                "命中的 CVE 编号",
                true,
            ),
        ]);
        let identity = crate::agent::child_reviewer::ChildRunIdentity {
 dispatch_input: None,
 execution_config: None,
            task_id: "task-wb".to_string(),
            attempt_id: 1,
            purpose: Some("worker".to_string()),
            batch_id: None,
            contract_id: None,
            contract_schema: Some(serde_json::to_string(&schema).unwrap()),
        };
        let run_id = crate::agent::child_reviewer::begin_child_run_extended(
            &db, "run-1", "sess-1", &ws, "m1", 0, "worker", None, None, None, &identity,
        )
        .unwrap();
        db.0.lock().unwrap().execute(
            "UPDATE agent_child_runs SET status='succeeded', consumed_at='2024-01-01' WHERE id=?1",
            rusqlite::params![run_id],
        ).unwrap();

        let env = test_env(&db, &ws);
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        // worker 缺必填 cve_refs → 违规裁决透出到 effects
        let r = receipt("worker", &run_id, None, json!({"test_status": "passed", "findings": []}));
        let effects = reduce_child_receipt(&env, &mut cp, &mut context, &r).await;
        assert!(
            effects.contract_violation.is_some(),
            "契约违规必须透出裁决供提交点回写台账"
        );
        let applied = effects.deliver(&mut context, &r).unwrap();
        assert!(context.turns_history.last().unwrap().content.as_str().unwrap()
            .contains("\"execution_status\":\"invalid_output\""));
        crate::agent::checkpoint::save_checkpoint_and_consume(
            &db,
            &mut cp,
            &context,
            &[applied],
        )
        .unwrap();

        let (status, error_kind, applied): (String, Option<String>, Option<String>) = db
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT status, error_kind, applied_at FROM agent_child_runs WHERE id=?1",
                rusqlite::params![run_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "invalid_output", "台账 status 须与消费端裁决一致");
        assert!(
            error_kind.as_deref().unwrap_or("").starts_with("contract_violation"),
            "error_kind 须携带 contract_violation 标记"
        );
        assert!(applied.is_some());
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn crash_between_delivery_and_commit_replays_receipt_once() {
        // P0 全链路崩溃恢复：真实台账行 → poll 投递 → reducer 入账 →
        // （模拟崩溃：commit 未发生，checkpoint/context 丢弃）→ 重建后
        // 回执重投 → 再次入账 → 提交 → 退出信箱。效果恰好一次。
        let (base, db) = test_db("crash-replay");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let env = test_env(&db, &ws);

        let run_id = crate::agent::child_reviewer::begin_child_run(
            &db, "run-1", "sess-1", &ws, "m1", 0, "review", None,
        )
        .unwrap();
        let result_json = json!({
            "child_run_id": run_id,
            "status": "succeeded",
            "findings": [{"id":"F1","severity":"blocking","finality":"regardless","location":"a.rs:1","current":"c","why":"w","suggestion":"s","evidence_strength":"confirmed"}],
            "confidence": "confirmed",
            "evidence_refs": [],
            "missing_evidence": [],
            "duration_ms": 10,
            "completion_tokens": 5
        })
        .to_string();
        crate::agent::child_reviewer::finish_child_run(
            &db, &run_id, "succeeded", 10, 5, 0, None, Some(&result_json),
        );

        // ── 第一遍：投递 + 入账，但"进程"在提交点前崩溃（cp/context 丢弃）──
        {
            let mut context = SandwichContext::new("sys".into(), "goal".into());
            let mut cp = AgentCheckpoint::new("run-1".into(), &context);
            let first = crate::agent::child_reviewer::poll_completed_delivery_receipts(
                &db, "run-1", None,
            )
            .unwrap();
            assert_eq!(first.len(), 1);
            let _effects =
                reduce_child_receipt(&env, &mut cp, &mut context, &first[0]).await;
            // 崩溃：save_checkpoint_and_consume 从未调用，cp/context 随作用域丢弃
        }

        // ── 重启：回执必须重投（applied_at 未落账 → 仍在信箱）──
        let mut context = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("run-1".into(), &context);
        let replayed = crate::agent::child_reviewer::poll_completed_delivery_receipts(
            &db, "run-1", None,
        )
        .unwrap();
        assert_eq!(
            replayed.len(),
            1,
            "已投递未落账的回执崩溃后必须重投，否则永久丢件"
        );
        reduce_child_receipt(&env, &mut cp, &mut context, &replayed[0]).await;
        assert_eq!(
            cp.plan_review_deliveries.len(),
            1,
            "重投后的入账应聚合一份交付"
        );

        crate::agent::checkpoint::save_checkpoint_and_consume(
            &db,
            &mut cp,
            &context,
            &[crate::agent::checkpoint::AppliedReceipt {
                run_id: run_id.clone(),
                verdict: None,
            }],
        )
        .unwrap();

        // ── 提交后：退出信箱，永不再投 ──
        let drained = crate::agent::child_reviewer::poll_completed_delivery_receipts(
            &db, "run-1", None,
        )
        .unwrap();
        assert!(drained.is_empty(), "落账后不得重复投递");

        // 磁盘上的 checkpoint 携带入账效果（交付聚合持久化）
        let persisted = crate::agent::checkpoint::load_checkpoint(&db, "run-1")
            .unwrap()
            .expect("checkpoint 已提交");
        assert_eq!(persisted.plan_review_deliveries.len(), 1);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn explicit_internal_collection_claims_once_and_keeps_original_result() {
        use crate::agent::{
            checkpoint::{load_checkpoint, save_checkpoint},
            child_reviewer::{begin_child_run, finish_child_run, poll_completed_delivery_receipts},
        };
        let (base, db) = test_db("explicit-internal-result");
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("system".into(), "parent goal".into());
        let mut cp = AgentCheckpoint::new(env.session_id.into(), &context);
        save_checkpoint(&db, &mut cp).unwrap();
        let id = begin_child_run(&db, env.parent_run_id, env.session_id, &base, "mock", 0, "task", None).unwrap();
        let summary = "独立子任务摘要🙂";
        let full = format!("{summary}\n{}", "完整证据".repeat(600));
        let result = json!({"handoff_accepted":true,"delivery":{"summary":summary,"output":full}});
        finish_child_run(&db, &id, "succeeded", 1, 0, 0, None, Some(&result.to_string()));
        assert_eq!(poll_completed_delivery_receipts(&db, env.parent_run_id, None).unwrap().len(), 1);
        assert!(collect_task_result(&db, env.session_id, &id, &mut cp, &mut context, true).unwrap());
        assert!(poll_completed_delivery_receipts(&db, env.parent_run_id, None).unwrap().is_empty());
        let persisted = load_checkpoint(&db, env.session_id).unwrap().unwrap();
        let before = serde_json::to_string(&persisted.data).unwrap();
        assert!(!before.contains(summary));
        assert!(before.contains(&id));
        assert!(collect_task(&db, env.session_id, &id, &mut cp, &mut context).unwrap());
        assert_eq!(serde_json::to_string(&cp.data).unwrap(), before);
        assert_eq!(crate::agent::child_task::result(&db, env.session_id, &id).unwrap()["delivery"]["output"], full);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn long_child_receipt_batch_reaches_parent_and_replays_only_until_committed() {
        use crate::agent::{
            agent_mailbox::{replies::read_result, Actor},
            checkpoint::{load_checkpoint, save_checkpoint, save_checkpoint_and_consume_jobs},
            child_reviewer::{begin_child_run, finish_child_run, poll_completed_delivery_receipts},
            child_task::external::{register, store_result},
        };

        let (base, db) = test_db("long-delivery-batch");
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("system".into(), "parent goal".into());
        let mut cp = AgentCheckpoint::new(env.session_id.into(), &context);
        save_checkpoint(env.db, &mut cp).unwrap();
        let mut cases = Vec::new();
        for index in 1..=3 {
            let summary = format!("known conclusion {index}");
            let full = format!("{summary}\n{}\ncomplete-only-marker-{index}", "证据".repeat(4800));
            let id = if index == 2 {
                let id = begin_child_run(
                    env.db, env.parent_run_id, env.session_id, &base, "mock", 0, "task", None,
                ).unwrap();
                let result = json!({"handoff_accepted":true,"delivery":{"summary":summary,"output":full}});
                finish_child_run(env.db, &id, "succeeded", 1, 0, 0, None, Some(&result.to_string()));
                id
            } else {
                let binding = register(
                    env.db, env.session_id, env.parent_run_id, &base, format!("local-task-{index}"),
                    &json!({"task":"mock"}), &json!({"name":"fixture","kind":"codex"}),
                ).unwrap();
                store_result(env.db, &binding, Ok(full.clone()), false, 1).unwrap();
                binding.child_run
            };
            cases.push((id, summary, full));
        }
        let assert_visible = |context: &SandwichContext| {
            let messages = context.assemble_messages();
            assert!(!messages.iter().any(|message|
                message.content.as_str().is_some_and(|text| text.contains("格式或执行错误"))));
            let deliveries: Vec<_> = messages.iter().filter_map(|message| {
                let text = message.content.as_str()?;
                let (_, rest) = text.split_once("【子任务回执】\n")?;
                let (header, body) = rest.split_once('\n')?;
                Some((serde_json::from_str::<Value>(header).unwrap(), body))
            }).collect();
            assert_eq!(deliveries.len(), cases.len());
            for (id, summary, _) in &cases {
                let (header, body) = deliveries.iter()
                    .find(|(header, _)| header["child_run_id"] == id.as_str()).unwrap();
                assert_eq!(header["execution_status"], "succeeded");
                assert_eq!(header["preview_truncated"], true);
                assert_eq!(header["read_full"]["action"], "read_agent_result");
                assert_eq!(header["read_full"]["params"]["child_run_id"], id.as_str());
                assert_eq!(body.matches(summary.as_str()).count(), 1);
                assert!(body.chars().count() < 3100);
            }
        };

        let pending = poll_completed_delivery_receipts(&db, env.parent_run_id, None).unwrap();
        let mut applied = Vec::new();
        for receipt in pending {
            let effects = reduce_child_receipt(&env, &mut cp, &mut context, &receipt).await;
            applied.push(effects.deliver(&mut context, &receipt).unwrap());
        }
        assert_visible(&context);
        db.writer().unwrap().execute_batch(
            "CREATE TEMP TRIGGER reject_receipt_commit BEFORE UPDATE OF applied_at ON agent_child_runs
             BEGIN SELECT RAISE(ABORT, 'fixture: commit failed'); END;",
        ).unwrap();
        assert!(save_checkpoint_and_consume_jobs(&db, &mut cp, &context, &applied, env.parent_run_id, &[]).is_err());
        assert!(load_checkpoint(&db, env.session_id).unwrap().unwrap().data.turns_history.is_empty());
        assert_eq!(poll_completed_delivery_receipts(&db, env.parent_run_id, None).unwrap().len(), 3);

        drop(db);
        let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&base.join("test.db")).unwrap())));
        let env = test_env(&db, &base);
        let mut context = SandwichContext::new("system".into(), "parent goal".into());
        let mut cp = load_checkpoint(&db, env.session_id).unwrap().unwrap();
        cp.restore_context(&mut context);
        let jobs = crate::agent::job_engine::wait_for_jobs(&db, env.parent_run_id, None, 1, None).await.unwrap();
        let mut applied = Vec::new();
        let mut job_ids = Vec::new();
        for job in jobs {
            let receipt = job.to_delivery_receipt();
            let effects = reduce_child_receipt(&env, &mut cp, &mut context, &receipt).await;
            applied.push(effects.deliver(&mut context, &receipt).unwrap());
            job_ids.push(job.job_id);
        }
        save_checkpoint_and_consume_jobs(&db, &mut cp, &context, &applied, env.parent_run_id, &job_ids).unwrap();

        let mut restored = SandwichContext::new("system".into(), "parent goal".into());
        load_checkpoint(&db, env.session_id).unwrap().unwrap().restore_context(&mut restored);
        assert_visible(&restored);
        assert!(poll_completed_delivery_receipts(&db, env.parent_run_id, None).unwrap().is_empty());
        assert!(crate::agent::job_engine::wait_for_jobs(&db, env.parent_run_id, None, 1, None).await.unwrap().is_empty());
        for (id, _, full) in &cases {
            let mut offset = 0;
            let mut raw = String::new();
            loop {
                let page = read_result(
                    &db, &Actor::new(env.parent_run_id, env.session_id),
                    &json!({"child_run_id":id,"view":"result","offset":offset}),
                ).unwrap();
                raw.push_str(page["text"].as_str().unwrap());
                if page["has_more"] == false { break; }
                offset = page["next_offset"].as_u64().unwrap();
            }
            let saved: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(saved["delivery"]["output"], full.as_str());
        }
        drop(db);
        std::fs::remove_dir_all(base).unwrap();
    }

}
