// Model-facing projections only. Full receipts and offsets stay unchanged.
use super::conservative_token_estimate as tokens;
use super::receipts::{prefix_within, share_budget};
use serde_json::{json, Value};

pub(super) fn project(tool: &str, body: &str, cap: usize) -> Option<String> {
    let result = match tool {
        "local_shell" => shell(body, cap)?,
        "local_file" if tokens(body) > cap => file(body, cap)?,
        "search" if tokens(body) > cap => search(body, cap)?,
        _ => return None,
    };
    (tokens(&result) <= cap).then_some(result)
}

// Anchor on the host's final metadata and exact echoed command. A heredoc may
// itself contain markers like "--- STDOUT ---".
pub(super) fn shell_parts(body: &str) -> Option<(&str, Value, &str)> {
    let (raw, meta) = body
        .strip_suffix(" -->")?
        .rsplit_once("\n\n<!-- 结构化元数据: ")?;
    let info: Value = serde_json::from_str(meta).ok()?;
    let command = info["command"].as_str()?;
    let (status, output) = raw.split_once(&format!("\n$ {command}\n[输出观察] "))?;
    Some((status, info, output))
}

fn shell(body: &str, cap: usize) -> Option<String> {
    let (status, info, output) = shell_parts(body)?;
    let command = info["command"].as_str()?;
    let brief = command
        .lines()
        .next()?
        .chars()
        .take(128)
        .collect::<String>();
    let ellipsis = if brief.len() < command.len() {
        " …（命令节选）"
    } else {
        ""
    };
    let header = format!("{status}\n$ {brief}{ellipsis}\n[输出观察] ");
    let room = cap.checked_sub(tokens(&header) + 8)?;
    if tokens(output) <= room {
        return Some(format!("{header}{output}"));
    }
    // Reserve both streams even when one dwarfs the other.
    let (observation, streams) = output.split_once("\n\n")?;
    let room = room.checked_sub(tokens(observation) + 12)?;
    let segments = match streams.split_once("\n--- STDERR ---\n") {
        Some((stdout, _)) => vec![stdout, &streams[stdout.len() + 1..]],
        None => vec![streams],
    };
    let grants = share_budget(
        &segments.iter().map(|s| tokens(s)).collect::<Vec<_>>(),
        room,
    );
    let mut projected = format!("{header}{observation}");
    for (stream, grant) in segments.into_iter().zip(grants) {
        projected.push('\n');
        if tokens(stream) <= grant {
            projected.push_str(stream);
        } else {
            let omitted = "\n…（中段省略，可回查原文）…\n";
            let available = grant.checked_sub(tokens(omitted) + 8)?;
            let front = prefix_within(stream, available / 3);
            let end = &stream[front.len()..];
            let reversed: String = end.chars().rev().collect();
            let tail = prefix_within(&reversed, available - available / 3);
            projected.push_str(front);
            projected.push_str(omitted);
            projected.push_str(&end[end.len() - tail.len()..]);
        }
    }
    Some(projected)
}

fn file(body: &str, cap: usize) -> Option<String> {
    let (info, lines) = body.strip_prefix("📄 文件: ")?.split_once("\n---\n")?;
    let (summary, path) = info.split_once("\n实际路径: ")?;
    let (summary, range) = summary.rsplit_once(" | 显示第 ")?;
    let (start, end) = range.strip_suffix(" 行")?.split_once(" 至 ")?;
    let (start, end) = (start.parse::<usize>().ok()?, end.parse::<usize>().ok()?);
    let header = format!("📄 文件: {summary} | 请求范围 {start}–{end}\n实际路径: {path}\n");
    let rest = &lines[lines.find(&format!("{start:4}: "))?..];
    let room =
        cap.checked_sub(tokens(&header) + tokens(&json!({"path":path}).to_string()) + 130)?;
    let prefix = prefix_within(rest, room);
    let (full, _) = prefix.rsplit_once('\n')?;
    let last = start + full.lines().count().checked_sub(1)?;
    if last >= end {
        return None;
    }
    let args = json!({"path":path,"start_line":last+1,"end_line":end.min(last.saturating_add(last-start+1))});
    Some(format!(
        "{header}本次展示第 {start}–{last} 行，其余可按需续读 local_file.read {args}\n---\n{full}"
    ))
}

fn search(body: &str, cap: usize) -> Option<String> {
    let mut data: Value = serde_json::from_str(body).ok()?;
    // Parallel execution wraps JSON results in the branch node.
    let payload = if data["tool"] == "search" && data["ok"] == true {
        &mut data["data"]
    } else {
        &mut data
    };
    let hits = payload["hits"].as_array_mut()?;
    let mut snippets = vec![];
    for hit in hits {
        if hit["kind"] != "code" {
            return None;
        }
        let snippet = hit["snippet"].take();
        let snippet = snippet.as_str()?;
        let target = snippet
            .lines()
            .find(|s| s.starts_with('>'))
            .unwrap_or(snippet);
        snippets.push(target.to_owned());
        hit["snippet"] = json!("");
    }
    let note = "代码命中节选，路径和行号见 id_or_path，完整上下文可回查原文。\n";
    let room = cap.checked_sub(tokens(note) + tokens(&payload.to_string()) + snippets.len() * 6)?;
    let needs = snippets
        .iter()
        .map(|s| tokens(&json!(s).to_string()))
        .collect::<Vec<_>>();
    let grants = share_budget(&needs, room);
    for (i, (snippet, grant)) in snippets.iter().zip(grants).enumerate() {
        let visible = prefix_within(snippet, grant);
        payload["hits"][i]["snippet"] = if visible.len() == snippet.len() {
            json!(visible)
        } else {
            json!(format!("{visible}…"))
        };
    }
    Some(format!("{note}{data}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::SandwichContext;
    use crate::agent::tools::{local_file, local_shell};
    use crate::db::DbState;
    use std::sync::{Arc, Mutex};

    fn db() -> DbState {
        DbState(Arc::new(Mutex::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        )))
    }

    #[test]
    fn long_shell_command_does_not_crowd_out_stdout_or_stderr() {
        let root = tempfile::tempdir().unwrap();
        let params = json!({"command":format!("printf stdout-ok\nprintf stderr-ok >&2\n# {}", "long-script".repeat(2500))});
        let result =
            local_shell::dispatch(&db(), "sampling", "execute", &params, Some(root.path()));
        assert!(result.success, "{}", result.stderr);
        let mut ctx = SandwichContext::new("s".into(), "g".into());
        ctx.add_step(
            &serde_json::from_value(json!({"tool":"local_shell","params":params})).unwrap(),
            &result.stdout,
            "id-shell",
            1,
        );
        let feedback = ctx.turns_history.last().unwrap().content.as_str().unwrap();
        assert!(
            feedback.contains("--- STDOUT ---\nstdout-ok")
                && feedback.contains("--- STDERR ---\nstderr-ok")
                && feedback.contains("id-shell"),
            "{}",
            feedback.chars().take(500).collect::<String>()
        );
        assert!(tokens(feedback) < 4000 && !feedback.contains("long-script"));
        assert!(result.stdout.contains("long-script"));
        let report = result.stdout.replace(
            "stdout-ok\n---",
            &format!("stdout-ok{}END-OUT\n---", "数据".repeat(6000)),
        );
        let body = project("local_shell", &report, 1200).unwrap();
        assert!(body.contains("END-OUT") && body.contains("stderr-ok") && tokens(&body) <= 1200);
    }

    #[test]
    fn line_windows_and_parallel_grants_are_usable() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sample.txt");
        std::fs::write(&path, "0123456789文本\n".repeat(1000)).unwrap();
        let data = local_file::dispatch(
            &db(),
            "s",
            "read",
            &json!({"path":"sample.txt","start_line":33}),
            Some(root.path()),
        );
        let projected = project("local_file", &data.stdout, 900).unwrap();
        let args: Value = serde_json::from_str(
            projected
                .split_once("local_file.read ")
                .unwrap()
                .1
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        let last = projected
            .lines()
            .last()
            .unwrap()
            .split(':')
            .next()
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap();
        assert_eq!(args["start_line"], last + 1);
        let next = local_file::dispatch(&db(), "s", "read", &args, Some(root.path()));
        assert!(next.success && next.stdout.contains(&format!("{}: 0123456789", last + 1)));
        let nodes = [
            json!({"id":"file","tool":"local_file","ok":true,"data":{"output":data.stdout}}),
            json!({"id":"short","tool":"local_file","ok":true,"data":{"output":"other-result"}}),
        ];
        let shown =
            super::super::receipts::parallel(&nodes, 1600, "batch", &Default::default(), "")
                .unwrap();
        assert!(
            shown.contains("local_file.read")
                && shown.contains("other-result")
                && tokens(&shown) <= 1600
        );
    }

    #[test]
    fn large_search_keeps_last_path_and_matched_line() {
        let hits=(1..=20).map(|n|json!({"kind":"code","id_or_path":format!("test.rs:{n}"),"snippet":format!("{}\n>    {n}| MATCH","before".repeat(300))})).collect::<Vec<_>>();
        let raw = json!({"query":"MATCH","has_more":true,"hits":hits}).to_string();
        let shown = project("search", &raw, 2000).unwrap();
        assert!(
            shown.contains("test.rs:20")
                && shown.matches("MATCH").count() == 21
                && !shown.contains("before")
        );
    }
}
