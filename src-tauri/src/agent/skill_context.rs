pub(crate) mod location;
use std::collections::{hash_map::DefaultHasher, HashMap};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const SKILL_FILES: [&str; 2] = ["AGENTS.md", "HUB.md"];
const MAX_FILE_CHARS: usize = 20_000;
const MAX_TOTAL_CHARS: usize = 28_000;

#[derive(Debug, Clone)]
struct CachedSkillFile {
    fingerprint: u64,
    content: String,
}

static SKILL_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSkillFile>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<PathBuf, CachedSkillFile>> {
    SKILL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fingerprint(content: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    hasher.finish()
}

fn trim_for_prompt(content: &str, limit: usize) -> String {
    let length = content.chars().count();
    if length <= limit {
        return content.trim().to_string();
    }

    let head_length = limit.saturating_sub(4_000);
    let head = content.chars().take(head_length).collect::<String>();
    let tail = content
        .chars()
        .rev()
        .take(4_000)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    format!(
        "{}\n\n[中段因上下文预算被省略；需要原文时请读取该文件]\n\n{}",
        head.trim(),
        tail.trim()
    )
}

fn discover_skill_files(workspace: &Path) -> Vec<PathBuf> {
    let mut layers = Vec::new();
    let mut current = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());

    loop {
        let files = SKILL_FILES
            .iter()
            .map(|name| current.join(name))
            .filter(|path| path.is_file())
            .collect::<Vec<_>>();
        if !files.is_empty() {
            layers.push(files);
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }

    layers.reverse();
    layers.into_iter().flatten().collect()
}

fn cached_content(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let next_fingerprint = fingerprint(&raw);
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

    if let Ok(mut entries) = cache().lock() {
        if let Some(cached) = entries.get(&canonical) {
            if cached.fingerprint == next_fingerprint {
                return Some(cached.content.clone());
            }
        }
        let content = trim_for_prompt(&raw, MAX_FILE_CHARS);
        entries.insert(
            canonical,
            CachedSkillFile {
                fingerprint: next_fingerprint,
                content: content.clone(),
            },
        );
        return Some(content);
    }

    Some(trim_for_prompt(&raw, MAX_FILE_CHARS))
}

/// 构建工作区 Skill 指令。每次 Agent 新运行与恢复都会调用；未修改文件直接复用
/// 进程内缓存，文件内容变化则通过哈希自动失效并重新读取。
pub fn workspace_skill_context(workspace: &Path) -> String {
    let mut sections = Vec::new();
    let mut remaining = MAX_TOTAL_CHARS;

    for path in discover_skill_files(workspace) {
        if remaining == 0 {
            break;
        }
        let Some(content) = cached_content(&path) else {
            continue;
        };
        let included = trim_for_prompt(&content, remaining);
        if included.is_empty() {
            continue;
        }
        remaining = remaining.saturating_sub(included.chars().count());
        sections.push(format!("### {}\n{}", path.display(), included));
    }

    if sections.is_empty() {
        String::new()
    } else {
        format!(
            "\n## 工作区 Skill 指令（AGENTS.md / HUB.md；文件变更会自动刷新缓存）\n{}\n",
            sections.join("\n\n")
        )
    }
}

use crate::llm::ModelConfig;

#[derive(Debug, Clone)]
struct CachedSkillSummary {
    fingerprint: u64,
    summary: String,
}

static SKILL_SUMMARY_CACHE: OnceLock<Mutex<HashMap<String, CachedSkillSummary>>> = OnceLock::new();

fn skill_summary_cache() -> &'static Mutex<HashMap<String, CachedSkillSummary>> {
    SKILL_SUMMARY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 异步调用 LLM 从 Skill 文档中提炼高密度触发与能力卡片
pub async fn generate_llm_skill_summary(
    skill_name: &str,
    content: &str,
    config: &ModelConfig,
) -> Result<String, String> {

    let capped: String = content.chars().take(4000).collect();
    let prompt = format!(
        "你是一个 AI Agent 技能架构专家。请根据以下 Skill 规范文档 [{}]，生成一份供 Agent 在任务规划时快速识别触发条件的【精炼技能卡片摘要】（严格控制在 1~2 句话、60 字以内）。\n\
        必须说明：1) 核心用途；2) 何时/什么场景下触发预载（next_tool_hint）。\n\
        禁止客套话与 Markdown 代码块，直接输出纯文本内容。\n\n\
        【Skill 文档】\n{}",
        skill_name, capped
    );

    let messages = vec![
        serde_json::json!({
            "role": "system",
            "content": "你是资深的 AI Agent 技能索引专家，擅长将复杂流程提炼为精准的触发卡片。"
        }),
        serde_json::json!({
            "role": "user",
            "content": prompt
        }),
    ];

    let mut body = serde_json::json!({
        "model": config.model_name,
        "messages": messages,
        "max_tokens": 1000,
        "temperature": 0.3,
        "stream": false
    });

    config.apply_provider_capabilities(&mut body, "auto");

    let timeout_secs = config.request_timeout_or(120);
    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs),
        config.post_json(&body),
    )
    .await
    .map_err(|_| format!("LLM 生成 Skill 卡片超时 ({timeout_secs}s)"))?
    .map_err(|e| format!("LLM 生成 Skill 卡片网络请求失败: {}", e))?;

    let json_resp: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;

    let message = json_resp
        .get("choices")
        .and_then(|arr| arr.get(0))
        .and_then(|c| c.get("message"));

    let summary_opt = message
        .and_then(|m| {
            if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
                Some(s.to_string())
            } else if let Some(arr) = m.get("content").and_then(|v| v.as_array()) {
                let parts: Vec<String> = arr
                    .iter()
                    .filter_map(|item| {
                        item.get("text")
                            .and_then(|t| t.as_str())
                            .map(|s| s.to_string())
                    })
                    .collect();
                if !parts.is_empty() {
                    Some(parts.join("\n"))
                } else {
                    None
                }
            } else {
                None
            }
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let summary = if let Some(s) = summary_opt {
        s
    } else if let Some(reasoning) = message
        .and_then(|m| m.get("reasoning_content"))
        .and_then(|v| v.as_str())
    {
        let r = reasoning.trim();
        if !r.is_empty() {
            r.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or(r)
                .to_string()
        } else {
            return Err("LLM 生成 Skill 卡片返回内容为空".to_string());
        }
    } else {
        return Err(format!(
            "LLM 响应中缺少 content 字段: {}",
            serde_json::to_string(&json_resp).unwrap_or_default()
        ));
    };

    Ok(summary)
}

fn is_usable_skill_summary(summary: &str) -> bool {
    let normalized = summary.trim();
    !normalized.is_empty() && normalized != "---"
}

fn front_matter_field(content: &str, key: &str) -> Option<String> {
    front_matter_value(content, key).map(|value| value.chars().take(160).collect())
}

fn front_matter_value<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    let mut lines = content.lines().map(str::trim);
    if lines.next()? != "---" {
        return None;
    }

    let prefix = format!("{}:", key);
    for line in lines {
        if line == "---" {
            break;
        }
        if let Some(value) = line.strip_prefix(prefix.as_str()) {
            let value = value.trim().trim_matches(['\"', '\'']).trim();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn front_matter_description(content: &str) -> Option<String> {
    front_matter_field(content, "description")
}

/// Skill 作者显式声明的触发面（when_to_use）。与 description 分工：
/// description 说"是什么"，when_to_use 说"什么时候该加载"——路由判决
/// 主要看后者，缺失时回退 description。
/// 兼容两种载体：front-matter `when_to_use:` 与 `<when_to_use>` 标签
///（与既有 `<summary>` 约定对齐，无 front-matter 的 Skill 也能声明）。
fn front_matter_when_to_use(content: &str) -> Option<String> {
    front_matter_field(content, "when_to_use").or_else(|| {
        const TAG: &str = "<when_to_use>";
        content.find(TAG).and_then(|start| {
            content
                .find("</when_to_use>")
                .filter(|end| start + TAG.len() < *end)
                .map(|end| content[start + TAG.len()..end].trim().chars().take(160).collect())
        })
    })
}

fn fallback_skill_summary(content: &str, name: &str) -> String {
    let mut lines = content.lines().map(str::trim);
    if lines.next() == Some("---") {
        for line in lines.by_ref() {
            if line == "---" {
                break;
            }
        }
    }

    lines
        .find(|line| {
            !line.is_empty()
                && !line.starts_with('#')
                && !line.starts_with("<!--")
                && *line != "---"
        })
        .map(|line| line.chars().take(80).collect())
        .unwrap_or_else(|| name.to_string())
}

pub fn cached_skill_summary(name: &str, content: &str) -> Option<String> {
    let fp = fingerprint(content);
    let cache = skill_summary_cache().lock().ok()?;
    let entry = cache.get(name)?;
    if entry.fingerprint == fp && is_usable_skill_summary(&entry.summary) {
        Some(entry.summary.clone())
    } else {
        None
    }
}

pub fn set_cached_skill_summary(name: &str, content: &str, summary: String) {
    let fp = fingerprint(content);
    if let Ok(mut cache) = skill_summary_cache().lock() {
        cache.insert(
            name.to_string(),
            CachedSkillSummary {
                fingerprint: fp,
                summary,
            },
        );
    }
}

/// Skill 目录行内摘要的统一长度上限（字符）。
pub(crate) const MAX_SKILL_SUMMARY_CHARS: usize = 120;

/// 纯规则摘要解析链：依次尝试 <summary> 标签、front-matter
/// description、正文首行兜底。返回 (summary, declared)——declared=true
/// 表示作者显式声明的摘要，不需要 LLM 升级。不触发 LLM——供目录渲染与
/// 能力索引共用。
fn rule_based_skill_summary(name: &str, content: &str) -> (String, bool) {
    if let Some(tag_summary) = content.find("<summary>").and_then(|start| {
        content
            .find("</summary>")
            .map(|end| content[start + 9..end].trim().to_string())
    }) {
        set_cached_skill_summary(name, content, tag_summary.clone());
        return (tag_summary, true);
    }
    if let Some(front_matter_summary) = front_matter_description(content) {
        set_cached_skill_summary(name, content, front_matter_summary.clone());
        return (front_matter_summary, true);
    }
    let rule_summary = fallback_skill_summary(content, name);
    set_cached_skill_summary(name, content, rule_summary.clone());
    (rule_summary, false)
}

/// 已登记的应用 Skill 目录：提示词装配时按 resource_dir/开发相对路径
/// 解析一次并登记；此后无 AppHandle 的链路（capability_index 等）
/// 与目录装配共用同一解析结果，保证「搜得到 ⇒ 能加载」。
static REGISTERED_APP_SKILLS_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn register_app_skills_dir(dir: PathBuf) {
    let _ = REGISTERED_APP_SKILLS_DIR.set(dir);
}

/// 应用内置 Skill 可能存在的目录集合：已登记目录优先，其余相对候选
/// 与 tool_manual 的加载路径保持一致——索引覆盖范围必须与加载范围
/// 相同，不能出现搜得到却找不到文件、或找得到文件却搜不到。
pub fn known_app_skills_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = REGISTERED_APP_SKILLS_DIR
        .get()
        .cloned()
        .into_iter()
        .collect();
    for rel in [
        "src-tauri/prompts/skills",
        "prompts/skills",
        "../src-tauri/prompts/skills",
    ] {
        let candidate = PathBuf::from(rel);
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

pub(crate) fn searchable_skill_dirs(workspace: Option<&Path>) -> Vec<PathBuf> {
    workspace.into_iter().map(|root| root.join("skills"))
        .chain(known_app_skills_dirs())
        .collect()
}

/// Skill 路由索引条目：名称 + 摘要 + 作者显式声明的触发面。
/// capability_search 与 triage Skill 路由共用此结构——判决模型按
/// when_to_use 做匹配，执行模型按 name 加载。
#[derive(Debug, Clone)]
pub(crate) struct SkillIndexEntry {
    pub name: String,
    pub summary: String,
    /// front-matter `when_to_use:`；未声明时为空串（调用方回退 summary）。
    pub when_to_use: String,
}

/// 能力索引（capability_search）专用：列出目录下全部 Skill 的
/// 路由条目，无条数截断——索引的价值恰恰在于覆盖被目录
/// MAX_SKILL_CATALOG_ENTRIES 截掉的尾部条目。
pub(crate) fn skill_index_entries(skills_dir: &Path) -> Vec<SkillIndexEntry> {
    let Ok(entries) = std::fs::read_dir(skills_dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries.flatten().collect();
    files.sort_by_key(|e| e.file_name());
    files
        .iter()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("md") {
                return None;
            }
            let name = path.file_stem()?.to_str()?.to_string();
            let content = std::fs::read_to_string(&path).unwrap_or_default();
            let summary = cached_skill_summary(&name, &content)
                .unwrap_or_else(|| rule_based_skill_summary(&name, &content).0);
            let when_to_use = front_matter_when_to_use(&content).unwrap_or_default();
            Some(SkillIndexEntry {
                name,
                summary,
                when_to_use,
            })
        })
        .collect()
}

/// 供 triage 判决的紧凑 Skill 路由清单：name + 触发面（when_to_use 优先，
/// 缺省回退 summary）。只列名称与触发描述，不含手册正文。
pub fn skill_routing_index(skills_dir: &Path) -> String {
    skill_index_entries(skills_dir)
        .iter()
        .map(|e| {
            let trigger = if e.when_to_use.is_empty() {
                &e.summary
            } else {
                &e.when_to_use
            };
            format!("- {}: {}", e.name, trigger)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// DB 侧 Skill 路由条目：`agent_custom_instructions` 中 kind='skill' 且 enabled 的
/// 用户/自助沉淀条目。`description` 列即 skill_manager.add 时 LLM 提炼的触发卡，
/// 直接充当 when_to_use；缺省回退规则摘要。
///
/// 语义对齐文件技能：同样只进路由索引、按需加载正文——DB skill 不再常驻注入
/// （与 kind='prompt' 的自定义提示词分流：prompt 常驻、skill 懒加载）。
pub fn db_skill_index_entries(db: &crate::db::DbState) -> Vec<SkillIndexEntry> {
    let conn = match db.0.lock() {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let mut stmt = match conn.prepare(
        "SELECT name, description, content FROM agent_custom_instructions \
         WHERE kind = 'skill' AND enabled = 1 ORDER BY updated_at ASC",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        });
    let Ok(rows) = rows else {
        return Vec::new();
    };
    rows.flatten()
        .filter(|(name, _, _)| !name.trim().is_empty())
        .map(|(name, desc, content)| {
            let name = name.trim().to_string();
            let when_to_use = desc.trim().to_string();
            let summary = if when_to_use.is_empty() {
                rule_based_skill_summary(&name, &content).0
            } else {
                when_to_use.clone()
            };
            SkillIndexEntry {
                name,
                summary,
                when_to_use,
            }
        })
        .collect()
}

/// 文件 ∪ DB 的统一路由清单：同名条目 DB 优先（用户/自助沉淀覆盖内置默认）。
/// 只列名称与触发面，正文仍按需加载。
pub(crate) fn skill_routing_index_for_dirs(db: &crate::db::DbState, dirs: &[PathBuf]) -> String {
    let mut by_name = std::collections::BTreeMap::new();
    for e in db_skill_index_entries(db).into_iter().chain(dirs.iter().flat_map(|dir| skill_index_entries(dir))) {
        let trigger = if e.when_to_use.is_empty() {
            e.summary
        } else {
            e.when_to_use
        };
        by_name.entry(e.name).or_insert(trigger);
    }
    by_name
        .into_iter()
        .map(|(name, trigger)| format!("- {}: {}", name, trigger))
        .collect::<Vec<_>>()
        .join("\n")
}

/// DB 侧手册正文直查（kind='skill' 且 enabled）。不含文件回落——供
/// "DB 优先于文件"或"文件未命中时 DB 兜底"两类调用方各自拼装顺序。
pub fn db_skill_doc(db: &crate::db::DbState, name: &str, max_chars: usize) -> Option<String> {
    let conn = db.0.lock().ok()?;
    let content: Option<String> = conn
        .query_row(
            "SELECT content FROM agent_custom_instructions \
             WHERE kind = 'skill' AND enabled = 1 AND name = ?1",
            rusqlite::params![name.trim()],
            |row| row.get(0),
        )
        .ok();
    let content = content?;
    let clipped: String = content.trim().chars().take(max_chars).collect();
    if clipped.is_empty() {
        None
    } else {
        Some(clipped)
    }
}

/// 统一手册加载：DB 优先（用户/自助沉淀优先于内置同名），文件兜底。
/// DB 查询失败/未命中不阻断，静默回落文件通道。
#[cfg(test)]
pub fn load_skill_doc_with_db(
    db: &crate::db::DbState,
    skills_dir: &Path,
    name: &str,
    max_chars: usize,
) -> Option<String> {
    db_skill_doc(db, name, max_chars).or_else(|| load_skill_doc(skills_dir, name, max_chars))
}

pub(crate) fn load_searchable_skill_doc(
    db: &crate::db::DbState,
    dirs: &[PathBuf],
    name: &str,
    max_chars: usize,
) -> Option<String> {
    location::load(db, dirs, name, max_chars)
}

/// 定位 skill 手册目录：优先已登记目录（register_app_skills_dir），
/// 其次相对候选（prompts/skills / src-tauri/prompts/skills 等），
/// 与 capability_index 的索引覆盖范围一致——搜得到 ⇒ 能加载。
/// 主循环与子任务角色白名单注入共用此解析。
#[cfg(test)]
pub fn resolve_skills_dir() -> std::path::PathBuf {
    known_app_skills_dirs()
        .into_iter()
        .find(|d| d.exists())
        .unwrap_or_else(|| std::path::PathBuf::from("prompts/skills"))
}

/// 按名称加载单个 skill 手册全文（角色白名单注入用），截断防爆。
/// 返回 None 表示该 skill 不存在（白名单笔误时由调用方决定是否提示）。
#[cfg(test)]
pub fn load_skill_doc(skills_dir: &Path, name: &str, max_chars: usize) -> Option<String> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || matches!(name, "." | "..") {
        return None;
    }
    let path = skills_dir.join(format!("{}.md", name));
    let content = std::fs::read_to_string(path).ok()?;
    if content.chars().count() > max_chars {
        let truncated: String = content.chars().take(max_chars).collect();
        Some(format!("{}\n…（手册截断至 {} 字符）", truncated, max_chars))
    } else {
        Some(content)
    }
}

/// 扫描 skills 目录，生成轻量目录摘要（仅名称 + 智能能力卡描述）。
/// excluded 列表中的 Skill 已固定编译进系统提示词，不再重复罗列。
/// 完整手册内容通过 next_tool_hint: "skill_name" 按需加载到 active_tool_detail。
pub fn skill_catalog_string(
    skills_dir: &Path,
    excluded: &[&str],
    model_config: Option<&ModelConfig>,
) -> String {
    let Ok(entries) = std::fs::read_dir(skills_dir) else {
        return String::new();
    };
    let mut files: Vec<_> = entries.flatten().collect();
    files.sort_by_key(|e| e.file_name());

    // Skill 目录条数上限：大规模安装时截断 M0 注入，完整清单可经 next_tool_hint 按名取回
    const MAX_SKILL_CATALOG_ENTRIES: usize = 60;

    let mut lines = Vec::new();
    let mut skipped = 0usize;
    for entry in files {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let name = match path.file_stem().and_then(|s| s.to_str()) {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => continue,
        };
        if excluded.contains(&name.as_str()) {
            continue;
        }
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        let summary = if let Some(cached) = cached_skill_summary(&name, &content) {
            cached
        } else {
            let (rule_summary, declared) = rule_based_skill_summary(&name, &content);

            // 仅兜底摘要升级为 LLM 智能能力卡；声明型摘要（tag/front-matter）已是作者意图
            if !declared {
                if let Some(cfg) = model_config {
                    let name_clone = name.clone();
                    let content_clone = content.clone();
                    let cfg_clone = cfg.clone();
                    tokio::spawn(async move {
                        if let Ok(llm_sum) =
                            generate_llm_skill_summary(&name_clone, &content_clone, &cfg_clone).await
                        {
                            set_cached_skill_summary(&name_clone, &content_clone, llm_sum);
                        }
                    });
                }
            }

            rule_summary
        };
        if lines.len() >= MAX_SKILL_CATALOG_ENTRIES {
            skipped += 1;
            continue;
        }
        // 单条摘要统一限长：LLM/tag 摘要失控时目录行也不会无限膨胀；
        // 截断必须带标记，否则模型无法区分"完整摘要"与"被截断的摘要"。
        let summary: String = if summary.chars().count() > MAX_SKILL_SUMMARY_CHARS {
            format!(
                "{}…",
                summary
                    .chars()
                    .take(MAX_SKILL_SUMMARY_CHARS.saturating_sub(1))
                    .collect::<String>()
            )
        } else {
            summary
        };
        // 作者显式声明的触发面单独渲染：触发词与"是什么"分开后，
        // "静默失效/修复无效"这类不带报错表象的场景也能挂上路子。
        let trigger = front_matter_when_to_use(&content)
            .map(|t| format!("｜触发: {}", t))
            .unwrap_or_default();
        lines.push(format!("- {}: {}{}", name, summary, trigger));
    }

    if skipped > 0 {
        lines.push(format!(
            "- …（另有 {} 个未列出，可用 capability_search 检索全部 Skill，或按 next_tool_hint: \"skill_name\" 点名加载）",
            skipped
        ));
    }

    if lines.is_empty() {
        String::new()
    } else {
        format!(
            "\n## 📚 Skill 手册（匹配即须加载，跳过须说明理由）\n\
            使用规则：当前任务明显匹配某条 Skill 的描述或「触发」面时，必须先设 next_tool_hint: \"skill_name\" 加载其完整手册再动手；明显相关却选择跳过，须用一句话说明理由。不确定是否匹配时可加载也可用 capability_search 查更多候选。\n{}\n",
            lines.join("\n")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_workspace() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("free_api_skill_context_{nonce}"));
        fs::create_dir_all(path.join("nested")).unwrap();
        path
    }

    #[test]
    fn loads_hierarchical_skills_and_refreshes_when_content_changes() {
        let workspace = temporary_workspace();
        fs::write(workspace.join("AGENTS.md"), "root instruction").unwrap();
        fs::write(workspace.join("HUB.md"), "root hub instruction").unwrap();
        fs::write(workspace.join("nested/AGENTS.md"), "nested instruction").unwrap();

        let nested = workspace.join("nested");
        let first = workspace_skill_context(&nested);
        assert!(first.contains("root instruction"));
        assert!(first.contains("root hub instruction"));
        assert!(first.contains("nested instruction"));
        assert!(
            first.find("root instruction").unwrap() < first.find("nested instruction").unwrap()
        );

        fs::write(workspace.join("AGENTS.md"), "root instruction changed").unwrap();
        let refreshed = workspace_skill_context(&nested);
        assert!(refreshed.contains("root instruction changed"));
        assert!(!refreshed.contains("root instruction\n"));

        let _ = fs::remove_dir_all(workspace);
    }

    #[test]
    fn test_skill_catalog_summary_caching() {
        let workspace = temporary_workspace();
        let skills_dir = workspace.join("skills");
        fs::create_dir_all(&skills_dir).unwrap();

        // 1. 带 <summary> 的 Skill
        fs::write(
            skills_dir.join("chart.md"),
            "# Chart\n<summary>图表可视化指南</summary>\n正文内容...",
        )
        .unwrap();

        // 2. 不带 <summary> 的 Skill（自动走第一行有效描述提炼与指纹缓存）
        fs::write(
            skills_dir.join("git_flow.md"),
            "# Git Flow Guide\n用于规范团队分支与提交发布规范。\n## 步骤\n...",
        )
        .unwrap();

        let catalog = skill_catalog_string(&skills_dir, &[], None);
        assert!(catalog.contains("- chart: 图表可视化指南"));
        assert!(catalog.contains("- git_flow: 用于规范团队分支与提交发布规范。"));

        // 验证缓存命中
        let git_content = fs::read_to_string(skills_dir.join("git_flow.md")).unwrap();
        let cached = cached_skill_summary("git_flow", &git_content);
        assert_eq!(cached.as_deref(), Some("用于规范团队分支与提交发布规范。"));

        let _ = fs::remove_dir_all(workspace);
    }

    #[test]
    fn front_matter_description_replaces_placeholder_summary_cache() {
        let workspace = temporary_workspace();
        let skills_dir = workspace.join("skills");
        fs::create_dir_all(&skills_dir).unwrap();
        let content = "---\nname: diagnosis\ndescription: 深度根因排查，适用于运行时异常与调用链故障。\n---\n# 诊断专家\n正文";
        fs::write(skills_dir.join("diagnosis.md"), content).unwrap();

        set_cached_skill_summary("diagnosis", content, "---".to_string());
        let catalog = skill_catalog_string(&skills_dir, &[], None);

        assert!(catalog.contains("- diagnosis: 深度根因排查，适用于运行时异常与调用链故障。"));
        assert!(!catalog.contains("- diagnosis: ---"));
        assert_eq!(
            cached_skill_summary("diagnosis", content).as_deref(),
            Some("深度根因排查，适用于运行时异常与调用链故障。")
        );

        let _ = fs::remove_dir_all(workspace);
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("skill_routing_{n}"));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn catalog_renders_when_to_use_trigger_surface() {
        let dir = temp_dir();
        fs::write(
            dir.join("code_diagnosis.md"),
            "---\nname: code_diagnosis\ndescription: 深度故障排查\nwhen_to_use: 静默失效、修复后仍无效\n---\n# 正文",
        )
        .unwrap();
        let catalog = skill_catalog_string(&dir, &[], None);
        assert!(
            catalog.contains("- code_diagnosis: 深度故障排查｜触发: 静默失效、修复后仍无效"),
            "目录行应渲染 when_to_use 触发面: {}",
            catalog
        );
        assert!(catalog.contains("匹配即须加载"), "目录头应升级为 must-use 指令");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn when_to_use_tag_variant_supported() {
        let dir = temp_dir();
        fs::write(
            dir.join("chart.md"),
            "# 图表\n<summary>图表可视化</summary>\n<when_to_use>需要生成专业图表时</when_to_use>\n正文",
        )
        .unwrap();
        let entries = skill_index_entries(&dir);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].when_to_use, "需要生成专业图表时");
        let index = skill_routing_index(&dir);
        assert!(index.contains("- chart: 需要生成专业图表时"), "路由索引应优先用 when_to_use: {}", index);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 统一通道语义：DB 自定义 Skill（kind='skill'）与文件技能同进路由索引、
    /// 同样按需懒加载；同名 DB 优先（用户/自助沉淀覆盖内置默认）。
    /// 实测驱动：agent 发现可复用技能仓库（opus-video-skills）应能通过
    /// skill_manager.add 自助入库后立即参与路由，而非只能写 repo 文件。
    fn instructions_db() -> crate::db::DbState {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE agent_custom_instructions (
                id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN ('prompt','skill')),
                name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
        crate::db::DbState(std::sync::Arc::new(std::sync::Mutex::new(conn)))
    }

    #[test]
    fn db_skills_join_index_and_load_with_priority() {
        let dir = temp_dir();
        fs::write(dir.join("deploy_ops.md"), "---\nwhen_to_use: 部署运维\n---\n文件版手册正文").unwrap();
        let db = instructions_db();
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO agent_custom_instructions VALUES ('1','skill','deploy_ops','DB版触发卡','DB版手册正文',1,'t','t')",
                [],
            ).unwrap();
            conn.execute(
                "INSERT INTO agent_custom_instructions VALUES ('2','skill','video_making','视频制作触发卡','视频手册正文',1,'t','t')",
                [],
            ).unwrap();
            conn.execute(
                "INSERT INTO agent_custom_instructions VALUES ('3','prompt','always_on','','常驻提示词',1,'t','t')",
                [],
            ).unwrap();
            conn.execute(
                "INSERT INTO agent_custom_instructions VALUES ('4','skill','disabled_skill','x','禁用项',0,'t','t')",
                [],
            ).unwrap();
        }

        // 索引：DB skill 入列、同名覆盖、prompt 不混进、disabled 不出现
        let index = skill_routing_index_for_dirs(&db, std::slice::from_ref(&dir));
        assert!(index.contains("- deploy_ops: DB版触发卡"), "同名应由 DB 触发卡覆盖: {}", index);
        assert!(index.contains("- video_making: 视频制作触发卡"), "{}", index);
        assert!(!index.contains("always_on"), "prompt 类不该混进 skill 索引: {}", index);
        assert!(!index.contains("disabled_skill"), "禁用项不该入索引: {}", index);

        // 加载：DB 优先取到 DB 正文；DB 未命中回落文件
        assert_eq!(
            load_skill_doc_with_db(&db, &dir, "deploy_ops", 100).as_deref(),
            Some("DB版手册正文")
        );
        assert_eq!(
            load_skill_doc_with_db(&db, &dir, "video_making", 100).as_deref(),
            Some("视频手册正文")
        );
        fs::write(dir.join("file_only.md"), "---\nwhen_to_use: x\n---\n纯文件手册").unwrap();
        assert!(
            load_skill_doc_with_db(&db, &dir, "file_only", 500)
                .map(|d| d.contains("纯文件手册"))
                .unwrap_or(false),
            "DB 未命中应回落文件通道"
        );
        assert!(load_skill_doc_with_db(&db, &dir, "ghost", 100).is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
