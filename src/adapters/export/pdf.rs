// @author kongweiguang

//! Theme-to-infrastructure adapter for Chromium PDF export.

#[cfg(test)]
use std::path::Path;

#[cfg(test)]
use crate::theme::{Theme, export_theme};

#[cfg(test)]
pub(crate) use gmark_infrastructure::export::{chromium_pdf_params, file_url_from_path};

#[cfg(test)]
pub(crate) fn render_pdf(
    markdown: &str,
    theme: &Theme,
    title: &str,
    base_path: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    gmark_infrastructure::export::render_pdf(markdown, &export_theme(theme), title, base_path)
}

#[cfg(test)]
pub(crate) fn render_pdf_cancellable(
    markdown: &str,
    theme: &Theme,
    title: &str,
    base_path: Option<&Path>,
    cancelled: &std::sync::atomic::AtomicBool,
) -> anyhow::Result<Vec<u8>> {
    gmark_infrastructure::export::render_pdf_cancellable(
        markdown,
        &export_theme(theme),
        title,
        base_path,
        cancelled,
    )
}

#[cfg(test)]
#[path = "../../../tests/unit/export/pdf.rs"]
mod tests;
