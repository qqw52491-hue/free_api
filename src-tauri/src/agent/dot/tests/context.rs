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
        VALUES(?1,'Work · 同名','mock','now','now')",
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
    assert!(!post("a", 2, "milestone", "再次投递"));
    assert!(!post("a", 3, "milestone", "已完成第一步"));
    assert!(post("a", 4, "blocker", "缺少数据"));
    let view = store::snapshot(db, None, true, vec![]).unwrap();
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
    let snapshot = store::snapshot(db, None, false, vec![]).unwrap();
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
