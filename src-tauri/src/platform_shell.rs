//! Select one shell for command execution, verification, watches and model guidance.
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    Sh,
    PowerShell,
    Cmd,
}

#[derive(Debug)]
pub(crate) struct Shell {
    pub program: PathBuf,
    pub dialect: Dialect,
}

pub(crate) fn current() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(|| {
        #[cfg(windows)]
        {
            windows_shell()
        }
        #[cfg(not(windows))]
        {
            Shell {
                program: if cfg!(target_os = "macos") {
                    "/bin/sh"
                } else {
                    "sh"
                }
                .into(),
                dialect: Dialect::Sh,
            }
        }
    })
}

#[cfg(windows)]
fn windows_shell() -> Shell {
    let system32 = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let pwsh = std::env::var_os("ProgramFiles")
        .into_iter()
        .map(|root| PathBuf::from(root).join(r"PowerShell\7\pwsh.exe"))
        .chain(std::env::split_paths(&path).map(|p| p.join("pwsh.exe")))
        .chain([system32.join(r"WindowsPowerShell\v1.0\powershell.exe")])
        .find(|p| p.is_absolute() && p.is_file());
    match pwsh {
        Some(program) => Shell {
            program,
            dialect: Dialect::PowerShell,
        },
        None => Shell {
            program: system32.join("cmd.exe"),
            dialect: Dialect::Cmd,
        },
    }
}

impl Dialect {
    pub fn tmp(self) -> &'static str {
        match self {
            Self::Sh => "$SESSION_TMP_DIR",
            Self::PowerShell => "$env:SESSION_TMP_DIR",
            Self::Cmd => "%SESSION_TMP_DIR%",
        }
    }

    pub fn snapshot(self) -> &'static str {
        match self {
            Self::Sh => "$FREE_API_VERIFY_SCRIPT",
            Self::PowerShell => "$env:FREE_API_VERIFY_SCRIPT",
            Self::Cmd => "%FREE_API_VERIFY_SCRIPT%",
        }
    }

    pub fn references_snapshot(self, script: &str) -> bool {
        let upper;
        let text = if self == Self::Sh {
            script
        } else {
            upper = script.to_ascii_uppercase();
            upper.as_str()
        };
        let prefix = match self {
            Self::Cmd => return text.contains(self.snapshot()),
            Self::Sh => "$FREE_API_VERIFY_SCRIPT",
            Self::PowerShell => "$ENV:FREE_API_VERIFY_SCRIPT",
        };
        text.contains(&format!("{}{{{}}}", '$', &prefix[1..]))
            || text.match_indices(prefix).any(|(i, name)| {
                !text[i + name.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            })
    }

    pub fn argument(self, arg: &str) -> Result<String, &'static str> {
        match self {
            Self::Sh => Ok(format!("'{}'", arg.replace('\'', "'\\''"))),
            Self::PowerShell => {
                let mut quoted = String::from("'");
                for c in arg.chars() {
                    // PowerShell also treats smart single quotes as delimiters.
                    if matches!(c, '\'' | '‘' | '’' | '‚' | '‛') {
                        quoted.push(c);
                    }
                    quoted.push(c);
                }
                quoted.push('\'');
                Ok(quoted)
            }
            Self::Cmd => {
                // cmd expands %variables% even in quoted arguments.
                if arg.contains(['"', '%', '\n', '\r']) {
                    return Err(
                        "CMD 无法按字面传递含双引号、百分号或换行的 args。可改用 env 或脚本文件。",
                    );
                }
                let trailing = arg.chars().rev().take_while(|&c| c == '\\').count();
                Ok(format!("\"{arg}{}\"", "\\".repeat(trailing)))
            }
        }
    }
}

impl Shell {
    pub fn command(&self, script: &OsStr) -> Command {
        let mut cmd = Command::new(&self.program);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        match self.dialect {
            Dialect::Sh => {
                cmd.arg("-c").arg(script);
            }
            Dialect::PowerShell => {
                // One argv value without an intermediate cmd.exe. Preserve native exit codes.
                let body = format!(
                    "$ProgressPreference = 'SilentlyContinue'\n\
                     [Console]::OutputEncoding = $OutputEncoding = [Text.UTF8Encoding]::new($false)\n\
                     {}\n\
                     if (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}",
                    script.to_string_lossy()
                );
                cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
                    .arg(body);
            }
            #[cfg(windows)]
            Dialect::Cmd => {
                use std::os::windows::process::CommandExt;
                // A single /C line can still redirect echo using the original
                // code page even after chcp. Start the script interpreter only
                // after the hidden console has switched to UTF-8. Delayed
                // expansion keeps user metacharacters out of the outer parser.
                let chcp = self.program.with_file_name("chcp.com");
                cmd.env("FREE_API_CMD_SCRIPT", script)
                    .args(["/D", "/V:ON", "/S", "/C"])
                    .raw_arg(format!(
                        r#"""{}" 65001 >nul && "{}" /D /V:OFF /S /C "set "FREE_API_CMD_SCRIPT=" & !FREE_API_CMD_SCRIPT!"""#,
                        chcp.display(), self.program.display()
                    ));
            }
            #[cfg(not(windows))]
            Dialect::Cmd => unreachable!("cmd is only selected on Windows"),
        }
        cmd
    }
}

/// Path authorization uses the canonical path. Only simplify a compatible
/// Windows verbatim prefix at the process boundary, after authorization.
pub(crate) fn process_dir(dir: &Path) -> &Path {
    #[cfg(windows)]
    {
        dunce::simplified(dir)
    }
    #[cfg(not(windows))]
    {
        dir
    }
}

pub(crate) fn command(script: &str) -> Command {
    let mut cmd = current().command(OsStr::new(script));
    if cfg!(any(windows, target_os = "macos")) {
        cmd.env(
            "PATH",
            crate::agent::tools::local_shell::get_enriched_path_env(),
        );
    }
    cmd
}

/// Shell streams are UTF-8 by default. Legacy Windows executables may still
/// write the system OEM code page directly to redirected stdout/stderr.
pub(crate) fn decode(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    #[cfg(windows)]
    if let Err(err) = std::str::from_utf8(bytes) {
        // Do not reinterpret an otherwise valid UTF-8 stream cut at the byte limit.
        if err.error_len().is_some() {
            if let Some(text) = decode_code_page(bytes, windows_sys::Win32::Globalization::CP_OEMCP)
            {
                return std::borrow::Cow::Owned(text);
            }
        }
    }
    String::from_utf8_lossy(bytes)
}

#[cfg(windows)]
fn decode_code_page(bytes: &[u8], page: u32) -> Option<String> {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};
    let length = i32::try_from(bytes.len()).ok()?;
    let mut buf = vec![0u16; bytes.len()];
    // SAFETY: source and destination are distinct, with the specified byte
    // and UTF-16 capacities. A failed conversion returns zero.
    let written = unsafe {
        MultiByteToWideChar(
            page,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            length,
            buf.as_mut_ptr(),
            length,
        )
    };
    (written > 0).then(|| String::from_utf16_lossy(&buf[..written as usize]))
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}

pub(crate) fn environment_hint() -> String {
    let shell = current();
    let path = crate::agent::tools::local_shell::get_enriched_path_env();
    let dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    let extensions: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    let tools = [
        "git", "rg", "node", "npm", "pnpm", "python", "python3", "py", "cargo", "go", "bash", "zsh",
    ]
    .into_iter()
    .filter(|name| {
        dirs.iter().any(|dir| {
            extensions
                .iter()
                .any(|ext| executable(&dir.join(format!("{name}{ext}"))))
        })
    })
    .collect::<Vec<_>>()
    .join(", ");
    let usage = match shell.dialect {
        Dialect::Sh if cfg!(target_os="macos") =>
            "使用 POSIX sh 和 BSD 工具，例 pwd、ls -la、grep -n。避免 GNU 专用选项，zsh 语法请显式调用 zsh。",
        Dialect::Sh => "使用 POSIX sh，例 pwd、ls -la、grep -n。Bash 专用语法请显式调用 bash。",
        Dialect::PowerShell => "使用 PowerShell，例 Get-Location、Get-ChildItem、Select-String、Get-Content。路径用 -LiteralPath，带空格程序用 & '完整路径'。外部程序后可用 exit $LASTEXITCODE。npm 可用 npm.cmd。兼容 5.1 时避免 && 和 ||。",
        Dialect::Cmd => "使用 CMD，例 cd、dir、type、findstr。跨盘用 cd /d，成功后继续用 &&。",
    };
    format!("【本机命令环境】{} / {}，local_shell、宿主验证和命令监听使用 {}。{} local_shell 会话目录用 \"{}\"，verify_command 引用脚本快照用 \"{}\"。PATH 中发现的工具文件（未试运行）{}。\n",
        std::env::consts::OS, std::env::consts::ARCH, shell.program.file_name().unwrap_or_default().to_string_lossy(),
        usage, shell.dialect.tmp(), shell.dialect.snapshot(), if tools.is_empty() {"无"} else {&tools})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{host_verify, tools::local_shell};
    use serde_json::json;

    #[test]
    fn dialect_literals_and_snapshot_references_are_not_interchangeable() {
        use Dialect::*;
        assert_eq!(Sh.argument("a'b").unwrap(), "'a'\\''b'");
        assert_eq!(PowerShell.argument("it's $x; &").unwrap(), "'it''s $x; &'");
        assert_eq!(Cmd.argument("a & b").unwrap(), "\"a & b\"");
        for arg in ["%TEMP%", "x\"& dir", "a\nb"] {
            assert!(Cmd.argument(arg).is_err());
        }
        for shell in [Sh, PowerShell, Cmd] {
            for other in [Sh, PowerShell, Cmd] {
                assert_eq!(shell.references_snapshot(other.snapshot()), shell == other);
            }
            assert!(!shell.references_snapshot("$env:FREE_API_VERIFY_SCRIPT_OLD"));
        }
        assert!(PowerShell.references_snapshot("$env:free_api_verify_script"));
        assert!(Sh.references_snapshot("${FREE_API_VERIFY_SCRIPT}"));
        assert!(PowerShell.references_snapshot("${env:FREE_API_VERIFY_SCRIPT}"));
    }

    #[test]
    fn environment_card_describes_the_selected_shell() {
        let hint = environment_hint();
        assert!(hint.contains(std::env::consts::OS));
        assert!(hint.contains(current().dialect.tmp()));
        assert!(hint.contains(current().dialect.snapshot()));
        #[cfg(target_os = "linux")]
        assert_eq!(current().program, Path::new("sh"));
        #[cfg(target_os = "macos")]
        assert_eq!(current().program, Path::new("/bin/sh"));
        #[cfg(windows)]
        assert_ne!(current().dialect, Dialect::Sh);
    }

    #[test]
    fn local_shell_preserves_cwd_env_and_literal_arguments() {
        let data = crate::agent::review_team::tests::TestDb::new();
        let dir = data.root.join("代码 空格 ' test");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("here.txt"), "cwd-ok").unwrap();
        let cmd = match current().dialect {
            Dialect::Sh => "cat here.txt; echo \"$PROBE\"; echo \"$SESSION_TMP_DIR\"",
            Dialect::PowerShell => {
                "Get-Content -LiteralPath here.txt; $env:PROBE; $env:SESSION_TMP_DIR"
            }
            Dialect::Cmd => "type here.txt & echo %PROBE% & echo %SESSION_TMP_DIR%",
        };
        let session = uuid::Uuid::new_v4().to_string();
        let res = local_shell::dispatch(
            &data.db,
            &session,
            "exec",
            &json!({
                "command":cmd,"cwd":dir.file_name().unwrap().to_str().unwrap(),"env":{"PROBE":"中文 ok"}
            }),
            Some(&data.root),
        );
        assert!(res.success, "{}", res.stderr);
        for key in ["cwd-ok", "中文 ok", &session] {
            assert!(res.stdout.contains(key), "{}", res.stdout);
        }
        let value = "中文 O'Brien $HOME & spaces";
        let res = local_shell::dispatch(
            &data.db,
            &session,
            "exec",
            &json!({
                "command":"git", "args":["-c",format!("user.name={value}"),"config","--get","user.name"]
            }),
            Some(&dir),
        );
        assert!(
            res.success && res.stdout.contains(value),
            "{} / {}",
            res.stdout,
            res.stderr
        );
    }

    #[tokio::test]
    async fn host_verification_uses_the_selected_interpreter_and_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("带 空格");
        std::fs::create_dir(&dir).unwrap();
        let (cmd, fail) = match current().dialect {
            Dialect::Sh => ("sh \"$FREE_API_VERIFY_SCRIPT\"", "exit 7"),
            Dialect::PowerShell => (
                "Get-Content -LiteralPath $env:FREE_API_VERIFY_SCRIPT -Encoding UTF8",
                "cmd.exe /d /c exit 7",
            ),
            Dialect::Cmd => ("type \"%FREE_API_VERIFY_SCRIPT%\"", "exit /b 7"),
        };
        let outcome = host_verify::run_command(&dir, fail, 15).await;
        assert_eq!(outcome.exit_code, "7", "{}", outcome.output_tail);
        let obligation = serde_json::from_value(json!({
            "id":"shell", "question":"snapshot", "verify_command":cmd, "verify_script":"echo snapshot-ok"
        })).unwrap();
        let results = host_verify::run_obligation_verifications(&dir, &[obligation]).await;
        assert!(
            results[0].passed && results[0].output_tail.contains("snapshot-ok"),
            "{results:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_powershell_and_cmd_fallbacks_preserve_exit_codes() {
        use crate::agent::dispatcher::is_destructive_shell_command;
        assert!(is_destructive_shell_command(
            "Get-Date; Remove-Item -LiteralPath a.txt"
        ));
        assert!(is_destructive_shell_command("del a.txt"));
        assert!(!is_destructive_shell_command(
            "Get-Content -LiteralPath a.txt"
        ));
        assert_eq!(decode("测试".as_bytes()), "测试");
        assert_eq!(
            decode_code_page(&[0xd6, 0xd0, 0xce, 0xc4], 936).as_deref(),
            Some("中文")
        );
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        for (dialect, exe, script) in [
            (
                Dialect::PowerShell,
                r"WindowsPowerShell\v1.0\powershell.exe",
                "Write-Output '测试 ok'; cmd.exe /d /c exit 9",
            ),
            (
                Dialect::Cmd,
                "cmd.exe",
                r#"echo 测试 ok & echo "%PROBE% & !PROBE!" & exit /b 9"#,
            ),
        ] {
            let shell = Shell {
                dialect,
                program: system.join(exe),
            };
            let output = shell
                .command(OsStr::new(script))
                .env("PROBE", "值")
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(9), "{output:?}");
            let stdout = std::str::from_utf8(&output.stdout).unwrap();
            assert!(stdout.contains("测试 ok"), "{exe}: {output:?}");
            if dialect == Dialect::Cmd {
                assert!(stdout.contains(r#""值 & !PROBE!""#), "{output:?}");
            }
        }
    }
}
