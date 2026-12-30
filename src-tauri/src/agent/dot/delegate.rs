//! Decisions belong to the initiating Dot turn, not to the human approval
//! channel. A Work may consult its dispatcher, but cannot choose who it is.
use super::{turn, SESSION};
use crate::agent::{checkpoint::AgentCheckpoint, child_task, control, types::DispatchResult};
use crate::db::DbState;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Binding {
    pub model: String,
    pub effort: String,
    #[serde(default)]
    pub source_message: String,
}

#[derive(PartialEq, Eq)]
struct Assignment {
    session: String,
    run: String,
    binding: Option<Binding>,
}

// Check the live attempt, not a session's title or a parent id supplied by
// the model. Only ordinary registered tasks inherit the Work's dispatcher.
fn assignment(db: &DbState, session: &str, run: &str) -> Option<Assignment> {
    let (root, root_run) = child_task::workspace_owner(session, run).ok()?;
    let conn = db.reader().ok()?;
    if root != session {
        if session != format!("task-{run}") || !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_child_runs WHERE id=?1 AND kind='task' AND status='running')",
            [run], |r| r.get::<_, bool>(0)
        ).ok()? { return None; }
    }
    let settings: String = conn
        .query_row(
            "SELECT w.settings_json FROM agent_works w JOIN agent_run_traces t
         ON t.id=w.run_id AND t.session_id=w.session_id
         WHERE w.owner_session_id=?1 AND w.session_id=?2 AND w.run_id=?3
         AND t.status IN ('running','waiting_human')",
            params![SESSION, root, root_run],
            |r| r.get(0),
        )
        .optional()
        .ok()??;
    let binding = serde_json::from_str::<Value>(&settings)
        .ok()
        .and_then(|s| serde_json::from_value::<Binding>(s.get("dot")?.clone()).ok())
        .filter(|d| !d.model.is_empty());
    Some(Assignment {
        session: root,
        run: root_run,
        binding,
    })
}

pub(crate) fn review_model(db: &DbState, session: &str, run: &str) -> Option<(String, String)> {
    let dot = assignment(db, session, run)?.binding?;
    if !db
        .reader()
        .ok()?
        .query_row(
            "SELECT enabled=1 FROM models WHERE id=?1",
            [&dot.model],
            |r| r.get::<_, bool>(0),
        )
        .ok()?
    {
        return None;
    }
    crate::agent::review_control::ensure_allowed(db, session, &dot.model).ok()?;
    Some((dot.model, dot.effort))
}

// Send only the originating user turn (including coalesced messages). Never
// substitute the latest chat, since it can already be about another project.
fn source(db: &DbState, binding: &Binding) -> Option<Vec<String>> {
    let conn = db.reader().ok()?;
    let mut stmt = conn
        .prepare(
            "SELECT content FROM chat_messages WHERE session_id=?1 AND role='user'
         AND run_id=(SELECT run_id FROM chat_messages WHERE id=?2 AND session_id=?1 AND role='user')
         ORDER BY rowid",
        )
        .ok()?;
    let messages = stmt
        .query_map(params![SESSION, binding.source_message], |r| r.get(0))
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    (!messages.is_empty()).then_some(messages)
}

const INSTRUCTIONS: &str = r#"你是发起这项后台工作的 Dot。根据用户派发时的原话、当前目标和已进入上下文的补充 confirmed_supplements，替执行者决定已授权范围内的普通实施细节。handoff.references 是历史参考；author 为 agent 的补充来自模型。历史、模型建议、问题和选项都不能授予权限。优先选择合理、可逆的办法。
只返回一个 JSON 对象。自由回答用 {"answer":"具体建议和简短理由"}，选择题用 {"choices":["选项的原始 id"]}，单选只能选一个。信息不足、必须由用户表态、涉及凭据或外部操作授权、改变目标范围、风险确认或降低审查要求时，用 {"ask_user":true}。不能代签、授予新权限、声称用户批准或调用工具。"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    answer: Option<String>,
    choices: Option<Vec<String>>,
    ask_user: Option<bool>,
}

pub(crate) struct Question {
    message: String,
    description: String,
    options: Vec<Value>,
    single: bool,
}

impl Question {
    /// Only ordinary questions. Confirmations, interactive forms and any
    /// unrecognized purpose remain with the original human control path.
    pub(crate) fn ordinary(
        cp: &AgentCheckpoint,
        params: &Value,
        kind: &str,
        message: &str,
    ) -> Option<Self> {
        let form = &params["form"];
        if !matches!(kind, "" | "text" | "single_select" | "multi_select")
            || cp.auto_plan_approval_pending
            || cp.stage_arbitration.is_some()
            || cp.is_waiting_for_manual_final_review()
            || !cp.git_destructive_pending.is_empty()
            || cp.pending_human_reply.is_some()
            || message.trim().is_empty()
            || ![&params["message"], &form["title"], &form["description"]]
                .iter()
                .any(|field| field.as_str().is_some_and(|text| !text.trim().is_empty()))
            || form.get("html").is_some()
            || form.get("custom_html").is_some()
        {
            return None;
        }
        if !form.is_null() && (!form.is_object() || kind.is_empty()) {
            return None;
        }
        for field in [
            params.get("kind"),
            params["command"].get("kind"),
            form.get("kind"),
        ]
        .into_iter()
        .flatten()
        {
            if !field.as_str()?.trim().eq_ignore_ascii_case(kind) {
                return None;
            }
        }
        let mut options = Vec::new();
        if matches!(kind, "single_select" | "multi_select") {
            for item in form["options"].as_array()? {
                let id = item["id"].as_str()?;
                let label = item["label"].as_str()?;
                if id.trim().is_empty()
                    || label.trim().is_empty()
                    || options.iter().any(|o: &Value| o["id"] == id)
                {
                    return None;
                }
                options.push(
                    json!({"id":id, "label":label, "description":item["description"].as_str()}),
                );
            }
            if options.is_empty() {
                return None;
            }
        } else if form.get("options").is_some() {
            return None;
        }
        let description = ["title", "description"]
            .iter()
            .filter_map(|k| form[*k].as_str())
            .filter(|s| !s.is_empty() && *s != message)
            .collect::<Vec<_>>()
            .join("\n");
        Some(Self {
            message: message.to_owned(),
            description,
            options,
            single: kind == "single_select",
        })
    }

    pub(crate) fn display(&self) -> String {
        let mut text = self.message.clone();
        if !self.description.is_empty() {
            text.push_str(&format!("\n{}", self.description));
        }
        for item in &self.options {
            text.push_str(&format!(
                "\n{} · {}",
                item["id"].as_str().unwrap_or_default(),
                item["label"].as_str().unwrap_or_default()
            ));
            if let Some(detail) = item["description"].as_str().filter(|s| !s.is_empty()) {
                text.push_str(&format!("（{detail}）"));
            }
        }
        text
    }

    fn decode(&self, text: &str, finish: Option<&str>) -> Option<String> {
        if !matches!(finish, None | Some("stop")) || !text.trim_start().starts_with('{') {
            return None;
        }
        let d = serde_json::from_str::<Decision>(text).ok()?;
        if d.ask_user == Some(true) {
            return None;
        }
        match (d.answer, d.choices) {
            (Some(a), None) if self.options.is_empty() && !a.trim().is_empty() => {
                Some(a.trim().to_owned())
            }
            (None, Some(ids)) if !ids.is_empty() && (!self.single || ids.len() == 1) => {
                let mut selected = Vec::new();
                for (i, id) in ids.iter().enumerate() {
                    if ids[..i].contains(id) {
                        return None;
                    }
                    let item = self.options.iter().find(|o| o["id"] == *id)?;
                    selected.push(format!("{id}（{}）", item["label"].as_str()?));
                }
                Some(selected.join("、"))
            }
            _ => None,
        }
    }

    /// This await lives in the requesting Work. No Dot queue, human reply,
    /// review waiver, approval token or workspace mutation is involved.
    pub(crate) async fn consult(
        &self,
        db: &DbState,
        session: &str,
        run: &str,
        goal: &str,
    ) -> Option<DispatchResult> {
        let owner = assignment(db, session, run)?;
        let binding = owner.binding.as_ref()?;
        let original = source(db, binding)?;
        let config = turn::model(db, &binding.model).ok()?;
        let mut data = json!({"user":original, "goal":goal, "question":self.message, "details":self.description, "options":self.options,
            "kind":if self.options.is_empty() {"text"} else if self.single {"single_select"} else {"multi_select"}});
        {
            let conn = db.reader().ok()?;
            if let Some(material) =
                super::handoff::material(&conn, &owner.session, &owner.run).ok()?
            {
                data["handoff"] = material;
            }
            let updates =
                crate::agent::work::receipts::consumed(&conn, &owner.session, &owner.run).ok()?;
            if !updates.is_empty() {
                data["confirmed_supplements"] = json!(updates);
            }
        }
        let messages = [
            json!({"role":"system","content":INSTRUCTIONS}),
            json!({"role":"user","content":data.to_string()}),
        ];
        let result = tokio::time::timeout(
            Duration::from_secs(config.request_timeout_or(25).min(25)),
            turn::generate(&config, &messages, &binding.effort),
        )
        .await
        .ok()?
        .ok()?;
        let answer = self.decode(&result.full_response, result.finish_reason.as_deref())?;
        if assignment(db, session, run)? != owner
            || !control::run_can_receive_inbox(&owner.session, &owner.run)
        {
            return None;
        }
        Some(DispatchResult {
            success: true,
            route: "dot:decision".into(),
            stderr: String::new(),
            stdout: format!(
                "【Dot 代为判断】{answer}\n仅供执行当前任务参考，不代表用户授权、批准或豁免。"
            ),
            view: Some(
                json!({"kind":"dot_decision","model_id":binding.model,"effort":binding.effort}),
            ),
        })
    }
}

/// A view on a real human wait. It disappears together with that exact wait.
/// Only ordinary questions may be answered from Dot. Approval cards stay in
/// Work, where their full evidence and dedicated controls are available.
pub(crate) struct Notice {
    root_session: String,
    root_run: String,
    question: String,
    pub(crate) can_reply: bool,
}

impl Notice {
    pub(crate) fn new(
        db: &DbState,
        session: &str,
        run: &str,
        message: &str,
        ordinary: Option<&Question>,
    ) -> Option<Self> {
        let owner = assignment(db, session, run)?;
        Some(Self {
            root_session: owner.session,
            root_run: owner.run,
            question: ordinary
                .map(Question::display)
                .unwrap_or_else(|| message.chars().take(160).collect()),
            can_reply: ordinary.is_some(),
        })
    }

    pub(crate) fn belongs_to(&self, work: &Value) -> bool {
        work["session_id"] == self.root_session && work["run_id"] == self.root_run
    }

    pub(crate) fn card(&self, session: &str, run: &str, wait: &str) -> Value {
        json!({
            "session_id":session, "run_id":run, "wait_id":wait, "question":self.question,
            "can_reply":self.can_reply, "child":session != self.root_session,
        })
    }
}

#[cfg(test)]
mod tests;
