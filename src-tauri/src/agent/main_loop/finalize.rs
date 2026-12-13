//! 终态提交：交付载荷构建、产物登记、checkpoint Done + run trace + 会话消息原子提交。
//! 只有当前版本的就绪验收收据可提交；先构造候选终态，短事务成功后再更新内存。

use crate::agent::checkpoint::AgentCheckpoint;
use crate::agent::context::types::SandwichContext;
use crate::agent::reviewer_gatekeeper::ReviewResult;
use crate::db::DbState;
use serde_json::json;

/// finish 确认提交：mark_done → 使用评估器已规范化并核验的交付载荷
/// → 规范化本轮 finish 附带的产物路径为受管交付物 → 终态短事务原子提交。
/// 返回结构化 emitted_finish 供前端通知使用。
pub(crate) fn commit_completed_run(
    db: &DbState,
    checkpoint: &mut AgentCheckpoint,
    context: &mut SandwichContext,
    run_id: &str,
    final_session_id: &str,
    workspace_dir: &std::path::Path,
    goal: &str,
    run_trace_steps: &[serde_json::Value],
    output_text: &str,
    conversation_model_id: &str,
    reviewer_warnings_delivered: Option<&ReviewResult>,
) -> Result<serde_json::Value, String> {
    let receipt = checkpoint
        .pending_finalization
        .as_ref()
        .filter(|r| r.is_ready() && !r.acceptance_fingerprint.is_empty())
        .ok_or_else(|| "交付未提交：缺少当前版本的就绪验收收据".to_string())?;
    let handoff=crate::agent::execution::runtime::config(db,run_id)?.workflow.completion.as_deref()==Some("handoff");
    if receipt.handoff!=handoff {return Err("执行的交接/交付配置已变化；原收据不能复用，请重新核验。".into());}
    if receipt.acceptance_fingerprint
        != crate::agent::finalization::acceptance_fingerprint(context, checkpoint, &receipt.finish_payload)
    {
        return Err("交付未提交：验收状态在预检后发生变化，请重新核验".into());
    }
    let mut disclosures = receipt.material_notices.iter()
        .map(|notice| format!("材料变化披露：{notice}")).collect::<Vec<_>>();
    if matches!(receipt.review, crate::agent::finalization::ReceiptReview::TakenOverByUser) {
        disclosures.push("终审状态：用户已接管本任务的最终验收，独立 AI 终审未取得结论。".into());
        let confirmed: Vec<_> = checkpoint.manual_final_review_decisions.iter()
            .filter(|decision| decision.confirmed_fixed)
            .map(|decision| format!("FR-{}", decision.finding_id))
            .collect();
        if !confirmed.is_empty() {
            disclosures.push(format!("人工复核确认已修复：{}。", confirmed.join("、")));
        }
    }
    if let crate::agent::finalization::ReceiptVerification::Waived { reason } = &receipt.verification {
        disclosures.push(format!("验证披露：{reason}"));
    }
    let verification_disclosure = (!disclosures.is_empty()).then(|| disclosures.join("\n\n"));
    let mut candidate_context = context.clone();
    let mut candidate = checkpoint.clone();
    if let Some(block) = candidate_context.active_target_block_mut() {
        block.reset_review_retries();
    }
    candidate_context.block_manager.advance_to_next();
    candidate.mark_done(&candidate_context);
    // 当前收据来自本轮评估；不能再用指令里的未规范化副本覆盖已验收正文。
    let finish_payload = receipt.finish_payload.clone();

    let mut persisted_summary = crate::agent::finalization::delivery_body(&finish_payload)
        .unwrap_or_else(|| output_text.to_string());
    // 审查警告必须落在用户可见的持久化摘要里——只塞进 completion_json 结构字段
    // 而聊天消息不展示，等于把"带病交付"静默伪装成"完全成功"。
    if let Some(warnings) = reviewer_warnings_delivered {
        let issue_lines = warnings
            .blocking_issues
            .iter()
            .enumerate()
            .map(|(i, b)| format!("{}. [{}] {}", i + 1, b.file, b.issue))
            .collect::<Vec<_>>()
            .join("\n");
        persisted_summary.push_str(&format!(
            "\n\n---\n\n> ⚠️ **审查警告：经人工仲裁放行，{} 项缺陷未完全收敛**（终审评分 {}/100）：{}\n{}",
            warnings.blocking_issues.len(),
            warnings.score,
            warnings.summary,
            issue_lines
        ));
    }
    if let Some(disclosure) = &verification_disclosure {
        persisted_summary.push_str(&format!("\n\n{}", disclosure));
    }
    // 完成区域展示模型自己的最终回复；若存在审查熔断遗留警告，注入到 emitted_finish
    let mut emitted_finish = match finish_payload {
        serde_json::Value::Object(object) => serde_json::Value::Object(object),
        _ => json!({ "summary": persisted_summary }),
    };
    if let Some(disclosure) = &verification_disclosure {
        if let serde_json::Value::Object(ref mut map) = emitted_finish {
            // 披露追加到最后展示的正文段，不能把完整正文塞回摘要后又展示一次 details。
            if let Some(details) = map.get("details").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                let same = map.get("summary").and_then(|v| v.as_str()) == Some(details);
                let text = format!("{details}\n\n{disclosure}");
                if same { map.insert("summary".into(), json!(text)); }
                map.insert("details".into(), json!(text));
            } else {
                map.insert("summary".into(), json!(persisted_summary));
            }
        }
    }
    if let Some(warnings) = reviewer_warnings_delivered {
        if let serde_json::Value::Object(ref mut map) = emitted_finish {
            map.insert(
                "reviewer_warnings".to_string(),
                json!({
                    "score": warnings.score,
                    "summary": warnings.summary,
                    "blocking_issues": warnings.blocking_issues,
                    "nit_issues": warnings.nit_issues,
                }),
            );
        }
    }
    if let Some(ref receipt) = checkpoint.pending_finalization {
        // 覆盖模型同名字段，实时通知与历史记录共用同一份宿主投影。
        emitted_finish["delivery_facts"] = receipt.delivery_facts(run_id);
        emitted_finish["handoff"]=json!(receipt.handoff);
        if let serde_json::Value::Object(ref mut map) = emitted_finish {
            map.insert(
                "finalization_receipt".to_string(),
                json!(receipt.receipt_id),
            );
            if !receipt.final_review_role_outputs.is_empty() {
                map.insert("final_review_role_outputs".into(), json!(receipt.final_review_role_outputs));
            } else {
                map.remove("final_review_role_outputs");
            }
            if !checkpoint.manual_final_review_decisions.is_empty() {
                map.insert("manual_final_review_decisions".into(), json!(checkpoint.manual_final_review_decisions));
            } else {
                map.remove("manual_final_review_decisions");
            }
        }
    }

    // 🌟 规范化本轮 finish 交付的产物列表：若本轮模型显式附带了文件路径，自动解析绝对路径并登记受管交付物。
    // 产物登记是提交前的派生写入：路径幂等去重，失败降级为原始条目；
    // 它不在终态事务内（register_workspace_artifact 自带锁，嵌套会死锁），
    // 事务回滚时留下的是可去重的普通产物行，不会污染权威终态。
    let mut artifact_disclosures = Vec::new();
    if let serde_json::Value::Object(ref mut map) = emitted_finish {
        if let Some(artifacts_val) = map.get_mut("artifacts") {
            if let Some(arr) = artifacts_val.as_array_mut() {
                let mut resolved_artifacts = Vec::new();
                for item in arr.iter() {
                    let raw_candidate = match item {
                        serde_json::Value::String(s) => Some(s.clone()),
                        serde_json::Value::Object(obj) => obj
                            .get("canonical_path")
                            .or_else(|| obj.get("local_path"))
                            .or_else(|| obj.get("path"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        _ => None,
                    };
                    if let Some(path_str) = raw_candidate {
                        let resolved = crate::agent::path_guard::ensure_readable_path(
                            &path_str, workspace_dir, Some(final_session_id), false,
                        ).map(|path| path.canonical_path).or_else(|error| {
                            let canonical = std::path::Path::new(&path_str).canonicalize().ok();
                            let registered = crate::agent::artifact_manager::list_session_artifacts(db, final_session_id)
                                .unwrap_or_default().into_iter()
                                .any(|record| canonical.as_ref().is_some_and(|path| path == std::path::Path::new(&record.canonical_path)));
                            if registered { Ok(canonical.unwrap()) } else { Err(error) }
                        });
                        let registration = resolved.and_then(|path| {
                            crate::agent::artifact_manager::register_workspace_artifact(
                                db, final_session_id, Some(run_id),
                                &path.to_string_lossy(),
                            )
                        });
                        if let Ok(rec) = registration {
                            resolved_artifacts.push(json!({
                                "artifact_id": rec.id,
                                "name": rec.display_name,
                                "format": rec.format,
                                "kind": rec.kind,
                                "size_bytes": rec.size_bytes,
                                "canonical_path": rec.canonical_path,
                                "local_path": rec.canonical_path,
                            }));
                        } else {
                            if let Err(error) = registration {
                                artifact_disclosures.push(format!("交付文件 {path_str} 未能登记：{error}"));
                            }
                            resolved_artifacts.push(item.clone());
                        }
                    } else {
                        resolved_artifacts.push(item.clone());
                    }
                }
                *artifacts_val = serde_json::Value::Array(resolved_artifacts);
            }
        }
    }
    if !artifact_disclosures.is_empty() {
        let disclosure = artifact_disclosures.join("\n");
        persisted_summary.push_str(&format!("\n\n{disclosure}"));
        if let serde_json::Value::Object(ref mut map) = emitted_finish {
            if let Some(details) = map.get("details").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                let same = map.get("summary").and_then(|v| v.as_str()) == Some(details);
                let updated = format!("{details}\n\n{disclosure}");
                if same { map.insert("summary".into(), json!(updated)); }
                map.insert("details".into(), json!(updated));
            } else {
                map.insert("summary".into(), json!(persisted_summary));
            }
        }
    }

    // ── 终态短事务：checkpoint Done + run trace succeeded + 会话消息原子提交 ──
    crate::agent::finalization::commit_finalization_with_claims(
        db,
        &mut candidate,
        run_id,
        final_session_id,
        goal,
        run_trace_steps,
        &emitted_finish,
        &persisted_summary,
        conversation_model_id,
        &context.pending_claim_chat_ids,
    )?;
    candidate_context.pending_claim_chat_ids.clear();
    *checkpoint = candidate;
    *context = candidate_context;
    Ok(emitted_finish)
}

#[cfg(test)]
#[path = "finalize_tests.rs"]
mod tests;
