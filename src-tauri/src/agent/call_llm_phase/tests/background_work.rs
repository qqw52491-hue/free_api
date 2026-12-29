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
        let fixture = Fixture::new(
            outputs
                .iter()
                .map(|v| response(&v.to_string(), Some("stop")))
                .collect(),
        )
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
        invoke(&app, &session, "刚才的任务怎样了").await;
        let requests = fixture.requests.lock().unwrap();
        let body = |index: usize| requests[index]["messages"].to_string();
        assert_eq!(requests.len(), outputs.len());
        assert!(body(2).contains(&id) && body(2).contains("queued"));
        assert!(body(5).contains(&session) && body(5).contains("请确认后汇总"));
        assert!(body(6).contains("按月份汇总") && !body(6).contains("旧回答"));
        assert!(body(8).contains("独立 Work 有状态更新") && body(8).contains("succeeded"));
        assert!(!body(8).contains("work-only-134"));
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
