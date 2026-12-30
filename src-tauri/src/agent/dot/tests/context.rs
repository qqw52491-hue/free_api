use super::*;
use crate::agent::{
    checkpoint::{self, AgentCheckpoint},
    context::SandwichContext,
    conversation,
};
use rusqlite::params;

fn add_work(db: &DbState, id: &str, owner: &str, state: &str) {
    let c = db.writer().unwrap();
    c.execute(
        "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
        VALUES(?1,'Work · 同名','mock','2000-01-01','2000-01-01')",
        [format!("s-{id}")],
    )
    .unwrap();
    c.execute("INSERT INTO agent_works(id,session_id,owner_session_id,family_id,run_id,settings_json,created_at)
        VALUES(?1,'s-'||?1,?2,?1,'r-'||?1,'{}',?1)",params![id,owner]).unwrap();
    c.execute("INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,started_at,updated_at,history_task_id)
        VALUES('r-'||?1,'s-'||?1,'目标'||?1,?2,'[]','now','now',?1)",params![id,state]).unwrap();
}

fn begin(db: &DbState, text: &str, run: &str) -> Input {
    let user = chat(text);
    store::accept(db, &user).unwrap();
    store::begin(db, run, &user).unwrap();
    user
}

#[tokio::test]
async fn only_registered_dot_subtasks_leave_ordinary_lists_and_promotion_keeps_the_run() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    store::accept(db, &chat("查天气")).unwrap();
    add_work(db, "old", SESSION, "succeeded");
    add_work(db, "search", SESSION, "succeeded");
    add_work(db, "file", SESSION, "failed");
    add_work(db, "foreign", "s-old", "succeeded");
    db.writer()
        .unwrap()
        .execute_batch(
            "UPDATE agent_works SET dot_activity='search' WHERE id IN ('search','foreign');
         UPDATE agent_works SET dot_activity='task' WHERE id='file';",
        )
        .unwrap();
    let app = tauri::test::mock_app();
    app.manage(db.clone());
    let visible = crate::commands::get_sessions(app.state()).await.unwrap();
    assert_eq!(visible.len(), 2);
    assert!(visible
        .iter()
        .all(|s| matches!(s.session.id.as_str(), "s-old" | "s-foreign")));
    let mobile = channel::http::list_channel_sessions(&db.reader().unwrap(), None, false).unwrap();
    assert_eq!(mobile.len(), 2);
    assert!(mobile
        .iter()
        .all(|s| s["id"] == "s-old" || s["id"] == "s-foreign"));
    let reference = json!({"session_id":"s-search"});
    assert!(crate::agent::task_store::sessions::browse(db, "s-old", &reference).is_err());
    let alerts = work::notices(db).unwrap();
    assert!(!alerts
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["work_id"] == "search"));
    assert!(alerts
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["work_id"] == "file" && n["status"] == "failed"));
    for (id, run) in [
        ("foreign", "r-foreign"),
        ("old", "r-old"),
        ("search", "stale"),
    ] {
        assert!(store::promote(db, id, run).is_err());
    }
    assert_eq!(
        store::promote(db, "search", "r-search").unwrap(),
        "s-search"
    );
    assert!(store::promote(db, "search", "r-search").is_err());
    assert!(
        !work::notices(db)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["work_id"] == "search"),
        "promotion must not replay a completed notification"
    );
    let listed = crate::commands::get_sessions(app.state()).await.unwrap();
    assert_eq!(listed.len(), 3);
    assert!(listed.iter().any(|s| s.session.id == "s-search"));
    assert!(crate::agent::task_store::sessions::browse(db, "s-old", &reference).is_ok());
    let snapshot = store::snapshot(
        db,
        None,
        false,
        vec![],
        Some(Tray {
            subtasks: false,
            limit: 30,
            expanded: None,
        }),
    )
    .unwrap();
    assert_eq!(snapshot["tray"]["ids"], json!(["search", "old"]));
    let item = snapshot["works"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["work_id"] == "search")
        .unwrap();
    assert!(item["dot_activity"].is_null());
    assert_eq!(item["run_id"], "r-search");
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn promoting_a_distant_subtask_surfaces_it_without_rewriting_its_history() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    store::accept(db, &chat("查天气")).unwrap();
    add_work(db, "archived", SESSION, "running");
    add_work(db, "recent", SESSION, "succeeded");
    db.writer()
        .unwrap()
        .execute_batch(
            "UPDATE agent_works SET dot_activity='search' WHERE id='archived';
             UPDATE chat_sessions SET updated_at='2010-01-01' WHERE id='s-recent';
             WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<1001)
             INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
             SELECT 'between-'||n,'其他','mock','2005-01-01','2005-01-01' FROM seq;",
        )
        .unwrap();
    store::promote(db, "archived", "r-archived").unwrap();
    let app = tauri::test::mock_app();
    app.manage(db.clone());
    let list = crate::commands::get_sessions(app.state()).await.unwrap();
    assert_eq!(list[0].session.id, "s-archived");
    assert_eq!(list[0].session.created_at, "2000-01-01");
    let page = store::snapshot(
        db,
        None,
        false,
        vec![],
        Some(Tray {
            subtasks: false,
            limit: 1,
            expanded: None,
        }),
    )
    .unwrap();
    assert_eq!(page["tray"]["ids"], json!(["archived"]));
    assert_eq!(page["tray"]["more"], true);
    assert!(page["works"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["run_id"] == "r-archived" && w["status"] == "running"));
}

#[test]
fn dot_activity_upgrade_keeps_old_work_visible_and_pages_subtasks_after_reopening() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    store::accept(db, &chat("第一条")).unwrap();
    add_work(db, "old", SESSION, "succeeded");
    db.writer()
        .unwrap()
        .execute_batch(
            "DROP VIEW agent_dot_subtasks; ALTER TABLE agent_works DROP COLUMN dot_activity;",
        )
        .unwrap();
    let reopen = || {
        DbState(std::sync::Arc::new(Mutex::new(
            crate::db::init_db(&fixture.root.join("test.db")).unwrap(),
        )))
    };
    let upgraded = reopen();
    for i in 0..36 {
        add_work(&upgraded, &format!("q{i:02}"), SESSION, "succeeded");
    }
    upgraded
        .writer()
        .unwrap()
        .execute(
            "UPDATE agent_works SET dot_activity='search' WHERE id LIKE 'q%'",
            [],
        )
        .unwrap();
    drop(upgraded);
    let db = reopen();
    let load = |subtasks, limit| {
        store::snapshot(
            &db,
            None,
            false,
            vec![],
            Some(Tray {
                subtasks,
                limit,
                expanded: None,
            }),
        )
        .unwrap()
    };
    let first = load(true, 30);
    assert_eq!(first["tray"]["more"], true);
    assert_eq!(first["tray"]["ids"].as_array().unwrap().len(), 30);
    let all = load(true, 60);
    assert_eq!(all["tray"]["more"], false);
    assert_eq!(all["tray"]["ids"][35], "q00");
    assert!(all["works"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["work_id"] == "q00" && w["dot_activity"] == "search"));
    let independent = load(false, 30);
    assert_eq!(independent["tray"]["ids"], json!(["old"]));
    assert!(independent["works"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["work_id"] == "old" && w["dot_activity"].is_null()));
    assert_eq!(
        work::dot_context(&db, &[]).unwrap()["works"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
}

#[tokio::test]
async fn live_topic_search_keeps_neighbors_full_pages_and_the_stable_history_prefix() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let first = begin(db, "旧话题 · GPU 40G", "old");
    store::finish(db, "old", "约定保留进度", &[], Some("m"), false).unwrap();
    for i in 0..14 {
        let run = format!("turn-{i}");
        begin(db, "无关内容", &run);
        store::finish(db, &run, "好的", &[], Some("m"), false).unwrap();
    }
    let long = format!(
        "报告起点{}中段标记{}最后结论",
        "甲".repeat(950),
        "乙".repeat(550)
    );
    begin(db, "更新显存计划", "report");
    store::finish(db, "report", &long, &[], None, false).unwrap();
    db.writer()
        .unwrap()
        .execute(
            "UPDATE chat_messages SET id='work-report-long' WHERE id='dot-reply-report'",
            [],
        )
        .unwrap();
    let current = begin(db, "现在方案呢？", "now");
    let before = recall::history(db, "now").unwrap();
    let tail = before["recent"].as_array().unwrap().last().unwrap();
    assert_eq!(tail["truncated"], true);
    assert!(tail["text"].as_str().unwrap().starts_with("报告起点"));
    assert!(tail["text"].as_str().unwrap().ends_with("最后结论"));
    assert!(!before.to_string().contains("中段标记"));
    assert!(!before.to_string().contains("旧话题"));
    let page = recall::lookup(
        db,
        true,
        json!({"message_id":"work-report-long","offset":954,"limit":4}),
    )
    .await
    .unwrap();
    assert_eq!(page["text"], "中段标记");
    assert_eq!(page["next_offset"], 958);
    let query = json!({"queries":["GPU","40g","显存"]});
    let hits = recall::lookup(db, true, query.clone()).await.unwrap();
    assert_eq!(hits["messages"].as_array().unwrap().len(), 2);
    assert_eq!(hits["messages"][1]["message_id"], first.message_id());
    let one = recall::lookup(db, true, json!({"queries":["GPU","显存"],"limit":1}))
        .await
        .unwrap();
    let two = recall::lookup(
        db,
        true,
        json!({"queries":["GPU","显存"],"before_id":one["next_before_id"]}),
    )
    .await
    .unwrap();
    assert_eq!(two["messages"][0]["message_id"], first.message_id());
    let around = recall::lookup(db, true, json!({"around_id":first.message_id()}))
        .await
        .unwrap();
    assert_eq!(around["messages"][1]["text"], "约定保留进度");
    assert!(
        recall::lookup(db, true, json!({"around_id":current.message_id()}))
            .await
            .is_err()
    );
    store::finish(db, "now", "显存按原计划", &[], Some("m"), false).unwrap();
    begin(db, "继续", "next");
    let after = recall::history(db, "next").unwrap();
    let prefix = before
        .to_string()
        .split_once("],\"current\"")
        .unwrap()
        .0
        .to_string();
    assert!(
        after.to_string().starts_with(&prefix),
        "dynamic fields must follow the immutable rows"
    );
    let hits = recall::lookup(db, true, query).await.unwrap();
    assert_eq!(hits["messages"].as_array().unwrap().len(), 3);
    assert_eq!(hits["messages"][0]["chat_only"], true);
}

#[test]
fn live_works_and_distinct_owned_attempts_survive_the_recent_cut_and_progress_dedupes() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    begin(db, "问进度", "now");
    for (id, state) in [
        ("a", "running"),
        ("b", "queued"),
        ("c", "succeeded"),
        ("d", "succeeded"),
    ] {
        add_work(db, id, SESSION, state);
    }
    for i in 0..12 {
        add_work(db, &format!("z-{i}"), SESSION, "succeeded");
    }
    add_work(db, "foreign", "s-a", "running");
    let set = work::dot_context(db, &["c".into(), "c".into()]).unwrap();
    let ids = set["works"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["work_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 11);
    assert!(["a", "b", "c"].iter().all(|v| ids.contains(v)));
    assert!(!ids.contains(&"foreign") && !ids.contains(&"d"));
    for id in ["c", "d"] {
        db.writer()
            .unwrap()
            .execute(
                "INSERT INTO chat_messages(id,session_id,role,content,run_id,created_at)
            VALUES('msg-'||?1,'s-'||?1,'assistant',?2,'r-'||?1,'now')",
                params![id, format!("{id}{}", "文".repeat(1800))],
            )
            .unwrap();
    }
    let result = recall::compare(db, &json!({"work_ids":["c","c","d","foreign","b"]})).unwrap();
    assert_eq!(result["works"].as_array().unwrap().len(), 4);
    assert_eq!(result["works"][0]["next_offset"], 1600);
    assert_eq!(
        result["works"][0]["result_tail"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        201
    );
    assert_eq!(result["works"][0]["message_id"], "msg-c");
    assert_eq!(result["works"][1]["run_id"], "r-d");
    assert!(result["works"][2]["error"].is_string() && result["works"][2]["session_id"].is_null());
    assert!(result["works"][3]["result"].is_null());
    assert!(recall::compare(db, &json!({"work_ids":["c","c"]})).is_err());
    let post = |id: &str, step: usize, kind: &str, text: &str| {
        progress(
            db,
            &format!("s-{id}"),
            &format!("r-{id}"),
            step,
            Some(kind),
            Some(text),
        )
        .unwrap()
    };
    assert!(!post("foreign", 1, "warning", "越界"));
    assert!(!post("c", 1, "warning", "已完成"));
    assert!(!post("a", 1, "start", "准备开始"));
    assert!(post("a", 2, "milestone", "已完成第一步"));
    assert!(!post("a", 1, "milestone", "补查不能盖过更新的阶段"));
    assert!(!post("a", 2, "milestone", "再次投递"));
    assert!(!post("a", 3, "milestone", "已完成第一步"));
    assert!(post("a", 4, "blocker", "缺少数据"));
    let view = store::snapshot(db, None, true, vec![], None).unwrap();
    assert_eq!(view["messages"].as_array().unwrap().len(), 3);
    assert_eq!(view["messages"][1]["links"][0]["work_id"], "a");
    assert_eq!(view["messages"][2]["links"][0]["finding_kind"], "blocker");
}

#[test]
fn checkpoint_receipt_rolls_back_and_only_real_consumption_can_reach_the_delegate() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    begin(db, "先做", "now");
    add_work(db, "a", SESSION, "running");
    add_work(db, "b", SESSION, "running");
    db.writer().unwrap().execute_batch("INSERT INTO chat_messages(id,session_id,role,content,created_at,run_id)
        VALUES('goal','s-a','user','开始','now','r-a'),('inbox-later','s-a','user','新补充','now','r-a');
        INSERT INTO agent_work_inputs(message_id,work_id,run_id,author)
        VALUES('inbox-later','a','r-a','user'),('inbox-other','b','r-b','agent');").unwrap();
    let state = || {
        work::receipts::state(&db.reader().unwrap(), SESSION, "a", "r-a", "inbox-later")
            .unwrap()
            .unwrap()["state"]
            .clone()
    };
    let read = || work::receipts::consumed(&db.reader().unwrap(), "s-a", "r-a").unwrap();
    let mut ctx = SandwichContext::new("sys".into(), "goal".into());
    ctx.conversation_cursor = Some(conversation::ConversationCursor {
        id: "goal".into(),
        created_at: "now".into(),
    });
    let mut cp = AgentCheckpoint::new("s-a".into(), &ctx);
    checkpoint::save_checkpoint(db, &mut cp).unwrap();
    let mut stale = cp.clone();
    checkpoint::save_checkpoint(db, &mut cp).unwrap();
    assert_eq!(
        conversation::import_live_messages(db, "s-a", &mut ctx).unwrap(),
        1
    );
    assert_eq!(state(), "delivered");
    assert!(checkpoint::save_checkpoint_and_claim_chats(db, &mut stale, "r-a", &mut ctx).is_err());
    assert!(read().is_empty());
    assert_eq!(state(), "delivered");
    db.writer()
        .unwrap()
        .execute(
            "UPDATE agent_run_traces SET status='cancelled' WHERE id='r-a'",
            [],
        )
        .unwrap();
    assert_eq!(state(), "ended");
    assert!(
        work::receipts::state(&db.reader().unwrap(), "s-b", "a", "r-a", "inbox-later")
            .unwrap()
            .is_none()
    );
    db.writer()
        .unwrap()
        .execute("UPDATE agent_works SET run_id='r2' WHERE id='a'", [])
        .unwrap();
    checkpoint::save_checkpoint_and_claim_chats(db, &mut cp, "r2", &mut ctx).unwrap();
    assert_eq!(state(), "context");
    assert!(read().is_empty());
    let actual = work::receipts::consumed(&db.reader().unwrap(), "s-a", "r2").unwrap();
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0]["text"], "新补充");
    assert_eq!(
        conversation::import_live_messages(db, "s-a", &mut ctx).unwrap(),
        0
    );
}

#[tokio::test]
async fn long_topic_source_survives_thousands_of_rows_and_cannot_be_replaced_by_a_newer_answer() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let old = begin(db, "约束-348 · 仅核对本地记录", "first");
    store::finish(db, "first", "好的。", &[], Some("m"), false).unwrap();
    {
        let c = db.writer().unwrap();
        c.execute_batch(
            "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<5000)
            INSERT INTO chat_messages(id,session_id,role,content,created_at)
                SELECT 'dot-body-old-'||n,'dot-home','assistant','一般消息'||n,'now' FROM seq;
            UPDATE chat_sessions SET message_count=message_count+5000 WHERE id='dot-home';",
        )
        .unwrap();
    }
    let ask = begin(db, "把当时的核对做完", "now");
    let hot = recall::history(db, "now").unwrap();
    assert!(hot["recent"].as_array().unwrap().len() <= 31);
    assert!(!hot.to_string().contains("约束-348"));
    let found = recall::lookup(
        db,
        true,
        json!({"queries":["本地记录","核对本地","约束-348"]}),
    )
    .await
    .unwrap();
    assert_eq!(found["messages"].as_array().unwrap().len(), 1);
    assert_eq!(found["messages"][0]["message_id"], old.message_id());
    let req = work::parse("work", &json!({"action":"start","goal":"执行"})).unwrap();
    let mut brief = handoff::Brief::from_input(
        &ask,
        handoff::Start {
            context_ids: vec![old.message_id(), old.message_id()],
            ..Default::default()
        },
    );
    assert!(brief.bind(&db.reader().unwrap(), "now", &req).is_ok());
    let other = begin(db, "后面的消息-539", "unrelated");
    store::finish(db, "unrelated", "无关话题", &[], Some("m"), false).unwrap();
    let context = brief.render(&db.reader().unwrap()).unwrap();
    assert_eq!(context["references"].as_array().unwrap().len(), 1);
    assert!(
        context.to_string().contains("约束-348") && !context.to_string().contains("后面的消息-539")
    );
    for id in [other.message_id(), ask.message_id(), "missing".into()] {
        let mut invalid = handoff::Brief::from_input(
            &ask,
            handoff::Start {
                context_ids: vec![id],
                ..Default::default()
            },
        );
        assert!(invalid.bind(&db.reader().unwrap(), "now", &req).is_err());
    }
}

#[test]
fn new_work_does_not_inherit_a_different_owner_run_or_project() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let input = begin(db, "接着做", "now");
    add_work(db, "one", SESSION, "succeeded");
    add_work(db, "two", SESSION, "cancelled");
    add_work(db, "three", "s-one", "succeeded");
    let check = |id: &str, run: &str, extra: Value| {
        let mut fields = json!({"action":"start","goal":"继续"});
        fields
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let req = work::parse("work", &fields).unwrap();
        let mut brief = handoff::Brief::from_input(
            &input,
            handoff::Start {
                based_on: Some(handoff::Attempt {
                    work_id: id.into(),
                    run_id: run.into(),
                }),
                ..Default::default()
            },
        );
        brief.bind(&db.reader().unwrap(), "now", &req)
    };
    assert!(check("one", "r-one", json!({})).is_ok());
    assert!(check("one", "r-two", json!({})).is_err());
    assert!(check("two", "r-two", json!({})).is_err());
    assert!(check("three", "r-three", json!({})).is_err());
    assert!(check(
        "one",
        "r-one",
        json!({"workspace":"project","project_id":"wrong"})
    )
    .is_err());
    assert!(check("one", "r-one", json!({"workspace":"current_project"})).is_err());
    assert!(work::parse(
        "work",
        &json!({"action":"start","goal":"尝试","attachments":["/etc/passwd"]})
    )
    .is_err());
    assert!(serde_json::from_value::<handoff::Options>(
        json!({"attachments":[{"path":"other-session"}]})
    )
    .is_err());
    let repeated: handoff::Options = serde_json::from_value(
        json!({"compare":[{"work_id":"a","run_id":"a1"},{"work_id":"a","run_id":"a2"}]}),
    )
    .unwrap();
    assert!(repeated.validate(&Action::Chat).is_err());
}

#[test]
fn only_a_real_chat_offer_is_implicitly_shared_across_an_interleaved_progress_event() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    begin(db, "给个方案", "options");
    store::finish(
        db,
        "options",
        "方案1只查资料。方案2去修改。",
        &[],
        Some("m"),
        false,
    )
    .unwrap();
    add_work(db, "old", SESSION, "running");
    assert!(progress(
        db,
        "s-old",
        "r-old",
        1,
        Some("milestone"),
        Some("另一工作的进度")
    )
    .unwrap());
    let answer = begin(db, "1", "decision");
    let req = work::parse("work", &json!({"action":"start","goal":"查资料"})).unwrap();
    let mut brief = handoff::Brief::from_input(&answer, Default::default());
    let c = db.reader().unwrap();
    brief.bind(&c, "decision", &req).unwrap();
    let data = brief.render(&c).unwrap();
    assert_eq!(data["references"][0]["message_id"], "dot-body-options");
    assert_eq!(data["dispatch"][0]["text"], "1");
    assert!(!data.to_string().contains("另一工作的进度"));
}

#[tokio::test]
async fn attachment_names_are_searchable_without_exposing_handles_or_reusing_historical_files() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let mut item = chat("请查看附件。");
    item.action = Action::Work { project_id: None };
    item.options = serde_json::from_value(
        json!({"attachments":[{"id":"private-handle","name":"实验记录.pdf",
        "digest":"private-digest","size_bytes":133}]}),
    )
    .unwrap();
    store::accept(db, &item).unwrap();
    store::begin(db, "old", &item).unwrap();
    store::finish(db, "old", "已送达", &[], None, false).unwrap();
    let question = begin(db, "接着看", "now");
    let search = recall::lookup(db, true, json!({"queries":["记录.PDF","实验记录"]}))
        .await
        .unwrap();
    let window = recall::history(db, "now").unwrap();
    let mut brief = handoff::Brief::from_input(
        &question,
        handoff::Start {
            context_ids: vec![item.message_id()],
            ..Default::default()
        },
    );
    let c = db.reader().unwrap();
    brief
        .bind(
            &c,
            "now",
            &work::parse("work", &json!({"action":"start","goal":"分析"})).unwrap(),
        )
        .unwrap();
    assert!(brief.attachments.is_empty());
    for result in [search, window, brief.render(&c).unwrap()] {
        let value = result.to_string();
        assert!(value.contains("实验记录.pdf"));
        assert!(!value.contains("private-handle") && !value.contains("private-digest"));
    }
}

#[test]
fn a_requested_supplement_keeps_its_recipient_but_never_fakes_a_delivery() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    let mut input = chat("发给第一项");
    input.action = Action::Supplement {
        work_id: "old".into(),
        run_id: "r-old".into(),
    };
    store::accept(db, &input).unwrap();
    add_work(db, "old", SESSION, "succeeded");
    for i in 0..31 {
        add_work(db, &format!("z-{i}"), SESSION, "succeeded");
    }
    store::begin(db, "late", &input).unwrap();
    store::finish(db, "late", "该工作已经结束", &[], None, true).unwrap();
    let snapshot = store::snapshot(db, None, false, vec![], None).unwrap();
    let intended = json!({"work_id":"old","run_id":"r-old"});
    assert_eq!(snapshot["messages"][0]["supplement_to"], intended);
    assert!(snapshot["messages"][0]["supplement"].is_null());
    assert_eq!(snapshot["messages"][1]["links"], json!([]));
    assert!(snapshot["works"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["work_id"] == "old"));
    begin(db, "刚才是给谁的", "current");
    let history = recall::history(db, "current").unwrap();
    assert_eq!(history["recent"][0]["supplement_to"], intended);
    assert_eq!(recall::linked_ids(&history["recent"]), vec!["old"]);
    assert_eq!(history["recent"][0]["works"], json!([]));
}

#[test]
fn drawer_and_status_load_recent_public_findings_outside_the_current_chat_page() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    store::accept(db, &chat("写个 HTML")).unwrap();
    add_work(db, "a", SESSION, "running");
    add_work(db, "b", SESSION, "running");
    add_work(db, "foreign", "s-b", "running");
    db.writer()
        .unwrap()
        .execute(
            "UPDATE agent_works SET dot_activity='task' WHERE id='a'",
            [],
        )
        .unwrap();
    for step in 1..=7 {
        assert!(progress(
            db,
            "s-a",
            "r-a",
            step,
            Some("milestone"),
            Some(&format!("第{step}步"))
        )
        .unwrap());
    }
    assert!(progress(db, "s-b", "r-b", 8, Some("warning"), Some("同名任务的提醒")).unwrap());
    db.writer()
        .unwrap()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<65)
         INSERT INTO chat_messages(id,session_id,role,content,created_at)
         SELECT 'later-'||i,'dot-home','assistant','后续聊天','now' FROM n;",
        )
        .unwrap();
    let expand = |id: &str, run: &str, subtasks| {
        store::snapshot(
            db,
            None,
            false,
            vec![],
            Some(Tray {
                subtasks,
                limit: 30,
                expanded: Some(handoff::Attempt {
                    work_id: id.into(),
                    run_id: run.into(),
                }),
            }),
        )
        .unwrap()
    };
    let snap = expand("a", "r-a", true);
    assert!(!snap["messages"].to_string().contains("第7步"));
    let detail = &snap["tray"]["detail"];
    assert_eq!(detail["findings"].as_array().unwrap().len(), 5);
    assert_eq!(detail["findings"][0]["text"], "第7步");
    assert_eq!(detail["findings"][4]["text"], "第3步");
    assert!(!detail.to_string().contains("同名任务的提醒"));
    assert!(expand("a", "r-b", true)["tray"]["detail"].is_null());
    assert!(expand("a", "r-a", false)["tray"]["detail"].is_null());
    assert!(expand("foreign", "r-foreign", false)["tray"]["detail"].is_null());
    assert_eq!(
        expand("b", "r-b", false)["tray"]["detail"]["findings"][0]["kind"],
        "warning"
    );
    let status = work::dot_query(
        db,
        &work::Request::Status {
            work_id: "a".into(),
            offset: 0,
        },
    )
    .unwrap();
    assert_eq!(status["recent_findings"].as_array().unwrap().len(), 3);
    assert_eq!(status["recent_findings"][0]["text"], "第7步");
    assert!(work::dot_query(
        db,
        &work::Request::Status {
            work_id: "foreign".into(),
            offset: 0
        }
    )
    .is_err());
    assert!(!work::dot_context(db, &[])
        .unwrap()
        .to_string()
        .contains("第7步"));
}

#[test]
fn image_placeholder_failure_keeps_the_original_response_and_shows_a_short_reason() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    store::accept(db, &chat("联网核对更新记录")).unwrap();
    add_work(db, "search", SESSION, "running");
    let raw = r#"任务执行失败: ❌ LLM 请求失败 (已达重试上限): API 错误 400 Bad Request: {"error":{"message":"unsupported multimodal content: image placeholder token in message text","type":"invalid_request_error","param":null,"code":null}}"#;
    assert!(progress(
        db,
        "s-search",
        "r-search",
        3,
        Some("breakthrough"),
        Some("核对了官方页面")
    )
    .unwrap());
    let conn = db.writer().unwrap();
    conn.execute(
        "UPDATE agent_run_traces SET status='failed',completion_json=?1 WHERE id='r-search'",
        [json!({"reason":raw}).to_string()],
    )
    .unwrap();
    let links = [json!({"work_id":"search", "run_id":"r-search"})];
    let short = updates::report_preview(&conn, &links).unwrap();
    assert!(short.contains("图片占位符") && short.contains("中断"));
    assert!(!short.contains("invalid_request_error") && !short.contains("官方页面"));
    assert_eq!(
        work::dot_result(&conn, "search", 480).unwrap()["reason"],
        raw
    );
    conn.execute(
        "UPDATE agent_run_traces SET completion_json=?1 WHERE id='r-search'",
        [json!({"reason":"API 错误 400 Bad Request: missing parameter"}).to_string()],
    )
    .unwrap();
    assert!(updates::report_preview(&conn, &links).is_none());
}

#[test]
fn dot_report_has_a_short_preview_without_losing_original_outcomes_or_reusing_another_attempt() {
    let fixture = TestDb::new();
    let db = &fixture.db;
    store::accept(db, &chat("核对清单")).unwrap();
    add_work(db, "ok", SESSION, "succeeded");
    add_work(db, "err", SESSION, "running");
    assert!(progress(
        db,
        "s-err",
        "r-err",
        16,
        Some("milestone"),
        Some("手机画面完整，暂停还没验证。")
    )
    .unwrap());
    let body = format!("关键结论。\n\n{}", "全文".repeat(1600));
    let raw = crate::agent::utils::llm_client::DSML_RESPONSE;
    let reason=format!("任务执行失败: 模型指令恢复已用完 2 次尝试；未取得可执行指令：第 1 次：{raw}\n第 2 次：{raw}");
    {
        let c = db.writer().unwrap();
        c.execute(
            "UPDATE agent_run_traces SET completion_json=?1 WHERE id='r-ok'",
            [json!({"summary":"关键结论。","details":body}).to_string()],
        )
        .unwrap();
        c.execute(
            "UPDATE agent_run_traces SET status='failed',completion_json=?1 WHERE id='r-err'",
            [json!({"reason":reason}).to_string()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO chat_messages(id,session_id,role,content,created_at,run_id)
                   VALUES('full','s-ok','assistant',?1,'now','r-ok')",
            [&body],
        )
        .unwrap();
        for (id, text) in [("ok", &body), ("err", &reason)] {
            let message = format!("work-report-{id}");
            c.execute(
                "INSERT INTO chat_messages(id,session_id,role,content,created_at)
                VALUES(?1,'dot-home','assistant',?2,'now')",
                params![message, text],
            )
            .unwrap();
            store::link(
                &c,
                &message,
                &[json!({"work_id":id,"run_id":format!("r-{id}")})],
            )
            .unwrap();
        }
        assert!(updates::report_preview(&c, &[json!({"work_id":"ok","run_id":"r-err"})]).is_none());
    }
    let snap = store::snapshot(
        db,
        None,
        false,
        vec![],
        Some(Tray {
            subtasks: false,
            limit: 5,
            expanded: Some(handoff::Attempt {
                work_id: "ok".into(),
                run_id: "r-ok".into(),
            }),
        }),
    )
    .unwrap();
    let success = &snap["messages"][2];
    assert_eq!(success["content"], body);
    assert_eq!(success["report_preview"], "关键结论。");
    let failure = &snap["messages"][3];
    let preview = failure["report_preview"].as_str().unwrap();
    assert!(
        preview.contains("中断") && preview.contains("暂停还没验证") && !preview.contains("DSML")
    );
    assert_eq!(failure["content"], reason);
    assert_eq!(snap["tray"]["detail"]["truncated"], true);
    assert_eq!(
        snap["tray"]["detail"]["result"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        480
    );
    let status = work::dot_query(
        db,
        &work::Request::Status {
            work_id: "ok".into(),
            offset: 0,
        },
    )
    .unwrap();
    assert_eq!(status["result"], body);
}
