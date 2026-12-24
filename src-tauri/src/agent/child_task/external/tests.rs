use super::*;
use crate::agent::{
    agent_mailbox::{self, Actor},
    checkpoint::{load_checkpoint, AgentCheckpoint},
    child_receipt::collect_task,
    child_task::{self, runtime, team_view},
    context::SandwichContext,
};
use std::{
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MOCK_CODEX: &str = r#"#!/usr/bin/env python3
import json, sys, time
from pathlib import Path

def send(**message):
    print(json.dumps(message), flush=True)

def event(method, **params):
    send(method=method, params={"threadId":"fixture-thread", **params})

def wait_for(path):
    for _ in range(1200):
        if Path(path).exists(): return
        time.sleep(.01)
    raise TimeoutError(path)

for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    if method == "initialize":
        send(id=1, result={})
    elif method == "config/read":
        send(id=2, result={"config":{"mcp_servers":{}}})
    elif method == "thread/start":
        opts = request["params"]
        profile = opts["permissions"]
        assert opts["approvalPolicy"] == "never" and opts["ephemeral"]
        assert opts["config"]["permissions"][profile]["filesystem"][opts["cwd"]] == "read"
        send(id=3, result={"thread":{"id":"fixture-thread"},"activePermissionProfile":{"id":profile},
                           "approvalPolicy":"never","sandbox":{"type":"readOnly","networkAccess":False}})
    elif method == "turn/start":
        assert "查调用点" in request["params"]["input"][0]["text"]
        send(id=4, result={"turn":{"id":"fixture-turn"}})
        Path("mock-turn-started").touch()
        wait_for("mock-show-wait")
        event("thread/status/changed", status={"type":"active","activeFlags":["waitingOnUserInput"]})
        wait_for("mock-show-running")
        event("thread/status/changed", status={"type":"active","activeFlags":[]})
        wait_for("mock-finish")
        event("item/completed", turnId="fixture-turn",
              item={"type":"agentMessage","phase":"final_answer","text":"模拟结论：找到两个调用点。"})
        event("turn/completed", turn={"id":"fixture-turn","status":"completed","items":[]})
        break
"#;

async fn until(condition: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("mock Codex did not reach the expected phase");
}

#[test]
fn explicit_result_collection_keeps_original_and_does_not_reinject_it() {
    let workdir = Temp(std::env::temp_dir().join(format!("external-result-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&workdir.0).unwrap();
    let db = DbState(Arc::new(Mutex::new(crate::db::init_db(&workdir.0.join("tasks.db")).unwrap())));
    let binding = register(&db, "parent-session", "parent-run", &workdir.0,
        "explicit-result".into(), &json!({"task":"查结果"}), &json!({"name":"fixture","kind":"codex"})).unwrap();
    let full = "独立回执正文：中文🙂。".repeat(300);
    store_result(&db, &binding, Ok(full.clone()), false, 1).unwrap();
    let id = &binding.child_run;
    let mut context = SandwichContext::new("system".into(), "parent goal".into());
    let mut cp = AgentCheckpoint::new(binding.parent_session.clone(), &context);
    assert!(crate::agent::child_receipt::collect_task_result(&db, &binding.parent_session, id, &mut cp, &mut context, true).unwrap());
    let stored = load_checkpoint(&db, &binding.parent_session).unwrap().unwrap();
    let before = serde_json::to_string(&stored.data).unwrap();
    assert!(!before.contains("独立回执正文"));
    assert!(before.contains(id));
    assert!(before.contains("再次读取"));
    assert!(collect_task(&db, &binding.parent_session, id, &mut cp, &mut context).unwrap());
    assert_eq!(serde_json::to_string(&cp.data).unwrap(), before);
    assert_eq!(child_task::result(&db, &binding.parent_session, id).unwrap()["delivery"]["output"], full);
}

#[tokio::test]
async fn external_codex_progress_and_parent_receipt_with_local_process() {
    let workdir =
        Temp(std::env::temp_dir().join(format!("external-codex-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&workdir.0).unwrap();
    let command = workdir.0.join("mock-codex");
    std::fs::write(&command, MOCK_CODEX).unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o700)).unwrap();
    let db = DbState(Arc::new(Mutex::new(
        crate::db::init_db(&workdir.0.join("tasks.db")).unwrap(),
    )));
    let app = tauri::test::mock_app();
    let params = json!({"executor":"project_external","task":"查调用点"});
    let metadata = json!({"name":"本地 Codex","kind":"codex"});
    let binding = register(
        &db,
        "parent-session",
        "parent-run",
        &workdir.0,
        "external-dispatch".into(),
        &params,
        &metadata,
    )
    .unwrap();
    let parent = Actor::new(&binding.parent_run, &binding.parent_session);
    let id = &binding.child_run;
    let status = || child_task::status(&db, &binding.parent_session, id).unwrap();
    runtime::spawn_external(
        app.handle().clone(),
        db.clone(),
        binding.clone(),
        Request {
            command,
            workspace: workdir.0.clone(),
            prompt: "查调用点".into(),
        },
        None,
    )
    .unwrap();

    until(|| workdir.0.join("mock-turn-started").exists()).await;
    assert_eq!(status()["activity"], "running");
    assert_eq!(status()["external_agent"], metadata);
    assert_eq!(status()["task"], "查调用点");
    assert_eq!(status()["result_available"], false);
    let (_interrupt, mut rx) = tokio::sync::watch::channel(0);
    let wait_db = db.clone();
    let wait_id = id.clone();
    let waiter = tokio::spawn(async move {
        agent_mailbox::wait(&wait_db, &parent, Some(&wait_id), 30, &mut rx).await
    });
    std::fs::write(workdir.0.join("mock-show-wait"), "").unwrap();
    until(|| status()["activity"] == "waiting_external").await;
    assert!(status()["external_wait_reason"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    assert!(!waiter.is_finished());
    std::fs::write(workdir.0.join("mock-show-running"), "").unwrap();
    until(|| status()["activity"] == "running").await;
    assert!(status()["external_wait_reason"].is_null());
    std::fs::write(workdir.0.join("mock-finish"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(8), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let complete = status();
    assert_eq!(complete["execution_status"], "succeeded");
    assert_eq!(complete["handoff_accepted"], true);
    assert_eq!(complete["result_available"], true);
    assert!(complete["collected_at"].is_null());
    let result = child_task::result(&db, &binding.parent_session, id).unwrap();
    assert_eq!(result["delivery"]["output"], "模拟结论：找到两个调用点。");

    let mut context = SandwichContext::new("system".into(), "parent goal".into());
    let mut checkpoint = AgentCheckpoint::new(binding.parent_session.clone(), &context);
    assert!(!collect_task(&db, "wrong-parent", id, &mut checkpoint, &mut context).unwrap());
    assert!(collect_task(
        &db,
        &binding.parent_session,
        id,
        &mut checkpoint,
        &mut context
    )
    .unwrap());
    let observed =
        serde_json::to_value(team_view::observe(&db, &binding.parent_session).unwrap()).unwrap();
    assert_eq!(observed["receipts"][0]["child_run_id"], *id);
    assert!(observed["receipts"][0]["collected_at"].is_string());
    let loaded = load_checkpoint(&db, &binding.parent_session)
        .unwrap()
        .unwrap();
    let before = serde_json::to_string(&loaded.data).unwrap();
    assert!(before.contains("模拟结论：找到两个调用点。"));
    assert!(collect_task(
        &db,
        &binding.parent_session,
        id,
        &mut checkpoint,
        &mut context
    )
    .unwrap());
    assert_eq!(serde_json::to_string(&checkpoint.data).unwrap(), before);

    let orphan = register(
        &db,
        &binding.parent_session,
        &binding.parent_run,
        &workdir.0,
        "expired-dispatch".into(),
        &params,
        &metadata,
    )
    .unwrap();
    assert_eq!(interrupt_orphans(&db.writer().unwrap()).unwrap(), 1);
    let interrupted = child_task::result(&db, &binding.parent_session, &orphan.child_run).unwrap();
    assert_eq!(interrupted["execution_status"], "cancelled");
    assert_eq!(interrupted["host_error"], INTERRUPTED);
    assert_eq!(status()["execution_status"], "succeeded");
}

#[tokio::test]
async fn external_codex_default_and_named_connections_have_distinct_graph_receipts() {
    use tauri::Manager;

    let workdir =
        Temp(std::env::temp_dir().join(format!("external-project-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&workdir.0).unwrap();
    let db = DbState(Arc::new(Mutex::new(
        crate::db::init_db(&workdir.0.join("tasks.db")).unwrap(),
    )));
    let session = "two-connection-session";
    let parent_run = "two-connection-parent";
    {
        let conn = db.writer().unwrap();
        conn.execute(
            "INSERT INTO agent_projects(id,name,root_path,created_at,updated_at)
             VALUES ('project','Project',?1,'now','now')",
            [workdir.0.to_str().unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at)
             VALUES (?1,'Session','','now','now')",
            [session],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_project_sessions(session_id,project_id,created_at)
             VALUES (?1,'project','now')",
            [session],
        )
        .unwrap();
        for (id, name, is_default) in [("first", "调查助手", true), ("second", "复核助手", false)]
        {
            let command = workdir.0.join(format!("{id}-local-codex"));
            let fixture = MOCK_CODEX
                .replace("mock-", &format!("{id}-"))
                .replace("模拟结论：找到两个调用点。", &format!("本地回执 {id}"));
            std::fs::write(&command, fixture).unwrap();
            std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o700)).unwrap();
            conn.execute(
                "INSERT INTO external_agents (id,name,command,enabled) VALUES (?1,?2,?3,1)",
                params![id, name, command.to_str().unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO agent_project_external_agents VALUES ('project',?1,?2)",
                params![id, is_default],
            )
            .unwrap();
        }
    }

    let app = tauri::test::mock_app();
    app.manage(db.clone());
    let mut context = SandwichContext::new("system".into(), "parent goal".into());
    let mut checkpoint = AgentCheckpoint::new(session.into(), &context);
    let mut children = Vec::new();
    for (id, name, named) in [("first", "调查助手", false), ("second", "复核助手", true)] {
        let mut dispatch = json!({"executor":"project_external","task":"查调用点"});
        if named {
            dispatch["external_agent_id"] = json!(id);
        }
        crate::agent::tools::input_validation::validate_native("child_task", "dispatch", &dispatch)
            .unwrap();
        let key = child_task::dispatch::key(&context.history_task_id, 1, &dispatch, None);
        let (request, metadata) = prepare(&db, session, &workdir.0, &dispatch).unwrap();
        assert_eq!(metadata, json!({"id": id, "name": name, "kind":"codex"}));
        let binding = register(
            &db,
            session,
            parent_run,
            &request.workspace,
            key.clone(),
            &dispatch,
            &metadata,
        )
        .unwrap();
        assert_eq!(
            child_task::find_task(&db, session, &key)
                .unwrap()
                .as_deref(),
            Some(binding.child_run.as_str())
        );
        runtime::spawn_external(
            app.handle().clone(),
            db.clone(),
            binding.clone(),
            request,
            None,
        )
        .unwrap();
        children.push((id, binding.child_run, metadata));
    }
    assert_ne!(children[0].1, children[1].1);

    until(|| {
        children
            .iter()
            .all(|(id, _, _)| workdir.0.join(format!("{id}-turn-started")).exists())
    })
    .await;
    let view =
        child_task::control_child_task(app.state(), session.into(), "list".into(), json!({}))
            .await
            .unwrap();
    for (_, child, expected) in &children {
        let task = view["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["child_run_id"] == *child)
            .unwrap();
        assert_eq!(&task["external_agent"], expected);
    }

    db.writer()
        .unwrap()
        .execute(
            "UPDATE external_agents SET name='新名称' WHERE id='second'",
            [],
        )
        .unwrap();
    for (id, _, _) in &children {
        for phase in ["show-wait", "show-running", "finish"] {
            std::fs::write(workdir.0.join(format!("{id}-{phase}")), "").unwrap();
        }
    }
    until(|| {
        children.iter().all(|(_, child, _)| {
            child_task::status(&db, session, child).unwrap()["execution_status"] == "succeeded"
        })
    })
    .await;
    for (id, child, expected) in &children {
        let result = child_task::result(&db, session, child).unwrap();
        assert_eq!(
            &result["external_agent"], expected,
            "old receipts keep their original name and stable ID"
        );
        assert_eq!(result["delivery"]["output"], format!("本地回执 {id}"));
        assert!(collect_task(&db, session, child, &mut checkpoint, &mut context).unwrap());
    }
    let view =
        child_task::control_child_task(app.state(), session.into(), "list".into(), json!({}))
            .await
            .unwrap();
    for (_, child, expected) in &children {
        let receipt = view["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|receipt| receipt["child_run_id"] == *child)
            .unwrap();
        assert!(receipt["collected_at"].is_string());
        let task = view["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["child_run_id"] == *child)
            .unwrap();
        assert_eq!(&task["external_agent"], expected);
    }
}
