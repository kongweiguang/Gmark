// @author kongweiguang

//! GPUI-free Chromium PNG export wrappers over `gmark-export`.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use gmark_export::ExportTheme;
pub use gmark_export::png_screenshot_params;

/// Renders a full-document PNG using a themed Chromium export.
pub fn render_png(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    gmark_export::render_png(markdown, theme, title, base_path)
}

/// Renders a full-document PNG while honoring cooperative cancellation.
pub fn render_png_cancellable(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    cancelled: &AtomicBool,
) -> anyhow::Result<Vec<u8>> {
    gmark_export::render_png_cancellable(markdown, theme, title, base_path, cancelled)
}
