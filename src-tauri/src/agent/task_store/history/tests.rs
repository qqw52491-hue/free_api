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
        dispatch_id: Some("dispatch-a".into()),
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

#[test]
fn params_pages_preserve_unicode_and_are_bound_to_one_session_and_attempt() {
    let (db, oid) = fixture();
    let args = json!({"command":"脚本\n😀".repeat(1800),"nested":[{"value":true}]});
    let step = json!({"id":"1-attempt-2","output_id":oid,"params":args,"thinking":"PRIVATE_REASONING"});
    db.0.lock().unwrap().execute("UPDATE agent_run_steps SET step_json=? WHERE run_id='r'", [step.to_string()]).unwrap();
    let hit = call(&db, json!({"source":"output","query":"中文文件"}));
    let reference = &hit["hits"][0]["params_ref"];
    assert_eq!(reference, &json!(format!("params:{oid}")));
    let mut p = json!({"ref":reference,"limit":511});
    let mut raw = String::new();
    loop {
        let page = call(&db, p.clone());
        raw.push_str(page["text"].as_str().unwrap());
        if page["has_more"] == false { break; }
        p["offset"] = page["next_offset"].clone();
    }
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), args);
    assert!(!task_store::dispatch(&db,"other","history",&p).success);
    db.0.lock().unwrap().execute("INSERT INTO agent_run_steps VALUES ('r',1,?)", [step.to_string()]).unwrap();
    assert!(!task_store::dispatch(&db,"s","history",&p).success);
}

#[test]
fn background_receipts_follow_dispatch_identity_and_not_reused_step_numbers() {
    let (db, oid) = fixture();
    let mut group = WorkGroup {
        session_id: "s".into(),
        task_id: "r".into(),
        plan_id: "plan".into(),
        title: "中文文件处理".into(),
        step_id: 1,
        dispatch_id: Some("dispatch-a".into()),
    };
    let save_job = |g: &WorkGroup, id: &str| {
        run_trace::save_group_observation(
            &db,
            "s",
            1,
            "async_result",
            id,
            "succeeded",
            "后台回执测试",
            Some(g),
            Some(id),
        )
        .unwrap()
    };
    let job = save_job(&group, "async-one");
    group.dispatch_id = Some("separate-retry".into());
    let retry = save_job(&group, "async-retry");
    let parent = call(&db, json!({"ref":format!("output:{oid}")}));
    assert_eq!(parent["background_refs"], json!([format!("output:{job}")]));
    let results = call(&db, json!({"source":"output","query":"后台回执测试"}));
    let hits = results["hits"].as_array().unwrap();
    let exact = hits.iter().find(|h| h["async_id"] == "async-one").unwrap();
    assert_eq!(exact["dispatch_ref"], format!("output:{oid}"));
    let page = call(&db, json!({"ref":exact["params_ref"]}));
    assert_eq!(page["output_ref"], format!("output:{oid}"));
    assert!(page["text"].as_str().unwrap().contains("中文文件.txt"));
    let unknown = call(&db, json!({"ref":format!("output:{retry}")}));
    assert_eq!(unknown["async_id"], "async-retry");
    assert!(unknown.get("params_ref").is_none() && unknown.get("dispatch_ref").is_none());
    let other = task_store::dispatch(&db, "other", "history", &json!({"ref":exact["params_ref"]}));
    assert!(!other.success);
    db.0.lock().unwrap().execute("INSERT INTO agent_run_steps SELECT run_id,1,step_json FROM agent_run_steps WHERE seq=0",[]).unwrap();
    let ambiguous = call(&db, json!({"ref":format!("output:{job}")}));
    assert!(ambiguous.get("params_ref").is_none() && ambiguous.get("dispatch_ref").is_none());
    assert_eq!(ambiguous["raw_output"], "后台回执测试");
}

#[test]
fn older_background_receipts_use_only_explicit_job_ids_in_single_or_batch_views() {
    let (db, oid) = fixture();
    let job = run_trace::save_group_observation(
        &db,
        "s",
        1,
        "async_result",
        "shell",
        "succeeded",
        "result",
        None,
        Some("job-one"),
    )
    .unwrap();
    for view in [
        json!({"completed_shell_job_id":"job-one"}),
        json!({"completed_shell_job_ids":["job-one","job-two"]}),
    ] {
        db.0.lock()
            .unwrap()
            .execute(
                "UPDATE agent_run_steps SET step_json=json_set(step_json,'$.view',json(?))",
                [view.to_string()],
            )
            .unwrap();
        let child = call(&db, json!({"ref":format!("output:{job}")}));
        assert_eq!(child["params_ref"], format!("params:{oid}"));
        let task = call(&db, json!({"ref":"task:r"}));
        assert_eq!(
            task["steps"][0]["background_refs"],
            json!([format!("output:{job}")])
        );
    }
}

#[test]
fn legacy_output_suffix_is_accepted_by_history_read_and_search_without_widening_scope() {
    let (db, oid) = fixture();
    let copied = format!("{oid}（完整原文可回查）");
    for kind in ["output", "params"] {
        let p = json!({"ref":format!("{kind}:{copied}")});
        let result = call(&db, p.clone());
        assert_eq!(result["ref"], format!("{kind}:{oid}"));
        assert!(!task_store::dispatch(&db, "other", "history", &p).success);
    }
    for action in [
        "get_step_output",
        "search_step_output",
        "get_output",
        "grep_step_output",
    ] {
        let p = json!({"output_id":copied,"pattern":"中文文件"});
        let r = task_store::dispatch(&db, "s", action, &p);
        assert!(r.success, "{action}: {}", r.stderr);
        assert!(r.stdout.contains("中文文件正文"));
        assert!(!task_store::dispatch(&db, "other", action, &p).success);
    }
    assert!(
        !task_store::dispatch(
            &db,
            "s",
            "history",
            &json!({"ref":format!("output:{oid}（其他文字）")})
        )
        .success
    );
}
