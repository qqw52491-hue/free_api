// Untrusted historical coordinates only. Never populate a read baseline or
// open a path from a tool's stdout.
use super::SandwichContext;
use crate::agent::context::types::EvidenceReceiptEntry;
use serde_json::Value;

fn coordinate(path: &str, number: &str) -> Option<String> {
    let line = number.parse::<u32>().ok()?;
    let path = path.trim();
    if line == 0
        || path.is_empty()
        || path.len() > 180
        || path.contains(['|', '<', '>'])
        || path.chars().any(char::is_control)
    {
        return None;
    }
    Some(format!("{path}:{line}"))
}

// sed's default output has no coordinates. Keep only a literal range from
// the leading command (optionally after cd), never infer coverage or success
// of a subcommand from a compound command's exit status.
fn requested_window(command: &str) -> Option<String> {
    let command = command.trim_start();
    let command = if command.starts_with("cd ") {
        let (dir, tail) = command.split_once("&&")?;
        if dir.contains([';', '|', '\n', '&']) {
            return None;
        }
        tail.trim_start()
    } else {
        command
    };
    let mut words = command.split_whitespace();
    if words.next()? != "sed" || words.next()? != "-n" {
        return None;
    }
    let range = words.next()?.trim_matches(['\'', '"']).strip_suffix('p')?;
    let (start, end) = range.split_once(',')?;
    let end = end.parse::<u32>().ok()?;
    let path = words.next()?.trim_end_matches(';');
    let path = match path.chars().next()? {
        quote @ ('\'' | '"') => path.strip_prefix(quote)?.strip_suffix(quote)?,
        _ => path,
    };
    if start.parse::<u32>().ok()? > end
        || !path.contains('.')
        || !path
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
    {
        return None;
    }
    Some(format!("sed 请求范围 {}-{end}", coordinate(path, start)?))
}

fn shell_hits(body: &str) -> Option<Vec<String>> {
    let (_, meta, output) = super::native::shell_parts(body)?;
    if meta["success"] != true {
        return None;
    }
    let (_, stdout) = output.split_once("\n\n--- STDOUT ---\n")?;
    let stdout = stdout.split("\n--- STDERR ---\n").next()?;
    let mut heading = None;
    let mut hits: Vec<_> = requested_window(meta["command"].as_str()?)
        .into_iter()
        .collect();
    for line in stdout.lines().take(512) {
        let line = line.trim();
        if line.starts_with("###") || line.starts_with("===") {
            let title = line.trim_matches(['#', '=']).trim();
            heading = title.split_whitespace().next().filter(|s| s.contains('.'));
            continue;
        }
        let Some((first, rest)) = line.split_once(':') else {
            continue;
        };
        let hit = if first.parse::<u32>().is_ok() {
            heading.and_then(|path| coordinate(path, first))
        } else {
            let (path, rest) = if first.len() == 1 && rest.starts_with(['/', '\\']) {
                let Some((tail, content)) = rest.split_once(':') else {
                    continue;
                };
                (&line[..first.len() + 1 + tail.len()], content)
            } else {
                (first, rest)
            };
            if !path.contains(['.', '/', '\\']) {
                continue;
            }
            rest.split_once(':')
                .and_then(|(number, _)| coordinate(path, number))
        };
        if let Some(hit) = hit {
            if !hits.contains(&hit) {
                hits.push(hit);
            }
            if hits.len() == 3 {
                break;
            }
        }
    }
    Some(hits)
}

fn search_hits(data: &Value) -> Option<Vec<String>> {
    Some(
        data["hits"]
            .as_array()?
            .iter()
            .filter(|h| h["kind"] == "code")
            .filter_map(|h| {
                let (path, line) = h["id_or_path"].as_str()?.rsplit_once(':')?;
                coordinate(path, line)
            })
            .take(3)
            .collect(),
    )
}

pub(super) fn record(
    ctx: &mut SandwichContext,
    tool: &str,
    body: &str,
    node: Option<&Value>,
    step: usize,
    output: &str,
) {
    if output.is_empty() || output == "unknown_output_id" {
        return;
    }
    let hits = match tool {
        "local_shell" => shell_hits(body),
        "search" => {
            if let Some(n) = node.filter(|n| n["data"]["hits"].is_array()) {
                search_hits(&n["data"])
            } else {
                serde_json::from_str(body)
                    .ok()
                    .as_ref()
                    .and_then(search_hits)
            }
        }
        _ => return,
    };
    let Some(hits) = hits.filter(|h| !h.is_empty()) else {
        return;
    };
    let key = format!("location|{tool} {}", hits.join(", "));
    let row = ctx
        .evidence_ledger
        .entry(key)
        .or_insert(EvidenceReceiptEntry {
            count: 0,
            first_step: step,
            last_step: step,
            output_id: None,
            branch_id: None,
            read_fingerprint: None,
        });
    row.count = row.count.saturating_add(1);
    row.last_step = step;
    row.output_id = Some(output.to_owned());
    row.branch_id = node.and_then(|n| n["id"].as_str()).map(str::to_owned);
}

pub(super) fn parallel(ctx: &mut SandwichContext, nodes: &[Value], step: usize, output: &str) {
    for n in nodes {
        let Some(id) = n["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if n["ok"] != true || nodes.iter().filter(|other| other["id"] == id).count() != 1 {
            continue;
        }
        record(
            ctx,
            n["tool"].as_str().unwrap_or_default(),
            n["data"]["output"].as_str().unwrap_or_default(),
            Some(n),
            step,
            output,
        );
    }
}

pub(in crate::agent::context) fn render(ctx: &SandwichContext) -> String {
    let mut rows: Vec<_> = ctx
        .evidence_ledger
        .iter()
        .filter_map(|(key, row)| {
            Some((
                key.strip_prefix("location|")?,
                row,
                row.output_id.as_deref()?,
            ))
        })
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    rows.sort_by_key(|(_, e, _)| std::cmp::Reverse(e.last_step));
    let mut out =
        "【定位线索】历史命令与输出节选，按当时目录解释。请求范围不证明已读，行号可能变化。\n"
            .to_owned();
    for (hits, row, output) in rows.into_iter().take(4) {
        let branch = row
            .branch_id
            .as_ref()
            .map(|id| format!(" branch_id={id:?}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "- step={} {hits} → output_id={output}{branch}\n",
            row.last_step
        ));
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::budget::StateCardLevel;
    use crate::agent::tools::local_shell;
    use crate::db::DbState;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn shell_locations_survive_compaction_without_registering_reads() {
        let db = DbState(Arc::new(Mutex::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        )));
        let root = tempfile::tempdir().unwrap();
        let params = json!({"command":"# echoed.rs:1: ignored\nprintf '%s\\n' 'src/app.html:62: body-content' '##### fusion/page.html #####' '86: next'\nprintf 'error.rs:1: hidden' >&2"});
        let receipt =
            local_shell::dispatch(&db, "locations", "execute", &params, Some(root.path()));
        assert!(receipt.success, "{}", receipt.stderr);
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        ctx.add_step(
            &serde_json::from_value(json!({"tool":"local_shell","params":params})).unwrap(),
            &receipt.stdout,
            "shell-oid",
            7,
        );
        let hint = render(&ctx);
        assert!(
            hint.contains("src/app.html:62") && hint.contains("fusion/page.html:86"),
            "{hint}"
        );
        assert!(!hint.contains(".rs:") && !hint.contains("body-content"));
        assert!(ctx
            .evidence_ledger
            .keys()
            .all(|key| key.starts_with("location|")));
        ctx.context_window_tokens = 8000;
        for _ in 0..60 {
            ctx.turns_history.push(super::super::ChatMessage {
                role: "assistant".into(),
                content: json!("X".repeat(400)),
            });
        }
        ctx.maybe_compact_history();
        assert!(ctx.turns_history.len() < 62);
        let mut restored: SandwichContext =
            serde_json::from_value(serde_json::to_value(&ctx).unwrap()).unwrap();
        for level in [
            StateCardLevel::Minimal,
            StateCardLevel::Full,
            StateCardLevel::Off,
        ] {
            restored.budget_config.state_card_level = level;
            let shown = restored
                .assemble_messages()
                .into_iter()
                .filter(|msg| {
                    msg.content.as_str().is_some_and(|s| {
                        s.contains("【定位线索】") && s.contains("output_id=shell-oid")
                    })
                })
                .count();
            assert_eq!(shown, usize::from(level != StateCardLevel::Off));
        }
    }

    #[test]
    fn literal_sed_window_is_a_command_hint_only() {
        assert_eq!(
            requested_window("cd /project && sed -n '25,70p' src/FusionApiService.java; echo next")
                .as_deref(),
            Some("sed 请求范围 src/FusionApiService.java:25-70")
        );
        for other in [
            "echo sed -n 1,8p a.rs",
            "sed -n '2,9p' $dir/a.rs",
            "sed -n '8,2p' abc.rs",
            "sed -n '1,2p' 'dir.with spaces/a.rs'",
            "cat <<EOF\nsed -n 1,2p a.rs",
        ] {
            assert!(requested_window(other).is_none());
        }
    }

    #[test]
    fn search_locations_keep_only_addressable_successful_branches() {
        let mut ctx = SandwichContext::new("sys".into(), "goal".into());
        let data =
            json!({"hits":[{"kind":"code","id_or_path":"dir/name.rs:37","snippet":"hidden"}]});
        let instruction =
            serde_json::from_value(json!({"tool":"search","params":{"query":"name"}})).unwrap();
        ctx.add_step(&instruction, &data.to_string(), "single-oid", 1);
        assert!(render(&ctx).contains("dir/name.rs:37 → output_id=single-oid"));
        let mut nodes = vec![];
        for id in ["unique", "duplicate", "duplicate", "failed"] {
            nodes.push(json!({"tool":"search","id":id,"ok":id!="failed","data":{"hits":[{"kind":"code","id_or_path":format!("{id}.rs:15")}]}}));
        }
        let report = format!(
            "【计划执行结果报告】\n{}{}\n```",
            crate::agent::plan_tree::output::RESULTS_MARKER,
            json!(nodes)
        );
        let par =
            serde_json::from_value(json!({"parallel":[{"tool":"search","params":{"query":"x"}}]}))
                .unwrap();
        ctx.add_step(&par, &report, "unknown_output_id", 2);
        assert!(!render(&ctx).contains("unique.rs"));
        ctx.add_step(&par, &report, "batch-oid", 3);
        let hint = render(&ctx);
        assert!(
            hint.contains("unique.rs:15 → output_id=batch-oid branch_id=\"unique\""),
            "{hint}"
        );
        assert!(
            !hint.contains("failed") && !hint.contains("duplicate") && !hint.contains("hidden")
        );
    }
}
