// @author kongweiguang

//! GPUI-free Chromium PDF export wrappers over `gmark-export`.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use gmark_export::ExportTheme;
pub use gmark_export::{chromium_pdf_params, file_url_from_path};

/// Renders a full-document PDF using a themed Chromium print export.
pub fn render_pdf(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    gmark_export::render_pdf(markdown, theme, title, base_path)
}

/// Renders a full-document PDF while honoring cooperative cancellation.
pub fn render_pdf_cancellable(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_path: Option<&Path>,
    cancelled: &AtomicBool,
) -> anyhow::Result<Vec<u8>> {
    gmark_export::render_pdf_cancellable(markdown, theme, title, base_path, cancelled)
}
