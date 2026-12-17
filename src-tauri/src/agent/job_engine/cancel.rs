use crate::agent::types::DispatchResult;
use crate::db::DbState;

/// Both direct and composite calls must own the task and have a live local watcher.
pub(crate) fn cancel_shell(
    db: &DbState,
    session_id: &str,
    run_id: &str,
    params: &serde_json::Value,
) -> DispatchResult {
    let job_id = params
        .get("job_id")
        .or_else(|| params.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if job_id.is_empty() {
        return DispatchResult {
            view: None,
            stdout: String::new(),
            stderr: "❌ 缺少必填参数 job_id".to_string(),
            success: false,
            route: "job_cancel:missing".to_string(),
        };
    }

    let conn = match db.0.lock() {
        Ok(c) => c,
        Err(e) => {
            return DispatchResult {
                view: None,
                stdout: String::new(),
                stderr: format!("❌ DB 锁获取失败: {}", e),
                success: false,
                route: "job_cancel:db".to_string(),
            };
        }
    };
    let row = conn.query_row(
        concat!(
            "SELECT status, job_type, params_json FROM agent_background_jobs
                         WHERE id=?1 AND parent_session_id=?2 AND parent_run_id IN (",
            crate::agent::run_trace::task_run_ids!("?3", "?2"),
            ")"
        ),
        rusqlite::params![job_id, session_id, run_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    );
    drop(conn);

    let (status, job_type, params_json) = match row {
        Ok(r) => r,
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            return DispatchResult {
                view: None,
                stdout: String::new(),
                stderr: format!("❌ 未找到后台任务 {}", job_id),
                success: false,
                route: "job_cancel:not_found".to_string(),
            };
        }
        Err(e) => {
            return DispatchResult {
                view: None,
                stdout: String::new(),
                stderr: format!("查询后台任务失败，未发送信号：{e}"),
                success: false,
                route: "job_cancel:db".into(),
            }
        }
    };

    if status != "running" {
        return DispatchResult {
            view: None,
            stdout: format!("ℹ️ 任务 {} 已是终态（{}），无需中止。", job_id, status),
            stderr: String::new(),
            success: true,
            route: "job_cancel:already_terminal".to_string(),
        };
    }

    if job_type != "shell" {
        return DispatchResult { view: None,
                stdout: String::new(),
                stderr: format!(
                    "⚠️ 任务类型 [{}] 不支持 job_cancel 中止：watch 监听用 watch_stop，子任务用 resume_child 对质或人工仲裁。",
                    job_type
                ),
                success: false,
                route: "job_cancel:unsupported_type".to_string(),
            };
    }

    if !crate::agent::job_engine::shell_has_local_watcher(job_id) {
        return DispatchResult { view: None,
                stdout: String::new(),
                stderr: "此后台任务没有本进程的看守线程，无法凭历史 PID 确认进程身份。可以通过 wait_jobs 等待退出回执。".into(),
                success: false,
                route: "job_cancel:unverified_process".to_string(),
            };
    }
    let pid = serde_json::from_str::<serde_json::Value>(&params_json)
        .ok()
        .and_then(|v| v.get("pid").and_then(|p| p.as_u64()))
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| (2..=i32::MAX as u32).contains(p));
    let Some(pid) = pid else {
        return DispatchResult { view: None,
                stdout: String::new(),
                stderr: format!(
                    "⚠️ 任务 {} 行内无 pid 记录（可能来自旧版本启动），无法精确中止；请用 wait_jobs 回收任务状态。",
                    job_id
                ),
                success: false,
                route: "job_cancel:no_pid".to_string(),
            };
    };

    // TERM 软杀 → 800ms 后存活则 KILL 补刀（卡死场景 TERM 可能无效）
    crate::agent::tools::local_shell::kill_process_group(pid, "TERM");
    let still_alive = {
        std::thread::sleep(std::time::Duration::from_millis(800));
        #[cfg(unix)]
        {
            crate::agent::job_engine::shell_has_local_watcher(job_id)
                && crate::agent::tools::local_shell::process_group_exists(pid)
        }
        #[cfg(not(unix))]
        {
            false // windows taskkill /F 已足够；不做二次探测
        }
    };
    if still_alive {
        crate::agent::tools::local_shell::kill_process_group(pid, "KILL");
    }

    DispatchResult { view: None,
            stdout: format!(
                "🛑 已向后台任务 {} (pid {}, 进程组) 发送终止信号{}。终态与退出码由看守线程落库，稍后可用 wait_jobs 收取结论。",
                job_id,
                pid,
                if still_alive { "（TERM 未响应已补 SIGKILL）" } else { "" }
            ),
            stderr: String::new(),
            success: true,
            route: "job_cancel:sent".to_string(),
        }
}
