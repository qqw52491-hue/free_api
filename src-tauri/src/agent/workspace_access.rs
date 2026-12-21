//! 项目/会话附加目录的运行时投影。数据库是持久权威；配置更新只刷新权限，不改任务/审查状态。
//! 这里约束受控文件 API，不是 OS 沙箱；任意 Shell/MCP 仍受各自的执行策略约束。
use crate::agent::context::resource_scope::{
    ResourceScopeKind, ResourceScopeRole, ResourceScopeSource, ResourceScopeValidation,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, RwLock},
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryAccess {
    ReadOnly,
    ReadWrite,
}
impl DirectoryAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectDirectory {
    pub path: String,
    pub access: DirectoryAccess,
}
pub(crate) type DirectoryOverrides = std::collections::BTreeMap<String, Option<DirectoryAccess>>;
#[derive(Clone)]
struct SessionAccess {
    project_id: Option<String>,
    personal: Vec<ProjectDirectory>,
    overrides: DirectoryOverrides,
    primary: PathBuf,
    directories: Vec<ProjectDirectory>,
}
static DELEGATES: LazyLock<RwLock<HashMap<String, String>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// 运行期引用父会话的当前授权，撤权立即生效，不复制可过期的权限快照。
pub(crate) fn bind_delegate(child: &str, parent: &str) {
    DELEGATES.write().unwrap_or_else(|e| e.into_inner()).insert(child.into(), parent.into());
}
pub(crate) fn unbind_delegate(child: &str) {
    DELEGATES.write().unwrap_or_else(|e| e.into_inner()).remove(child);
}
pub(crate) fn delegate_sessions(parent: &str) -> Vec<String> {
    DELEGATES.read().unwrap_or_else(|e| e.into_inner()).iter()
        .filter(|(_, owner)| owner.as_str() == parent).map(|(child, _)| child.clone()).collect()
}
fn authority_session(session: &str) -> String {
    let delegates = DELEGATES.read().unwrap_or_else(|e| e.into_inner());
    let mut node = session.to_owned();
    let mut seen = std::collections::HashSet::new();
    while let Some(parent) = delegates.get(&node) {
        // A corrupt cycle must not resolve to any session's permissions.
        if !seen.insert(node.clone()) { return String::new(); }
        node = parent.clone();
    }
    node
}

static SESSIONS: LazyLock<RwLock<HashMap<String, SessionAccess>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub(crate) fn bind_session(
    session: &str,
    primary: &Path,
    config: Option<(String, Vec<ProjectDirectory>)>,
) {
    if let Some((project, shared)) = config {
        bind_permissions(session, primary, Some(project), shared, vec![], DirectoryOverrides::new());
    } else {
        revoke_session(session);
    }
}

pub(crate) fn bind_permissions(
    session: &str, primary: &Path, project_id: Option<String>,
    directories: Vec<ProjectDirectory>, personal: Vec<ProjectDirectory>,
    overrides: DirectoryOverrides,
) {
    SESSIONS.write().unwrap_or_else(|e| e.into_inner()).insert(
        session.into(), SessionAccess {
            project_id, directories, personal, overrides,
            primary: primary.canonicalize().unwrap_or_else(|_| primary.into()),
        },
    );
}

pub(crate) fn bind_conversation(session: &str, primary: &Path, directories: Vec<ProjectDirectory>) {
    bind_permissions(session, primary, None, vec![], directories, DirectoryOverrides::new());
}

pub(crate) fn effective_directories(primary: &Path, shared: &[ProjectDirectory], personal: &[ProjectDirectory], overrides: &DirectoryOverrides) -> Vec<ProjectDirectory> {
    let mut merged = std::collections::BTreeMap::new();
    for dir in shared {
        let Some(access) = overrides.get(&dir.path).copied().unwrap_or(Some(dir.access)) else { continue };
        if !Path::new(&dir.path).starts_with(primary) {
            merged.insert(&dir.path, ProjectDirectory { path: dir.path.clone(), access });
        }
    }
    for dir in personal {
        if !Path::new(&dir.path).starts_with(primary) {
            merged.insert(&dir.path, dir.clone());
        }
    }
    merged.into_values().collect()
}

pub(crate) fn session_primary(session: &str) -> Option<PathBuf> {
    SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&authority_session(session))
        .map(|entry| entry.primary.clone())
}
pub(crate) fn revoke_session(session: &str) {
    SESSIONS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session);
}
pub(crate) fn update_project(project: &str, directories: &[ProjectDirectory]) {
    let mut map = SESSIONS.write().unwrap_or_else(|e| e.into_inner());
    for entry in map
        .values_mut()
        .filter(|entry| entry.project_id.as_deref() == Some(project))
    {
        entry.overrides.retain(|path, _| directories.iter().any(|d| &d.path == path));
        entry.directories = directories.to_vec();
    }
}
pub(crate) fn project_sessions(project: &str) -> Vec<(String, PathBuf)> {
    SESSIONS.read().unwrap_or_else(|e| e.into_inner()).iter()
        .filter(|(_, entry)| entry.project_id.as_deref() == Some(project))
        .map(|(session, entry)| (session.clone(), entry.primary.clone())).collect()
}
pub(crate) fn revoke_project(project: &str) {
    // 保留运行中会话的主目录边界，只撤销附加权限。
    update_project(project, &[]);
}
pub(crate) fn directories(session: Option<&str>, primary: &Path) -> Vec<ProjectDirectory> {
    let Some(session) = session else {
        return vec![];
    };
    let primary = primary.canonicalize().unwrap_or_else(|_| primary.into());
    directories_for_canonical_primary(session, &primary)
}

pub(crate) fn directories_for_canonical_primary(
    session: &str,
    primary: &Path,
) -> Vec<ProjectDirectory> {
    SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&authority_session(session))
        .filter(|entry| entry.primary == primary)
        .map(|entry| {
            if entry.project_id.is_some() {
                effective_directories(primary, &entry.directories, &entry.personal, &entry.overrides)
            } else {
                // Explicit non-project grants also identify the scope for delegates
                // and review-prefix reuse, even when nested under the workspace.
                entry.personal.clone()
            }
        })
        .unwrap_or_default()
}
pub(crate) fn is_session_bound(session: &str, primary: &Path) -> bool {
    let primary = primary.canonicalize().unwrap_or_else(|_| primary.into());
    SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&authority_session(session))
        .is_some_and(|entry| entry.primary == primary)
}

/// 最深的显式目录规则优先，支持只读父目录内单独授权可写子目录，反向也成立。
pub(crate) fn access_for_canonical(
    session: Option<&str>,
    primary: &Path,
    target: &Path,
) -> Option<DirectoryAccess> {
    directories(session, primary)
        .into_iter()
        .filter(|dir| {
            let root = Path::new(&dir.path);
            // 存储的是物理路径；目录后来被换成指向别处的链接时不得迁移权限。
            root.canonicalize().ok().is_some_and(|p| p == root) && target.starts_with(root)
        })
        .max_by_key(|dir| Path::new(&dir.path).components().count())
        .map(|dir| dir.access)
}

pub(crate) fn permission_listing(session: Option<&str>, primary: &Path) -> String {
    directories(session, primary)
        .iter()
        .map(|dir| {
            format!(
                "- {} [{}]",
                dir.path,
                if dir.access == DirectoryAccess::ReadWrite {
                    "可读写"
                } else {
                    "只读"
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

const OLD_MARKER: &str = "\n\n## 附加目录权限（当前项目配置）\n";
const MARKER: &str = "\n\n## 附加目录权限（当前对话生效）\n";
pub(crate) fn render(session: &str, primary: &Path) -> String {
    let list = permission_listing(Some(session), primary);
    format!("{MARKER}{}\n本表显式扩展基础目录白名单，主工作区保持可读写；附加目录使用绝对路径，最深显式目录规则优先，同路径以对话设置为准。目录权限可在执行中调整，也可能因移动对话而变化，台账中的成功或拒绝只反映当时情况，当前权限以本表为准。local_file、search、view_image 按本表校验；local_shell 的 cwd 仅接受可写目录（只读参考请用文件/搜索工具）。Shell 任意脚本及外部 MCP 不属于 OS 只读沙箱，MCP 还需服务端独立授权。目录权限不替代方案 scope 或审查，也不切换主仓库的 git/diff 基线。", if list.is_empty() { "- 无" } else { &list })
}

/// 只替换可变权限段，保留缓存前缀其余内容和现有计划/义务/审查状态。
pub(crate) fn sync_context(
    session: &str,
    primary: &Path,
    context: &mut crate::agent::context::SandwichContext,
) -> bool {
    let dirs = directories(Some(session), primary);
    let desired: Vec<_> = dirs
        .iter()
        .map(|dir| {
            (
                dir.path.clone(),
                if dir.access == DirectoryAccess::ReadWrite {
                    ResourceScopeRole::Destination
                } else {
                    ResourceScopeRole::Reference
                },
            )
        })
        .collect();
    let existing: Vec<_> = context
        .resource_scope
        .bindings
        .iter()
        .filter(|b| b.source == ResourceScopeSource::ProjectConfigured)
        .map(|b| (b.locator.clone(), b.role.clone()))
        .collect();
    if existing != desired {
        context
            .resource_scope
            .bindings
            .retain(|b| b.source != ResourceScopeSource::ProjectConfigured);
        context.resource_scope.revision = context.resource_scope.revision.saturating_add(1);
        for (path, role) in desired {
            context.resource_scope.bind_filesystem_with_validation(
                role,
                &path,
                ResourceScopeSource::ProjectConfigured,
                ResourceScopeValidation::Valid,
            );
        }
    }
    let old = context
        .project_resource_manifest
        .clone()
        .unwrap_or_default();
    let base = old.split_once(MARKER).or_else(|| old.split_once(OLD_MARKER)).map(|(base, _)| base).unwrap_or(&old);
    let next = if is_session_bound(session, primary) {
        format!("{}{}", base, render(session, primary))
    } else {
        base.into()
    };
    if next != old {
        context.project_resource_manifest = Some(next);
        true
    } else {
        false
    }
}

/// Scope 观察仍报告相对主工作区 Outside，但已配置的可写目录不再被误当未授权。
pub(crate) fn scope_write_authorized(
    bindings: &[crate::agent::context::resource_scope::ResourceScopeBinding],
    raw: &str,
) -> bool {
    let p = Path::new(raw);
    if !p.is_absolute() {
        return false;
    }
    let Some(target) = crate::agent::path_guard::canonical_target(p) else {
        return false;
    };
    bindings
        .iter()
        .filter(|b| {
            b.source == ResourceScopeSource::ProjectConfigured
                && b.kind == ResourceScopeKind::Filesystem
        })
        .filter(|b| {
            let root = Path::new(&b.locator);
            root.canonicalize().ok().is_some_and(|p| p == root) && target.starts_with(root)
        })
        .max_by_key(|b| Path::new(&b.locator).components().count())
        .is_some_and(|b| b.role == ResourceScopeRole::Destination)
}

#[cfg(test)]
mod tests;
