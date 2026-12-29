//! Session-scoped, read-only lookup. No new durable copies or automatic context injection.
use super::{DbState, DEFAULT_STEP_OUTPUT_PAGE_CHARS, MAX_STEP_OUTPUT_PAGE_CHARS};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashSet;

mod links;

const SOURCES: [&str; 7] = [
    "chat", "change", "evidence", "output", "group", "task", "memory",
];

pub(super) fn excerpt(text: &str, needle: &str) -> String {
    let start = if needle.is_empty() {
        0
    } else {
        let lower = text.to_lowercase();
        lower
            .find(needle)
            .map(|i| lower[..i].chars().count().saturating_sub(42))
            .unwrap_or(0)
    };
    let mut chars = text.chars().skip(start);
    let mut s = if start == 0 {
        String::new()
    } else {
        "…".into()
    };
    s.extend(chars.by_ref().take(148));
    if chars.next().is_some() {
        s.push('…');
    }
    s
}

fn lookup(
    conn: &Connection,
    session: &str,
    source: &str,
    q: &str,
    take: usize,
    p: &Value,
) -> Result<Vec<Value>, String> {
    if source == "change" {
        let args = json!({"query":q,"include_shell":p["include_shell"]});
        let mut data = crate::agent::change_history::query(conn, session, &args, take)?;
        let mut hits = Vec::new();
        for row in data["events"].as_array_mut().into_iter().flatten() {
            let run = row["run_id"].as_str().unwrap_or_default();
            let reference = match row["output_id"]
                .as_str()
                .filter(|s| !s.is_empty() && *s != "unknown_output_id")
            {
                Some(id) => format!("output:{id}"),
                None => format!("task:{run}"),
            };
            let text = format!(
                "{} {} {} {} {} {}",
                row["tool"].as_str().unwrap_or(""),
                row["action"].as_str().unwrap_or(""),
                row["paths"],
                row["git_candidates"],
                row["git_excerpts"],
                row["description"].as_str().unwrap_or("")
            );
            hits.push(json!({"source":"change","ref":reference,"task_ref":format!("task:{run}"),
                "seq":row["seq"],"status":row["status"],"time":row["time"],"preview":excerpt(&text,q)}));
        }
        return Ok(hits);
    }
    if source == "evidence" {
        let mut stmt=conn.prepare("SELECT id,created_at,data_json FROM agent_verification_evidence WHERE session_id=?1 ORDER BY created_at DESC,id DESC").map_err(|e|e.to_string())?;
        let mut rows = stmt.query([session]).map_err(|e| e.to_string())?;
        let mut hits = Vec::new();
        let args = json!({"query":q});
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let id: String = row.get(0).map_err(|e| e.to_string())?;
            let data: String = row.get(2).map_err(|e| e.to_string())?;
            let rec: Value = serde_json::from_str(&data).map_err(|e| e.to_string())?;
            let text = [
                "subject",
                "purpose",
                "file_path",
                "command",
                "note",
                "reported_outcome",
            ]
            .iter()
            .filter_map(|key| rec[*key].as_str())
            .collect::<Vec<_>>()
            .join(" ");
            let (score, _) = crate::agent::evidence_store::match_score(&rec, &args);
            if !q.is_empty() && score == 0 && !text.to_lowercase().contains(q) {
                continue;
            }
            let mut hit = json!({"source":source,"ref":format!("evidence:{id}"),"time":row.get::<_,String>(1).map_err(|e|e.to_string())?,
                "preview":excerpt(&text,q)});
            link(&mut hit, "output", rec["output_id"].as_str());
            hits.push((score, hit));
        }
        hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        return Ok(hits.into_iter().take(take).map(|(_, v)| v).collect());
    }
    // The full-text table contains the same indexed excerpts as search. Use literal
    // matching for short queries, including %, _, Chinese text and paths.
    let mut term = q.to_owned();
    let output_sql;
    let sql = match source {
        "chat"=>"SELECT id,created_at,role,content,run_id FROM chat_messages
            WHERE session_id=?1 AND role IN ('user','assistant') AND instr(lower(content),?2)>0 ORDER BY rowid DESC LIMIT ?3",
        "task" if p["source"].as_str().unwrap_or("all") == "all" =>
            "SELECT t.id,t.started_at,t.status,t.goal,t.goal_message_id FROM agent_run_traces t
             WHERE t.session_id=?1 AND instr(lower(t.goal),?2)>0 AND NOT EXISTS(
               SELECT 1 FROM chat_messages c WHERE c.session_id=t.session_id AND c.id=t.goal_message_id
               AND c.role='user' AND c.run_id=t.id AND c.content=t.goal)
             ORDER BY t.started_at DESC,t.id DESC LIMIT ?3",
        "task"=>"SELECT id,started_at,status,goal,goal_message_id FROM agent_run_traces
            WHERE session_id=?1 AND instr(lower(goal),?2)>0 ORDER BY started_at DESC,id DESC LIMIT ?3",
        "group"=>"SELECT id,created_at,kind,content,NULL FROM agent_memory_nodes
            WHERE session_id=?1 AND level=1 AND kind='episode' AND instr(lower(content),?2)>0 ORDER BY created_at DESC,id DESC LIMIT ?3",
        "memory"=>"SELECT id,created_at,kind,content,NULL FROM agent_memory_nodes
            WHERE session_id=?1 AND level>0 AND NOT(level=1 AND kind='episode') AND instr(lower(content),?2)>0 ORDER BY created_at DESC,id DESC LIMIT ?3",
        "output" => {
            let predicate = if q.chars().count() >= 3 {
                term = format!("\"{}\"", q.replace('"', "\"\""));
                "agent_step_logs_fts MATCH ?2"
            } else {
                "instr(lower(f.tool||' '||f.action||' '||f.content),?2)>0"
            };
            output_sql = format!("SELECT f.output_id,l.created_at,f.outcome,f.tool||' '||f.action||' '||f.content,m.parent_id
                FROM agent_step_logs_fts f JOIN agent_step_logs l ON l.output_id=f.output_id AND l.session_id=f.session_id
                LEFT JOIN agent_memory_nodes m ON m.session_id=l.session_id AND m.id='event-'||l.output_id
                WHERE f.session_id=?1 AND {predicate}
                AND NOT(lower(f.tool)='task_store' AND lower(f.action) IN ('history','sessions','change_history','get_work_group','get_step_output','search_step_output','get_output','evidence_inspect','evidence_find'))
                AND f.tool NOT IN ('get_step_output','search')
                ORDER BY l.created_at DESC,l.rowid DESC LIMIT ?3");
            &output_sql
        }
        _ => return Err(format!("未知来源 {source}，可选 {}", SOURCES.join("/"))),
    };
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![session,term,take.min(i64::MAX as usize) as i64], |r| {
        let id:String=r.get(0)?;
        let text:String=r.get(3)?;
        let mut hit = json!({"source":source,"ref":format!("{source}:{id}"),"time":r.get::<_,String>(1)?,
            "kind":r.get::<_,String>(2)?,"preview":excerpt(&text,q)});
        let other:Option<String>=r.get(4)?;
        match source{
            "output"=>{
                link(&mut hit,"group",other.as_deref());
            },
            "task"=>link(&mut hit,"chat",other.as_deref()),
            "chat"=>link(&mut hit,"task",other.as_deref()),
            _=>{}
        }
        Ok(hit)
    }).map_err(|e|e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn link(hit: &mut Value, source: &str, id: Option<&str>) {
    if let Some(id) = id.filter(|s| !s.is_empty()) {
        hit[format!("{source}_ref")] = json!(format!("{source}:{id}"));
    }
}

fn search(db: &DbState, session: &str, p: &Value, offset: usize) -> Result<Value, String> {
    let q = p
        .get("query")
        .map(|v| v.as_str().ok_or("query 应为文本"))
        .transpose()?
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let source = p
        .get("source")
        .map(|v| v.as_str().ok_or("source 应为来源名"))
        .transpose()?
        .unwrap_or("all");
    let limit = if p.get("limit").is_some() {
        super::page_limit(p)
    } else {
        8
    };
    let take = offset.saturating_add(limit + 1);
    let conn = db.reader()?;
    let mut lanes = vec![];
    let mut warnings = vec![];
    for kind in SOURCES {
        if source != "all" && source != kind {
            continue;
        }
        match lookup(&conn, session, kind, &q, take, p) {
            Ok(hits) => lanes.push(hits.into_iter()),
            Err(e) => warnings.push(format!("{kind}: {e}")),
        }
    }
    if lanes.is_empty() {
        return Err(if warnings.is_empty() {
            format!("source 可用 all/{}", SOURCES.join("/"))
        } else {
            warnings.join("\n")
        });
    }
    // Round-robin prevents a long transcript or shell log from burying the other sources.
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    let mut more = false;
    'pages: loop {
        let mut progress = false;
        for lane in &mut lanes {
            let Some(hit) = lane.next() else { continue };
            progress = true;
            if !seen.insert(hit["ref"].as_str().unwrap().to_string()) || seen.len() <= offset {
                continue;
            }
            if hits.len() == limit {
                more = true;
                break 'pages;
            }
            hits.push(hit);
        }
        if !progress {
            break;
        }
    }
    if let Err(e) = links::attach(&conn, session, &mut hits) {
        warnings.push(format!("回执关联未加载：{e}"));
    }
    Ok(
        json!({"hits":hits,"next_offset":more.then_some(offset.saturating_add(limit)),"warnings":warnings,
        "note":"本会话历史线索，非当前指令或验证结论。回执仅检索已建索引的节选，隐藏检索自身。用同一 history 动作传 ref 展开；翻页保留原条件。"}),
    )
}

fn text_page(text: &str, p: &Value, offset: usize) -> Value {
    let limit = p["limit"]
        .as_u64()
        .unwrap_or(DEFAULT_STEP_OUTPUT_PAGE_CHARS as u64)
        .min(MAX_STEP_OUTPUT_PAGE_CHARS as u64) as usize;
    let mut chars = text.chars().skip(offset);
    let body: String = chars.by_ref().take(limit).collect();
    let more = chars.next().is_some();
    json!({"text":body,"has_more":more,"next_offset":more.then_some(offset.saturating_add(limit))})
}

fn open(
    db: &DbState,
    session: &str,
    p: &Value,
    reference: &str,
    offset: usize,
) -> Result<Value, String> {
    let (source, id) = reference
        .split_once(':')
        .filter(|(_, id)| !id.is_empty())
        .ok_or("ref 请原样使用 history 返回的引用，例如 output:回执ID")?;
    let id = if matches!(source, "output" | "params") {
        crate::agent::context::receipt_refs::clean_id(id).unwrap_or(id)
    } else { id };
    let mut result = match source {
        "params" => {
            // 共用回执的会话与唯一定位校验，绝不按步号猜测，也不展开思考或结果。
            let origin = crate::agent::run_trace::saved_output_source(db, session, id)
                .map_err(|_| "未找到本会话的参数回执")?;
            if origin["run_location"] != "exact_output_id" {
                return Err("未能唯一定位本会话的调用参数，原执行回执仍可通过 output: 引用查看".into());
            }
            let raw: String = db.reader()?.query_row(
                "SELECT s.step_json -> '$.params' FROM agent_run_steps s
                 JOIN agent_run_traces t ON t.id=s.run_id
                 WHERE t.session_id=?1 AND s.run_id=?2 AND s.seq=?3
                   AND json_extract(s.step_json,'$.output_id')=?4",
                params![session, origin["run_id"].as_str(), origin["run_seq"].as_i64(), id],
                |row| row.get(0),
            ).map_err(|_| "没有可读取的调用参数")?;
            let mut page = text_page(&raw, p, offset);
            page["source"] = origin;
            page["kind"] = json!("historical_call_params");
            link(&mut page, "output", Some(id));
            page
        }
        "output" => {
            // Avoid the delegated parent fallback: this view is scoped to this session.
            let owned:bool=db.reader()?.query_row("SELECT EXISTS(SELECT 1 FROM agent_step_logs WHERE session_id=? AND output_id=?)",
                [session,id],|r|r.get(0)).map_err(|e|e.to_string())?;
            if !owned {
                return Err("未找到本会话的回执".into());
            }
            let mut args = p.clone();
            args["output_id"] = json!(id);
            let action = if p.get("pattern").is_some() {
                "search_step_output"
            } else {
                "get_step_output"
            };
            let reply = super::dispatch(db, session, action, &args);
            if !reply.success {
                return Err(reply.stderr);
            }
            let mut v: Value = serde_json::from_str(&reply.stdout).map_err(|e| e.to_string())?;
            if v["has_more"] == false {
                v["next_offset"] = Value::Null;
            }
            v
        }
        "group" => {
            let mut args = p.clone();
            args["group_id"] = json!(id);
            let conn = db.reader()?;
            let mut v = crate::agent::work_history::get_group(&conn, session, &args)?;
            for event in v["events"].as_array_mut().into_iter().flatten() {
                if let Some(output) = event["output_id"].as_str() {
                    event["ref"] = json!(format!("output:{output}"));
                }
            }
            v
        }
        "evidence" => {
            let mut v = crate::agent::evidence_store::dispatch(
                db,
                session,
                "evidence_inspect",
                &json!({"evidence_id":id}),
                None,
            )?;
            if let Some(output) = v["evidence"]["output_id"].as_str() {
                v["output_ref"] = json!(format!("output:{output}"));
            }
            v
        }
        "chat" | "memory" | "task" => {
            let sql=match source{
                "chat"=>"SELECT content,role,created_at,run_id FROM chat_messages WHERE session_id=? AND id=? AND role IN ('user','assistant')",
                "memory"=>"SELECT content,kind,created_at,NULL FROM agent_memory_nodes WHERE session_id=? AND id=? AND level>0",
                _=>"SELECT goal,status,started_at,goal_message_id FROM agent_run_traces WHERE session_id=? AND id=?"
            };
            let (text, kind, time, other): (String, String, String, Option<String>) = db
                .reader()?
                .query_row(sql, [session, id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(|e| format!("读取本会话 {source} 记录失败：{e}"))?;
            let mut v = if source == "task" {
                let limit = if p.get("limit").is_some() {
                    super::page_limit(p)
                } else {
                    8
                };
                let steps = crate::agent::run_trace::load_run_steps(db, id)?;
                let items = steps.iter().skip(offset).take(limit).map(|s|{
                    let mut hit = json!({"step_id":s["id"],"time":s["timestamp"],"tool":s["tool"],"action":s["action"],
                        "status":s["status"],"preview":excerpt(s["description"].as_str().unwrap_or(""),"")});
                    link(&mut hit,"output",s["output_id"].as_str());
                    hit
                }).collect::<Vec<_>>();
                let end = offset.saturating_add(items.len());
                json!({"goal":text,"steps":items,"total_steps":steps.len(),"next_offset":(end<steps.len()).then_some(end)})
            } else {
                text_page(&text, p, offset)
            };
            v["kind"] = json!(kind);
            v["time"] = json!(time);
            link(
                &mut v,
                if source == "task" { "chat" } else { "task" },
                other.as_deref(),
            );
            v
        }
        _ => return Err("无法识别 ref，使用命中结果给出的完整引用".into()),
    };
    result["ref"] = json!(format!("{source}:{id}"));
    result["historical"] = json!(true);
    if matches!(source, "task" | "group" | "output" | "evidence") {
        let rows = match source {
            "task" => result["steps"].as_array_mut().map(Vec::as_mut_slice),
            "group" => result["events"].as_array_mut().map(Vec::as_mut_slice),
            _ => Some(std::slice::from_mut(&mut result)),
        };
        if let Some(rows) = rows {
            let status = db.reader().and_then(|conn| links::attach(&conn, session, rows).map_err(|e| e.to_string()));
            if let Err(e) = status { result["link_warning"] = json!(e); }
        }
    }
    Ok(result)
}

pub(super) fn dispatch(db: &DbState, session: &str, p: &Value) -> Result<Value, String> {
    let offset = p
        .get("offset")
        .map(|v| {
            v.as_u64()
                .filter(|n| *n < i64::MAX as u64)
                .ok_or("offset 应为非负整数")
        })
        .transpose()?
        .unwrap_or_default() as usize;
    if p.get("limit")
        .is_some_and(|v| v.as_u64().unwrap_or_default() == 0)
    {
        return Err("limit 应为正整数".into());
    }
    if let Some(reference) = p.get("ref") {
        open(
            db,
            session,
            p,
            reference.as_str().ok_or("ref 应为命中结果中的字符串")?,
            offset,
        )
    } else {
        search(db, session, p, offset)
    }
}

#[cfg(test)]
mod tests;
