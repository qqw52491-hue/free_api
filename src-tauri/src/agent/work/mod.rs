//! Detached Work uses the normal root executor. A conversation owns only the
//! Work it started. A cross-session read or a child run grants no control.
mod admission;
mod dot_watch;
pub(crate) mod receipts;
mod runtime;
#[cfg(test)]
mod tests;
mod views;
pub(crate) mod wake;

use crate::agent::{
    checkpoint::save_checkpoint,
    control,
    loop_runner::DispatchCtx,
    types::{AgentInstruction, DispatchResult},
};
use crate::db::DbState;
pub(super) use admission::verify_project;
pub(crate) use admission::Settings as WorkSettings;
pub(crate) use runtime::{enter_workspace, opening_message};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
pub(super) use views::dot_result;
pub(crate) fn dot_works(conn: &Connection, links: &[String]) -> Result<Vec<Value>, String> {
    let mut works = views::dot_works(conn, links, 30)?;
    control::project_dot_questions(&mut works, control::DotQuestions::Cards);
    Ok(works)
}

/// The live set and the exact references in the visible chat survive the
/// cut on *recent* jobs. A question never exposes reply handles to the model.
pub(super) fn dot_context(db: &DbState, links: &[String]) -> Result<Value, String> {
    let mut works = views::dot_works(&*db.reader()?, links, 8)?;
    control::project_dot_questions(&mut works, control::DotQuestions::Counts);
    Ok(json!({"works":works}))
}
pub(crate) use views::{dismiss_notice, notices, pending_updates, record_entry};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Workspace {
    #[default]
    Private,
    CurrentProject,
    Project,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Start {
        goal: String,
        title: Option<String>,
        #[serde(default)]
        workspace: Workspace,
        // Keep the fingerprint of pre-project requests intact on replay.
        #[serde(skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        request_id: Option<String>,
    },
    Projects {
        query: Option<String>,
        #[serde(default)]
        offset: u32,
        limit: Option<u32>,
    },
    List {
        #[serde(default)]
        offset: u32,
        limit: Option<u32>,
    },
    Status {
        work_id: String,
        #[serde(default)]
        offset: u32,
    },
    Supplement {
        work_id: String,
        run_id: String,
        message: String,
    },
    Cancel {
        work_id: String,
        run_id: String,
    },
    Resume {
        work_id: String,
        run_id: String,
    },
}

pub(crate) fn parse(action: &str, params: &Value) -> Result<Request, String> {
    let mut args = params
        .as_object()
        .cloned()
        .ok_or("work 的 params 必须是对象。")?;
    let outer = action.trim().to_ascii_lowercase();
    if !outer.is_empty() && outer != "work" {
        if args
            .get("action")
            .is_some_and(|v| !v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(&outer)))
        {
            return Err("work 的两处 action 不一致，请只传 params.action。".into());
        }
        args.insert("action".into(), json!(outer));
    }
    for value in args.values_mut() {
        if let Value::String(s) = value {
            *s = s.trim().to_string();
        }
    }
    if let Some(Value::String(s)) = args.get_mut("action") {
        s.make_ascii_lowercase();
        if s == "answer" {
            return Err("人工回答只能由用户在 Work 原问题上提交。用 work.status 查看等待状态和会话编号，补充要求不能代答。".into());
        }
    }
    let req: Request = serde_json::from_value(Value::Object(args))
        .map_err(|e| format!("work 参数错误（{e}）。action 可用 projects/start/list/status/supplement/cancel/resume，未执行。"))?;
    let check = |name: &str, s: &str| {
        if s.is_empty() {
            Err(format!("work 的 {name} 不能为空。"))
        } else {
            Ok(())
        }
    };
    match &req {
        Request::Start {
            goal,
            request_id,
            workspace,
            project_id,
            ..
        } => {
            check("goal", goal)?;
            match (workspace, project_id.as_deref()) {
                (Workspace::Project, Some(id)) => check("project_id", id)?,
                (Workspace::Project, None) => {
                    return Err("指定项目需要 project_id，可用 work.projects 查已登记项目。".into())
                }
                (_, Some(_)) => {
                    return Err("project_id 仅与 workspace=project 一起使用，未创建 Work。".into())
                }
                _ => {}
            }
            if let Some(key) = request_id {
                check("request_id", key)?;
            }
        }
        Request::Projects { limit: Some(n), .. } | Request::List { limit: Some(n), .. }
            if !(1..=30).contains(n) =>
        {
            return Err("work 列表的 limit 范围是 1 到 30。".into())
        }
        Request::Projects { .. } | Request::List { .. } => {}
        Request::Status { work_id, .. } => check("work_id", work_id)?,
        Request::Supplement {
            work_id, run_id, ..
        }
        | Request::Cancel { work_id, run_id }
        | Request::Resume { work_id, run_id } => {
            check("work_id", work_id)?;
            check("run_id", run_id)?;
            if let Request::Supplement { message, .. } = &req {
                check("message", message)?;
            }
        }
    }
    Ok(req)
}

struct Source<'a> {
    session: &'a str,
    run: &'a str,
    task: &'a str,
    step: usize,
}

impl Source<'_> {
    /// Only a live, host-owned root may create or control detached work.
    fn verify(&self, conn: &Connection) -> Result<(), String> {
        let allowed: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_run_traces t JOIN chat_sessions s ON s.id=t.session_id
             WHERE t.id=?1 AND t.session_id=?2 AND t.history_task_id=?3 AND t.status='running'
               AND s.id NOT LIKE 'agent-evaluation-%'
               AND NOT EXISTS(SELECT 1 FROM agent_child_runs c WHERE c.id=t.id)
               AND NOT EXISTS(SELECT 1 FROM agent_child_runs c WHERE c.id=substr(s.id,6) AND s.id='task-'||c.id))",
            params![self.run,self.session,self.task], |r|r.get(0),
        ).map_err(|e| e.to_string())?;
        if !allowed
            || self.task.is_empty()
            || control::active_execution_run_id(self.session)?.as_deref() != Some(self.run)
        {
            return Err(
                "work 仅供执行中的普通主对话和独立 Work 使用。子任务和审查员请交给所属主对话处理。"
                    .into(),
            );
        }
        Ok(())
    }
}

fn target(conn: &Connection, owner: &str, id: &str, run: &str) -> Result<String, String> {
    conn.query_row(
        "SELECT w.session_id FROM agent_works w JOIN chat_sessions s ON s.id=w.session_id
         WHERE w.owner_session_id=?1 AND w.id=?2 AND w.run_id=?3",
        params![owner, id, run],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())?
    .ok_or_else(|| {
        "当前对话没有这次 Work 执行，未提交操作。请用 work.list 核对 work_id 和最新 run_id。".into()
    })
}

async fn execute(ctx: &DispatchCtx<'_>, req: Request) -> Result<Value, String> {
    let source = Source {
        session: ctx.final_session_id,
        run: ctx.parent_run_id,
        task: &ctx.context.history_task_id,
        step: ctx.step_id,
    };
    execute_for(ctx.app, ctx.state.inner(), source, req, || {
        admission::Settings::capture(ctx)
    })
    .await
}

/// Dot has its own foreground turn, with the same root ownership checks,
/// recorded receipts, workspace locks and cancellation as any other owner.
pub(super) async fn from_dot(
    app: &tauri::AppHandle,
    db: &DbState,
    run: &str,
    step: usize,
    req: Request,
    settings: WorkSettings,
) -> Result<Value, String> {
    let source = Source {
        session: super::dot::SESSION,
        run,
        task: run,
        step,
    };
    execute_for(app, db, source, req, || Ok(settings)).await
}

/// A message typed into a specific card has a human author. Keep it in the
/// normal user inbox, separate from model-generated Work supplements.
pub(super) fn dot_user_message(
    db: &DbState,
    work: &str,
    run: &str,
    id: &str,
    text: &str,
    attachments: &[crate::agent::dot::files::Upload],
) -> Result<Value, String> {
    let session = {
        let conn = db.reader()?;
        let session = target(&conn, super::dot::SESSION, work, run)?;
        admission::verify_project(&conn, &session, run)?;
        session
    };
    let ack =
        crate::agent::inbox::send_registered(db, &session, run, id, text, |tx, input, replay| {
            target(tx, super::dot::SESSION, work, run)?;
            receipts::record(tx, work, run, input, "user", attachments, replay)
        })?;
    Ok(
        json!({"work_id":work, "run_id":run, "session_id":session, "accepted":true,
        "input_id":ack["id"],"pending":ack["pending"],"replayed":ack["replayed"]}),
    )
}

async fn execute_for(
    app: &tauri::AppHandle,
    db: &DbState,
    source: Source<'_>,
    req: Request,
    settings: impl FnOnce() -> Result<WorkSettings, String>,
) -> Result<Value, String> {
    {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        source.verify(&conn)?;
    }
    match &req {
        Request::Start { .. } | Request::Resume { .. } => {
            let settings = settings()?;
            let (receipt, launch) = admission::admit(db, &source, &req, settings)?;
            if let Some(launch) = launch {
                if source.session == super::dot::SESSION {
                    tauri::async_runtime::spawn(dot_watch::monitor(
                        db.clone(), launch.session.clone(), launch.run.clone(),
                    ));
                }
                runtime::spawn(app.clone(), launch);
            }
            Ok(receipt)
        }
        Request::Supplement { .. } => admission::supplement(db, &source, &req),
        Request::Cancel { work_id, run_id } => cancel(db, source.session, work_id, run_id).await,
        _ => read_query(db, source.session, &req),
    }
}

// Dot can read the same local projections without taking a root lease while
// waiting for the chat model. A query cannot change or launch a Work.
pub(super) fn dot_query(db: &DbState, req: &Request) -> Result<Value, String> {
    let mut result = read_query(db, super::dot::SESSION, req)?;
    if let Request::Status { work_id, .. } = req {
        if let Some(run) = result["run_id"].as_str() {
            let findings = super::dot::recent_findings(&*db.reader()?, work_id, run, 3)
                .map_err(|e| e.to_string())?;
            if !findings.is_empty() {
                result["recent_findings"] = json!(findings);
            }
        }
    }
    // The parent may still be running while a child waits for the user.
    // Chat needs to know that without receiving the child's form or reply handle.
    let rows = match req {
        Request::List { .. } => result["works"].as_array_mut().map(Vec::as_mut_slice),
        Request::Status { .. } => Some(std::slice::from_mut(&mut result)),
        _ => None,
    };
    if let Some(rows) = rows {
        control::project_dot_questions(rows, control::DotQuestions::Counts);
    }
    Ok(result)
}

fn read_query(db: &DbState, session: &str, req: &Request) -> Result<Value, String> {
    match req {
        Request::List { offset, limit } => views::list(db, session, *offset, limit.unwrap_or(10)),
        Request::Projects {
            query,
            offset,
            limit,
        } => views::projects(
            db,
            query.as_deref().unwrap_or_default(),
            *offset,
            limit.unwrap_or(10),
        ),
        Request::Status { work_id, offset } => views::status(db, session, work_id, *offset),
        _ => Err("只读查询仅支持 projects、list 和 status，未执行操作。".into()),
    }
}

async fn cancel(db: &DbState, owner: &str, work: &str, run: &str) -> Result<Value, String> {
    let session = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        target(&conn, owner, work, run)?
    };
    let ack = control::cancel_run(&session, Some(run)).await?;
    if !ack.delivered {
        return Err("停止请求未送达，请用 work.status 核对当前执行。".into());
    }
    Ok(
        json!({"work_id":work,"run_id":run,"session_id":session,"stop_requested":true,
        "note":"停止请求已送达，终态以 work.status 为准。独立启动的其他 Work 不受影响。"}),
    )
}

pub(super) async fn dispatch(
    ctx: &mut DispatchCtx<'_>,
    inst: &AgentInstruction,
) -> Result<DispatchResult, String> {
    let req = match parse(&inst.get_action(), &inst.get_params()) {
        Ok(req) => req,
        Err(e) => return Ok(crate::agent::tools::input_validation::rejection(e)),
    };
    let action = inst.get_action().to_ascii_lowercase();
    if ctx
        .checkpoint
        .prepare_tool(inst.clone(), ctx.context)
        .requires_pending()
    {
        save_checkpoint(ctx.state.inner(), ctx.checkpoint)?;
    }
    let result = execute(ctx, req).await;
    let (success, stdout, stderr) = match result {
        Ok(body) => (true, body.to_string(), String::new()),
        Err(error) => (false, String::new(), error),
    };
    Ok(DispatchResult {
        success,
        stdout,
        stderr,
        route: format!("work:{action}"),
        view: None,
    })
}
