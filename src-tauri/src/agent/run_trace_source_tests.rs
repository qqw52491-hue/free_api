use super::*;
use crate::agent::{context::SandwichContext, task_store, types::AgentInstruction};
use rusqlite::Connection;
use std::sync::{Arc, Mutex};

const AT: &str = "2026-10-16T06:20:00.123456Z";

fn db() -> DbState {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE agent_step_logs(output_id TEXT PRIMARY KEY,session_id TEXT,step_id INTEGER,raw_output TEXT,created_at TEXT);
         CREATE TABLE agent_step_logs_fts(output_id TEXT,session_id TEXT,step_id INTEGER,tool TEXT,action TEXT,outcome TEXT,content TEXT);
         CREATE TABLE agent_run_traces(id TEXT PRIMARY KEY,session_id TEXT);
         CREATE TABLE agent_run_steps(run_id TEXT,seq INTEGER,step_json TEXT,PRIMARY KEY(run_id,seq));",
    ).unwrap();
    DbState(Arc::new(Mutex::new(conn)))
}

fn put(db: &DbState, id: &str, step: i64, run: &str, seq: i64) {
    let conn = db.0.lock().unwrap();
    conn.execute(
        "INSERT INTO agent_step_logs VALUES (?1,'s',?2,?3,?4)",
        params![
            id,
            step,
            "六个容器启动成功\nE11000: duplicate hash\n末尾原文",
            AT
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_step_logs_fts VALUES (?1,'s',?2,'local_shell','exec','succeeded','')",
        params![id, step],
    )
    .unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO agent_run_traces VALUES (?1,'s')",
        [run],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_run_steps VALUES (?1,?2,?3)",
        params![
            run,
            seq,
            json!({"id":step,"output_id":id,"tool":"local_shell","action":"exec"}).to_string()
        ],
    )
    .unwrap();
}

fn call(db: &DbState, action: &str, request: Value) -> Value {
    let result = task_store::dispatch(db, "s", action, &request);
    assert!(result.success, "{}", result.stderr);
    serde_json::from_str(&result.stdout).unwrap()
}

#[test]
fn coincident_times_use_exact_output_identity_and_run_scoped_sequence() {
    let db = db();
    put(&db, "z-earlier", 7, "run-a", 10);
    put(&db, "a-later", 8, "run-a", 11);
    put(&db, "same-step-other-run", 7, "run-b", 0);
    for (id, step, run, seq) in [
        ("z-earlier", 7, "run-a", 10),
        ("a-later", 8, "run-a", 11),
        ("same-step-other-run", 7, "run-b", 0),
    ] {
        let result = call(
            &db,
            "get_step_output",
            json!({"output_id":id,
            "source":{"run_id":"spoofed","created_at":"2099-01-01T00:00:00Z"}}),
        );
        let source = &result["source"];
        assert_eq!(source["output_id"], id);
        assert_eq!(source["created_at"], AT);
        assert_eq!(source["step_id"], step);
        assert_eq!(source["run_id"], run);
        assert_eq!(source["run_seq"], seq);
        assert_eq!(source["run_location"], "exact_output_id");
        assert_eq!(source["tool"], "local_shell");
        assert_eq!(source["action"], "exec");
        assert_eq!(
            source["relation"], "unknown",
            "普通入口没有可信任务起点，不猜归属"
        );
    }
}

#[test]
fn every_read_and_search_alias_returns_the_same_fixed_source_without_changing_text() {
    let db = db();
    put(&db, "proof", 7, "run-a", 10);
    let original = crate::agent::run_trace::get_step_output(&db, "s", "proof").unwrap();
    let first = call(&db, "get_step_output", json!({"output_id":"proof"}));
    assert_eq!(first["raw_output"], original);
    for action in [
        "get_step_output",
        "get_output",
        "search_step_output",
        "grep_step_output",
        "search_output",
    ] {
        let result = call(
            &db,
            action,
            json!({"output_id":"proof","pattern":"E11000","offset":2,"limit":5}),
        );
        assert_eq!(result["source"], first["source"]);
        if action.starts_with("get") {
            assert_eq!(
                result["raw_output"],
                original.chars().skip(2).take(5).collect::<String>()
            );
        } else {
            assert_eq!(result["total_matches"], 1);
            assert_eq!(result["matches"][0]["line_number"], 2);
        }
    }
    let empty = call(
        &db,
        "search_step_output",
        json!({"output_id":"proof","pattern":"local_shell"}),
    );
    assert_eq!(empty["total_matches"], 0, "来源标记不混入待检索的原文");
    assert_eq!(empty["source"], first["source"]);
    assert_eq!(
        crate::agent::run_trace::get_step_output(&db, "s", "proof").unwrap(),
        original
    );
    for action in [
        "get_step_output",
        "get_output",
        "search_step_output",
        "grep_step_output",
        "search_output",
    ] {
        assert!(
            !task_store::dispatch(
                &db,
                "other-session",
                action,
                &json!({"output_id":"proof","pattern":"E11000"})
            )
            .success
        );
    }
}

#[test]
fn legacy_output_with_no_auxiliary_tables_still_reads_and_searches_with_unknown_fields() {
    let db = db();
    {
        let conn = db.0.lock().unwrap();
        conn.execute_batch("DROP TABLE agent_step_logs_fts; DROP TABLE agent_run_steps; DROP TABLE agent_run_traces;").unwrap();
        conn.execute(
            "INSERT INTO agent_step_logs VALUES ('old','s',7,'旧记录原文','unknown-time')",
            [],
        )
        .unwrap();
    }
    let read = call(&db, "get_step_output", json!({"output_id":"old"}));
    assert_eq!(read["raw_output"], "旧记录原文");
    assert_eq!(read["source"]["created_at"], "unknown-time");
    for field in ["run_id", "run_seq", "tool", "action", "outcome"] {
        assert!(read["source"][field].is_null());
    }
    let search = call(
        &db,
        "search_step_output",
        json!({"output_id":"old","pattern":"原文"}),
    );
    assert_eq!(search["total_matches"], 1);
    assert_eq!(search["source"], read["source"]);
    let source = source_for_task(read["source"].clone(), Utc::now());
    assert_eq!(source["relation"], "unknown");
}

#[test]
fn ambiguous_run_link_is_disclosed_and_foreign_session_trace_cannot_supply_source() {
    let db = db();
    put(&db, "proof", 7, "run-a", 10);
    {
        let conn = db.0.lock().unwrap();
        conn.execute("UPDATE agent_run_traces SET session_id='other'", [])
            .unwrap();
    }
    let unknown = call(&db, "get_step_output", json!({"output_id":"proof"}));
    assert!(unknown["source"]["run_id"].is_null());
    {
        let conn = db.0.lock().unwrap();
        conn.execute("UPDATE agent_run_traces SET session_id='s'", [])
            .unwrap();
        conn.execute("INSERT INTO agent_run_traces VALUES ('run-b','s')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO agent_run_steps VALUES ('run-b',1,?1)",
            [json!({"id":7,"output_id":"proof"}).to_string()],
        )
        .unwrap();
    }
    let ambiguous = call(&db, "get_step_output", json!({"output_id":"proof"}));
    assert_eq!(ambiguous["source"]["run_location"], "ambiguous");
    assert!(ambiguous["source"]["run_id"].is_null());
    assert!(ambiguous["source"]["run_seq"].is_null());
}

#[test]
fn recalled_result_is_appended_once_and_later_steps_keep_its_prefix_unchanged() {
    let db = db();
    put(&db, "proof", 7, "run-a", 10);
    let result = task_store::dispatch(&db, "s", "get_step_output", &json!({"output_id":"proof"}));
    let mut ctx = SandwichContext::new("SYS".into(), "当前测试GPU".into());
    ctx.context_window_tokens = 1_000_000;
    let instruction = AgentInstruction {
        tool: Some("get_step_output".into()),
        command: Some(json!({"output_id":"proof"})),
        ..Default::default()
    };
    ctx.add_step(&instruction, &result.stdout, "recall-call-output", 0);
    let history = ctx.turns_history.clone();
    let request = ctx.assemble_messages();
    let stable_prefix = &request[..2 + history.len()];
    ctx.add_step(&instruction, "下一个操作的结果", "next-call-output", 0);
    assert_eq!(&ctx.turns_history[..history.len()], &history);
    assert_eq!(
        &ctx.assemble_messages()[..stable_prefix.len()],
        stable_prefix
    );
    assert!(history[1]
        .content
        .as_str()
        .unwrap()
        .contains("saved_tool_output"));
    assert!(history[1].content.as_str().unwrap().contains(AT));
}

#[test]
fn reviewer_relation_retains_source_and_states_that_time_is_only_a_boundary() {
    let db = db();
    put(&db, "proof", 7, "run-a", 10);
    let source = saved_output_source(&db, "s", "proof").unwrap();
    let at = DateTime::parse_from_rfc3339(AT)
        .unwrap()
        .with_timezone(&Utc);
    let previous = source_for_task(source.clone(), at + chrono::Duration::seconds(1));
    assert_eq!(previous["relation"], "historical_reference");
    assert_eq!(previous["run_id"], "run-a");
    assert_eq!(previous["run_seq"], 10);
    let same = source_for_task(source, at);
    assert_eq!(same["relation"], "current_task");
    assert!(same["relation_basis"]
        .as_str()
        .unwrap()
        .contains("not proof"));
}

#[test]
fn human_exchange_keeps_original_numbers_long_form_reply_and_prefix() {
    use crate::agent::human_reply::exchange::Question;
    let (_guard, _outputs) = super::super::tests::IsolatedOutputs::new();
    let db = db();
    let mut ctx = SandwichContext::new("稳定系统提示".into(), "检查缓存".into());
    ctx.add_host_feedback("早先的工具结果");
    let before = ctx.assemble_messages();
    let prefix_len = before
        .iter()
        .position(|m| m.content.as_str().unwrap().contains("早先的工具结果"))
        .unwrap()
        + 1;
    let question = format!(
        "{}\n5. npm 原始选项\n11. 不动\n回复编号即可",
        "较长的开头".repeat(200)
    );
    let options: Vec<_> = (1..=11).map(|i| json!({
        "id": i.to_string(), "label": format!("选项{i}"), "description": "详细说明".repeat(80)
    })).collect();
    let form = json!({"kind":"multi_select","title":"选择范围","options":options,
                      "description":"说明".repeat(300),"html":"不进入提示","token":"不进入回执"});
    let reply = format!("1 2 3 4 5 6 7\n{}\n末尾补充", "保留原回复".repeat(2200));
    let id =
        Question::new(&question, Some(&form)).record(&db, "s", 1, &mut ctx, "确认范围", &reply);
    assert_ne!(id, "unknown_output_id");
    let after = ctx.assemble_messages();
    assert_eq!(json!(&before[..prefix_len]), json!(&after[..prefix_len]));
    assert_eq!(after[prefix_len].role, "assistant");
    let action: Value = serde_json::from_str(after[prefix_len].content.as_str().unwrap()).unwrap();
    assert_eq!(action["params"]["message"], question);
    assert_eq!(action["params"]["form"]["options"], form["options"]);
    assert_eq!(action["params"]["form"]["description"], form["description"]);
    assert!(!action.to_string().contains("不进入"));
    assert_eq!(after[prefix_len + 1].role, "user");
    let answer = after[prefix_len + 1].content.as_str().unwrap();
    assert!(answer.ends_with(&reply) && answer.contains(&id));
    assert_eq!(
        after
            .iter()
            .filter(|m| m.content.as_str().unwrap().contains("末尾补充"))
            .count(),
        1
    );
    assert!(!json!(after).to_string().contains("格式或执行错误"));
    ctx.add_host_feedback("下一轮");
    assert_eq!(
        json!(&after[..prefix_len + 2]),
        json!(&ctx.assemble_messages()[..prefix_len + 2])
    );
    // 即使不再保留近期原文，仍可分页读回同一问答、按最初编号检索。
    ctx.turns_history.clear();
    let mut saved = String::new();
    loop {
        let page = call(
            &db,
            "get_step_output",
            json!({"output_id":id,"offset":saved.chars().count()}),
        );
        saved.push_str(page["raw_output"].as_str().unwrap());
        if page["has_more"] == false {
            break;
        }
        assert_eq!(page["next_offset"], saved.chars().count());
    }
    assert!(saved.contains(&question) && saved.ends_with(&reply));
    assert!(!saved.contains("不进入"));
    let hits = call(
        &db,
        "search_step_output",
        json!({"output_id":id,"pattern":"5. npm 原始选项"}),
    );
    assert_eq!(hits["total_matches"], 1);
    assert!(
        !task_store::dispatch(&db, "other", "get_step_output", &json!({"output_id":id})).success
    );
}

#[test]
fn human_exchange_legacy_projection_requires_exact_receipt_and_preserves_raw() {
    let db = db();
    let saved = "人类的回复是: 1 2 3 4 5 6 7";
    for (run, id, label) in [("a", "oa", "npm"), ("b", "ob", "Codex")] {
        put(&db, id, 1, run, 0);
        let step = json!({"tool":"ask_human","params":{"message":format!("5. {label}")},
                          "output_id":id,"status":"succeeded","output":saved});
        let conn = db.0.lock().unwrap();
        conn.execute(
            "UPDATE agent_step_logs SET raw_output=?1 WHERE output_id=?2",
            params![saved, id],
        )
        .unwrap();
        conn.execute(
            "UPDATE agent_run_steps SET step_json=?1 WHERE run_id=?2",
            params![step.to_string(), run],
        )
        .unwrap();
    }
    let get = |raw| call(&db, "get_output", json!({"output_id":"oa","raw":raw}));
    assert_eq!(get(true)["raw_output"], saved);
    let data = get(false);
    assert_eq!(data["projected"], true);
    assert_eq!(
        data["raw_output"],
        "【原提问】\n5. npm\n【人类回复】\n1 2 3 4 5 6 7"
    );
    assert_eq!(
        call(
            &db,
            "grep_step_output",
            json!({"output_id":"oa","pattern":"npm"})
        )["total_matches"],
        1
    );
    db.0.lock().unwrap().execute("UPDATE agent_run_steps SET step_json=json_set(step_json,'$.output_id','oa') WHERE run_id='b'",[]).unwrap();
    assert_eq!(get(false)["raw_output"], saved);
}

#[test]
fn background_receipts_keep_long_results_separate_and_wait_only_adds_a_reference() {
    use crate::agent::job_engine::{step_observation, BackgroundJobResult};
    let (_guard, _outputs) = super::super::tests::IsolatedOutputs::new();
    let db = db();
    let mut ctx = SandwichContext::new("sys".into(), "goal".into());
    ctx.add_host_feedback("既有前缀");
    let before = json!(ctx.turns_history);
    let mut out = String::new();
    for (i, status) in ["succeeded", "failed", "cancelled"].iter().enumerate() {
        let job = BackgroundJobResult {
            job_id: format!("job-{i}"),
            job_type: "shell".into(),
            title: "运行测试".into(),
            duration_ms: 10,
            status: status.to_string(),
            error_kind: None,
            task_id: None,
            purpose: None,
            attempt_id: 1,
            result_json: format!(
                "{}独立标记{i}{}末尾{i}",
                "甲".repeat(4500),
                "乙".repeat(if i == 1 { 15000 } else { 4000 })
            ),
        };
        let text = job.deliver_background(&db, "s", 4, &mut ctx);
        assert!(text.contains(&format!("执行状态: {status}")));
        assert_eq!(text.contains(&format!("末尾{i}")), i != 1);
        let id = text
            .lines()
            .nth(1)
            .unwrap()
            .strip_prefix("output_id: ")
            .unwrap();
        let raw = crate::agent::run_trace::get_step_output(&db, "s", id).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&raw).unwrap()["result"],
            job.result_json
        );
        assert!(crate::agent::run_trace::get_step_output(&db, "other", id).is_err());
        out.push_str(&text);
    }
    let step: AgentInstruction =
        serde_json::from_value(json!({"tool":"wait_jobs","params":{}})).unwrap();
    ctx.add_step(
        &step,
        step_observation("wait_jobs:resolved", &out),
        "wait-output",
        4,
    );
    assert_eq!(json!(&ctx.turns_history[..1]), before);
    let history = json!(ctx.assemble_messages()).to_string();
    for i in 0..3 {
        assert_eq!(history.matches(&format!("独立标记{i}")).count(), 1);
    }
    assert!(!history.contains("格式或执行错误") && !history.contains("错误详情较长"));
    assert_eq!(step_observation("wait_jobs:empty", "仍在执行"), "仍在执行");
    assert_eq!(
        step_observation("wait_jobs:interrupted_or_failed", "等待中断"),
        "等待中断"
    );
}
