//! Resolve paths only when a manual or a location is requested. No machine paths in routing summaries.
use super::{db_skill_doc, front_matter_value};
use crate::db::DbState;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const INSTALLED: &str = "【技能资产包·自动安装】";

fn manual(root: &Path, path: &Path) -> Option<PathBuf> {
    let resolved = dunce::canonicalize(path).ok()?;
    (resolved.is_file() && resolved.starts_with(dunce::canonicalize(root).ok()?))
        .then_some(resolved)
}

fn valid_component(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', ':']) && !matches!(name, "." | "..")
}

fn flat(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    if !valid_component(name) {
        return None;
    }
    dirs.iter()
        .find_map(|dir| manual(dir, &dir.join(format!("{name}.md"))))
}

// An installed repository can contain several independent skills. Never infer the
// manual location from the repository name or walk out via directory symlinks.
fn packages(dirs: &[PathBuf], name: &str) -> Vec<PathBuf> {
    if !valid_component(name) {
        return vec![];
    }
    let mut paths = vec![];
    let mut seen = std::collections::HashSet::new();
    for root in dirs
        .iter()
        .cloned()
        .chain(crate::agent::path_guard::skills_root())
    {
        let Ok(root) = dunce::canonicalize(root) else {
            continue;
        };
        if !seen.insert(root.clone()) {
            continue;
        }
        let mut pending = vec![root.clone()];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    let key = entry.file_name();
                    if key != ".git" && key != "node_modules" {
                        pending.push(entry.path());
                    }
                } else if dir.file_name().is_some_and(|s| s == name)
                    && entry
                        .file_name()
                        .to_string_lossy()
                        .eq_ignore_ascii_case("skill.md")
                {
                    if let Some(path) = manual(&root, &entry.path()) {
                        paths.push(path)
                    }
                }
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn describe(name: &str, source: &str, path: Option<&Path>) -> Value {
    json!({"name":name,"source":source,"directory":path.and_then(Path::parent),"manual":path})
}

fn locate(dirs: &[PathBuf], name: &str, db_doc: Option<&str>) -> Value {
    if let Some(text) = db_doc {
        if !text.starts_with(INSTALLED) {
            return describe(name, "database", None);
        }
        if let Some(raw) = text.lines().nth(2).and_then(|s| s.strip_prefix("手册: ")) {
            if let Some(path) =
                crate::agent::path_guard::skills_root().and_then(|r| manual(&r, Path::new(raw)))
            {
                return describe(name, "installed", Some(&path));
            }
        }
    } else if let Some(path) = flat(dirs, name) {
        return describe(name, "file", Some(&path));
    }
    let found = packages(dirs, name);
    match found.as_slice() {
        [path] => describe(name, "package", Some(path)),
        [] => describe(name, "not_found", None),
        _ => json!({"name":name,"source":"ambiguous","candidates":found}),
    }
}

pub(crate) fn resolve(db: &DbState, dirs: &[PathBuf], name: &str) -> Value {
    let card = db_skill_doc(db, name, usize::MAX);
    locate(dirs, name, card.as_deref())
}

pub(super) fn load(db: &DbState, dirs: &[PathBuf], name: &str, max_chars: usize) -> Option<String> {
    let card = db_skill_doc(db, name, usize::MAX);
    let location = locate(dirs, name, card.as_deref());
    let body = match card {
        Some(text) if text.starts_with(INSTALLED) => {
            // Older install cards embedded absolute paths. Only show the currently resolved ones.
            text.split_once("\n\n")
                .map(|(_, s)| s.to_owned())
                .unwrap_or(text)
        }
        Some(text) => text,
        None => std::fs::read_to_string(location["manual"].as_str()?).ok()?,
    };
    let mut header = format!("【Skill 来源】{location}");
    if let Some(names) = front_matter_value(&body, "related_skills") {
        let mut seen = std::collections::HashSet::new();
        for item in names.trim_matches(['[', ']']).split(',') {
            let key = item.trim().trim_matches(['\'', '"']);
            if key.is_empty() || key == name || !seen.insert(key) {
                continue;
            }
            header.push_str(&format!("\n【关联 Skill 位置】{}", resolve(db, dirs, key)));
        }
    }
    let mut chars = body.chars();
    let mut text: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        text.push_str(&format!("\n…（手册截断至 {max_chars} 字符）"));
    }
    Some(format!("{header}\n{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{skill_context::load_searchable_skill_doc, tools::skill_manager};
    use std::sync::{Arc, Mutex};

    fn db() -> DbState {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE agent_custom_instructions (name TEXT, kind TEXT, enabled INTEGER, content TEXT);
        INSERT INTO agent_custom_instructions VALUES ('database_only','skill',1,'saved instructions');").unwrap();
        DbState(Arc::new(Mutex::new(conn)))
    }

    #[test]
    fn wrapper_points_to_real_nested_manual_without_inlining_assets() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("skills");
        let child = dir.join("example pack/skills/example-module");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(
            dir.join("entry.md"),
            "---\nrelated_skills: example-module, database_only\n---\nintro",
        )
        .unwrap();
        std::fs::write(child.join("SKILL.md"), "nested-only-marker").unwrap();
        std::fs::write(dir.join("database_only.md"), "stale").unwrap();
        let dirs = [dir.clone()];
        let db = db();
        let doc = load_searchable_skill_doc(&db, &dirs, "entry", 500).unwrap();
        let resolved = skill_manager::dispatch_in_workspace(
            &db,
            "resolve",
            &json!({"name":"example-module"}),
            Some(root.path()),
        );
        let info: Value = serde_json::from_str(&resolved.stdout).unwrap();
        assert_eq!(
            info["directory"],
            json!(dunce::canonicalize(&child).unwrap())
        );
        assert_eq!(
            info["manual"],
            json!(dunce::canonicalize(child.join("SKILL.md")).unwrap())
        );
        assert!(doc.contains(&resolved.stdout));
        assert!(!doc.contains("nested-only-marker"));
        assert!(doc.contains("entry.md"));
        assert!(doc.contains("database_only") && !doc.contains("database_only.md"));
        assert_eq!(
            doc,
            load_searchable_skill_doc(&db, &dirs, "entry", 500).unwrap()
        );
        assert!(load_searchable_skill_doc(&db, &dirs, "example-module", 500)
            .unwrap()
            .contains("nested-only-marker"));
        let other = dir.join("other/example-module");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("SKILL.md"), "other").unwrap();
        assert_eq!(resolve(&db, &dirs, "example-module")["source"], "ambiguous");
        assert_eq!(resolve(&db, &dirs, "../entry")["source"], "not_found");
    }

    #[test]
    fn video_guide_resolves_pack_instead_of_joining_repo_and_template() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("skills");
        let child = dir.join("opus-video-skills/skills/kinetic-reel");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(
            dir.join("guide.md"),
            include_str!("../../../prompts/skills/video_production.md"),
        )
        .unwrap();
        std::fs::write(child.join("SKILL.md"), "template").unwrap();
        let doc = load_searchable_skill_doc(&db(), &[dir], "guide", 20000).unwrap();
        assert!(
            doc.contains(&json!(dunce::canonicalize(child.join("SKILL.md")).unwrap()).to_string())
        );
    }
}
