use super::*;
use crate::agent::{
    child_reviewer::retirement_tests::MockReviewer,
    child_task::{TaskBinding, TaskGuard},
    context::SandwichContext,
    dot::{store, Input},
    run_trace, work,
};
use uuid::Uuid;

fn checkpoint() -> AgentCheckpoint {
    AgentCheckpoint::new(
        "session".into(),
        &SandwichContext::new("sys".into(), "goal".into()),
    )
}

fn plain() -> Question {
    Question::ordinary(
        &checkpoint(),
        &json!({"message":"哪种颜色？"}),
        "",
        "哪种颜色？",
    )
    .unwrap()
}

fn input(text: &str) -> Input {
    serde_json::from_value(json!({
        "id":Uuid::new_v4().to_string(), "text":text, "action":{"kind":"chat"}, "model":"mock",
        "effort":"轻快", "plan_mode":"auto", "retries":2,
        "routing":{"pro":"mock","flash":"mock","vision":"mock"}
    }))
    .unwrap()
}

fn setup(db: &DbState) -> (String, String) {
    let start = input("这次做离线版");
    let addition = input("主色调蓝色");
    let other = input("完全无关的用户消息");
    for msg in [&start, &addition, &other] {
        store::accept(db, msg).unwrap();
    }
    store::begin(db, "dot-launch", &start).unwrap();
    store::extend(db, "dot-launch", &[addition]).unwrap();
    store::begin(db, "other", &other).unwrap();
    let session = crate::commands::projects::create_plain_session_row(
        &db.writer().unwrap(),
        "Work · 样例",
        "mock",
    )
    .unwrap()
    .id;
    let run = Uuid::new_v4().to_string();
    run_trace::upsert_snapshot(db, &run, &session, "背景工作", "running", &[], None).unwrap();
    let conn = db.writer().unwrap();
    conn.execute("INSERT INTO agent_works(id,session_id,owner_session_id,family_id,run_id,settings_json,created_at)
        VALUES('w',?1,?2,'family',?3,?4,'now')",params![session,SESSION,run,json!(start.settings()).to_string()]).unwrap();
    conn.execute(
        "UPDATE models SET provider_capabilities=?1 WHERE id='mock'",
        [json!({"tiers":{"轻快":{"tag":"fast"}}}).to_string()],
    )
    .unwrap();
    (session, run)
}

fn child(db: &DbState, session: &str, run: &str, kind: &str) -> TaskGuard {
    let id = Uuid::new_v4().to_string();
    db.writer()
        .unwrap()
        .execute(
            "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
         VALUES(?1,'子任务','mock','now','now')",
            [format!("task-{id}")],
        )
        .unwrap();
    db.writer().unwrap().execute("INSERT INTO agent_child_runs (id,parent_run_id,parent_session_id,kind,status,workspace_root,model_id,started_at) VALUES(?1,?2,?3,?4,'running','/tmp','mock','now')",params![id,run,session,kind]).unwrap();
    TaskGuard::enter(TaskBinding {
        parent_run: run.into(),
        parent_session: session.into(),
        child_session: format!("task-{id}"),
        child_run: id,
    })
}

#[test]
fn only_ordinary_questions_and_well_formed_choices_are_delegated() {
    let mut cp = checkpoint();
    for kind in [
        "gate_intervention",
        "confirm",
        "file_picker",
        "missing_credential",
        "missing_parameter",
        "custom_html",
        "plan_approval",
        "stage_review_arbitration",
        "final_review_takeover",
        "manual_final_review_finding",
        "unknown",
    ] {
        assert!(Question::ordinary(
            &cp,
            &json!({"message":"help","form":{"kind":kind}}),
            kind,
            "help"
        )
        .is_none());
    }
    assert!(Question::ordinary(
        &cp,
        &json!({"message":"help","kind":"plan_approval","form":{"kind":"text"}}),
        "text",
        "help"
    )
    .is_none());
    for params in [
        json!({"form":{"kind":"text"}}),
        json!({"form":{"kind":"text","title":"回答","html":"<form></form>"}}),
        json!({"message":"help","form":{"kind":"text","custom_html":true}}),
    ] {
        assert!(Question::ordinary(&cp, &params, "text", "默认问题").is_none());
    }
    let choices = json!({"form":{"kind":"single_select","title":"选一个","options":[{"id":"a","label":"本地","value":"不应发送"},{"id":"b","label":"云端"}]}});
    let q = Question::ordinary(&cp, &choices, "single_select", "选一个").unwrap();
    assert!(q.display().contains("本地") && !q.display().contains("不应发送"));
    for x in [
        json!({"choices":[]}),
        json!({"choices":["a","b"]}),
        json!({"choices":["c"]}),
        json!({"choices":["a"],"approve":true}),
        json!({"answer":"a"}),
        json!({"ask_user":true}),
        json!({"choices":["a"],"ask_user":true}),
    ] {
        assert!(q.decode(&x.to_string(), Some("stop")).is_none());
    }
    assert_eq!(
        q.decode(r#"{"choices":["a"]}"#, Some("stop")).as_deref(),
        Some("a（本地）")
    );
    let mut multi = choices.clone();
    multi["form"]["kind"] = json!("multi_select");
    let q = Question::ordinary(&cp, &multi, "multi_select", "多选").unwrap();
    assert_eq!(
        q.decode(r#"{"choices":["b","a"]}"#, None).as_deref(),
        Some("b（云端）、a（本地）")
    );
    assert!(q.decode(r#"{"choices":["a","a"]}"#, None).is_none());
    for (text, reason) in [
        (r#"{"answer":"ok"}"#, "length"),
        (r#"{"answer":"ok","tool":"work"}"#, "stop"),
        (r#"{"answer":" "}"#, "stop"),
        ("好的", "stop"),
        ("[]", "stop"),
    ] {
        assert!(plain().decode(text, Some(reason)).is_none());
    }
    cp.block_git_destructive("git reset --hard");
    assert!(Question::ordinary(&cp, &json!({"message":"继续？"}), "", "继续？").is_none());
}

#[tokio::test]
async fn dot_questions_use_the_dispatch_turn_and_remain_nonhuman_receipts() {
    let mock = MockReviewer::new(vec![json!({"answer":"用蓝色"}), json!({"ask_user":true})]).await;
    let db = &mock.db;
    let (session, run) = setup(db);
    let q = plain();
    let outcome = q.consult(db, &session, &run, "做个页面").await.unwrap();
    assert!(outcome.stdout.contains("用蓝色"));
    assert_eq!(outcome.route, "dot:decision");
    assert!(crate::agent::human_reply::exchange::recorded_id(&outcome).is_none());
    assert!(q.consult(db, &session, &run, "做个页面").await.is_none());
    assert_eq!(
        db.reader()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM chat_messages WHERE session_id=?1",
                [&session],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    let calls = mock.requests.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["tag"], "fast");
    let body: Value =
        serde_json::from_str(calls[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(body["user"], json!(["这次做离线版", "主色调蓝色"]));
    assert_eq!(body["question"], "哪种颜色？");
    assert_eq!(body["goal"], "做个页面");
}

#[tokio::test]
async fn dot_decisions_are_bound_to_the_current_work_and_ordinary_children() {
    let mock = MockReviewer::new(vec![json!({"answer":"用蓝色"})]).await;
    let db = &mock.db;
    let (session, run) = setup(db);
    let sub = child(db, &session, &run, "task");
    let nested = child(db, &sub.0.child_session, &sub.0.child_run, "task");
    let reviewer = child(db, &session, &run, "review");
    let q = plain();
    assert!(q
        .consult(db, &nested.0.child_session, &nested.0.child_run, "选色")
        .await
        .is_some());
    assert!(q
        .consult(db, &reviewer.0.child_session, &reviewer.0.child_run, "x")
        .await
        .is_none());
    assert!(q
        .consult(db, &sub.0.child_session, "incorrect", "x")
        .await
        .is_none());
    assert!(q.consult(db, &session, "other", "x").await.is_none());
    db.writer()
        .unwrap()
        .execute("UPDATE agent_works SET owner_session_id=NULL", [])
        .unwrap();
    assert!(q.consult(db, &session, &run, "x").await.is_none());
    db.writer()
        .unwrap()
        .execute(
            "UPDATE agent_works SET owner_session_id=?1,settings_json='{}'",
            [SESSION],
        )
        .unwrap();
    assert!(q.consult(db, &session, &run, "x").await.is_none());
    let enabled = input("开启");
    let mut disabled = input("关闭");
    disabled.delegate = false;
    assert!(!disabled.joins(&enabled));
    assert!(disabled.settings().dot.is_none());
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn dot_questions_track_multiple_wait_ids_and_ignore_answered_or_old_attempts() {
    let mock = MockReviewer::new(vec![]).await;
    let db = &mock.db;
    let (session, run) = setup(db);
    let sub = child(db, &session, &run, "task");
    let (child_session, child_run) = (&sub.0.child_session, &sub.0.child_run);
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let (cancel, _) = tokio::sync::watch::channel(0);
    control::register_run_channels(child_session, child_run, tx, cancel).await;
    let snapshot = || {
        work::dot_works(&db.reader().unwrap(), &[])
            .unwrap()
            .remove(0)
    };
    let wait =
        control::HumanWait::for_question(db, child_session, child_run, "sub", Some(&plain()));
    let top = control::HumanWait::for_question(db, &session, &run, "接管本任务终审", None);
    let work = snapshot();
    assert_eq!(work["status"], "waiting_human");
    let list = work["questions"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert!(list
        .iter()
        .any(|q| q["wait_id"] == top.id && q["can_reply"] == false && q["child"] == false));
    assert!(list
        .iter()
        .any(|q| q["wait_id"] == wait.id && q["can_reply"] == true && q["child"] == true));
    drop(top);
    let recent = work::dot_query(
        db,
        &work::Request::List {
            offset: 0,
            limit: Some(8),
        },
    )
    .unwrap();
    let summary = &recent["works"][0];
    assert_eq!(summary["status"], "waiting_human");
    assert_eq!(
        summary["pending_questions"],
        json!({"total":1,"child":1,"answerable_in_dot":1})
    );
    assert!(!summary.to_string().contains(&wait.id));
    assert!(!summary.to_string().contains("哪种颜色"));
    control::send_human_reply(db, child_session, "用户输入".into(), (child_run, &wait.id))
        .await
        .unwrap()
        .expect("the answer must also land in the child conversation");
    assert!(
        matches!(rx.recv().await,Some(control::HumanControl::Answer(text,Some(_))) if text=="用户输入")
    );
    assert_eq!(snapshot()["status"], "running");
    let next = control::HumanWait::for_question(db, child_session, child_run, "下一题", None);
    assert!(
        control::send_human_reply(db, child_session, "旧回答".into(), (child_run, &wait.id))
            .await
            .is_err()
    );
    drop(wait);
    assert_eq!(snapshot()["questions"][0]["wait_id"], next.id);
    db.writer()
        .unwrap()
        .execute("UPDATE agent_works SET run_id='new'", [])
        .unwrap();
    let mut work = json!({"session_id":session,"run_id":"new","status":"running"});
    control::project_dot_questions(
        std::slice::from_mut(&mut work),
        control::DotQuestions::Cards,
    );
    assert!(work.get("questions").is_none());
    drop(next);
    control::release_run_channels(child_session, child_run, false).await;
}
