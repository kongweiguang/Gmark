// @author kongweiguang

//! Platform helpers for opening or revealing local resources outside the editor.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

/// Opens a local resource with the platform's default handler.
pub fn open_local_resource(path: &Path) -> Result<()> {
    let mut command = platform_open_command(path);
    command.spawn().with_context(|| {
        format!(
            "failed to open '{}' with the system handler",
            path.display()
        )
    })?;
    Ok(())
}

/// Reveals a local resource in the platform file manager.
pub fn reveal_local_resource(path: &Path) -> Result<()> {
    let mut command = platform_reveal_command(path);
    command
        .spawn()
        .with_context(|| format!("failed to reveal '{}' in the file manager", path.display()))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn platform_open_command(path: &Path) -> Command {
    let mut command = Command::new("explorer.exe");
    command.arg(path);
    command
}

#[cfg(target_os = "macos")]
fn platform_open_command(path: &Path) -> Command {
    let mut command = Command::new("open");
    command.arg("--").arg(path);
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_open_command(path: &Path) -> Command {
    let mut command = Command::new("xdg-open");
    command.arg(path);
    command
}

#[cfg(target_os = "windows")]
fn platform_reveal_command(path: &Path) -> Command {
    let mut command = Command::new("explorer.exe");
    command.arg("/select,").arg(path);
    command
}

#[cfg(target_os = "macos")]
fn platform_reveal_command(path: &Path) -> Command {
    let mut command = Command::new("open");
    command.arg("-R").arg(path);
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_reveal_command(path: &Path) -> Command {
    let mut command = Command::new("xdg-open");
    command.arg(path.parent().unwrap_or(path));
    command
}
