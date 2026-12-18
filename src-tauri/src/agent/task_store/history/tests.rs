use super::*;
use crate::agent::{run_trace, task_store, work_history::WorkGroup};
use std::sync::{Arc, Mutex};

fn fixture() -> (DbState, String) {
    let conn = crate::db::init_db(&std::path::PathBuf::from(":memory:")).unwrap();
    conn.execute_batch("INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at) VALUES('s','title','model','1','2');
    INSERT INTO chat_messages(id,session_id,role,content,created_at,run_id) VALUES
    ('u','s','user','查验中文文件','1','r'),('a','s','assistant','中文文件已写入','2','r');
    INSERT INTO agent_run_traces(id,session_id,goal,status,steps_json,started_at,updated_at,goal_message_id)
    VALUES ('r','s','查验中文文件','succeeded','[]','1','2','u');
    INSERT INTO agent_memory_nodes(id,session_id,level,kind,content,created_at)
    VALUES('m','s',2,'lesson','中文文件记忆','2');").unwrap();
    let db = DbState(Arc::new(Mutex::new(conn)));
    let group = WorkGroup {
        session_id: "s".into(),
        task_id: "r".into(),
        plan_id: "plan".into(),
        title: "中文文件处理".into(),
        step_id: 1,
    };
    let output = run_trace::save_step_output_in_group(
        &db,
        "s",
        1,
        "local_file",
        "write",
        "succeeded",
        "中文文件正文\n100%_MATCH",
        Some(&group),
    )
    .unwrap();
    let step = json!({"tool":"local_file","id":1,"action":"write","params":{"path":"中文文件.txt"},"output_id":output,"status":"succeeded","thinking":"PRIVATE_REASONING"});
    db.0.lock()
        .unwrap()
        .execute(
            "INSERT INTO agent_run_steps (run_id,seq,step_json) VALUES('r',0,?)",
            [step.to_string()],
        )
        .unwrap();
    run_trace::save_step_output_in_group(
        &db,
        "s",
        2,
        "task_store",
        "history",
        "succeeded",
        "中文文件已有回查",
        None,
    )
    .unwrap();
    let evidence = task_store::dispatch(
        &db,
        "s",
        "evidence_record",
        &json!({"subject":"中文文件","purpose":"校验写入","output_id":output}),
    );
    assert!(evidence.success, "{}", evidence.stderr);
    (db, output)
}
fn call(db: &DbState, p: Value) -> Value {
    let r = task_store::dispatch(db, "s", "history", &p);
    assert!(r.success, "{}", r.stderr);
    assert!(!r.stdout.contains("PRIVATE_REASONING"));
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    if let Some(w) = v.get("warnings") {
        assert_eq!(w, &json!([]));
    }
    v
}

#[test]
fn every_history_source_can_expand_only_its_own_records() {
    let (db, oid) = fixture();
    for source in SOURCES {
        let res = call(&db, json!({"query":"中文文件","source":source}));
        let hits = res["hits"].as_array().unwrap();
        assert!(!hits.is_empty(), "{source}: {res}");
        if source == "output" {
            assert_eq!(hits.len(), 1);
        }
        for hit in hits {
            let open = json!({"ref":hit["ref"]});
            let detail = call(&db, open.clone());
            assert_eq!(detail["historical"], true);
            assert!(
                !task_store::dispatch(&db, "other", "history", &open).success,
                "{source}"
            );
            let expected = format!("output:{oid}");
            match source {
                "change" | "output" => assert_eq!(detail["raw_output"], "中文文件正文\n100%_MATCH"),
                "group" => assert_eq!(detail["events"][0]["ref"], expected),
                "task" => assert_eq!(detail["steps"][0]["output_ref"], expected),
                "evidence" => assert_eq!(detail["output_ref"], expected),
                _ => assert!(detail["text"].as_str().unwrap().contains("中文文件")),
            }
        }
    }
}

#[test]
fn combined_history_pages_do_not_duplicate_outputs_or_replay_lookup_hits() {
    let (db, oid) = fixture();
    let mut refs = vec![];
    let mut offset = json!(0);
    loop {
        let page = call(&db, json!({"query":"中文文件","limit":2,"offset":offset}));
        for h in page["hits"].as_array().unwrap() {
            assert!(!refs.contains(&h["ref"]));
            refs.push(h["ref"].clone());
        }
        offset = page["next_offset"].clone();
        if offset.is_null() {
            break;
        }
    }
    assert_eq!(refs.len(), 6);
    assert!(refs.contains(&json!(format!("output:{oid}"))));
    assert!(!refs.contains(&json!("task:r")));
    let page = call(&db, json!({"ref":"chat:u","limit":2}));
    assert_eq!(page["text"], "查验");
    assert_eq!(
        call(&db, json!({"ref":"chat:u","offset":page["next_offset"]}))["text"],
        "中文文件"
    );
    assert_eq!(
        call(&db, json!({"source":"output","query":"%_"}))["hits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        call(&db, json!({"source":"output","query":"%X"}))["hits"],
        json!([])
    );
    let out = call(
        &db,
        json!({"ref":format!("output:{oid}"),"pattern":"MATCH"}),
    );
    assert!(out.to_string().contains("100%_MATCH"));
    assert!(!task_store::dispatch(&db, "s", "history", &json!({"ref":"delete:any"})).success);
}
