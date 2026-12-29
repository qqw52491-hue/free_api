use super::*;
use crate::agent::run_trace::{append_step, get_step_output, save_step_output_with_meta};

fn db(session: &str) -> DbState {
    let conn = setup_index_db();
    seed_trace(&conn, session, session);
    DbState(Arc::new(Mutex::new(conn)))
}

// Match the main loop: the FTS action may be the free-form description. The
// parameter fingerprint and the short receipt's view live on the trace step.
pub(super) fn record(
    db: &DbState,
    s: &str,
    n: usize,
    q: &Value,
    result: &DispatchResult,
    legacy: bool,
) -> String {
    let inst: crate::agent::types::AgentInstruction =
        serde_json::from_value(json!({"tool":"search","description":"核对先前的观察","params":q}))
            .unwrap();
    let id = save_step_output_with_meta(
        db,
        s,
        n,
        &inst.get_tool(),
        &inst.description,
        "succeeded",
        &result.stdout,
    )
    .unwrap();
    let step = json!({"id":n,"tool":inst.get_tool(),"action":inst.get_action(),"params":inst.history_params(),
        "status":"succeeded","output":result.stdout,"output_id":id,"view":result.view});
    if legacy {
        db.0.lock().unwrap().execute(
            "UPDATE agent_run_traces SET steps_json=json_insert(steps_json,'$[#]',json(?1)) WHERE id=?2",
            params![step.to_string(),s],
        ).unwrap();
    } else {
        append_step(db, s, n as i64 - 1, &step).unwrap();
    }
    id
}

fn page(r: &DispatchResult) -> Value {
    assert!(r.success, "{}", r.stderr);
    assert_eq!(r.route, "retrieval", "{}", r.stdout);
    serde_json::from_str(&r.stdout).unwrap()
}

#[test]
fn history_checks_live_results_before_reusing_the_last_full_receipt() {
    let dir = TempSearchDir::new("history-and-code");
    let key = "青黛单号735";
    for (i, q) in [
        json!({"query":key}),
        json!({"query":key,"kinds":"history"}),
        json!({"query":key,"kinds":["all"],"path":"."}),
        json!({"query":key,"kinds":"history,code","path":"."}),
        json!({"query":"青黛","kinds":["history"]}),
    ]
    .iter()
    .enumerate()
    {
        let s = &format!("history-fresh-{i}");
        let db = db(s);
        let legacy = i == 1;
        let search = || dispatch_search(&db, s, q, Some(&dir.0));
        let first = search();
        assert_eq!(page(&first)["total_hits"], 0);
        record(&db, s, 1, q, &first, legacy);
        let late = save_step_output_with_meta(&db, s, 2, "local_shell", "query", "succeeded", key)
            .unwrap();
        let current = search();
        let result = page(&current);
        assert_eq!(result["total_hits"], 1);
        assert_eq!(result["hits"][0]["id_or_path"], late);
        let saved = record(&db, s, 3, q, &current, legacy);
        save_step_output_with_meta(&db, s, 4, "local_file", "read", "succeeded", "unrelated")
            .unwrap();
        for n in 5..=7 {
            let same = search();
            assert!(same.success && same.stdout.contains("已重新检索"));
            assert!(!same.stdout.contains("未重新检索"));
            let view = same.view.as_ref().unwrap();
            assert_eq!(view["rechecked"], true);
            assert_eq!(view["output_id"], saved);
            assert_eq!(view["step_id"], 3);
            assert_eq!(view["top_paths"][0], late);
            record(&db, s, n, q, &same, legacy);
        }
        assert_eq!(get_step_output(&db, s, &saved).unwrap(), current.stdout);
        clear_session_search_index(s);
        save_step_output_with_meta(&db, s, 8, "async_result", "finished", "succeeded", key)
            .unwrap();
        assert_eq!(page(&search())["total_hits"], 2);
    }
}

#[test]
fn history_rechecks_global_scope_and_requires_a_readable_same_session_original() {
    let s = "history-global";
    let db = db(s);
    let q = json!({"query":"reef756","scope":"global","kinds":["history"]});
    let search = || dispatch_search(&db, s, &q, None);
    let empty = search();
    let original = record(&db, s, 1, &q, &empty, false);
    save_step_output_with_meta(
        &db,
        "agent-evaluation-fixture",
        2,
        "shell",
        "exec",
        "succeeded",
        "reef756",
    )
    .unwrap();
    let same = search();
    assert_eq!(same.view.unwrap()["output_id"], original);
    assert!(same.stdout.contains(&original));
    let estimate = crate::agent::context::budget::conservative_token_estimate;
    assert!(estimate(&same.stdout) < estimate(&empty.stdout));
    db.0.lock()
        .unwrap()
        .execute(
            "UPDATE agent_step_logs SET session_id='elsewhere' WHERE output_id=?1",
            [&original],
        )
        .unwrap();
    assert_eq!(page(&search())["total_hits"], 0);
    save_step_output_with_meta(
        &db,
        "another-session",
        1,
        "shell",
        "exec",
        "succeeded",
        "reef756",
    )
    .unwrap();
    assert_eq!(page(&search())["total_hits"], 1);
    assert_eq!(
        page(&dispatch_search(&db, s, &json!({"query":"reef756"}), None))["total_hits"],
        0
    );
}

#[test]
fn unchanged_ids_and_counts_are_not_enough_to_reuse_a_page() {
    let s = "history-page";
    let db = db(s);
    let q = json!({"query":"ink917","limit":1});
    let search = || dispatch_search(&db, s, &q, None);
    let save = |id: &str, value: &str, score: i64| {
        let mut node = memory_event(id, s, value);
        node.level = 1;
        node.kind = "episode".into();
        node.confidence_score = score;
        insert_memory_node(&db.0.lock().unwrap(), &node, "").unwrap();
    };
    save("one", "ink917 甲", 100);
    record(&db, s, 1, &q, &search(), false);
    save("one", "ink917 乙", 100);
    let changed = search();
    assert_eq!(page(&changed)["has_more"], false);
    assert!(changed.stdout.contains('乙'));
    record(&db, s, 2, &q, &changed, false);
    save("two", "ink917 丙", 50);
    let longer = search();
    assert_eq!(page(&longer)["hits"][0]["id_or_path"], "one");
    assert_eq!(page(&longer)["has_more"], true);
    record(&db, s, 3, &q, &longer, false);
    let same = search();
    assert_eq!(same.view.unwrap()["has_more"], true);
    assert!(same.stdout.contains("截断"));
    let zero = json!({"query":"ink917","limit":0});
    let hidden = dispatch_search(&db, s, &zero, None);
    assert_eq!(page(&hidden)["has_more"], true);
    record(&db, s, 4, &zero, &hidden, false);
    let again = dispatch_search(&db, s, &zero, None);
    assert!(again.stdout.contains("截断"));
    assert_eq!(again.view.unwrap()["has_more"], true);
}

#[test]
fn a_mixed_search_rechecks_files_even_without_a_recorded_write() {
    let s = "history-mixed";
    let db = db(s);
    let dir = TempSearchDir::new("history-external-edit");
    let file = dir.0.join("example.rs");
    let q = json!({"query":"PINE481","kinds":["all"],"path":"."});
    let search = || dispatch_search(&db, s, &q, Some(&dir.0));
    std::fs::write(&file, "// old").unwrap();
    let empty = search();
    assert_eq!(page(&empty)["total_hits"], 0);
    record(&db, s, 1, &q, &empty, false);
    std::fs::write(&file, "// PINE481 first").unwrap();
    let first = search();
    assert_eq!(page(&first)["hits"][0]["kind"], "code");
    record(&db, s, 2, &q, &first, false);
    assert_eq!(search().view.unwrap()["rechecked"], true);
    std::fs::write(&file, "// PINE481 second").unwrap();
    let changed = search();
    assert_eq!(page(&changed)["total_hits"], 1);
    assert!(changed.stdout.contains("second"));
}

#[test]
fn incomplete_history_search_never_reports_an_unchanged_page() {
    for (table, error) in [
        ("agent_memory_nodes_fts", "记忆索引查询失败"),
        ("agent_step_logs_fts", "历史回执查询失败"),
    ] {
        let s = &format!("history-partial-{table}");
        let db = db(s);
        let q = json!({"query":"DUNE725"});
        let search = || dispatch_search(&db, s, &q, None);
        let empty = search();
        assert_eq!(page(&empty)["total_hits"], 0);
        record(&db, s, 1, &q, &empty, false);
        db.0.lock()
            .unwrap()
            .execute(&format!("DROP TABLE {table}"), [])
            .unwrap();
        for count in [0, 1] {
            if count == 1 {
                save_step_output_with_meta(&db, s, 2, "local_file", "read", "succeeded", "DUNE725")
                    .unwrap();
            }
            let result = search();
            assert!(!result.success);
            assert!(result.stderr.contains(error), "{}", result.stderr);
            assert_eq!(result.route, "retrieval");
            let view = result.view.unwrap();
            assert_eq!(view["kind"], "search");
            assert_eq!(view["total_hits"], count);
        }
    }
}

#[test]
fn search_receipts_cannot_fill_the_page_before_real_observations() {
    let s = "history-self";
    let db = db(s);
    for (tool, action) in [("search", "任意描述"), ("task_store", "history"), ("task_store", "sessions")] {
        for i in 1..=5 {
            save_step_output_with_meta(&db, s, i, tool, action, "succeeded", "青黛流水892")
                .unwrap();
        }
    }
    for query in ["青黛流水892", "青黛"] {
        let search = || dispatch_search(&db, s, &json!({"query":query,"limit":1}), None);
        assert_eq!(page(&search())["total_hits"], 0);
    }
    let id = save_step_output_with_meta(
        &db,
        s,
        0,
        "local_shell",
        "command",
        "succeeded",
        &format!("青黛流水892 {}", "x".repeat(2400)),
    )
    .unwrap();
    for query in ["青黛流水892", "青黛"] {
        let hits = page(&dispatch_search(
            &db,
            s,
            &json!({"query":query,"limit":1}),
            None,
        ));
        assert_eq!(hits["hits"][0]["id_or_path"], id);
        assert_eq!(hits["has_more"], false);
    }
}

#[test]
fn execution_conditions_apply_to_both_fts_and_events_before_ranking() {
    let s = "history-filters";
    let db = db(s);
    let mut expected = String::new();
    for (n, status) in [
        (3, "succeeded"),
        (4, "failed"),
        (5, "succeeded"),
        (6, "failed"),
    ] {
        let id = save_step_output_with_meta(&db, s, n, "probe735", "exec", status, "排队记录PX026")
            .unwrap();
        if n == 5 {
            expected = id;
        }
    }
    let mut group = memory_event("directory", s, "排队记录PX026");
    group.level = 1;
    group.kind = "episode".into();
    group.step_index = Some(7);
    group.confidence_score = 150;
    insert_memory_node(&db.0.lock().unwrap(), &group, "").unwrap();
    let both = |q: &Value| page(&dispatch_search(&db, s, q, None));
    for (query, kind) in [
        ("排队记录PX026", "history"),
        ("排队", "history"),
        ("工具: probe735", "event"),
    ] {
        let found = both(&json!({"query":query,"limit":1,"since_step":4,"outcome":" SUCCEEDED "}));
        assert_eq!(found["total_hits"], 1, "{found}");
        assert_eq!(found["hits"][0]["kind"], kind);
        assert_eq!(found["hits"][0]["id_or_path"], expected);
        assert_eq!(found["hits"][0]["step_id"], 5);
        assert_eq!(found["hits"][0]["outcome"], "succeeded");
        assert_eq!(found["has_more"], false);
    }
    let base = "排队记录PX026";
    assert_eq!(
        both(&json!({"query":base,"outcome":"failed"}))["total_hits"],
        2
    );
    assert_eq!(both(&json!({"query":base,"since_step":6}))["total_hits"], 1);
    assert_eq!(both(&json!({"query":base,"since_step":7}))["total_hits"], 0);
    assert_eq!(
        both(&json!({"query":base,"outcome":"Any","limit":10}))["total_hits"],
        5
    );
}

#[test]
fn old_events_only_match_conditions_they_can_verify() {
    let s = "history-legacy-fields";
    let db = db(s);
    let mut no_outcome = memory_event("no-outcome", s, "legacy734 succeeded");
    no_outcome.step_index = Some(8);
    let mut no_step = memory_event("no-step", s, "legacy734 step 9");
    no_step.step_index = None;
    no_step.metadata_json = json!({"outcome":"succeeded"}).to_string();
    for node in [no_outcome, no_step] {
        insert_memory_node(&db.0.lock().unwrap(), &node, "").unwrap();
    }
    let search = |q: Value| page(&dispatch_search(&db, s, &q, None));
    assert_eq!(search(json!({"query":"legacy734"}))["total_hits"], 2);
    let known_step = search(json!({"query":"legacy734","since_step":8}));
    assert_eq!(known_step["total_hits"], 1);
    assert_eq!(known_step["hits"][0]["id_or_path"], "no-outcome");
    let known_status = search(json!({"query":"legacy734","outcome":"succeeded"}));
    assert_eq!(known_status["total_hits"], 1);
    assert_eq!(known_status["hits"][0]["id_or_path"], "no-step");
    let both = search(json!({"query":"legacy734","outcome":"succeeded","since_step":8}));
    assert_eq!(both["total_hits"], 0);
}
