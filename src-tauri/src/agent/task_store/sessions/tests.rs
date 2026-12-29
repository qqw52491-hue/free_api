use super::*;
use std::sync::{Arc, Mutex};

fn fixture() -> DbState {
    let conn = crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap();
    conn.execute_batch("
        INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at) VALUES
            ('here','不能查到自己','m','0','7'), ('remote','同名','m','0','2'),
            ('local','同名','m','0','2'), ('task-ordinary','普通对话','m','0','1'),
            ('agent-evaluation-example','评测','m','0','4'),
            ('task-worker','工位','m','0','5'), ('task-review','审查','m','0','6');
        INSERT INTO agent_projects VALUES ('a','项目甲','/a','0','1'),('b','另一个项目','/b','0','1');
        INSERT INTO agent_project_sessions VALUES ('here','a','1'),('remote','b','1');
        INSERT INTO agent_child_runs(id,parent_run_id,parent_session_id,workspace_root,model_id,status,started_at,kind)
            VALUES ('review','r','local','/','m','done','1','review'),('worker','r','local','/','m','done','1','task');
        INSERT INTO chat_messages(id,session_id,role,content,created_at) VALUES
            ('first','remote','user','手机端 100%_b','1'),('next','remote','assistant','手机端回复','1'),
            ('sys','remote','system','不应展示','1'),('other','local','assistant','100x_b','2');
    ").unwrap();
    DbState(Arc::new(Mutex::new(conn)))
}

fn page(db: &DbState, args: Value) -> Value {
    browse(db, "here", &args).unwrap()
}

#[test]
fn catalog_and_direct_open_share_ordinary_identity_across_projects() {
    let db = fixture();
    let first = page(&db, json!({"limit":1}));
    assert_eq!(first["sessions"][0]["session_id"], "remote");
    assert_eq!(first["sessions"][0]["project_name"], "另一个项目");
    assert_eq!(first["next_offset"], 1);
    let more = page(&db, json!({"offset":first["next_offset"]}));
    assert_eq!(more["sessions"][0]["session_id"], "local");
    assert_eq!(more["sessions"][1]["session_id"], "task-ordinary");
    assert!(more["next_offset"].is_null());
    for q in ["另一个项目", "手机端", "100%_B"] {
        let hits = page(&db, json!({"query":q}));
        assert_eq!(hits["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(hits["sessions"][0]["session_id"], "remote");
        assert!(!hits.to_string().contains("手机端回复"));
    }
    assert_eq!(
        page(&db, json!({"query":"不应展示"}))["sessions"],
        json!([])
    );
    for id in [
        "here",
        "agent-evaluation-example",
        "task-review",
        "task-worker",
        "absent",
        "",
    ] {
        assert!(
            browse(&db, "here", &json!({"session_id":id})).is_err(),
            "{id}"
        );
    }
    let first = page(&db, json!({"session_id":"remote"}));
    assert_eq!(first["messages"].as_array().unwrap().len(), 2);
    assert!(first["progress"].is_null());
    db.writer()
        .unwrap()
        .execute("DELETE FROM chat_sessions WHERE id='remote'", [])
        .unwrap();
    assert!(browse(
        &db,
        "here",
        &json!({"session_id":"remote","message_id":"first"})
    )
    .is_err());
}

#[test]
fn message_cursors_follow_identity_not_timestamps_or_new_appends() {
    let db = fixture();
    db.writer()
        .unwrap()
        .execute_batch(
            "
        WITH RECURSIVE counter(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM counter WHERE n<2000)
        INSERT INTO chat_messages(id,session_id,role,content,created_at)
        SELECT 'm'||n,'remote','assistant','历史回复 '||n,'1' FROM counter;
    ",
        )
        .unwrap();
    let first = page(&db, json!({"session_id":"remote","limit":2}));
    assert_eq!(first["messages"][0]["message_id"], "m2000");
    assert_eq!(first["next_before_id"], "m1999");
    db.writer()
        .unwrap()
        .execute(
            "INSERT INTO chat_messages(id,session_id,role,content,created_at)
        VALUES ('late','remote','user','后来追加','1')",
            [],
        )
        .unwrap();
    let next = page(
        &db,
        json!({"session_id":"remote","limit":2,"before_id":first["next_before_id"]}),
    );
    assert_eq!(next["messages"][0]["message_id"], "m1998");
    assert_eq!(
        page(&db, json!({"session_id":"remote"}))["messages"][0]["message_id"],
        "late"
    );
    let hits = page(
        &db,
        json!({"session_id":"remote","query":"手机端","limit":1}),
    );
    assert_eq!(hits["next_before_id"], "next");
    let old = page(
        &db,
        json!({"session_id":"remote","query":"手机端","before_id":"next"}),
    );
    assert_eq!(old["messages"][0]["message_id"], "first");
    assert!(old["next_before_id"].is_null());
    for key in ["message_id", "before_id"] {
        for id in ["other", "sys", "missing"] {
            assert!(browse(&db, "here", &json!({"session_id":"remote",key:id})).is_err());
        }
    }
}

#[test]
fn long_original_is_exact_unicode_and_search_only_returns_a_window() {
    let db = fixture();
    let raw = format!("{}目标位置🎯{}", "甲🦀".repeat(2600), "很长".repeat(1300));
    db.writer()
        .unwrap()
        .execute(
            "UPDATE chat_messages SET content=?1 WHERE id='first'",
            [&raw],
        )
        .unwrap();
    let hit = page(&db, json!({"session_id":"remote","query":"目标位置"}));
    assert_eq!(hit["messages"][0]["truncated"], true);
    assert!(hit["messages"][0]["text"]
        .as_str()
        .unwrap()
        .contains("目标位置🎯"));
    assert!(hit.to_string().len() < 1800);
    let mut offset = 0;
    let mut result = String::new();
    loop {
        let part = page(
            &db,
            json!({"session_id":"remote","message_id":"first","offset":offset,"limit":991}),
        );
        assert_eq!(part["session"]["session_id"], "remote");
        assert_eq!(part["role"], "user");
        result.push_str(part["text"].as_str().unwrap());
        let Some(next) = part["next_offset"].as_i64() else {
            break;
        };
        assert_eq!(next, offset + 991);
        offset = next;
    }
    assert_eq!(result, raw);
    for bad in [
        json!({"session_id":false}),
        json!({"message_id":"first"}),
        json!({"limit":0}),
        json!({"query":27}),
        json!({"session_id":"remote","offset":1}),
        json!({"offset":-1}),
    ] {
        assert!(browse(&db, "here", &bad).is_err(), "{bad}");
    }
}

#[test]
fn progress_distinguishes_live_wait_from_snapshot_and_projects_only_recent_steps() {
    let db = fixture();
    db.writer().unwrap().execute_batch(r#"
        INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,started_at,updated_at)
        VALUES ('remote-live','remote','当前目标','running','[]','1','2'),
               ('remote-old','remote','较新快照','running','[{"description":"旧快照","params":"HIDDEN"}]','2','2');
        WITH RECURSIVE counter(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM counter WHERE n<7)
        INSERT INTO agent_run_steps(run_id,seq,step_json) SELECT 'remote-live',n,
            json_object('tool','search','description','步骤'||n,'thinking','HIDDEN','params','HIDDEN',
                        'output','HIDDEN','status','succeeded') FROM counter;
    "#).unwrap();
    let changes = || {
        db.reader()
            .unwrap()
            .query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = changes();
    let args = json!({"session_id":"remote"});
    {
        let _owner = control::SessionExecutionOwner::acquire("remote", "remote-live").unwrap();
        let wait = control::HumanWait::open("remote", "remote-live");
        let detail = page(&db, args.clone());
        let info = &detail["progress"];
        assert_eq!(info["run_id"], "remote-live");
        assert_eq!(info["step_count"], 7);
        assert_eq!(info["recent_steps"][0]["description"], "步骤4");
        assert_eq!(info["recent_steps"][3]["description"], "步骤7");
        assert_eq!(info["waiting_human"], true);
        assert_eq!(info["active_in_process"], true);
        assert!(!detail.to_string().contains("HIDDEN"));
        assert!(!detail.to_string().contains(&wait.id));
        assert_eq!(
            control::current_human_wait("remote", "remote-live"),
            Some(wait.id.clone())
        );
    }
    let old = page(&db, args);
    assert_eq!(old["progress"]["recorded_status"], "running");
    assert_eq!(old["progress"]["active_in_process"], false);
    assert_eq!(old["progress"]["recent_steps"][0]["description"], "旧快照");
    assert!(!old.to_string().contains("HIDDEN"));
    assert_eq!(changes(), before);
}

#[test]
fn legacy_progress_is_bounded_and_an_unavailable_trace_does_not_hide_messages() {
    let db = fixture();
    let args = json!({"session_id":"remote"});
    let steps: Vec<_> = (1..=1000)
        .map(|n| {
            json!({
                "description":format!("旧步骤 {n}"),"output":"原始工具输出".repeat(20)
            })
        })
        .collect();
    db.writer().unwrap().execute(
        "INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,started_at,updated_at)
         VALUES ('legacy-remote','remote','旧任务','succeeded',?1,'1','2')",
        [json!(steps).to_string()]).unwrap();
    let result = page(&db, args.clone());
    assert_eq!(result["progress"]["step_count"], 1000);
    assert_eq!(
        result["progress"]["recent_steps"][0]["description"],
        "旧步骤 997"
    );
    assert_eq!(
        result["progress"]["recent_steps"].as_array().unwrap().len(),
        4
    );
    assert!(!result.to_string().contains("原始工具输出"));
    db.writer()
        .unwrap()
        .execute("DROP TABLE agent_run_steps", [])
        .unwrap();
    let partial = page(&db, args);
    assert_eq!(partial["messages"][0]["message_id"], "next");
    assert!(partial["progress_warning"]
        .as_str()
        .unwrap()
        .contains("任务进度读取失败"));
}
