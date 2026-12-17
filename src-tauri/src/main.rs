#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // ACP 入口：由 Zed / JetBrains / AWS Quick 等客户端以子进程方式拉起，不启动桌面窗口。
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--acp")) {
        std::process::exit(tauri_app_lib::acp::run());
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new(tauri_app_lib::shell_receipt::MODE)) {
        let (Some(path), Some(script)) = (args.next(), args.next()) else {
            std::process::exit(2);
        };
        #[cfg(windows)]
        let program = args.next();
        if args.next().is_some() {
            std::process::exit(2);
        }
        let code = tauri_app_lib::shell_receipt::prepare_supervisor_signals()
            .and_then(|_| {
                #[cfg(windows)]
                if let Some(program) = program {
                    return tauri_app_lib::shell_receipt::supervise_windows(
                        std::path::Path::new(&path),
                        &script,
                        program.into(),
                    );
                }
                tauri_app_lib::shell_receipt::supervise(std::path::Path::new(&path), &script)
            })
            .unwrap_or_else(|error| {
                eprintln!("Shell supervisor: {error}");
                1
            });
        std::process::exit(code);
    }
    tauri_app_lib::run()
}
