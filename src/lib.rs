// @author kongweiguang

#![recursion_limit = "256"]
//! Gmark - a block-based Markdown and multi-format desktop workbench built with GPUI.
//!
//! This root crate is the thin desktop composition root wiring Layers 1–5
//! (`gmark-document-*`, `gmark-application`, `gmark-infrastructure`, `gmark-ui`,
//! `gmark-workbench`, and the built-in `gmark-plugin-*` crates) with
//! platform bridges and update binaries.

mod app;
mod builtin_plugins;
mod composition;
mod net;
mod platform;

pub(crate) use app::bootstrap::cli;
pub(crate) use app::diagnostics::crash_report;
pub(crate) use app::{app_menu, preferences, updater};
pub(crate) use gmark_application::perf;
pub(crate) use gmark_infrastructure::{document_io, recovery};
pub(crate) use gmark_ui::{actions, i18n, theme};
pub(crate) use platform::accessibility;
#[cfg(any(target_os = "windows", unix))]
pub(crate) use platform::single_instance;
#[cfg(target_os = "macos")]
pub(crate) use platform::url as file_url;
pub(crate) use platform::window as window_chrome;

/// 启动 gmark 桌面应用。
///
/// 该门面保持二进制入口稳定；启动顺序、平台生命周期与窗口恢复由内部组合根负责。
pub fn run() -> anyhow::Result<()> {
    app::bootstrap::run_app();
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/ui.rs"]
mod ui_tests;

#[cfg(test)]
#[path = "../tests/unit/components/actions.rs"]
mod action_tests;

#[cfg(test)]
#[path = "../tests/unit/app/perf_input.rs"]
mod perf_input_tests;
