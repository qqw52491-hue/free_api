use super::*;
use crate::agent::{context::SandwichContext, path_guard};

struct Fixture {
    base: PathBuf,
    primary: PathBuf,
    reference: PathBuf,
    session: String,
    other: String,
    conn: Connection,
}
impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("session-directory-{}", Uuid::new_v4()));
        // 按正式授权的契约使用物理路径，兼容系统临时目录别名和 Windows 路径前缀。
        std::fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let primary = base.join("primary");
        let reference = base.join("reference");
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::create_dir_all(&reference).unwrap();
        std::fs::write(reference.join("keep.txt"), "keep").unwrap();
        let conn = crate::db::init_db(&base.join("test.db")).unwrap();
        let session = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        for id in [&session, &other] {
            conn.execute("INSERT INTO chat_sessions (id,title,model_id,created_at,updated_at) VALUES (?1,'test','model','now','now')", params![id]).unwrap();
            workspace_access::bind_conversation(id, &primary, vec![]);
        }
        Self {
            base,
            primary,
            reference,
            session,
            other,
            conn,
        }
    }
    fn set(&self, access: DirectoryAccess) {
        set_row(
            &self.conn,
            &self.session,
            self.reference.to_str().unwrap(),
            access,
        )
        .unwrap();
    }
    fn read(&self, session: &str) -> bool {
        path_guard::ensure_readable_path(
            self.reference.join("keep.txt").to_str().unwrap(),
            &self.primary,
            Some(session),
            false,
        )
        .is_ok()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        workspace_access::revoke_session(&self.session);
        workspace_access::revoke_session(&self.other);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(start_paused = true)]
async fn free_session_live_write_grant_reserves_directory_and_preserves_read_only_access() {
    let f = Fixture::new();
    let lock = crate::agent::workspace_lock::acquire_workspace_lock;
    let session_guard = lock(&f.primary, &f.session, "free-run", "free conversation")
        .await
        .unwrap();
    let other_guard = lock(&f.reference, &f.other, "other-run", "reference owner")
        .await
        .unwrap();
    f.set(DirectoryAccess::ReadOnly);

    let error = set_row(
        &f.conn,
        &f.session,
        f.reference.to_str().unwrap(),
        DirectoryAccess::ReadWrite,
    )
    .unwrap_err();
    assert!(error.contains("可写范围重叠"));
    assert_eq!(
        read_session_directories(&f.conn, &f.session).unwrap()[0].access,
        DirectoryAccess::ReadOnly
    );
    assert_eq!(
        workspace_access::directories(Some(&f.session), &f.primary)[0].access,
        DirectoryAccess::ReadOnly
    );

    drop(other_guard);
    f.set(DirectoryAccess::ReadWrite);
    assert!(lock(&f.reference, &f.other, "other-run", "reference owner")
        .await
        .is_err());
    drop(session_guard);
    let replacement = lock(&f.reference, &f.other, "other-run", "reference owner")
        .await
        .unwrap();
    drop(replacement);
}

#[test]
fn session_permissions_are_live_isolated_and_write_includes_read() {
    let f = Fixture::new();
    assert!(!f.read(&f.session));
    assert!(!f.read(&f.other));
    f.set(DirectoryAccess::ReadOnly);
    assert!(f.read(&f.session));
    assert!(!f.read(&f.other));
    let target = f.reference.join("new.txt");
    assert!(path_guard::ensure_allowed_path(
        target.to_str().unwrap(),
        &f.primary,
        Some(&f.session),
        false
    )
    .unwrap_err()
    .contains("只读"));
    f.set(DirectoryAccess::ReadWrite);
    assert!(f.read(&f.session));
    assert!(path_guard::ensure_allowed_path(
        target.to_str().unwrap(),
        &f.primary,
        Some(&f.session),
        false
    )
    .is_ok());
    // 项目配置刷新不能把临时对话权限改掉。
    workspace_access::update_project(&f.session, &[]);
    assert!(f.read(&f.session));
    remove_row(&f.conn, &f.session, f.reference.to_str().unwrap()).unwrap();
    assert!(!f.read(&f.session));
    assert_eq!(
        std::fs::read_to_string(f.reference.join("keep.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn session_permissions_persist_and_rebind_on_resume_without_affecting_another_session() {
    let f = Fixture::new();
    f.set(DirectoryAccess::ReadOnly);
    workspace_access::revoke_session(&f.session);
    assert!(!f.read(&f.session));
    let reopened = crate::db::init_db(&f.base.join("test.db")).unwrap();
    super::super::directories::bind_session_directories(&reopened, &f.session, &f.primary, false)
        .unwrap();
    assert!(f.read(&f.session));
    assert!(!f.read(&f.other));
    let config = config_row(&reopened, &f.session).unwrap();
    assert_eq!(config.root_path, f.primary.to_string_lossy());
    assert_eq!(config.directories.len(), 1);
    assert_eq!(config.directories[0].access, DirectoryAccess::ReadOnly);
}

#[test]
fn malformed_paths_and_unknown_sessions_cannot_mutate_session_permissions() {
    let f = Fixture::new();
    assert!(set_row(
        &f.conn,
        "unknown",
        f.reference.to_str().unwrap(),
        DirectoryAccess::ReadWrite
    )
    .is_err());
    assert!(set_row(&f.conn, &f.session, ".", DirectoryAccess::ReadOnly).is_err());
    assert!(set_row(
        &f.conn,
        &f.session,
        f.primary.to_str().unwrap(),
        DirectoryAccess::ReadOnly
    )
    .is_err());
    assert!(set_row(
        &f.conn,
        &f.session,
        f.reference.join("keep.txt").to_str().unwrap(),
        DirectoryAccess::ReadOnly
    )
    .is_err());
    assert!(set_row(
        &f.conn,
        &f.session,
        f.base.join("missing").to_str().unwrap(),
        DirectoryAccess::ReadOnly
    )
    .is_err());
    let project =
        super::super::create_project_row(&f.conn, "project", f.primary.to_str().unwrap()).unwrap();
    let session =
        super::super::create_project_session_row(&f.conn, &project.id, "project session", "model")
            .unwrap();
    assert_eq!(
        config_row(&f.conn, &session.id).unwrap().project_id,
        Some(project.id)
    );
    set_row(
        &f.conn,
        &session.id,
        f.reference.to_str().unwrap(),
        DirectoryAccess::ReadWrite,
    )
    .unwrap();
    assert!(f.read(&session.id));
    workspace_access::revoke_session(&session.id);
    assert!(read_session_directories(&f.conn, &f.session)
        .unwrap()
        .is_empty());
    assert!(serde_json::from_str::<DirectoryAccess>("\"write_only\"").is_err());
}

#[test]
fn offline_directory_can_be_removed_and_session_deletion_revokes_runtime_only() {
    let f = Fixture::new();
    f.set(DirectoryAccess::ReadOnly);
    std::fs::rename(&f.reference, f.base.join("offline")).unwrap();
    remove_row(&f.conn, &f.session, f.reference.to_str().unwrap()).unwrap();
    assert!(read_session_directories(&f.conn, &f.session)
        .unwrap()
        .is_empty());
    std::fs::rename(f.base.join("offline"), &f.reference).unwrap();
    f.set(DirectoryAccess::ReadWrite);
    set_row(
        &f.conn,
        &f.other,
        f.reference.to_str().unwrap(),
        DirectoryAccess::ReadOnly,
    )
    .unwrap();
    // 注入测试目录，绝不触碰真实应用目录或用户数据库。
    crate::db::delete_session_completely(&f.conn, &f.session, Some(&f.base)).unwrap();
    assert!(workspace_access::session_primary(&f.session).is_none());
    assert!(!f.read(&f.session));
    assert!(f.read(&f.other));
    assert!(read_session_directories(&f.conn, &f.session)
        .unwrap()
        .is_empty());
    assert_eq!(
        std::fs::read_to_string(f.reference.join("keep.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn live_permission_context_refresh_keeps_original_task_plan_and_contract() {
    let f = Fixture::new();
    f.set(DirectoryAccess::ReadOnly);
    let mut ctx = SandwichContext::new("system".into(), "original goal".into());
    ctx.current_goal = "current goal".into();
    ctx.project_resource_manifest = Some("immutable prefix".into());
    ctx.review_contract = Some(serde_json::from_value(serde_json::json!({"scope_statement":"keep", "obligations":[{"id":"verify","question":"check","status":"open"}]})).unwrap());
    let mut cp = crate::agent::checkpoint::AgentCheckpoint::new(f.session.clone(), &ctx);
    cp.plan_phase = crate::agent::checkpoint::PlanPhase::Approved;
    cp.submitted_plan = Some(crate::agent::types::PlanSubmission {
        plan_summary: "keep plan".into(),
        ..Default::default()
    });
    let plan = serde_json::to_value(&cp.submitted_plan).unwrap();
    let contract = ctx.review_contract.clone();
    assert!(workspace_access::sync_context(
        &f.session, &f.primary, &mut ctx
    ));
    assert!(ctx
        .project_resource_manifest
        .as_ref()
        .unwrap()
        .contains("只读"));
    f.set(DirectoryAccess::ReadWrite);
    assert!(workspace_access::sync_context(
        &f.session, &f.primary, &mut ctx
    ));
    assert!(ctx
        .project_resource_manifest
        .as_ref()
        .unwrap()
        .contains("可读写"));
    assert!(workspace_access::scope_write_authorized(
        &ctx.resource_scope.bindings,
        f.reference.join("new.txt").to_str().unwrap()
    ));
    assert_eq!(ctx.user_goal, "original goal");
    assert_eq!(ctx.current_goal, "current goal");
    assert_eq!(ctx.review_contract, contract);
    assert_eq!(cp.plan_phase, crate::agent::checkpoint::PlanPhase::Approved);
    assert_eq!(serde_json::to_value(&cp.submitted_plan).unwrap(), plan);
    remove_row(&f.conn, &f.session, f.reference.to_str().unwrap()).unwrap();
    workspace_access::sync_context(&f.session, &f.primary, &mut ctx);
    assert!(!workspace_access::scope_write_authorized(
        &ctx.resource_scope.bindings,
        f.reference.join("new.txt").to_str().unwrap()
    ));
    assert!(ctx
        .project_resource_manifest
        .as_ref()
        .unwrap()
        .starts_with("immutable prefix"));
}

#[cfg(unix)]
#[test]
fn session_symlink_grants_stay_bound_to_canonical_directory_not_new_link_target() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let alias = f.base.join("alias");
    symlink(&f.reference, &alias).unwrap();
    let dirs = set_row(
        &f.conn,
        &f.session,
        alias.to_str().unwrap(),
        DirectoryAccess::ReadOnly,
    )
    .unwrap();
    assert_eq!(
        dirs[0].path,
        f.reference.canonicalize().unwrap().to_string_lossy()
    );
    assert!(f.read(&f.session));
    let outside = f.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    symlink(&outside, f.reference.join("escape")).unwrap();
    assert!(path_guard::ensure_readable_path(
        f.reference.join("escape/secret.txt").to_str().unwrap(),
        &f.primary,
        Some(&f.session),
        false
    )
    .is_err());
}

// 使用原生临时目录路径作为用户输入：macOS 可含 /var 别名，Windows 可不含 canonicalize 的扩展前缀。
#[test]
fn native_directory_spelling_uses_persisted_physical_key_for_restore_and_offline_revocation() {
    let f = Fixture::new();
    let raw_base = std::env::temp_dir().join(f.base.file_name().unwrap());
    let raw_reference = raw_base.join("reference").join(".");
    let file = f.reference.join("中文 reference.txt");
    std::fs::write(&file, "native directory evidence").unwrap();
    let granted = set_row(
        &f.conn,
        &f.session,
        raw_reference.to_str().unwrap(),
        DirectoryAccess::ReadOnly,
    )
    .unwrap();
    let key = granted[0].path.clone();
    assert_eq!(Path::new(&key), f.reference.canonicalize().unwrap());
    assert!(path_guard::ensure_readable_path(
        raw_reference.join("中文 reference.txt").to_str().unwrap(),
        &raw_base.join("primary"),
        Some(&f.session),
        false,
    )
    .is_ok());
    assert!(!f.read(&f.other));
    workspace_access::revoke_session(&f.session);
    super::super::directories::bind_session_directories(&f.conn, &f.session, &f.primary, false)
        .unwrap();
    assert!(f.read(&f.session));
    assert!(path_guard::ensure_allowed_path(
        file.to_str().unwrap(),
        &f.primary,
        Some(&f.session),
        false
    )
    .is_err());
    std::fs::remove_dir_all(&f.reference).unwrap();
    assert!(
        remove_row(&f.conn, &f.session, &key).unwrap().is_empty(),
        "目录离线时仍按保存键撤权"
    );
    std::fs::create_dir(&f.reference).unwrap();
    std::fs::write(f.reference.join("keep.txt"), "recreated").unwrap();
    assert!(!f.read(&f.session), "重建同名目录不能恢复已撤销的授权");
}

#[cfg(unix)]
#[test]
fn retargeting_a_grant_alias_or_its_physical_root_does_not_move_permission_after_rebind() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let alias = f.base.join("chosen-alias");
    let outside = f.base.join("ungranted");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "ungranted data").unwrap();
    symlink(&f.reference, &alias).unwrap();
    let granted = set_row(
        &f.conn,
        &f.session,
        alias.to_str().unwrap(),
        DirectoryAccess::ReadWrite,
    )
    .unwrap();
    assert_eq!(Path::new(&granted[0].path), f.reference);
    std::fs::remove_file(&alias).unwrap();
    symlink(&outside, &alias).unwrap();
    let rebind = || {
        workspace_access::revoke_session(&f.session);
        super::super::directories::bind_session_directories(&f.conn, &f.session, &f.primary, false)
            .unwrap();
    };
    rebind();
    assert!(f.read(&f.session), "原物理目录的权限保留");
    assert!(path_guard::ensure_readable_path(
        alias.join("keep.txt").to_str().unwrap(),
        &f.primary,
        Some(&f.session),
        false
    )
    .is_err());
    std::fs::remove_dir_all(&f.reference).unwrap();
    symlink(&outside, &f.reference).unwrap();
    rebind();
    assert!(
        !f.read(&f.session),
        "重新绑定时也不能把旧物理目录授权迁移到新链接目标"
    );
    assert!(!workspace_access::scope_write_authorized(
        &{
            let mut context = SandwichContext::new("sys".into(), "goal".into());
            workspace_access::sync_context(&f.session, &f.primary, &mut context);
            context.resource_scope.bindings
        },
        f.reference.join("new.txt").to_str().unwrap(),
    ));
}

#[test]
fn session_search_revocation_is_checked_before_cached_evidence_is_returned() {
    use serde_json::json;
    let f = Fixture::new();
    f.set(DirectoryAccess::ReadOnly);
    std::fs::write(
        f.reference.join("probe.rs"),
        "fn session_reference_symbol() {}\n",
    )
    .unwrap();
    let db = crate::db::DbState(std::sync::Arc::new(std::sync::Mutex::new(
        crate::db::init_db(&f.base.join("test.db")).unwrap(),
    )));
    let params = json!({"query":"session_reference_symbol", "kinds":["code"], "path":f.reference});
    let result =
        crate::agent::retrieval::dispatch_search(&db, &f.session, &params, Some(&f.primary));
    assert!(result.success, "{}", result.stderr);
    assert!(result.stdout.contains("session_reference_symbol"));
    let run = Uuid::new_v4().to_string();
    f.conn.execute("INSERT INTO agent_run_traces (id, session_id, goal, status, steps_json, started_at, updated_at) VALUES (?1,?2,'g','running','[]','now','now')", params![run, f.session]).unwrap();
    f.conn.execute("INSERT INTO agent_run_steps (run_id, seq, step_json) VALUES (?1,0,?2)", params![run,json!({"id":1,"action":"search","status":"succeeded","params":params,"output":result.stdout,"output_id":"cached-session-search"}).to_string()]).unwrap();
    let cached =
        crate::agent::retrieval::dispatch_search(&db, &f.session, &params, Some(&f.primary));
    assert_eq!(cached.route, "retrieval-cache");
    remove_row(&f.conn, &f.session, f.reference.to_str().unwrap()).unwrap();
    let denied =
        crate::agent::retrieval::dispatch_search(&db, &f.session, &params, Some(&f.primary));
    assert!(!denied.success);
    assert_eq!(denied.route, "search:path_denied");
    assert!(denied.stdout.is_empty());
}

#[test]
fn session_file_image_and_shell_cwd_tools_use_the_shared_permission_table() {
    use serde_json::json;
    let f = Fixture::new();
    f.set(DirectoryAccess::ReadOnly);
    let db = crate::db::DbState(std::sync::Arc::new(std::sync::Mutex::new(
        crate::db::init_db(&f.base.join("test.db")).unwrap(),
    )));
    let file = f.reference.join("keep.txt");
    let read = crate::agent::tools::local_file::dispatch(
        &db,
        &f.session,
        "read",
        &json!({"path":file}),
        Some(&f.primary),
    );
    assert!(read.success, "{}", read.stderr);
    assert!(read.stdout.contains("keep"));
    let denied = crate::agent::tools::local_file::dispatch(
        &db,
        &f.session,
        "write",
        &json!({"path":file,"content":"changed"}),
        Some(&f.primary),
    );
    assert!(!denied.success);
    assert!(denied.stderr.contains("只读"));
    let image = f.reference.join("image.png");
    std::fs::write(&image, b"image-test").unwrap();
    assert!(crate::agent::tools::view_image::resolve_and_encode_image(
        image.to_str().unwrap(),
        &f.primary,
        &f.session
    )
    .is_ok());
    let command = json!({"command":"echo session_directory_test", "cwd":f.reference});
    let shell =
        crate::agent::tools::local_shell::dispatch(&db, &f.session, "", &command, Some(&f.primary));
    assert_eq!(shell.route, "local_shell:cwd_denied");
    f.set(DirectoryAccess::ReadWrite);
    let shell =
        crate::agent::tools::local_shell::dispatch(&db, &f.session, "", &command, Some(&f.primary));
    assert!(shell.success, "{}", shell.stderr);
    assert!(shell.stdout.contains("session_directory_test"));
    remove_row(&f.conn, &f.session, f.reference.to_str().unwrap()).unwrap();
    assert!(crate::agent::tools::view_image::resolve_and_encode_image(
        image.to_str().unwrap(),
        &f.primary,
        &f.session
    )
    .is_err());
    assert_eq!(std::fs::read_to_string(file).unwrap(), "keep");
}

#[test]
fn project_private_permissions_survive_reload_and_shared_refresh_without_leaking() {
    use super::super::directories::{bind_session_directories, set_project_directory_row};
    let f = Fixture::new();
    let p = super::super::create_project_row(&f.conn, "A", f.primary.to_str().unwrap()).unwrap();
    for id in [&f.session, &f.other] {
        move_row(&f.conn, id, None, Some(&p.id)).unwrap();
    }
    f.set(DirectoryAccess::ReadWrite);
    assert!(f.read(&f.session));
    assert!(!f.read(&f.other));
    workspace_access::revoke_session(&f.session);
    bind_session_directories(&f.conn, &f.session, &f.primary, true).unwrap();
    let path = f.reference.to_str().unwrap();
    set_project_directory_row(&f.conn, &p.id, path, DirectoryAccess::ReadOnly).unwrap();
    let access =
        |id: &str| workspace_access::access_for_canonical(Some(id), &f.primary, &f.reference);
    assert_eq!(access(&f.session), Some(DirectoryAccess::ReadWrite));
    assert_eq!(access(&f.other), Some(DirectoryAccess::ReadOnly));
    let config = config_row(&f.conn, &f.session).unwrap();
    assert_eq!(config.inherited[0].access, DirectoryAccess::ReadOnly);
    assert_eq!(config.directories[0].access, DirectoryAccess::ReadWrite);
    let reply = crate::agent::tools::project_manager::directories(&f.session, Some(&f.primary));
    assert!(reply.success && reply.stdout.contains("read_write"));
    remove_row(&f.conn, &f.session, path).unwrap();
    assert_eq!(access(&f.session), Some(DirectoryAccess::ReadOnly));
    assert!(config_row(&f.conn, &f.other)
        .unwrap()
        .directories
        .is_empty());
}

#[test]
fn move_switches_workspace_keeps_history_and_never_resumes_previous_writes() {
    use super::super::directories::set_project_directory_row;
    use crate::agent::{
        checkpoint::AgentCheckpoint,
        control::SessionExecutionOwner,
        conversation::{should_start_new_turn, TaskStartMode},
    };
    let f = Fixture::new();
    let folder = |name: &str| {
        let path = f.base.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let target = folder("target");
    let old = folder("old-shared");
    let new = folder("new-shared");
    let a = super::super::create_project_row(&f.conn, "A", f.primary.to_str().unwrap()).unwrap();
    let b = super::super::create_project_row(&f.conn, "B", target.to_str().unwrap()).unwrap();
    let sid = &f.session;
    set_project_directory_row(
        &f.conn,
        &a.id,
        old.to_str().unwrap(),
        DirectoryAccess::ReadWrite,
    )
    .unwrap();
    set_project_directory_row(
        &f.conn,
        &b.id,
        new.to_str().unwrap(),
        DirectoryAccess::ReadOnly,
    )
    .unwrap();
    move_row(&f.conn, sid, None, Some(&a.id)).unwrap();
    f.set(DirectoryAccess::ReadOnly);
    f.conn.execute("INSERT INTO chat_messages(id, session_id, role, content, created_at) VALUES ('m',?1,'user','original message','now')",[sid]).unwrap();
    let cp = AgentCheckpoint::new(
        sid.clone(),
        &SandwichContext::new("system".into(), "goal".into()),
    );
    f.conn.execute("INSERT INTO agent_checkpoints(run_id,phase,snapshot_json,created_at,updated_at) VALUES (?1,'call_llm',?2,'now','now')",params![sid,serde_json::to_string(&cp).unwrap()]).unwrap();
    let guard = SessionExecutionOwner::acquire(sid, &Uuid::new_v4().to_string()).unwrap();
    assert!(move_row(&f.conn, sid, Some(&a.id), Some(&b.id)).is_err());
    drop(guard);
    assert!(move_row(&f.conn, sid, Some(&a.id), Some("missing")).is_err());
    assert!(move_row(&f.conn, sid, None, Some(&b.id)).is_err());
    assert_eq!(
        config_row(&f.conn, sid).unwrap().project_id.as_ref(),
        Some(&a.id)
    );
    move_row(&f.conn, sid, Some(&a.id), Some(&b.id)).unwrap();
    assert_eq!(
        project_workspace_for_session(&f.conn, sid).unwrap(),
        Some(target.clone())
    );
    assert_eq!(
        f.conn
            .query_row(
                "SELECT content FROM chat_messages WHERE session_id=?1 AND id='m'",
                [sid],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "original message"
    );
    assert!(workspace_access::directories(Some(sid), &f.primary).is_empty());
    let access = |path: &Path| workspace_access::access_for_canonical(Some(sid), &target, path);
    assert_eq!(access(&old), None);
    assert_eq!(access(&new), Some(DirectoryAccess::ReadOnly));
    assert_eq!(access(&f.reference), Some(DirectoryAccess::ReadOnly));
    let saved: String = f
        .conn
        .query_row(
            "SELECT snapshot_json FROM agent_checkpoints WHERE run_id=?1",
            [sid],
            |r| r.get(0),
        )
        .unwrap();
    let cp: AgentCheckpoint = serde_json::from_str(&saved).unwrap();
    assert!(should_start_new_turn(Some(&cp), None).unwrap());
    assert!(should_start_new_turn(Some(&cp), Some(TaskStartMode::Resume)).is_err());
    let mut next = SandwichContext::new("new workspace".into(), "new goal".into());
    cp.inherit_conversation_into(&mut next);
    assert_eq!(next.system_prompt, "new workspace");
    assert_eq!(next.epoch_system_prompt.as_deref(), Some("new workspace"));
}

#[test]
fn inheritance_is_scoped_to_one_conversation_project_and_shared_grant() {
    use super::super::directories::{
        bind_session_directories, remove_project_directory_row, set_project_directory_row,
    };
    let f = Fixture::new();
    let p = super::super::create_project_row(&f.conn, "A", f.primary.to_str().unwrap()).unwrap();
    let target = f.base.join("other");
    std::fs::create_dir(&target).unwrap();
    let q = super::super::create_project_row(&f.conn, "B", target.to_str().unwrap()).unwrap();
    let path = f.reference.to_str().unwrap();
    let id = &f.session;
    let change = |mode| set_inheritance(&f.conn, id, &p.id, path, mode);
    let share = |access| set_project_directory_row(&f.conn, &p.id, path, access).unwrap();
    for sid in [id, &f.other] {
        move_row(&f.conn, sid, None, Some(&p.id)).unwrap();
    }
    share(DirectoryAccess::ReadWrite);
    let access = || workspace_access::access_for_canonical(Some(id), &f.primary, &f.reference);
    change(Inheritance::ReadOnly).unwrap();
    assert_eq!(access(), Some(DirectoryAccess::ReadOnly));
    assert_eq!(
        workspace_access::access_for_canonical(Some(&f.other), &f.primary, &f.reference),
        Some(DirectoryAccess::ReadWrite)
    );
    change(Inheritance::Exclude).unwrap();
    assert!(set_row(
        &f.conn,
        id,
        &format!("{path}/."),
        DirectoryAccess::ReadWrite
    )
    .is_err());
    assert!(!f.read(id) && f.read(&f.other));
    assert!(
        !crate::agent::tools::project_manager::directories(id, Some(&f.primary))
            .stdout
            .contains("reference")
    );
    workspace_access::revoke_session(id);
    bind_session_directories(&f.conn, id, &f.primary, true).unwrap();
    share(DirectoryAccess::ReadOnly);
    assert!(!f.read(id) && f.read(&f.other));
    change(Inheritance::Follow).unwrap();
    assert_eq!(access(), Some(DirectoryAccess::ReadOnly));
    change(Inheritance::ReadWrite).unwrap();
    assert_eq!(access(), Some(DirectoryAccess::ReadWrite));
    remove_project_directory_row(&f.conn, &p.id, path).unwrap();
    assert!(!f.read(id));
    assert!(config_row(&f.conn, id).unwrap().overrides.is_empty());
    assert!(change(Inheritance::ReadWrite).is_err());
    share(DirectoryAccess::ReadOnly);
    assert_eq!(access(), Some(DirectoryAccess::ReadOnly));
    change(Inheritance::ReadWrite).unwrap();
    set_project_directory_row(&f.conn, &q.id, path, DirectoryAccess::ReadOnly).unwrap();
    move_row(&f.conn, id, Some(&p.id), Some(&q.id)).unwrap();
    assert_eq!(
        workspace_access::access_for_canonical(Some(id), &target, &f.reference),
        Some(DirectoryAccess::ReadOnly)
    );
    assert!(change(Inheritance::ReadWrite).is_err());
    move_row(&f.conn, id, Some(&q.id), Some(&p.id)).unwrap();
    assert_eq!(access(), Some(DirectoryAccess::ReadOnly));
}

#[tokio::test(start_paused = true)]
async fn excluded_shared_directory_needs_no_write_lock_and_failed_restore_rolls_back() {
    use super::super::directories::set_project_directory_row;
    use crate::agent::workspace_lock::acquire_workspace_lock;
    let f = Fixture::new();
    let p = super::super::create_project_row(&f.conn, "A", f.primary.to_str().unwrap()).unwrap();
    let path = f.reference.to_str().unwrap();
    let id = &f.session;
    move_row(&f.conn, id, None, Some(&p.id)).unwrap();
    set_project_directory_row(&f.conn, &p.id, path, DirectoryAccess::ReadOnly).unwrap();
    set_inheritance(&f.conn, id, &p.id, path, Inheritance::Exclude).unwrap();
    let _run = acquire_workspace_lock(&f.primary, id, "active", "current")
        .await
        .unwrap();
    let owner = acquire_workspace_lock(&f.reference, &f.other, "other", "other")
        .await
        .unwrap();
    set_project_directory_row(&f.conn, &p.id, path, DirectoryAccess::ReadWrite).unwrap();
    assert!(set_inheritance(&f.conn, id, &p.id, path, Inheritance::Follow).is_err());
    assert_eq!(
        config_row(&f.conn, id).unwrap().overrides.get(path),
        Some(&None)
    );
    assert!(!f.read(id));
    drop(owner);
    set_inheritance(&f.conn, id, &p.id, path, Inheritance::Follow).unwrap();
    assert!(f.read(id));
}

#[test]
fn moving_back_to_tasks_keeps_personal_grants_and_history_only() {
    use super::super::directories::{bind_session_directories, set_project_directory_row};
    use crate::agent::control::SessionExecutionOwner;
    let f = Fixture::new();
    let id = &f.session;
    let project =
        super::super::create_project_row(&f.conn, "A", f.primary.to_str().unwrap()).unwrap();
    let shared = f.base.join("shared");
    std::fs::create_dir(&shared).unwrap();
    let path = shared.to_str().unwrap();
    set_project_directory_row(&f.conn, &project.id, path, DirectoryAccess::ReadOnly).unwrap();
    for sid in [id, &f.other] {
        move_row(&f.conn, sid, None, Some(&project.id)).unwrap();
    }
    f.set(DirectoryAccess::ReadWrite);
    set_inheritance(&f.conn, id, &project.id, path, Inheritance::ReadWrite).unwrap();
    f.conn.execute("INSERT INTO chat_messages(id,session_id,role,content,created_at) VALUES ('m',?1,'user','keep','now')",[id]).unwrap();
    let mut ctx = SandwichContext::new("system".into(), "goal".into());
    assert!(workspace_access::sync_context(id, &f.primary, &mut ctx));
    assert!(ctx.assemble_messages()[1]
        .content
        .as_str()
        .unwrap()
        .contains(path));
    let detach = || move_row(&f.conn, id, Some(&project.id), None);
    let owner = SessionExecutionOwner::acquire(id, &Uuid::new_v4().to_string()).unwrap();
    assert!(detach().is_err());
    drop(owner);
    assert!(move_row(&f.conn, id, Some("stale"), None).is_err());
    assert_eq!(
        workspace_access::access_for_canonical(Some(id), &f.primary, &shared),
        Some(DirectoryAccess::ReadWrite)
    );
    detach().unwrap();
    let tmp = path_guard::get_session_tmp_dir(id);
    assert!(project_workspace_for_session(&f.conn, id)
        .unwrap()
        .is_none());
    assert_eq!(workspace_access::session_primary(id).as_ref(), Some(&tmp));
    assert_eq!(
        workspace_access::access_for_canonical(Some(id), &tmp, &shared),
        None
    );
    assert_eq!(
        workspace_access::access_for_canonical(Some(id), &tmp, &f.primary),
        None
    );
    assert_eq!(
        workspace_access::access_for_canonical(Some(&f.other), &f.primary, &shared),
        Some(DirectoryAccess::ReadOnly)
    );
    workspace_access::revoke_session(id);
    bind_session_directories(&f.conn, id, &tmp, false).unwrap();
    assert!(workspace_access::sync_context(id, &tmp, &mut ctx));
    assert!(!workspace_access::sync_context(id, &tmp, &mut ctx));
    let messages = ctx.assemble_messages();
    let manifest = messages[1].content.as_str().unwrap();
    assert_eq!(manifest.matches("台账中的成功或拒绝").count(), 1);
    assert!(!manifest.contains(path));
    assert!(manifest.contains(f.reference.to_str().unwrap()));
    assert_eq!(
        workspace_access::access_for_canonical(Some(id), &tmp, &f.reference),
        Some(DirectoryAccess::ReadWrite)
    );
    assert_eq!(
        f.conn
            .query_row(
                "SELECT content FROM chat_messages WHERE session_id=?1",
                [id],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "keep"
    );
    move_row(&f.conn, id, None, Some(&project.id)).unwrap();
    assert_eq!(
        workspace_access::access_for_canonical(Some(id), &f.primary, &shared),
        Some(DirectoryAccess::ReadOnly)
    );
}
