//! Advisory only. This is the last actually rejected submission, independent of
//! pending receipts, verification retries and the manual service-failure draft.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RejectedDraft {
    pub(super) body: String,
    /// Only the last rejected submission can be edited. Its full arguments live in the ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_id: Option<String>,
    pub(super) files: BTreeMap<String, String>,
    pub(super) outputs: Option<BTreeSet<String>>,
}

impl RejectedDraft {
    pub(super) fn notice(
        &self,
        body: &str,
        files: &BTreeMap<String, String>,
        outputs: Option<&BTreeSet<String>>,
    ) -> String {
        let paths = self
            .files
            .keys()
            .chain(files.keys())
            .filter(|p| self.files.get(*p) != files.get(*p))
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let evidence = match (&self.outputs, outputs) {
            (Some(previous), Some(current)) => {
                let ids = current
                    .difference(previous)
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                format!(
                    "新增父任务执行回执 {} 条（output_id）：{}",
                    ids.len(),
                    excerpt(&ids.join("、"), 1200)
                )
            }
            _ => "回执索引不完整，无法比较新增回执。".to_owned(),
        };
        format!("【复审与上次打回原稿的差异】\n仅供定位，旧稿是历史资料。结合上次意见、当前全文及证据独立核对纠正项和回归，变化本身不证明修复或新增缺陷。\n扫描范围内路径或指纹变化 {} 项：{}\n{}\n交付正文及可选依据（- 旧稿，+ 本稿）：\n{}",
            paths.len(), excerpt(&paths.join("、"),1200), evidence, text_delta(&self.body,body))
    }
}

// Bound only the optional duplicate excerpt. The actual submission is sent separately.
fn excerpt(text: &str, budget: usize) -> String {
    let n = text.chars().count();
    if n <= budget {
        return text.to_owned();
    }
    let head: String = text.chars().take(budget / 2).collect();
    let tail: String = text.chars().skip(n - budget / 2).collect();
    format!("{head}\n[差异节选，中间省略]\n{tail}")
}

fn text_delta(old: &str, new: &str) -> String {
    if old == new {
        return "交付正文未变。".into();
    }
    let common = old
        .lines()
        .zip(new.lines())
        .take_while(|(a, b)| a == b)
        .count();
    let mut before = old.lines().skip(common).collect::<Vec<_>>();
    let mut after = new.lines().skip(common).collect::<Vec<_>>();
    while !before.is_empty() && before.last() == after.last() {
        before.pop();
        after.pop();
    }
    if before.is_empty() && after.is_empty() {
        return "仅换行符或末尾换行变化。".into();
    }
    // Keep a small correction in the middle of an unbroken long paragraph visible.
    if let ([old], [new]) = (before.as_slice(), after.as_slice()) {
        if old.len() + new.len() > 4000 {
            let prefix = old
                .chars()
                .zip(new.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = old
                .chars()
                .rev()
                .zip(new.chars().rev())
                .take_while(|(a, b)| a == b)
                .count()
                .min(old.chars().count().min(new.chars().count()) - prefix);
            let around = |text: &str| {
                let start = prefix.saturating_sub(48);
                let end = text.chars().count() - suffix.saturating_sub(48);
                excerpt(
                    &text
                        .chars()
                        .skip(start)
                        .take(end - start)
                        .collect::<String>(),
                    1800,
                )
            };
            return format!(
                "第 {} 行变化处节选\n- {}\n+ {}",
                common + 1,
                around(old),
                around(new)
            );
        }
    }
    // Avoid quadratic work on large rewrites. Keep both sides even when the
    // normal line differ would only report a size warning.
    let delta = if before.len().saturating_mul(after.len()) > 4_000_000 {
        format!(
            "- 旧稿变化区间：{}\n+ 本稿变化区间：{}",
            excerpt(&before.join("\n"), 1800),
            excerpt(&after.join("\n"), 1800)
        )
    } else {
        crate::agent::child_writer::line_diff(&before.join("\n"), &after.join("\n"))
    };
    format!("首处变化在第 {} 行\n{}", common + 1, excerpt(&delta, 4000))
}

#[test]
fn delta_keeps_unicode_changes_and_does_not_repeat_common_text() {
    let old = "相同\n验证全部完成\n中间\n旧\n相同";
    let new = "相同\n仅验证首页\n中间\n新\n相同";
    let delta = text_delta(old, new);
    assert!(delta.contains("- 验证全部完成\n+ 仅验证首页") && delta.contains("- 旧\n+ 新"));
    assert!(!delta.contains("相同") && !delta.contains("中间"));
    assert!(text_delta(old, old).contains("未变"));
    let long = |word: &str| format!("{}{}{}", "同".repeat(5000), word, "同".repeat(5000));
    let center = text_delta(&long("10 次"), &long("12 次"));
    assert!(center.contains("10 次") && center.contains("12 次"));
    let large = text_delta(&"旧\n".repeat(3000), &"新\n".repeat(3000));
    assert!(large.contains("旧") && large.contains("新") && large.contains("省略"));
}
