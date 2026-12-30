//! Real root runs and real session controls, using a local SSE responder for
//! model turns. Run each ignored Wry test in its own process.
use super::*;
use crate::agent::{
    checkpoint, control, main_loop, router::ModelRoutingConfig, stage_settings::StageSettings, work,
};
use crate::commands::projects;
use std::time::Duration;

fn desktop(db: &DbState) -> tauri::App {
    disable_fixture_plugins(db);
    tauri::Builder::default()
        .any_thread()
        .manage(db.clone())
        .manage(crate::agent::dot::Inbox::default())
        .manage(Arc::new(tokio::sync::Mutex::new(PluginRegistry::new())))
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap()
}

async fn invoke(app: &tauri::App, session: &str, goal: &str) {
    let mut routing = ModelRoutingConfig::default();
    crate::agent::execution::runtime::bind_primary_model(&mut routing, "mock");
    routing.stages = StageSettings {
        plan: Some(false),
        plan_review: Some(false),
        stage_review: Some(false),
        final_review: Some(false),
    };
    let run = Box::pin(main_loop::run_agent_main_loop_in_workspace(
        app.handle().clone(),
        app.state(),
        app.state(),
        routing,
        goal.to_owned(),
        true,
        Some(session.to_string()),
        Some(false),
        Some(1),
        None,
        None,
        None,
        Some("auto".into()),
        None,
        None,
        None,
    ));
    tokio::time::timeout(Duration::from_secs(25), run)
        .await
        .unwrap()
        .unwrap();
}

async fn wait_for_exit(session: &str) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while control::active_execution_run_id(session).unwrap().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn wait_for_report(db: &DbState, owner: &str) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let result:Option<String>=db.writer().unwrap().query_row(
                "SELECT max(content) FROM chat_messages WHERE session_id=?1 AND role='assistant'
                    AND id GLOB 'work-report-*' AND run_id IS NULL",
                [owner],|r|r.get(0)).unwrap();
            if let Some(text) = result {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_work_finishes_foreground_then_waits_for_real_scoped_reply_and_notifies_once() {
    tauri::async_runtime::block_on(async {
        // Sharing the project makes the request order deterministic: Work
        // cannot reach its first model request until the launcher releases it.
        let outputs = [
            json!({"route":"direct","reason":"发起后台任务"}),
            json!({"tool":"work","params":{"action":"start","goal":"请确认后汇总","workspace":"current_project","title":"汇总测试"}}),
            json!({"tool":"work","params":{"action":"list"}}),
            json!({"tool":"finish","params":{"summary":"已交给后台"}}),
            json!({"route":"direct","reason":"独立会话"}),
            json!({"tool":"ask_human","params":{"message":"请确认汇总口径"}}),
            json!({"tool":"finish","params":{"summary":"独立结果 work-only-134"}}),
            json!({"route":"direct","reason":"查进度"}),
            json!({"tool":"work","params":{"action":"list"}}),
            json!({"tool":"finish","params":{"summary":"收到更新"}}),
        ];
        let expected = outputs.len();
        let fixture = Fixture::with_responder(move |index, body| {
            if body["stream"] == false {
                return json!({"fixture_json":{"choices":[{"message":{"content":"自动汇报-658"},"finish_reason":"stop"}]}});
            }
            let n=if index>7 {index-1} else {index};
            response(&outputs[n.min(expected-1)].to_string(),Some("stop"))
        })
        .await;
        let root = fixture.data.root.join("work-project");
        std::fs::create_dir_all(&root).unwrap();
        let db = &fixture.data.db;
        let session = {
            let conn = db.writer().unwrap();
            let p =
                projects::create_project_row(&conn, "Work test", root.to_str().unwrap()).unwrap();
            projects::create_project_session_row(&conn, &p.id, "source", "mock")
                .unwrap()
                .id
        };
        let app = desktop(db);
        invoke(&app, &session, "让独立任务在这个项目后台汇总，先回话").await;
        let (id, target, run): (String, String, String) = db
            .writer()
            .unwrap()
            .query_row(
                "SELECT id,session_id,run_id FROM agent_works WHERE owner_session_id=?1",
                [&session],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_ne!(target, session);
        assert!(control::active_execution_run_id(&session)
            .unwrap()
            .is_none());
        assert_eq!(
            checkpoint::load_checkpoint(db, &session)
                .unwrap()
                .unwrap()
                .phase,
            checkpoint::AgentPhase::Done
        );
        let wait = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Some(wait) = control::current_human_wait(&target, &run) {
                    if work::notices(db).unwrap()[0]["status"] == "waiting_human" {
                        break wait;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            control::send_human_reply(db, &target, "旧回答".into(), (&run, "stale"))
                .await
                .is_err()
        );
        control::send_human_reply(db, &target, "按月份汇总".into(), (&run, &wait))
            .await
            .unwrap();
        wait_for_exit(&target).await;
        let notice = work::notices(db).unwrap();
        assert_eq!(notice[0]["work_id"], id);
        assert_eq!(notice[0]["status"], "succeeded");
        assert_eq!(
            checkpoint::load_checkpoint(db, &target)
                .unwrap()
                .unwrap()
                .phase,
            checkpoint::AgentPhase::Done
        );
        let report = wait_for_report(db, &session).await;
        assert!(report.contains("自动汇报-658") && report.contains("已完成"));
        assert!(control::active_execution_run_id(&session)
            .unwrap()
            .is_none());
        invoke(&app, &session, "刚才的任务怎样了").await;
        let requests = fixture.requests.lock().unwrap();
        let body = |index: usize| requests[index]["messages"].to_string();
        assert_eq!(requests.len(), expected + 1);
        assert!(body(2).contains(&id) && body(2).contains("queued"));
        assert!(body(5).contains(&session) && body(5).contains("请确认后汇总"));
        assert!(body(6).contains("按月份汇总") && !body(6).contains("旧回答"));
        assert_eq!(requests[7]["stream"], false);
        assert!(
            body(7).contains("work-only-134") && !body(7).contains("让独立任务在这个项目后台汇总")
        );
        assert!(body(9).contains("自动汇报-658") && !body(9).contains("独立 Work 有状态更新"));
        assert!(!body(9).contains("work-only-134"));
        assert_eq!(
            db.writer()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM chat_messages WHERE session_id=?1 AND role='user'",
                    [&session],
                    |r| r.get::<_, usize>(0)
                )
                .unwrap(),
            2
        );
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_private_work_overlaps_foreground_and_resumes_without_an_invented_reply() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    tauri::async_runtime::block_on(async {
        // Both sessions can issue a model request at the same time. Keep one
        // script per task and take the real control IDs from the admission.
        const SOURCE: &str = "前台标记-493";
        const ANSWER: &str = "只给前台的回答-976";
        let target = Arc::new(Mutex::new(Value::Null));
        let control_ids = target.clone();
        let main_step = Arc::new(AtomicUsize::new(0));
        let other_step = Arc::new(AtomicUsize::new(0));
        let fixture = Fixture::with_responder(move |_, body| {
            if body["stream"]==false{
                return json!({"fixture_json":{"choices":[{"message":{"content":"重试后完成-692"}}]}});
            }
            let foreground = body["messages"].to_string().contains(SOURCE);
            let counter = if foreground { &main_step } else { &other_step };
            let output = match (foreground, counter.fetch_add(1, Ordering::SeqCst)) {
                (true, 0 | 5) | (false, 0) => json!({"route":"direct","reason":"独立执行"}),
                (true, 1) => {
                    json!({"tool":"work","params":{"action":"start","goal":"独立任务-497"}})
                }
                (true, 2) => json!({"tool":"ask_human","params":{"message":"是否暂停后台任务？"}}),
                (true, step @ (3 | 6)) => {
                    let ids = control_ids.lock().unwrap();
                    json!({"tool":"work","params":{"action":if step==3 {"cancel"}else{"resume"},
                        "work_id":ids["work_id"],"run_id":ids["run_id"]}})
                }
                (false, 1) => json!({"tool":"ask_human","params":{"message":"独立任务需要你确认"}}),
                (false, _) => {
                    json!({"tool":"finish","params":{"summary":"已恢复，保留待确认项。"}})
                }
                _ => json!({"tool":"finish","params":{"summary":"已发出操作。"}}),
            };
            response(&output.to_string(), Some("stop"))
        })
        .await;
        let db = &fixture.data.db;
        let app = desktop(db);
        let session = projects::create_plain_session_row(&db.writer().unwrap(), "主对话", "mock")
            .unwrap()
            .id;
        let answer = async {
            loop {
                let notice = work::notices(db).unwrap()[0].clone();
                if notice["status"] == "waiting_human" {
                    let current = control::active_execution_run_id(&session).unwrap().unwrap();
                    if let Some(wait) = control::current_human_wait(&session, &current) {
                        let other = notice["session_id"].as_str().unwrap();
                        let run = notice["run_id"].as_str().unwrap();
                        assert_ne!(other, session);
                        assert!(notice["project_id"].is_null());
                        let other_wait = control::current_human_wait(other, run).unwrap();
                        assert!(control::send_human_reply(
                            db,
                            other,
                            ANSWER.into(),
                            (&current, &wait)
                        )
                        .await
                        .is_err());
                        assert_eq!(control::current_human_wait(other, run), Some(other_wait));
                        *target.lock().unwrap() = notice;
                        control::send_human_reply(
                            db,
                            &session,
                            ANSWER.into(),
                            (&current, &wait),
                        )
                        .await
                        .unwrap();
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(invoke(&app, &session, SOURCE), answer);
        })
        .await
        .unwrap();
        let first = target.lock().unwrap().clone();
        let other = first["session_id"].as_str().unwrap();
        wait_for_exit(other).await;
        assert_eq!(work::notices(db).unwrap()[0]["status"], "cancelled");
        invoke(&app, &session, &format!("{SOURCE} 继续原任务")).await;
        wait_for_exit(other).await;
        let after = work::notices(db).unwrap()[0].clone();
        let report = wait_for_report(db, &session).await;
        assert!(report.contains("重试后完成-692"));
        assert_eq!(after["status"], "succeeded");
        assert_eq!(after["work_id"], first["work_id"]);
        assert_ne!(after["run_id"], first["run_id"]);
        let cp = checkpoint::load_checkpoint(db, other).unwrap().unwrap();
        assert_eq!(cp.data.history_task_id, after["work_id"]);
        assert_eq!(cp.data.user_goal, "独立任务-497");
        assert_eq!(
            db.writer()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM chat_messages WHERE session_id=?1 AND role='user'",
                    [other],
                    |r| r.get::<_, usize>(0)
                )
                .unwrap(),
            1
        );
        let bodies: Vec<_> = fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|b| b["stream"] != false)
            .map(|b| b["messages"].to_string())
            .collect();
        assert!(bodies
            .iter()
            .any(|b| b.contains(ANSWER) && b.contains("stop_requested")));
        let background: Vec<_> = bodies.iter().filter(|b| !b.contains(SOURCE)).collect();
        assert_eq!(background.len(), 3);
        assert!(background.iter().all(|b| !b.contains(ANSWER)));
        assert!(background.last().unwrap().contains("同一任务续跑"));
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_cross_project_messages_reopen_stale_finishes_then_wake_the_idle_source() {
    use crate::agent::inbox;
    use std::sync::atomic::{AtomicUsize, Ordering};
    tauri::async_runtime::block_on(async {
        const SOURCE: &str = "源会话-A-928";
        const WORK: &str = "目标任务-B-136";
        let setup = Arc::new(Mutex::new(None::<(DbState, String, String)>));
        let ctx = setup.clone();
        let main_step = Arc::new(AtomicUsize::new(0));
        let other_step = Arc::new(AtomicUsize::new(0));
        let fixture=Fixture::with_responder(move |_,body|{
            if body["stream"]==false {
                return json!({"fixture_json":{"choices":[{"message":{"content":"来自项目 B 的汇报"}}]}});
            }
            let prompt=body["messages"].to_string();
            let source=prompt.contains(SOURCE);
            let index=if source {&main_step} else {&other_step}.fetch_add(1,Ordering::SeqCst);
            let (db,owner,project)=ctx.lock().unwrap().clone().unwrap();
            let result=match (source,index){
                (_,0)=>json!({"route":"direct","reason":"通用会话"}),
                (true,1)=>json!({"tool":"work","params":{"action":"projects","query":"项目 B"}}),
                (true,2)=>json!({"tool":"work","params":{"action":"start","workspace":"project","project_id":project,"goal":WORK}}),
                (true,3)=>json!({"tool":"ask_human","params":{"message":"前台问题-452"}}),
                (true,4)|(false,1)=>{
                    let session=if source {owner} else {
                        db.writer().unwrap().query_row("SELECT session_id FROM agent_works WHERE owner_session_id=?1",
                            [&owner],|r|r.get::<_,String>(0)).unwrap()
                    };
                    let run=control::active_execution_run_id(&session).unwrap().unwrap();
                    // Send while an actual model request is in flight. The
                    // returned finish cannot have considered these messages.
                    for text in if source {["前台追加-1","前台追加-2"]} else {["后台追加-1","后台追加-2"]} {
                        inbox::send(&db,&session,&run,&uuid::Uuid::new_v4().to_string(),text).unwrap();
                    }
                    json!({"tool":"finish","params":{"summary":"旧结果不应交付"}})
                }
                (true,_)=>json!({"tool":"finish","params":{"summary":"前台已处理补充"}}),
                (false,_)=>json!({"tool":"finish","params":{"summary":"后台已处理补充"}}),
            };
            response(&result.to_string(),Some("stop"))
        }).await;
        let db = &fixture.data.db;
        let app = desktop(db);
        let register = |name: &str| {
            let path = fixture.data.root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            projects::create_project_row(&db.writer().unwrap(), name, path.to_str().unwrap())
                .unwrap()
        };
        let a = register("项目 A");
        let b = register("项目 B");
        let session =
            projects::create_project_session_row(&db.writer().unwrap(), &a.id, "前台", "mock")
                .unwrap()
                .id;
        *setup.lock().unwrap() = Some((db.clone(), session.clone(), b.id.clone()));
        let wait_and_answer = async {
            loop {
                if let Some(run) = control::active_execution_run_id(&session).unwrap() {
                    if let Some(wait) = control::current_human_wait(&session, &run) {
                        let target: String = db
                            .writer()
                            .unwrap()
                            .query_row(
                                "SELECT session_id FROM agent_works WHERE owner_session_id=?1",
                                [&session],
                                |r| r.get(0),
                            )
                            .unwrap();
                        assert_eq!(
                            projects::project_for_session(&db.writer().unwrap(), &target)
                                .unwrap()
                                .unwrap()
                                .id,
                            b.id
                        );
                        wait_for_exit(&target).await;
                        // Waiting for the other project would hang here if the
                        // independent work had acquired project A by mistake.
                        assert_eq!(work::notices(db).unwrap()[0]["status"], "succeeded");
                        assert_eq!(
                            control::current_human_wait(&session, &run).as_deref(),
                            Some(wait.as_str())
                        );
                        assert!(fixture
                            .requests
                            .lock()
                            .unwrap()
                            .iter()
                            .all(|r| r["stream"] != false));
                        control::send_human_reply(
                            db,
                            &session,
                            "只答前台".into(),
                            (&run, &wait),
                        )
                        .await
                        .unwrap();
                        break target;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (_, target) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(invoke(&app, &session, SOURCE), wait_and_answer)
        })
        .await
        .unwrap();
        let report = wait_for_report(db, &session).await;
        assert!(report.contains("来自项目 B 的汇报"));
        let requests = fixture.requests.lock().unwrap();
        let prompts: Vec<_> = requests.iter().map(|r| r["messages"].to_string()).collect();
        assert!(prompts[2].contains(&b.id));
        for (id, original, prefix, other) in [
            (&session, SOURCE, "前台", "后台"),
            (&target, WORK, "后台", "前台"),
        ] {
            let cp = checkpoint::load_checkpoint(db, id).unwrap().unwrap();
            assert_eq!(cp.phase, checkpoint::AgentPhase::Done);
            assert_eq!(cp.data.user_goal, original);
            let prompt = prompts
                .iter()
                .find(|m| m.contains(&format!("{prefix}追加-2")))
                .unwrap();
            assert!(
                prompt.find(&format!("{prefix}追加-1")).unwrap()
                    < prompt.find(&format!("{prefix}追加-2")).unwrap()
            );
            assert!(!prompt.contains(&format!("{other}追加-")));
            let count: i64 = db
                .writer()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM chat_messages WHERE session_id=?1
                AND role='user' AND id GLOB 'inbox-*'",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 2);
        }
        assert_eq!(requests.iter().filter(|r| r["stream"] == false).count(), 1);
        assert!(prompts.last().unwrap().contains("后台已处理补充"));
        assert!(!prompts.last().unwrap().contains("只答前台"));
        assert_eq!(db.writer().unwrap().query_row("SELECT COUNT(*) FROM chat_messages WHERE role='assistant' AND content='旧结果不应交付'",
            [],|r|r.get::<_,i64>(0)).unwrap(),0);
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_mobile_inbox_uses_the_same_receipt_and_never_answers_a_question() {
    use crate::agent::{channel, inbox, run_trace};
    use uuid::Uuid;
    tauri::async_runtime::block_on(async {
        let fixture = TestDb::new();
        let db = &fixture.db;
        let app = desktop(db);
        let session = projects::create_plain_session_row(&db.writer().unwrap(), "手机通道", "mock")
            .unwrap()
            .id;
        let run = Uuid::new_v4().to_string();
        let owner = control::SessionExecutionOwner::acquire(&session, &run).unwrap();
        run_trace::upsert_snapshot(db, &run, &session, "先检查", "running", &[], None).unwrap();
        let guard = channel::SessionRunGuard::for_execution(
            app.handle(),
            &session,
            &run,
            "先检查",
            1,
            false,
        );
        let config = channel::ChannelConfig::default();
        let token = config.token.clone();
        let router = channel::channel_router(Arc::new(channel::ChannelState {
            app: app.handle().clone(),
            config: Arc::new(std::sync::RwLock::new(config)),
            acp_token: None,
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let key = Uuid::new_v4().to_string();
        let send = |msg: Value| {
            client
                .post(format!("{url}/channel/run/{run}/supplement"))
                .header("x-channel-token", &token)
                .json(&msg)
                .send()
        };
        let msg = json!({"session_id":session,"message_id":key,"text":"给当前任务加一条"});
        let receipt = send(msg.clone())
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(receipt["pending"], true);
        inbox::open(db, &session, &run).unwrap();
        let repeat = inbox::submit_agent_message(
            app.state(),
            session.clone(),
            run.clone(),
            key,
            "给当前任务加一条".into(),
        )
        .unwrap();
        assert_eq!(repeat["replayed"], true);
        assert_eq!(receipt["id"], repeat["id"]);
        // Existing channel clients don't send an explicit id.
        send(json!({"text":"再补一条"}))
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        send(json!({"session_id":session, "text":"补".repeat(2049)}))
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let wait = control::HumanWait::open(&session, &run);
        assert_eq!(send(json!({"text":"同意"})).await.unwrap().status(), 409);
        assert_eq!(
            control::current_human_wait(&session, &run).as_deref(),
            Some(wait.id.as_str())
        );
        let mobile = client
            .get(format!("{url}/channel/session/{session}/traces"))
            .header("x-channel-token", &token)
            .header("X-Channel-Trace-Metadata", "compact")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(mobile["messages"].as_array().unwrap().len(), 3);
        assert_eq!(mobile["messages"][0]["content"], "给当前任务加一条");
        assert_eq!(mobile["messages"][1]["content"], "再补一条");
        assert_eq!(
            mobile["messages"][2]["content"],
            format!("{}…", "补".repeat(2047))
        );
        drop(wait);
        run_trace::upsert_snapshot(db, &run, &session, "先检查", "cancelled", &[], None).unwrap();
        guard.finish(&Ok(()), Some(owner));
        assert_eq!(
            send(json!({"text":"晚到的消息"})).await.unwrap().status(),
            409
        );
        channel::runs_store().lock().unwrap().remove(&run);
        let retry = send(msg.clone())
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(retry["replayed"], true);
        assert_eq!(retry["id"], receipt["id"]);
        let mut wrong = msg;
        wrong["session_id"] = json!("different");
        assert_eq!(send(wrong).await.unwrap().status(), 409);
        let conn = db.reader().unwrap();
        let lengths: (usize, usize) = conn.query_row(
            "SELECT count(*), max(length(content)) FROM chat_messages WHERE session_id=? AND role='user'",
            [&session], |row| Ok((row.get(0)?, row.get(1)?))
        ).unwrap();
        assert_eq!(lengths, (3, 2049));
        server.abort();
    });
}

fn dot_message(text: &str, action: Value) -> Value {
    json!({"id":uuid::Uuid::new_v4().to_string(),"text":text,"action":action,"model":"mock",
        "routing":{"flash":"mock","pro":"mock","vision":"mock",
            "stages":{"plan":false,"plan_review":false,"stage_review":false,"final_review":false}},
        "plan_mode":"auto","retries":1})
}

async fn send_dot(app: &tauri::App, input: &Value) -> Value {
    crate::agent::dot::dot_send(
        app.handle().clone(),
        serde_json::from_value(input.clone()).unwrap(),
        None,
        Some(crate::agent::dot::models::Mode::Auto),
    )
    .await
    .unwrap()
}

async fn dot_idle(app: &tauri::App) -> Value {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let snapshot =
                crate::agent::dot::dot_snapshot(app.state(), app.state(), None, None, None)
                    .await
                    .unwrap();
            if snapshot["busy"] == false {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Dot should never wait for Work or a stale model response")
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_selects_allowed_models_and_tiers_only_for_new_work() {
    use crate::agent::dot::{
        dot_send,
        models::{dot_set_work_model, Mode},
    };
    tauri::async_runtime::block_on(async {
        let bad = response(
            r#"{"tool":"work","params":{"action":"start","goal":"未受理的草稿","model":"mock"}}"#,
            Some("stop"),
        );
        let pick = response(
            r#"{"tool":"work","params":{"action":"start","goal":"检查清单","activity":"task","model":"m2"}}"#,
            Some("stop"),
        );
        let route = response(r#"{"route":"direct","reason":"测试"}"#, Some("stop"));
        let done = response(
            r#"{"tool":"finish","params":{"summary":"选择检查完成-369"}}"#,
            Some("stop"),
        );
        let fixture = Fixture::new(vec![
            response(r#"{"reply":"你好"}"#, Some("stop")),
            bad.clone(),
            bad.clone(),
            pick.clone(),
            route.clone(),
            done.clone(),
            bad,
            pick.clone(),
            route.clone(),
            done.clone(),
            pick,
            route,
            done,
        ])
        .await;
        let db = &fixture.data.db;
        let app = desktop(db);
        db.writer().unwrap().execute(
            "INSERT INTO models (id,platform_id,name,display_name,max_tokens,provider_capabilities,created_at)
             VALUES ('choice-id','mock','chosen-backend','助手',8192,?1,'now')",
            [r#"{"tiers":{"精细":{"reasoning_effort":"max"},"不共享":{"unlisted":"not-in-catalog"}}}"#]
        ).unwrap();
        let chat = |text| dot_message(text, json!({"kind":"chat"}));
        send_dot(&app, &chat("你好")).await;
        assert_eq!(dot_idle(&app).await["works"], json!([]));
        dot_set_work_model(
            app.state(),
            "choice-id".into(),
            vec!["auto".into(), "精细".into()],
        )
        .await
        .unwrap();
        send_dot(&app, &chat("这次测试越界")).await;
        let rejected = dot_idle(&app).await;
        assert_eq!(rejected["works"], json!([]));
        assert!(
            rejected["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("没有提交后台操作")
        );
        assert_eq!(fixture.requests.lock().unwrap().len(), 3);
        let mut seen = Vec::<Value>::new();
        for (source, name, id, effort, total) in [
            ("dot", "chosen-backend", "choice-id", "精细", 6),
            ("dot", "chosen-backend", "choice-id", "精细", 10),
            ("manual", "fixture", "mock", "auto", 13),
        ] {
            let mut input = chat("请检查清单");
            input["routing"]["role_models"] =
                json!({"planner":"mock","executor":"mock","reviewer":"mock"});
            let mode = if source == "manual" {
                input["routing"]["pro_reasoning_effort"] = json!("auto");
                Mode::Manual
            } else {
                Mode::Auto
            };
            dot_send(
                app.handle().clone(),
                serde_json::from_value(input).unwrap(),
                None,
                Some(mode),
            )
            .await
            .unwrap();
            let snap = dot_idle(&app).await;
            let items = snap["works"].as_array().unwrap();
            assert_eq!(items.len(), seen.len() + 1, "{snap}");
            let work = items
                .iter()
                .find(|w| !seen.contains(&w["work_id"]))
                .unwrap();
            seen.push(work["work_id"].clone());
            assert_eq!(
                work["work_model"],
                json!({"source":source,"name":name,"platform":"mock","effort":effort})
            );
            let session = work["session_id"].as_str().unwrap();
            wait_for_exit(session).await;
            assert!(wait_for_report(db, crate::agent::dot::SESSION)
                .await
                .contains("选择检查完成-369"));
            let settings: String = db
                .reader()
                .unwrap()
                .query_row(
                    "SELECT settings_json FROM agent_works WHERE session_id=?1",
                    [session],
                    |row| row.get(0),
                )
                .unwrap();
            let settings: Value = serde_json::from_str(&settings).unwrap();
            let routing = &settings["routing"];
            assert_eq!(settings["handoff"]["work_model"], work["work_model"]);
            for slot in ["pro", "flash"] {
                assert_eq!(routing[slot], id);
                assert_eq!(routing[format!("{slot}_reasoning_effort")], effort);
            }
            assert_eq!(routing["role_models"]["planner"], id);
            assert_eq!(routing["role_models"]["executor"], id);
            assert_eq!(routing["role_models"]["reviewer"], "mock");
            assert_eq!(routing["vision"], "mock");
            let calls = fixture.requests.lock().unwrap();
            assert_eq!(calls.len(), total);
            assert_eq!(calls[total - 3]["model"], "fixture");
            for req in &calls[total - 2..total] {
                assert_eq!(req["model"], name);
                if source == "dot" {
                    assert_eq!(req["reasoning_effort"], "max");
                } else {
                    assert!(req.get("reasoning_effort").is_none());
                }
            }
        }
        let calls = fixture.requests.lock().unwrap();
        for n in [0, 10] {
            assert!(!calls[n]["messages"]
                .to_string()
                .contains("available_models"));
        }
        let context: Value =
            serde_json::from_str(calls[3]["messages"][1]["content"].as_str().unwrap()).unwrap();
        let catalog = &context["available_models"];
        assert_eq!(catalog.as_array().unwrap().len(), 1);
        assert_eq!(catalog[0]["choices"], json!({"m1":"auto","m2":"精细"}));
        for private in ["choice-id", "不共享", "not-in-catalog", "reasoning_effort"] {
            assert!(!catalog.to_string().contains(private));
        }
        assert_eq!(calls[6]["messages"][1], calls[7]["messages"][1]);
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_attachment_shortcut_and_explicit_work_keep_separate_places() {
    use crate::agent::dot::files::{dot_stage_attachment, Source};
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::new(vec![
            response(r#"{"route":"direct","reason":"测试"}"#, Some("stop")),
            response(
                r#"{"tool":"finish","params":{"summary":"附件已核对-438"}}"#,
                Some("stop"),
            ),
            response(r#"{"route":"direct","reason":"测试"}"#, Some("stop")),
            response(
                r#"{"tool":"finish","params":{"summary":"独立处理-719"}}"#,
                Some("stop"),
            ),
        ])
        .await;
        let db = &fixture.data.db;
        let app = desktop(db);
        let path = fixture.data.root.join("离线清单.md");
        std::fs::write(&path, "核对材料-386").unwrap();
        let upload = dot_stage_attachment(Source::Local {
            path: path.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
        let mut input = dot_message("这个写得咋样", json!({"kind":"subtask"}));
        input["options"] = json!({"attachments":[upload]});
        send_dot(&app, &input).await;
        let first = dot_idle(&app).await;
        let a = &first["works"][0];
        assert_eq!(a["dot_activity"], "task");
        assert_eq!(a["title"], "Work · 离线清单.md");
        assert_eq!(first["messages"][1]["content"], "");
        wait_for_exit(a["session_id"].as_str().unwrap()).await;
        assert!(wait_for_report(db, crate::agent::dot::SESSION)
            .await
            .contains("附件已核对-438"));
        let other = dot_message("离线清单.md", json!({"kind":"work"}));
        send_dot(&app, &other).await;
        let second = dot_idle(&app).await;
        let b = second["works"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["work_id"] != a["work_id"])
            .unwrap();
        assert_eq!(b["title"], a["title"]);
        assert!(b["dot_activity"].is_null());
        wait_for_exit(b["session_id"].as_str().unwrap()).await;
        let sessions = crate::commands::get_sessions(app.state()).await.unwrap();
        assert!(sessions.iter().any(|s| s.session.id == b["session_id"]));
        assert!(!sessions.iter().any(|s| s.session.id == a["session_id"]));
        assert_eq!(fixture.requests.lock().unwrap().len(), 4);
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_replies_use_json_and_recover_empty_text_without_dispatching() {
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::new(vec![
            response(r#"{"reply":"我还记得那句话。"}"#, Some("stop")),
            response("{}", Some("stop")),
            response(r#"{"reply":"刚刚说的是豆子。"}"#, Some("stop")),
            response(
                r#"{"tool":"work","params":{"action":"list"}}"#,
                Some("stop"),
            ),
            response(r#"{"reply":"   "}"#, Some("stop")),
            response(
                r#"{"tool":"work","params":{"action":"start","goal":"不要执行"}}"#,
                Some("stop"),
            ),
            response("{}", Some("stop")),
            response("{}", Some("stop")),
            response("{}", Some("length")),
            response("还能接着聊。", Some("stop")),
        ])
        .await;
        let db = &fixture.data.db;
        db.writer()
            .unwrap()
            .execute(
                "UPDATE models SET name='deepseek-v4.1-flash-1214' WHERE id='mock'",
                [],
            )
            .unwrap();
        let app = desktop(db);
        for (text, expected, count) in [
            ("我说的是豆子", "我还记得那句话。", 1),
            ("你上下文很小啊", "刚刚说的是豆子。", 3),
            ("查一下进度", "没有提交后台操作", 6),
            ("啥呢", "没有返回正文", 8),
            ("测试截断", "没有返回完整", 9),
            ("你好啊", "还能接着聊。", 10),
        ] {
            let mut input = dot_message(text, json!({"kind":"chat"}));
            if count == 3 {
                db.writer().unwrap().execute(
                    "UPDATE models SET provider_capabilities=?1 WHERE id='mock'",
                    [json!({"tiers":{"轻快":{"tier_test":true},"off":{"tier_test":false}}}).to_string()],
                ).unwrap();
                input["effort"] = json!("轻快");
            }
            send_dot(&app, &input).await;
            let snap = dot_idle(&app).await;
            let rows = snap["messages"].as_array().unwrap();
            let reply = rows.last().unwrap()["content"].as_str().unwrap();
            assert!(
                reply.contains(expected) && !reply.contains("reply"),
                "{reply}"
            );
            assert_eq!(snap["works"], json!([]));
            assert_eq!(fixture.requests.lock().unwrap().len(), count);
            assert_eq!(send_dot(&app, &input).await["replayed"], true);
        }
        let requests = fixture.requests.lock().unwrap();
        // The correction uses the same tier. Later unselected turns do not pick "off".
        for (i, request) in requests.iter().enumerate() {
            assert_eq!(request.get("tier_test").and_then(Value::as_bool), matches!(i, 1 | 2).then_some(true));
        }
        // Dot's response contract lives in its messages. An empty model
        // profile must not silently force an API-specific output format.
        assert!(requests.iter().all(|r| r.get("response_format").is_none()));
        let msgs = |i: usize| requests[i]["messages"].as_array().unwrap();
        assert!(msgs(0)[0]["content"]
            .as_str()
            .unwrap()
            .contains(r#"{"reply":"#));
        assert_eq!(requests[0]["max_tokens"], 2048);
        let context: Value = serde_json::from_str(msgs(1)[1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(context["recent"][1]["text"], "我还记得那句话。");
        assert_eq!(context["current"], json!(["你上下文很小啊"]));
        for (first, retry) in [(1, 2), (4, 5), (6, 7)] {
            assert_eq!(requests[first]["model"], requests[retry]["model"]);
            assert_eq!(&msgs(retry)[..msgs(first).len()], msgs(first));
        }
        assert_eq!(msgs(4).len(), 4); // The read already ran. Retry retains its result.
        assert_eq!(msgs(5)[4]["content"], r#"{"reply":"   "}"#);
        let conn = db.reader().unwrap();
        let counts: (i64, i64, i64) = conn
            .query_row(
                "SELECT count(*),sum(t.status='failed'),sum(m.content='{}')
             FROM chat_messages m JOIN agent_run_traces t ON t.id=m.run_id
             WHERE m.session_id=?1 AND m.role='assistant'",
                [crate::agent::dot::SESSION],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(counts, (6, 3, 0));
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_chat_replaces_slow_generation_and_keeps_work_and_approval_independent() {
    use crate::agent::dot::SESSION;
    tauri::async_runtime::block_on(async {
        let fixture=Fixture::with_responder(move |index,body|{
            let messages=&body["messages"];
            let command=match index {
                0=>return json!({"fixture_delay":true}),
                1=>json!({"tool":"work","params":{"action":"projects","query":"移动端"}}),
                2=>{
                    let observed:Value=serde_json::from_str(messages[3]["content"].as_str().unwrap()).unwrap();
                    json!({"tool":"work","params":{"action":"start","goal":"后台排查-639","title":"查重试",
                        "workspace":"project","project_id":observed["result"]["projects"][0]["project_id"]}})
                },
                3=>json!({"route":"direct","reason":"后台任务"}),
                4=>json!({"tool":"ask_human","params":{"message":"检查哪一端？","form":{"kind":"single_select",
                    "options":[{"id":"mobile","label":"移动端"},{"id":"desktop","label":"桌面"}]}}}),
                5=>json!({"choices":["mobile"]}),
                6=>json!({"tool":"ask_human","params":{"message":"请确认测试范围-602"}}),
                7=>json!({"ask_user":true}),
                8=>{
                    let context:Value=serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
                    json!({"tool":"work","params":{"action":"status","work_id":context["recent_work"]["works"][0]["work_id"]}})
                },
                9=>return response("还在等你确认，咱们可以继续聊。",Some("stop")),
                _=>json!({"tool":"finish","params":{"summary":"只测移动端-476"}})
            };
            response(&command.to_string(),Some("stop"))
        }).await;
        let db = &fixture.data.db;
        let path = fixture.data.root.join("mobile");
        std::fs::create_dir_all(&path).unwrap();
        let project =
            projects::create_project_row(&db.writer().unwrap(), "移动端", path.to_str().unwrap())
                .unwrap();
        let app = desktop(db);
        let first = dot_message("帮我排查重试-892", json!({"kind":"chat"}));
        assert_eq!(send_dot(&app, &first).await["accepted"], true);
        tokio::time::timeout(Duration::from_secs(5), async {
            while fixture.requests.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let second = dot_message("就看移动端项目-398", json!({"kind":"chat"}));
        send_dot(&app, &second).await;
        assert_eq!(send_dot(&app, &second).await["replayed"], true);
        let snap = dot_idle(&app).await;
        assert_eq!(snap["messages"].as_array().unwrap().len(), 3, "{snap}");
        assert_eq!(snap["works"].as_array().unwrap().len(), 1, "{snap}");
        let work = &snap["works"][0];
        assert_eq!(work["project_id"], project.id);
        assert!(work["dot_activity"].is_null());
        let target = work["session_id"].as_str().unwrap();
        let run = work["run_id"].as_str().unwrap();
        let reference = json!({"work_id":work["work_id"],"run_id":run});
        assert_eq!(snap["messages"][2]["links"][0], reference);
        assert_eq!(snap["messages"][2]["content"], "");
        assert_eq!(snap["messages"][2]["chat_only"], false);
        assert_eq!(control::active_execution_run_id(SESSION).unwrap(), None);
        let wait = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(wait) = control::current_human_wait(target, run) {
                    break wait;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let request = dot_message("它还在跑吗-471", json!({"kind":"chat"}));
        send_dot(&app, &request).await;
        let snap = dot_idle(&app).await;
        assert_eq!(snap["works"][0]["status"], "waiting_human");
        let question = &snap["works"][0]["questions"][0];
        assert_eq!(question["wait_id"], wait);
        assert_eq!(question["question"], "请确认测试范围-602");
        assert_eq!(question["can_reply"], true);
        assert_eq!(
            snap["messages"][4]["content"], "还在等你确认，咱们可以继续聊。",
            "{snap}"
        );
        let wrong = dot_message(
            "不能代答-245",
            json!({"kind":"supplement","work_id":work["work_id"],"run_id":run}),
        );
        send_dot(&app, &wrong).await;
        let snap = dot_idle(&app).await;
        assert!(
            snap["messages"][6]["content"]
                .as_str()
                .unwrap()
                .contains("等待人工回答"),
            "{snap}"
        );
        assert_eq!(
            control::current_human_wait(target, run).as_deref(),
            Some(wait.as_str())
        );
        control::send_human_reply(db, target, "原始回答-425".into(), (run, &wait))
            .await
            .unwrap();
        wait_for_exit(target).await;
        assert!(wait_for_report(db, SESSION)
            .await
            .contains("只测移动端-476"));
        let done = dot_idle(&app).await;
        assert_eq!(done["works"][0]["status"], "succeeded");
        assert_eq!(done["messages"][7]["links"][0], reference);
        assert_eq!(send_dot(&app, &first).await["replayed"], true);
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 11);
        let prompt = |i: usize| requests[i]["messages"].to_string();
        assert!(!prompt(0).contains("就看移动端项目-398"));
        assert!(prompt(1).contains("帮我排查重试-892") && prompt(1).contains("就看移动端项目-398"));
        assert!(prompt(2).contains(&project.id));
        assert!(prompt(4).contains("帮我排查重试-892") && prompt(4).contains("就看移动端项目-398"));
        assert!(prompt(5).contains("帮我排查重试-892") && prompt(5).contains("就看移动端项目-398"));
        assert!(prompt(6).contains("Dot 代为判断") && prompt(6).contains("mobile（移动端）"));
        assert!(prompt(9).contains("waiting_human"));
        assert!(!prompt(10).contains("不能代答-245") && prompt(10).contains("原始回答-425"));
        assert!(!prompt(10).contains("它还在跑吗-471"));
        assert!(requests.iter().all(|req| req["stream"] == true));
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_explicit_project_keeps_chat_live_while_queued_and_delivers_the_original_supplement_once(
) {
    use crate::agent::{
        dot::{
            files::{dot_stage_attachment, Source},
            SESSION,
        },
        workspace_lock,
    };
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::with_responder(move |index, body| {
            if body["messages"][1]["content"].is_array() {
                return response("图片观察已完成-187", Some("stop"));
            }
            match index {
                0 => json!({"fixture_delay":true}),
                1 => response("聊天没有等工作区。", Some("stop")),
                2 | 5 => response(
                    &json!({"route":"direct","reason":"项目任务"}).to_string(),
                    Some("stop"),
                ),
                _ => response(
                    &json!({"tool":"finish","params":{"summary":"按补充执行"}}).to_string(),
                    Some("stop"),
                ),
            }
        })
        .await;
        let db = &fixture.data.db;
        let app = desktop(db);
        let path = fixture.data.root.join("busy");
        std::fs::create_dir_all(&path).unwrap();
        let project =
            projects::create_project_row(&db.writer().unwrap(), "繁忙项目", path.to_str().unwrap())
                .unwrap();
        let guard = workspace_lock::acquire_workspace_lock(&path, "other", "outside", "占用项目")
            .await
            .unwrap();
        let slow = dot_message("慢回复-446", json!({"kind":"chat"}));
        send_dot(&app, &slow).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while fixture.requests.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let until_messages = |count: usize| {
            let app = &app;
            async move {
                tokio::time::timeout(Duration::from_secs(4), async {
                    loop {
                        let snapshot = crate::agent::dot::dot_snapshot(
                            app.state(),
                            app.state(),
                            None,
                            None,
                            None,
                        )
                        .await
                        .unwrap();
                        if snapshot["messages"].as_array().unwrap().len() >= count {
                            break snapshot;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("explicit actions must not queue behind model latency")
            }
        };
        let mut first = dot_message(
            "排队的目标-383",
            json!({"kind":"work","project_id":project.id}),
        );
        db.writer().unwrap().execute(
            "INSERT INTO models (id,platform_id,name,display_name,max_tokens,created_at,provider_capabilities)
             VALUES ('temp','mock','temp-executor','单次模型',8192,'now',?1)",
            [json!({"tiers":{"精细":{"reasoning_effort":"custom-tier"}}}).to_string()]).unwrap();
        first["routing"]["pro"] = json!("temp");
        first["routing"]["flash"] = json!("temp");
        first["routing"]["pro_reasoning_effort"] = json!("精细");
        first["routing"]["flash_reasoning_effort"] = json!("精细");
        first["routing"]["role_models"] = json!({"planner":"temp","executor":"temp"});
        first["routing"]["reasoning_effort_version"] = json!(2);
        first["model"] = json!("unavailable-chat-model");
        let note = fixture.data.root.join("说明.txt");
        std::fs::write(&note, "原始材料-976").unwrap();
        let upload = dot_stage_attachment(Source::Local {
            path: note.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
        first["options"] = json!({"attachments":[upload],"quote":format!("dot-user-{}",slow["id"].as_str().unwrap())});
        std::fs::write(&note, "补充材料-458").unwrap();
        send_dot(&app, &first).await;
        let snap = until_messages(3).await;
        assert_eq!(snap["busy"], true);
        let w = &snap["works"][0];
        assert_eq!(w["status"], "queued", "{snap}");
        assert_eq!(snap["messages"][2]["links"][0]["work_id"], w["work_id"]);
        assert_eq!(snap["messages"][2]["content"], "");
        let target = w["session_id"].as_str().unwrap();
        let mut add = dot_message(
            "补充原文-374",
            json!({"kind":"supplement","work_id":w["work_id"],"run_id":w["run_id"]}),
        );
        let later = dot_stage_attachment(Source::Local {
            path: note.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
        let photo=dot_stage_attachment(Source::Pasted{name:"示例.png".into(),
            data:"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=".into()}).await.unwrap();
        add["options"] = json!({"attachments":[later,photo]});
        send_dot(&app, &add).await;
        assert_eq!(send_dot(&app, &add).await["replayed"], true);
        let after = until_messages(5).await;
        assert_eq!(after["messages"][3]["attachments"][1]["name"], "示例.png");
        assert_eq!(
            after["messages"][4]["supplement"]["state"], "queued",
            "{after}"
        );
        assert!(!after.to_string().contains("base64") && !after.to_string().contains("digest"));
        assert_eq!(
            after["messages"][4]["links"][0]["work_id"], w["work_id"],
            "{after}"
        );
        assert_eq!(fixture.requests.lock().unwrap().len(), 1);
        send_dot(&app, &dot_message("聊点别的-268", json!({"kind":"chat"}))).await;
        let reply = dot_idle(&app).await;
        assert_eq!(reply["messages"][6]["content"], "聊天没有等工作区。");
        assert_eq!(reply["works"][0]["status"], "queued");
        assert_eq!(fixture.requests.lock().unwrap().len(), 2);
        drop(guard);
        wait_for_exit(target).await;
        assert!(wait_for_report(db, SESSION).await.contains("按补充执行"));
        let done = dot_idle(&app).await;
        assert_eq!(
            done["messages"][4]["supplement"]["state"], "context",
            "{done}"
        );
        assert_eq!(
            done["messages"][4]["supplement"]["consumed_by"],
            w["run_id"]
        );
        assert!(!path.join("说明.txt").exists() && !path.join(".attachments").exists());
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "补充材料-458");
        assert_eq!(db.writer().unwrap().query_row(
            "SELECT count(*) FROM chat_messages WHERE session_id=?1 AND role='user' AND content='补充原文-374'",
            [target],|r|r.get::<_,i64>(0)).unwrap(),1);
        let requests = fixture.requests.lock().unwrap();
        let last = requests.iter().rfind(|b| b["stream"] != false).unwrap()["messages"].to_string();
        assert!(last.contains("排队的目标-383") && last.contains("补充原文-374"));
        assert!(last.contains("原始材料-976") && last.contains("补充材料-458"));
        assert!(
            last.contains("慢回复-446"),
            "an explicitly quoted in-flight message was lost"
        );
        assert!(last.contains("图片观察已完成-187"));
        assert_eq!(requests.last().unwrap()["model"], "temp-executor");
        assert_eq!(requests.last().unwrap()["reasoning_effort"], "custom-tier");
        assert_eq!(
            requests
                .iter()
                .find(|b| b["messages"][1]["content"].is_array())
                .unwrap()["model"],
            "fixture"
        );
        assert_eq!(requests[1]["model"], "fixture");
        assert_eq!(
            requests
                .iter()
                .filter(|b| b["messages"].to_string().contains("data:image/png;base64,"))
                .count(),
            1
        );
        assert!(!requests[1].to_string().contains("原始材料-976"));
        assert!(!last.contains("聊点别的-268"));
        drop(requests);

        // The next attempt gets the original project's exclusions, never the
        // original session's personal grants. Its routing is a fresh selection.
        let excluded = fixture.data.root.join("excluded");
        std::fs::create_dir_all(&excluded).unwrap();
        let private = fixture.data.root.join("private");
        std::fs::create_dir_all(&private).unwrap();
        {
            let c = db.writer().unwrap();
            c.execute(
                "INSERT INTO agent_project_directories VALUES(?1,?2,'read_write','now')",
                rusqlite::params![project.id, excluded.to_string_lossy()],
            )
            .unwrap();
            c.execute("INSERT INTO agent_session_directory_overrides(session_id,project_id,canonical_path,access)
                VALUES(?1,?2,?3,NULL)",rusqlite::params![target,project.id,excluded.to_string_lossy()]).unwrap();
            c.execute(
                "INSERT INTO agent_session_directories(session_id,canonical_path,access,updated_at)
                VALUES(?1,?2,'read_write','now')",
                rusqlite::params![target, private.to_string_lossy()],
            )
            .unwrap();
        }
        let mut next = dot_message("接着检查", json!({"kind":"work"}));
        next["options"] = json!({"based_on":{"work_id":w["work_id"],"run_id":w["run_id"]}});
        send_dot(&app, &next).await;
        let latest = dot_idle(&app).await;
        let work = latest["works"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["work_id"] != w["work_id"])
            .unwrap();
        assert_eq!(work["project_id"], project.id);
        let second = work["session_id"].as_str().unwrap();
        wait_for_exit(second).await;
        let c = db.reader().unwrap();
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM agent_session_directory_overrides
            WHERE session_id=?1 AND canonical_path=?2 AND access IS NULL",
                rusqlite::params![second, excluded.to_string_lossy()],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM agent_session_directories WHERE session_id=?1",
                [second],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
            0
        );
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.last().unwrap()["model"], "fixture");
        assert!(requests.last().unwrap()["messages"]
            .to_string()
            .contains("按补充执行"));
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_child_replies_share_one_live_question_with_the_work_panel() {
    use crate::agent::{child_task::control_child_task, dot::SESSION};

    async fn questions(app: &tauri::App, expected: &str) -> (Value, Value) {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let snap = dot_idle(app).await;
                if let Some(items) = snap["works"][0]["questions"].as_array() {
                    let child = items
                        .iter()
                        .find(|q| q["child"] == true && q["question"] == expected);
                    let root = items.iter().find(|q| q["child"] == false);
                    if let (Some(root), Some(child)) = (root, child) {
                        assert_eq!(root["can_reply"], false);
                        assert_eq!(child["can_reply"], true);
                        break (root.clone(), child.clone());
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap()
    }

    tauri::async_runtime::block_on(async {
        let fixture = Fixture::with_responder(|index, body| {
            let messages = body["messages"].as_array().unwrap();
            let text = body["messages"].to_string();
            let parent = messages.iter().any(|m| m["role"] == "assistant"
                && m["content"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .is_some_and(|instruction| instruction["tool"] == "child_task"));
            let action = if index == 0 {
                json!({"route":"direct","reason":"后台任务"})
            } else if index == 1 {
                json!({"tool":"child_task","params":{"action":"dispatch","task":"挑选颜色-421",
                    "profile":"task","inherit_parent_context":false,
                    "execution":{"workflow":{"entry_triage":false,"completion":"handoff"}}}})
            } else if let Some(question) = messages.get(1)
                .and_then(|m| m["content"].as_str())
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .filter(|v| v["question"].is_string() && v["user"].is_array()) {
                if question["question"] == "配色-813" {
                    json!({"answer":"选蓝色-613"})
                } else {
                    json!({"ask_user":true})
                }
            } else if parent || !text.contains("挑选颜色-421") {
                if text.contains("继续主任务-829") {
                    json!({"tool":"finish","params":{"summary":"完成-459"}})
                } else {
                    json!({"tool":"ask_human","params":{"message":"主任务等确认","form":{"kind":"confirm"}}})
                }
            } else if text.contains("答复B-385") {
                json!({"tool":"finish","params":{"summary":"子任务已收尾-223"}})
            } else {
                let question = if text.contains("答复A-216") { "问题B" }
                    else if text.contains("选蓝色-613") { "问题A" } else { "配色-813" };
                json!({"tool":"ask_human","params":{"message":question}})
            };
            response(&action.to_string(), Some("stop"))
        }).await;
        let db = &fixture.data.db;
        let app = desktop(db);
        send_dot(&app, &dot_message("做个离线页面", json!({"kind":"work"}))).await;
        let (root, a) = questions(&app, "问题A").await;
        let session = root["session_id"].as_str().unwrap();
        let child = a["session_id"].as_str().unwrap();
        let run = a["run_id"].as_str().unwrap();
        let panel = |action: &str, wait: &Value| {
            control_child_task(
                app.state(),
                session.into(),
                action.into(),
                json!({"child_run_id":run, "wait_id":wait, "message":"答复B-385"}),
            )
        };
        assert_eq!(
            panel("status", &Value::Null).await.unwrap()["human_request"]["wait_id"],
            a["wait_id"]
        );
        control::send_human_intervention(
            app.state(),
            child.into(),
            run.into(),
            a["wait_id"].as_str().unwrap().into(),
            "答复A-216".into(),
        )
        .await
        .unwrap();
        let (same_root, b) = questions(&app, "问题B").await;
        assert_eq!(root, same_root);
        assert_ne!(a["wait_id"], b["wait_id"]);
        assert!(panel("answer", &Value::Null).await.is_err());
        assert!(panel("answer", &a["wait_id"]).await.is_err());
        panel("answer", &b["wait_id"]).await.unwrap();
        wait_for_exit(child).await;
        control::send_human_intervention(
            app.state(),
            session.into(),
            root["run_id"].as_str().unwrap().into(),
            root["wait_id"].as_str().unwrap().into(),
            "继续主任务-829".into(),
        )
        .await
        .unwrap();
        wait_for_exit(session).await;
        assert!(wait_for_report(db, SESSION).await.contains("完成-459"));
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_protocol_recovery_and_work_receipts_stay_separate() {
    tauri::async_runtime::block_on(async {
        let tags = r#"<｜DSML｜ calls>
<｜DSML｜ invoke name="work">
<｜DSML｜ parameter name="params" string="false">{"action":"list"}</｜DSML｜ parameter>
</｜DSML｜ invoke>
</｜DSML｜ calls>"#;
        let fixture = Fixture::new(vec![
            response(tags, Some("stop")),
            response("{\"reply\":\"你好呀！\n\n今天想聊什么？\"}", Some("stop")),
            response(tags, Some("stop")),
            response(r#"{"tool":"work","params":{"action":"start","goal":"补正不可派发"}}"#,Some("stop")),
            response(tags, Some("stop")),
            response(tags, Some("stop")),
            response(r#"{"reply":"我直接派个后台任务去翻历史，有结果我把数据发你。"}"#, Some("stop")),
            response(r#"{"tool":"work","params":{"action":"start","goal":"错误项目","workspace":"project","project_id":"missing","answer":"不应发布的回答"}}"#,Some("stop")),
            response(r#"{"tool":"work","params":{"action":"start","activity":"search","goal":"核对三个间隔","title":"查间隔","answer":"光看一句话还不确定。"}} "#,Some("stop")),
            response(r#"{"route":"direct","reason":"测试"}"#,Some("stop")),
            response(r#"{"tool":"finish","params":{"summary":"平均为三天"}}"#,Some("stop")),
        ]).await;
        let db = &fixture.data.db;
        let app = desktop(db);
        for (prompt, expected, count) in [
            ("你好", "你好呀！\n\n今天想聊什么？", 2),
            ("再聊聊", "没有提交后台操作", 4),
            ("邪门了", "没有提交后台操作", 6),
            ("估计呢", "派个后台", 7),
            ("查项目", "未受理", 8),
        ] {
            send_dot(&app, &dot_message(prompt, json!({"kind":"chat"}))).await;
            let snap = dot_idle(&app).await;
            let last = snap["messages"].as_array().unwrap().last().unwrap();
            let text = last["content"].as_str().unwrap();
            assert!(
                text.contains(expected)
                    && !text.contains("DSML")
                    && !text.contains("不应发布的回答"),
                "{last}"
            );
            assert_eq!(last["links"], json!([]));
            assert_eq!(last["chat_only"], count == 2 || count == 7);
            assert_eq!(snap["works"], json!([]));
            assert_eq!(fixture.requests.lock().unwrap().len(), count);
        }
        let input = dot_message("先说说你的判断，然后再核实。", json!({"kind":"chat"}));
        send_dot(&app, &input).await;
        let snap = dot_idle(&app).await;
        assert_eq!(snap["works"].as_array().unwrap().len(), 1);
        let work = &snap["works"][0];
        assert_eq!(work["dot_activity"], "search");
        let rows = snap["messages"].as_array().unwrap();
        let ack = rows
            .iter()
            .find(|m| m["content"] == "光看一句话还不确定。")
            .unwrap();
        assert_eq!(ack["chat_only"], false);
        assert_eq!(
            ack["links"],
            json!([{"work_id":work["work_id"],"run_id":work["run_id"]}])
        );
        assert_eq!(send_dot(&app, &input).await["replayed"], true);
        wait_for_exit(work["session_id"].as_str().unwrap()).await;
        assert!(wait_for_report(db, crate::agent::dot::SESSION)
            .await
            .contains("平均为三天"));
        let done = dot_idle(&app).await;
        assert_eq!(done["works"].as_array().unwrap().len(), 1);
        assert_eq!(done["works"][0]["dot_activity"], "search");
        assert_eq!(done["works"][0]["status"], "succeeded");
        let session = work["session_id"].as_str().unwrap();
        assert!(!crate::commands::get_sessions(app.state())
            .await
            .unwrap()
            .iter()
            .any(|row| row.session.id == session));
        crate::agent::dot::dot_promote_work(
            app.state(),
            work["work_id"].as_str().unwrap().into(),
            work["run_id"].as_str().unwrap().into(),
        )
        .await
        .unwrap();
        assert!(crate::commands::get_sessions(app.state())
            .await
            .unwrap()
            .iter()
            .any(|row| row.session.id == session));
        let promoted = dot_idle(&app).await;
        assert!(promoted["works"][0]["dot_activity"].is_null());
        assert_eq!(promoted["works"][0]["run_id"], work["run_id"]);
        assert_eq!(promoted["messages"], done["messages"]);
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 11);
        for i in [1, 3, 5] {
            let msgs = &requests[i]["messages"];
            assert!(!msgs.to_string().contains("｜DSML｜"));
            assert!(msgs.as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("未执行"));
        }
        let history: Value =
            serde_json::from_str(requests[7]["messages"][1]["content"].as_str().unwrap()).unwrap();
        let claim = history["recent"].as_array().unwrap().last().unwrap();
        assert_eq!(claim["chat_only"], true);
        assert_eq!(claim["works"], json!([]));
        assert!(!history.to_string().contains("｜DSML｜"));
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_extra_start_parameter_gets_one_scoped_correction_before_admission() {
    tauri::async_runtime::block_on(async {
        let bad = response(
            r#"{"tool":"work","params":{"action":"start","activity":"work","goal":"错误草稿-491","params_note":"不可作为指令-781","answer":"不可发布-713"}}"#,
            Some("stop"),
        );
        let fixture = Fixture::new(vec![
            bad.clone(),
            bad.clone(),
            bad.clone(),
            response(r#"{"tool":"work","params":{"action":"cancel","work_id":"x","run_id":"y"}}"#, Some("stop")),
            bad.clone(),
            response(r#"{"tool":"work","params":{"action":"start","goal":"改成其他项目","workspace":"project","project_id":"other"}}"#, Some("stop")),
            bad,
            response(r#"{"tool":"work","params":{"action":"start","goal":"生成鹈鹕骑单车的 HTML-927"}}"#, Some("stop")),
            response(r#"{"route":"direct","reason":"测试"}"#, Some("stop")),
            response(r#"{"tool":"finish","params":{"summary":"交付完成-592"}}"#, Some("stop")),
        ]).await;
        let db = &fixture.data.db;
        let app = desktop(db);
        for count in [2, 4, 6] {
            send_dot(&app, &dot_message("写个 HTML", json!({"kind":"chat"}))).await;
            let page = dot_idle(&app).await;
            let row = page["messages"].as_array().unwrap().last().unwrap();
            let error = row["content"].as_str().unwrap();
            assert_eq!(fixture.requests.lock().unwrap().len(), count, "{error}");
            assert!(
                error.contains("没有提交后台操作") && !error.contains("unknown field"),
                "{error}"
            );
            assert!(!error.contains("不可发布"));
            assert_eq!(row["links"], json!([]));
            assert_eq!(page["works"], json!([]));
        }
        let input = dot_message("给我写一个鹈鹕骑单车的html", json!({"kind":"chat"}));
        send_dot(&app, &input).await;
        let snap = dot_idle(&app).await;
        assert_eq!(snap["works"].as_array().unwrap().len(), 1, "{snap}");
        let work = &snap["works"][0];
        assert_eq!(work["dot_activity"], "task");
        assert!(work["title"].as_str().unwrap().contains("HTML-927"));
        assert_eq!(snap["messages"][7]["links"][0]["work_id"], work["work_id"]);
        assert_eq!(snap["messages"][7]["content"], "");
        wait_for_exit(work["session_id"].as_str().unwrap()).await;
        assert!(wait_for_report(db, crate::agent::dot::SESSION)
            .await
            .contains("交付完成-592"));
        assert_eq!(send_dot(&app, &input).await["replayed"], true);
        let calls = fixture.requests.lock().unwrap();
        assert_eq!(calls.len(), 10);
        let correction = calls[7]["messages"].as_array().unwrap();
        assert!(correction[0]["content"].as_str().unwrap().contains("包括写 HTML"));
        assert!(correction.last().unwrap()["content"].as_str().unwrap().contains("写 HTML 等默认省略"));
        assert!(calls[9]["messages"].to_string().contains("finish.summary"));
        assert_eq!(correction[1], calls[6]["messages"][1]);
        assert!(correction.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("params_note"));
        for private in ["错误草稿-491", "不可作为指令-781", "不可发布-713"] {
            assert!(!json!(calls[7..]).to_string().contains(private));
        }
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_after_lookup_replans_a_start_only_for_the_same_destination() {
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::with_responder(move |index,body|{
            let messages=body["messages"].as_array().unwrap();
            let project = || {
                let lookup:Value=serde_json::from_str(messages[3]["content"].as_str().unwrap()).unwrap();
                lookup["result"]["projects"][0]["project_id"].as_str().unwrap().to_string()
            };
            let reply=match index {
                0 | 3 => json!({"tool":"work","params":{"action":"projects","query":"测试项目"}}),
                1 | 4 => return response(&format!(r#"<｜DSML｜ calls>
<｜DSML｜ invoke name="work">
<｜DSML｜ parameter name="params" string="false">{{"action":"start","goal":"绝不直接执行这份参数-120","workspace":"project","project_id":"{}"}}</｜DSML｜ parameter>
</｜DSML｜ invoke>
</｜DSML｜ calls>"#,project()),Some("stop")),
                2=>json!({"tool":"work","params":{"action":"start","goal":"错误切换到临时工作区"}}),
                5=>json!({"tool":"work","params":{"action":"start","goal":"使用重新生成的指令-128","workspace":"project","project_id":project(),"answer":"已经登记。"}}),
                6=>json!({"route":"direct","reason":"测试"}),
                _=>json!({"tool":"finish","params":{"summary":"后台答复-751"}})
            };
            response(&reply.to_string(), Some("stop"))
        }).await;
        let db = &fixture.data.db;
        let app = desktop(db);
        let project = projects::create_project_row(
            &db.writer().unwrap(),
            "测试项目",
            fixture.data.root.to_str().unwrap(),
        )
        .unwrap();
        send_dot(
            &app,
            &dot_message("在测试项目中处理", json!({"kind":"chat"})),
        )
        .await;
        let snap = dot_idle(&app).await;
        assert_eq!(snap["works"], json!([]));
        assert!(
            snap["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("目标项目不一致"),
            "{snap}"
        );
        send_dot(
            &app,
            &dot_message("按原项目重新处理", json!({"kind":"chat"})),
        )
        .await;
        let snap = dot_idle(&app).await;
        assert_eq!(snap["works"].as_array().unwrap().len(), 1, "{snap}");
        assert_eq!(snap["works"][0]["project_id"], project.id);
        assert_eq!(snap["messages"][3]["content"], "已经登记。");
        wait_for_exit(snap["works"][0]["session_id"].as_str().unwrap()).await;
        assert!(wait_for_report(db, crate::agent::dot::SESSION)
            .await
            .contains("后台答复-751"));
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 8);
        assert!(requests
            .iter()
            .all(|q| !q.to_string().contains("绝不直接执行这份参数-120")));
        assert!(requests[7]["messages"]
            .to_string()
            .contains("使用重新生成的指令-128"));
        for retry in [2, 5] {
            let a = requests[retry - 1]["messages"].as_array().unwrap();
            let b = requests[retry]["messages"].as_array().unwrap();
            assert_eq!(&b[..a.len()], a);
            assert_eq!(b.len(), a.len() + 1);
            assert!(!b.last().unwrap().to_string().contains("｜DSML｜"));
        }
    });
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_choice_continuation_and_comparison_use_exact_results_and_cannot_reopen_or_mutate() {
    use crate::agent::{artifact_manager, dot::SESSION, path_guard};
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::with_responder(|index,_| {
            let cmd=match index {
                0=>json!({"reply":"方案 1 仅看已保存记录-707，方案 2 重新测试。"}),
                1=>json!({"tool":"work","params":{"action":"start","goal":"核对方案的记录-245","title":"检查记录"}}),
                2|6=>json!({"route":"direct","reason":"后台任务"}),
                3=>json!({"tool":"ask_human","params":{"message":"选择哪个方案？"},
                    "finding":"已找到两份记录-552","finding_kind":"milestone"}),
                4=>json!({"answer":"采用方案一"}),
                5=>json!({"tool":"finish","params":{"summary":"第一份结果-681"}}),
                7=>json!({"tool":"finish","params":{"summary":"第二份结果-593"}}),
                8=>json!({"tool":"work","params":{"action":"start","goal":"错误的新任务"}}),
                9=>json!({"tool":"work","params":{"action":"start","goal":"只读对比不可派发","params_note":"不应触发补问"}}),
                _=>json!({"reply":"已分别比较两次的结果。"}),
            };
            response(&cmd.to_string(),Some("stop"))
        }).await;
        let db = &fixture.data.db;
        let app = desktop(db);
        send_dot(&app, &dot_message("先讨论方案-616", json!({"kind":"chat"}))).await;
        let options = dot_idle(&app).await;
        let option_id = &options["messages"][1]["id"];
        send_dot(&app, &dot_message("1", json!({"kind":"chat"}))).await;
        let snap = dot_idle(&app).await;
        let first = &snap["works"][0];
        let session = first["session_id"].as_str().unwrap();
        let run = first["run_id"].as_str().unwrap();
        wait_for_exit(session).await;
        assert!(wait_for_report(db, SESSION)
            .await
            .contains("第一份结果-681"));
        let original = dot_idle(&app).await;
        assert_eq!(original["works"][0]["status"], "succeeded", "{original}");
        assert!(
            original["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["links"][0]["finding_kind"] == "milestone"
                    && m["content"] == "已找到两份记录-552"),
            "{original}"
        );
        let artifact = artifact_manager::save_managed_artifact(
            db,
            session,
            Some(run),
            "检查记录.md",
            "旧交付材料-148",
            None,
            None,
            None,
        )
        .unwrap();
        let base = json!({"work_id":first["work_id"],"run_id":run});
        let mut next = dot_message("继续核对下一份", json!({"kind":"work"}));
        next["options"] = json!({"based_on":base,"quote":option_id});
        send_dot(&app, &next).await;
        let snap = dot_idle(&app).await;
        assert_eq!(snap["works"].as_array().unwrap().len(), 2, "{snap}");
        let second = snap["works"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["work_id"] != first["work_id"])
            .unwrap();
        let second_session = second["session_id"].as_str().unwrap();
        assert_ne!(second_session, session);
        wait_for_exit(second_session).await;
        let input_dir = path_guard::get_session_tmp_dir(second_session).join("attachments");
        let copy = std::fs::read_dir(&input_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "旧交付材料-148");
        assert_ne!(copy.to_string_lossy(), artifact.canonical_path);
        assert_eq!(
            std::fs::read_to_string(&artifact.canonical_path).unwrap(),
            "旧交付材料-148"
        );
        let links = json!([base,{"work_id":second["work_id"],"run_id":second["run_id"]}]);
        let mut compare = dot_message("比较一下", json!({"kind":"chat"}));
        compare["options"] = json!({"compare":links});
        for count in [9, 10] {
            send_dot(&app, &compare).await;
            let blocked = dot_idle(&app).await;
            assert_eq!(blocked["works"].as_array().unwrap().len(), 2);
            assert_eq!(fixture.requests.lock().unwrap().len(), count);
            assert!(blocked["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|m| m["id"].as_str().unwrap().starts_with("dot-reply-"))
                .unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("对比结果期间没有提交"));
            compare["id"] = json!(uuid::Uuid::new_v4().to_string());
        }
        send_dot(&app, &compare).await;
        let done = dot_idle(&app).await;
        assert!(done["works"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["status"] == "succeeded"));
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 11);
        let prompt = |i: usize| requests[i]["messages"].to_string();
        assert!(prompt(3).contains("仅看已保存记录-707"));
        let consult: Value =
            serde_json::from_str(requests[4]["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(consult["user"], json!(["1"]));
        assert_eq!(
            consult["handoff"]["references"][0]["message_id"],
            *option_id
        );
        assert!(prompt(7).contains("第一份结果-681") && prompt(7).contains("仅看已保存记录-707"));
        assert!(prompt(7).contains(copy.file_name().unwrap().to_str().unwrap()));
        let chat: Value =
            serde_json::from_str(requests[10]["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert!(chat["comparison"]["works"][0]["result"]
            .as_str()
            .unwrap()
            .contains("第一份结果-681"));
        assert!(chat["comparison"]["works"][1]["result"]
            .as_str()
            .unwrap()
            .contains("第二份结果-593"));
        assert!(!prompt(10).contains("旧交付材料-148"));
    })
}

#[test]
#[ignore = "uses the desktop runtime; run explicitly with a Linux display"]
fn desktop_dot_restart_before_first_checkpoint_preserves_the_inbox_files_and_shares_only_consumed_inputs(
) {
    use crate::agent::{
        dot::files::{dot_stage_attachment, Source},
        workspace_lock,
    };
    tauri::async_runtime::block_on(async {
        let fixture=Fixture::with_responder(|idx,body|{
            let command=match idx{
                0=>{
                    let chat:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                    let work=&chat["recent_work"]["works"][0];
                    json!({"tool":"work","params":{"action":"resume","work_id":work["work_id"],"run_id":work["run_id"]}})
                }
                1=>json!({"route":"direct","reason":"继续任务"}),
                2=>json!({"tool":"ask_human","params":{"message":"使用哪个来源？"}}),
                3=>json!({"answer":"只看补充的文件"}),
                _=>json!({"tool":"finish","params":{"summary":"完成续跑-831"}})
            };
            response(&command.to_string(),Some("stop"))
        }).await;
        let db = &fixture.data.db;
        let app = desktop(db);
        let path = fixture.data.root.join("busy-before-start");
        std::fs::create_dir_all(&path).unwrap();
        let project =
            projects::create_project_row(&db.writer().unwrap(), "项目", path.to_str().unwrap())
                .unwrap();
        let lock = workspace_lock::acquire_workspace_lock(&path, "outside", "block", "排队")
            .await
            .unwrap();
        send_dot(
            &app,
            &dot_message("核对文档", json!({"kind":"work","project_id":project.id})),
        )
        .await;
        let queued = dot_idle(&app).await;
        let first = &queued["works"][0];
        let session = first["session_id"].as_str().unwrap();
        assert_eq!(first["status"], "queued");
        let note = fixture.data.root.join("补充.txt");
        std::fs::write(&note, "材料-573").unwrap();
        let upload = dot_stage_attachment(Source::Local {
            path: note.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
        let mut add = dot_message(
            "只核对第二段-222",
            json!({"kind":"supplement","work_id":first["work_id"],"run_id":first["run_id"]}),
        );
        add["options"] = json!({"attachments":[upload]});
        send_dot(&app, &add).await;
        let before = dot_idle(&app).await;
        assert_eq!(
            before["messages"][3]["supplement"]["state"], "queued",
            "{before}"
        );
        let ack = control::cancel_run(session, first["run_id"].as_str())
            .await
            .unwrap();
        assert!(ack.delivered);
        wait_for_exit(session).await;
        drop(lock);
        let stopped = dot_idle(&app).await;
        assert_eq!(
            stopped["messages"][3]["supplement"]["state"], "ended",
            "{stopped}"
        );
        assert!(checkpoint::load_checkpoint(db, session).unwrap().is_none());
        send_dot(
            &app,
            &dot_message("恢复之前的工作-668", json!({"kind":"chat"})),
        )
        .await;
        let again = dot_idle(&app).await;
        assert_ne!(again["works"][0]["run_id"], first["run_id"], "{again}");
        wait_for_exit(session).await;
        let done = dot_idle(&app).await;
        assert_eq!(done["works"][0]["status"], "succeeded", "{done}");
        let requests = fixture.requests.lock().unwrap();
        let actual = requests.last().unwrap()["messages"].to_string();
        assert!(actual.contains("只核对第二段-222"));
        assert!(
            actual.contains("材料-573"),
            "resumed executor missed a queued attachment"
        );
        assert_eq!(
            done["messages"][3]["supplement"]["state"], "context",
            "{done}"
        );
        assert_eq!(
            done["messages"][3]["supplement"]["consumed_by"],
            again["works"][0]["run_id"]
        );
        let delegate: Value =
            serde_json::from_str(requests[3]["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            delegate["confirmed_supplements"][0]["text"],
            "只核对第二段-222"
        );
        assert_eq!(
            delegate["confirmed_supplements"][0]["attachments"],
            json!(["补充.txt"])
        );
        assert!(delegate["goal"]
            .as_str()
            .unwrap()
            .contains("只核对第二段-222"));
        assert!(!delegate.to_string().contains("恢复之前的工作-668"));
        assert!(!delegate.to_string().contains("材料-573"));
    })
}
