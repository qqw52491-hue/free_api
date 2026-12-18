//! 只在收到回答时把展示过的问题和回答一起追加。普通工具动作的摘要、
//! 单条输出采样和可变化的尾部状态卡都不能代替这份对话。
use crate::agent::{
    checkpoint::{AgentCheckpoint, AgentPhase},
    context::{ChatMessage, SandwichContext},
    run_trace,
    types::DispatchResult,
    work_history::WorkGroup,
};
use crate::db::DbState;
use serde_json::{json, Value};

pub(crate) struct Question {
    message: String,
    form: Option<Value>,
}

impl Question {
    pub(crate) fn new(message: &str, form: Option<&Value>) -> Self {
        // 保留展示文字和全部选项，避免把自定义 HTML、隐藏字段、凭据默认值发回模型。
        let form = form.filter(|v| v.is_object()).map(|form| {
            let mut shown = json!({});
            for key in ["kind", "title", "description", "placeholder"] {
                if let Some(text) = form[key].as_str() {
                    shown[key] = json!(text);
                }
            }
            if let Some(options) = form["options"].as_array() {
                shown["options"] = Value::Array(
                    options
                        .iter()
                        .map(|o| {
                            if !o.is_object() {
                                return o.clone();
                            }
                            let mut option = json!({});
                            for key in ["id", "label", "description"] {
                                if let Some(value) = o.get(key) {
                                    option[key] = value.clone();
                                }
                            }
                            option
                        })
                        .collect(),
                );
            }
            shown
        });
        Self {
            message: message.into(),
            form,
        }
    }

    pub(crate) fn resume(
        cp: &mut AgentCheckpoint,
        context: &mut SandwichContext,
        cursor: Option<&crate::agent::conversation::ConversationCursor>,
    ) -> Option<Self> {
        // 专用门禁与待确认副作用有各自的恢复入口。自动方案卡恢复时会再次展示。
        if cp.phase != AgentPhase::WaitUser
            || cp.pending.is_some()
            || cp.waiting_for_gate_intervention()
            || cp.auto_plan_approval_pending
        {
            return None;
        }
        let message = cp.last_error.as_deref()?;
        let form = cp
            .manual_final_review_form()
            .or_else(|| cp.stage_arbitration.as_ref().map(|r| r.form(message)))
            .or_else(|| {
                cp.prepared_instruction
                    .as_ref()?
                    .get_params()
                    .get("form")
                    .cloned()
            });
        if let Some(cursor) = cursor {
            // 仅跳过本条回复的聊天副本。同文的其他消息仍按原顺序导入。
            cp.data.acknowledged_chat_ids.insert(cursor.id.clone());
            context.queue_claim_chat_id(cursor.id.clone());
        }
        Some(Self::new(message, form.as_ref()))
    }

    fn receipt(&self, reply: &str) -> String {
        let mut text = format!("【原提问】\n{}", self.message);
        if let Some(form) = &self.form {
            text.push_str("\n【提问表单】\n");
            text.push_str(&serde_json::to_string_pretty(form).unwrap_or_default());
        }
        format!("{text}\n【人类回复】\n{reply}")
    }

    pub(crate) fn record(
        &self,
        db: &DbState,
        session: &str,
        step: usize,
        context: &mut SandwichContext,
        description: &str,
        reply: &str,
    ) -> String {
        let id = run_trace::save_step_output_in_group(
            db,
            session,
            step,
            "ask_human",
            description,
            "succeeded",
            &self.receipt(reply),
            WorkGroup::capture(session, context, step).as_ref(),
        )
        .unwrap_or_else(|error| {
            eprintln!("无法保存人工问答回执: {error}");
            "unknown_output_id".into()
        });
        let mut params = json!({"message": self.message});
        if let Some(form) = &self.form {
            params["form"] = form.clone();
        }
        context.add_assistant_raw_message(&json!({"tool":"ask_human","params":params}).to_string());
        context.turns_history.push(ChatMessage {
            role: "user".into(),
            content: json!(format!("【人类回复】\noutput_id: {id}\n{reply}")),
        });
        context.maybe_compact_history();
        id
    }
}

// 仅宿主处理完的真实回答带此标记。UI 仍沿用原 stdout 和聊天消息 ID。
pub(crate) fn recorded_id(result: &DispatchResult) -> Option<String> {
    if result.route != "ask_human_resolved" || !result.success {
        return None;
    }
    let view = result.view.as_ref()?;
    if view["kind"] != "human_reply" {
        return None;
    }
    view["output_id"].as_str().map(str::to_owned)
}

/// 旧回执只有回复。仅在同会话、唯一定位到原步骤且回复逐字相符时，
/// 用原始调用参数补充展示。raw 读取、历史记录及审批状态均不改动。
pub(crate) fn legacy_projection(
    db: &DbState,
    session: &str,
    source: &Value,
    saved: &str,
) -> Option<String> {
    let reply = saved.strip_prefix("人类的回复是: ")?;
    if source["run_location"] != "exact_output_id" {
        return None;
    }
    let conn = db.reader().ok()?;
    let params: String = conn.query_row(
        "SELECT COALESCE(json_extract(s.step_json,'$.params'),json_extract(s.step_json,'$.command'))
         FROM agent_run_steps s JOIN agent_run_traces t ON t.id=s.run_id
         WHERE t.session_id=?1 AND s.run_id=?2 AND s.seq=?3
           AND json_extract(s.step_json,'$.output_id')=?4
           AND lower(json_extract(s.step_json,'$.tool'))='ask_human'
           AND json_extract(s.step_json,'$.status')='succeeded'
           AND json_extract(s.step_json,'$.output')=?5",
        rusqlite::params![session, source["run_id"].as_str()?, source["run_seq"].as_i64()?,
            source["output_id"].as_str()?, saved], |row| row.get(0)
    ).ok()?;
    let params: Value = serde_json::from_str(&params).ok()?;
    let form = params.get("form");
    let message = params["message"]
        .as_str()
        .or_else(|| params["question"].as_str())
        .or_else(|| form?["title"].as_str())
        .or_else(|| form?["description"].as_str())?;
    Some(Question::new(message, form).receipt(reply))
}
