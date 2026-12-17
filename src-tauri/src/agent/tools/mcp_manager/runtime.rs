use crate::agent::{node_runtime, uv_runtime};
use crate::commands::mcp::{classify_runtime_path, runtime_status};
use crate::platform_env::{find, is_exec_file, python};
use serde_json::{json, Value};
use std::path::PathBuf;

// 复用实际启动命令的解析逻辑；仅找到 node 并不保证 npx 可用。
fn node_tool(name: &str) -> Option<PathBuf> {
    node_runtime::resolve_node()?;
    let (program, args, _) = node_runtime::rewrite_node_invocation(name, &[]);
    let path = PathBuf::from(program);
    if !is_exec_file(&path) {
        return None;
    }
    Some(args.first().map(PathBuf::from).unwrap_or(path))
}

pub(super) fn status() -> Value {
    let base = runtime_status(None);
    let mut report = json!({
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "node": base.node,
        "npm": classify_runtime_path(node_tool("npm"),node_runtime::app_node_dir()),
        "npx": classify_runtime_path(node_tool("npx"),node_runtime::app_node_dir()),
        "uv": base.uv, "uvx": base.uv,
        "python": classify_runtime_path(python(),None), "chrome":base.chrome,
        "shell":crate::platform_shell::current().program,
        "code_search": if find("rg").is_some() { "ripgrep" } else { "builtin" }
    });
    for tool in [
        "git", "rg", "codex", "soffice", "pdftoppm", "pdfinfo", "ffmpeg", "ffprobe",
    ] {
        report[tool] = json!(classify_runtime_path(find(tool), None));
    }
    report
}

pub(super) async fn ensure(runtime: &str) -> Result<Value, String> {
    match runtime {
        "node" | "npm" | "npx" => {
            node_runtime::ensure_node().await?;
        }
        "uv" | "uvx" => {
            uv_runtime::ensure_uv_optional(None).await?;
        }
        _ => {
            return Err(
                "runtime 支持 node、npm、npx、uv、uvx。Python 和 Chrome 仅检测，不改系统环境。"
                    .into(),
            )
        }
    }
    let mut report = status();
    if report[runtime]["ready"] != true {
        return Err(format!(
            "未找到可用的 {runtime}，请检查 runtime_status 中的路径。未修改系统 PATH。"
        ));
    }
    // 版本探测会运行程序，只在已委托就绪时执行。uvx 是 uv 的别名，验证 uv 本体。
    let version_arg = ["--version".to_string()];
    let (program, args, env) = if matches!(runtime, "uv" | "uvx") {
        uv_runtime::rewrite_uvx_invocation("uv", &version_arg)
    } else {
        node_runtime::rewrite_node_invocation(runtime, &version_arg)
    };
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio::process::Command::new(program)
            .args(args)
            .envs(env)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| format!("{runtime} 版本检测超过 15 秒"))?
    .map_err(|e| format!("{runtime} 启动失败：{e}"))?;
    if !output.status.success() {
        return Err(format!("{runtime} --version 退出状态 {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text
        .split_whitespace()
        .find(|word| {
            let v = word.trim_start_matches('v');
            v.len() < 64
                && v.starts_with(|c: char| c.is_ascii_digit())
                && v.contains('.')
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))
        })
        .ok_or_else(|| format!("{runtime} 未返回可识别版本"))?;
    report[runtime]["version"] = json!(version);
    Ok(report)
}

#[test]
fn platform_env_runtime_status_matches_resolvers() {
    let report = status();
    for name in [
        "git", "rg", "codex", "soffice", "pdftoppm", "pdfinfo", "ffmpeg", "ffprobe",
    ] {
        assert_eq!(report[name]["ready"], find(name).is_some());
    }
    assert_eq!(report["python"]["path"], json!(python()));
    assert_eq!(report["node"]["path"], json!(node_runtime::resolve_node()));
    assert_eq!(
        report["shell"],
        json!(crate::platform_shell::current().program)
    );
}
