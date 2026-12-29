use crate::agent::task_store;
use crate::db::DbState;
use tauri::{AppHandle, Manager, State};

// ==================== TASK STORE & TRACE COMMANDS ====================

#[tauri::command]
pub async fn agent_work_notices(state: State<'_, DbState>) -> Result<serde_json::Value, String> {
    crate::agent::work::notices(state.inner())
}

#[tauri::command]
pub async fn dismiss_agent_work_notice(
    state: State<'_, DbState>, work_id: String, event_id: String,
) -> Result<(), String> {
    crate::agent::work::dismiss_notice(state.inner(), &work_id, &event_id)
}

/// 和 Agent 共用只读会话投影。浏览不切换、不恢复目标会话。
#[tauri::command]
pub async fn browse_agent_sessions(
    state: State<'_, DbState>,
    current_session_id: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let db = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move ||
        task_store::sessions::browse(&db, &current_session_id, &params)
    ).await.map_err(|e| e.to_string())?
}

/// 列出当前 session 的任务资源目录。资源记录本体不会混入 Agent prompt。
#[tauri::command]
pub async fn get_agent_task_resources(
    state: State<'_, DbState>,
    session_id: String,
) -> Result<Vec<task_store::TaskResourceRef>, String> {
    task_store::list_resource_refs(state.inner(), &session_id)
}

/// 读取 Agent 自己生成的任务总结 Markdown 正文。路径必须位于 app_data/task_summaries 下。
#[tauri::command]
pub fn read_agent_summary_markdown(app: AppHandle, path: String) -> Result<String, String> {
    let summaries_root = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("无法定位应用数据目录: {}", error))?
        .join("task_summaries");
    let canonical_root = summaries_root
        .canonicalize()
        .map_err(|_| "任务总结目录不存在或尚未生成总结".to_string())?;
    let requested = std::path::PathBuf::from(path)
        .canonicalize()
        .map_err(|_| "任务总结文件不存在".to_string())?;
    if requested
        .extension()
        .and_then(|extension| extension.to_str())
        != Some("md")
        || !requested.starts_with(&canonical_root)
    {
        return Err("只允许读取 Agent 自动生成的任务总结 Markdown".to_string());
    }
    std::fs::read_to_string(&requested).map_err(|error| format!("无法读取任务总结: {}", error))
}

/// 返回指定会话全部已落盘的运行过程树。该数据仅用于历史复盘，不影响运行态恢复。
#[tauri::command]
pub async fn get_session_run_traces(
    state: State<'_, DbState>,
    session_id: String,
    compact: Option<bool>,
) -> Result<Vec<serde_json::Value>, String> {
    let db = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move ||
        crate::agent::run_trace::session_traces(&db, &session_id, compact.unwrap_or(false))
    ).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_session_first_goal(
    state: State<'_, DbState>,
    session_id: String,
) -> Result<Option<String>, String> {
    crate::agent::run_trace::session_first_goal(state.inner(), &session_id)
}

#[tauri::command]
pub async fn get_session_step_output(
    state: State<'_, DbState>,
    session_id: String,
    run_id: String,
    seq: i64,
    output_id: String,
) -> Result<String, String> {
    let db = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move ||
        crate::agent::run_trace::session_step_output(&db, &session_id, &run_id, seq, &output_id)
    ).await.map_err(|e| e.to_string())?
}

/// 分页读取当前 session 任务资源中的记录；底层会执行资源归属校验和 100 条上限。
#[tauri::command]
pub async fn get_agent_task_records(
    state: State<'_, DbState>,
    session_id: String,
    resource_id: String,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<serde_json::Value, String> {
    task_store::list_records_page(state.inner(), &session_id, &resource_id, offset, limit)
}

/// 返回内置的只读 Agent 回归评测目标。该目标不修改工作区，只用于真实执行链的行为验证。
#[tauri::command]
pub fn get_agent_read_only_regression_goal() -> String {
    crate::agent::evaluation::READ_ONLY_REGRESSION_GOAL.to_string()
}

/// 创建一次只读回归评测的启动标记，并返回固定评测目标。标记用于隔离同一会话的历史日志。
#[tauri::command]
pub fn begin_agent_read_only_regression(
    session_id: String,
) -> Result<crate::agent::evaluation::AgentEvaluationRun, String> {
    crate::agent::evaluation::begin_agent_evaluation(&session_id)
}

/// 基于已落盘的 LLM 交换日志与运行轨迹，生成指定评测的本地回归报告。
#[tauri::command]
pub fn generate_agent_evaluation_report(
    state: State<'_, DbState>,
    session_id: String,
    evaluation_id: Option<String>,
) -> Result<crate::agent::evaluation::AgentEvaluationReport, String> {
    crate::agent::evaluation::build_and_persist_report(
        state.inner(),
        &session_id,
        evaluation_id.as_deref(),
        None,
    )
}

// ==================== MANAGED ARTIFACT COMMANDS ====================

/// 查询指定会话的全部有效受管产物记录
#[tauri::command]
pub async fn list_session_artifacts(
    state: State<'_, DbState>,
    session_id: String,
) -> Result<Vec<crate::agent::artifact_manager::ArtifactRecord>, String> {
    crate::agent::artifact_manager::list_session_artifacts(state.inner(), &session_id)
}

/// 根据 artifact_id 读取产物文本内容（用于前端富文本/代码/HTML渲染）
#[tauri::command]
pub async fn read_artifact_by_id(
    state: State<'_, DbState>,
    artifact_id: String,
) -> Result<String, String> {
    crate::agent::artifact_manager::read_artifact_content(state.inner(), &artifact_id)
}

#[tauri::command]
pub async fn read_artifact_preview_image(
    state: State<'_, DbState>,
    artifact_id: String,
    relative: String,
) -> Result<tauri::ipc::Response, String> {
    let db = state.inner().clone();
    let bytes = tauri::async_runtime::spawn_blocking(move ||
        crate::agent::artifact_manager::preview_image(&db, &artifact_id, &relative)
    ).await.map_err(|e| e.to_string())??;
    Ok(tauri::ipc::Response::new(bytes))
}

/// 根据 artifact_id 用操作系统默认程序打开文件
#[tauri::command]
pub async fn open_artifact_by_id(
    app: AppHandle,
    state: State<'_, DbState>,
    artifact_id: String,
) -> Result<(), String> {
    crate::agent::artifact_manager::open_artifact(&app, state.inner(), &artifact_id)
}

/// 根据 artifact_id 在系统文件管理器中高亮定位
#[tauri::command]
pub async fn reveal_artifact_by_id(
    app: AppHandle,
    state: State<'_, DbState>,
    artifact_id: String,
) -> Result<(), String> {
    crate::agent::artifact_manager::reveal_artifact(&app, state.inner(), &artifact_id)
}

/// 根据 artifact_id 安全删除产物记录与对应磁盘物理文件
#[tauri::command]
pub async fn delete_artifact_by_id(
    state: State<'_, DbState>,
    artifact_id: String,
) -> Result<(), String> {
    crate::agent::artifact_manager::delete_artifact(state.inner(), &artifact_id)
}

/// 将产物或文本另存为到用户指定的外部物理路径 (Native Save As)
#[tauri::command]
pub async fn export_artifact_to_file(
    state: State<'_, DbState>,
    artifact_id: Option<String>,
    source_path: Option<String>,
    content: Option<String>,
    target_path: String,
) -> Result<(), String> {
    let clean_target = crate::platform_env::local_path(&target_path)?;

    if let Some(text) = content {
        if !text.is_empty() {
            // 检查是否为 base64 数据或 Data URL，若是则解码为二进制写入，防止破坏图片等文件
            use base64::Engine;
            if let Some((_, payload)) = text.split_once(";base64,") {
                let clean_b64 = payload.trim();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(clean_b64)
                    .map_err(|e| format!("Base64数据解析失败: {}", e))?;
                std::fs::write(&clean_target, &bytes)
                    .map_err(|e| format!("写入二进制文件失败: {}", e))?;
                return Ok(());
            } else if text.starts_with("data:") && text.contains("base64,") {
                if let Some(pos) = text.find("base64,") {
                    let clean_b64 = text[pos + 7..].trim();
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(clean_b64)
                        .map_err(|e| format!("Base64数据解析失败: {}", e))?;
                    std::fs::write(&clean_target, &bytes)
                        .map_err(|e| format!("写入二进制文件失败: {}", e))?;
                    return Ok(());
                }
            }
            std::fs::write(&clean_target, text.as_bytes())
                .map_err(|e| format!("写入文件失败: {}", e))?;
            return Ok(());
        }
    }

    if let Some(art_id) = artifact_id {
        if let Ok(rec) = crate::agent::artifact_manager::get_artifact_record(state.inner(), &art_id)
        {
            std::fs::copy(&rec.canonical_path, &clean_target)
                .map_err(|e| format!("保存文件失败: {}", e))?;
            return Ok(());
        }
    }

    if let Some(src) = source_path {
        if let Ok(safe_src) = crate::commands::chat::resolve_safe_artifact_path(&src) {
            std::fs::copy(&safe_src, &clean_target).map_err(|e| format!("保存文件失败: {}", e))?;
            return Ok(());
        }
    }

    Err("无法导出文件: 未找到有效的源文件或内容".to_string())
}

/// 将真实文件以原生文件对象形式注入系统剪贴板 (支持在操作系统文件管理器、桌面或聊天软件中 Ctrl+V 粘贴文件)
#[tauri::command]
pub fn copy_file_to_clipboard(path: String) -> Result<(), String> {
    let safe_path = crate::commands::chat::resolve_safe_artifact_path(&path)?;
    let canonical = safe_path
        .canonicalize()
        .map_err(|e| format!("路径无效: {}", e))?;

    #[cfg(target_os = "linux")]
    {
        let file_uri = crate::platform_env::file_uri(&canonical)?;
        let gnome_data = format!("copy\n{}", file_uri);

        // 1. 尝试 wl-copy (Wayland 环境)
        if let Ok(mut child) = std::process::Command::new("wl-copy")
            .arg("--type")
            .arg("text/uri-list")
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(file_uri.as_bytes());
            }
            let _ = child.wait();
        }

        // 2. 尝试 xclip 写入 text/uri-list (X11 / KDE / 通用)
        if let Ok(mut child) = std::process::Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "text/uri-list"])
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(format!("{}\r\n", file_uri).as_bytes());
            }
            let _ = child.wait();
        }

        // 3. 尝试 xclip 写入 x-special/gnome-copied-files (GNOME Nautilus 深度支持)
        if let Ok(mut child) = std::process::Command::new("xclip")
            .args([
                "-selection",
                "clipboard",
                "-t",
                "x-special/gnome-copied-files",
            ])
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(gnome_data.as_bytes());
            }
            let _ = child.wait();
        }
    }

    #[cfg(windows)]
    {
        let mut cmd = clipboard_powershell();
        cmd.env("FREE_API_COPY_PATH", crate::platform_shell::process_dir(&canonical))
            .arg("$ErrorActionPreference = 'Stop'; Add-Type -AssemblyName System.Windows.Forms; $files = New-Object System.Collections.Specialized.StringCollection; [void]$files.Add($env:FREE_API_COPY_PATH); [System.Windows.Forms.Clipboard]::SetFileDropList($files)");
        check_clipboard_write(&mut cmd)?;
    }

    #[cfg(target_os = "macos")]
    check_clipboard_write(std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv\nset the clipboard to (POSIX file (item 1 of argv))\nend run"])
        .arg(&canonical))?;

    Ok(())
}

#[cfg(windows)]
fn clipboard_powershell() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(crate::platform_env::windows_powershell());
    cmd.creation_flags(0x08000000).args(["-NoProfile", "-NonInteractive", "-STA", "-Command"]);
    cmd
}

#[cfg(any(windows, target_os = "macos"))]
fn check_clipboard_write(cmd: &mut std::process::Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("无法启动剪贴板工具: {e}"))?;
    if !out.status.success() {
        return Err(format!("复制文件失败: {}", crate::platform_shell::decode(&out.stderr)));
    }
    Ok(())
}

/// 剪贴板图片载荷：两种来源分开携带
/// - data_urls: 剪贴板里直接就是图像二进制（截图工具/微信截图），已转 data URL
/// - file_paths: 文件管理器复制的文件（text/uri-list / gnome-copied-files），
///   交给前端复用 attachFilePaths → parse_attachment_file 既有管道
#[derive(serde::Serialize)]
pub struct ClipboardImagePayload {
    pub data_urls: Vec<String>,
    pub file_paths: Vec<String>,
}

/// 原生读取系统剪贴板中的图片/文件（解决 Linux Wayland/WebKitGTK 等桌面环境下
/// DOM paste 事件 clipboardData 为 null 或不携带文件项的问题）。
/// 关键：先枚举剪贴板提供的 MIME 类型再按类型拉取——只查 image/png 会漏掉
/// 文件管理器复制（uri-list）与非 png 截图（image/jpeg/bmp）。
#[tauri::command]
pub async fn read_clipboard_image() -> Result<Option<ClipboardImagePayload>, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::task::spawn_blocking(move || read_clipboard_image_sync()),
    )
    .await
    .map_err(|_| "剪贴板读取超时".to_string())?
    .map_err(|e| e.to_string())?
}

fn read_clipboard_image_sync() -> Result<Option<ClipboardImagePayload>, String> {
    use base64::Engine;
    let b64enc = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);

    #[cfg(target_os = "linux")]
    /// 从 uri-list / gnome-copied-files 文本中提取本地文件路径
    fn parse_uri_list(text: &str) -> Vec<String> {
        let mut paths = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line == "copy" || line == "cut" {
                continue;
            }
            if line.starts_with("file://") {
                let Ok(p) = crate::platform_env::local_path(line) else { continue; };
                if p.is_file() {
                    paths.push(p.to_string_lossy().into_owned());
                }
            }
        }
        paths
    }

    #[cfg(target_os = "linux")]
    {
        // ── Wayland: wl-paste ──
        if let Ok(list) = std::process::Command::new("wl-paste")
            .args(["--list-types"])
            .output()
        {
            let types: Vec<String> = String::from_utf8_lossy(&list.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .collect();
            let mut payload = ClipboardImagePayload { data_urls: vec![], file_paths: vec![] };
            // 1. 直接图像类型（截图：image/png、image/jpeg 等）
            for mime in types.iter().filter(|t| t.starts_with("image/")) {
                if let Ok(out) = std::process::Command::new("wl-paste")
                    .args(["--type", mime])
                    .output()
                {
                    if out.status.success() && !out.stdout.is_empty() {
                        payload.data_urls.push(format!("data:{};base64,{}", mime, b64enc(&out.stdout)));
                    }
                }
            }
            // 2. 文件管理器复制：uri-list → 解析出真实文件路径
            if types.iter().any(|t| t == "text/uri-list") {
                if let Ok(out) = std::process::Command::new("wl-paste")
                    .args(["--type", "text/uri-list"])
                    .output()
                {
                    payload.file_paths.extend(parse_uri_list(&String::from_utf8_lossy(&out.stdout)));
                }
            }
            if types.iter().any(|t| t.contains("gnome-copied-files")) {
                if let Ok(out) = std::process::Command::new("wl-paste")
                    .args(["--type", "x-special/gnome-copied-files"])
                    .output()
                {
                    payload.file_paths.extend(parse_uri_list(&String::from_utf8_lossy(&out.stdout)));
                }
            }
            if !payload.data_urls.is_empty() || !payload.file_paths.is_empty() {
                payload.file_paths.sort();
                payload.file_paths.dedup();
                return Ok(Some(payload));
            }
        }

        // ── X11 / 通用: xclip ──
        if let Ok(list) = std::process::Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "TARGETS", "-o"])
            .output()
        {
            let types: Vec<String> = String::from_utf8_lossy(&list.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .collect();
            let mut payload = ClipboardImagePayload { data_urls: vec![], file_paths: vec![] };
            for mime in types.iter().filter(|t| t.starts_with("image/")) {
                if let Ok(out) = std::process::Command::new("xclip")
                    .args(["-selection", "clipboard", "-t", mime, "-o"])
                    .output()
                {
                    if out.status.success() && !out.stdout.is_empty() {
                        payload.data_urls.push(format!("data:{};base64,{}", mime, b64enc(&out.stdout)));
                    }
                }
            }
            if types.iter().any(|t| t == "text/uri-list") {
                if let Ok(out) = std::process::Command::new("xclip")
                    .args(["-selection", "clipboard", "-t", "text/uri-list", "-o"])
                    .output()
                {
                    payload.file_paths.extend(parse_uri_list(&String::from_utf8_lossy(&out.stdout)));
                }
            }
            if !payload.data_urls.is_empty() || !payload.file_paths.is_empty() {
                payload.file_paths.sort();
                payload.file_paths.dedup();
                return Ok(Some(payload));
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let mut payload = ClipboardImagePayload { data_urls: vec![], file_paths: vec![] };
        // 1. 图像数据（截图/复制的图像内容）
        let script_img = "Add-Type -AssemblyName System.Windows.Forms; $img = [System.Windows.Forms.Clipboard]::GetImage(); if ($img) { $ms = New-Object System.IO.MemoryStream; $img.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png); [Convert]::ToBase64String($ms.ToArray()) }";
        if let Ok(output) = clipboard_powershell().arg(script_img)
            .output()
        {
            let b64 = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !b64.is_empty() {
                payload.data_urls.push(format!("data:image/png;base64,{}", b64));
            }
        }
        // 2. 文件复制（资源管理器 Ctrl+C 的 CF_HDROP 列表）
        let script_files = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Clipboard]::GetFileDropList() | ForEach-Object { $_ }";
        if let Ok(output) = clipboard_powershell().arg(script_files)
            .output()
        {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let p = std::path::PathBuf::from(line.trim());
                if p.is_file() {
                    payload.file_paths.push(p.to_string_lossy().into_owned());
                }
            }
        }
        if !payload.data_urls.is_empty() || !payload.file_paths.is_empty() {
            payload.file_paths.sort();
            payload.file_paths.dedup();
            return Ok(Some(payload));
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut payload = ClipboardImagePayload { data_urls: vec![], file_paths: vec![] };
        // 1. Finder 文件复制 → «class furl» 取 POSIX 路径
        if let Ok(out) = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", "try\nPOSIX path of (the clipboard as «class furl»)\non error\n\"\"\nend try"])
            .output()
        {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() && std::path::Path::new(&p).is_file() {
                payload.file_paths.push(p);
            }
        }
        // 2. 图像数据 → «class PNGf» 落临时文件再读回（osascript 不便直接吐二进制）
        let script_img = concat!(
            "try\n",
            "set pngData to the clipboard as «class PNGf»\n",
            "set outPath to (POSIX path of (path to temporary items folder)) & \"freeapi_clip_\" & (random number from 100000 to 999999) & \".png\"\n",
            "set fh to open for access (POSIX file outPath) with write permission\n",
            "set eof fh to 0\n",
            "write pngData to fh\n",
            "close access fh\n",
            "return outPath\n",
            "on error\nreturn \"\"\nend try"
        );
        if let Ok(out) = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", script_img])
            .output()
        {
            let tmp = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !tmp.is_empty() {
                if let Ok(bytes) = std::fs::read(&tmp) {
                    if !bytes.is_empty() {
                        payload.data_urls.push(format!("data:image/png;base64,{}", b64enc(&bytes)));
                    }
                }
                let _ = std::fs::remove_file(&tmp);
            }
        }
        if !payload.data_urls.is_empty() || !payload.file_paths.is_empty() {
            return Ok(Some(payload));
        }
    }

    let _ = &b64enc; // 非三桌面平台构建时抑制 unused 告警
    Ok(None)
}

#[cfg(test)]
mod clipboard_tests {
    //! 真实剪贴板 E2E（Linux/Wayland）：wl-copy 播种 → read_clipboard_image() 实读。
    //! 注意：会临时覆盖用户剪贴板内容。
    use super::*;
    use std::process::Command;

    fn has(cmd: &str) -> bool {
        Command::new("sh")
            .args(["-c", &format!("command -v {}", cmd)])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn skip() -> bool {
        !cfg!(target_os = "linux") || !has("wl-copy") || !has("wl-paste")
    }

    fn seed(mime: &str, data: &[u8]) {
        let mut child = Command::new("wl-copy")
            .args(["-t", mime])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("wl-copy spawn");
        use std::io::Write;
        child.stdin.take().unwrap().write_all(data).unwrap();
        child.wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    // 1x1 PNG
    const PNG_1PX: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc,
        0xff, 0xff, 0x3f, 0x03, 0x00, 0x05, 0xfe, 0x02, 0xfe, 0xa7, 0x20, 0x42, 0xb2, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// 两个场景合并为单测：真实剪贴板是全局共享态，并行测试会互相覆盖。
    #[tokio::test]
    async fn wayland_clipboard_end_to_end() {
        if skip() {
            eprintln!("skip: 非 Linux/Wayland 或缺 wl-copy/wl-paste");
            return;
        }
        // 场景1：截图二进制 → data URL
        seed("image/png", PNG_1PX);
        let p = read_clipboard_image().await.expect("command ok").expect("剪贴板图像应被识别");
        assert!(
            p.data_urls.iter().any(|u| u.starts_with("data:image/png;base64,")),
            "截图应产出 image/png data URL: {:?}",
            p.data_urls
        );
        // 场景2：文件管理器复制（uri-list + %20 转义）→ 真实文件路径
        uri_list_case().await;
    }

    async fn uri_list_case() {
        if skip() {
            eprintln!("skip: 非 Linux/Wayland 或缺 wl-copy/wl-paste");
            return;
        }
        let dir = std::env::temp_dir().join("clip e2e");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("paste test.png");
        std::fs::write(&file, PNG_1PX).unwrap();
        // file:// URI 带 %20 转义 → 验证 pct_decode 走通真实路径
        let uri = format!("file://{}", file.display().to_string().replace(' ', "%20"));
        seed("text/uri-list", format!("{}\r\n", uri).as_bytes());
        let payload = read_clipboard_image().await.expect("command ok");
        let p = payload.expect("uri-list 应被识别为文件");
        assert!(
            p.file_paths.iter().any(|f| f == &file.to_string_lossy()),
            "应解析出真实文件路径 {:?}，实际 {:?}",
            file,
            p.file_paths
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
