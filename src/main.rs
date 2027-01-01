// @author kongweiguang

//! Gmark process entry; application assembly and platform lifecycle are managed by the library interface.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Compatibility: During the migration process, the old helper function strictly checks against the
/// root `gmark.exe --version`; after a successful startup, it immediately transfers to the
/// `current` version of Velopack. This ensures that the root entry continues to run the old
/// business binary only after subsequent updates.
#[cfg(windows)]
fn dispatch_windows_bridge_root() -> Result<bool, String> {
    let executable =
        std::env::current_exe().map_err(|error| format!("无法定位 Windows 启动程序：{error}"))?;
    let Some(root) = executable.parent() else {
        return Ok(false);
    };
    if root
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("current"))
        || !root.join("Update.exe").is_file()
    {
        return Ok(false);
    }
    let current = root.join("current").join("gmark.exe");
    if !current.is_file() {
        return Ok(false);
    }
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    if arguments.len() == 1
        && matches!(
            arguments[0].to_str(),
            Some("--version" | "-v" | "--help" | "-h")
        )
    {
        return Ok(false);
    }
    std::process::Command::new(&current)
        .args(arguments)
        .current_dir(root.join("current"))
        .spawn()
        .map_err(|error| format!("无法启动 Velopack 当前版本：{error}"))?;
    Ok(true)
}

/// Let Velopack handle the installation lifecycle parameters before GPUI, single-instance locks,
/// and document recovery. This prevents the updater from recopying its exit and restart state
/// machines when replacing the currently running directory.
fn main() {
    #[cfg(windows)]
    match dispatch_windows_bridge_root() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            eprintln!("Gmark 启动失败: {error}");
            std::process::exit(1);
        }
    }
    velopack::VelopackApp::build().run();
    if let Err(error) = gmark::run() {
        eprintln!("Gmark 启动失败: {error:#}");
        std::process::exit(1);
    }
}
