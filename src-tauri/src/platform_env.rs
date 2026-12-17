//! Read-only desktop discovery. Never install software or mutate process PATH here.
use std::path::{Path, PathBuf};

/// 常用开发工具链路径自动补齐（避免非交互式桌面进程丢失 pnpm/cargo/node/go 等二进制）
fn desktop_path() -> String {
    let current_path = std::env::var("PATH").unwrap_or_default();
    let mut paths_to_prepend: Vec<PathBuf> = Vec::new();

    if let Some(home) = dirs_next::home_dir() {
        let candidates = [
            home.join(".cargo").join("bin"),
            home.join(".local").join("bin"),
            home.join(".local").join("share").join("pnpm"),
            home.join(".yarn").join("bin"),
        ];
        for c in &candidates {
            if c.is_dir() {
                paths_to_prepend.push(c.clone());
            }
        }
    }

    #[cfg(unix)]
    {
        for p in &["/usr/local/bin", "/opt/homebrew/bin", "/usr/local/go/bin"] {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                paths_to_prepend.push(pb);
            }
        }
    }

    #[cfg(target_os = "macos")]
    for dir in [
        "/Applications/LibreOffice.app/Contents/MacOS",
        "/opt/homebrew/sbin",
        "/usr/local/sbin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        if Path::new(dir).is_dir() {
            paths_to_prepend.push(dir.into());
        }
    }
    #[cfg(windows)]
    for (root, dir) in [
        ("APPDATA", "npm"),
        ("LOCALAPPDATA", "pnpm"),
        ("ProgramFiles", "nodejs"),
        ("ProgramFiles", r"Git\cmd"),
        ("LOCALAPPDATA", r"Programs\Git\cmd"),
        ("LOCALAPPDATA", r"Programs\Python\Launcher"),
        ("ProgramFiles(x86)", r"LibreOffice\program"),
        ("ProgramFiles", r"poppler\bin"),
        ("LOCALAPPDATA", r"Microsoft\WinGet\Links"),
        ("USERPROFILE", r"scoop\shims"),
        ("ProgramFiles", r"LibreOffice\program"),
        ("ProgramFiles", r"poppler\Library\bin"),
        ("ProgramData", r"chocolatey\bin"),
        ("SystemRoot", "System32"),
    ] {
        if let Some(base) = std::env::var_os(root) {
            let path = PathBuf::from(base).join(dir);
            if path.is_dir() {
                paths_to_prepend.push(path);
            }
        }
    }

    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        // Per-user python.org installations need not be on the login PATH.
        if let Ok(entries) = std::fs::read_dir(PathBuf::from(base).join(r"Programs\Python")) {
            let mut bins: Vec<_> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|d| d.join("python.exe").is_file())
                .collect();
            bins.sort();
            paths_to_prepend.extend(bins.into_iter().rev());
        }
    }
    let original: Vec<_> = std::env::split_paths(&current_path).collect();
    let key = |path: &Path| {
        let name = path.to_string_lossy();
        if cfg!(windows) {
            name.to_ascii_lowercase()
        } else {
            name.into_owned()
        }
    };
    let mut seen: std::collections::HashSet<_> = original.iter().map(|p| key(p)).collect();
    paths_to_prepend.retain(|p| p.is_absolute() && seen.insert(key(p)));
    // Preserve the existing Linux shell order. On other desktops also use
    // inherited entries first, so direct execution and shell discovery agree.
    let mut dirs = original;
    if current_path.is_empty() {
        dirs.clear();
    }
    if cfg!(target_os = "linux") {
        dirs.splice(0..0, paths_to_prepend);
    } else {
        dirs.extend(paths_to_prepend);
    }
    std::env::join_paths(dirs)
        .ok()
        .and_then(|s| s.into_string().ok())
        .unwrap_or(current_path)
}

pub(crate) fn is_exec_file(p: &std::path::Path) -> bool {
    if !p.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn detect_system_chrome() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    for path in ["/opt/google/chrome/chrome", "/opt/microsoft/msedge/msedge"] {
        if is_exec_file(std::path::Path::new(path)) {
            return Some(path.into());
        }
    }
    let bin_names: &[&str] = if cfg!(windows) {
        &["chrome.exe", "msedge.exe"]
    } else {
        &[
            "google-chrome-stable",
            "google-chrome",
            "chromium",
            "chromium-browser",
            "microsoft-edge-stable",
            "microsoft-edge",
        ]
    };
    {
        let path_var = desktop_path();
        for dir in std::env::split_paths(&path_var) {
            if !dir.is_absolute() {
                continue;
            }
            for bin in bin_names {
                let cand = dir.join(bin);
                if is_exec_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        for p in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            let cand = std::path::PathBuf::from(p);
            if is_exec_file(&cand) {
                return Some(cand);
            }
        }
    }
    #[cfg(windows)]
    {
        let mut bases = Vec::new();
        for key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(v) = std::env::var(key) {
                bases.push(std::path::PathBuf::from(v));
            }
        }
        for base in bases {
            for rel in [
                "Google/Chrome/Application/chrome.exe",
                "Chromium/Application/chrome.exe",
                "Microsoft/Edge/Application/msedge.exe",
            ] {
                let cand = base.join(rel);
                if is_exec_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    None
}

// Prefer the inherited PATH for direct program launches. Never search the
// project directory implicitly or persist changes to the user's environment.
fn find_in(path: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    let extensions: &[&str] = if cfg!(windows) {
        match name {
            "codex" | "npm" | "npx" | "pnpm" => &[".exe", ".cmd"],
            _ => &[".exe"],
        }
    } else {
        &[""]
    };
    for dir in std::env::split_paths(path).filter(|p| p.is_absolute()) {
        for ext in extensions {
            let candidate = dir.join(format!("{name}{ext}"));
            #[cfg(windows)]
            if matches!(name, "python" | "python3" | "py")
                && dir.ends_with("WindowsApps")
                && candidate.metadata().is_ok_and(|m| m.len() == 0)
            {
                continue;
            }
            if is_exec_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub(crate) fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_in(&path, name).or_else(|| find_in(desktop_path().as_ref(), name))
}

pub(crate) fn python() -> Option<PathBuf> {
    let names = if cfg!(windows) {
        ["python", "python3"]
    } else {
        ["python3", "python"]
    };
    names
        .into_iter()
        .find_map(find)
        .or_else(|| if cfg!(windows) { find("py") } else { None })
}

pub(crate) fn review_path() -> String {
    if cfg!(target_os = "linux") {
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into())
    } else {
        get_enriched_path_env()
    }
}

pub(crate) fn program(name: &str) -> PathBuf {
    find(name).unwrap_or_else(|| name.into())
}

pub fn get_enriched_path_env() -> String {
    let path = desktop_path();
    let mut dirs: Vec<_> = std::env::split_paths(&path).collect();
    for bin in [
        crate::agent::node_runtime::resolve_node(),
        crate::agent::uv_runtime::resolve_uv(None),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(dir) = bin.parent() {
            if dir.is_absolute() && !dirs.iter().any(|p| p == dir) {
                dirs.push(dir.into());
            }
        }
    }
    std::env::join_paths(dirs)
        .ok()
        .and_then(|s| s.into_string().ok())
        .unwrap_or(path)
}

/// Used only after the worker's existing argv and permission checks.
/// Keep argv separate. In particular, never send it through cmd / PowerShell.
pub(crate) fn worker_command(argv: &[&str]) -> tokio::process::Command {
    let (name, args) = (argv[0], &argv[1..]);
    let mut command = if matches!(name, "node" | "npm" | "npx") {
        let (program, prefix, env) = crate::agent::node_runtime::rewrite_node_invocation(name, &[]);
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(prefix).envs(env);
        cmd
    } else if name == "python3" {
        let program = python().unwrap_or_else(|| name.into());
        let mut cmd = tokio::process::Command::new(&program);
        if program.file_name().is_some_and(|s| s == "py.exe") {
            cmd.arg("-3");
        }
        cmd
    } else if Path::new(name).components().count() > 1 {
        tokio::process::Command::new(name)
    } else {
        tokio::process::Command::new(program(name))
    };
    command.args(args);
    command
}

pub(crate) fn worker_hint() -> String {
    format!("\n本机 {}。run_command 直接按参数调用程序，不解析 Shell 语法。可发现的工具文件有 {}，仍按该角色授权选择。目录和文件可直接使用 list_dir、read_file。", std::env::consts::OS, shell_tools())
}

pub(crate) fn shell_tools() -> String {
    let path = get_enriched_path_env();
    [
        "git", "rg", "node", "npm", "npx", "uv", "uvx", "pnpm", "python", "python3", "py", "cargo",
        "go", "bash", "zsh", "codex", "soffice", "pdftoppm", "pdfinfo", "ffmpeg", "ffprobe",
    ]
    .into_iter()
    .filter(|name| find_in(path.as_ref(), name).is_some())
    .collect::<Vec<_>>()
    .join(", ")
}

pub(crate) fn file_uri(path: &Path) -> Result<String, String> {
    reqwest::Url::from_file_path(crate::platform_shell::process_dir(path))
        .map(|url| url.to_string())
        .map_err(|_| "文件路径无法转换为 URI".into())
}

pub(crate) fn local_path(raw: &str) -> Result<PathBuf, String> {
    if raw
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
    {
        let url = reqwest::Url::parse(raw).map_err(|e| format!("文件 URI 无效: {e}"))?;
        return url
            .to_file_path()
            .map_err(|_| "无法转换为本机文件路径".into());
    }
    Ok(raw.into())
}

#[cfg(windows)]
pub(crate) fn windows_powershell() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

#[tauri::command]
pub(crate) fn detect_codex_path() -> Option<String> {
    find("codex").map(|path| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lookup_prefers_absolute_search_paths_and_handles_spaces() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("中文 tools");
        std::fs::create_dir(&bin).unwrap();
        let name = if cfg!(windows) { "demo.exe" } else { "demo" };
        let program = bin.join(name);
        std::fs::write(&program, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(find_in(bin.as_os_str(), "demo").is_none());
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths([Path::new("."), &bin]).unwrap();
        assert_eq!(find_in(&path, "demo"), Some(program));
        assert_eq!(find_in(&path, "missing"), None);
        assert!(find_in(std::ffi::OsStr::new("."), "Cargo.toml").is_none());
    }

    #[test]
    fn local_uri_roundtrip_and_artifact_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("中文 # 10% O'Brien.txt");
        std::fs::write(&file, b"file").unwrap();
        let uri = file_uri(&file).unwrap();
        assert!(uri.contains("%23") && uri.contains("%25") && uri.contains("%20"));
        assert_eq!(local_path(&uri).unwrap(), file);
        assert_eq!(local_path(&file.to_string_lossy()).unwrap(), file);
        assert_eq!(
            crate::commands::chat::resolve_safe_artifact_path(&uri).unwrap(),
            file.canonicalize().unwrap()
        );
    }

    #[tokio::test]
    async fn worker_python_accepts_literal_arguments() {
        let result = worker_command(&[
            "python3",
            "-c",
            "import sys; print(sys.argv[1])",
            "ok & 'quoted value'",
        ])
        .output()
        .await
        .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            String::from_utf8(result.stdout).unwrap().trim(),
            "ok & 'quoted value'"
        );
    }

    #[test]
    fn available_runtime_binaries_reach_shell() {
        let path = get_enriched_path_env();
        for p in [
            crate::agent::node_runtime::resolve_node(),
            crate::agent::uv_runtime::resolve_uv(None),
        ]
        .into_iter()
        .flatten()
        {
            assert!(is_exec_file(&p));
            assert!(std::env::split_paths(&path).any(|dir| Some(dir.as_path()) == p.parent()));
        }
    }
}
