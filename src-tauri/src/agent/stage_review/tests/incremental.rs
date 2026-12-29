use super::*;
use std::fs;

fn seed_workspace(dir: &Path) -> String {
    fs::create_dir_all(dir).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "core.hooksPath=/dev/null"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    git(&["init", "-q"]);
    for name in ["a.rs", "m.rs", "z.rs"] {
        fs::write(dir.join(name), "const STATE: i32 = 0;\n").unwrap();
    }
    git(&["add", "--", "."]);
    git(&["commit", "-qm", "seed"]);
    (0..1600).map(|i| format!("const OLD_PART_{i:04}: usize = {i:04};\n")).collect()
}

#[test]
fn new_edit_survives_both_diff_limits_in_either_path_order() {
    for name in ["a.rs", "z.rs"] {
        let (root, db) = mk_db("incremental");
        let dir = root.join("project");
        let old = seed_workspace(&dir);
        fs::write(dir.join("m.rs"), old).unwrap();
        let mut c = SandwichContext::new("sys".into(), "goal".into());
        c.record_side_effect_with_paths(1, "local_file".into(), "edit".into(), vec!["m.rs".into()]);
        let mut cp = AgentCheckpoint::new("owner".into(), &c);
        cp.stage_review_budget_used = 1;
        cp.stage_review_baseline_side_effects = 1;
        fs::write(dir.join(name), "const FRESH_DELIVERY_713: i32 = 9;\n").unwrap();
        c.record_side_effect_with_paths(2, "local_file".into(), "edit".into(), vec![name.into()]);
        let text = prepare_stage_evidence(&cp, &c, &db, &dir, "owner").render(None);
        fs::remove_dir_all(root).unwrap();
        assert!(text.chars().count() <= 6000 && text.contains(name));
        assert!(text.contains("FRESH_DELIVERY_713"), "{name} path present, new line absent");
    }
}

#[tokio::test]
async fn actual_requests_compare_dispatch_time_inputs_after_receipt_commit_and_restore() {
    use crate::agent::{
        checkpoint, child_receipt::ReceiptEnv, child_reviewer::retirement_tests::MockReviewer,
        reviewer_gatekeeper::GitBaseline,
    };
    let mock = MockReviewer::new(vec![json!({"findings":[],"confidence":"confirmed",
        "evidence_refs":[],"missing_evidence":[],"cve_refs":[],
        "scorecard":{"correctness":90,"risk":90,"style":90,"test_coverage":null,"null_reason":"未运行"}})])
    .await;
    let dir = mock.root.join("project");
    let old = seed_workspace(&dir);
    let mut c = SandwichContext::new("sys".into(), "goal".into());
    let mut cp = AgentCheckpoint::new("sid".into(), &c);
    cp.stages.stage_review = Some(true);
    cp.task_git_baseline = Some(GitBaseline::capture(&dir));
    let run = cp.run_id.clone();
    let mut routing = default_routing();
    crate::agent::execution::runtime::bind_primary_model(&mut routing, "mock");
    let (_tx, rx) = watch::channel(0);
    let inst: AgentInstruction =
        serde_json::from_value(json!({"tool":"request_stage_review","params":{"question":"检查接口"}}))
            .unwrap();
    fs::write(dir.join("m.rs"), &old).unwrap();
    c.record_side_effect_with_paths(1, "local_file".into(), "edit".into(), vec!["m.rs".into()]);
    cp.step_id = 2;
    let ids = dispatch(None, &mock.db, &run, "sid", &dir, &mut cp, &c, &routing, 2, &inst, rx.clone())
        .await
        .unwrap();
    let probe = "FRESH_MIDDLE_LINE";
    fs::write(dir.join("m.rs"), old.replace("OLD_PART_0800", probe)).unwrap();
    c.record_side_effect_with_paths(3, "local_file".into(), "edit".into(), vec!["m.rs".into()]);
    let (status, result) = mock.wait_terminal(&ids[0]).await;
    assert_eq!(status, "succeeded", "{result}");
    let env = ReceiptEnv {
        app: None,
        db: &mock.db,
        parent_run_id: &run,
        session_id: "sid",
        workspace_dir: &dir,
        interrupt_rx: rx.clone(),
        reviewer_backup_model: "",
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), wait::collect(&env, &mut cp, &mut c, ids))
        .await
        .unwrap()
        .unwrap();
    let mut restored = checkpoint::load_checkpoint(&mock.db, "sid").unwrap().unwrap();
    let stored = serde_json::to_string(&restored.stage_review_input).unwrap();
    assert!(!stored.contains("OLD_PART_") && stored.len() < 10_000);
    restored.step_id = 4;
    let next =
        dispatch(None, &mock.db, &run, "sid", &dir, &mut restored, &c, &routing, 4, &inst, rx).await.unwrap();
    let (status, result) = mock.wait_terminal(&next[0]).await;
    assert_eq!(status, "succeeded", "{result}");
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(!requests[0]["messages"].to_string().contains(probe));
    let second = requests[1]["messages"].to_string();
    assert!(second.contains("对照最近一次收齐有效回执的派发材料"));
    assert!(second.contains(probe), "same-file edit after dispatch was not in the next actual request");
    assert!(second.contains("step 3") && second.contains("当前累计变更"));
}

fn stage(
    cp: &mut AgentCheckpoint,
    db: &DbState,
    c: &SandwichContext,
    dir: &Path,
    batch: &str,
    launched: usize,
    expected: usize,
) {
    let prepared = prepare_stage_evidence(cp, c, db, dir, &cp.run_id);
    cp.stage_review_batch_id = Some(batch.into());
    cp.stage_review_baseline_side_effects = c.side_effects.len() as u32;
    prepared.materials.input.register(cp, launched, expected);
}

fn accepted(db: &DbState, cp: &mut AgentCheckpoint, run: &str, task: &str, attempt: u32) {
    let receipt = owned_stage_receipt(db, cp, run, task, attempt, false, json!([]), &[]);
    db.0.lock()
        .unwrap()
        .execute(
            "UPDATE agent_child_runs SET batch_id=?1,applied_at=consumed_at WHERE id=?2",
            rusqlite::params![cp.stage_review_batch_id, run],
        )
        .unwrap();
    apply_stage_receipt(cp, db, &receipt, None);
}

#[test]
fn incomplete_panels_keep_last_good_version_until_an_applied_backup() {
    let (root, db) = mk_db("panel");
    let dir = root.join("project");
    let old = seed_workspace(&dir);
    fs::write(dir.join("m.rs"), &old).unwrap();
    let mut c = SandwichContext::new("sys".into(), "goal".into());
    let mut cp = AgentCheckpoint::new("owner".into(), &c);
    c.record_side_effect_with_paths(1, "local_file".into(), "edit".into(), vec!["m.rs".into()]);
    stage(&mut cp, &db, &c, &dir, "one", 1, 1);
    accepted(&db, &mut cp, "first", "panel-a", 1);
    fs::write(dir.join("m.rs"), old.replace("OLD_PART_0800", "PENDING_DURING_FAILURE")).unwrap();
    c.record_side_effect_with_paths(2, "local_file".into(), "edit".into(), vec!["m.rs".into()]);
    stage(&mut cp, &db, &c, &dir, "partial-start", 1, 2);
    accepted(&db, &mut cp, "partial", "panel-b", 1);
    let check = |cp: &AgentCheckpoint| {
        let prepared = prepare_stage_evidence(cp, &c, &db, &dir, "owner");
        assert!(prepared.materials.changes.contains("PENDING_DURING_FAILURE"));
        assert!(prepared.materials.changes.contains("上批缺少"));
        assert!(prepared.materials.ledger.contains("step 2"));
    };
    check(&cp);
    stage(&mut cp, &db, &c, &dir, "two", 2, 2);
    accepted(&db, &mut cp, "second", "panel-a", 1);
    seed_stage_run(&db, "owner", "two", "panel-b", "stage_review", "failed", true);
    db.0.lock()
        .unwrap()
        .execute("UPDATE agent_child_runs SET applied_at=consumed_at WHERE id='panel-b'", [])
        .unwrap();
    check(&cp);
    accepted(&db, &mut cp, "backup", "panel-b", 2);
    db.0.lock()
        .unwrap()
        .execute("UPDATE agent_child_runs SET applied_at=NULL WHERE id='backup'", [])
        .unwrap();
    check(&cp);
    db.0.lock()
        .unwrap()
        .execute("UPDATE agent_child_runs SET applied_at=consumed_at WHERE id='backup'", [])
        .unwrap();
    let latest = prepare_stage_evidence(&cp, &c, &db, &dir, "owner");
    assert!(!latest.materials.changes.contains("PENDING_DURING_FAILURE"));
    assert!(latest.materials.ledger.contains("0 个不同路径"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn omitted_paths_remain_candidates_and_fresh_edits_lead() {
    let (root, db) = mk_db("omitted");
    let dir = root.join("project");
    seed_workspace(&dir);
    let mut c = SandwichContext::new("sys".into(), "goal".into());
    let mut cp = AgentCheckpoint::new("owner".into(), &c);
    for i in 0..9 {
        fs::write(dir.join(format!("file-{i}.rs")), format!("// old {i}")).unwrap();
    }
    let initial = prepare_stage_evidence(&cp, &c, &db, &dir, "owner").materials;
    assert!(initial.changes.contains("未列出 3 项") && !initial.changes.contains("file-8.rs"));
    cp.stage_review_batch_id = Some("initial".into());
    initial.input.register(&mut cp, 1, 1);
    accepted(&db, &mut cp, "first", "panel-a", 1);
    fs::write(dir.join("z.rs"), "NEWEST_CHANGE\n").unwrap();
    c.record_side_effect_with_paths(
        3,
        "local_file".into(),
        "edit".into(),
        vec![dir.join("z.rs").to_string_lossy().into_owned()],
    );
    let current = prepare_stage_evidence(&cp, &c, &db, &dir, "owner").materials.changes;
    assert!(current.find("NEWEST_CHANGE").unwrap() < current.find("file-8.rs").unwrap(), "{current}");
    assert!(!current.contains("file-0.rs"), "{current}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unresolved_previous_members_survive_new_batch_and_crowded_packet() {
    let (root, db) = mk_db("older-findings");
    let dir = root.join("project");
    let old = seed_workspace(&dir);
    fs::write(dir.join("m.rs"), old).unwrap();
    let mut c = SandwichContext::new("sys".into(), "goal".into());
    c.todo_list.push(TodoItem {
        id: 1,
        description: "阶段目标".repeat(3000),
        status: "pending".into(),
        evidence_output_id: None,
    });
    let mut cp = AgentCheckpoint::new("owner".into(), &c);
    cp.stage_review_batch_id = Some("owned-stage".into());
    for (id, task, attempt, withdrawn) in
        [("first-a", "A", 1, false), ("first-b", "B", 1, false), ("later-a", "A", 2, true)]
    {
        let findings = if withdrawn {
            json!([])
        } else {
            json!([{"id":"F1","severity":"blocking","finality":"regardless","why":format!("KEEP_{task}")},
                {"id":"F2","severity":"blocking","finality":"final_only","why":format!("FINAL_{task}")}])
        };
        let r = owned_stage_receipt(
            &db,
            &cp,
            id,
            task,
            attempt,
            withdrawn,
            findings,
            if withdrawn { &["F1", "F2"] } else { &[] },
        );
        apply_stage_receipt(&mut cp, &db, &r, None);
    }
    let followup = owned_stage_receipt(
        &db,
        &cp,
        "later-b",
        "B",
        2,
        true,
        json!([{"id":"F3","severity":"suggestion","why":"other feedback"}]),
        &[],
    );
    apply_stage_receipt(&mut cp, &db, &followup, None);
    let index = cp.stage_recheck_index();
    assert!(index.contains("first-b") && !index.contains("later-b"), "{index}");
    cp.stage_review_batch_id = Some("another".into());
    fs::write(dir.join("z.rs"), "LATEST_LINE\n").unwrap();
    c.record_side_effect_with_paths(4, "local_file".into(), "edit".into(), vec!["z.rs".into()]);
    let mut prepared = prepare_stage_evidence(&cp, &c, &db, &dir, "owner");
    prepared.extras.extend(["回执目录".repeat(5000), "output_id=receipt".into(), "补充材料".repeat(5000)]);
    let text = prepared.render(Some(&"专项关注".repeat(3000)));
    assert!(text.chars().count() <= 6000);
    for marker in [
        "KEEP_B",
        "first-b",
        "FINAL_B",
        "阶段目标",
        "LATEST_LINE",
        "output_id=receipt",
        "专项关注",
        "当前累计变更",
        "前段截断",
    ] {
        assert!(text.contains(marker), "missing {marker}");
    }
    assert!(!text.contains("KEEP_A") && !text.contains("FINAL_A"));
    assert_eq!(cp.stage_review_blockers_open, 1);
    assert_eq!(cp.stage_review_final_only.len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn task_start_filters_existing_changes_and_ledger_does_not_grant_new_reads() {
    use crate::agent::reviewer_gatekeeper::GitBaseline;
    let (root, db) = mk_db("preexisting");
    let dir = root.join("project");
    seed_workspace(&dir);
    fs::write(dir.join("a.rs"), "PRE_EXISTING_USER_EDIT\n").unwrap();
    fs::write(root.join("outside"), "OUTSIDE_PROBE\n").unwrap();
    let mut c = SandwichContext::new("sys".into(), "goal".into());
    let mut cp = AgentCheckpoint::new("owner".into(), &c);
    let base = GitBaseline::capture_at_run_start(&dir);
    cp.task_git_baseline = Some(base.clone());
    fs::write(dir.join("新增 文件.rs"), "本轮新文件内容\n").unwrap();
    fs::remove_file(dir.join("z.rs")).unwrap();
    c.record_side_effect_with_paths(
        1,
        "local_file".into(),
        "edit".into(),
        vec!["../outside".into(), "z.rs".into(), "新增 文件.rs".into()],
    );
    let before = base.collect_git_diff(&dir).unwrap();
    let prepared = prepare_stage_evidence(&cp, &c, &db, &dir, "owner");
    assert_eq!(prepared.materials.diff, before.0);
    assert_eq!(base.collect_git_diff(&dir).unwrap(), before);
    let text = prepared.render(None);
    assert!(!text.contains("PRE_EXISTING_USER_EDIT") && !text.contains("OUTSIDE_PROBE"));
    assert!(text.contains("本轮新文件内容") && text.contains("-const STATE: i32 = 0;"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn paged_diff_reaches_beyond_25k_and_reports_changed_versions() {
    use crate::agent::reviewer_gatekeeper::GitBaseline;
    use serde_json::Value;
    let (root, _db) = mk_db("paged");
    let dir = root.join("project");
    let old = seed_workspace(&dir).replace("PART", "片段🐧");
    let base = GitBaseline::capture(&dir);
    fs::write(dir.join("m.rs"), &old).unwrap();
    fs::write(dir.join("z.rs"), "LAST_CHANGE_IN_DIFF\n").unwrap();
    let (capped, hash) = base.collect_git_diff(&dir).unwrap();
    assert!(!capped.contains("LAST_CHANGE_IN_DIFF") && capped.contains("已安全截断"));
    assert!(base.git_diff_page(&dir, &json!({})).unwrap().is_none());
    let read = |args| -> Value { serde_json::from_str(&base.reviewer_diff_text(&dir, &args)).unwrap() };
    let mut offset = 0;
    let mut content = String::new();
    loop {
        let page = read(json!({"offset":offset,"limit":5000,"diff_hash":hash}));
        assert_eq!(page["diff_hash"], hash);
        assert_eq!(page["version_changed"], false);
        content.push_str(page["content"].as_str().unwrap());
        let Some(next) = page["next_offset"].as_u64() else { break };
        assert_eq!(next, offset + 5000);
        offset = next;
    }
    assert_eq!(
        content.chars().take(25000).collect::<String>(),
        capped.chars().take(25000).collect::<String>()
    );
    assert!(content.contains("LAST_CHANGE_IN_DIFF") && content.contains("OLD_片段🐧_1599"));
    fs::write(dir.join("z.rs"), "CHANGED_AGAIN\n").unwrap();
    let page = read(json!({"params":{"offset":1,"diff_hash":hash}}));
    assert_eq!(page["version_changed"], true);
    assert!(page["notice"].as_str().unwrap().contains("不能与前页拼接"));
    for bad in [
        json!({"limit":0}),
        json!({"offset":-1}),
        json!({"offset":"0"}),
        json!({"limit":6001}),
        json!({"diff_hash":false}),
    ] {
        assert!(base.git_diff_page(&dir, &bad).is_err());
    }
    let fallback = crate::agent::review_tools::execute(
        &dir,
        None,
        None,
        "git_diff",
        &json!({"offset":25000,"limit":25}),
    )
    .unwrap();
    let page: Value = serde_json::from_str(&fallback).unwrap();
    assert_eq!(page["next_offset"], 25025);
    let nested = dir.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("inside.rs"), "WORKSPACE_ONLY\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "--", "nested/inside.rs"])
        .current_dir(&dir)
        .status()
        .unwrap()
        .success());
    let nested_page =
        crate::agent::review_tools::execute(&nested, None, None, "git_diff", &json!({"offset":0})).unwrap();
    assert!(nested_page.contains("WORKSPACE_ONLY") && !nested_page.contains("OLD_片段"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unchanged_old_diff_stops_filling_the_packet_with_repeated_lines() {
    for name in ["a.rs", "z.rs"] {
        let (root, db) = mk_db("incremental-budget");
        let dir = root.join("project");
        let old = seed_workspace(&dir);
        let mut c = SandwichContext::new("sys".into(), "goal".into());
        let mut cp = AgentCheckpoint::new("owner".into(), &c);
        cp.task_git_baseline = Some(crate::agent::reviewer_gatekeeper::GitBaseline::capture(&dir));
        fs::write(dir.join("m.rs"), old).unwrap();
        c.record_side_effect_with_paths(1, "local_file".into(), "edit".into(), vec!["m.rs".into()]);
        let first = prepare_stage_evidence(&cp, &c, &db, &dir, "owner");
        let first_len = first.render(None).chars().count();
        cp.stage_review_batch_id = Some("first".into());
        first.materials.input.register(&mut cp, 1, 1);
        accepted(&db, &mut cp, "first-a", "A", 1);
        fs::write(dir.join(name), "const FRESH_DELIVERY_713: i32 = 9;\n").unwrap();
        c.record_side_effect_with_paths(2, "local_file".into(), "edit".into(), vec![name.into()]);
        let next = prepare_stage_evidence(&cp, &c, &db, &dir, "owner");
        let text = next.render(None);
        assert!(
            text.contains("FRESH_DELIVERY_713") && text.contains("当前累计变更") && text.contains("git_diff")
        );
        assert!(
            text.chars().count() < first_len / 2,
            "{name} before={first_len} now={}",
            text.chars().count()
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn exact_block_append_without_ledger_and_revert_after_old_checkpoint() {
    let (root, db) = mk_db("chunk-boundary");
    let dir = root.join("project");
    seed_workspace(&dir);
    let path = dir.join("新文件.txt");
    let original = "a".repeat(4096);
    fs::write(&path, &original).unwrap();
    let c = SandwichContext::new("sys".into(), "goal".into());
    let mut cp = AgentCheckpoint::new("owner".into(), &c);
    stage(&mut cp, &db, &c, &dir, "base", 1, 1);
    accepted(&db, &mut cp, "initial", "review", 1);
    fs::write(&path, format!("{original}追加行标记\n")).unwrap();
    let next = prepare_stage_evidence(&cp, &c, &db, &dir, "owner");
    assert!(next.materials.changes.contains("追加行标记"));
    assert!(!next.materials.compact_diff);
    fs::remove_file(path).unwrap();
    let reverted = prepare_stage_evidence(&cp, &c, &db, &dir, "owner");
    assert!(
        reverted.materials.changes.contains("新文件.txt") && reverted.materials.changes.contains("未列出")
    );
    let mut raw = serde_json::to_value(cp).unwrap();
    raw.as_object_mut().unwrap().remove("stage_review_input");
    let legacy: AgentCheckpoint = serde_json::from_value(raw).unwrap();
    let next = prepare_stage_evidence(&legacy, &c, &db, &dir, "owner");
    assert!(next.materials.changes.contains("上批缺少") && !next.materials.compact_diff);
    fs::remove_dir_all(root).unwrap();
}
