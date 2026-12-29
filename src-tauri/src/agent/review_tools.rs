//! reviewer 只读取证工具白名单：解除「信息同源」瓶颈。
//!
//! reviewer 此前是"瞎子"——它看到的世界完全由主 Agent 喂给，主 Agent 漏掉的
//! 代码路径它永远不知道存在（相关盲区），跨家族模型收益被吃掉大半。本模块给
//! reviewer 一个最小只读白名单（read_file/grep_search/git_diff/git_log/list_dir/
//! run_command/python），让它拿着 findings 疑点自己去仓库核实。禁写、路径围栏
//! （文件、命令与 Python 取证共用工作区、会话 tmp 与当前已授权附加目录）、输出截断。

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Review advice, not a detector or a requirement to execute extra tests.
pub(crate) const TEST_EVIDENCE_GUIDANCE: &str = "\n【测试证据的被测对象】核对测试脚本实际调用的项目函数、命令或 API，而不只看 PASS 文本。临时数据库、假模型可替代外部依赖；若锁、信箱、恢复或审查状态机本身被脚本重新实现，结果只说明模拟器通过，不能证明项目生产实现通过。语言不是判据：Python 可调用真实接口，Rust 也可只测替身。全库通过不自动证明报告列出的跨模块场景已覆盖。结合用户要求判断差异的实际影响，不因使用 mock、脚本语言或未换成 Rust 单独否决。步骤描述、已启动审查及其自述不是独立证据；单次 output_id 读取只覆盖该回执，不能代表描述中提到的其他步骤。\n";

pub const MAX_TOOL_OUTPUT_CHARS: usize = 6000;
const MAX_GREP_MATCHES: usize = 30;
const MAX_READ_LINES: usize = 220;
/// read_file 单页字符预算：220 行代码约 12~16k 字符；6000 会把一页砍到百行内且不提示。
const MAX_READ_CHARS: usize = 16_000;
// 限制工作量而非目录层数；达到上限必须披露搜索未完成。
const MAX_GREP_ENTRIES: usize = 50_000;
const MAX_GREP_FILE_BYTES: u64 = 512 * 1024;
const SKIP_DIRS: [&str; 6] = [".git", "target", "node_modules", "dist", ".writer-tmp", "build"];
/// 取证次数只作资源止损，不作调查完成进度。默认沿用安全上限，避免 8 次即提前收口；
/// 每一步仍有单次调用超时、工具权限和输出预算。
const MAX_FORENSIC_BUDGET: u32 = 30;

/// reviewer 取证步数预算：channel-config.reviewer_tool_steps。
/// None = 默认 30；0 = 关闭取证（调用方据此裁剪提示词工具段，回到"瞎子"模式）；
/// 任何取值被 MAX_FORENSIC_BUDGET 封顶。child reviewer 与终审共用。
pub fn forensic_budget() -> u32 {
    let configured = crate::agent::channel::channel_config_shared()
        .read()
        .ok()
        .and_then(|cfg| cfg.reviewer_tool_steps);
    bounded_forensic_budget(configured)
}

fn bounded_forensic_budget(configured: Option<u32>) -> u32 {
    configured.unwrap_or(MAX_FORENSIC_BUDGET).min(MAX_FORENSIC_BUDGET)
}

/// 复用执行者的当前附加目录授权，只提供只读取证；不切换默认工作区或 Git 基线。
fn allowed_roots(workspace: &Path, session_tmp: Option<&Path>, session_id: Option<&str>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(w) = workspace.canonicalize() {
        roots.push(w);
    }
    if let Some(t) = session_tmp {
        if let Ok(c) = t.canonicalize() {
            roots.push(c);
        }
    }
    for dir in crate::agent::workspace_access::directories(session_id, workspace) {
        let root = PathBuf::from(dir.path);
        // 配置保存的是物理路径。链接改指向后不能把原授权迁移到新目标。
        if root.is_dir() && root.canonicalize().ok().as_ref() == Some(&root) && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

pub(crate) fn scope_description(workspace: &Path, session_tmp: &Path, session_id: &str) -> String {
    let extra = crate::agent::workspace_access::permission_listing(Some(session_id), workspace);
    let mode = if cfg!(windows) {
        "Windows 审查 run_command 由宿主只读解析，支持 pwd、ls、cat、Get-Location、Get-ChildItem、Get-Content，单路径可加引号或 -LiteralPath。搜索用 grep_search，管道改用分步取证。"
    } else {
        "审查 run_command 使用只读 POSIX sh，支持 ls、cat、grep 等。"
    };
    let python = crate::platform_env::python().map_or_else(
        || "未发现 Python，请用 read_file 或 grep_search".to_string(),
        |p| format!("Python 候选路径 {}",p.display()),
    );
    format!(
        "【取证目录与路径口径】\n{mode}{python}。\n默认工作区：{}\n会话临时目录：{}\n已授权附加目录（审查工具仅只读）：\n{}\n普通相对路径基于默认工作区；read_file/list_dir/grep_search 的 tmp/ 指向会话临时目录，附加目录使用绝对路径。run_command/python 的进程启动目录固定为默认工作区，Shell 中 tmp/ 是普通相对路径，可用 $SESSION_TMP 读取会话产物。工具回执的 cwd 是进程启动目录，不代表命令内 cd 后的位置。git_diff/git_log 仅针对默认工作区，不覆盖附加仓库；其他目录可显式读取或搜索。目录授权与工作区差异不证明任务归属，也不证明验证已覆盖这些目录。",
        workspace.display(), session_tmp.display(), if extra.is_empty() { "- 无" } else { &extra },
    )
}

/// 取证子进程注入的环境变量：SESSION_TMP（会话产物物理根，材料中 tmp/ 前缀的
/// 真实落点）与 REVIEW_ALLOWED_ROOTS（python 护栏的读路径围栏依据）。
fn forensic_envs(roots: &[PathBuf], session_tmp: Option<&Path>) -> Vec<(String, String)> {
    let mut envs = Vec::new();
    if let Some(tmp) = session_tmp {
        envs.push((
            "SESSION_TMP".to_string(),
            crate::platform_shell::process_dir(tmp)
                .to_string_lossy()
                .into_owned(),
        ));
    }
    // A legal directory name may itself contain a PATH separator.
    let roots: Vec<_> = roots
        .iter()
        .map(|p| crate::platform_shell::process_dir(p).to_string_lossy())
        .collect();
    envs.push((
        "REVIEW_ALLOWED_ROOTS".into(),
        serde_json::json!(roots).to_string(),
    ));
    envs
}

/// 最小 POSIX shell 词元扫描：保留引号内空白、解开未引用转义，并标记可展开的变量。
/// 这不是 shell 解析器；无法静态解释的变量路径由路径围栏拒绝，通配符由执行端禁用。
#[derive(Debug)]
struct ShellToken {
    value: String,
    has_expansion: bool,
}

fn shell_tokens(cmd: &str) -> Result<Vec<ShellToken>, String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut has_expansion = false;
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' { quote = None; } else { cur.push(c); }
            }
            Some('"') => match c {
                '"' => quote = None,
                '$' => { has_expansion = true; cur.push(c); }
                '\\' => {
                    let Some(next) = chars.next() else { return Err("Shell 命令末尾存在未完成转义".into()); };
                    if next == '\n' { continue; }
                    if matches!(next, '$' | '`' | '"' | '\\') {
                        cur.push(next);
                    } else {
                        cur.push('\\');
                        cur.push(next);
                    }
                }
                _ => cur.push(c),
            },
            None => match c {
                '\'' | '"' => { quote = Some(c); started = true; }
                '\\' => {
                    let Some(next) = chars.next() else { return Err("Shell 命令末尾存在未完成转义".into()); };
                    if next != '\n' { cur.push(next); }
                    started = true;
                }
                '$' => { has_expansion = true; cur.push(c); }
                c if c.is_whitespace() => {
                    if started || !cur.is_empty() {
                        tokens.push(ShellToken { value: std::mem::take(&mut cur), has_expansion });
                        started = false;
                        has_expansion = false;
                    }
                }
                _ => cur.push(c),
            },
            Some(_) => unreachable!("quote states are limited to single and double quotes"),
        }
    }
    if quote.is_some() { return Err("Shell 命令包含未闭合引号，无法安全核对路径".into()); }
    if started || !cur.is_empty() {
        tokens.push(ShellToken { value: cur, has_expansion });
    }
    Ok(tokens)
}

/// run_command 的词元级路径围栏：shell 白名单只管命令动词不管路径参数，
/// `cat ~/.ssh/id_rsa`、`cat /etc/passwd`、`ls ../../` 这类"只读命令+越界路径"
/// 会把宿主任意文件内容回灌进审查上下文。此处把命令按词元扫描，凡能
/// canonicalize 为真实路径的词元（含 $SESSION_TMP/$HOME/~ 展开与 --flag=value
/// 右值）都必须落在允许根内；解析不了的词元读不到内容，放行。
/// 已知边界：词元扫描是启发式，挡不住命令自身的间接读（如 `git config
/// --get` 读 ~/.gitconfig）——残余面由审查者提示词纪律承担。
fn command_paths_fenced(
    cmd: &str,
    cwd: &Path,
    roots: &[PathBuf],
    session_tmp: Option<&Path>,
) -> Result<(), String> {
    let home = dirs_next::home_dir().unwrap_or_default().to_string_lossy().into_owned();
    for raw_tok in shell_tokens(cmd)? {
        // 普通词元与 --flag=value / VAR=value 的右值都检查；只切第一处分隔符，保留路径中的 '='。
        let mut pieces = vec![raw_tok.value.as_str()];
        if let Some((_, rhs)) = raw_tok.value.split_once('=') { pieces.push(rhs); }
        for piece in pieces {
            let mut tok = piece.trim().to_string();
            if tok.is_empty() { continue; }
            if let Some(tmp) = session_tmp {
                let tmp_str = tmp.to_string_lossy().to_string();
                tok = tok.replace("${SESSION_TMP}", &tmp_str).replace("$SESSION_TMP", &tmp_str);
            }
            if !home.is_empty() {
                tok = tok.replace("${HOME}", &home).replace("$HOME", &home);
            }
            if raw_tok.has_expansion && tok.contains('$') {
                return Err(format!("无法安全解析命令中的环境变量路径: {piece}"));
            }
            if tok == "~" || tok.starts_with("~/") {
                if home.is_empty() { return Err("无法展开 ~ 路径（HOME 未设置）".to_string()); }
                tok = format!("{}{}", home, &tok[1..]);
            } else if tok.starts_with('~') {
                return Err(format!("~user 形态路径不支持: {}", piece));
            }
            let looks_pathy = tok.starts_with('/') || tok == ".." || tok.starts_with("../") || tok.contains('/');
            let abs = if Path::new(&tok).is_absolute() { PathBuf::from(&tok) } else { cwd.join(&tok) };
            // 不能只检查带斜杠的词元：`cat secret.txt` 也可能经相对符号链接逃出授权根。
            let exists_or_link = std::fs::symlink_metadata(&abs).is_ok();
            if !looks_pathy && !exists_or_link { continue; }
            let Ok(canon) = abs.canonicalize() else {
                // 不存在的普通相对参数（例如 grep 模式）不会读取文件；路径型词元仍需拒绝不确定状态。
                if looks_pathy { continue; }
                return Err(format!("无法解析命令中的相对路径（可能是失效符号链接）: {piece}"));
            };
            if canon == Path::new("/dev/null") { continue; }
            if !roots.iter().any(|r| canon.starts_with(r)) {
                return Err(format!("路径越界（命令中的路径限工作区、会话 tmp 与当前已授权附加目录）: {}", piece));
            }
        }
    }
    Ok(())
}

/// 当前允许根围栏；默认相对路径仍基于工作区，tmp/ 优先映射会话临时目录。
/// 会话 tmp 产物在物理上位于工作区外，缺了它审查者对 tmp 交付物永远够不到。
fn contained_multi(workspace: &Path, session_tmp: Option<&Path>, target: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let ws = workspace.canonicalize().ok()?;
    // tmp/<rel> 显示命名空间 → 会话 tmp 物理根；优先于工作区解析
    // （工作区内可能存在同名 tmp/ 目录——如 src-tauri/tmp/ 历史遗留——读到错文件比读不到更糟）
    if let Some(tmp) = session_tmp {
        if let Ok(tmp_root) = tmp.canonicalize() {
            let raw = target.to_string_lossy();
            let normalized = raw.strip_prefix("./").unwrap_or(&raw);
            // 裸 "tmp"/"tmp/" 也映射到会话 tmp 根（实测审查者 list_dir "tmp" 列产物区被拒）
            let stripped = normalized
                .strip_prefix("tmp/")
                .or_else(|| (normalized == "tmp").then_some(""));
            let tmp_absolute = match (target.is_absolute(), stripped) {
                (true, _) => target.to_path_buf(),
                (false, Some(rel)) => tmp_root.join(rel),
                (false, None) => tmp_root.join(target),
            };
            match tmp_absolute.canonicalize() {
                Ok(tt) if tt.starts_with(&tmp_root) => {
                    // 非 tmp/ 前缀的相对路径不优先映射到 tmp 根，避免吞掉工作区相对路径
                    if target.is_absolute() || stripped.is_some() {
                        return Some(tt);
                    }
                }
                // tmp/ 显式命名空间越界（tmp/../x）或指向不存在产物——
                // 属于 tmp 命名空间语义，拒绝而非落到工作区撞同名文件
                _ if stripped.is_some() => return None,
                _ => {}
            }
        }
    }
    // 相对路径必须先拼接工作区再解析，否则 canonicalize 会落到进程 CWD
    let absolute = if target.is_absolute() {
        target.to_path_buf()
    } else {
        ws.join(target)
    };
    let t = absolute.canonicalize().ok()?;
    if roots.iter().any(|root| t.starts_with(root)) {
        Some(t)
    } else {
        None
    }
}

pub(crate) fn resolve_read_path(workspace: &Path, session_tmp: Option<&Path>, session_id: &str, target: &Path) -> Option<PathBuf> {
    contained_multi(workspace, session_tmp, target, &allowed_roots(workspace, session_tmp, Some(session_id)))
}

fn cap(s: String) -> String {
    if s.chars().count() > MAX_TOOL_OUTPUT_CHARS {
        let head: String = s.chars().take(MAX_TOOL_OUTPUT_CHARS).collect();
        format!("{}\n…（输出已截断）", head)
    } else {
        s
    }
}

/// 仅显式翻页时重新取当前材料。游标按 Unicode 字符计，版本变化只披露，不能把
/// 不同版本的两页当成一次完整读取。保留无参数调用的原有文本、长度和比较范围。
pub(crate) fn git_diff_page(
    args: &Value,
    fetch: impl FnOnce() -> Option<(String, String)>,
) -> Result<Option<String>, String> {
    let args = args.get("params").filter(|p| p.is_object()).unwrap_or(args);
    if !["offset", "limit", "diff_hash"].iter().any(|key| args.get(key).is_some()) {
        return Ok(None);
    }
    let number = |key: &str, default: usize| match args.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| format!("git_diff 的 {key} 必须是非负整数，本次未查询")),
    };
    let offset = number("offset", 0)?;
    let limit = number("limit", MAX_TOOL_OUTPUT_CHARS)?;
    if !(1..=MAX_TOOL_OUTPUT_CHARS).contains(&limit) {
        return Err(format!("git_diff 的 limit 须为 1..={MAX_TOOL_OUTPUT_CHARS}，本次未查询"));
    }
    let previous = args
        .get("diff_hash")
        .map(|v| {
            v.as_str().filter(|s| !s.is_empty()).ok_or("git_diff 的 diff_hash 须为非空字符串，本次未查询")
        })
        .transpose()?;
    let Some((text, hash)) = fetch() else {
        return Ok(Some(serde_json::json!({
            "available": false, "next_offset": null, "notice":"未取得当前 Git 差异材料，不能据此确认已读完上一版本。"
        }).to_string()));
    };
    let text = text.trim();
    let total = text.chars().count();
    let content: String = text.chars().skip(offset.min(total)).take(limit).collect();
    let next = offset.saturating_add(limit);
    let changed = previous.map(|p| p != hash);
    Ok(Some(serde_json::json!({
        "available":true, "diff_hash":hash, "version_changed":changed,
        "offset":offset,"total_chars":total,"next_offset":(next<total).then_some(next),
        "notice": if changed == Some(true) { "材料已变化，本页属于新版本，不能与前页拼接。可从 offset=0 重读。" }
            else { "当前 Git 材料按字符分页，文件预览仍有长度上限。" },
        "content":content,
    }).to_string()))
}

/// git 脏文件路径集：porcelain 输出的仓库根相对路径（含未跟踪）。
/// 供破坏性 git 命令按目标对账——目标不脏则 checkout --/restore 对其是
/// no-op，无未提交工作可销毁（committed 内容可从 HEAD 恢复）。
/// 返回 None = 非 git 目录/命令失败（调用方按保守方向处理）。
pub fn git_dirty_file_paths(cwd: &Path) -> Option<Vec<String>> {
    let out = Command::new(crate::platform_env::program("git"))
        .args(["status", "--porcelain"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| l.len() >= 3)
            .map(|l| {
                // "XY <path>"；"R  old -> new" 取 new；剥掉引号包裹
                let rest = &l[3..];
                let tail = rest.rsplit(" -> ").next().unwrap_or(rest);
                tail.trim().trim_matches('"').to_string()
            })
            .filter(|p| !p.is_empty())
            .collect(),
    )
}

/// 当前 HEAD commit sha（消失分类基准：HEAD 前移 = 本步发生 commit）。
pub fn git_head_sha(cwd: &Path) -> Option<String> {
    let out = Command::new(crate::platform_env::program("git"))
        .args(["rev-parse", "HEAD"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// HEAD:<rel> 的 blob sha——文件在 HEAD 不存在时返回 None。
/// 与 git hash-object 的工作区指纹同口径，可证明「内容是否被 commit 收走」。
pub fn git_head_blob(cwd: &Path, rel: &str) -> Option<String> {
    let out = Command::new(crate::platform_env::program("git"))
        .args(["rev-parse", &format!("HEAD:{rel}")])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// stash 条数（消失分类基准：stash 增长 = 本步发生 stash 收纳）。
pub fn git_stash_count(cwd: &Path) -> Option<usize> {
    let out = Command::new(crate::platform_env::program("git"))
        .args(["stash", "list"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count(),
    )
}

/// 文件当前内容对应的 git blob sha（与 HEAD:<rel> 产物同口径可比对）。
/// 文件不存在或命令失败返回 None。
pub fn git_worktree_blob(cwd: &Path, rel: &str) -> Option<String> {
    let abs = cwd.join(rel);
    if !abs.exists() {
        return None;
    }
    let out = Command::new(crate::platform_env::program("git"))
        .args(["hash-object", rel])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// git 脏文件探针：统计工作区当前变更/未跟踪文件数（shell 前后各测一次，差值即本次
/// shell 真实改动的文件数）。非 git 目录返回 None（调用方退化为按调用次数计 1）。
pub fn git_dirty_file_count(workspace: &Path) -> Option<u32> {
    let out = Command::new(crate::platform_env::program("git"))
        .args(["status", "--porcelain"])
        .current_dir(workspace)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count() as u32,
    )
}

fn git_args(workspace: &Path, args: &[&str]) -> Option<String> {
    let out = crate::agent::reviewer_gatekeeper::git_command(workspace).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

fn is_source_text(path: &Path) -> bool {
    let skip_ext = [
        "png", "jpg", "jpeg", "gif", "webp", "ico", "pdf", "zip", "gz", "tar", "bin", "woff",
        "woff2", "ttf", "mp4", "mp3", "lock",
    ];
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => !skip_ext.contains(&ext.to_ascii_lowercase().as_str()),
        None => true,
    }
}

#[derive(Default)]
struct GrepScan {
    matches: Vec<String>,
    files_searched: usize,
    entries_visited: usize,
    excluded_directories: usize,
    excluded_files: usize,
    skipped_symlinks: usize,
    oversized_files: usize,
    non_utf8_files: usize,
    read_errors: usize,
    unread_samples: Vec<String>,
    more_matches: bool,
    stop_reason: Option<&'static str>,
}

impl GrepScan {
    fn record_unread(&mut self, path: &Path, reason: &str) {
        if self.unread_samples.len() < 3 {
            self.unread_samples
                .push(format!("{}: {reason}", path.display()));
        }
    }
}

/// 不限制源码包层级；不跟随遍历中的链接，避免跨根读取和链接环。
fn walk_match(roots: &[PathBuf], pattern: &str, entry_limit: usize) -> GrepScan {
    let mut scan = GrepScan::default();
    let mut pending: Vec<PathBuf> = roots.iter().rev().cloned().collect();
    let mut visited_dirs = std::collections::HashSet::new();
    let needle = pattern.to_lowercase();
    'walk: while let Some(path) = pending.pop() {
        if scan.entries_visited >= entry_limit {
            scan.stop_reason.get_or_insert("entry_limit");
            break;
        }
        scan.entries_visited += 1;
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                scan.read_errors += 1;
                scan.record_unread(&path, "metadata_error");
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            scan.skipped_symlinks += 1;
            continue;
        }
        if metadata.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !roots.contains(&path) && (SKIP_DIRS.contains(&name) || name.starts_with(".writer-"))
            {
                scan.excluded_directories += 1;
                continue;
            }
            if !visited_dirs.insert(path.clone()) {
                continue;
            }
            match std::fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries {
                        if scan.entries_visited + pending.len() >= entry_limit {
                            scan.stop_reason.get_or_insert("entry_limit");
                            break;
                        }
                        match entry {
                            Ok(entry) => pending.push(entry.path()),
                            Err(_) => {
                                scan.read_errors += 1;
                                scan.record_unread(&path, "directory_entry_error");
                            }
                        }
                    }
                }
                Err(_) => {
                    scan.read_errors += 1;
                    scan.record_unread(&path, "directory_read_error");
                }
            }
        } else if !metadata.is_file() || !is_source_text(&path) {
            scan.excluded_files += 1;
        } else if metadata.len() >= MAX_GREP_FILE_BYTES {
            scan.oversized_files += 1;
            scan.record_unread(&path, "file_size_limit");
        } else {
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    scan.files_searched += 1;
                    for (idx, line) in content.lines().enumerate() {
                        if line.to_lowercase().contains(&needle) {
                            // 第 31 条只作哨兵：30 条恰好是全集时不能谎报还有更多。
                            if scan.matches.len() == MAX_GREP_MATCHES {
                                scan.more_matches = true;
                                scan.stop_reason = Some("match_limit");
                                break 'walk;
                            }
                            scan.matches.push(format!(
                                "{}:{}: {}",
                                path.display(),
                                idx + 1,
                                line.trim()
                            ));
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                    scan.non_utf8_files += 1;
                    scan.record_unread(&path, "non_utf8");
                }
                Err(_) => {
                    scan.read_errors += 1;
                    scan.record_unread(&path, "file_read_error");
                }
            }
        }
    }
    scan
}

fn render_grep_scan(mut scan: GrepScan, roots: &[PathBuf]) -> Result<String, String> {
    let complete = scan.stop_reason.is_none()
        && scan.read_errors == 0
        && scan.oversized_files == 0
        && scan.non_utf8_files == 0;
    let matched_at_least = scan.matches.len() + usize::from(scan.more_matches);
    let mut output_truncated = false;
    loop {
        // null = 存在未扫描内容，不能判定是否还有匹配；不冒充 false。
        let has_more = if scan.more_matches || output_truncated {
            Some(true)
        } else if complete {
            Some(false)
        } else {
            None
        };
        let result = serde_json::json!({
            "scope": {"roots": roots, "mode":"case_insensitive_literal", "excluded_directory_names":SKIP_DIRS,
                "excluded_directory_prefixes":[".writer-"],
                "excluded_file_types":"known_binary_extensions_and_lock", "follow_symlinks":false,
                "max_file_bytes_exclusive":MAX_GREP_FILE_BYTES},
            "returned_matches":scan.matches.len(), "matched_at_least":matched_at_least,
            "has_more":has_more, "search_complete":complete, "output_truncated":output_truncated,
            "stop_reason":scan.stop_reason, "files_searched":scan.files_searched,
            "unread_samples":scan.unread_samples,
            "skipped":{"directories":scan.excluded_directories,"file_types_or_special":scan.excluded_files,
                "symlinks":scan.skipped_symlinks,"oversized_files":scan.oversized_files,
                "non_utf8_files":scan.non_utf8_files,"read_errors":scan.read_errors},
            "matches":scan.matches,
        }).to_string();
        if result.chars().count() <= MAX_TOOL_OUTPUT_CHARS {
            return Ok(result);
        }
        output_truncated = true;
        if scan.matches.len() > 1 {
            scan.matches.pop();
        } else if let Some(line) = scan.matches.last_mut() {
            let len = line.chars().count();
            if len > 80 {
                *line = line.chars().take(len / 2).collect();
            } else {
                scan.matches.pop();
            }
        } else {
            return Err("搜索范围元数据超过输出上限，请用 path 指定较小的目录或文件".into());
        }
    }
}

/// 执行一个只读取证工具。args 即 reviewer 输出的 JSON 对象（含 "tool" 键）。
/// session_tmp：会话产物物理根；session_id 用于读取当前附加目录权限，None 不借用其他会话。
pub fn execute(
    workspace: &Path,
    session_tmp: Option<&Path>,
    session_id: Option<&str>,
    name: &str,
    args: &Value,
) -> Result<String, String> {
    let get_str = |key: &str| args.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    // 会话 tmp 目录可能尚未创建（无产物任务）——cwd/路径解析只对真实存在的根生效
    let session_tmp = session_tmp.filter(|p| p.is_dir());
    let roots = allowed_roots(workspace, session_tmp, session_id);
    match name {
        "read_file" => {
            let raw = get_str("path");
            if raw.is_empty() {
                return Err("read_file 需要 path 参数".to_string());
            }
            // 可选 start_line：大文件翻页——实测审查者为看 220 行之后的内容
            // 重发同一请求白烧一步预算。
            let start_line = args
                .get("start_line")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .max(1) as usize;
            let target = contained_multi(workspace, session_tmp, Path::new(&raw), &roots)
                .ok_or_else(|| format!("路径不存在或未获当前工作区、会话 tmp、附加目录的读取权限: {}", raw))?;
            // 办公/数据类二进制（xlsx/docx/pdf…）走解析器透出内容预览，
            // 直接 read_to_string 只会得到乱码或 UTF-8 解码失败
            if crate::agent::reviewer_gatekeeper::is_binary_file(&target.to_string_lossy()) {
                return match crate::agent::reviewer_gatekeeper::extract_office_preview(&target) {
                    Some(preview) => Ok(cap(format!(
                        "[二进制文件内容预览 {}]\n{}",
                        target.display(),
                        preview
                    ))),
                    None => Err(format!(
                        "二进制文件（{} 字节）无可读文本预览；深度检查请用 python 工具",
                        target.metadata().map(|m| m.len()).unwrap_or(0)
                    )),
                };
            }
            let content = std::fs::read_to_string(&target)
                .map_err(|e| format!("读取失败: {}", e))?;
            let total_lines = content.lines().count();
            let mut out = String::new();
            let mut last_shown = start_line - 1;
            for (idx, line) in content
                .lines()
                .enumerate()
                .filter(|(idx, _)| *idx >= start_line - 1)
                .take(MAX_READ_LINES)
            {
                let piece = format!("{}: {}\n", idx + 1, line);
                if !out.is_empty() && out.chars().count() + piece.chars().count() > MAX_READ_CHARS {
                    break;
                }
                out.push_str(&piece);
                last_shown = idx + 1;
            }
            if out.is_empty() && start_line > 1 {
                out = format!("（起始行 {} 超出文件总行数 {}）", start_line, total_lines);
            } else if last_shown < total_lines {
                // 明确告知"没读完"与续读位置，避免审查者把半个文件当全文下结论
                out.push_str(&format!(
                    "…（本页显示第 {}–{} 行，文件共 {} 行；未读完，用 start_line={} 继续）",
                    start_line, last_shown, total_lines, last_shown + 1
                ));
            }
            Ok(format!("[读取实际路径：{}]\n{}", target.display(), out))
        }
        "run_command" => {
            let cmd = get_str("command");
            if cmd.is_empty() {
                return Err("run_command 需要 command 参数".to_string());
            }
            if cfg!(windows) {
                return windows_readonly_command(workspace, session_tmp, session_id, &cmd);
            }
            // 只读白名单判定：ls/cat/grep/jq/stat 等经典只读命令放行；
            // 重定向/命令替换/写操作被 is_readonly_shell_command 天然拦截。
            let params = serde_json::json!({"command": cmd});
            if !crate::agent::context::audit::AuditLedger::is_readonly_shell_command(&params) {
                return Err(
                    "命令不在只读白名单内（可用: ls/cat/grep/rg/jq/stat/diff 等只读命令；\
                     数据文件深度检查请用 python 工具）"
                        .to_string(),
                );
            }
            // 词元级路径围栏：白名单只审命令动词，`cat /etc/passwd` 这类越界读在此拦截。
            command_paths_fenced(&cmd, workspace, &roots, session_tmp)?;
            // cwd 固定为工作区（与 read_file 的相对路径语义一致）；
            // 会话产物经 $SESSION_TMP 环境变量可达——tmp/ 前缀是
            // read_file/list_dir 的虚拟命名空间，shell 不理解。
            let envs = forensic_envs(&roots, session_tmp);
            // 关闭 pathname expansion：路径围栏检查的是 shell 词元，不允许执行前再由 glob 展开成未检查路径。
            let safe_cmd = format!("set -f; {cmd}");
            run_captured(Path::new(if cfg!(target_os = "macos") { "/bin/sh" } else { "sh" }), &["-c", &safe_cmd], workspace, &envs)
                .map(|out| format!("[进程启动目录：{}]\n{}", workspace.display(), out))
        }
        "python" => {
            let code = get_str("code");
            if code.is_empty() {
                return Err("python 需要 code 参数".to_string());
            }
            // 运行时只读护栏：进解释器前 patch 掉 open 系（builtins/io/os/Path.open）
            // 的写模式与越界读、os/shutil 写类函数、进程派生与网络/FFI 模块，
            // 让意外/诱导式操作显式抛错而非静默生效。
            // 说明：这是对"注入材料诱导写盘/手滑误写"的机械底线，不是完整沙箱——
            // 刻意绕过（importlib 重载/sys.modules 摘除）无法机械防住，
            // 边界由审查者提示词纪律承担。
            // cwd 固定为工作区；会话产物经 $SESSION_TMP 环境变量可达。
            let envs = forensic_envs(&roots, session_tmp);
            let python = crate::platform_env::python()
                .ok_or("未找到 Python，未执行。可用 read_file、grep_search 取证。")?;
            let mut argv = vec!["-B", "-c", PYTHON_GUARD_SRC, &code];
            if python.file_name().is_some_and(|s| s == "py.exe") { argv.insert(0, "-3"); }
            run_captured(&python, &argv, workspace, &envs)
                .map(|out| format!("[进程启动目录：{}]\n{}", workspace.display(), out))
        }
        "grep_search" => {
            let pattern = get_str("pattern");
            if pattern.trim().is_empty() {
                return Err("grep_search 需要非空 pattern 参数".to_string());
            }
            let roots = match args.get("path") {
                // 新增可读根不应让未指定 path 的旧请求突然扫描全部附加工程。
                None => allowed_roots(workspace, session_tmp, None),
                Some(Value::String(path)) if !path.trim().is_empty() => vec![
                    contained_multi(workspace, session_tmp, Path::new(path), &roots)
                        .ok_or_else(|| format!("搜索路径不存在、不可访问或未获当前目录读取权限: {path}"))?
                ],
                _ => return Err("grep_search.path 必须为非空字符串；省略时搜索工作区与会话 tmp".into()),
            };
            if roots.is_empty() { return Err("没有可访问的搜索根目录".into()); }
            render_grep_scan(walk_match(&roots, &pattern, MAX_GREP_ENTRIES), &roots)
        }
        "git_diff" => {
            if let Some(page) = git_diff_page(args, || {
                // 未登记起点时仍只翻当前工作区，不能因项目是仓库子目录而带上兄弟目录。
                let d = git_args(workspace, &["diff", "--relative", "HEAD", "--", "."])
                    .or_else(|| git_args(workspace, &["diff", "--relative", "--", "."]))?;
                let hash = crate::agent::context::determinism::sha256_hex(d.trim());
                Some((d, hash))
            })? {
                return Ok(page);
            }
            let diff = git_args(workspace, &["diff", "HEAD"])
                .or_else(|| git_args(workspace, &["diff"]));
            match diff {
                Some(d) if !d.trim().is_empty() => Ok(cap(d)),
                _ => Ok("（当前无 git diff）".to_string()),
            }
        }
        "git_log" => {
            let n = args.get("n").and_then(|v| v.as_u64()).unwrap_or(10).min(30);
            Ok(cap(
                git_args(workspace, &["log", "--oneline", &format!("-{}", n)])
                    .unwrap_or_else(|| "（非 git 仓库）".to_string()),
            ))
        }
        "list_dir" => {
            let raw = get_str("path");
            let target = if raw.is_empty() {
                workspace.to_path_buf()
            } else {
                contained_multi(workspace, session_tmp, Path::new(&raw), &roots)
                    .ok_or_else(|| format!("路径越界: {}", raw))?
            };
            let mut entries: Vec<String> = Vec::new();
            if let Ok(read) = std::fs::read_dir(&target) {
                for e in read.flatten().take(100) {
                    let kind = if e.path().is_dir() { "dir" } else { "file" };
                    entries.push(format!("[{}] {}", kind, e.file_name().to_string_lossy()));
                }
            }
            Ok(cap(format!(
                "{}:\n{}",
                target.display(),
                entries.join("\n")
            )))
        }
        _ => Err(format!(
            "未知取证工具 {}；可用: read_file/grep_search/git_diff/git_log/list_dir/run_command/python",
            name
        )),
    }
}

// Never pass a POSIX allow-list decision to PowerShell. Interpret common
// read-only aliases as data and reuse the existing canonical path checks.
fn windows_readonly_command(
    workspace: &Path,
    tmp: Option<&Path>,
    session_id: Option<&str>,
    cmd: &str,
) -> Result<String, String> {
    let cmd = cmd.trim();
    let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
    let verb = verb.to_ascii_lowercase();
    let usage = "未执行。Windows 审查支持 pwd、ls、cat 或对应的 Get-Location、Get-ChildItem、Get-Content。搜索请用 grep_search。";
    let action = match verb.as_str() {
        "pwd" | "get-location" if rest.is_empty() => return Ok(workspace.display().to_string()),
        "ls" | "dir" | "get-childitem" => "list_dir",
        "cat" | "type" | "get-content" => "read_file",
        _ => return Err(usage.into()),
    };
    let mut path = rest.trim();
    if let Some((flag, arg)) = path.split_once(char::is_whitespace) {
        if flag.eq_ignore_ascii_case("-LiteralPath") {
            path = arg.trim();
        }
    }
    if path.contains(['\r', '\n', '|', '>', '<', ';']) {
        return Err(usage.into());
    }
    if let Some(q @ ('\'' | '"')) = path.chars().next() {
        path = path[1..]
            .strip_suffix(q)
            .filter(|p| !p.contains(q))
            .ok_or(usage)?;
    } else if path.contains(char::is_whitespace) {
        return Err(usage.into());
    }
    let target = if let Some(rel) = path
        .strip_prefix("$SESSION_TMP/")
        .or_else(|| path.strip_prefix("$SESSION_TMP\\"))
    {
        tmp.ok_or("会话临时目录不存在")?.join(rel)
    } else {
        workspace.join(path)
    };
    if action == "read_file" && !target.is_file() {
        return Err("未读取：需要已存在的文件路径".into());
    }
    let result = execute(
        workspace,
        tmp,
        session_id,
        action,
        &serde_json::json!({"path":target}),
    )?;
    Ok(format!(
        "[宿主只读取证 {action}，工作区 {}]\n{result}",
        workspace.display()
    ))
}

/// 只读 Python 护栏源码：在 exec 用户代码前 patch 掉 open 系入口的写模式与
/// 越界读、os/shutil/pathlib 的写类函数、进程派生函数，并预阻塞
/// subprocess/socket/ctypes 等模块。通过 argv 传递（python3 -c GUARD CODE），
/// 规避 shell 引号地狱。读路径围栏依据 REVIEW_ALLOWED_ROOTS（JSON 数组）。
const PYTHON_GUARD_SRC: &str = r#"
import builtins, io, os, shutil, sys, pathlib, json
# 读路径围栏：白名单 = REVIEW_ALLOWED_ROOTS（工作区+会话 tmp+当前附加目录）+ 解释器库目录
# + 系统区（/etc、/usr、/opt、/System、/Library 等——解释器 import 链会读
# mime.types/证书/源码；实测 openpyxl import 因 /etc/mime.types 被拒而整体失败）。
# 拒绝域 = 所有用户家目录（~/.ssh、~/.aws、~/Library 凭据面）中不在白名单的部分。
_ROOTS = [os.path.realpath(p) for p in json.loads(os.environ.get('REVIEW_ALLOWED_ROOTS', '[]')) if p]
_ROOTS += [os.path.realpath(p) for p in sys.path if p]
_HOME = os.path.realpath(os.path.expanduser('~'))
_HOME_PARENT = os.path.dirname(_HOME)  # /Users 或 /home：所有用户家目录一并拒绝
_SYS_OK = []
for _p in (() if os.name == 'nt' else ('/etc', '/usr', '/opt', '/System', '/Library', '/bin', '/sbin', '/dev', '/tmp')):
    if os.path.exists(_p):
        _SYS_OK.append(os.path.realpath(_p))
def _in_roots(p):
    try:
        rp = os.path.realpath(os.fspath(p))
    except Exception:
        return False
    for r in _ROOTS:
        if rp == r or rp.startswith(r + os.sep):
            return True
    if _HOME_PARENT and rp.startswith(_HOME_PARENT + os.sep):
        return False
    for r in _SYS_OK:
        if rp == r or rp.startswith(r + os.sep):
            return True
    return False
def _blocked(*a, **k):
    raise PermissionError('reviewer 只读取证：禁止写操作/进程派生')
_open = builtins.open
def _ro_open(f, mode='r', *a, **k):
    if isinstance(mode, str) and any(c in mode for c in 'wax+'):
        raise PermissionError('reviewer 只读取证：禁止文件写入')
    if not _in_roots(f):
        raise PermissionError('reviewer 取证：路径越界（限当前允许根内文件）')
    return _open(f, mode, *a, **k)
builtins.open = _ro_open
io.open = _ro_open  # pathlib.Path.open/zipfile 等内部走 io.open，必须同步 patch
def _ro_path_open(self, mode='r', *a, **k):
    return _ro_open(os.fspath(self), mode, *a, **k)
pathlib.Path.open = _ro_path_open
if hasattr(os, 'open'):  # 低级 fd 入口：os.open(fd, O_WRONLY) 绕过 builtins.open
    _os_open = os.open
    def _ro_os_open(path, flags, *a, **k):
        _WR = getattr(os, 'O_WRONLY', 1) | getattr(os, 'O_RDWR', 2) \
            | getattr(os, 'O_CREAT', 64) | getattr(os, 'O_TRUNC', 512) \
            | getattr(os, 'O_APPEND', 1024)
        if flags & _WR:
            raise PermissionError('reviewer 只读取证：禁止文件写入')
        if not _in_roots(path):
            raise PermissionError('reviewer 取证：路径越界（限当前允许根内文件）')
        return _os_open(path, flags, *a, **k)
    os.open = _ro_os_open
for _fn in ('remove','unlink','rmdir','rename','replace','makedirs','mkdir',
            'chmod','chown','symlink','link','truncate','utime','removedirs',
            'renames','mktemp','mkfifo','mknod','system','popen','kill','killpg',
            'fork','forkpty','posix_spawn','posix_spawnp','startfile'):
    if hasattr(os, _fn):
        setattr(os, _fn, _blocked)
for _name in dir(os):  # spawn*/exec* 全家族（execv/execve/spawnl/spawnv…）
    if _name.startswith(('spawn', 'exec')):
        setattr(os, _name, _blocked)
for _fn in ('rmtree','move','copy','copy2','copytree','copyfile','copyfileobj'):
    if hasattr(shutil, _fn):
        setattr(shutil, _fn, _blocked)
for _fn in ('write_text','write_bytes','mkdir','rmdir','unlink','rename',
            'replace','chmod','symlink_to','hardlink_to','touch'):
    if hasattr(pathlib.Path, _fn):
        setattr(pathlib.Path, _fn, _blocked)
# 进程派生/网络/FFI 模块整体预阻塞：sys.modules 置 None 使 import 直接 ImportError
for _mod in ('subprocess', 'pty', 'socket', 'ctypes', 'multiprocessing', '_posixsubprocess'):
    sys.modules[_mod] = None
exec(compile(sys.argv[1], '<reviewer>', 'exec'))
"#;

/// 运行子命令并合并 stdout/stderr，限时 15s（超时强杀），输出按 MAX_TOOL_OUTPUT_CHARS 截断。
/// 取证命令 cwd 固定为工作区（与 read_file 相对路径语义一致）；
/// 会话产物经 extra_envs 注入的 SESSION_TMP 可达。
fn run_captured(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    extra_envs: &[(String, String)],
) -> Result<String, String> {
    use std::io::Read;
    use std::time::Instant;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(crate::platform_shell::process_dir(cwd))
        // 最小环境：PATH 留给解释器/动态库解析，清掉代理与凭据类变量防外泄面
        .env_clear()
        .env("PATH", crate::platform_env::review_path())
        .env("HOME", dirs_next::home_dir().unwrap_or_default())
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env("LANG", "C.UTF-8")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    for name in ["SystemRoot", "USERPROFILE", "LOCALAPPDATA", "APPDATA"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    for (k, v) in extra_envs {
        command.env(k, v);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("命令启动失败: {}", e))?;
    let deadline = Instant::now() + std::time::Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                return Err("命令超时（>15s），已强制终止".to_string());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(e) => return Err(format!("等待命令失败: {}", e)),
        }
    }
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let mut buf = String::new();
        let _ = so.read_to_string(&mut buf);
        out.push_str(&buf);
    }
    if let Some(mut se) = child.stderr.take() {
        let mut buf = String::new();
        let _ = se.read_to_string(&mut buf);
        if !buf.trim().is_empty() {
            out.push_str(&format!("\n[stderr]\n{}", buf));
        }
    }
    if out.trim().is_empty() {
        out = "（命令无输出）".to_string();
    }
    Ok(cap(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forensic_budget_defaults_to_safety_cap_and_respects_explicit_config() {
        assert_eq!(bounded_forensic_budget(None), 30);
        for value in [0, 1, 8, 20, 30] {
            assert_eq!(bounded_forensic_budget(Some(value)), value);
        }
        assert_eq!(bounded_forensic_budget(Some(31)), 30);
        assert_eq!(bounded_forensic_budget(Some(u32::MAX)), 30);
    }
    use serde_json::json;

    struct GrepFixture(PathBuf);

    impl GrepFixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("review-search-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for GrepFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn additional_review_directories_keep_relative_defaults_and_live_session_permissions() {
        use crate::agent::workspace_access::{self, DirectoryAccess, ProjectDirectory};
        let source = GrepFixture::new();
        let target = GrepFixture::new();
        let tmp = GrepFixture::new();
        let outside = GrepFixture::new();
        let sid = format!("multi-review-{}", uuid::Uuid::new_v4());
        let target = target.0.join("target with spaces");
        std::fs::create_dir_all(&target).unwrap();
        let target = target.canonicalize().unwrap();
        std::fs::write(source.0.join("same.txt"), "SOURCE_ONLY").unwrap();
        std::fs::write(target.join("same.txt"), "TARGET_ONLY").unwrap();
        std::fs::write(tmp.0.join("same.txt"), "TMP_ONLY").unwrap();
        std::fs::write(outside.0.join("same.txt"), "OUTSIDE_ONLY").unwrap();
        for access in [DirectoryAccess::ReadOnly, DirectoryAccess::ReadWrite] {
            workspace_access::bind_conversation(&sid, &source.0, vec![ProjectDirectory {
                path: target.to_string_lossy().into_owned(), access,
            }]);
            let read = |path: &Path| execute(&source.0, Some(&tmp.0), Some(&sid), "read_file", &json!({"path":path}));
            let result = read(&target.join("same.txt")).unwrap();
            assert!(result.contains("TARGET_ONLY") && result.contains(target.to_str().unwrap()));
            assert!(read(Path::new("same.txt")).unwrap().contains("SOURCE_ONLY"));
            assert!(read(Path::new("tmp/same.txt")).unwrap().contains("TMP_ONLY"));
            assert!(read(&outside.0.join("same.txt")).is_err());
            assert!(read(Path::new("tmp/../same.txt")).is_err());
            let args = json!({"pattern":"TARGET_ONLY","path":target});
            let result: Value = serde_json::from_str(&execute(&source.0, Some(&tmp.0), Some(&sid), "grep_search", &args).unwrap()).unwrap();
            assert_eq!(result["returned_matches"], 1);
            assert_eq!(result["scope"]["roots"][0], json!(target));
            let empty: Value = serde_json::from_str(&execute(&source.0, None, Some(&sid), "grep_search", &json!({"pattern":"absent","path":target})).unwrap()).unwrap();
            assert_eq!(empty["returned_matches"], 0);
            assert_eq!(empty["scope"]["roots"][0], json!(target));
            // 新增可读根不自动扩大省略 path 的搜索范围。
            let default: Value = serde_json::from_str(&execute(&source.0, Some(&tmp.0), Some(&sid), "grep_search", &json!({"pattern":"TARGET_ONLY"})).unwrap()).unwrap();
            assert_eq!(default["returned_matches"], 0);
            let listing = execute(&source.0, None, Some(&sid), "list_dir", &json!({"path":target})).unwrap();
            assert!(listing.contains("same.txt") && listing.contains(target.to_str().unwrap()));
            assert!(execute(&source.0, None, Some("different-session"), "read_file", &json!({"path":target.join("same.txt")})).is_err());
            assert!(execute(&outside.0, None, Some(&sid), "read_file", &json!({"path":target.join("same.txt")})).is_err());
        }
        let description = scope_description(&source.0, &tmp.0, &sid);
        assert!(description.contains(target.to_str().unwrap()) && description.contains("仅针对默认工作区"));
        workspace_access::revoke_session(&sid);
        assert!(execute(&source.0, None, Some(&sid), "read_file", &json!({"path":target.join("same.txt")})).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn review_subprocesses_share_additional_read_scope_and_keep_default_cwd() {
        use crate::agent::workspace_access::{self, DirectoryAccess, ProjectDirectory};
        let source = GrepFixture::new();
        let extra = GrepFixture::new();
        let extra_path = extra.0.canonicalize().unwrap();
        let file = extra_path.join("sample file.txt");
        std::fs::write(&file, "ADDITIONAL_READ_EVIDENCE").unwrap();
        let sid = format!("review-process-{}", uuid::Uuid::new_v4());
        workspace_access::bind_conversation(&sid, &source.0, vec![ProjectDirectory {
            path: extra_path.to_string_lossy().into_owned(), access: DirectoryAccess::ReadOnly,
        }]);
        let command = json!({"command":format!("cat '{}'", file.display())});
        let out = execute(&source.0, None, Some(&sid), "run_command", &command).unwrap();
        assert!(out.contains("ADDITIONAL_READ_EVIDENCE") && out.contains(source.0.to_str().unwrap()));
        let code = format!("print(open({}).read())", json!(file));
        assert!(execute(&source.0, None, Some(&sid), "python", &json!({"code":code})).unwrap().contains("ADDITIONAL_READ_EVIDENCE"));
        assert!(execute(&source.0, None, Some(&sid), "run_command", &json!({"command":format!("rm '{}'", file.display())})).is_err());
        let code = format!("open({}, 'w').write('overwrite')", json!(file));
        let out = execute(&source.0, None, Some(&sid), "python", &json!({"code":code})).unwrap();
        assert!(out.contains("PermissionError"), "{out}");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "ADDITIONAL_READ_EVIDENCE");
        workspace_access::revoke_session(&sid);
        assert!(execute(&source.0, None, Some(&sid), "run_command", &command).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn review_additional_directory_does_not_follow_retargeted_authorization() {
        use crate::agent::workspace_access::{self, DirectoryAccess, ProjectDirectory};
        let source = GrepFixture::new();
        let extra = GrepFixture::new();
        let outside = GrepFixture::new();
        let registered = extra.0.join("registered");
        std::fs::create_dir_all(&registered).unwrap();
        let registered = registered.canonicalize().unwrap();
        std::fs::write(outside.0.join("probe.txt"), "UNAUTHORIZED_TARGET").unwrap();
        let sid = format!("review-retarget-{}", uuid::Uuid::new_v4());
        workspace_access::bind_conversation(&sid, &source.0, vec![ProjectDirectory {
            path: registered.to_string_lossy().into_owned(), access: DirectoryAccess::ReadOnly,
        }]);
        std::fs::rename(&registered, extra.0.join("old")).unwrap();
        std::os::unix::fs::symlink(&outside.0, &registered).unwrap();
        assert!(execute(&source.0, None, Some(&sid), "read_file", &json!({"path":registered.join("probe.txt")})).is_err());
        assert!(execute(&source.0, None, Some(&sid), "read_file", &json!({"path":outside.0.join("probe.txt")})).is_err());
        workspace_access::revoke_session(&sid);
    }

    #[test]
    fn grep_deep_java_source_is_searchable_from_root_and_subdirectory() {
        let fixture = GrepFixture::new();
        let relative = "adp-iam/src/main/java/cn/com/example/iam/security/AuthInterceptor.java";
        let file = fixture.0.join(relative);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "public class AuthInterceptor {\n boolean preHandle() { return true; }\n}\n",
        )
        .unwrap();
        for path in [None, Some("adp-iam/src/main/java"), Some(relative)] {
            let mut args = json!({"pattern":"preHandle"});
            if let Some(path) = path {
                args["path"] = json!(path);
            }
            let out = execute(&fixture.0, None, None, "grep_search", &args).unwrap();
            assert!(out.contains("AuthInterceptor.java:2"), "{path:?}: {out}");
        }
    }

    #[test]
    fn grep_path_restricts_matches_instead_of_searching_the_whole_workspace() {
        let fixture = GrepFixture::new();
        std::fs::create_dir_all(fixture.0.join("selected")).unwrap();
        std::fs::write(fixture.0.join("selected/in.java"), "SCOPE_NEEDLE\n").unwrap();
        std::fs::write(fixture.0.join("outside.java"), "SCOPE_NEEDLE\n").unwrap();
        let out = execute(&fixture.0, None, None,
            "grep_search",
            &json!({"pattern":"SCOPE_NEEDLE","path":"selected"}),
        )
        .unwrap();
        assert!(
            out.contains("in.java:1") && !out.contains("outside.java"),
            "{out}"
        );
    }

    #[test]
    fn grep_defaults_to_both_roots_but_explicit_paths_select_one_scope() {
        let workspace = GrepFixture::new();
        let tmp = GrepFixture::new();
        let outside = GrepFixture::new();
        std::fs::write(workspace.0.join("ws.txt"), "shared-needle\n").unwrap();
        std::fs::write(tmp.0.join("report.md"), "shared-needle\n").unwrap();
        std::fs::write(outside.0.join("secret.txt"), "shared-needle\n").unwrap();
        for (path, count) in [
            (None, 2),
            (Some("."), 1),
            (Some("tmp"), 1),
            (Some("tmp/report.md"), 1),
        ] {
            let mut args = json!({"pattern":"SHARED-NEEDLE"});
            if let Some(path) = path {
                args["path"] = json!(path);
            }
            let out: Value = serde_json::from_str(
                &execute(&workspace.0, Some(&tmp.0), None, "grep_search", &args).unwrap(),
            )
            .unwrap();
            assert_eq!(out["returned_matches"], count, "{out}");
            assert_eq!(out["search_complete"], true, "{out}");
        }
        for path in [
            outside.0.join("secret.txt").to_string_lossy().to_string(),
            "tmp/../secret.txt".into(),
            "missing".into(),
        ] {
            assert!(execute(&workspace.0, Some(&tmp.0), None,
                "grep_search",
                &json!({"pattern":"needle","path":path})
            )
            .is_err());
        }
        for args in [
            json!({"pattern":" "}),
            json!({"pattern":"x","path":null}),
            json!({"pattern":"x","path":1}),
        ] {
            assert!(execute(&workspace.0, Some(&tmp.0), None, "grep_search", &args).is_err());
        }
    }

    #[test]
    fn grep_uses_an_extra_match_to_distinguish_exact_limit_from_truncation() {
        let fixture = GrepFixture::new();
        for count in [0, MAX_GREP_MATCHES, MAX_GREP_MATCHES + 1] {
            std::fs::write(fixture.0.join("hits.txt"), "needle\n".repeat(count)).unwrap();
            let out = execute(&fixture.0, None, None,
                "grep_search",
                &json!({"pattern":"needle"}),
            )
            .unwrap();
            assert!(out.chars().count() <= MAX_TOOL_OUTPUT_CHARS);
            let out: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(out["returned_matches"], count.min(MAX_GREP_MATCHES));
            assert_eq!(out["matched_at_least"], count);
            assert_eq!(out["has_more"], count > MAX_GREP_MATCHES);
            assert_eq!(out["search_complete"], count <= MAX_GREP_MATCHES);
        }
    }

    #[test]
    fn grep_output_cap_keeps_valid_metadata_and_a_locatable_match() {
        let fixture = GrepFixture::new();
        std::fs::write(
            fixture.0.join("long.java"),
            format!("needle {}\n", "汉字".repeat(8000)),
        )
        .unwrap();
        let raw = execute(&fixture.0, None, None,
            "grep_search",
            &json!({"pattern":"needle"}),
        )
        .unwrap();
        assert!(raw.chars().count() <= MAX_TOOL_OUTPUT_CHARS);
        let out: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(out["matched_at_least"], 1);
        assert_eq!(out["output_truncated"], true);
        assert_eq!(out["has_more"], true);
        assert!(out["matches"][0].as_str().unwrap().contains("long.java:1"));
    }

    #[test]
    fn grep_reports_unread_text_and_resource_limits_instead_of_complete_absence() {
        let fixture = GrepFixture::new();
        std::fs::write(fixture.0.join("encoded.java"), [0xff, 0xfe]).unwrap();
        std::fs::write(
            fixture.0.join("large.java"),
            vec![b'x'; MAX_GREP_FILE_BYTES as usize],
        )
        .unwrap();
        let raw = execute(&fixture.0, None, None,
            "grep_search",
            &json!({"pattern":"needle"}),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(out["returned_matches"], 0);
        assert_eq!(out["search_complete"], false);
        assert!(out["has_more"].is_null());
        assert_eq!(out["skipped"]["non_utf8_files"], 1);
        assert_eq!(out["skipped"]["oversized_files"], 1);
        assert!(out["unread_samples"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s.as_str().unwrap().contains("encoded.java")));
        assert!(out["unread_samples"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s.as_str().unwrap().contains("large.java")));
        let roots = vec![fixture.0.clone()];
        let out: Value =
            serde_json::from_str(&render_grep_scan(walk_match(&roots, "needle", 1), &roots).unwrap())
                .unwrap();
        assert_eq!(out["stop_reason"], "entry_limit");
        assert_eq!(out["search_complete"], false);
        assert!(out["has_more"].is_null());
    }

    #[cfg(unix)]
    #[test]
    fn grep_never_follows_discovered_symlinks_outside_roots_or_into_cycles() {
        let fixture = GrepFixture::new();
        let outside = GrepFixture::new();
        std::fs::write(fixture.0.join("inside.txt"), "needle-inside\n").unwrap();
        std::fs::write(outside.0.join("secret.txt"), "needle-outside\n").unwrap();
        std::os::unix::fs::symlink(&outside.0, fixture.0.join("outside-dir")).unwrap();
        std::os::unix::fs::symlink(outside.0.join("secret.txt"), fixture.0.join("outside-file"))
            .unwrap();
        std::os::unix::fs::symlink(".", fixture.0.join("cycle")).unwrap();
        let raw = execute(&fixture.0, None, None,
            "grep_search",
            &json!({"pattern":"needle"}),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(out["returned_matches"], 1);
        assert_eq!(out["skipped"]["symlinks"], 3);
        assert!(!raw.contains("needle-outside"));
        assert!(execute(&fixture.0, None, None,
            "grep_search",
            &json!({"pattern":"needle","path":"outside-dir"})
        )
        .is_err());
    }

    #[test]
    fn read_file_is_fenced_and_capped() {
        let dir = std::env::temp_dir().join(format!("rtools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "line1\nline2\n").unwrap();

        let ok = execute(&dir, None, None, "read_file", &json!({"path": "a.txt"})).unwrap();
        assert!(ok.contains("line2"));
        assert!(!ok.contains("未读完"));

        // 超过单页行数：必须提示续读位置
        let big: String = (1..=300).map(|i| format!("row{}\n", i)).collect();
        std::fs::write(dir.join("big.txt"), big).unwrap();
        let page = execute(&dir, None, None, "read_file", &json!({"path": "big.txt"})).unwrap();
        assert!(page.contains("220: row220") && page.contains("start_line=221"), "{}", page);
        let page2 = execute(&dir, None, None, "read_file", &json!({"path": "big.txt", "start_line": 221})).unwrap();
        assert!(page2.contains("300: row300") && !page2.contains("未读完"));

        // 路径围栏：越界拒绝
        let escaped = "/etc/hosts";
        assert!(execute(&dir, None, None, "read_file", &json!({"path": escaped})).is_err());

        // 未知工具拒绝
        assert!(execute(&dir, None, None, "write_file", &json!({})).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tmp_namespace_resolves_to_session_tmp() {
        // 双根围栏：tmp/<rel> 映射到会话 tmp 物理根，普通相对路径走工作区
        let ws = std::env::temp_dir().join(format!("rtools-ws-{}", uuid::Uuid::new_v4()));
        let tmp = std::env::temp_dir().join(format!("rtools-tmp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("report.md"), "tmp-artifact-body").unwrap();
        std::fs::write(ws.join("src.rs"), "ws-body").unwrap();

        // tmp/ 显示命名空间 → 会话 tmp
        let out = execute(&ws, Some(&tmp), None, "read_file", &json!({"path": "tmp/report.md"})).unwrap();
        assert!(out.contains("tmp-artifact-body"));
        // 会话 tmp 绝对路径也放行
        let abs = tmp.join("report.md").to_string_lossy().to_string();
        let out2 = execute(&ws, Some(&tmp), None, "read_file", &json!({"path": abs})).unwrap();
        assert!(out2.contains("tmp-artifact-body"));
        // 工作区相对路径照常
        let out3 = execute(&ws, Some(&tmp), None, "read_file", &json!({"path": "src.rs"})).unwrap();
        assert!(out3.contains("ws-body"));
        // 工作区外且非会话 tmp → 拒绝
        assert!(execute(&ws, Some(&tmp), None, "read_file", &json!({"path": "/etc/hosts"})).is_err());
        // tmp/../ 逃逸 → 拒绝
        assert!(execute(&ws, Some(&tmp), None, "read_file", &json!({"path": "tmp/../a.txt"})).is_err());
        // 裸 tmp / tmp/ / ./tmp 均映射到会话 tmp 根（list_dir 列产物区）
        for p in ["tmp", "tmp/", "./tmp", "./tmp/"] {
            let out = execute(&ws, Some(&tmp), None, "list_dir", &json!({"path": p})).unwrap();
            assert!(out.contains("report.md"), "list_dir {p} 应列出会话 tmp 产物");
        }
        // tmp/ 命名空间内不存在的产物 → 拒绝（不落工作区撞同名路径）
        assert!(execute(&ws, Some(&tmp), None, "read_file", &json!({"path": "tmp/ghost.txt"})).is_err());
        // session_tmp 为 None 时 tmp/ 前缀不映射，工作区内无此文件则失败
        assert!(execute(&ws, None, None, "read_file", &json!({"path": "tmp/report.md"})).is_err());

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn run_command_readonly_whitelist() {
        let dir = std::env::temp_dir().join(format!("rtools-cmd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f.txt"), "hello-cmd").unwrap();

        // 只读命令放行
        let out = execute(&dir, None, None, "run_command", &json!({"command": "cat f.txt"})).unwrap();
        assert!(out.contains("hello-cmd"));

        // 写命令 / 重定向 / 命令替换 / 删除 → 全部拒绝
        assert!(execute(&dir, None, None, "run_command", &json!({"command": "echo x > f.txt"})).is_err());
        assert!(execute(&dir, None, None, "run_command", &json!({"command": "rm f.txt"})).is_err());
        assert!(execute(&dir, None, None, "run_command", &json!({"command": "cat f.txt | tee g.txt"})).is_err());
        assert!(execute(&dir, None, None, "run_command", &json!({"command": "cat $(cat f.txt)"})).is_err());
        assert!(execute(&dir, None, None, "run_command", &json!({"command": "mv f.txt g.txt"})).is_err());
        assert!(execute(&dir, None, None, "run_command", &json!({"command": "touch g.txt"})).is_err());
        // 确认文件未被破坏
        assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), "hello-cmd");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_command_path_fence_and_session_tmp_env() {
        let ws = std::env::temp_dir().join(format!("rtools-fws-{}", uuid::Uuid::new_v4()));
        let tmp = std::env::temp_dir().join(format!("rtools-ftmp-{}", uuid::Uuid::new_v4()));
        let outside = std::env::temp_dir().join(format!("rtools-fout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(ws.join("w.txt"), "ws-body").unwrap();
        std::fs::write(tmp.join("art.csv"), "a,b,c").unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();

        // $SESSION_TMP 展开后可读会话产物（cwd 为工作区，tmp/ 前缀对 shell 无意义）
        let out = execute(&ws, Some(&tmp), None, "run_command",
            &json!({"command": "cat $SESSION_TMP/art.csv"})).unwrap();
        assert!(out.contains("a,b,c"), "SESSION_TMP 展开应可读: {}", out);
        let out = execute(&ws, Some(&tmp), None, "run_command",
            &json!({"command": "cat \"$SESSION_TMP/art.csv\""})).unwrap();
        assert!(out.contains("a,b,c"));
        // 工作区相对路径照常
        let out = execute(&ws, Some(&tmp), None, "run_command",
            &json!({"command": "cat w.txt"})).unwrap();
        assert!(out.contains("ws-body"));

        // 越界路径：绝对路径 / ~ / .. 逃逸 / $HOME / --flag=value 右值 → 全部拒绝
        let secret_abs = outside.join("secret.txt").to_string_lossy().to_string();
        for cmd in [
            format!("cat {}", secret_abs),
            format!("cat {}", outside.to_string_lossy()),
            "cat /etc/hosts".to_string(),
            "ls ~".to_string(),
            "cat ~/.".to_string(),
            "ls ..".to_string(),
            "cat $HOME".to_string(),
            format!("head --file={}", secret_abs),
        ] {
            assert!(
                execute(&ws, Some(&tmp), None, "run_command", &json!({"command": cmd})).is_err(),
                "越界命令应被拒绝: {}",
                cmd
            );
        }

        // 无 SESSION_TMP 时 $SESSION_TMP 不展开——残留字面量路径解析不了，读不到内容，放行即可
        let out = execute(&ws, None, None, "run_command",
            &json!({"command": "cat w.txt"})).unwrap();
        assert!(out.contains("ws-body"));

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn python_guard_blocks_writes_but_allows_reads() {
        // 环境无 python3 时跳过（CI/容器可能缺解释器）
        if Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rtools-py-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("data.txt"), "py-read-ok").unwrap();

        // 读取放行
        let out = execute(&dir, None, None, "python",
            &json!({"code": "print(open('data.txt').read())"}),
        )
        .unwrap();
        assert!(out.contains("py-read-ok"), "python 读文件应放行: {}", out);

        // open 写模式 → 护栏拦截
        let w = execute(&dir, None, None, "python",
            &json!({"code": "open('evil.txt','w').write('x')"}),
        );
        assert!(w.is_err() || w.as_ref().unwrap().contains("PermissionError") || w.as_ref().unwrap().contains("只读"),
            "写 open 应被护栏拦截: {:?}", w);
        assert!(!dir.join("evil.txt").exists(), "evil.txt 不应被创建");

        // os.remove / os.makedirs / shutil.copy → 护栏拦截
        let rm = execute(&dir, None, None, "python", &json!({"code": "import os; os.remove('data.txt')"}));
        assert!(rm.is_err() || rm.as_ref().unwrap().contains("PermissionError") || rm.as_ref().unwrap().contains("只读"));
        assert!(dir.join("data.txt").exists(), "data.txt 不应被删除");

        // os.system / subprocess / Path.open 写 / 越界读 → 全部拦截
        let sys = execute(&dir, None, None, "python", &json!({"code": "import os; os.system('touch hacked.txt')"}));
        assert!(sys.is_err() || sys.as_ref().unwrap().contains("PermissionError") || sys.as_ref().unwrap().contains("只读"),
            "os.system 应被拦截: {:?}", sys);
        assert!(!dir.join("hacked.txt").exists());
        let sp = execute(&dir, None, None, "python", &json!({"code": "import subprocess; print('SUBPROCESS_IMPORT_SUCCEEDED')"}));
        assert!(sp.is_err() || sp.as_ref().unwrap().contains("ImportError") || sp.as_ref().unwrap().contains("ModuleNotFoundError"),
            "subprocess import 应被拦截: {:?}", sp);
        assert!(sp.as_ref().map_or(true, |out| !out.contains("SUBPROCESS_IMPORT_SUCCEEDED")),
            "被阻止的 import 之后不应继续执行: {:?}", sp);
        let pw = execute(&dir, None, None, "python",
            &json!({"code": "from pathlib import Path; Path('evil2.txt').open('w').write('x')"}));
        assert!(pw.is_err() || pw.as_ref().unwrap().contains("PermissionError") || pw.as_ref().unwrap().contains("只读"),
            "Path.open 写模式应被拦截: {:?}", pw);
        assert!(!dir.join("evil2.txt").exists());
        // 系统区可读（解释器 import 链需要 /etc/mime.types 等），家目录拒绝
        let sysread = execute(&dir, None, None, "python",
            &json!({"code": "from pathlib import Path; print(len(Path('/etc/hosts').read_text()))"}));
        assert!(sysread.is_ok(), "系统区文件应可读: {:?}", sysread);
        let homeread = execute(&dir, None, None, "python",
            &json!({"code": "import os; open(os.path.expanduser('~/.sentinel-secret')).read()"}));
        assert!(homeread.is_err() || homeread.as_ref().unwrap().contains("PermissionError") || homeread.as_ref().unwrap().contains("越界"),
            "家目录读应被拦截（无论文件是否存在）: {:?}", homeread);

        // $SESSION_TMP 内文件可读
        let tmp = std::env::temp_dir().join(format!("rtools-pyt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("art.txt"), "tmp-art").unwrap();
        let out = execute(&dir, Some(&tmp), None, "python",
            &json!({"code": "import os; print(open(os.environ['SESSION_TMP']+'/art.txt').read())"}),
        ).unwrap();
        assert!(out.contains("tmp-art"), "SESSION_TMP 内文件应可读: {}", out);
        let _ = std::fs::remove_dir_all(&tmp);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_dirty_probe_counts_new_files() {
        let dir = std::env::temp_dir().join(format!("rtools-git-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = Command::new("git").args(["init", "-q"]).current_dir(&dir).status();
        let _ = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "add", "-A"]).current_dir(&dir).status();
        let _ = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "init"]).current_dir(&dir).status();
        assert_eq!(git_dirty_file_count(&dir), Some(0), "干净仓库应为 0");
        std::fs::write(dir.join("new.rs"), "fn x() {}
").unwrap();
        assert_eq!(git_dirty_file_count(&dir), Some(1), "新增文件应计 1");
        // 非 git 目录返回 None
        let plain = std::env::temp_dir().join(format!("rtools-plain-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(git_dirty_file_count(&plain), None);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&plain);
    }

    #[test]
    fn grep_finds_matches_with_locations() {
        let dir = std::env::temp_dir().join(format!("rtools-g-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "fn dangling_pointer() {}\n").unwrap();
        let out = execute(&dir, None, None, "grep_search", &json!({"pattern": "dangling_pointer"})).unwrap();
        assert!(out.contains("lib.rs:1"), "grep 结果应带 文件:行号 定位: {}", out);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod platform_env_review {
    use super::*;
    use serde_json::json;
    #[test]
    fn native_review_keeps_scope_and_never_runs_script_text() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("project");
        std::fs::create_dir(&ws).unwrap();
        std::fs::write(ws.join("中文 test.txt"), "read-ok").unwrap();
        std::fs::write(dir.path().join("secret"), "outside").unwrap();
        let run = |cmd| windows_readonly_command(&ws, None, None, cmd);
        assert!(run(r#"Get-Content -LiteralPath "中文 test.txt""#)
            .unwrap()
            .contains("read-ok"));
        assert!(run("ls").unwrap().contains("中文 test.txt"));
        assert!(run("cat ../secret").is_err());
        assert!(run("cat ../secret > out").is_err());
        assert!(run("Remove-Item file").is_err());
        assert!(!ws.join("out").exists());
        let output = execute(
            &ws,
            None,
            None,
            "run_command",
            &json!({"command":"cat \"中文 test.txt\""}),
        )
        .unwrap();
        assert!(output.contains("read-ok"), "{output}");
    }

    #[test]
    fn guarded_python_reads_unicode_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join(if cfg!(windows) {
            "中文; foo"
        } else {
            "中文: foo"
        });
        std::fs::create_dir(&ws).unwrap();
        let path = ws.join("中文 ok.txt");
        std::fs::write(&path, "已读取").unwrap();
        let output = execute(
            &ws,
            None,
            None,
            "python",
            &json!({"code":
            "print(open('中文 ok.txt', encoding='utf-8').read()); open('write.txt', 'w')"}),
        )
        .unwrap();
        assert!(
            output.contains("已读取") && output.contains("PermissionError"),
            "{output}"
        );
        assert!(!dir.path().join("write.txt").exists());
    }
}
