//! Use the actual desktop executable, including its early supervisor entry point.
use std::{fs, process::Command};

#[test]
fn platform_shell_supervisor_preserves_script_and_exit_status() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("中文 测试 O'Brien");
    fs::create_dir(&root).unwrap();
    let receipt = root.join("receipt");
    fs::File::create(&receipt).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_free-api-chat"));
    child
        .current_dir(&root)
        .arg("--internal-shell-receipt")
        .arg(&receipt);
    #[cfg(windows)]
    {
        let powershell = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        child
            .arg("Write-Output \"中文 'ok'\"; exit 7")
            .arg(powershell);
    }
    #[cfg(not(windows))]
    child.arg("echo \"中文 'ok'\"; exit 7");

    let out = child.output().unwrap();
    assert_eq!(out.status.code(), Some(7), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "中文 'ok'");
    let result: serde_json::Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(result["exit_code"], 7);
    assert_eq!(result["success"], false);
}
