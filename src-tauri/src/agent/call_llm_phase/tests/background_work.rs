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
            control::send_human_reply(db, &target, "旧回答".into(), Some((&run, "stale")))
                .await
                .is_err()
        );
        control::send_human_reply(db, &target, "按月份汇总".into(), Some((&run, &wait)))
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
                            Some((&current, &wait))
                        )
                        .await
                        .is_err());
                        assert_eq!(control::current_human_wait(other, run), Some(other_wait));
                        *target.lock().unwrap() = notice;
                        control::send_human_reply(
                            db,
                            &session,
                            ANSWER.into(),
                            Some((&current, &wait)),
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
                            Some((&run, &wait)),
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
