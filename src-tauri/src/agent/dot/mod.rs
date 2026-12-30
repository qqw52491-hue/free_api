//! A permanent desktop thread. Work uses the standard root executor. Questions
//! and independent review fallback run on Work's side, never on the chat queue.
pub(crate) mod delegate;
pub(crate) mod files;
pub(crate) mod handoff;
pub(crate) mod models;
mod recall;
mod reply;
mod store;
#[cfg(test)]
mod tests;
mod turn;
mod updates;

use super::{channel, checkpoint::PlanExecutionMode, control, router::ModelRoutingConfig, work};
use crate::db::DbState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::VecDeque, sync::Mutex};
use tauri::{AppHandle, Manager, State};
use tokio::sync::Notify;
use uuid::Uuid;

pub(crate) use store::{link, progress};
pub(super) use updates::recent_findings;
pub(crate) const SESSION: &str = "dot-home";

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Chat,
    Subtask,
    Work { project_id: Option<String> },
    Supplement { work_id: String, run_id: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    id: String,
    text: String,
    action: Action,
    #[serde(default)]
    options: handoff::Options,
    model: String,
    #[serde(default = "crate::llm::default_effort")]
    effort: String,
    #[serde(skip, default = "default_delegate")]
    delegate: bool,
    #[serde(skip)]
    work_mode: models::Mode,
    routing: ModelRoutingConfig,
    plan_mode: PlanExecutionMode,
    retries: u32,
}

fn default_delegate() -> bool {
    true
}

impl Input {
    fn message_id(&self) -> String {
        format!("dot-user-{}", self.id)
    }

    fn settings(&self) -> work::WorkSettings {
        work::WorkSettings {
            handoff: None,
            routing: self.routing.clone(),
            plan_mode: self.plan_mode,
            auto_pilot: self.plan_mode != PlanExecutionMode::PlanApproval,
            retries: self.retries.clamp(1, 100),
            mobile: false,
            mobile_role: None,
            dot: (self.delegate && !self.model.trim().is_empty()).then(|| delegate::Binding {
                model: self.model.clone(),
                effort: self.effort.clone(),
                source_message: self.message_id(),
            }),
        }
    }

    fn joins(&self, first: &Self) -> bool {
        matches!(self.action, Action::Chat)
            && self.options == first.options
            && self.model == first.model
            && self.effort == first.effort
            && self.delegate == first.delegate
            && self.work_mode == first.work_mode
            && self.plan_mode == first.plan_mode
            && self.retries == first.retries
            && json!(self.routing) == json!(first.routing)
    }
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Input>,
    running: bool,
}

#[derive(Default)]
pub(crate) struct Inbox {
    queue: Mutex<Queue>,
    changed: Notify,
}

impl Inbox {
    fn state(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn take_direct(&self) -> Option<Input> {
        let mut queue = self.state();
        let index = queue
            .pending
            .iter()
            .position(|m| !matches!(m.action, Action::Chat))?;
        queue.pending.remove(index)
    }
    fn has_followup(&self, first: &Input) -> bool {
        self.state().pending.front().is_some_and(|m| m.joins(first))
    }
    fn take_followups(&self, first: &Input) -> Vec<Input> {
        let mut queue = self.state();
        let count = queue.pending.iter().take_while(|m| m.joins(first)).count();
        queue.pending.drain(..count).collect()
    }
}

#[tauri::command]
pub(crate) async fn dot_send(
    app: AppHandle,
    mut input: Input,
    delegate: Option<bool>,
    work_mode: Option<models::Mode>,
) -> Result<Value, String> {
    input.delegate = delegate.unwrap_or_else(default_delegate);
    // A legacy UI passes an already resolved routing snapshot.
    input.work_mode = work_mode.unwrap_or_default();
    input.id = Uuid::parse_str(&input.id)
        .map_err(|_| "消息编号无效，未发送。")?
        .to_string();
    input.text = input.text.trim().to_owned();
    if input.text.is_empty() {
        return Err("不能发送空消息。".into());
    }
    input.options.validate(&input.action)?;
    let inbox = app.state::<Inbox>();
    let start = {
        // Keep persistence order and queue order identical across windows.
        let mut queue = inbox.state();
        if !store::accept(app.state::<DbState>().inner(), &input)? {
            return Ok(json!({"accepted":true, "replayed":true}));
        }
        queue.pending.push_back(input);
        !std::mem::replace(&mut queue.running, true)
    };
    if start {
        tauri::async_runtime::spawn(drain(app.clone()));
    } else {
        inbox.changed.notify_one();
    }
    channel::notify_session_event(SESSION, "dot_input");
    Ok(json!({"accepted":true, "replayed":false}))
}

#[derive(Deserialize)]
pub(crate) struct Tray {
    subtasks: bool,
    limit: u32,
    expanded: Option<handoff::Attempt>,
}

#[tauri::command]
pub(crate) async fn dot_snapshot(
    state: State<'_, DbState>,
    inbox: State<'_, Inbox>,
    before_id: Option<String>,
    linked_work_ids: Option<Vec<String>>,
    tray: Option<Tray>,
) -> Result<Value, String> {
    let busy = inbox.state().running;
    store::snapshot(
        state.inner(),
        before_id.as_deref(),
        busy,
        linked_work_ids.unwrap_or_default(),
        tray,
    )
}

/// Expose the existing session in Tasks without starting or resuming a run.
#[tauri::command]
pub(crate) async fn dot_promote_work(
    state: State<'_, DbState>,
    work_id: String,
    run_id: String,
) -> Result<(), String> {
    let session = store::promote(state.inner(), &work_id, &run_id)?;
    channel::notify_session_event(&session, "dot_promoted");
    Ok(())
}

/// Explicit buttons already identify the exact destination. Service them even
/// while a remote model request is outstanding. Only this worker commits
/// actions; a model call has no workspace lock, ownership or mutating tools.
async fn drain(app: AppHandle) {
    let inbox = app.state::<Inbox>();
    let db = app.state::<DbState>();
    loop {
        let input = {
            let mut queue = inbox.state();
            let Some(input) = queue.pending.pop_front() else {
                queue.running = false;
                break;
            };
            input
        };
        if matches!(input.action, Action::Chat) {
            let run = Uuid::new_v4().to_string();
            if let Err(e) = store::begin(&db, &run, &input) {
                published(Err(e));
                continue;
            }
            let decision = chat(&app, &db, &inbox, &input, &run).await;
            published(commit(&app, &db, &input, &run, decision).await);
        } else {
            published(direct(&app, &db, input).await);
        }
    }
    channel::notify_session_event(SESSION, "dot_idle");
    work::wake::on_idle(&db, SESSION);
}

fn published(result: Result<(), String>) {
    match result {
        Ok(()) => channel::notify_session_event(SESSION, "message"),
        Err(error) => eprintln!("[dot] 保存对话失败 {error}"),
    }
}

async fn direct(app: &AppHandle, db: &DbState, input: Input) -> Result<(), String> {
    let run = Uuid::new_v4().to_string();
    store::begin(db, &run, &input)?;
    let decision = match &input.action {
        Action::Subtask => {
            // Use staged display names only. Keep the user's request as the actual goal.
            let title = match input.options.attachments.as_slice() {
                [] => None,
                [file] => Some(file.name.clone()),
                [first, ..] => Some(format!(
                    "{} 等 {} 个附件",
                    first.name,
                    input.options.attachments.len()
                )),
            };
            work::parse(
                "work",
                &json!({"action":"start","goal":input.text,"title":title}),
            )
        }
        Action::Work { project_id } => work::parse(
            "work",
            &json!({
                "action":"start", "goal": input.text, "project_id":project_id,
                "workspace": if project_id.is_some() {"project"} else {"private"}
            }),
        ),
        Action::Supplement { work_id, run_id } => Ok(work::Request::Supplement {
            work_id: work_id.clone(),
            run_id: run_id.clone(),
            message: input.text.clone(),
        }),
        Action::Chat => return Err("聊天需要使用对话入口。".into()),
    };
    commit(
        app,
        db,
        &input,
        &run,
        decision.map(|req| turn::Decision::Work(req, Default::default())),
    )
    .await
}

/// New chat messages can replace unfinished generation and its read-only
/// lookups. Never interrupt or retry a mutation once admitted.
async fn chat(
    app: &AppHandle,
    db: &DbState,
    inbox: &Inbox,
    input: &Input,
    run: &str,
) -> Result<turn::Decision, String> {
    loop {
        store::extend(db, run, &inbox.take_followups(input))?;
        let plan = turn::plan(db, input, run);
        tokio::pin!(plan);
        loop {
            while let Some(command) = inbox.take_direct() {
                published(direct(app, db, command).await);
            }
            if inbox.has_followup(input) {
                break;
            }
            tokio::select! {
                biased;
                _=inbox.changed.notified()=>continue,
                result=&mut plan=>{
                    if inbox.has_followup(input) {break;}
                    return result;
                }
            }
        }
    }
}

async fn commit(
    app: &AppHandle,
    db: &DbState,
    input: &Input,
    run: &str,
    decision: Result<turn::Decision, String>,
) -> Result<(), String> {
    let (request, mut start) = match decision {
        Err(e) => return store::finish(db, run, &e, &[], None, true),
        Ok(turn::Decision::Text(text)) => {
            return store::finish(db, run, &text, &[], Some(&input.model), false)
        }
        Ok(turn::Decision::Work(req, answer)) => (req, answer),
    };
    let _owner = match control::SessionExecutionOwner::acquire(SESSION, run) {
        Ok(lease) => lease,
        Err(reason) => {
            return store::finish(
                db,
                run,
                &format!("后台操作未提交。{reason}"),
                &[],
                None,
                true,
            )
        }
    };
    control::finish_run_recovery(run);
    use work::Request;
    let stopping = matches!(request, Request::Cancel { .. });
    let answer = start.answer.take();
    let mut settings = input.settings();
    if matches!(request, Request::Start { .. }) {
        settings.handoff = Some(handoff::Brief::from_input(input, start));
    }
    let reply = match request {
        // A receipt supplies the live status. Store only an actual reply here.
        Request::Start { .. } => answer.as_deref().unwrap_or_default(),
        Request::Resume { .. } => "已让后台继续处理。",
        Request::Supplement { .. } => "已把补充发给后台。",
        Request::Cancel { .. } => "停止请求已送达。",
        _ => {
            return store::finish(
                db,
                run,
                "这次只查询了进度，没有修改后台工作。",
                &[],
                None,
                true,
            )
        }
    };
    let result = if let Action::Supplement { work_id, run_id } = &input.action {
        work::dot_user_message(
            db,
            work_id,
            run_id,
            &input.id,
            &input.text,
            &input.options.attachments,
        )
    } else {
        work::from_dot(app, db, run, 1, request, settings).await
    };
    match result {
        Ok(receipt) => {
            let accepted = if stopping {
                "stop_requested"
            } else {
                "accepted"
            };
            if receipt[accepted] != true
                || !["work_id", "run_id"].iter().all(|key| {
                    receipt[*key]
                        .as_str()
                        .is_some_and(|id| !id.trim().is_empty())
                })
            {
                return store::finish(
                    db,
                    run,
                    "未取得完整的后台回执，请先打开后台核对任务状态。",
                    &[],
                    None,
                    true,
                );
            }
            let mut link = json!({"work_id":receipt["work_id"],"run_id":receipt["run_id"]});
            if let Some(id) = receipt["input_id"].as_str() {
                link["input_id"] = json!(id);
            }
            let reply = if receipt["replayed"] == true {
                "这项请求已经受理，没有重复执行。"
            } else {
                reply
            };
            store::finish(db, run, reply, &[link], None, false)
        }
        Err(e) => store::finish(db, run, &format!("后台操作未受理。{e}"), &[], None, true),
    }
}
