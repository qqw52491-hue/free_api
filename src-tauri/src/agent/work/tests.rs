use super::*;

#[test]
fn work_calls_have_one_explicit_action_and_no_model_supplied_permissions_or_answers() {
    let example = json!({"action":"start","goal":"核对文档"});
    assert!(matches!(
        parse("start", &example).unwrap(),
        Request::Start {
            workspace: Workspace::Private,
            ..
        }
    ));
    assert!(parse("work", &example).is_ok());
    assert!(parse("cancel", &example).is_err());
    for params in [
        json!({"goal":"missing action"}),
        json!({"action":"start","goal":" "}),
        json!({"action":"start","goal":"A","project_id":"somewhere"}),
        json!({"action":"start","goal":"A","workspace":"project"}),
        json!({"action":"start","goal":"A","workspace":"project","project_id":" "}),
        json!({"action":"projects","limit":31}),
        json!({"action":"start","goal":"A","auto_pilot":true}),
        json!({"action":"start","goal":"A","workspace":"/outside"}),
        json!({"action":"answer","message":"yes"}),
        json!({"action":"list","limit":0}),
        json!({"action":"cancel","work_id":"a"}),
        json!({"action":"resume","work_id":"a","run_id":"b","message":"approve"}),
    ] {
        assert!(parse("work", &params).is_err(), "{params:?}");
    }
    let inst = serde_json::from_value(json!({"tool":"work","params":example})).unwrap();
    assert_eq!(
        crate::agent::checkpoint::recovery_policy_for(&inst),
        crate::agent::checkpoint::RecoveryPolicy::Idempotent
    );
    assert!(
        crate::agent::plan_tree_dispatch::validate_controlled_parallel_batch(&[
            json!({"tool":"work","params":example})
        ])
        .is_err()
    );
}

use super::admission::{admit, Launch, Settings};
use crate::agent::{
    channel,
    checkpoint::{self, AgentCheckpoint, PlanExecutionMode},
    context::SandwichContext,
    review_team::tests::{seed_review_model, TestDb},
    router::ModelRoutingConfig,
    run_trace, workspace_lock,
};
use crate::commands::projects;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn settings() -> Settings {
    let mut routing = ModelRoutingConfig::default();
    crate::agent::execution::runtime::bind_primary_model(&mut routing, "mock");
    routing.stages.final_review = Some(true);
    Settings {
        handoff:None,
        routing,
        auto_pilot: false,
        plan_mode: PlanExecutionMode::PlanApproval,
        retries: 7,
        mobile: false,
        mobile_role: None,
        dot: None,
    }
}

struct Fixture {
    data: TestDb,
    parent: String,
    run: String,
    task: String,
    _owner: control::SessionExecutionOwner,
}

impl Fixture {
    fn new() -> Self {
        let data = TestDb::new();
        seed_review_model(&data.db, "mock", "mock", true);
        let parent =
            projects::create_plain_session_row(&data.db.writer().unwrap(), "发起方", "mock")
                .unwrap()
                .id;
        let run = Uuid::new_v4().to_string();
        let task = Uuid::new_v4().to_string();
        let owner = control::SessionExecutionOwner::acquire(&parent, &run).unwrap();
        run_trace::upsert_snapshot(&data.db, &run, &parent, "parent goal", "running", &[], None)
            .unwrap();
        data.db
            .writer()
            .unwrap()
            .execute(
                "UPDATE agent_run_traces SET history_task_id=?1 WHERE id=?2",
                params![task, run],
            )
            .unwrap();
        Self {
            data,
            parent,
            run,
            task,
            _owner: owner,
        }
    }
    fn db(&self) -> &DbState {
        &self.data.db
    }
    fn src(&self, step: usize) -> Source<'_> {
        Source {
            session: &self.parent,
            run: &self.run,
            task: &self.task,
            step,
        }
    }
    fn start(&self, step: usize, workspace: Workspace) -> (String, Launch) {
        let (r, l) = admit(
            self.db(),
            &self.src(step),
            &start_request(workspace),
            settings(),
        )
        .unwrap();
        assert_eq!(r["accepted"], true);
        assert_eq!(r["status"], "queued");
        (r["work_id"].as_str().unwrap().to_string(), l.unwrap())
    }
    fn project(&self) -> String {
        let conn = self.db().writer().unwrap();
        let project =
            projects::create_project_row(&conn, "工程", self.data.root.to_str().unwrap()).unwrap();
        conn.execute("INSERT INTO agent_project_sessions(session_id,project_id,created_at) VALUES(?1,?2,'now')",
            params![self.parent,project.id]).unwrap();
        project.id
    }
    fn status(&self, id: &str) -> Value {
        views::status(self.db(), &self.parent, id, 0).unwrap()
    }
}

fn start_request(workspace: Workspace) -> Request {
    Request::Start {
        goal: "独立工作".into(),
        project_id: None,
        title: Some("检查".into()),
        workspace,
        request_id: None,
    }
}

fn bind_task(db: &DbState, launch: &Launch) -> (AgentCheckpoint, SandwichContext) {
    let mut c = SandwichContext::new("sys".into(), launch.goal.clone());
    let opening = opening_message(db, &launch.session, &launch.run).unwrap();
    c.history_task_id = opening.task_id;
    c.conversation_cursor = Some(opening.cursor);
    let mut cp = AgentCheckpoint::new(launch.session.clone(), &c);
    checkpoint::bind_run_and_save_checkpoint(db, &mut cp, &launch.run, &mut c).unwrap();
    (cp, c)
}

#[test]
fn acceptance_is_atomic_replayable_scoped_and_independent_of_foreground_cleanup() {
    let f = Fixture::new();
    let (work, l) = f.start(1, Workspace::Private);
    let mut req = start_request(Workspace::Private);
    let (replay, owned) = admit(f.db(), &f.src(1), &req, settings()).unwrap();
    assert!(owned.is_none());
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["run_id"], l.run);
    assert_eq!(f.status(&work)["session_id"], l.session);
    assert_eq!(f.status(&work)["status"], "queued");
    assert!(views::status(f.db(), &l.session, &work, 0).is_err());
    assert!(target(&f.db().writer().unwrap(), "unrelated", &work, &l.run).is_err());
    assert!(target(&f.db().writer().unwrap(), &f.parent, &work, "stale").is_err());
    assert!(control::SessionExecutionOwner::acquire(&l.session, "another").is_err());
    if let Request::Start { goal, .. } = &mut req {
        *goal = "other".into();
    }
    assert!(admit(f.db(), &f.src(1), &req, settings()).is_err());
    assert!(admit(
        f.db(),
        &f.src(2),
        &start_request(Workspace::CurrentProject),
        settings()
    )
    .is_err());
    let mut invalid = settings();
    invalid.routing.pro = "disabled".into();
    assert!(admit(f.db(), &f.src(3), &req, invalid).is_err());
    let conn = f.db().writer().unwrap();
    for (table, n) in [
        ("agent_works", 1),
        ("agent_work_requests", 1),
        ("chat_sessions", 2),
        ("chat_messages", 1),
        ("agent_run_traces", 2),
        ("agent_child_runs", 0),
        ("agent_background_jobs", 0),
    ] {
        assert_eq!(
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, usize>(0))
                .unwrap(),
            n,
            "{table}"
        );
    }
    crate::db::delete_session_completely(&conn, &f.parent, None).unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM chat_sessions WHERE id=?1",
            [&l.session],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM agent_works", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM agent_work_requests", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(control::active_execution_run_id(&l.session)
        .unwrap()
        .is_some());
}

#[test]
fn explicit_retry_after_deletion_cannot_recreate_the_target_or_change_request() {
    let f = Fixture::new();
    let req = parse("start", &json!({"goal":"draft","request_id":"report"})).unwrap();
    let (receipt, launch) = admit(f.db(), &f.src(1), &req, settings()).unwrap();
    let (again, ignored) = admit(f.db(), &f.src(5), &req, settings()).unwrap();
    assert_eq!(receipt["work_id"], again["work_id"]);
    assert!(ignored.is_none());
    drop(launch);
    let session = receipt["session_id"].as_str().unwrap();
    crate::db::delete_session_completely(&f.db().writer().unwrap(), session, None).unwrap();
    assert!(admit(f.db(), &f.src(6), &req, settings()).is_err());
    assert_eq!(
        views::list(f.db(), &f.parent, 0, 10).unwrap()["works"],
        json!([])
    );
}

#[tokio::test]
async fn a_work_can_start_an_independent_work_but_not_take_over_its_owner_or_siblings() {
    let f = Fixture::new();
    let (first, l) = f.start(1, Workspace::Private);
    let (sibling, _) = f.start(2, Workspace::Private);
    let (_tx, mut rx) = mpsc::channel(1);
    let _lock = enter_workspace(f.db(), &f.data.root, &l.session, &l.run, &l.goal, &mut rx)
        .await
        .unwrap()
        .unwrap();
    let (_, c) = bind_task(f.db(), &l);
    let source = Source {
        session: &l.session,
        run: &l.run,
        task: &c.history_task_id,
        step: 0,
    };
    let (r, nested) = admit(
        f.db(),
        &source,
        &start_request(Workspace::Private),
        settings(),
    )
    .unwrap();
    let nested = nested.unwrap();
    assert_ne!(nested.session, l.session);
    assert!(views::status(f.db(), &l.session, &first, 0).is_err());
    assert!(views::status(f.db(), &l.session, &sibling, 0).is_err());
    assert!(views::status(f.db(), &f.parent, r["work_id"].as_str().unwrap(), 0).is_err());
    assert_eq!(
        views::list(f.db(), &l.session, 0, 10).unwrap()["works"][0]["run_id"],
        nested.run
    );
    let page = views::list(f.db(), &f.parent, 0, 1).unwrap();
    assert_eq!(page["next_offset"], 1);
    assert_eq!(
        views::list(f.db(), &f.parent, 1, 1).unwrap()["next_offset"],
        Value::Null
    );
    for step in 3..usize::from(crate::agent::child_reviewer::MAX_TOTAL_CHILDREN_PER_RUN) {
        let _ = f.start(step, Workspace::Private);
    }
    assert!(admit(
        f.db(),
        &Source { step: 1, ..source },
        &start_request(Workspace::Private),
        settings()
    )
    .is_err());
    assert_eq!(
        f.db()
            .writer()
            .unwrap()
            .query_row(
                "SELECT count(DISTINCT family_id) FROM agent_works",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn registered_internal_runs_and_stale_source_cannot_start_work() {
    let f = Fixture::new();
    let req = start_request(Workspace::Private);
    assert!(admit(
        f.db(),
        &Source {
            task: "wrong-task",
            ..f.src(1)
        },
        &req,
        settings()
    )
    .is_err());
    f.db().writer().unwrap().execute("INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind)
        VALUES(?1,'source','source','/tmp','mock','running','now','review')",[&f.run]).unwrap();
    assert!(admit(f.db(), &f.src(2), &req, settings()).is_err());
    assert_eq!(
        views::list(f.db(), &f.parent, 0, 10).unwrap()["works"],
        json!([])
    );
}

async fn channels(l: &Launch) -> mpsc::Receiver<control::HumanControl> {
    let (tx, rx) = mpsc::channel(3);
    let (interrupt, _) = watch::channel(0u64);
    control::register_run_channels(&l.session, &l.run, tx, interrupt).await;
    rx
}

#[tokio::test(start_paused = true)]
async fn overlapping_project_waits_past_normal_timeout_cancel_and_resume_do_not_replace_the_parent()
{
    use std::time::Duration;
    let f = Fixture::new();
    let project = f.project();
    {
        let conn = f.db().writer().unwrap();
        conn.execute(
            "INSERT INTO agent_project_directories VALUES(?1,'/excluded','read_write','now'),
                 (?1,'/restricted','read_write','now'),(?1,'/personal-elevation','read_only','now')",
            [&project],
        )
        .unwrap();
        conn.execute("INSERT INTO agent_session_directory_overrides(session_id,project_id,canonical_path,access)
            VALUES(?1,?2,'/excluded',NULL),(?1,?2,'/restricted','read_only'),
                (?1,?2,'/personal-elevation','read_write')",params![f.parent,project]).unwrap();
        conn.execute(
            "INSERT INTO agent_session_directories(session_id,canonical_path,access,updated_at)
            VALUES(?1,'/personal','read_write','now')",
            [&f.parent],
        )
        .unwrap();
    }
    let lock =
        workspace_lock::acquire_workspace_lock(&f.data.root, &f.parent, &f.run, "foreground")
            .await
            .unwrap();
    let (work, l) = f.start(1, Workspace::CurrentProject);
    let dirs =
        projects::session_directories::config_row(&f.db().writer().unwrap(), &l.session).unwrap();
    assert_eq!(dirs.overrides.get("/excluded"), Some(&None));
    assert!(dirs.overrides.contains_key("/restricted"));
    assert!(!dirs.overrides.contains_key("/personal-elevation"));
    assert!(dirs.directories.is_empty());
    let mut rx = channels(&l).await;
    let mut pending = Box::pin(enter_workspace(
        f.db(),
        &f.data.root,
        &l.session,
        &l.run,
        &l.goal,
        &mut rx,
    ));
    assert!(tokio::time::timeout(Duration::from_secs(10), &mut pending)
        .await
        .is_err());
    assert_eq!(f.status(&work)["status"], "queued");
    assert!(cancel(f.db(), "wrong", &work, &l.run).await.is_err());
    assert!(cancel(f.db(), &f.parent, &work, "stale").await.is_err());
    let ack = cancel(f.db(), &f.parent, &work, &l.run).await.unwrap();
    assert_eq!(ack["stop_requested"], true);
    assert!(pending.await.unwrap().is_none());
    assert_eq!(f.status(&work)["status"], "cancelled");
    assert_eq!(
        control::active_execution_run_id(&f.parent)
            .unwrap()
            .as_deref(),
        Some(f.run.as_str())
    );
    let retry = Request::Resume {
        work_id: work.clone(),
        run_id: l.run.clone(),
    };
    let prior = l.run.clone();
    drop(l);
    let mut changed = settings();
    changed.auto_pilot = true;
    changed.plan_mode = PlanExecutionMode::Auto;
    changed.routing.stages.final_review = Some(false);
    let (receipt, retry_launch) = admit(f.db(), &f.src(2), &retry, changed).unwrap();
    let retry_launch = retry_launch.unwrap();
    assert_eq!(receipt["work_id"], work);
    assert_ne!(receipt["run_id"], prior);
    assert!(!retry_launch.resume);
    assert!(!retry_launch.settings.auto_pilot);
    assert_eq!(
        retry_launch.settings.routing.stages.final_review,
        Some(true)
    );
    assert_eq!(
        retry_launch.settings.plan_mode,
        PlanExecutionMode::PlanApproval
    );
    assert!(cancel(f.db(), &f.parent, &work, &prior).await.is_err());
    assert!(admit(f.db(), &f.src(2), &retry, settings())
        .unwrap()
        .1
        .is_none());
    assert!(admit(f.db(), &f.src(3), &retry, settings()).is_err());
    let mut receiver = channels(&retry_launch).await;
    let mut resumed = Box::pin(enter_workspace(
        f.db(),
        &f.data.root,
        &retry_launch.session,
        &retry_launch.run,
        &retry_launch.goal,
        &mut receiver,
    ));
    assert!(tokio::time::timeout(Duration::from_secs(5), &mut resumed)
        .await
        .is_err());
    drop(lock);
    let _guard = tokio::time::timeout(Duration::from_secs(1), resumed)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(f.status(&work)["status"], "running");
    assert_eq!(
        f.db()
            .writer()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM chat_messages WHERE session_id=?1",
                [&retry_launch.session],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
        1
    );
    assert_eq!(
        opening_message(f.db(), &retry_launch.session, &retry_launch.run)
            .unwrap()
            .task_id,
        work
    );
    control::release_run_channels(&retry_launch.session, &retry_launch.run, false).await;
}

#[tokio::test]
async fn supplement_is_bound_to_live_attempt_and_never_replies_to_human_question_or_after_exit() {
    use tauri::{Emitter, Manager};
    let f = Fixture::new();
    let (work, l) = f.start(1, Workspace::Private);
    let app = tauri::test::mock_app();
    app.manage(f.db().clone());
    let guard =
        channel::SessionRunGuard::for_execution(app.handle(), &l.session, &l.run, &l.goal, 3, true);
    let mut rx = channels(&l).await;
    let _lock = enter_workspace(f.db(), &f.data.root, &l.session, &l.run, &l.goal, &mut rx)
        .await
        .unwrap()
        .unwrap();
    let (_, mut context) = bind_task(f.db(), &l);
    let req = Request::Supplement {
        work_id: work.clone(),
        run_id: l.run.clone(),
        message: "增加标题".into(),
    };
    let request = admission::supplement(f.db(), &f.src(2), &req).unwrap();
    assert_eq!(request["accepted"], true);
    assert!(
        crate::agent::inbox::pending_on(&f.db().reader().unwrap(), &l.session, &l.run).unwrap()
    );
    crate::agent::inbox::open(f.db(), &l.session, &l.run).unwrap();
    assert_eq!(
        admission::supplement(f.db(), &f.src(2), &req).unwrap()["replayed"],
        true
    );
    assert_eq!(
        crate::agent::conversation::import_live_messages(f.db(), &l.session, &mut context).unwrap(),
        1
    );
    assert_eq!(
        crate::agent::conversation::import_live_messages(f.db(), &l.session, &mut context).unwrap(),
        0
    );
    assert!(context.effective_goal().contains("增加标题"));
    assert!(context.effective_goal().contains(&f.parent));
    let wait = control::HumanWait::open(&l.session, &l.run);
    app.emit(
        &format!("agent-progress-{}", l.session),
        json!({"type":"agent_paused","run_id":l.run,
        "wait_id":wait.id,"message":"批准方案吗？","form":{"kind":"plan_approval"}}),
    )
    .unwrap();
    let status = f.status(&work);
    assert_eq!(status["status"], "waiting_human");
    assert_eq!(status["question"], "批准方案吗？");
    assert!(!status.to_string().contains(&wait.id));
    assert!(!views::list(f.db(), &f.parent, 0, 10)
        .unwrap()
        .to_string()
        .contains(&wait.id));
    assert_eq!(status["can_supplement"], false);
    assert!(admission::supplement(f.db(), &f.src(3), &req).is_err());
    assert!(rx.try_recv().is_err());
    let notice = notices(f.db()).unwrap()[0].clone();
    dismiss_notice(f.db(), &work, "wrong-wait").unwrap();
    assert_eq!(notices(f.db()).unwrap()[0], notice);
    assert!(
        control::send_human_reply(f.db(), &l.session, "同意".into(), (&l.run, "stale"))
            .await
            .is_err()
    );
    assert_eq!(
        control::current_human_wait(&l.session, &l.run),
        Some(wait.id.clone())
    );
    control::send_human_reply(
        f.db(),
        &l.session,
        "暂不批准".into(),
        (&l.run, &wait.id),
    )
    .await
    .unwrap();
    assert!(
        matches!(rx.recv().await,Some(control::HumanControl::Answer(answer,_)) if answer=="暂不批准")
    );
    assert_eq!(notices(f.db()).unwrap(), json!([]));
    drop(wait);
    control::release_run_channels(&l.session, &l.run, false).await;
    run_trace::upsert_snapshot(
        f.db(),
        &l.run,
        &l.session,
        &l.goal,
        "failed",
        &[],
        Some(&json!({"reason":"测试结束"})),
    )
    .unwrap();
    guard.finish(&Ok(()), Some(l.owner));
    assert!(admission::supplement(f.db(), &f.src(4), &req).is_err());
    dismiss_notice(f.db(), &work, notice["event_id"].as_str().unwrap()).unwrap();
    assert_eq!(notices(f.db()).unwrap()[0]["status"], "failed");
    assert_eq!(f.status(&work)["reason"], "测试结束");
}

#[test]
fn terminal_notice_is_delivered_once_without_changing_goal_and_result_is_run_scoped() {
    let f = Fixture::new();
    let (work, l) = f.start(0, Workspace::Private);
    run_trace::upsert_snapshot(
        f.db(),
        &l.run,
        &l.session,
        &l.goal,
        "succeeded",
        &[],
        Some(&json!({"summary":"success"})),
    )
    .unwrap();
    {
        let conn = f.db().writer().unwrap();
        conn.execute("INSERT INTO chat_messages(id,session_id,role,content,created_at,run_id)
            VALUES('result',?1,'assistant',?3,'now',?2),('elsewhere',?1,'assistant','另一轮','later','other')",
            params![l.session,l.run,format!("{}末尾","积🌈".repeat(2000))]).unwrap();
    }
    assert!(!runtime::fail_unfinished(f.db(), &l.session, &l.run, "teardown").unwrap());
    let status = f.status(&work);
    assert_eq!(status["next_offset"], 4000);
    assert_eq!(
        views::status(f.db(), &f.parent, &work, 4000).unwrap()["result"],
        "末尾"
    );
    let notices_before = notices(f.db()).unwrap();
    let mut context = SandwichContext::new("sys".into(), "原题".into());
    context.history_task_id = f.task.clone();
    let mut cp = AgentCheckpoint::new(f.parent.clone(), &context);
    checkpoint::bind_run_and_save_checkpoint(f.db(), &mut cp, &f.run, &mut context).unwrap();
    assert_eq!(context.effective_goal(), "原题");
    let text = serde_json::to_string(&context.turns_history).unwrap();
    assert!(text.contains(&work) && text.contains("succeeded") && !text.contains("末尾"));
    assert_eq!(notices(f.db()).unwrap(), notices_before);
    assert!(pending_updates(f.db(), &f.parent, &mut context)
        .unwrap()
        .is_empty());
    assert_eq!(
        f.db()
            .writer()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM chat_messages WHERE session_id=?1",
                [&f.parent],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    dismiss_notice(
        f.db(),
        &work,
        notices_before[0]["event_id"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(notices(f.db()).unwrap(), json!([]));
    let resume = Request::Resume {
        work_id: work,
        run_id: l.run.clone(),
    };
    drop(l);
    assert!(admit(f.db(), &f.src(1), &resume, settings()).is_err());
}

#[test]
fn early_interrupt_before_trace_binding_resumes_the_original_task_and_policy() {
    let f = Fixture::new();
    let (work, l) = f.start(1, Workspace::Private);
    let opening = opening_message(f.db(), &l.session, &l.run).unwrap();
    assert_eq!(opening.task_id, work);
    assert_eq!(opening.owner.as_deref(), Some(f.parent.as_str()));
    let mut context = SandwichContext::new("sys".into(), l.goal.clone());
    context.history_task_id = opening.task_id;
    context.conversation_cursor = Some(opening.cursor);
    let mut cp = AgentCheckpoint::new(l.session.clone(), &context);
    cp.apply_entry_execution_mode(
        false,
        Some(l.settings.plan_mode.as_str()),
        l.settings.auto_pilot,
    );
    cp.stages = l.settings.routing.stages.clone();
    cp.mark_failed("分流前停止".into(), &context);
    checkpoint::save_checkpoint(f.db(), &mut cp).unwrap();
    run_trace::upsert_snapshot(f.db(), &l.run, &l.session, &l.goal, "cancelled", &[], None)
        .unwrap();
    let req = Request::Resume {
        work_id: work.clone(),
        run_id: l.run.clone(),
    };
    drop(l);
    let (_, retry) = admit(f.db(), &f.src(2), &req, settings()).unwrap();
    let retry = retry.unwrap();
    assert!(retry.resume);
    let mut saved = checkpoint::load_checkpoint(f.db(), &retry.session)
        .unwrap()
        .unwrap();
    let mut restored = SandwichContext::new("sys".into(), retry.goal.clone());
    saved.restore_task_for_entry(&mut restored, "");
    assert_eq!(restored.history_task_id, work);
    assert_eq!(restored.effective_goal(), "独立工作");
    assert_eq!(saved.plan_mode, PlanExecutionMode::PlanApproval);
    assert_eq!(saved.stages.final_review, Some(true));
    checkpoint::bind_run_and_save_checkpoint(f.db(), &mut saved, &retry.run, &mut restored)
        .unwrap();
    let session = retry.session.clone();
    let next = Request::Resume {
        work_id: work.clone(),
        run_id: retry.run.clone(),
    };
    run_trace::upsert_snapshot(
        f.db(),
        &retry.run,
        &session,
        &retry.goal,
        "failed",
        &[],
        None,
    )
    .unwrap();
    drop(retry);
    // Once bound, the trace cannot restart from scratch if its checkpoint disappears.
    f.db()
        .writer()
        .unwrap()
        .execute("DELETE FROM agent_checkpoints WHERE run_id=?1", [&session])
        .unwrap();
    assert!(admit(f.db(), &f.src(3), &next, settings()).is_err());
}

#[test]
fn restart_keeps_waiting_question_distinct_from_a_stop_and_tracks_only_the_same_task() {
    let f = Fixture::new();
    let (work, l) = f.start(1, Workspace::Private);
    let (queued, q) = f.start(2, Workspace::Private);
    let session = l.session.clone();
    let run = l.run.clone();
    run_trace::upsert_snapshot(f.db(), &run, &session, &l.goal, "running", &[], None).unwrap();
    let (mut cp, mut c) = bind_task(f.db(), &l);
    cp.wait_for_human("请选择汇总时间".into(), &c);
    checkpoint::save_checkpoint(f.db(), &mut cp).unwrap();
    drop((l, q));
    {
        let conn = f.db().writer().unwrap();
        assert_eq!(
            crate::db::mark_orphan_running_traces_interrupted(&conn).unwrap(),
            3
        );
        // Model the live source after the restart.
        conn.execute(
            "UPDATE agent_run_traces SET status='running' WHERE id=?1",
            [&f.run],
        )
        .unwrap();
    }
    assert_eq!(f.status(&queued)["status"], "cancelled");
    let status = f.status(&work);
    assert_eq!(status["status"], "waiting_human");
    assert_eq!(status["saved_wait"], true);
    assert_eq!(status["active"], false);
    assert!(status.get("event_id").is_none());
    let notice = notices(f.db()).unwrap()[0].clone();
    assert_eq!(notice["work_id"], work);
    assert_eq!(notice["status"], "waiting_human");
    let retry = Request::Resume {
        work_id: work.clone(),
        run_id: run.clone(),
    };
    assert!(admit(f.db(), &f.src(3), &retry, settings()).is_err());
    let mut original = checkpoint::load_waiting_checkpoint(f.db(), &session, cp.version).unwrap();
    assert_eq!(original.last_error.as_deref(), Some("请选择汇总时间"));
    original.restore_task_for_entry(&mut c, "按月");
    let resumed = Uuid::new_v4().to_string();
    run_trace::upsert_snapshot(f.db(), &resumed, &session, "按月", "running", &[], None).unwrap();
    checkpoint::bind_run_and_save_checkpoint(f.db(), &mut original, &resumed, &mut c).unwrap();
    assert_eq!(f.status(&work)["run_id"], resumed);
    assert_eq!(f.status(&work)["status"], "running");
    run_trace::upsert_snapshot(f.db(), &resumed, &session, "按月", "failed", &[], None).unwrap();
    dismiss_notice(f.db(), &work, notice["event_id"].as_str().unwrap()).unwrap();
    assert!(notices(f.db())
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["run_id"] == resumed));
    let mut unrelated = SandwichContext::new("sys".into(), "另一项工作".into());
    let mut unrelated_cp = AgentCheckpoint::new(session.clone(), &unrelated);
    unrelated_cp.version = original.version;
    run_trace::upsert_snapshot(f.db(), "another", &session, "新任务", "running", &[], None)
        .unwrap();
    checkpoint::bind_run_and_save_checkpoint(f.db(), &mut unrelated_cp, "another", &mut unrelated)
        .unwrap();
    assert_eq!(f.status(&work)["run_id"], resumed);
    assert!(admit(
        f.db(),
        &f.src(4),
        &Request::Resume {
            work_id: work,
            run_id: resumed
        },
        settings()
    )
    .is_err());
}

#[test]
fn replay_after_acceptance_and_a_new_physical_run_reuses_the_original_receipt() {
    let f = Fixture::new();
    let mut context = SandwichContext::new("sys".into(), "parent goal".into());
    context.history_task_id = f.task.clone();
    let mut cp = AgentCheckpoint::new(f.parent.clone(), &context);
    let inst = serde_json::from_value(
        json!({"tool":"work","params":{"action":"start","goal":"同步资料"}}),
    )
    .unwrap();
    cp.step_id = 3;
    assert!(cp.prepare_tool(inst, &context).requires_pending());
    save_checkpoint(f.db(), &mut cp).unwrap();
    let req = parse("start", &json!({"goal":"同步资料"})).unwrap();
    let (first, launched) = admit(f.db(), &f.src(3), &req, settings()).unwrap();
    // Interrupt after the admission transaction but before the source can
    // complete its tool step. The persisted instruction must be replayable.
    let session = f.parent.clone();
    let db = f.db().clone();
    let prior = f.run.clone();
    run_trace::upsert_snapshot(&db, &prior, &session, "parent goal", "cancelled", &[], None)
        .unwrap();
    drop(f._owner);
    let mut saved = checkpoint::load_checkpoint(&db, &session).unwrap().unwrap();
    assert!(matches!(
        checkpoint::recovery_decision(&saved),
        checkpoint::RecoveryDecision::RetryPending
    ));
    let new_run = Uuid::new_v4().to_string();
    let _new_owner = control::SessionExecutionOwner::acquire(&session, &new_run).unwrap();
    run_trace::upsert_snapshot(&db, &new_run, &session, "恢复前台", "running", &[], None).unwrap();
    checkpoint::bind_run_and_save_checkpoint(&db, &mut saved, &new_run, &mut context).unwrap();
    let inst = &saved.pending.as_ref().unwrap().instruction;
    let retry = parse(&inst.get_action(), &inst.get_params()).unwrap();
    let src = Source {
        session: &session,
        run: &new_run,
        task: &saved.data.history_task_id,
        step: saved.step_id,
    };
    let (receipt, duplicate) = admit(&db, &src, &retry, settings()).unwrap();
    assert_eq!(receipt["replayed"], true);
    assert_eq!(receipt["work_id"], first["work_id"]);
    assert_eq!(receipt["run_id"], launched.unwrap().run);
    assert!(duplicate.is_none());
    assert_eq!(
        views::list(&db, &session, 0, 10).unwrap()["works"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn cancel_before_run_registration_and_project_change_before_lock_are_respected() {
    let f = Fixture::new();
    let (id, l) = f.start(1, Workspace::Private);
    cancel(f.db(), &f.parent, &id, &l.run).await.unwrap();
    let mut rx = channels(&l).await;
    assert!(
        enter_workspace(f.db(), &f.data.root, &l.session, &l.run, &l.goal, &mut rx)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(f.status(&id)["status"], "cancelled");
    let _project = f.project();
    let (work, launch) = f.start(2, Workspace::CurrentProject);
    let mut rx = channels(&launch).await;
    f.db()
        .writer()
        .unwrap()
        .execute(
            "DELETE FROM agent_project_sessions WHERE session_id=?1",
            [&launch.session],
        )
        .unwrap();
    let outcome = enter_workspace(
        f.db(),
        &f.data.root,
        &launch.session,
        &launch.run,
        &launch.goal,
        &mut rx,
    )
    .await;
    assert!(matches!(outcome,Err(ref e) if e.contains("已变化")));
    control::release_run_channels(&launch.session, &launch.run, false).await;
    assert!(runtime::fail_unfinished(f.db(), &launch.session, &launch.run, "项目已变化").unwrap());
    assert_eq!(f.status(&work)["status"], "failed");
    let req = Request::Resume {
        work_id: work,
        run_id: launch.run.clone(),
    };
    drop(launch);
    assert!(admit(f.db(), &f.src(3), &req, settings()).is_err());
}

#[tokio::test(start_paused = true)]
async fn registered_projects_share_names_but_not_identity_directories_or_write_locks() {
    let f = Fixture::new();
    let register = |dir: &str| {
        let root = f.data.root.join(dir);
        std::fs::create_dir_all(&root).unwrap();
        projects::create_project_row(
            &f.db().writer().unwrap(),
            "Demo项目",
            root.to_str().unwrap(),
        )
        .unwrap()
    };
    let first = register("one");
    let second = register("two");
    let page = views::projects(f.db(), "demo", 0, 1).unwrap();
    assert_eq!(page["next_offset"], 1);
    let next = views::projects(f.db(), "项目", 1, 1).unwrap();
    assert_ne!(
        page["projects"][0]["project_id"],
        next["projects"][0]["project_id"]
    );
    assert_eq!(next["next_offset"], Value::Null);
    let target = views::projects(f.db(), &second.id, 0, 30).unwrap();
    assert_eq!(target["projects"][0]["root_path"], second.root_path);
    let start = |id: &str, step| {
        let req = parse(
            "start",
            &json!({"workspace":"project","project_id":id,"goal":"独立检查"}),
        )
        .unwrap();
        admit(f.db(), &f.src(step), &req, settings())
    };
    assert!(start(&second.root_path, 1).is_err());
    assert!(start(&second.name, 1).is_err());
    let (receipt, l) = start(&second.id, 1).unwrap();
    let l = l.unwrap();
    assert_eq!(receipt["project_id"], second.id);
    assert_eq!(receipt["workspace"], "project");
    {
        let conn = f.db().writer().unwrap();
        assert!(projects::project_for_session(&conn, &f.parent)
            .unwrap()
            .is_none());
        assert_eq!(
            projects::project_for_session(&conn, &l.session)
                .unwrap()
                .unwrap()
                .id,
            second.id
        );
        conn.execute("INSERT INTO agent_project_sessions(session_id,project_id,created_at) VALUES(?1,?2,'now')",
            params![f.parent, first.id]).unwrap();
        conn.execute(
            "INSERT INTO agent_session_directories(session_id,canonical_path,access,updated_at)
            VALUES(?1,'/personal','read_write','now')",
            [&f.parent],
        )
        .unwrap();
    }
    let _lock = workspace_lock::acquire_workspace_lock(
        std::path::Path::new(&first.root_path),
        &f.parent,
        &f.run,
        "foreground",
    )
    .await
    .unwrap();
    let mut rx = channels(&l).await;
    let _other = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        enter_workspace(
            f.db(),
            std::path::Path::new(&second.root_path),
            &l.session,
            &l.run,
            &l.goal,
            &mut rx,
        ),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    control::release_run_channels(&l.session, &l.run, false).await;
    let (_, pending) = start(&second.id, 2).unwrap();
    let pending = pending.unwrap();
    let conn = f.db().writer().unwrap();
    assert_eq!(
        projects::project_for_session(&conn, &f.parent)
            .unwrap()
            .unwrap()
            .id,
        first.id
    );
    assert!(
        projects::session_directories::config_row(&conn, &pending.session)
            .unwrap()
            .directories
            .is_empty()
    );
    conn.execute("DELETE FROM agent_projects WHERE id=?1", [&second.id])
        .unwrap();
    assert!(admission::verify_project(&conn, &pending.session, &pending.run).is_err());
    drop(conn);
    assert!(start(&second.id, 3).is_err());
}

#[tokio::test]
async fn live_messages_are_ordered_deduplicated_and_rechecked_in_the_commit_transaction() {
    use crate::agent::{conversation::import_live_messages, finalization, inbox};
    use tauri::Manager;
    let f = Fixture::new();
    let (_, l) = f.start(1, Workspace::Private);
    let app = tauri::test::mock_app();
    app.manage(f.db().clone());
    let guard =
        channel::SessionRunGuard::for_execution(app.handle(), &l.session, &l.run, &l.goal, 3, true);
    let mut rx = channels(&l).await;
    let send = |key: &str, body: &str| inbox::send(f.db(), &l.session, &l.run, key, body);
    let first = Uuid::new_v4().to_string();
    let second = Uuid::new_v4().to_string();
    let last = Uuid::new_v4().to_string();
    assert_eq!(send(&first, "同一句").unwrap()["pending"], true);
    assert_eq!(send(&first, "同一句").unwrap()["replayed"], true);
    let staged = crate::commands::get_messages(app.state(), l.session.clone())
        .await
        .unwrap();
    assert_eq!(staged.len(), 2);
    assert_eq!(staged[1].id, format!("inbox-{first}"));
    assert!(send(&first, "另一句").is_err());
    assert!(inbox::send(f.db(), &f.parent, &l.run, &first, "同一句").is_err());
    assert!(inbox::send(f.db(), &l.session, &f.run, &second, "错发").is_err());
    let _lock = enter_workspace(f.db(), &f.data.root, &l.session, &l.run, &l.goal, &mut rx)
        .await
        .unwrap()
        .unwrap();
    let (mut cp, mut ctx) = bind_task(f.db(), &l);
    inbox::open(f.db(), &l.session, &l.run).unwrap();
    assert_eq!(send(&first, "同一句").unwrap()["replayed"], true);
    assert_eq!(send(&second, "同一句").unwrap()["pending"], false);
    let saved = crate::commands::get_messages(app.state(), l.session.clone())
        .await
        .unwrap();
    assert_eq!(saved.len(), 3);
    assert_eq!(saved[1].id, staged[1].id);
    assert_eq!(saved[2].id, format!("inbox-{second}"));
    assert_eq!(
        import_live_messages(f.db(), &l.session, &mut ctx).unwrap(),
        2
    );
    assert_eq!(ctx.effective_goal().matches("同一句").count(), 2);
    assert_eq!(ctx.user_goal, l.goal);
    assert_eq!(
        ctx.pending_claim_chat_ids,
        [format!("inbox-{first}"), format!("inbox-{second}")]
    );
    assert_eq!(
        import_live_messages(f.db(), &l.session, &mut ctx).unwrap(),
        0
    );
    {
        let _wait = control::HumanWait::open(&l.session, &l.run);
        assert!(send(&last, "同意").is_err());
        assert!(rx.try_recv().is_err());
    }
    channel::set_supplements_closed(&l.run, true);
    assert_eq!(send(&last, "再测手机").unwrap()["pending"], true);
    let commit = |checkpoint: &mut AgentCheckpoint| {
        finalization::commit_finalization(
            f.db(),
            checkpoint,
            &l.run,
            &l.session,
            &l.goal,
            &[],
            &json!({"summary":"完成"}),
            "完成",
            "mock",
        )
    };
    let version = cp.version;
    assert_eq!(commit(&mut cp).unwrap_err(), inbox::PENDING_MESSAGE);
    assert_eq!(cp.version, version);
    inbox::open(f.db(), &l.session, &l.run).unwrap();
    assert_eq!(
        import_live_messages(f.db(), &l.session, &mut ctx).unwrap(),
        1
    );
    assert!(ctx.effective_goal().ends_with("再测手机"));
    assert!(rx.try_recv().is_err());
    channel::set_supplements_closed(&l.run, true);
    cp.mark_done(&ctx);
    commit(&mut cp).unwrap();
    assert!(send(&Uuid::new_v4().to_string(), "太迟").is_err());
    control::release_run_channels(&l.session, &l.run, false).await;
    guard.finish(&Ok(()), Some(l.owner));
    assert_eq!(send(&last, "再测手机").unwrap()["replayed"], true);
    let conn = f.db().writer().unwrap();
    let count: (i64, i64) = conn
        .query_row(
            "SELECT message_count,(SELECT COUNT(*) FROM chat_messages WHERE session_id=?1)
        FROM chat_sessions WHERE id=?1",
            [&l.session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(count, (5, 5));
}

#[test]
fn pending_message_recovery_survives_rollback_and_repeated_restart() {
    use crate::agent::inbox;
    use tauri::Manager;
    let f = Fixture::new();
    let (_, l) = f.start(1, Workspace::Private);
    let app = tauri::test::mock_app();
    app.manage(f.db().clone());
    let guard =
        channel::SessionRunGuard::for_execution(app.handle(), &l.session, &l.run, &l.goal, 3, true);
    let key = Uuid::new_v4().to_string();
    inbox::send(f.db(), &l.session, &l.run, &key, "掉电前的要求").unwrap();
    {
        let conn = f.db().writer().unwrap();
        conn.execute_batch("CREATE TRIGGER refuse_message BEFORE DELETE ON agent_inbox_pending BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
        assert!(inbox::recover_pending(&conn).is_err());
        assert!(inbox::pending_on(&conn, &l.session, &l.run).unwrap());
        conn.execute_batch("DROP TRIGGER refuse_message;").unwrap();
        inbox::recover_pending(&conn).unwrap();
        inbox::recover_pending(&conn).unwrap();
        assert!(!inbox::pending_on(&conn, &l.session, &l.run).unwrap());
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM chat_messages WHERE session_id=?1",
                [&l.session],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
    }
    guard.finish(&Err("启动已停止".into()), Some(l.owner));
}

fn report_messages(db: &DbState, owner: &str) -> Vec<String> {
    let conn = db.reader().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT content FROM chat_messages WHERE session_id=?1
        AND role='assistant' AND run_id IS NULL AND id GLOB 'work-report-*' ORDER BY rowid",
        )
        .unwrap();
    let rows = stmt.query_map([owner], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

#[tokio::test]
async fn wake_batches_terminal_events_only_when_idle_and_reports_each_attempt_once() {
    let f = Fixture::new();
    let (first, a) = f.start(1, Workspace::Private);
    let (_, b) = f.start(2, Workspace::Private);
    let (_, c) = f.start(3, Workspace::Private);
    for (l, status, summary) in [
        (&a, "succeeded", "输出 A"),
        (&b, "failed", "失败 B"),
        (&c, "cancelled", "停止 C"),
    ] {
        run_trace::upsert_snapshot(
            f.db(),
            &l.run,
            &l.session,
            &l.goal,
            status,
            &[],
            Some(&json!({"summary":summary})),
        )
        .unwrap();
    }
    dismiss_notice(f.db(), &first, &format!("{}:succeeded", a.run)).unwrap();
    let before = notices(f.db()).unwrap();
    let batch = views::reports(&f.db().reader().unwrap(), &f.parent).unwrap();
    assert_eq!(batch.len(), 3);
    let db = f.db().clone();
    let owner = f.parent.clone();
    wake::deliver(&db, &owner, false).await.unwrap();
    assert!(report_messages(&db, &owner).is_empty());
    assert!(!wake::commit(&db, &owner, &batch, "不打断", None).unwrap());
    assert_eq!(
        views::reports(&db.reader().unwrap(), &owner).unwrap(),
        batch
    );
    drop((a, b, c, f._owner));
    // A missing model must degrade to the exact recorded outcome.
    db.writer()
        .unwrap()
        .execute("UPDATE models SET enabled=0", [])
        .unwrap();
    wake::deliver(&db, &owner, true).await.unwrap();
    let reports = report_messages(&db, &owner);
    assert_eq!(reports.len(), 1);
    for expected in ["已完成", "输出 A", "未完成", "失败 B", "已停止", "停止 C"] {
        assert!(reports[0].contains(expected), "{reports:?}");
    }
    assert!(!wake::commit(&db, &owner, &batch, "不能重放", None).unwrap());
    wake::deliver(&db, &owner, false).await.unwrap();
    assert_eq!(report_messages(&db, &owner), reports);
    assert_eq!(notices(&db).unwrap(), before);
    let mut context = SandwichContext::new("sys".into(), "原题".into());
    assert!(pending_updates(&db, &owner, &mut context)
        .unwrap()
        .is_empty());
    let conn = db.reader().unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM agent_run_traces WHERE session_id=?1",
            [&owner],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row(
            "SELECT message_count FROM chat_sessions WHERE id=?1",
            [&owner],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn reports_revalidate_supersession_question_and_deletion_and_rollback_atomically() {
    let f = Fixture::new();
    let (id, l) = f.start(1, Workspace::Private);
    let run = l.run.clone();
    runtime::fail_unfinished(f.db(), &l.session, &run, "第一次失败").unwrap();
    let old = views::reports(&f.db().reader().unwrap(), &f.parent).unwrap();
    drop(l);
    let (_, retry) = admit(
        f.db(),
        &f.src(2),
        &Request::Resume {
            work_id: id,
            run_id: run,
        },
        settings(),
    )
    .unwrap();
    let retry = retry.unwrap();
    let db = f.db().clone();
    let owner = f.parent.clone();
    runtime::fail_unfinished(&db, &retry.session, &retry.run, "后来失败").unwrap();
    let current = views::reports(&db.reader().unwrap(), &owner).unwrap();
    assert_eq!(current.len(), 1);
    let mut context = SandwichContext::new("system".into(), "不能代答".into());
    context.history_task_id = f.task.clone();
    let mut cp = AgentCheckpoint::new(owner.clone(), &context);
    cp.wait_for_human("同意吗".into(), &context);
    checkpoint::save_checkpoint(&db, &mut cp).unwrap();
    drop(f._owner);
    wake::deliver(&db, &owner, false).await.unwrap();
    assert!(!wake::commit(&db, &owner, &current, "不代答", None).unwrap());
    assert!(report_messages(&db, &owner).is_empty());
    db.writer()
        .unwrap()
        .execute("DELETE FROM agent_checkpoints WHERE run_id=?1", [&owner])
        .unwrap();
    assert!(!wake::commit(&db, &owner, &old, "旧的", None).unwrap());
    db.writer()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_insertion BEFORE INSERT ON chat_messages
        BEGIN SELECT RAISE(ABORT,'test'); END;",
        )
        .unwrap();
    assert!(wake::commit(&db, &owner, &current, "不丢事件", None).is_err());
    assert_eq!(
        views::reports(&db.reader().unwrap(), &owner).unwrap(),
        current
    );
    db.writer()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_insertion;")
        .unwrap();
    crate::db::delete_session_completely(&db.writer().unwrap(), &retry.session, None).unwrap();
    assert!(!wake::commit(&db, &owner, &current, "已删除", None).unwrap());
    assert!(report_messages(&db, &owner).is_empty());
}

#[tokio::test]
async fn upgrading_skips_historical_reports_but_recovers_new_interruptions_only_once() {
    let f = Fixture::new();
    let (_, historical) = f.start(1, Workspace::Private);
    let (id, running) = f.start(2, Workspace::Private);
    run_trace::upsert_snapshot(
        f.db(),
        &historical.run,
        &historical.session,
        &historical.goal,
        "succeeded",
        &[],
        Some(&json!({"summary":"旧版结束"})),
    )
    .unwrap();
    let path = f.data.root.join("test.db");
    let owner = f.parent.clone();
    let run = running.run.clone();
    let target = running.session.clone();
    assert_eq!(f.status(&id)["can_supplement"], true);
    let note = Request::Supplement {
        work_id: id,
        run_id: run.clone(),
        message: "排队期间转达".into(),
    };
    admission::supplement(f.db(), &f.src(3), &note).unwrap();
    let queued = channel::http::recent_agent_messages(&f.db().reader().unwrap(), &target).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["run_id"], run);
    assert!(queued[0]["content"]
        .as_str()
        .unwrap()
        .contains("排队期间转达"));
    assert!(
        channel::http::recent_agent_messages(&f.db().reader().unwrap(), &owner)
            .unwrap()
            .is_empty()
    );
    drop((historical, running, f._owner));
    f.data
        .db
        .writer()
        .unwrap()
        .execute_batch("ALTER TABLE agent_works DROP COLUMN reported_run_id;")
        .unwrap();
    let conn = crate::db::init_db(&path).unwrap();
    crate::agent::inbox::recover_pending(&conn).unwrap();
    assert_eq!(
        channel::http::recent_agent_messages(&conn, &target).unwrap(),
        queued
    );
    assert!(views::reports(&conn, &owner).unwrap().is_empty());
    crate::db::mark_orphan_running_traces_interrupted(&conn).unwrap();
    let reports = views::reports(&conn, &owner).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].run, run);
    drop(conn);
    // Reopening before delivery must not advance the acknowledgement.
    let db = DbState(std::sync::Arc::new(std::sync::Mutex::new(
        crate::db::init_db(&path).unwrap(),
    )));
    wake::deliver(&db, &owner, false).await.unwrap();
    wake::deliver(&db, &owner, false).await.unwrap();
    let messages = channel::http::recent_agent_messages(&db.reader().unwrap(), &owner).unwrap();
    assert_eq!(messages.len(), 1);
    assert!(messages[0]["run_id"].is_null());
    assert_eq!(messages[0]["role"], "assistant");
    assert!(messages[0]["content"].as_str().unwrap().contains("已停止"));
    assert!(!messages[0]["content"]
        .as_str()
        .unwrap()
        .contains("旧版结束"));
}

#[tokio::test]
async fn dot_wake_keeps_complete_markdown_while_other_owners_get_bounded_excerpts() {
    use crate::agent::dot::SESSION;
    let f = Fixture::new();
    let (id, launch) = f.start(1, Workspace::Private);
    let text = format!(
        "{}\n\n| 来源 | 说明 |\n|---|---|\n| [链接](https://example.org/full) | 表格尾段 |\n",
        "完整结果".repeat(1150)
    );
    run_trace::upsert_snapshot(
        f.db(),
        &launch.run,
        &launch.session,
        &launch.goal,
        "succeeded",
        &[],
        Some(&json!({"summary":"摘要"})),
    )
    .unwrap();
    {
        let conn = f.db().writer().unwrap();
        conn.execute(
            "INSERT INTO chat_messages(id,session_id,role,content,created_at,run_id)
             VALUES('full',?1,'assistant',?2,'now',?3)",
            params![launch.session, text, launch.run],
        )
        .unwrap();
        assert_eq!(
            views::reports(&conn, &f.parent).unwrap()[0]
                .body
                .chars()
                .count(),
            1201
        );
        conn.execute(
            "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
             VALUES(?1,'Dot','mock','now','now')",
            [SESSION],
        )
        .unwrap();
        conn.execute("UPDATE agent_works SET owner_session_id=?1", [SESSION])
            .unwrap();
    }
    drop(launch);
    wake::deliver(f.db(), SESSION, true).await.unwrap();
    wake::deliver(f.db(), SESSION, false).await.unwrap();
    let messages = report_messages(f.db(), SESSION);
    assert_eq!(messages, [format!("Work · 检查  ·  已完成\n\n{text}")]);
    let status = views::status(f.db(), SESSION, &id, 0).unwrap();
    assert_eq!(status["next_offset"], 4000);
    assert_eq!(status["result"].as_str().unwrap().chars().count(), 4000);
}

#[tokio::test]
async fn dot_checks_only_its_current_attempt_and_recovers_missed_progress_and_completion_once() {
    use crate::agent::dot::{self, SESSION};
    let f = Fixture::new();
    let db = f.db();
    let (id, a) = f.start(1, Workspace::Private);
    let (_, other) = f.start(2, Workspace::Private);
    {
        let conn = db.writer().unwrap();
        conn.execute(
            "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
            VALUES(?1,'Dot','mock','now','now')",
            [SESSION],
        )
        .unwrap();
        conn.execute(
            "UPDATE agent_works SET owner_session_id=?1 WHERE id=?2",
            params![SESSION, id],
        )
        .unwrap();
    }
    let mut cursor = -1;
    assert!(
        !dot_watch::check(db, &other.session, &other.run, &mut cursor)
            .await
            .unwrap()
    );
    assert!(!dot_watch::check(db, &a.session, &other.run, &mut cursor)
        .await
        .unwrap());
    assert!(dot_watch::check(db, &a.session, &a.run, &mut cursor)
        .await
        .unwrap());
    run_trace::upsert_snapshot(db, &a.run, &a.session, &a.goal, "running", &[], None).unwrap();
    let append = |seq, kind, text| {
        let step = json!({
            "id":seq+1, "status":"succeeded", "tool":"read_file", "finding_kind":kind, "finding":text,
            "description":"private", "thinking":"private", "output":"private"
        });
        run_trace::append_step(db, &a.run, seq, &step).unwrap()
    };
    append(0, "start", "private");
    append(1, "milestone", "完成第一项");
    assert!(dot::progress(
        db,
        &a.session,
        &a.run,
        2,
        Some("milestone"),
        Some("完成第一项")
    )
    .unwrap());
    append(2, "breakthrough", "完成第二项");
    db.writer()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_progress BEFORE INSERT ON agent_dot_metadata
        BEGIN SELECT RAISE(ABORT,'lost progress'); END;",
        )
        .unwrap();
    assert!(dot_watch::check(db, &a.session, &a.run, &mut cursor)
        .await
        .is_err());
    assert_eq!(cursor, 1);
    db.writer()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_progress")
        .unwrap();
    assert!(dot_watch::check(db, &a.session, &a.run, &mut cursor)
        .await
        .unwrap());
    assert_eq!(cursor, 2);
    assert!(!dot::progress(
        db,
        &a.session,
        &a.run,
        3,
        Some("breakthrough"),
        Some("完成第二项")
    )
    .unwrap());
    append(3, "breakthrough", "完成第二项");
    assert!(dot_watch::check(db, &a.session, &a.run, &mut cursor)
        .await
        .unwrap());
    assert!(dot_watch::check(db, &a.session, &a.run, &mut cursor)
        .await
        .unwrap());
    let recent = dot::recent_findings(&*db.reader().unwrap(), &id, &a.run, 6).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0]["text"], "完成第二项");
    assert_eq!(recent[1]["text"], "完成第一项");
    // Exercise the actual timer, including an interleaved failed retry that
    // shares a step number but was never a public progress event.
    use tokio::time::{pause, sleep, timeout, Duration};
    pause();
    let monitor = tokio::spawn(dot_watch::monitor(
        db.clone(),
        a.session.clone(),
        a.run.clone(),
    ));
    tokio::task::yield_now().await;
    run_trace::append_step(
        db,
        &a.run,
        4,
        &json!({
            "id":"6-attempt-1","step_id":6,"status":"failed","tool":"read_file",
            "finding_kind":"warning","finding":"private"
        }),
    )
    .unwrap();
    append(5, "milestone", "完成第三项");
    let findings = || dot::recent_findings(&*db.reader().unwrap(), &id, &a.run, 6).unwrap();
    // Let the runtime drive the paused clock to either side of the tick.
    // Advancing exactly to a deadline need not poll the awakened task yet.
    sleep(Duration::from_secs(29)).await;
    assert_eq!(findings(), recent);
    sleep(Duration::from_secs(2)).await;
    let recovered = findings();
    assert_eq!(recovered.len(), 3);
    assert_eq!(recovered[0]["text"], "完成第三项");
    append(6, "milestone", "不补发过期阶段");
    run_trace::upsert_snapshot(
        db,
        &a.run,
        &a.session,
        &a.goal,
        "succeeded",
        &[],
        Some(&json!({"summary":"全部完成"})),
    )
    .unwrap();
    timeout(Duration::from_secs(31), monitor).await.unwrap().unwrap();
    assert_eq!(report_messages(db, SESSION).len(), 1);
    wake::deliver(db, SESSION, false).await.unwrap();
    assert!(!dot_watch::check(db, &a.session, &a.run, &mut cursor)
        .await
        .unwrap());
    assert_eq!(
        report_messages(db, SESSION),
        ["Work · 检查  ·  已完成\n\n全部完成"]
    );
    assert_eq!(findings(), recovered);
    db.writer()
        .unwrap()
        .execute(
            "UPDATE agent_works SET run_id='replacement' WHERE id=?1",
            [&id],
        )
        .unwrap();
    assert!(!dot_watch::check(db, &a.session, &a.run, &mut cursor)
        .await
        .unwrap());
}

#[tokio::test]
async fn simultaneous_dot_subtasks_and_independent_work_each_deliver_one_exact_result() {
    use crate::agent::dot::SESSION;
    let f = Fixture::new();
    let jobs = [
        f.start(1, Workspace::Private),
        f.start(2, Workspace::Private),
        f.start(3, Workspace::Private),
        f.start(4, Workspace::Private),
    ];
    for (id, launch) in &jobs {
        run_trace::upsert_snapshot(
            f.db(),
            &launch.run,
            &launch.session,
            &launch.goal,
            "succeeded",
            &[],
            Some(&json!({"summary":format!("预报-{id}")})),
        )
        .unwrap();
    }
    {
        let conn = f.db().writer().unwrap();
        conn.execute(
            "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
             VALUES(?1,'Dot','mock','now','now')",
            [SESSION],
        )
        .unwrap();
        conn.execute(
            "UPDATE agent_works SET owner_session_id=?1,
                dot_activity=CASE WHEN id IN (?2,?3) THEN 'search' END",
            params![SESSION, jobs[0].0, jobs[1].0],
        )
        .unwrap();
    }
    wake::deliver(f.db(), SESSION, false).await.unwrap();
    wake::deliver(f.db(), SESSION, false).await.unwrap();
    assert_eq!(report_messages(f.db(), SESSION).len(), jobs.len());
    let conn = f.db().reader().unwrap();
    for (id, launch) in &jobs {
        let content: String = conn
            .query_row(
                "SELECT content FROM chat_messages c JOIN agent_dot_metadata m ON c.id=m.message_id
                 WHERE c.session_id=?1 AND json_array_length(m.links_json)=1
                 AND json_extract(m.links_json,'$[0].work_id')=?2
                 AND json_extract(m.links_json,'$[0].run_id')=?3",
                params![SESSION, id, launch.run],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(content, format!("Work · 检查  ·  已完成\n\n预报-{id}"));
    }
}
