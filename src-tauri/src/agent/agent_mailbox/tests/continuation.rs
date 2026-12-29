use super::*;
use crate::agent::{
    checkpoint::bind_run_and_save_checkpoint,
    child_reviewer::finish_child_run,
    reviewer_gatekeeper::{read_review_step_output, review_history_tool, review_run_session},
    run_trace,
};

fn trace(f: &Fixture, who: &Actor, status: &str) {
    run_trace::upsert_snapshot(&f.db, &who.run, &who.session, "goal", status, &[], None).unwrap();
}

fn bind(f: &Fixture) -> SandwichContext {
    let mut context = SandwichContext::new("system".into(), "goal".into());
    let mut cp = AgentCheckpoint::new(f.parent.session.clone(), &context);
    bind_run_and_save_checkpoint(&f.db, &mut cp, &f.parent.run, &mut context).unwrap();
    context
}

fn next_run(f: &Fixture, resume: bool) -> (Actor, AgentCheckpoint, SandwichContext) {
    let actor = Actor::new(&uuid::Uuid::new_v4().to_string(), &f.parent.session);
    trace(f, &actor, "running");
    let mut cp = load_checkpoint(&f.db, &actor.session).unwrap().unwrap();
    let mut context = SandwichContext::new("system".into(), "goal".into());
    if resume {
        cp.restore_context(&mut context);
    }
    bind_run_and_save_checkpoint(&f.db, &mut cp, &actor.run, &mut context).unwrap();
    (actor, cp, context)
}

#[test]
fn continued_parent_waits_receives_and_opens_only_its_own_mail() {
    let f = Fixture::new();
    let first = bind(&f);
    let child = f.child(&f.parent, "task");
    let peer = f.child(&f.parent, "task");
    let send_to = |sender: &Actor, target: &str| {
        let body =
            json!({"target":target,"message":format!("{}END_OF_MATERIAL","材料".repeat(1800))});
        send(&f.db, sender, &body, None, false).unwrap()["message_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let incoming = send_to(&child, "parent");
    let outgoing = send_to(&f.parent, &child.run);
    let sibling = send_to(&peer, &child.run);
    trace(&f, &f.parent, "failed");
    let (next, mut cp, mut context) = next_run(&f, true);
    assert_eq!(first.history_task_id, context.history_task_id);
    assert!(has_pending(&f.db, &next.run));
    assert_eq!(pending(&f.db, &next).unwrap()[0]["message_id"], incoming);
    let queued = receipt(&f.db, &child, &incoming).unwrap();
    assert_eq!(queued["delivery"], "queued");
    assert_eq!(queued["target_run_id"], f.parent.run);
    assert_eq!(queued["active_target_run_id"], next.run);
    assert!(queued["execution_run_id"].is_null());
    let listed = coordination::list(&f.db, &next, 0).unwrap();
    assert_eq!(listed["items"][0]["message_id"], incoming);
    assert_eq!(listed["items"][0]["delivery_status"], "queued");
    assert_eq!(listed["items"][0]["active_target_run_id"], next.run);
    assert_eq!(
        deliver_main(&f.db, &next, &mut context, &mut cp).unwrap(),
        1
    );
    assert!(!has_pending(&f.db, &next.run));
    assert_eq!(
        deliver_main(&f.db, &next, &mut context, &mut cp).unwrap(),
        0
    );
    let prompt = json!(context.assemble_messages()).to_string();
    assert!(prompt.contains(&incoming) && prompt.contains("read_full"));
    assert!(!prompt.contains("END_OF_MATERIAL"));
    let full = receipt(&f.db, &next, &incoming).unwrap();
    assert!(full["payload"]["message"]
        .as_str()
        .unwrap()
        .ends_with("END_OF_MATERIAL"));
    assert_eq!(full["target_run_id"], f.parent.run);
    assert_eq!(full["delivery"], "in_context");
    assert!(receipt(&f.db, &next, &outgoing).is_ok());
    assert!(receipt(&f.db, &next, &sibling).is_err());
    assert!(receipt(&f.db, &child, &incoming).is_ok());
    let (again, _, _) = next_run(&f, true);
    assert!(receipt(&f.db, &again, &incoming).is_ok());
    let (other, _, fresh) = next_run(&f, false);
    assert_ne!(fresh.history_task_id, first.history_task_id);
    assert!(receipt(&f.db, &other, &incoming).is_err());
    assert!(receipt(&f.db, &other, &outgoing).is_err());
    assert!(pending(&f.db, &other).unwrap().is_empty());
}

#[test]
fn continued_parent_accepts_late_sends_only_from_active_members() {
    let f = Fixture::new();
    bind(&f);
    let child = f.child(&f.parent, "task");
    let original = json!({"target":"parent","message":"original"});
    let first = send(&f.db, &child, &original, Some("first"), false).unwrap();
    trace(&f, &f.parent, "failed");
    let (next, mut cp, mut context) = next_run(&f, true);
    let retry = send(&f.db, &child, &original, Some("first"), false).unwrap();
    assert_eq!(retry["message_id"], first["message_id"]);
    assert_eq!(retry["duplicate"], true);
    let late = json!({"target":"parent","message":"late evidence"});
    let reply = send(&f.db, &child, &late, Some("late"), false).unwrap();
    assert_eq!(reply["target"], next.run);
    assert_eq!(
        deliver_main(&f.db, &next, &mut context, &mut cp).unwrap(),
        2
    );
    assert_eq!(
        receipt(&f.db, &next, first["message_id"].as_str().unwrap()).unwrap()["target_run_id"],
        f.parent.run
    );
    assert_eq!(
        receipt(&f.db, &next, reply["message_id"].as_str().unwrap()).unwrap()["target_run_id"],
        next.run
    );
    assert!(send(
        &f.db,
        &f.parent,
        &json!({"target":child.run,"message":"stale"}),
        None,
        false
    )
    .is_err());
    let (ambiguous, _, _) = next_run(&f, true);
    assert!(send(&f.db, &child, &late, None, false).is_err());
    trace(&f, &ambiguous, "failed");
    finish_child_run(&f.db, &child.run, "cancelled", 0, 0, 0, None, None);
    assert!(send(&f.db, &child, &late, None, false).is_err());
    assert!(pending(&f.db, &next).unwrap().is_empty());
}

#[test]
fn legacy_review_directory_keeps_direct_evidence_and_discloses_unknown_prior_scope() {
    let f = Fixture::new();
    bind(&f);
    let earlier = f.child(&f.parent, "task");
    let (current, _, _) = next_run(&f, true);
    let own = f.child(&current, "task");
    f.db.0
        .lock()
        .unwrap()
        .execute(
            "UPDATE agent_run_traces SET history_task_id='' WHERE session_id=?1",
            [&current.session],
        )
        .unwrap();
    let overview = family_overview(&f.db, &current, 0, 30).unwrap();
    assert!(overview["history_scope_notice"].is_string());
    assert!(overview.to_string().contains(&own.run));
    assert!(!overview.to_string().contains(&earlier.run));
    for tool in ["list_child_runs", "list_execution_steps"] {
        let raw = review_history_tool(&f.db, &current.run, tool, &json!({})).unwrap();
        assert!(raw.contains("归属未知"));
        assert!(!raw.contains("previous_parent_request"));
        assert!(!raw.contains(&earlier.run));
        if tool == "list_child_runs" {
            assert!(raw.contains(&own.run));
        }
    }
}

#[test]
fn reviewer_recovers_the_whole_task_tree_without_mixing_step_cursors() {
    let f = Fixture::new();
    bind(&f);
    let start = chrono::Utc::now() - chrono::Duration::seconds(1);
    let save = |who: &Actor, text: &str| {
        let id = run_trace::save_step_output_with_meta(
            &f.db,
            &who.session,
            1,
            "local_file",
            "test",
            "succeeded",
            text,
        )
        .unwrap();
        run_trace::append_step(
            &f.db,
            &who.run,
            1,
            &json!({"id":1,"tool":"local_file","status":"succeeded","output_id":id}),
        )
        .unwrap();
        id
    };
    let parent_output = save(&f.parent, "ROOT_OUTPUT_V1");
    let child = f.child(&f.parent, "task");
    trace(&f, &child, "running");
    let nested = f.child(&child, "task");
    trace(&f, &nested, "running");
    let output = save(&nested, "NESTED_OUTPUT");
    let result = json!({"delivery":{"summary":"NESTED_RESULT"}}).to_string();
    finish_child_run(
        &f.db,
        &nested.run,
        "succeeded",
        1,
        0,
        0,
        None,
        Some(&result),
    );
    trace(&f, &f.parent, "failed");
    let (middle, _, _) = next_run(&f, true);
    trace(&f, &middle, "failed");
    let (current, _, _) = next_run(&f, true);
    let last_output = save(&current, "ROOT_OUTPUT_V2");
    let read = |parent: &Actor, name: &str, params: Value| -> Value {
        let raw = review_history_tool(&f.db, &parent.run, name, &params).unwrap();
        serde_json::from_str(&raw).unwrap()
    };
    let page = read(&current, "list_execution_steps", json!({}));
    assert_eq!(page["steps"][0]["output_id"], last_output);
    assert_eq!(page["previous_parent_run_id"], middle.run);
    let empty = read(
        &current,
        "list_execution_steps",
        page["previous_parent_request"].clone(),
    );
    assert_eq!(empty["steps"], json!([]));
    assert_eq!(empty["previous_parent_run_id"], f.parent.run);
    let old = read(
        &current,
        "list_execution_steps",
        empty["previous_parent_request"].clone(),
    );
    assert_eq!(old["steps"][0]["output_id"], parent_output);
    assert!(old.get("previous_parent_request").is_none());
    let overview = family_overview(&f.db, &current, 0, 30).unwrap();
    assert_eq!(overview["tasks"][0]["run_id"], current.run);
    assert!(overview.to_string().contains(&nested.run));
    let first = read(&current, "list_child_runs", json!({"limit":1}));
    assert_eq!(first["has_more"], true);
    let second = read(
        &current,
        "list_child_runs",
        json!({"limit":1,"after_id":first["next_after_id"]}),
    );
    assert_eq!(second["has_more"], false);
    let pages = json!([first["children"], second["children"]]).to_string();
    assert!(pages.contains(&child.run) && pages.contains(&nested.run));
    let steps = read(
        &current,
        "list_execution_steps",
        json!({"run_id":nested.run}),
    );
    assert_eq!(steps["steps"][0]["output_id"], output);
    assert!(steps.get("previous_parent_request").is_none());
    let params = json!({"child_run_id":nested.run});
    assert!(read(&current, "read_child_result", params.clone())
        .to_string()
        .contains("NESTED_RESULT"));
    let sid = review_run_session(&f.db, &current.run, &nested.run).unwrap();
    let raw = read_review_step_output(&f.db, &sid, &json!({"output_id":output}), start).unwrap();
    assert!(raw.contains("NESTED_OUTPUT"));
    let fingerprint =
        || read(&current, "list_child_runs", json!({"limit":1}))["state_fingerprint"].clone();
    let key = fingerprint();
    let reviewer = f.child(&current, "review");
    f.db.0
        .lock()
        .unwrap()
        .execute(
            "UPDATE agent_child_runs SET purpose='final_review' WHERE id=?1",
            [&reviewer.run],
        )
        .unwrap();
    assert_eq!(fingerprint(), key);
    finish_child_run(&f.db, &child.run, "succeeded", 1, 0, 0, None, Some(&result));
    assert_ne!(fingerprint(), key);
    let (other, _, _) = next_run(&f, false);
    assert_eq!(
        read(&other, "list_child_runs", json!({}))["children"],
        json!([])
    );
    assert!(review_run_session(&f.db, &other.run, &nested.run).is_err());
    assert!(review_history_tool(&f.db, &other.run, "read_child_result", &params).is_err());
    assert!(review_history_tool(
        &f.db,
        &other.run,
        "list_execution_steps",
        &json!({"run_id":f.parent.run})
    )
    .is_err());
    assert!(!family_overview(&f.db, &other, 0, 30)
        .unwrap()
        .to_string()
        .contains(&nested.run));
}
