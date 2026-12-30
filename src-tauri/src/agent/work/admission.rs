//! A launch is committed before returning to the model. The work, session,
//! opening message, trace and replay receipt share a single transaction.
use super::*;
use crate::agent::{
    channel,
    checkpoint::PlanExecutionMode,
    child_reviewer::MAX_TOTAL_CHILDREN_PER_RUN,
    control::{SessionExecutionOwner, StartingSessionGuard},
    router::{MobileRunSettings, ModelRoutingConfig},
};
use crate::commands::projects;
use chrono::Utc;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Settings {
    pub routing: ModelRoutingConfig,
    pub auto_pilot: bool,
    pub plan_mode: PlanExecutionMode,
    pub retries: u32,
    pub mobile: bool,
    pub mobile_role: Option<String>,
    // Bound at Dot dispatch, never inherited by a Work that starts its own Work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dot: Option<crate::agent::dot::delegate::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<crate::agent::dot::handoff::Brief>,
}

impl Settings {
    pub(super) fn capture(ctx: &DispatchCtx<'_>) -> Result<Self, String> {
        let mut routing = ctx.model_routing.clone();
        routing.stages = ctx.checkpoint.stages.clone();
        let retries = channel::runs_store()
            .lock()
            .map_err(|e| e.to_string())?
            .get(ctx.parent_run_id)
            .map(|r| r.llm_retries)
            .unwrap_or(crate::agent::main_loop::DEFAULT_TRANSIENT_LLM_REQUEST_RETRIES);
        Ok(Self {
            dot: None,
            handoff: None,
            mobile: routing.mobile_run.is_some(),
            mobile_role: routing
                .mobile_run
                .as_ref()
                .and_then(|m| m.role_card.as_ref())
                .map(|c| c.name.clone()),
            routing,
            auto_pilot: ctx.checkpoint.auto_pilot,
            plan_mode: ctx.checkpoint.plan_mode,
            retries,
        })
    }

    pub fn validate(&mut self, conn: &Connection) -> Result<(), String> {
        self.routing.validate_desktop_start(conn)?;
        self.routing
            .stages
            .validate(Some(self.plan_mode.as_str()))?;
        if self.mobile {
            let role_card = self
                .mobile_role
                .as_ref()
                .map(|name| {
                    crate::agent::tools::role_manager::resolve_enabled_card_on(conn, name)
                        .map_err(|e| e.to_string())?
                        .ok_or("Work 使用的角色已停用或已移除。".to_string())
                })
                .transpose()?;
            self.routing.mobile_run = Some(Box::new(MobileRunSettings { role_card }));
        }
        Ok(())
    }
}

pub(super) struct Launch {
    pub session: String,
    pub run: String,
    pub goal: String,
    pub settings: Settings,
    pub resume: bool,
    pub owner: SessionExecutionOwner,
    pub starting: StartingSessionGuard,
}

/// A retry on another physical run must see the same receipt. An explicit
/// request_id also supports a deliberate retry at a later step of this task.
struct Identity {
    key: String,
    payload: String,
}

impl Identity {
    fn new(src: &Source, req: &Request) -> Result<Self, String> {
        let key = match req {
            Request::Start {
                request_id: Some(id),
                ..
            } => json!([src.task, "explicit", id]),
            _ => json!([src.task, "step", src.step]),
        };
        Ok(Self {
            key: format!("{:x}", Sha256::digest(key.to_string())),
            payload: format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(req).map_err(|e| e.to_string())?)
            ),
        })
    }

    fn replay(&self, conn: &Connection, owner: &str) -> Result<Option<Value>, String> {
        let row = conn.query_row(
            "SELECT r.payload_hash,r.work_id,r.target_session_id,r.run_id,w.id IS NOT NULL
             FROM agent_work_requests r LEFT JOIN agent_works w ON w.id=r.work_id AND w.session_id=r.target_session_id
             WHERE r.session_id=?1 AND r.request_key=?2",
            params![owner,self.key],
            |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,bool>(4)?))
        ).optional().map_err(|e|e.to_string())?;
        let Some((payload, work, session, run, exists)) = row else {
            return Ok(None);
        };
        if self.payload != payload {
            return Err("本次提交标识已绑定另一份 Work 请求，未重复执行。".into());
        }
        if !exists {
            return Err("先前受理的 Work 已删除，未重新创建。".into());
        }
        Ok(Some(
            json!({"accepted":true,"replayed":true,"work_id":work,"session_id":session,"run_id":run,
            "note":"这是原请求的受理凭据，未重复执行。请用 work.status 查当前状态。"}),
        ))
    }

    fn record(
        &self,
        conn: &Connection,
        owner: &str,
        work: &str,
        session: &str,
        run: &str,
    ) -> Result<(), String> {
        conn.execute("INSERT INTO agent_work_requests(session_id,request_key,payload_hash,work_id,target_session_id,run_id)
            VALUES(?1,?2,?3,?4,?5,?6)", params![owner,self.key,self.payload,work,session,run]).map_err(|e|e.to_string())?;
        Ok(())
    }
}

fn create(
    tx: &Connection,
    src: &Source,
    settings: &Settings,
    run: &str,
    goal: &str,
    title: Option<&str>,
    project: Option<&projects::AgentProject>,
) -> Result<(String, String, String), String> {
    // Nested launches retain the original unattended budget. A user starting
    // a different logical task in this same conversation gets a fresh budget.
    let family = tx
        .query_row(
            "SELECT family_id FROM agent_works WHERE session_id=?1 AND id=?2",
            params![src.session, src.task],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| src.task.to_owned());
    let count: i64 = tx
        .query_row(
            "SELECT count(*) FROM agent_works WHERE family_id=?1",
            [&family],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if count >= i64::from(MAX_TOTAL_CHILDREN_PER_RUN) {
        return Err(format!("本次任务及其后续 Work 已创建 {count} 个独立 Work，达到每条任务链上限 {MAX_TOTAL_CHILDREN_PER_RUN}，本次未创建。"));
    }
    let name = title.filter(|v| !v.is_empty()).unwrap_or(goal);
    let title = format!(
        "Work · {}",
        name.chars()
            .take(56)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    );
    let session = if let Some(p) = project {
        let session =
            projects::create_project_session_row(tx, &p.id, &title, &settings.routing.pro)?;
        // Keep narrower shared-directory overrides, including explicit exclusions.
        // Session-only grants and attachments do not transfer.
        let previous = settings.handoff.as_ref().and_then(|h| h.previous_attempt());
        tx.execute("INSERT INTO agent_session_directory_overrides(session_id,project_id,canonical_path,access)
            SELECT ?1,project_id,canonical_path,access FROM agent_session_directory_overrides
            WHERE session_id=coalesce((SELECT session_id FROM agent_works WHERE id=?4 AND run_id=?5 AND owner_session_id=?2),?2)
            AND project_id=?3 AND (access IS NULL OR access='read_only')",
            params![session.id,src.session,p.id,previous.map(|v|&v.work_id),previous.map(|v|&v.run_id)]).map_err(|e|e.to_string())?;
        session
    } else {
        projects::create_plain_session_row(tx, &title, &settings.routing.pro)?
    };
    let work = Uuid::new_v4().to_string();
    let message = Uuid::new_v4().to_string();
    // Project sessions and launches outside Dot always remain independent.
    let activity = settings
        .handoff
        .as_ref()
        .filter(|_| project.is_none())
        .and_then(|brief| brief.dot_activity());
    tx.execute("INSERT INTO agent_works(id,session_id,owner_session_id,family_id,run_id,settings_json,project_id,project_root,created_at,dot_activity)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![work,session.id,src.session,family,run,
            serde_json::to_string(settings).map_err(|e|e.to_string())?,
            project.as_ref().map(|p|&p.id),project.as_ref().map(|p|&p.root_path),session.created_at,activity]).map_err(|e|e.to_string())?;
    tx.execute(
        "INSERT INTO chat_messages(id,session_id,role,content,created_at,model_id,run_id)
        VALUES(?1,?2,'user',?3,?4,?5,?6)",
        params![
            message,
            session.id,
            goal,
            session.created_at,
            session.model_id,
            run
        ],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE chat_sessions SET message_count=1 WHERE id=?1",
        [&session.id],
    )
    .map_err(|e| e.to_string())?;
    Ok((work, session.id, message))
}

pub(crate) fn verify_project(conn: &Connection, session: &str, run: &str) -> Result<(), String> {
    let (project,root) = conn.query_row(
        "SELECT w.project_id,w.project_root FROM agent_works w JOIN chat_sessions s ON s.id=w.session_id
         WHERE w.session_id=?1 AND w.run_id=?2", params![session,run],
        |r|Ok((r.get::<_,Option<String>>(0)?,r.get::<_,Option<String>>(1)?))
    ).map_err(|e|format!("无法核对本次 Work 归属，未进入工作区。{e}"))?;
    let current = projects::project_for_session(conn, session)?;
    if current.as_ref().map(|p| &p.id) != project.as_ref()
        || projects::project_workspace_for_session(conn, session)?.as_deref()
            != root.as_deref().map(std::path::Path::new)
    {
        return Err("Work 的项目或物理工作区已变化。请打开原对话核对，未在新目录启动。".into());
    }
    Ok(())
}

struct ResumeTarget {
    goal: String,
    message: Option<String>,
    trace_task: Option<String>,
    project: Option<String>,
    settings: String,
    phase: Option<String>,
    checkpoint_task: Option<String>,
    moved: bool,
}

impl ResumeTarget {
    fn load(conn: &Connection, work_id: &str) -> Result<Self, String> {
        let prior = conn.query_row(
            "SELECT t.goal,t.goal_message_id,t.history_task_id,w.project_id,w.settings_json,
                    cp.phase,json_extract(cp.snapshot_json,'$.data.history_task_id'),
                    coalesce(json_extract(cp.snapshot_json,'$.workspace_moved'),0)
             FROM agent_works w JOIN agent_run_traces t ON t.id=w.run_id AND t.session_id=w.session_id
             LEFT JOIN agent_checkpoints cp ON cp.run_id=w.session_id
             WHERE w.id=?1 AND t.status IN ('failed','cancelled')
               AND NOT EXISTS(SELECT 1 FROM agent_run_traces n WHERE n.session_id=w.session_id AND n.rowid>t.rowid)",
            [work_id],
            |r| Ok(Self {
                goal:r.get(0)?, message:r.get(1)?, trace_task:r.get(2)?, project:r.get(3)?,
                settings:r.get(4)?, phase:r.get(5)?, checkpoint_task:r.get(6)?, moved:r.get(7)?,
            }),
        ).optional().map_err(|e| e.to_string())?
         .ok_or("只能恢复本 Work 已停止或失败的最近一次执行。")?;

        // Before triage an interrupt can already have saved a checkpoint,
        // even though the trace has not yet been bound to the logical task.
        // A task with no checkpoint can only restart from its own opening.
        if prior.moved
            || matches!(prior.phase.as_deref(), Some("done" | "wait_user"))
            || prior.phase.is_some() != prior.checkpoint_task.is_some()
            || prior
                .checkpoint_task
                .as_deref()
                .is_some_and(|id| id != work_id)
            || (prior.trace_task.is_some() && prior.trace_task != prior.checkpoint_task)
            || (prior.checkpoint_task.is_none() && prior.message.is_none())
        {
            return Err("Work 检查点已变化、已交付或在等待人工回答。请打开原对话核对。".into());
        }
        Ok(prior)
    }
}

pub(super) fn admit(
    db: &DbState,
    src: &Source,
    req: &Request,
    mut settings: Settings,
) -> Result<(Value, Option<Launch>), String> {
    let identity = Identity::new(src, req)?;
    let mut conn = db.0.lock().map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    src.verify(&tx)?;
    if let Some(receipt) = identity.replay(&tx, src.session)? {
        return Ok((receipt, None));
    }
    let run = Uuid::new_v4().to_string();
    let (work, session, goal, message, task, project) = match req {
        Request::Start {
            goal,
            title,
            workspace,
            project_id,
            ..
        } => {
            settings
                .routing
                .stages
                .validate_for_new_task(Some(settings.plan_mode.as_str()))?;
            let prior_project = match settings.handoff.as_mut() {
                Some(brief) if src.session == crate::agent::dot::SESSION => {
                    let project = brief.bind(&tx, src.run, req)?;
                    brief.bind_model(&tx, &mut settings.routing)?;
                    project
                }
                Some(_) => return Err("只有 Dot 可以附带 Dot 交接资料。".into()),
                None => None,
            };
            let project = match workspace {
                Workspace::Private if prior_project.is_some() => Some(projects::get_project(
                    &tx,
                    prior_project.as_deref().unwrap(),
                )?),
                Workspace::Private => None,
                Workspace::CurrentProject => Some(
                    projects::project_for_session(&tx, src.session)?
                        .ok_or("当前对话未绑定项目。请用 work.projects 选择项目或使用 private。")?,
                ),
                Workspace::Project => Some(projects::get_project(
                    &tx,
                    project_id.as_deref().ok_or("指定项目需要 project_id。")?,
                )?),
            };
            let (work, session, message) = create(
                &tx,
                src,
                &settings,
                &run,
                goal,
                title.as_deref(),
                project.as_ref(),
            )?;
            (
                work,
                session,
                goal.clone(),
                Some(message),
                None,
                project.map(|p| p.id),
            )
        }
        Request::Resume { work_id, run_id } => {
            let session = target(&tx, src.session, work_id, run_id)?;
            verify_project(&tx, &session, run_id)?;
            let prior = ResumeTarget::load(&tx, work_id)?;
            settings = serde_json::from_str(&prior.settings)
                .map_err(|e| format!("Work 的执行设置无法恢复。{e}"))?;
            tx.execute(
                "UPDATE agent_works SET run_id=?1 WHERE id=?2 AND run_id=?3",
                params![run, work_id, run_id],
            )
            .map_err(|e| e.to_string())?;
            (
                work_id.clone(),
                session,
                prior.goal,
                prior.message,
                prior.checkpoint_task,
                prior.project,
            )
        }
        _ => return Err("此动作不启动 Work。".into()),
    };
    settings.validate(&tx)?;
    verify_project(&tx, &session, &run)?;
    let owner = SessionExecutionOwner::acquire(&session, &run)?;
    let starting = StartingSessionGuard::enter(&session);
    let now = Utc::now().to_rfc3339();
    tx.execute("INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,started_at,updated_at,goal_message_id,history_task_id)
        VALUES(?1,?2,?3,'queued','[]',?4,?4,?5,?6)",params![run,session,goal,now,message,task]).map_err(|e|e.to_string())?;
    identity.record(&tx, src.session, &work, &session, &run)?;
    tx.commit().map_err(|e| e.to_string())?;
    let receipt = json!({"accepted":true,"work_id":work,"session_id":session,"run_id":run,"status":"queued",
        "project_id":project,
        "workspace":match req { Request::Start{workspace:Workspace::CurrentProject,..} => Workspace::CurrentProject, _ if project.is_some()=>Workspace::Project, _=>Workspace::Private },
        "note":if project.is_some() {"已受理。可写目录有重叠时须等持有者释放，可结束本轮，稍后用 work.status 核对。"}
        else {"已受理。可继续聊天或结束本轮，完成和人工问题会另行通知。"}});
    Ok((
        receipt,
        Some(Launch {
            session,
            run,
            goal,
            settings,
            resume: task.is_some(),
            owner,
            starting,
        }),
    ))
}

/// Same lock order and close boundary as the phone supplement handler. The
/// labelled message and its retry key are persisted together, without touching
/// a HumanWait or interrupting an in-flight tool.
pub(super) fn supplement(db: &DbState, src: &Source, req: &Request) -> Result<Value, String> {
    let Request::Supplement {
        work_id,
        run_id,
        message,
    } = req
    else {
        return Err("需要补充内容。".into());
    };
    let identity = Identity::new(src, req)?;
    let input_id = format!(
        "inbox-{}",
        Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            json!([src.session, identity.key]).to_string().as_bytes()
        )
    );
    let session = {
        let runs = channel::runs_store().lock().map_err(|e| e.to_string())?;
        let mut conn = db.0.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        src.verify(&tx)?;
        if let Some(mut receipt) = identity.replay(&tx, src.session)? {
            if receipts::state(&tx, src.session, work_id, run_id, &input_id)?.is_some() {
                receipt["input_id"] = json!(input_id);
            }
            return Ok(receipt);
        }
        let session = target(&tx, src.session, work_id, run_id)?;
        verify_project(&tx, &session, run_id)?;
        let content = format!(
            "【来自发起会话 {} 的 Agent 补充，不是人工审批】\n{}",
            src.session, message
        );
        crate::agent::inbox::insert_on(
            &tx,
            runs.get(run_id),
            &session,
            run_id,
            &input_id,
            &content,
        )?;
        receipts::record(&tx, work_id, run_id, &input_id, "agent", &[], false)?;
        identity.record(&tx, src.session, work_id, &session, run_id)?;
        tx.commit().map_err(|e| e.to_string())?;
        session
    };
    channel::notify_session_event(&session, "message");
    Ok(
        json!({"accepted":true,"work_id":work_id,"session_id":session,"run_id":run_id,"input_id":input_id,
        "note":"补充已保存，供 Work 在下一安全边界读取。未代答人工问题。"}),
    )
}
