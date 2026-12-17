use super::{to_crlf, DispatchResult};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

pub(super) struct Change {
    index: usize,
    offset: usize,
    old: String,
    new: String,
    first: usize,
    last: usize,
}

fn line_at(text: &str, offset: usize) -> usize {
    1 + text.as_bytes()[..offset]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
}

// All anchors refer to the original text. Advance one character after the first
// hit to catch non-unique overlapping matches such as "aa" in "aaa".
pub(super) fn plan(
    original: &str,
    edits: &[Value],
    path: &str,
) -> Result<Vec<Change>, DispatchResult> {
    let crlf = original.contains("\r\n");
    let only_crlf = crlf && !original.replace("\r\n", "").contains('\n');
    let mut changes = Vec::with_capacity(edits.len());
    for (index, edit) in edits.iter().enumerate() {
        let fail = |kind: &str, msg: String| DispatchResult {
            view: None,
            success: false,
            stdout: String::new(),
            route: format!("local_file:edit:{kind}"),
            stderr: format!("❌ 文件 \"{path}\" 第 {} 项{msg}。本次未写入。", index + 1),
        };
        // Already checked by validate_native.
        let target = edit["target_content"].as_str().unwrap();
        let replacement = edit["replacement_content"].as_str().unwrap();
        let adapt = crlf && !target.contains('\r') && !original.contains(target);
        let old = if adapt {
            to_crlf(target)
        } else {
            target.to_owned()
        };
        let new = if adapt || only_crlf {
            to_crlf(replacement)
        } else {
            replacement.to_owned()
        };
        let Some(offset) = original.find(&old) else {
            return Err(fail(
                "target_not_found",
                "目标文本未找到，请按最新原文核对缩进和换行".into(),
            ));
        };
        let next = offset + old.chars().next().unwrap().len_utf8();
        if original[next..].contains(&old) {
            let mut lines = vec![line_at(original, offset)];
            let mut pos = next;
            let mut line = line_at(original, next);
            while let Some(found) = original[pos..].find(&old) {
                line += line_at(&original[pos..], found) - 1;
                lines.push(line);
                pos += found + (next - offset);
                if old.starts_with('\n') {
                    line += 1;
                }
            }
            return Err(fail(
                "target_ambiguous",
                format!("目标文本不唯一，匹配行号: {lines:?}，请补充上下文"),
            ));
        }
        let first = line_at(original, offset);
        let last = first + old.lines().count().max(1) - 1;
        changes.push(Change {
            index,
            offset,
            old,
            new,
            first,
            last,
        });
    }
    changes.sort_by_key(|c| c.offset);
    for pair in changes.windows(2) {
        if pair[0].offset + pair[0].old.len() > pair[1].offset {
            return Err(DispatchResult {
                view: None,
                success: false,
                stdout: String::new(),
                route: "local_file:edit:overlap".into(),
                stderr: format!(
                    "❌ 文件 \"{path}\" 第 {} 项与第 {} 项的原文范围重叠，请合并替换。本次未写入。",
                    pair[0].index + 1,
                    pair[1].index + 1
                ),
            });
        }
    }
    Ok(changes)
}

pub(super) fn apply(original: &str, changes: &[Change]) -> String {
    let mut output = String::with_capacity(original.len());
    let mut cursor = 0;
    for c in changes {
        output.push_str(&original[cursor..c.offset]);
        output.push_str(&c.new);
        cursor = c.offset + c.old.len();
    }
    output.push_str(&original[cursor..]);
    output
}

// Stage in the same directory, then rename. A short write cannot leave half a batch.
// Recheck the source just before committing, including when force skipped an old baseline.
pub(super) fn commit(path: &Path, original: &str, output: &str) -> std::io::Result<()> {
    let source = std::fs::OpenOptions::new().write(true).open(path)?;
    let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    staged.write_all(output.as_bytes())?;
    staged
        .as_file()
        .set_permissions(source.metadata()?.permissions())?;
    drop(source);
    if std::fs::read(path)? != original.as_bytes() {
        return Err(std::io::Error::other("编辑期间文件发生变化，请重读后重试"));
    }
    staged.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(super) fn receipt(
    changes: &[Change],
    path: &str,
    resolved: &Path,
    tmp: bool,
    batch: bool,
) -> DispatchResult {
    let start = changes[0].first;
    let end = changes.last().unwrap().last;
    let ranges: Vec<_> = changes
        .iter()
        .map(|c| json!({"index": c.index, "start_line": c.first, "end_line": c.last}))
        .collect();
    let message = if batch {
        format!(
            "已成功批量修改 \"{path}\"，共 {} 处，行号对应原文件",
            changes.len()
        )
    } else {
        format!("✅ 已成功局部修改 \"{path}\"（精准替换了第 {start} 至 {end} 行的内容）")
    };
    let mut payload = json!({
        "path": path, "resolved_path": resolved.to_string_lossy(), "is_tmp": tmp,
        "start_line": start, "end_line": end, "message":message,
        "replaced_bytes": changes.iter().map(|c|c.new.len()).sum::<usize>(),
    });
    if batch {
        payload["ranges"] = json!(ranges);
    }
    let mut view = payload.clone();
    let removed = changes.iter().flat_map(|c| c.old.lines());
    let added = changes.iter().flat_map(|c| c.new.lines());
    let (del, add) = (removed.clone().count(), added.clone().count());
    view["kind"] = json!("diff");
    view["removed_lines"] = json!(removed.take(30).collect::<Vec<_>>());
    view["added_lines"] = json!(added.take(30).collect::<Vec<_>>());
    view["removed_total"] = json!(del);
    view["added_total"] = json!(add);
    view["truncated"] = json!(del > 30 || add > 30);
    DispatchResult {
        view: Some(view),
        stdout: serde_json::to_string_pretty(&payload).unwrap_or_default(),
        stderr: String::new(),
        success: true,
        route: if batch {
            "local_file:multi_edit:success"
        } else {
            "local_file:edit:success"
        }
        .into(),
    }
}
