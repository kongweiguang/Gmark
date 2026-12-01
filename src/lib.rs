// @author kongweiguang

#![recursion_limit = "256"]
//! Gmark - a block-based Markdown and multi-format desktop workbench built with GPUI.
//!
//! This root crate is the thin desktop composition root wiring Layers 1–5
//! (`gmark-document-*`, `gmark-application`, `gmark-infrastructure`, `gmark-ui`,
//! `gmark-workbench`, and the four built-in `gmark-plugin-*` crates) with
//! platform bridges and update binaries.

mod adapters;
mod app;
mod builtin_plugins;
mod composition;
mod net;
mod platform;
#[cfg(test)]
mod spellcheck;
mod ui;

pub(crate) use adapters::{document_io, recovery};
pub(crate) use app::bootstrap::cli;
pub(crate) use app::diagnostics::{crash_report, perf};
pub(crate) use app::{app_menu, config, preferences, updater};
pub(crate) use platform::accessibility;
#[cfg(target_os = "windows")]
pub(crate) use platform::single_instance;
#[cfg(target_os = "macos")]
pub(crate) use platform::url as file_url;
pub(crate) use platform::window as window_chrome;
pub(crate) use ui::{i18n, theme};

/// 启动 gmark 桌面应用。
///
/// 该门面保持二进制入口稳定；启动顺序、平台生命周期与窗口恢复由内部组合根负责。
pub fn run() -> anyhow::Result<()> {
    app::bootstrap::run_app();
    Ok(())
}
