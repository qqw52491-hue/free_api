//! 阶段取材只决定有限首屏中先展示什么。摘要、指纹和成功回收都不证明已审完。
use super::*;
use crate::agent::context::determinism::sha256_hex;
use crate::agent::reviewer_gatekeeper::{DiffInput, GitBaseline};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

// 有界定位索引，按派发保存，不存源码。上次有效对照和当前候选各保留一份。
const MAX_FILES: usize = 64;
const MAX_PATH_BYTES: usize = 256;
const BLOCK_BYTES: usize = 256;
const BLOCK_HASH_LEN: usize = 16;
const MAX_BLOCKS: usize = 512;
const SAMPLE_FILES: usize = 6;
const SAMPLE_CHARS: usize = 1800;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct StageInput {
    batch: String,
    members: usize,
    previous: Option<Index>,
    candidate: Index,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Index {
    effects: usize,
    shell: u32,
    files: BTreeMap<String, Mark>,
    partial: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Mark {
    hash: String,
    bytes: usize,
    // 仅指展示过这一路径的节选。落在首屏外的同版文件留给后续批次。
    shown: bool,
    // 分块短摘要只用于选择节选起点，不参与相等、授权或审查判断。
    blocks: String,
}

impl StageInput {
    fn delivered(&self, db: &DbState, cp: &AgentCheckpoint) -> bool {
        cp.stage_review_batch_id.as_deref() == Some(&self.batch)
            && self.members > 0
            && cp.stage_input_applied(db, &self.batch, self.members).unwrap_or(false)
    }

    pub(super) fn register(mut self, cp: &mut AgentCheckpoint, launched: usize, expected: usize) {
        if let Some(batch) = &cp.stage_review_batch_id {
            self.batch = batch.clone();
            // 部分启动时没有完整批次，继续使用此前已收齐的对照。
            self.members = if launched == expected { expected } else { 0 };
            cp.stage_review_input = Some(Box::new(self));
        }
    }
}

pub(super) struct Materials {
    pub input: StageInput,
    pub diff: String,
    pub changes: String,
    pub ledger: String,
    pub compact_diff: bool,
}

pub(super) fn collect(
    cp: &AgentCheckpoint,
    context: &SandwichContext,
    db: &DbState,
    workspace: &Path,
    session: &str,
) -> Materials {
    let last = cp.stage_review_input.as_deref();
    let delivered = last.is_some_and(|input| input.delivered(db, cp));
    let previous = last
        .and_then(|input| if delivered { Some(&input.candidate) } else { input.previous.as_ref() })
        .filter(|base| base.effects <= context.side_effects.len());
    let start = previous.map_or(0, |base| base.effects);
    let shell = cp.uncovered_shell_mutations.saturating_sub(previous.map_or(0, |base| base.shell));
    let ledger =
        request::Changes::from_ledger(context, start, context.side_effects.len(), shell, previous.is_some());
    let mut scope = String::new();
    if !delivered && (last.is_some() || cp.stage_review_batch_id.is_some() || cp.stage_review_budget_used > 0)
    {
        scope.push_str("上批缺少可用的完整回收对照，未据它缩小范围。");
    }
    scope.push_str(if previous.is_some() {
        "对照最近一次收齐有效回执的派发材料"
    } else {
        "未使用历史派审作对照"
    });
    let fallback;
    let baseline = if let Some(base) = &cp.task_git_baseline {
        base
    } else {
        fallback = GitBaseline::git_for_session(session).unwrap_or_else(|| {
            scope.push_str("，无任务起点快照，按当前 Git 基线取材");
            GitBaseline::capture(workspace)
        });
        &fallback
    };
    let mut samples = Samples::new(workspace, &ledger, previous);
    let diff = baseline.collect_git_diff_with(workspace, |part| samples.observe(part)).map(|(text, _)| text);
    let (mut candidate, changes, repeated) = samples.finish(&scope, diff.is_some());
    candidate.effects = context.side_effects.len();
    candidate.shell = cp.uncovered_shell_mutations;
    Materials {
        input: StageInput { batch: String::new(), members: 0, previous: previous.cloned(), candidate },
        diff: diff.unwrap_or_else(|| "（本次未取得累计 Git 差异）".into()),
        changes,
        compact_diff: delivered && repeated,
        ledger: ledger.describe(if previous.is_some() {
            "上次收齐回执所对应的派发以来"
        } else {
            "本任务开始以来"
        }),
    }
}

struct Samples<'a> {
    recent: HashMap<&'a Path, usize>,
    previous: Option<&'a Index>,
    index: Index,
    remaining: usize,
    repeated: bool,
    clipped: bool,
    // 新变化优先于上批省略项，再按本轮台账顺序、路径排序。
    excerpts: BTreeMap<(bool, usize, String), String>,
    count: usize,
    tracked: std::collections::HashSet<String>,
}

impl<'a> Samples<'a> {
    fn new(workspace: &Path, ledger: &request::Changes<'a>, previous: Option<&'a Index>) -> Self {
        let mut recent = HashMap::new();
        for (i, &(path, _)) in ledger.paths.iter().enumerate() {
            recent.entry(path.strip_prefix(workspace).unwrap_or(path)).or_insert(i);
        }
        Self {
            recent,
            previous,
            index: Index::default(),
            remaining: MAX_BLOCKS,
            excerpts: BTreeMap::new(),
            count: 0,
            tracked: Default::default(),
            repeated: false,
            clipped: false,
        }
    }

    fn observe(&mut self, part: DiffInput<'_>) {
        match part {
            DiffInput::Tracked { patch, paths } => {
                // 只按 Git 已列出的完整双路径头关联；引号/改名等不猜映射，走原文件预览。
                let headers: HashMap<_, _> =
                    paths.iter().map(|path| (format!("a/{path} b/{path}"), path.as_str())).collect();
                for file in patch.trim_start_matches("diff --git ").split("\ndiff --git ") {
                    let Some((header, body)) = file.split_once('\n') else { continue };
                    let Some(&path) = headers.get(header) else { continue };
                    self.tracked.insert(path.to_owned());
                    // hunk 的行数、index 也会变，不让这些头部抢走正文中的定位点。
                    let (title, content) = body
                        .split_once("\n@@ ")
                        .and_then(|(_, hunk)| hunk.split_once('\n'))
                        .map_or(("累计补丁".into(), body), |(header, rest)| {
                            (format!("累计补丁（首段 @@ {}）", short(header, 80)), rest)
                        });
                    self.record(path, &title, content, sha256_hex(body), false);
                }
            }
            DiffInput::Preview { path, text, hash, truncated } if !self.tracked.contains(path) => {
                self.record(path, "当前文件", text, hash.to_owned(), truncated);
            }
            DiffInput::Unavailable(path) if !self.tracked.contains(path) => {
                self.index.partial = true;
                self.add(path, "无文本预览，需核对当前状态".into(), false);
            }
            _ => {}
        }
    }

    fn record(&mut self, path: &str, title: &str, text: &str, hash: String, truncated: bool) {
        let old = self.previous.and_then(|base| base.files.get(path));
        let same = old.filter(|m| m.hash == hash);
        let shown = same.is_some_and(|m| m.shown);
        let mut blocks = String::new();
        if self.index.files.len() < MAX_FILES && path.len() <= MAX_PATH_BYTES {
            for chunk in text.as_bytes().chunks(BLOCK_BYTES).take(self.remaining.min(MAX_BLOCKS / 2)) {
                use sha2::{Digest, Sha256};
                blocks.push_str(&format!("{:x}", Sha256::digest(chunk))[..BLOCK_HASH_LEN]);
                self.remaining -= 1;
            }
            self.index
                .files
                .insert(path.to_owned(), Mark { hash, bytes: text.len(), shown, blocks: blocks.clone() });
        } else {
            self.index.partial = true;
        }
        if shown {
            self.repeated = true;
            return;
        }
        let offset = old.and_then(|m| {
            let common = m.blocks.len().min(blocks.len()) / BLOCK_HASH_LEN;
            m.blocks
                .as_bytes()
                .chunks(BLOCK_HASH_LEN)
                .zip(blocks.as_bytes().chunks(BLOCK_HASH_LEN))
                .position(|(a, b)| a != b)
                .map(|i| i * BLOCK_BYTES)
                .or_else(|| {
                    // 恰在整块边界追加/删尾时，所有共有块都相同。
                    let end = m.bytes.min(text.len());
                    (m.bytes != text.len() && common * BLOCK_BYTES >= end).then_some(end.saturating_sub(64))
                })
        });
        let mut start = offset.unwrap_or(0).min(text.len());
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        if let Some(i) = text[..start].rfind('\n').filter(|&i| start - i <= 96) {
            start = i + 1;
        }
        let line = text[..start].bytes().filter(|&b| b == b'\n').count() + 1;
        let position = if same.is_some() {
            "上批未列出，本次补充".into()
        } else if old.is_some() && offset.is_none() {
            "内容指纹有变化，片段未定位".into()
        } else if start > 0 {
            format!("从正文第 {line} 行附近节选")
        } else {
            String::new()
        };
        self.clipped |= truncated || start > 0 || text.chars().nth(SAMPLE_CHARS).is_some();
        let sample = short(&text[start..], SAMPLE_CHARS);
        let more = if truncated { "（文件仅有前段预览）" } else { "" };
        self.add(path, format!("{title} {position}{more}\n{sample}"), same.is_some());
    }

    fn add(&mut self, path: &str, text: String, backlog: bool) {
        self.count += 1;
        let order = self.recent.get(Path::new(path)).copied().unwrap_or(usize::MAX);
        self.excerpts.insert((backlog, order, path.to_owned()), text);
        if self.excerpts.len() > SAMPLE_FILES {
            self.excerpts.pop_last();
        }
    }

    fn finish(mut self, scope: &str, has_material: bool) -> (Index, String, bool) {
        if let Some(previous) = self.previous {
            for path in previous.files.keys() {
                if !self.index.partial && !self.index.files.contains_key(path) {
                    self.add(path, "本次累计差异未列出，请核对当前状态".into(), false);
                }
            }
        }
        let mut note = format!("{scope}。");
        if !has_material {
            note.push_str("未取得累计 Git 差异，请结合台账和回执核对。");
        }
        if self.index.partial || self.previous.is_some_and(|base| base.partial) {
            note.push_str("部分路径无完整索引。");
        }
        let omitted = self.count.saturating_sub(self.excerpts.len());
        note.push_str(&format!(
            "候选 {} 项，未列出 {omitted} 项。节选不代表已审覆盖，可按路径 read_file 或回查执行步骤。",
            self.count
        ));
        let rows: Vec<_> = self
            .excerpts
            .into_iter()
            .map(|((_, _, path), body)| {
                if let Some(mark) = self.index.files.get_mut(&path) {
                    mark.shown = true;
                }
                format!("{} · {body}", short(&json!(path).to_string(), 120))
            })
            .collect();
        let demands: Vec<_> = rows.iter().map(|r| r.chars().count() + 1).collect();
        // 最新路径保留一整块以及路径和行号，剩余空间按各路径需要调剂。
        let mut floor = [240; SAMPLE_FILES];
        floor[0] = 560;
        let allocations = crate::agent::task_context::shares(&demands, &floor, SAMPLE_CHARS);
        // 仅已展示过相同指纹，且新候选全放下时，才停止用旧累计 diff 填满空白。
        let repeated = self.repeated
            && !self.clipped
            && !self.index.partial
            && self.previous.is_some_and(|base| !base.partial)
            && omitted == 0
            && demands == allocations;
        for (row, n) in rows.iter().zip(allocations) {
            note.push('\n');
            note.push_str(&short(row, n.saturating_sub(1)));
        }
        (self.index, note, repeated)
    }
}

fn short(text: &str, n: usize) -> String {
    let mut chars = text.chars();
    let mut clipped: String = chars.by_ref().take(n).collect();
    if chars.next().is_some() && n > 0 {
        clipped.pop();
        clipped.push('…');
    }
    clipped
}
