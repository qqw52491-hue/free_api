//! 用户在当前对话设置中显式授权；与项目配置隔离，不改变任务/审查状态。
use super::*;
use crate::agent::workspace_access::{self, DirectoryAccess, DirectoryOverrides, ProjectDirectory};

#[derive(Debug, Serialize)]
pub struct SessionDirectoryConfig {
    pub root_path: String,
    pub directories: Vec<ProjectDirectory>,
    pub project_id: Option<String>,
    pub inherited: Vec<ProjectDirectory>,
    pub overrides: DirectoryOverrides,
}

fn ensure_session(conn: &Connection, session: &str) -> Result<(), String> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM chat_sessions WHERE id=?1)",
            params![session],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !exists {
        return Err("当前对话不存在，请重新打开对话后配置目录。".into());
    }
    Ok(())
}

pub(super) fn read_session_directories(
    conn: &Connection,
    session: &str,
) -> Result<Vec<ProjectDirectory>, String> {
    let mut stmt = conn.prepare("SELECT canonical_path, access FROM agent_session_directories WHERE session_id=?1 ORDER BY canonical_path").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![session], |r| {
            let access: String = r.get(1)?;
            Ok(ProjectDirectory {
                path: r.get(0)?,
                access: if access == "read_write" {
                    DirectoryAccess::ReadWrite
                } else {
                    DirectoryAccess::ReadOnly
                },
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

pub(super) fn read_overrides(
    conn: &Connection,
    session: &str,
    project: &str,
) -> Result<DirectoryOverrides, String> {
    let mut stmt = conn.prepare("SELECT canonical_path, access FROM agent_session_directory_overrides WHERE session_id=?1 AND project_id=?2").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![session, project], |row| {
            let access = row.get::<_, Option<String>>(1)?.map(|s| {
                if s == "read_write" {
                    DirectoryAccess::ReadWrite
                } else {
                    DirectoryAccess::ReadOnly
                }
            });
            Ok((row.get(0)?, access))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<DirectoryOverrides, _>>()
        .map_err(|e| e.to_string())
}

pub(crate) fn config_row(
    conn: &Connection,
    session: &str,
) -> Result<SessionDirectoryConfig, String> {
    ensure_session(conn, session)?;
    let project = project_for_session(conn, session)?;
    let primary = match &project {
        Some(p) => PathBuf::from(&p.root_path),
        None => workspace_access::session_primary(session)
            .unwrap_or_else(|| crate::agent::path_guard::get_session_tmp_dir(session)),
    };
    let inherited = match &project {
        Some(p) => super::directories::list_project_directories_row(conn, &p.id)?,
        None => vec![],
    };
    Ok(SessionDirectoryConfig {
        root_path: primary.to_string_lossy().into_owned(),
        overrides: match &project {
            Some(p) => read_overrides(conn, session, &p.id)?,
            None => DirectoryOverrides::new(),
        },
        project_id: project.map(|p| p.id),
        inherited,
        directories: read_session_directories(conn, session)?,
    })
}

fn set_row(
    conn: &Connection,
    session: &str,
    raw: &str,
    access: DirectoryAccess,
) -> Result<Vec<ProjectDirectory>, String> {
    let config = config_row(conn, session)?;
    let path = super::directories::canonical_extra_directory(raw, Path::new(&config.root_path))?;
    // Native pickers can return a different spelling or a symlink to a shared path.
    if config.inherited.iter().any(|d| Path::new(&d.path) == path)
        && !config
            .directories
            .iter()
            .any(|d| Path::new(&d.path) == path)
    {
        return Err("该目录已由项目共享，请在共享列表中调整本对话的权限。".into());
    }
    change_row(conn, session, &path, Some(access))
}

fn remove_row(
    conn: &Connection,
    session: &str,
    path: &str,
) -> Result<Vec<ProjectDirectory>, String> {
    change_row(conn, session, Path::new(path), None)
}

fn change_row(
    conn: &Connection,
    session: &str,
    path: &Path,
    access: Option<DirectoryAccess>,
) -> Result<Vec<ProjectDirectory>, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    if let Some(access) = access {
        tx.execute("INSERT INTO agent_session_directories (session_id, canonical_path, access, updated_at) VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(session_id, canonical_path) DO UPDATE SET access=excluded.access, updated_at=excluded.updated_at",
            params![session, path.to_string_lossy(), access.as_str(), Utc::now().to_rfc3339()]).map_err(|e| e.to_string())?;
    } else {
        tx.execute(
            "DELETE FROM agent_session_directories WHERE session_id=?1 AND canonical_path=?2",
            params![session, path.to_string_lossy()],
        )
        .map_err(|e| e.to_string())?;
    }
    publish_change(tx, session, path).map(|config| config.directories)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Inheritance {
    Follow,
    Exclude,
    ReadOnly,
    ReadWrite,
}

fn set_inheritance(
    conn: &Connection,
    session: &str,
    project: &str,
    path: &str,
    mode: Inheritance,
) -> Result<SessionDirectoryConfig, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let config = config_row(&tx, session)?;
    if config.project_id.as_deref() != Some(project)
        || !config.inherited.iter().any(|d| d.path == path)
        || config.directories.iter().any(|d| d.path == path)
    {
        return Err("项目、共享目录或对话授权已变化，请重新加载目录设置。".into());
    }
    match mode {
        Inheritance::Follow => {
            tx.execute("DELETE FROM agent_session_directory_overrides WHERE session_id=?1 AND project_id=?2 AND canonical_path=?3", params![session,project,path]).map_err(|e|e.to_string())?;
        }
        mode => {
            let access = match mode {
                Inheritance::ReadOnly => Some("read_only"),
                Inheritance::ReadWrite => Some("read_write"),
                _ => None,
            };
            tx.execute("INSERT INTO agent_session_directory_overrides(session_id,project_id,canonical_path,access) VALUES (?1,?2,?3,?4)
                ON CONFLICT(session_id,project_id,canonical_path) DO UPDATE SET access=excluded.access",
                params![session,project,path,access]).map_err(|e|e.to_string())?;
        }
    }
    publish_change(tx, session, Path::new(path))
}

#[tauri::command]
pub async fn set_agent_session_inheritance(
    state: State<'_, DbState>,
    session_id: String,
    project_id: String,
    path: String,
    mode: Inheritance,
) -> Result<SessionDirectoryConfig, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    set_inheritance(&conn, &session_id, &project_id, &path, mode)
}

fn publish_change(
    tx: rusqlite::Transaction<'_>,
    session: &str,
    path: &Path,
) -> Result<SessionDirectoryConfig, String> {
    let config = config_row(&tx, session)?;
    let primary = PathBuf::from(&config.root_path);
    let effective = workspace_access::effective_directories(
        &primary,
        &config.inherited,
        &config.directories,
        &config.overrides,
    );
    crate::agent::reviewer_gatekeeper::capture_new_writable_directories_on(
        &tx, session, &primary, &effective,
    )?;
    let publish = || {
        tx.commit().map_err(|e| e.to_string())?;
        workspace_access::bind_permissions(
            session,
            &primary,
            config.project_id.clone(),
            config.inherited.clone(),
            config.directories.clone(),
            config.overrides.clone(),
        );
        Ok(config)
    };
    if effective
        .iter()
        .any(|d| Path::new(&d.path) == path && d.access == DirectoryAccess::ReadWrite)
    {
        crate::agent::workspace_lock::publish_writable_directory([session], path, publish)
    } else {
        publish()
    }
}

#[tauri::command]
pub async fn get_agent_session_directory_config(
    state: State<'_, DbState>,
    session_id: String,
) -> Result<SessionDirectoryConfig, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    config_row(&conn, &session_id)
}
#[tauri::command]
pub async fn set_agent_session_directory(
    state: State<'_, DbState>,
    session_id: String,
    path: String,
    access: DirectoryAccess,
) -> Result<Vec<ProjectDirectory>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    set_row(&conn, &session_id, &path, access)
}
#[tauri::command]
pub async fn remove_agent_session_directory(
    state: State<'_, DbState>,
    session_id: String,
    path: String,
) -> Result<Vec<ProjectDirectory>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    remove_row(&conn, &session_id, &path)
}

fn move_row(
    conn: &Connection,
    session: &str,
    previous: Option<&str>,
    target: Option<&str>,
) -> Result<(), String> {
    use crate::agent::control::{is_session_starting, SessionExecutionOwner};
    let _owner = SessionExecutionOwner::acquire(session, &Uuid::new_v4().to_string())?;
    if is_session_starting(session) {
        return Err("对话正在启动，请稍后移动。".into());
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    ensure_session(&tx, session)?;
    let current = project_for_session(&tx, session)?;
    if current.as_ref().map(|p| p.id.as_str()) != previous {
        return Err("对话所属项目已变化，请刷新列表后重试。".into());
    }
    if previous == target {
        return Ok(());
    }
    let busy: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_background_jobs WHERE parent_session_id=?1 AND status IN ('queued','running')
         UNION ALL SELECT 1 FROM agent_child_runs WHERE parent_session_id=?1 AND status IN ('queued','running'))",
        [session], |row| row.get(0),
    ).map_err(|e| e.to_string())?;
    if busy {
        return Err("还有后台任务在执行，请结束后再移动对话。".into());
    }
    let (primary, inherited) = match target {
        Some(id) => (
            canonical_directory(&get_project(&tx, id)?.root_path)?,
            super::directories::list_project_directories_row(&tx, id)?,
        ),
        None => (
            crate::agent::path_guard::get_session_tmp_dir(session),
            vec![],
        ),
    };
    let personal = read_session_directories(&tx, session)?;
    tx.execute(
        "DELETE FROM agent_session_directory_overrides WHERE session_id=?1",
        [session],
    )
    .map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    if let Some(id) = target {
        tx.execute("INSERT INTO agent_project_sessions(project_id,session_id,created_at) VALUES (?1,?2,?3)
            ON CONFLICT(session_id) DO UPDATE SET project_id=excluded.project_id, created_at=excluded.created_at",
            params![id, session, now]).map_err(|e|e.to_string())?;
    } else {
        tx.execute(
            "DELETE FROM agent_project_sessions WHERE session_id=?1",
            [session],
        )
        .map_err(|e| e.to_string())?;
    }
    // Project history is unbounded, while Tasks lists only the most recently updated sessions.
    tx.execute(
        "UPDATE chat_sessions SET updated_at=?1 WHERE id=?2",
        params![now, session],
    )
    .map_err(|e| e.to_string())?;
    // Keep the previous transcript and evidence, but never replay a pending
    // write, approval, or Git baseline in a different working directory.
    tx.execute("UPDATE agent_checkpoints SET snapshot_json=json_set(snapshot_json,'$.workspace_moved',json('true')),
        version=version+1 WHERE run_id=?1", [session]).map_err(|e|e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    workspace_access::bind_permissions(
        session,
        &primary,
        target.map(str::to_owned),
        inherited,
        personal,
        DirectoryOverrides::new(),
    );
    Ok(())
}

#[tauri::command]
pub async fn move_agent_session_to_project(
    state: State<'_, DbState>,
    session_id: String,
    previous_project_id: Option<String>,
    project_id: Option<String>,
) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    move_row(
        &conn,
        &session_id,
        previous_project_id.as_deref(),
        project_id.as_deref(),
    )
}

#[cfg(test)]
mod tests;
