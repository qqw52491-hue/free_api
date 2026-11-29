//! User-managed local Codex connections and project selection.
use crate::db::DbState;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

pub(crate) const PURPOSE: &str = "external_codex";
pub(crate) const EXECUTOR: &str = "project_external";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ExternalAgent {
    pub id: String,
    pub name: String,
    pub command: String,
    pub enabled: bool,
}

#[derive(Deserialize)]
pub(crate) struct ExternalAgentInput {
    id: Option<String>,
    name: String,
    command: String,
    enabled: bool,
}

fn read(row: &Row<'_>) -> rusqlite::Result<ExternalAgent> {
    Ok(ExternalAgent {
        id: row.get(0)?,
        name: row.get(1)?,
        command: row.get(2)?,
        enabled: row.get(3)?,
    })
}

fn save(db: &DbState, agent: ExternalAgentInput) -> Result<ExternalAgent, String> {
    let name = agent.name.trim().to_owned();
    let command = agent.command.trim().to_owned();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err("连接名称须为 1 至 80 个可显示字符。".into());
    }
    if !Path::new(&command).is_absolute() || command.chars().any(char::is_control) {
        return Err("请填写 Codex 可执行文件的绝对路径。".into());
    }
    let conn = db.writer()?;
    let id = if let Some(id) = agent.id {
        let changed = conn
            .execute(
                "UPDATE external_agents SET name=?2,command=?3,enabled=?4 WHERE id=?1",
                params![id, name, command, agent.enabled],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("这条外部 Agent 连接已不存在。".into());
        }
        id
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO external_agents(id,name,command,enabled) VALUES (?1,?2,?3,?4)",
            params![id, name, command, agent.enabled],
        )
        .map_err(|e| e.to_string())?;
        id
    };
    Ok(ExternalAgent {
        id,
        name,
        command,
        enabled: agent.enabled,
    })
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct ProjectAgentSelection {
    agent_ids: Vec<String>,
    default_agent_id: Option<String>,
}

fn project_selection(conn: &Connection, project: &str) -> Result<ProjectAgentSelection, String> {
    let mut stmt = conn
        .prepare(
            "SELECT agent_id,is_default FROM agent_project_external_agents
         WHERE project_id=?1 ORDER BY is_default DESC,agent_id",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = stmt.query([project]).map_err(|e| e.to_string())?;
    let mut selection = ProjectAgentSelection::default();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let id: String = row.get(0).map_err(|e| e.to_string())?;
        if row.get::<_, bool>(1).map_err(|e| e.to_string())? {
            selection.default_agent_id = Some(id.clone());
        }
        selection.agent_ids.push(id);
    }
    Ok(selection)
}

fn set_project_selection(
    db: &DbState,
    project: &str,
    selection: ProjectAgentSelection,
) -> Result<(), String> {
    let agents: BTreeSet<_> = selection.agent_ids.iter().map(String::as_str).collect();
    let default = selection.default_agent_id.as_deref();
    let valid_default = default.map_or(agents.is_empty(), |id| agents.contains(id));
    if !valid_default {
        return Err("有已选连接时，请从中选择一个默认连接。".into());
    }

    let mut conn = db.writer()?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_projects WHERE id=?1)",
            [project],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !exists {
        return Err("项目已不存在。".into());
    }
    for id in &agents {
        // A globally disabled connection may remain linked, so re-enabling it restores access.
        let selectable: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM external_agents a WHERE a.id=?2 AND
               (a.enabled=1 OR EXISTS(SELECT 1 FROM agent_project_external_agents b
                 WHERE b.project_id=?1 AND b.agent_id=a.id)))",
                params![project, id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !selectable {
            return Err("有连接不存在或已停用，请刷新后重新选择。".into());
        }
    }

    tx.execute(
        "DELETE FROM agent_project_external_agents WHERE project_id=?1",
        [project],
    )
    .map_err(|e| e.to_string())?;
    for id in agents {
        tx.execute(
            "INSERT INTO agent_project_external_agents(project_id,agent_id,is_default) VALUES (?1,?2,?3)",
            params![project, id, default == Some(id)],
        ).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

pub(crate) fn resolve_for_session(
    db: &DbState,
    session: &str,
    agent_id: Option<&str>,
) -> Result<(ExternalAgent, String), String> {
    db.reader()?.query_row(
        "SELECT a.id,a.name,a.command,a.enabled,p.root_path
         FROM agent_project_sessions s JOIN agent_projects p ON p.id=s.project_id
         JOIN agent_project_external_agents b ON b.project_id=p.id
         JOIN external_agents a ON a.id=b.agent_id AND a.enabled=1
         WHERE s.session_id=?1 AND ((?2 IS NULL AND b.is_default=1) OR b.agent_id=?2)",
        params![session, agent_id], |row| Ok((read(row)?, row.get(4)?)),
    ).optional().map_err(|e| e.to_string())?.ok_or_else(|| {
        if agent_id.is_some() {
            "指定的外部 Agent 未在当前项目启用或连接已停用，请用 child_task.models 查看可用连接；本次未启动。".into()
        } else {
            "当前项目没有可用的默认外部 Agent。请在项目页设置默认连接，或用 child_task.models 查看可点名的连接；本次未启动。".into()
        }
    })
}

pub(crate) fn project_catalog(db: &DbState, session: &str) -> Result<Vec<Value>, String> {
    let conn = db.reader()?;
    let mut stmt = conn
        .prepare(
            "SELECT a.id,a.name,b.is_default
         FROM agent_project_sessions s
         JOIN agent_project_external_agents b ON b.project_id=s.project_id
         JOIN external_agents a ON a.id=b.agent_id AND a.enabled=1
         WHERE s.session_id=?1 ORDER BY b.is_default DESC,a.name COLLATE NOCASE,a.id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([session], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "kind": "codex",
                "executor": EXECUTOR,
                "is_default": row.get::<_, bool>(2)?,
                "capabilities": {"read":true,"write":false,"cancel":true,"resume":false},
            }))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) async fn list_external_agents(
    state: tauri::State<'_, DbState>,
) -> Result<Vec<ExternalAgent>, String> {
    let conn = state.reader()?;
    let mut stmt = conn
        .prepare(
            "SELECT id,name,command,enabled FROM external_agents ORDER BY name COLLATE NOCASE,id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], read).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) async fn save_external_agent(
    state: tauri::State<'_, DbState>,
    agent: ExternalAgentInput,
) -> Result<ExternalAgent, String> {
    save(state.inner(), agent)
}

#[tauri::command]
pub(crate) async fn get_project_external_agents(
    state: tauri::State<'_, DbState>,
    project_id: String,
) -> Result<ProjectAgentSelection, String> {
    let conn = state.reader()?;
    project_selection(&conn, &project_id)
}

#[tauri::command]
pub(crate) async fn set_project_external_agents(
    state: tauri::State<'_, DbState>,
    project_id: String,
    selection: ProjectAgentSelection,
) -> Result<(), String> {
    set_project_selection(state.inner(), &project_id, selection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn external_connection_is_shared_but_selection_is_explicit_and_project_scoped() {
        let conn = crate::db::init_db(&Path::new(":memory:").to_path_buf()).unwrap();
        conn.execute_batch(
            "INSERT INTO agent_projects(id,name,root_path,created_at,updated_at) VALUES
                ('one','one','/one','now','now'), ('two','two','/two','now','now');
             INSERT INTO chat_sessions(id,title,model_id,created_at,updated_at) VALUES
                ('a','a','','now','now'), ('b','b','','now','now');
             INSERT INTO agent_project_sessions(session_id,project_id,created_at) VALUES
                ('a','one','now'), ('b','two','now');",
        )
        .unwrap();
        let db = DbState(Arc::new(Mutex::new(conn)));
        let path = std::env::current_exe()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let draft = |id, enabled| ExternalAgentInput {
            id,
            name: "Codex".into(),
            command: path.clone(),
            enabled,
        };
        let first = save(&db, draft(None, true)).unwrap().id;
        let second = save(&db, draft(None, true)).unwrap().id;
        let selection = |default: &str| ProjectAgentSelection {
            agent_ids: vec![first.clone(), second.clone()],
            default_agent_id: Some(default.to_owned()),
        };
        let resolved =
            |session, id| resolve_for_session(&db, session, id).map(|(agent, _)| agent.id);
        assert!(resolved("a", None).is_err());
        set_project_selection(&db, "one", selection(&first)).unwrap();
        assert_eq!(resolved("a", None).unwrap(), first);
        assert_eq!(resolved("a", Some(&second)).unwrap(), second);
        assert!(resolved("b", Some(&second)).is_err());
        assert!(resolved("a", Some("missing")).is_err());
        assert!(set_project_selection(&db, "missing", selection(&first)).is_err());
        assert!(set_project_selection(&db, "one", selection("missing")).is_err());
        assert_eq!(
            resolved("a", None).unwrap(),
            first,
            "invalid updates are atomic"
        );

        set_project_selection(&db, "one", selection(&second)).unwrap();
        assert_eq!(resolved("a", None).unwrap(), second);
        assert_eq!(resolved("a", Some(&first)).unwrap(), first);
        let catalog = project_catalog(&db, "a").unwrap();
        assert_eq!(catalog[0]["id"], second);
        assert_eq!(catalog[0]["is_default"], true);
        assert_eq!(catalog[1]["id"], first);
        assert_eq!(catalog[1]["capabilities"]["write"], false);
        assert!(project_catalog(&db, "b").unwrap().is_empty());

        save(&db, draft(Some(second.clone()), false)).unwrap();
        assert!(set_project_selection(&db, "two", selection(&second)).is_err());
        assert!(
            resolved("a", None).is_err(),
            "disabled default cannot route elsewhere"
        );
        assert!(resolved("a", Some(&second)).is_err());
        assert_eq!(resolved("a", Some(&first)).unwrap(), first);
        assert_eq!(project_catalog(&db, "a").unwrap()[0]["is_default"], false);
        set_project_selection(&db, "one", selection(&second)).unwrap();
        save(&db, draft(Some(second.clone()), true)).unwrap();
        assert_eq!(
            resolved("a", None).unwrap(),
            second,
            "re-enabling restores the binding"
        );

        set_project_selection(&db, "one", ProjectAgentSelection::default()).unwrap();
        assert!(resolved("a", None).is_err());
        assert!(resolved("a", Some(&first)).is_err());
        set_project_selection(&db, "one", selection(&first)).unwrap();
        let conn = db.writer().unwrap();
        conn.execute("DELETE FROM agent_projects WHERE id='one'", [])
            .unwrap();
        assert_eq!(
            project_selection(&conn, "one").unwrap(),
            ProjectAgentSelection::default()
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM external_agents", [], |row| row
                .get::<_, usize>(0))
                .unwrap(),
            2,
        );
    }
}
