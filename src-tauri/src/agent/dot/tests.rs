use super::*;
use crate::agent::review_team::tests::TestDb;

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
        store::snapshot(db, None, true, vec![]).unwrap()["messages"]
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
    let snap = store::snapshot(db, None, false, vec![]).unwrap();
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
    let mut changed = chat("换配置");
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
    let snap = store::snapshot(db, None, true, vec![]).unwrap();
    let rows = snap["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_ne!(rows[0]["id"], rows[1]["id"]);
    store::finish(db, "thread", "收到", &[], Some("fast"), false).unwrap();
    let idle = store::snapshot(db, None, false, vec![]).unwrap();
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
    let page = store::snapshot(db, None, false, vec![]).unwrap();
    assert_eq!(page["messages"][0]["content"], "msg-3");
    assert_eq!(page["messages"][59]["content"], "msg-62");
    assert_eq!(page["messages"][0]["id"], page["next_before_id"]);
    let older = store::snapshot(db, page["next_before_id"].as_str(), false, vec![]).unwrap();
    assert!(older["next_before_id"].is_null());
    assert_eq!(older["messages"].as_array().unwrap().len(), 3);
    assert_eq!(older["messages"][0]["content"], "msg-0");
    assert!(store::snapshot(db, Some("missing"), false, vec![]).is_err());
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
        "改目标"
    )
    .is_err());
}
