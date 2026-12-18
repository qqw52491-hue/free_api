//! Read-only projection of session-scoped persisted steps. No second ledger to synchronise.
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn short(s: &str, n: usize) -> String {
    let mut chars = s.chars();
    let mut text: String = chars.by_ref().take(n).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}
#[derive(Default)]
struct Hints {
    paths: BTreeSet<String>,
    git: BTreeSet<String>,
    shell: bool,
    write: bool,
}
impl Hints {
    fn collect(&mut self, tool: &str, action: &str, p: &Value) {
        if tool == "local_file"
            && matches!(
                action,
                "edit"
                    | "multi_edit"
                    | "write"
                    | "append"
                    | "delete"
                    | "move"
                    | "rename"
                    | "create"
                    | "mkdir"
                    | "copy"
                    | "remove"
            )
        {
            self.write = true;
            for k in [
                "path",
                "source",
                "destination",
                "from",
                "to",
                "new_path",
                "target",
            ] {
                if let Some(v) = p[k].as_str() {
                    self.paths.insert(v.into());
                }
            }
        }
        if tool == "local_shell" {
            self.shell = true;
            let cmd = p["command"].as_str().or_else(|| p.as_str()).unwrap_or("");
            for part in cmd.split([';', '|', '&', '\n']) {
                let mut words = part.split_whitespace();
                if words.any(|w| matches!(w, "git" | "git.exe")) {
                    if let Some(v) = words.find(|v| {
                        matches!(
                            *v,
                            "commit"
                                | "push"
                                | "merge"
                                | "restore"
                                | "revert"
                                | "reset"
                                | "checkout"
                                | "switch"
                                | "rebase"
                                | "cherry-pick"
                                | "stash"
                                | "apply"
                                | "add"
                                | "pull"
                                | "rm"
                                | "mv"
                                | "branch"
                                | "worktree"
                        )
                    }) {
                        self.git.insert(v.to_owned());
                    }
                }
            }
        }
        if matches!(tool, "parallel" | "pipeline" | "sequence") {
            for k in ["commands", "parallel", "sequence", "branches", "steps"] {
                for sub in p[k].as_array().into_iter().flatten() {
                    let args = sub
                        .get("params")
                        .or_else(|| sub.get("command"))
                        .unwrap_or(sub);
                    self.collect(
                        sub["tool"].as_str().unwrap_or(""),
                        sub["action"]
                            .as_str()
                            .or_else(|| args["action"].as_str())
                            .unwrap_or(""),
                        args,
                    );
                }
            }
        }
    }
}

pub fn query(conn: &Connection, session: &str, p: &Value, limit: usize) -> Result<Value, String> {
    let offset = p["offset"].as_u64().unwrap_or_default() as usize;
    let search = p["query"].as_str().unwrap_or("").to_lowercase();
    let all_shell = p["include_shell"].as_bool() == Some(true);
    // seq is local to a run. Legacy traces are used only if no incremental rows exist.
    let mut stmt = conn
        .prepare(
            "WITH steps AS (
      SELECT t.id, t.started_at,t.goal,r.seq,r.step_json FROM agent_run_traces t
      JOIN agent_run_steps r ON r.run_id=t.id WHERE t.session_id=?1 AND (?2 IS NULL OR t.id=?2)
      UNION ALL
      SELECT t.id,t.started_at,t.goal,j.key,j.value FROM agent_run_traces t,
        json_each(CASE WHEN json_valid(t.steps_json) THEN t.steps_json ELSE '[]' END) j
      WHERE t.session_id=?1 AND (?2 IS NULL OR t.id=?2)
        AND NOT EXISTS(SELECT 1 FROM agent_run_steps r WHERE r.run_id=t.id))
      SELECT id,started_at,goal,seq,step_json FROM steps ORDER BY started_at,id,seq",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(rusqlite::params![session, p["run_id"].as_str()])
        .map_err(|e| e.to_string())?;
    let mut events = vec![];
    let mut matched = 0;
    let mut more = false;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let step: Value = serde_json::from_str(
            row.get_ref(4)
                .map_err(|e| e.to_string())?
                .as_str()
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let tool = step["tool"].as_str().unwrap_or("");
        let args = step.get("params").unwrap_or(&step["command"]);
        let action = step["action"]
            .as_str()
            .or_else(|| args["action"].as_str())
            .unwrap_or("");
        let mut hints = Hints::default();
        hints.collect(tool, action, args);
        let records = step["change_records"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        for rec in records {
            for path in rec["affected_paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                hints.paths.insert(path.to_string());
            }
        }
        if records.is_empty()
            && step["reported_change"].is_null()
            && !hints.write
            && hints.git.is_empty()
            && !(hints.shell && all_shell)
        {
            continue;
        }
        let goal = row.get::<_, String>(2).map_err(|e| e.to_string())?;
        let git_lines: Vec<_> = if hints.git.is_empty() {
            vec![]
        } else {
            step["output"]
                .as_str()
                .unwrap_or("")
                .lines()
                .filter(|l| {
                    let l = l.trim();
                    (l.starts_with('[')
                        && l.split_whitespace().nth(1).is_some_and(|h| {
                            h.ends_with(']')
                                && h.len() >= 8
                                && h.trim_end_matches(']')
                                    .chars()
                                    .all(|c| c.is_ascii_hexdigit())
                        }))
                        || (l.contains(" -> ") && !l.contains("://") && !l.starts_with('$'))
                        || l.starts_with("## ")
                })
                .map(|l| short(l, 160))
                .take(4)
                .collect()
        };
        let event = json!({"run_id":row.get::<_,String>(0).map_err(|e|e.to_string())?,
            "seq":row.get::<_,i64>(3).map_err(|e|e.to_string())?,"step_id":step["id"],
            "time":step["timestamp"],"started_at":row.get::<_,String>(1).map_err(|e|e.to_string())?,
            "goal":short(&goal,160),"tool":tool,"action":action,"status":step["status"],
            "description":short(step["description"].as_str().unwrap_or(""),160),
            "paths":hints.paths,"registered":!records.is_empty(),"git_candidates":hints.git,
            "git_excerpts":git_lines,"output_id":step["output_id"],"prior_shell_report":step["reported_change"]});
        if !search.is_empty()
            && !event.to_string().to_lowercase().contains(&search)
            && !goal.to_lowercase().contains(&search)
        {
            continue;
        }
        matched += 1;
        if matched <= offset {
            continue;
        }
        if events.len() == limit {
            more = true;
            break;
        }
        events.push(event);
    }
    Ok(
        json!({"events":events,"next_offset":more.then_some(offset+events.len()),
        "scope":"本会话主执行步骤，按时间正序。登记、文件操作和 Git 命令仅作线索，可能含失败、部分执行、后续撤销。未登记脚本可加 include_shell。按 output_id 核对原回执及当前仓库状态。"}),
    )
}

#[test]
fn session_steps_survive_archive_and_keep_distinct_receipts() {
    use std::sync::{Arc, Mutex};
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE agent_run_traces(id TEXT,session_id TEXT,goal TEXT,started_at TEXT,steps_json TEXT);
    CREATE TABLE agent_run_steps(run_id TEXT,seq INTEGER,step_json TEXT);
    INSERT INTO agent_run_traces VALUES ('a','s','first','1','[]'),('b','s','next','2','[]'),('c','other','secret','3','[]');").unwrap();
    let write = json!({"tool":"local_file","action":"multi_edit","params":{"path":"a.js"},"output_id":"o1","status":"succeeded","id":1});
    conn.execute(
        "UPDATE agent_run_traces SET steps_json=? WHERE id IN ('a','c')",
        [json!([write]).to_string()],
    )
    .unwrap();
    let git = json!({"tool":"local_shell","params":{"command":"git push origin feature"},"output_id":"o2","status":"failed","id":1,"output":"feature -> feature"});
    conn.execute(
        "INSERT INTO agent_run_steps VALUES('b',0,?)",
        [git.to_string()],
    )
    .unwrap();
    let db = crate::db::DbState(Arc::new(Mutex::new(conn)));
    let read = |args: Value| {
        let reply = crate::agent::task_store::dispatch(&db, "s", "change_history", &args);
        assert!(reply.success, "{}", reply.stderr);
        serde_json::from_str::<Value>(&reply.stdout).unwrap()
    };
    let first = read(json!({"limit":1}));
    assert_eq!(first["events"][0]["paths"][0], "a.js");
    let next = read(json!({"offset":first["next_offset"]}));
    assert_eq!(next["events"].as_array().unwrap().len(), 1);
    assert_eq!(next["events"][0]["status"], "failed");
    assert_eq!(
        read(json!({"query":"push"}))["events"][0]["output_id"],
        "o2"
    );
    assert_eq!(read(json!({"run_id":"c"}))["events"], json!([]));
}
