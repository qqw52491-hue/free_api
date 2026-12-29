use super::*;
use crate::agent::context::SandwichContext;
use rusqlite::Connection;
use std::sync::{Arc, Mutex};

fn db() -> DbState {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE chat_sessions (id TEXT PRIMARY KEY, title TEXT, model_id TEXT, created_at TEXT, updated_at TEXT, message_count INTEGER);
         CREATE TABLE chat_messages (id TEXT PRIMARY KEY, session_id TEXT, role TEXT, content TEXT, attachments TEXT, created_at TEXT, model_id TEXT, run_id TEXT);
         CREATE TABLE agent_checkpoints (run_id TEXT PRIMARY KEY, phase TEXT NOT NULL, snapshot_json TEXT NOT NULL, version INTEGER NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
    ).unwrap();
    DbState(Arc::new(Mutex::new(conn)))
}

fn enter(db: &DbState, cp: Option<&AgentCheckpoint>, goal: &str) -> SandwichContext {
    let incoming = history_for_entry(db, "s", cp).unwrap();
    let mut ctx = SandwichContext::new("SYS".into(), goal.into());
    ctx.turns_history = incoming.messages;
    ctx.conversation_cursor = incoming.cursor;
    if let Some(cp) = cp {
        cp.data.inherit_filling_into(&mut ctx);
    }
    if let Some(reference) = incoming.legacy_reference {
        ctx.turns_history.insert(0, reference);
    }
    ctx
}

fn checkpoint(ctx: &SandwichContext) -> AgentCheckpoint {
    // 必须经过真实 serde 落盘/恢复形状，游标不能只存在于内存。
    serde_json::from_value(serde_json::to_value(AgentCheckpoint::new("s".into(), ctx)).unwrap())
        .unwrap()
}

fn exact_count(ctx: &SandwichContext, text: &str) -> usize {
    ctx.assemble_messages()
        .iter()
        .filter(|m| m.content.as_str() == Some(text))
        .count()
}

#[test]
fn compacted_nogpu_request_never_reappears_after_gpu_goal_on_new_turn() {
    let db = db();
    begin_turn(&db, "s", "model", "先没有gpu的").unwrap();
    let mut ctx = enter(&db, None, "先没有gpu的");
    ctx.context_window_tokens = 8_000;
    // 使用真实压缩入口，无模型配置，确定性规则摘要；无需付费调用。
    for i in 0..60 {
        ctx.turns_history.push(ChatMessage {
            role: "assistant".into(),
            content: json!(format!("步骤 {i} {}", "X".repeat(400))),
        });
    }
    let gpu = "同样替换到那个40g的项目，停nogpu，启动GPU版";
    let cursor = append_human_intervention(&db, "s", gpu).unwrap();
    ctx.turns_history.push(ChatMessage {
        role: "user".into(),
        content: json!(gpu),
    });
    ctx.acknowledge_chat(Some(cursor));
    ctx.current_goal = gpu.into();
    let consumed = ctx.conversation_cursor.clone();
    ctx.maybe_compact_history();
    assert!(ctx.turns_history.iter().any(|m| m
        .content
        .as_str()
        .is_some_and(|s| s.contains("【历史早期执行归档"))));
    assert!(!ctx
        .turns_history
        .iter()
        .any(|m| m.content.as_str() == Some("先没有gpu的")));
    assert_eq!(ctx.conversation_cursor, consumed);

    let cp = checkpoint(&ctx);
    let goal = "删除镜像，然后重新install测试";
    begin_turn(&db, "s", "model", goal).unwrap();
    let next = enter(&db, Some(&cp), goal);
    assert_eq!(exact_count(&next, "先没有gpu的"), 0);
    assert_eq!(exact_count(&next, gpu), 1);
    assert_eq!(exact_count(&next, goal), 1);
    assert_eq!(next.effective_goal(), goal);
    assert!(history_for_entry(&db, "s", Some(&checkpoint(&next)))
        .unwrap()
        .messages
        .is_empty());

    // 用户真的再次发送同样一句话，按新消息身份保留；不能再按正文去重。
    begin_turn(&db, "s", "model", goal).unwrap();
    let again = enter(&db, Some(&checkpoint(&next)), goal);
    assert_eq!(exact_count(&again, goal), 2);
    assert_eq!(exact_count(&again, "先没有gpu的"), 0);
}

#[test]
fn consumed_answer_is_not_replayed_but_undelivered_answer_survives_resume() {
    let db = db();
    begin_turn(&db, "s", "model", "测试GPU").unwrap();
    let mut ctx = enter(&db, None, "测试GPU");
    let cursor = append_human_intervention(&db, "s", "好的，继续GPU").unwrap();
    // 回答在实际运行中以工具回执/人类回复包装呈现，不等于聊天原文。
    ctx.add_error_feedback("【人类回复】好的，继续GPU");
    ctx.acknowledge_chat(Some(cursor));
    let mut cp = checkpoint(&ctx);
    cp.mark_failed("用户停止".into(), &ctx);
    append_human_intervention(&db, "s", "续跑时不要重装Docker").unwrap();
    let entry = history_for_entry(&db, "s", Some(&cp)).unwrap();
    assert_eq!(entry.messages.len(), 1);
    let mut resumed = SandwichContext::new("SYS".into(), "继续".into());
    resumed.turns_history = entry.messages;
    resumed.conversation_cursor = entry.cursor;
    cp.restore_task_for_entry(&mut resumed, "继续");
    assert_eq!(exact_count(&resumed, "好的，继续GPU"), 0);
    assert_eq!(exact_count(&resumed, "续跑时不要重装Docker"), 1);
    assert_eq!(resumed.effective_goal(), "测试GPU");
    assert!(history_for_entry(&db, "s", Some(&checkpoint(&resumed)))
        .unwrap()
        .messages
        .is_empty());
}

#[test]
fn later_acknowledged_answer_does_not_hide_an_earlier_unconsumed_message() {
    let db = db();
    begin_turn(&db, "s", "m", "测试GPU").unwrap();
    let mut ctx = enter(&db, None, "测试GPU");
    append_human_intervention(&db, "s", "尚未消费的补充要求").unwrap();
    let consumed = append_human_intervention(&db, "s", "已消费的回答").unwrap();
    ctx.add_error_feedback("【人类回复】已消费的回答");
    ctx.acknowledge_chat(Some(consumed));
    // 模拟 clear_history；消费身份不依赖正文是否仍在上下文中。
    ctx.turns_history.clear();
    let cp = checkpoint(&ctx);
    let incoming = history_for_entry(&db, "s", Some(&cp)).unwrap();
    assert_eq!(incoming.messages.len(), 1);
    assert_eq!(
        incoming.messages[0].content.as_str(),
        Some("尚未消费的补充要求")
    );
    let next = enter(&db, Some(&cp), "继续");
    assert!(
        next.acknowledged_chat_ids.is_empty(),
        "入口推进游标后不永久累积单条确认集合"
    );
    assert!(history_for_entry(&db, "s", Some(&checkpoint(&next)))
        .unwrap()
        .messages
        .is_empty());
}

#[test]
fn cursor_uses_insert_order_despite_timestamp_ties_clock_rollback_and_vacuum() {
    let db = db();
    // 其他会话占据 rowid，删除后 VACUUM 可改变旧 rowid；必须按稳定 id 重定位。
    begin_turn(&db, "other", "m", "other").unwrap();
    begin_turn(&db, "s", "m", "GPU").unwrap();
    let ctx = enter(&db, None, "GPU");
    let cp = checkpoint(&ctx);
    let original_id = cp.data.conversation_cursor.as_ref().unwrap().id.clone();
    {
        let conn = db.0.lock().unwrap();
        conn.execute("DELETE FROM chat_messages WHERE session_id='other'", [])
            .unwrap();
        conn.execute_batch("VACUUM").unwrap();
        // 与游标相同时间，但 ID 的字典序更早，仍然是新增发言。
        conn.execute("INSERT INTO chat_messages (id,session_id,role,content,created_at) SELECT '000','s','user','同时间新消息',created_at FROM chat_messages WHERE id=?1", [&original_id]).unwrap();
        conn.execute("INSERT INTO chat_messages (id,session_id,role,content,created_at) VALUES ('rollback','s','user','时钟回拨后的新消息','2000-01-01T00:00:00Z')", []).unwrap();
    }
    let entry = history_for_entry(&db, "s", Some(&cp)).unwrap();
    assert_eq!(
        entry
            .messages
            .iter()
            .map(|m| m.content.as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["同时间新消息", "时钟回拨后的新消息"]
    );
    assert_eq!(entry.cursor.unwrap().id, "rollback");
    assert!(entry.legacy_reference.is_none());
}

#[test]
fn legacy_checkpoint_marks_uncertain_answers_as_history_and_bootstraps_once() {
    let db = db();
    begin_turn(&db, "s", "m", "先没有gpu的").unwrap();
    begin_turn(&db, "s", "m", "现在测试40G GPU").unwrap();
    let mut ctx = SandwichContext::new("SYS".into(), "现在测试40G GPU".into());
    ctx.turns_history = vec![ChatMessage {
        role: "user".into(),
        content: json!("历史摘要：已从nogpu切到GPU"),
    }];
    let mut cp = checkpoint(&ctx);
    cp.created_at = "2026-10-16T06:16:00Z".into();
    cp.updated_at = "2026-10-16T06:39:00Z".into();
    {
        let conn = db.0.lock().unwrap();
        conn.execute("UPDATE chat_messages SET created_at=CASE content WHEN '先没有gpu的' THEN '2026-10-16T05:08:00Z' ELSE '2026-10-16T06:16:08Z' END", []).unwrap();
        conn.execute("INSERT INTO chat_messages (id,session_id,role,content,created_at) VALUES ('answer','s','user','只替换lib，不碰license','2026-10-16T06:25:00Z')", []).unwrap();
        conn.execute("INSERT INTO chat_messages (id,session_id,role,content,created_at) VALUES ('new','s','user','重新install','2026-10-16T06:40:00Z')", []).unwrap();
    }
    // 真正模拟缺字段的旧 JSON，而非仅内存 None。
    let mut legacy = serde_json::to_value(&cp).unwrap();
    legacy["data"]
        .as_object_mut()
        .unwrap()
        .remove("conversation_cursor");
    let cp: AgentCheckpoint = serde_json::from_value(legacy).unwrap();
    let incoming = history_for_entry(&db, "s", Some(&cp)).unwrap();
    assert_eq!(incoming.messages.len(), 1);
    assert_eq!(incoming.messages[0].content.as_str(), Some("重新install"));
    let reference = incoming
        .legacy_reference
        .unwrap()
        .content
        .as_str()
        .unwrap()
        .to_string();
    assert!(reference.contains("只替换lib，不碰license"));
    assert!(reference.contains("2026-10-16T06:25:00Z"));
    assert!(!reference.contains("先没有gpu的"));
    let next = enter(&db, Some(&cp), "重新install");
    assert_eq!(exact_count(&next, "先没有gpu的"), 0);
    let entry = history_for_entry(&db, "s", Some(&checkpoint(&next))).unwrap();
    assert!(entry.messages.is_empty());
    assert!(entry.legacy_reference.is_none());
}

#[test]
fn deleted_cursor_retains_uncertain_history_without_replaying_it_as_new_commands() {
    let db = db();
    begin_turn(&db, "s", "m", "先测试nogpu").unwrap();
    begin_turn(&db, "s", "m", "切到GPU").unwrap();
    let ctx = enter(&db, None, "切到GPU");
    let cp = checkpoint(&ctx);
    db.0.lock()
        .unwrap()
        .execute(
            "DELETE FROM chat_messages WHERE id=?1",
            [&cp.data.conversation_cursor.as_ref().unwrap().id],
        )
        .unwrap();
    begin_turn(&db, "s", "m", "重新install").unwrap();
    let incoming = history_for_entry(&db, "s", Some(&cp)).unwrap();
    assert_eq!(incoming.messages.len(), 1);
    assert_eq!(incoming.messages[0].content.as_str(), Some("重新install"));
    assert!(incoming
        .legacy_reference
        .unwrap()
        .content
        .as_str()
        .unwrap()
        .contains("先测试nogpu"));
}

#[test]
fn live_supplements_are_imported_in_order_once_and_survive_checkpoint_and_compaction() {
    let db = db();
    begin_turn(&db, "s", "model", "原始目标").unwrap();
    let mut ctx = enter(&db, None, "原始目标");
    append_human_intervention(&db, "other", "不能混入其他会话").unwrap();
    append_human_intervention(&db, "s", "把颜色改为蓝色").unwrap();
    let answer = append_human_intervention(&db, "s", "已通过提问消费的回答").unwrap();
    ctx.turns_history.push(ChatMessage { role: "user".into(), content: json!("已通过提问消费的回答") });
    ctx.acknowledge_chat(Some(answer));
    append_human_intervention(&db, "s", "同时保留导出功能").unwrap();
    assert_eq!(import_live_messages(&db, "s", &mut ctx).unwrap(), 2);
    assert_eq!(ctx.user_goal, "原始目标");
    assert!(ctx.effective_goal().contains("把颜色改为蓝色"));
    assert!(ctx.effective_goal().contains("同时保留导出功能"));
    assert!(!ctx.effective_goal().contains("不能混入"));
    assert_eq!(exact_count(&ctx, "已通过提问消费的回答"), 1);
    assert_eq!(import_live_messages(&db, "s", &mut ctx).unwrap(), 0);
    let frozen = checkpoint(&ctx);
    let mut restored = ctx.clone();
    frozen.data.restore_into(&mut restored);
    assert_eq!(restored.effective_goal(), ctx.effective_goal());
    assert_eq!(import_live_messages(&db, "s", &mut restored).unwrap(), 0);
    restored.turns_history.clear(); // 正文压缩/清空不改变消费身份或当前要求
    assert_eq!(import_live_messages(&db, "s", &mut restored).unwrap(), 0);
    assert!(restored.effective_goal().contains("把颜色改为蓝色"));
}

#[test]
fn missing_live_cursor_never_replays_old_messages() {
    let db = db();
    begin_turn(&db, "s", "model", "历史消息").unwrap();
    let mut ctx = SandwichContext::new("SYS".into(), "新任务".into());
    assert_eq!(import_live_messages(&db, "s", &mut ctx).unwrap(), 0);
    assert_eq!(ctx.effective_goal(), "新任务");
}

fn msg_run_id(db: &DbState, id: &str) -> Option<String> {
    db.0.lock()
        .unwrap()
        .query_row("SELECT run_id FROM chat_messages WHERE id=?1", [id], |r| r.get(0))
        .unwrap()
}

#[test]
fn live_supplement_stays_unowned_until_consumed_and_claims_new_run_after_takeover() {
    let db = db();
    let goal1 = begin_turn_for_run(&db, "s", "model", "第一轮", "run-1").unwrap();
    assert_eq!(msg_run_id(&db, &goal1.id).as_deref(), Some("run-1"));

    let ctx1 = enter(&db, None, "第一轮");
    let mut cp1 = AgentCheckpoint::new("s".into(), &ctx1);
    crate::agent::checkpoint::save_checkpoint(&db, &mut cp1).unwrap();

    // 运行中补充写入只入聊天表，未真实消费前 run_id 必须保持 NULL
    let supp = append_human_intervention(&db, "s", "改用深色主题").unwrap();
    assert_eq!(msg_run_id(&db, &supp.id), None);

    // 即使 run-1 在 import_live_messages 前就结束，未保存消费前仍属于未认领
    let entry = history_for_entry(&db, "s", Some(&cp1)).unwrap();
    assert_eq!(entry.consumed_user_message_ids, vec![supp.id.clone()]);
    let mut ctx2 = SandwichContext::new("SYS".into(), "第一轮".into());
    ctx2.turns_history = entry.messages;
    ctx2.conversation_cursor = entry.cursor;
    for id in entry.consumed_user_message_ids {
        ctx2.queue_claim_chat_id(id);
    }
    let mut cp2 = crate::agent::checkpoint::load_checkpoint(&db, "s").unwrap().unwrap();
    crate::agent::checkpoint::save_checkpoint_and_claim_chats(&db, &mut cp2, "run-2", &mut ctx2).unwrap();

    assert_eq!(msg_run_id(&db, &supp.id).as_deref(), Some("run-2"));
    assert!(ctx2.pending_claim_chat_ids.is_empty());

    // 已有归属的消息不得被其他轮次覆盖
    {
        let conn = db.0.lock().unwrap();
        claim_messages_on(&conn, "s", "run-3", &[supp.id.clone()]).unwrap();
    }
    assert_eq!(msg_run_id(&db, &supp.id).as_deref(), Some("run-2"));
}

#[test]
fn checkpoint_conflict_rolls_back_chat_run_id_and_preserves_unconsumed() {
    let db = db();
    begin_turn_for_run(&db, "s", "model", "初始目标", "run-1").unwrap();
    let mut ctx1 = enter(&db, None, "初始目标");
    let mut cp1 = AgentCheckpoint::new("s".into(), &ctx1);
    crate::agent::checkpoint::save_checkpoint(&db, &mut cp1).unwrap();
    let mut stale_cp = cp1.clone();

    // 模拟另一并发保存者抢先推进 checkpoint 版本
    crate::agent::checkpoint::save_checkpoint(&db, &mut cp1).unwrap();

    let supp = append_human_intervention(&db, "s", "尚未提交的补充").unwrap();
    assert_eq!(import_live_messages(&db, "s", &mut ctx1).unwrap(), 1);
    assert_eq!(ctx1.pending_claim_chat_ids, vec![supp.id.clone()]);
    // import_live_messages 本身不写库：冲突前数据库里仍无归属
    assert_eq!(msg_run_id(&db, &supp.id), None);

    let err = crate::agent::checkpoint::save_checkpoint_and_claim_chats(
        &db, &mut stale_cp, "run-stale", &mut ctx1,
    ).unwrap_err();
    assert!(err.contains("冲突") || err.contains("另一保存者"));
    assert_eq!(msg_run_id(&db, &supp.id), None);
    assert_eq!(ctx1.pending_claim_chat_ids, vec![supp.id.clone()]);

    // 从库里真实的 cp1 恢复时仍可读到该未消费补充，由真正成功的 run-2 认领
    let entry = history_for_entry(&db, "s", Some(&cp1)).unwrap();
    assert_eq!(entry.consumed_user_message_ids, vec![supp.id.clone()]);
    let mut ctx2 = SandwichContext::new("SYS".into(), "初始目标".into());
    ctx2.conversation_cursor = entry.cursor;
    for id in entry.consumed_user_message_ids {
        ctx2.queue_claim_chat_id(id);
    }
    crate::agent::checkpoint::save_checkpoint_and_claim_chats(&db, &mut cp1, "run-2", &mut ctx2).unwrap();
    assert_eq!(msg_run_id(&db, &supp.id).as_deref(), Some("run-2"));
}

#[test]
fn acknowledge_chat_claims_recovery_reply_atomically_on_save() {
    let db = db();
    begin_turn_for_run(&db, "s", "model", "主任务", "run-1").unwrap();
    let mut ctx = enter(&db, None, "主任务");
    let mut cp = AgentCheckpoint::new("s".into(), &ctx);
    crate::agent::checkpoint::save_checkpoint(&db, &mut cp).unwrap();

    let answer = append_human_intervention(&db, "s", "确认继续").unwrap();
    assert_eq!(msg_run_id(&db, &answer.id), None);
    ctx.acknowledge_chat(Some(answer.clone()));
    assert_eq!(msg_run_id(&db, &answer.id), None);

    cp.begin_planning(0, &ctx);
    crate::agent::checkpoint::save_checkpoint_and_claim_chats(&db, &mut cp, "run-1", &mut ctx).unwrap();
    assert_eq!(msg_run_id(&db, &answer.id).as_deref(), Some("run-1"));
    assert!(ctx.pending_claim_chat_ids.is_empty());
    // 已确认且已提交：后续入口恢复不会重放该回答
    assert!(history_for_entry(&db, "s", Some(&cp)).unwrap().messages.is_empty());
}

#[test]
fn human_exchange_restart_restores_card_once_and_keeps_unrelated_messages() {
    use crate::agent::human_reply::exchange::Question;
    let db = db();
    db.0.lock().unwrap().execute_batch(
        "CREATE TABLE agent_step_logs(output_id TEXT PRIMARY KEY,session_id TEXT,step_id INTEGER,raw_output TEXT,created_at TEXT);"
    ).unwrap();
    begin_turn(&db, "s", "m", "检查缓存").unwrap();
    let ctx = enter(&db, None, "检查缓存");
    let mut cp = checkpoint(&ctx);
    let q = format!("{}\n5. npm", "原始提问".repeat(280));
    cp.wait_for_human(q.clone(), &ctx);
    let form = json!({"kind":"multi_select","title":"范围","options":[{"id":"5","label":"npm"}]});
    cp.prepared_instruction = Some(
        serde_json::from_value(json!({
            "tool":"ask_human","params":{"message":q,"form":form}
        }))
        .unwrap(),
    );
    let mut cp: AgentCheckpoint = serde_json::from_value(json!(cp)).unwrap();
    append_human_intervention(&db, "s", "未消费补充").unwrap();
    let cursor = append_human_intervention(&db, "s", "选 5").unwrap();
    let mut resumed = SandwichContext::new("SYS".into(), "选 5".into());
    let question = Question::resume(&mut cp, &mut resumed, Some(&cursor)).unwrap();
    let incoming = history_for_entry(&db, "s", Some(&cp)).unwrap();
    resumed.turns_history = incoming.messages;
    resumed.conversation_cursor = incoming.cursor;
    cp.restore_task_for_entry(&mut resumed, "");
    let id = question.record(
        &db,
        "s",
        cp.step_id,
        &mut resumed,
        "恢复后的人工问答",
        "选 5",
    );
    cp.refresh_context(&resumed);
    assert!(resumed.pending_claim_chat_ids.contains(&cursor.id));
    assert_eq!(exact_count(&resumed, "未消费补充"), 1);
    let mut next = SandwichContext::new("SYS".into(), "下轮".into());
    cp.restore_context(&mut next);
    let messages = next.assemble_messages();
    let text = json!(messages).to_string();
    assert_eq!(text.matches("选 5").count(), 1);
    assert!(!text.contains("格式或执行错误"));
    let ask = messages.iter().find(|m| m.role == "assistant").unwrap();
    let action: serde_json::Value = serde_json::from_str(ask.content.as_str().unwrap()).unwrap();
    assert_eq!(action["params"], json!({"message":q,"form":form}));
    assert!(crate::agent::run_trace::get_step_output(&db, "s", &id)
        .unwrap()
        .contains(&q));
    assert!(history_for_entry(&db, "s", Some(&cp))
        .unwrap()
        .messages
        .is_empty());
    assert!(Question::resume(&mut cp, &mut next, None).is_none());
}

#[test]
fn triage_uses_prior_chat_rows_and_excludes_current_by_id() {
    let db = db();
    begin_turn(&db, "s", "m", "最早的消息").unwrap();
    complete_turn(&db, "s", "m", "正式回答一").unwrap();
    append_human_intervention(&db, "s", "同样的要求").unwrap();
    complete_turn(&db, "s", "m", &"甲".repeat(900)).unwrap();
    append_human_intervention(&db, "s", "补充").unwrap();
    begin_turn(&db, "other", "m", "无关会话").unwrap();
    let current = begin_turn_for_run(&db, "s", "m", "同样的要求", "run").unwrap();
    append_human_intervention(&db, "s", "晚到消息").unwrap();
    let history = triage_history(&db, "s", &current).unwrap();
    assert_eq!(history,format!("assistant: 正式回答一\n---\nuser: 同样的要求\n---\nassistant: {}…（节选）\n---\nuser: 补充","甲".repeat(800)));
    assert!(triage_history(&db, "other", &current).unwrap().is_empty());
}

#[test]
fn changed_goal_is_labeled_once_without_rewriting_the_starting_prefix() {
    let db = db();
    begin_turn(&db, "s", "m", "早上好").unwrap();
    let mut original = enter(&db, None, "早上好");
    original.add_host_feedback("固定起点");
    let before = original.assemble_messages();
    let cp = checkpoint(&original);
    complete_turn(&db, "s", "m", "早").unwrap();
    let current = begin_turn_for_run(&db, "s", "m", "只查磁盘", "r2").unwrap();
    let mut incoming = history_for_entry(&db, "s", Some(&cp)).unwrap();
    incoming.mark_new_goal(&current);
    let mut next = SandwichContext::new("SYS".into(), "只查磁盘".into());
    next.turns_history = incoming.messages;
    cp.data.inherit_filling_into(&mut next);
    let after = next.assemble_messages();
    assert_eq!(json!(&before[..3]), json!(&after[..3]));
    assert_eq!(exact_count(&next, "【本轮用户目标】\n只查磁盘"), 1);
    assert_eq!(json!(after).to_string().matches("只查磁盘").count(), 1);
    assert!(json!(after)
        .to_string()
        .contains("顶部【任务目标】为历史起点"));
    next.turns_history.clear();
    assert!(json!(next.assemble_messages())
        .to_string()
        .contains("只查磁盘"));
}

#[test]
fn archive_promotes_long_opening_once_across_checkpoint_and_budget_change() {
    let db = db();
    let system = "s".repeat(8400);
    begin_turn(&db, "s", "m", "早上好").unwrap();
    let mut prior = enter(&db, None, "早上好");
    prior.system_prompt = system.clone();
    for i in 0..20 {
        prior.turns_history.push(ChatMessage {
            role: "assistant".into(), content: json!(format!("第{i}步 {}", "x".repeat(2000))),
        });
    }
    let cp = checkpoint(&prior);
    let goal = format!("这次只要列表{}", "很长的内容".repeat(2550));
    let current = begin_turn_for_run(&db, "s", "m", &goal, "r2").unwrap();
    let mut incoming = history_for_entry(&db, "s", Some(&cp)).unwrap();
    incoming.mark_new_goal(&current);
    let mut next = SandwichContext::new(system.clone(), goal.clone());
    next.turns_history = incoming.messages;
    next.conversation_cursor = incoming.cursor;
    cp.data.inherit_filling_into(&mut next);
    assert_eq!(next.user_goal, "早上好");
    assert_eq!(json!(next.assemble_messages()).to_string().matches(&goal).count(), 1);

    // 恢复后才触发归档，保持原消息 ID，并用更新后的前缀核算预算。
    let mut resumed = SandwichContext::new(system.clone(), goal.clone());
    resumed.route_limits = vec![(32_000, 8192)];
    checkpoint(&next).restore_context(&mut resumed);
    assert_eq!(resumed.user_goal, goal);
    assert!(resumed.history_estimated_tokens() <= resumed.current_budget().max_allowed_history_tokens);
    let mut again = SandwichContext::new(system, goal.clone());
    again.route_limits = resumed.route_limits.clone();
    checkpoint(&resumed).restore_context(&mut again);
    let prompt = json!(again.assemble_messages()).to_string();
    assert_eq!(prompt.matches(&goal).count(), 1);
    assert!(!prompt.contains("顶部【任务目标】为历史起点"));
    assert_eq!(again.conversation_cursor, Some(current));
    assert!(history_for_entry(&db, "s", Some(&checkpoint(&again))).unwrap().messages.is_empty());

    // A short live correction must not copy the promoted long goal back into the tail.
    append_human_intervention(&db, "s", "列表按时间倒排").unwrap();
    assert_eq!(import_live_messages(&db, "s", &mut again).unwrap(), 1);
    let corrected = json!(again.assemble_messages()).to_string();
    assert_eq!(corrected.matches(&goal).count(), 1);
    assert_eq!(corrected.matches("列表按时间倒排").count(), 1);
    assert!(again.current_budget().tail_state_tokens < 2000);
    let mut missing = again.clone();
    missing.turns_history.clear();
    assert!(json!(missing.assemble_messages()).to_string().contains("列表按时间倒排"));
}

#[test]
fn archive_folds_only_recorded_live_goal_events() {
    let db = db();
    begin_turn(&db, "s", "m", "原始目标").unwrap();
    let mut ctx = enter(&db, None, "原始目标");
    for _ in 0..60 {
        ctx.turns_history.push(ChatMessage { role:"assistant".into(), content:json!("x".repeat(1600)) });
    }
    // 同文的历史发言是独立事实，不应被按正文内容移除。
    ctx.turns_history.push(ChatMessage { role:"user".into(), content:json!("蓝色") });
    append_human_intervention(&db, "s", "蓝色").unwrap();
    append_human_intervention(&db, "s", "保留导出").unwrap();
    assert_eq!(import_live_messages(&db, "s", &mut ctx).unwrap(), 2);
    let visible = json!(ctx.assemble_messages()).to_string();
    assert_eq!(visible.matches("蓝色").count(), 2);
    assert_eq!(visible.matches("保留导出").count(), 1);
    ctx.route_limits = vec![(32_000, 8192)];
    ctx.maybe_compact_history();
    assert!(ctx.user_goal.ends_with("保留导出"));
    assert_eq!(exact_count(&ctx, "蓝色"), 1);
    assert_eq!(exact_count(&ctx, "保留导出"), 0);
    assert_eq!(json!(ctx.assemble_messages()).to_string().matches("保留导出").count(), 1);
    assert!(ctx.goal_history_slots.is_empty());
}

#[test]
fn unchanged_stage_notice_survives_resume_and_reappears_after_compaction() {
    let mut ctx = SandwichContext::new("sys".into(), "goal".into());
    let mut settings = crate::agent::stage_settings::StageSettings::default();
    ctx.stage_notice = Some(settings.prompt());
    ctx.ensure_rule_events();
    ctx.add_host_feedback("其他提示");
    let before = json!(ctx.turns_history);
    let cp = checkpoint(&ctx);
    cp.restore_context(&mut ctx);
    ctx.ensure_rule_events();
    assert_eq!(before, json!(ctx.turns_history));
    for value in [Some(false), None] {
        settings.stage_review = value;
        ctx.stage_notice = Some(settings.prompt());
        ctx.ensure_rule_events();
        ctx.ensure_rule_events();
    }
    assert_eq!(
        json!(ctx.turns_history)
            .to_string()
            .matches("宿主固定环节配置")
            .count(),
        3
    );
    ctx.turns_history.clear();
    ctx.ensure_rule_events();
    assert_eq!(ctx.turns_history.len(), 1);
}
