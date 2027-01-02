// @author kongweiguang

//! Thin standalone update-progress window entry delegating to `kong-gpui-workbench`.
//!
//! Uses structured `kong_updater::UpdateError::is_not_found()` via
//! `kong_gpui_workbench::read_progress` instead of matching localized OS error strings (Bug #2).

use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
};

use gpui::App;
#[cfg(test)]
pub use kong_gpui_workbench::{AgentProgressState as AgentState, ProgressRead, read_progress};
pub use kong_gpui_workbench::{run_update_progress_window, validate_progress_path};

const PROGRESS_ARGUMENT: &str = "--progress";

/// Input accepted by the standalone progress agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentArgs {
    pub progress_path: PathBuf,
}

/// Parses `--progress <transaction-progress.json>` or `--help`/`-h`.
pub fn parse_args(args: &[OsString]) -> Result<Option<AgentArgs>, String> {
    match args {
        [flag] if flag == "--help" || flag == "-h" => Ok(None),
        [flag, path] if flag == PROGRESS_ARGUMENT => {
            let path = PathBuf::from(path);
            validate_progress_path(&path)?;
            Ok(Some(AgentArgs {
                progress_path: path,
            }))
        }
        _ => Err(format!(
            "usage: gmark-update-agent {PROGRESS_ARGUMENT} <transaction-progress.json>"
        )),
    }
}

/// Launches the read-only update progress window hosted by `kong_gpui_workbench`.
pub fn run(args: AgentArgs) -> i32 {
    let progress_path = args.progress_path;
    let app = gpui_platform::application().with_quit_mode(gpui::QuitMode::LastWindowClosed);
    let exit_code = Arc::new(AtomicI32::new(0));
    let exit_code_for_app = exit_code.clone();
    app.run(move |cx: &mut App| {
        if let Err(error) = run_update_progress_window(progress_path, "Gmark Update", cx) {
            eprintln!("failed to open update feedback window: {error}");
            exit_code_for_app.store(1, Ordering::SeqCst);
            cx.quit();
        }
    });
    exit_code.load(Ordering::SeqCst)
}

#[cfg(test)]
#[path = "../../tests/unit/update_agent/mod.rs"]
mod tests;
