use super::*;
use crate::agent::{
    checkpoint::{bind_run_and_save_checkpoint, save_checkpoint_and_consume_jobs},
    child_receipt::{reduce_child_receipt, ReceiptEnv},
    child_reviewer::{finish_child_run, poll_completed_delivery_receipts},
};

fn context() -> SandwichContext {
    let sys = format!(
        "{}\n{}",
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/prompts/core_logic.md"
        )),
        crate::agent::prompt_assembly::build_local_tools_menu()
    );
    let mut c = SandwichContext::new(sys, "核验交付".into());
    c.context_window_tokens = 32000;
    c.route_limits = vec![(32000, 8192)];
    c
}

fn bind(f: &Fixture, c: &mut SandwichContext) -> AgentCheckpoint {
    let mut cp = AgentCheckpoint::new(f.parent.session.clone(), c);
    bind_run_and_save_checkpoint(&f.db, &mut cp, &f.parent.run, c).unwrap();
    cp
}

fn request(c: &SandwichContext) -> String {
    serde_json::to_string(&c.assemble_messages()).unwrap()
}

fn restore(f: &Fixture) -> SandwichContext {
    let mut c = context();
    load_checkpoint(&f.db, &f.parent.session)
        .unwrap()
        .unwrap()
        .restore_context(&mut c);
    c
}

#[tokio::test]
async fn fresh_inbox_survives_compaction_retries_and_checkpoint_once() {
    let f = Fixture::new();
    let mut c = context();
    let mut cp = bind(&f, &mut c);
    let child = f.child(&f.parent, "task");
    let mut ids = Vec::new();
    for i in 0..16 {
        let m = send(
            &f.db,
            &child,
            &json!({"target":"parent","message":format!("CHOICE_{i:03}_KEY{}","材料".repeat(900))}),
            None,
            false,
        )
        .unwrap();
        ids.push(m["message_id"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        deliver_main(&f.db, &f.parent, &mut c, &mut cp).unwrap(),
        ids.len()
    );
    assert!(!request(&c).contains("【协作交接节选】"));
    assert!(c.history_estimated_tokens() > c.current_budget().high_watermark_tokens);
    // With no online summarizer, checkpoint restoration itself can compact the inbox.
    let mut c = restore(&f);
    assert_eq!(c.pending_handoffs.len(), ids.len());
    c.compact_before_request(Some((32000, 8192))).await;
    assert!(c.history_estimated_tokens() <= c.current_budget().max_allowed_history_tokens);
    let first = request(&c);
    assert!(first.contains("【协作交接节选】") && first.contains("action=receipt"));
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(first.matches(id).count(), 1);
        assert_eq!(first.matches(&format!("CHOICE_{i:03}_KEY")).count(), 1);
        assert!(receipt(&f.db, &f.parent, id)
            .unwrap()
            .to_string()
            .contains(&"材料".repeat(900)));
    }
    cp.refresh_context(&c);
    save_checkpoint(&f.db, &mut cp).unwrap();
    let mut retry = restore(&f);
    assert_eq!(
        deliver_main(&f.db, &f.parent, &mut retry, &mut cp).unwrap(),
        0
    );
    retry.compact_before_request(Some((32000, 8192))).await;
    assert_eq!(request(&retry), first);
    let mut next = context();
    cp.clone().inherit_conversation_into(&mut next);
    assert!(next.pending_handoffs.is_empty());
    assert!(!request(&next).contains("【协作交接节选】"));
    assert!(retry.mark_handoffs_forwarded());
    assert_eq!(request(&retry), first);
    assert!(retry.pending_handoffs.is_empty());
    assert!(!retry.mark_handoffs_forwarded());
    cp.refresh_context(&retry);
    save_checkpoint(&f.db, &mut cp).unwrap();
    assert!(restore(&f).pending_handoffs.is_empty());
}

#[tokio::test]
async fn automatic_and_explicit_child_imports_survive_archive_and_clear_before_execution() {
    let f = Fixture::new();
    let mut c = context();
    let mut cp = bind(&f, &mut c);
    let (_tx, rx) = tokio::sync::watch::channel(0u64);
    let env = ReceiptEnv {
        app: None,
        db: &f.db,
        parent_run_id: &f.parent.run,
        session_id: &f.parent.session,
        workspace_dir: &f.root,
        interrupt_rx: rx,
        reviewer_backup_model: "",
    };
    let mut ids = Vec::new();
    for i in 0..3 {
        let child = f.child(&f.parent, "task");
        let marker = format!("CHOICE_{i:03}_KEY");
        let result = json!({"handoff_accepted":true,"delivery":{"summary":marker,"output":format!("{marker}\n{}","证据".repeat(4800))}});
        finish_child_run(
            &f.db,
            &child.run,
            "succeeded",
            1,
            0,
            0,
            None,
            Some(&result.to_string()),
        );
        ids.push(child.run);
    }
    assert!(crate::agent::child_receipt::collect_task(
        &f.db,
        &f.parent.session,
        &ids[0],
        &mut cp,
        &mut c
    )
    .unwrap());
    let mut applied = Vec::new();
    for r in poll_completed_delivery_receipts(&f.db, &f.parent.run, None).unwrap() {
        let effects = reduce_child_receipt(&env, &mut cp, &mut c, &r).await;
        applied.push(effects.deliver(&mut c, &r).unwrap());
    }
    assert_eq!(applied.len(), 2);
    save_checkpoint_and_consume_jobs(&f.db, &mut cp, &c, &applied, &f.parent.run, &[]).unwrap();
    assert!(poll_completed_delivery_receipts(&f.db, &f.parent.run, None)
        .unwrap()
        .is_empty());
    let mut c = restore(&f);
    c.compact_before_request(Some((32000, 8192))).await;
    for clear in [false, true] {
        if clear {
            c.turns_history.clear();
        }
        let visible = request(&c);
        assert!(
            visible.contains("【协作交接节选】") && visible.contains("action=read_agent_result")
        );
        for (i, id) in ids.iter().enumerate() {
            assert!(visible.contains(id));
            assert_eq!(visible.matches(&format!("CHOICE_{i:03}_KEY")).count(), 1);
        }
    }
    assert!(c.mark_handoffs_forwarded());
    assert!(c.pending_handoffs.is_empty());
    assert_eq!(request(&c).matches("【协作交接节选】").count(), 1);
}

#[tokio::test]
async fn promoted_goal_and_first_inbox_share_the_same_route_budget() {
    use crate::agent::context::ChatMessage;
    let system = "s".repeat(8400);
    let mut previous = SandwichContext::new(system.clone(), "起点".into());
    for _ in 0..20 {
        previous.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!("x".repeat(2000)),
        });
    }
    let goal = format!("这次只要列表{}", "很长的内容".repeat(2550));
    let mut c = SandwichContext::new(system, goal.clone());
    c.turns_history.push(ChatMessage {
        role: "user".into(),
        content: json!(format!("【本轮用户目标】\n{goal}")),
    });
    AgentCheckpoint::new("session".into(), &previous).inherit_conversation_into(&mut c);
    c.route_limits = vec![(32_000, 8192)];
    let mut ids = Vec::new();
    for i in 0..16 {
        let id = uuid::Uuid::new_v4().to_string();
        let message = json!({
            "message_id":id, "sender_run_id":uuid::Uuid::new_v4().to_string(),
            "sender_kind":"agent_material", "created_at":chrono::Utc::now().to_rfc3339(),
            "payload":{"message":format!("CHOICE_{i:03}_KEY{}", "材料".repeat(900))}
        });
        c.add_mail_feedback(&render(&message), &message);
        ids.push(id);
    }
    let mut routed = c.clone();
    routed.route_limits = vec![(128_000, 8192)];
    routed.compact_before_request(Some((32_000, 8192))).await;
    c.maybe_compact_history();
    let visible = request(&c);
    assert_eq!(c.user_goal, goal);
    assert_eq!(visible.matches(&goal).count(), 1);
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(visible.matches(id).count(), 1);
        assert_eq!(visible.matches(&format!("CHOICE_{i:03}_KEY")).count(), 1);
    }
    let budget = c.current_budget();
    let history = c.history_estimated_tokens();
    assert!(
        history <= budget.max_allowed_history_tokens,
        "{history} > {}",
        budget.max_allowed_history_tokens
    );
    assert!(c.mark_handoffs_forwarded());
    assert_eq!(request(&c), visible);
    assert!(c.history_estimated_tokens() <= c.current_budget().max_allowed_history_tokens);
    // A temporarily smaller role/vision route needs exactly the same projected input.
    let temporary = request(&routed);
    let route_budget = routed.current_budget();
    assert_eq!(route_budget.context_window_tokens, 32_000);
    assert!(routed.history_estimated_tokens() <= route_budget.max_allowed_history_tokens);
    assert_eq!(temporary.len(), visible.len());
    assert!(temporary == visible);
    let mut retry = SandwichContext::new(routed.system_prompt.clone(), goal);
    retry.route_limits = vec![(128_000, 8192)];
    AgentCheckpoint::new("session".into(), &routed).restore_context(&mut retry);
    assert_eq!(retry.current_budget().context_window_tokens, 128_000);
    retry.compact_before_request(Some((32_000, 8192))).await;
    assert!(request(&retry) == visible);
    assert!(routed.mark_handoffs_forwarded());
    assert_eq!(routed.current_budget().context_window_tokens, 128_000);
    assert!(request(&routed) == visible);
}

#[test]
fn overflow_is_bounded_and_addressable_by_the_recipient() {
    let f = Fixture::new();
    let child = f.child(&f.parent, "task");
    let sibling = f.child(&f.parent, "task");
    let mut c = context();
    let mut cp = AgentCheckpoint::new(child.session.clone(), &c);
    let mut ids = Vec::new();
    for i in 0..112 {
        let m = send(
            &f.db,
            &f.parent,
            &json!({"target":child.run,"message":format!("材料 {i}")}),
            None,
            true,
        )
        .unwrap();
        ids.push(m["message_id"].as_str().unwrap().to_owned());
    }
    while deliver_main(&f.db, &child, &mut c, &mut cp).unwrap() > 0 {}
    c.turns_history.clear();
    // All bare IDs fit in the regular window. A smaller route also exercises ID overflow.
    let regular = request(&c);
    assert!(ids.iter().all(|id| regular.contains(id)));
    c.system_prompt = "SYS".into();
    c.route_limits = vec![(8192, 2048)];
    let visible = request(&c);
    assert!(visible.contains("消息 112 条") && visible.contains("action=list,offset=0"));
    assert!(visible.contains(&ids[0]));
    assert!(!visible.contains(&ids[111]));
    assert!(c.current_budget().tail_state_tokens < 2048);
    let first = coordination::list(&f.db, &child, 0).unwrap();
    assert_eq!(first["has_more"], true);
    let last = coordination::list(&f.db, &child, first["next_offset"].as_u64().unwrap()).unwrap();
    assert_eq!(last["has_more"], false);
    assert!(last.to_string().contains(&ids[111]));
    assert!(receipt(&f.db, &child, &ids[111])
        .unwrap()
        .to_string()
        .contains("材料 111"));
    assert!(!coordination::list(&f.db, &sibling, 0)
        .unwrap()
        .to_string()
        .contains(&ids[0]));
}
