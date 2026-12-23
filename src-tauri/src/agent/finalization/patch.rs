//! A revision is expanded before dispatch. Only the regular finish pipeline can submit it.
use super::{review_submission, AgentCheckpoint, DbState, ReceiptReview, Value};
use crate::agent::types::AgentInstruction;

// Compact JSON cannot contain a literal newline in a string. Only read the final suffix
// from the host-bound rejection receipt, never from arbitrary model-provided output.
const MARKER: &str = "\n\n【终审退回原稿 JSON】\n";

pub(crate) fn archive_rejected(checkpoint: &AgentCheckpoint, text: &mut String) -> bool {
    let (Some(draft), Some(receipt)) = (
        checkpoint.rejected_draft.as_ref(),
        checkpoint.pending_finalization.as_ref(),
    ) else {
        return false;
    };
    if !matches!(receipt.review, ReceiptReview::Failed { .. })
        || !checkpoint
            .last_review_result
            .as_ref()
            .is_some_and(|r| !r.is_service_failure())
        || review_submission(&receipt.finish_payload).as_deref() != Some(&draft.body)
    {
        return false;
    }
    text.push_str(MARKER);
    text.push_str(&receipt.finish_payload.to_string());
    true
}

pub(crate) fn expand_finish_patch(
    db: &DbState,
    session: &str,
    checkpoint: &AgentCheckpoint,
    inst: &mut AgentInstruction,
) -> Result<(), String> {
    if inst.tool.as_deref() != Some("finish_patch") || inst.get_tool() != "finish_patch" {
        return Ok(());
    }
    let params = inst.get_params();
    let id = params["base_output_id"]
        .as_str()
        .ok_or("缺少 base_output_id")?;
    let draft = checkpoint
        .rejected_draft
        .as_ref()
        .filter(|d| d.output_id.as_deref() == Some(id))
        .ok_or("base_output_id 与当前任务最近一次终审退稿不匹配")?;
    let raw = crate::agent::run_trace::get_step_output(db, session, id)?;
    let mut payload: Value = raw
        .rsplit_once(MARKER)
        .and_then(|(_, data)| serde_json::from_str(data).ok())
        .ok_or("回执中未找到完整原稿")?;
    if !payload.is_object() || review_submission(&payload).as_deref() != Some(&draft.body) {
        return Err("原稿与最近一次终审材料不匹配".into());
    }
    for (field, value) in params.as_object().ok_or("params 须为对象")? {
        match field.as_str() {
            "base_output_id" | "edits" => continue,
            "summary" | "details" if value.is_string() => (),
            "artifacts" | "evidence_items" if value.is_array() => (),
            "inherit_parent_context" if value.is_boolean() => (),
            _ => return Err(format!("不支持的字段或类型 {field}")),
        }
        payload[field] = value.clone();
    }
    if let Some(edits) = params.get("edits") {
        let mut groups = std::collections::BTreeMap::<&str, Vec<Value>>::new();
        for edit in edits.as_array().ok_or("edits 须为数组")? {
            let field = edit["field"].as_str().ok_or("edits 每项须指定 field")?;
            if !matches!(field, "summary" | "details") || params.get(field).is_some() {
                return Err("edits 只能修改未整段替换的 summary 或 details".into());
            }
            groups.entry(field).or_default().push(edit.clone());
        }
        for (field, edits) in groups {
            let original = payload[field]
                .as_str()
                .ok_or_else(|| format!("原稿缺少文本字段 {field}"))?;
            payload[field] = Value::String(crate::agent::tools::local_file::revise_text(
                original, &edits, field,
            )?);
        }
    }
    inst.tool = Some("finish".into());
    inst.action = None;
    inst.command = None;
    inst.extra_fields.remove("args");
    inst.params = Some(payload);
    Ok(())
}
