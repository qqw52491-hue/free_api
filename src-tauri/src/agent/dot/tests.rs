use super::*;
use crate::agent::review_team::tests::TestDb;
mod context;
mod work_models;

fn chat(text: &str) -> Input {
    serde_json::from_value(json!({
        "id":Uuid::new_v4().to_string(),"text":text,"action":{"kind":"chat"},
        "model":"fast","plan_mode":"plan_approval","retries":6,
        "routing":{"pro":"p","flash":"f","vision":"v","stages":{"final_review":true}}
    }))
    .unwrap()
}

#[test]
fn admission_is_idempotent_and_terminal_receipt_is_atomic() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let mut first = chat("检查移动端");
    first.action = Action::Work {
        project_id: Some("one".into()),
    };
    assert!(store::accept(db, &first).unwrap());
    assert!(!store::accept(db, &first).unwrap());
    first.action = Action::Work {
        project_id: Some("two".into()),
    };
    assert!(store::accept(db, &first).is_err());
    first.action = Action::Work {
        project_id: Some("one".into()),
    };
    first.text.push('！');
    assert!(store::accept(db, &first).is_err());
    first.text.pop();
    store::begin(db, "run-a", &first).unwrap();
    assert!(store::begin(db, "run-b", &first).is_err());
    let links = vec![json!({"work_id":"ref","run_id":"attempt"})];
    db.writer()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_card BEFORE INSERT ON agent_dot_metadata
        WHEN new.message_id LIKE 'dot-reply-%' BEGIN SELECT RAISE(ABORT,'fail'); END;",
        )
        .unwrap();
    assert!(store::finish(db, "run-a", "后台", &links, None, false).is_err());
    assert_eq!(
        store::snapshot(db, None, true, vec![], None).unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    db.writer()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_card")
        .unwrap();
    store::finish(db, "run-a", "后台", &links, None, false).unwrap();
    assert!(store::finish(db, "run-a", "重复", &[], None, true).is_err());
    assert!(!store::accept(db, &first).unwrap());
    let snap = store::snapshot(db, None, false, vec![], None).unwrap();
    assert_eq!(snap["messages"][0]["interrupted"], false);
    assert_eq!(snap["messages"][1]["links"], json!(links));
    assert_eq!(snap["works"], json!([]));
    let conn = db.writer().unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT message_count FROM chat_sessions WHERE id=?1",
            [SESSION],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM agent_run_traces", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn identical_text_has_distinct_ids_and_only_a_compatible_prefix_joins() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let first = chat("再看看");
    let settings = first.settings();
    assert!(!settings.auto_pilot && !settings.mobile);
    assert_eq!(settings.routing.stages.final_review, Some(true));
    assert_eq!(settings.routing.flash, "f");
    let inbox = Inbox::default();
    let mut other = chat("独立后台");
    other.action = Action::Work { project_id: None };
    assert_eq!(first.effort, "auto");
    let mut changed = chat("换档位");
    changed.effort = "自定义".into();
    assert!(!changed.joins(&first));
    assert_eq!(changed.settings().routing.reasoning_effort, "auto");
    changed = chat("换配置");
    changed.routing.stages.final_review = Some(false);
    assert!(!changed.joins(&first));
    changed = chat("换模型");
    changed.model = "slow".into();
    assert!(!changed.joins(&first));
    store::accept(db, &first).unwrap();
    store::begin(db, "thread", &first).unwrap();
    for input in [chat("再看看"), chat("再看看"), other, chat("留到下一轮")] {
        store::accept(db, &input).unwrap();
        inbox.state().pending.push_back(input);
    }
    let extra = inbox.take_followups(&first);
    assert_eq!(extra.len(), 2);
    assert_eq!(inbox.state().pending.len(), 2);
    store::extend(db, "thread", &extra).unwrap();
    let snap = store::snapshot(db, None, true, vec![], None).unwrap();
    let rows = snap["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_ne!(rows[0]["id"], rows[1]["id"]);
    store::finish(db, "thread", "收到", &[], Some("fast"), false).unwrap();
    let idle = store::snapshot(db, None, false, vec![], None).unwrap();
    assert_eq!(idle["messages"][2]["interrupted"], false);
    assert_eq!(idle["messages"][3]["interrupted"], true);
    assert_eq!(idle["messages"][4]["interrupted"], true);
}

#[tokio::test]
async fn thread_is_hidden_from_tabs_pages_by_insertion_and_keeps_exact_namesakes() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let app = tauri::test::mock_app();
    app.manage(db.clone());
    let other =
        crate::commands::projects::create_plain_session_row(&db.writer().unwrap(), "Dot", "m")
            .unwrap();
    for i in 0..63 {
        store::accept(db, &chat(&format!("msg-{i}"))).unwrap();
    }
    db.writer()
        .unwrap()
        .execute(
            "UPDATE chat_messages SET created_at='same' WHERE session_id=?1",
            [SESSION],
        )
        .unwrap();
    let page = store::snapshot(db, None, false, vec![], None).unwrap();
    assert_eq!(page["messages"][0]["content"], "msg-3");
    assert_eq!(page["messages"][59]["content"], "msg-62");
    assert_eq!(page["messages"][0]["id"], page["next_before_id"]);
    let older = store::snapshot(db, page["next_before_id"].as_str(), false, vec![], None).unwrap();
    assert!(older["next_before_id"].is_null());
    assert_eq!(older["messages"].as_array().unwrap().len(), 3);
    assert_eq!(older["messages"][0]["content"], "msg-0");
    assert!(store::snapshot(db, Some("missing"), false, vec![], None).is_err());
    let sessions = crate::commands::chat::get_sessions(app.state())
        .await
        .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session.id, other.id);
    assert!(work::dot_user_message(
        db,
        "someone-else",
        "stale",
        &Uuid::new_v4().to_string(),
        "改目标",
        &[]
    )
    .is_err());
}

#[test]
fn legacy_work_excerpt_only_expands_the_linked_attempt_without_rewriting_history() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    store::accept(db, &chat("旧消息")).unwrap();
    let title = "Work · 表格  ·  已完成\n\n";
    let prefix = "中".repeat(520);
    let original = format!("{title}{prefix}…（节选）");
    let document = format!(
        "{prefix}{}\n\n| 项目 |\n|---|\n| 表尾 |",
        "字".repeat(180_000)
    );
    {
        let conn = db.writer().unwrap();
        conn.execute_batch(
            "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
                VALUES('work-session','Work · 表格','mock','now','now');
             INSERT INTO agent_works(id,session_id,owner_session_id,family_id,run_id,settings_json,created_at)
                VALUES('task','work-session','dot-home','family','new','{}','now');
             INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,started_at,updated_at,history_task_id)
                VALUES('old','work-session','goal','succeeded','[]','now','now','task'),
                      ('new','work-session','goal','succeeded','[]','now','now','task');"
        ).unwrap();
        conn.execute(
            "INSERT INTO chat_messages(id,session_id,role,content,created_at,run_id) VALUES
                ('previous','work-session','assistant',?1,'now','old'),
                ('later','work-session','assistant',?2,'now','new'),
                ('work-report-fallback','dot-home','assistant',?3,'now',NULL)",
            rusqlite::params![document, format!("{prefix}错误的后续交付"), original],
        )
        .unwrap();
        link(
            &conn,
            "work-report-fallback",
            &[json!({"work_id":"task","run_id":"old"})],
        )
        .unwrap();
    }
    let page = store::snapshot(db, None, false, vec![], None).unwrap();
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["content"], format!("{title}{document}"));
    let older = store::snapshot(db, page["next_before_id"].as_str(), false, vec![], None).unwrap();
    assert_eq!(older["messages"][0]["content"], "旧消息");
    {
        let conn = db.writer().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT content FROM chat_messages WHERE id='work-report-fallback'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            original
        );
        conn.execute(
            "UPDATE agent_run_traces SET history_task_id='different' WHERE id='old'",
            [],
        )
        .unwrap();
    }
    let restored = store::snapshot(db, None, false, vec![], None).unwrap();
    assert_eq!(restored["messages"][1]["content"], original);
}

#[test]
fn only_legacy_dot_text_is_repaired_and_old_claims_never_create_links() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let broken = "{\"reply\":\"第一行\n\n我这就派个后台任务。\"}";
    let dsml = r#"<｜DSML｜ calls><｜DSML｜ invoke name="work">{"action":"start","goal":"不派发"}</｜DSML｜ invoke></｜DSML｜ calls>"#;
    for (run, reply, model) in [
        ("old", broken, Some("m")),
        ("new", broken, Some("m")),
        ("tags", dsml, Some("m")),
        ("ack", dsml, None),
    ] {
        let input = chat("原话");
        store::accept(db, &input).unwrap();
        store::begin(db, run, &input).unwrap();
        store::finish(db, run, reply, &[], model, false).unwrap();
    }
    db.writer().unwrap().execute(
        "UPDATE chat_messages SET id='dot-text-'||run_id WHERE role='assistant' AND run_id IN ('old','tags')", [],
    ).unwrap();
    let data = store::snapshot(db, None, false, vec![], None).unwrap();
    let rows = &data["messages"];
    assert_eq!(rows[1]["content"], "第一行\n\n我这就派个后台任务。");
    assert_eq!(rows[1]["chat_only"], true);
    assert_eq!(rows[1]["links"], json!([]));
    assert_eq!(rows[3]["content"], broken);
    assert!(rows[5]["content"].as_str().unwrap().contains("没有执行"));
    assert!(!rows[5]["content"].as_str().unwrap().contains("DSML"));
    assert_eq!(rows[7]["content"], dsml);
    assert_eq!(rows[7]["chat_only"], false);
    assert_eq!(data["works"], json!([]));
    let original: String = db
        .reader()
        .unwrap()
        .query_row(
            "SELECT content FROM chat_messages WHERE id='dot-text-old'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(original, broken);
    assert_eq!(
        store::stored_text(
            "dot-text-example",
            "assistant",
            true,
            r#"{"reply":"原样展示"}"#.into()
        )
        .unwrap(),
        r#"{"reply":"原样展示"}"#
    );
    assert_eq!(
        store::stored_text("dot-user-original", "user", false, broken.into()).unwrap(),
        broken
    );
}
