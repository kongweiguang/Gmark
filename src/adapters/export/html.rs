// @author kongweiguang

//! Theme-to-infrastructure adapter for HTML export.

use std::path::Path;

use crate::theme::Theme;

use super::theme::export_theme;

#[cfg(test)]
pub(crate) fn render_html(markdown: &str, theme: &Theme, title: &str) -> String {
    gmark_infrastructure::export::render_html(markdown, &export_theme(theme), title)
}

#[cfg(test)]
pub(crate) fn render_chromium_pdf_html_with_base_dir(
    markdown: &str,
    theme: &Theme,
    title: &str,
    base_dir: Option<&Path>,
) -> String {
    gmark_infrastructure::export::render_chromium_pdf_html_with_base_dir(
        markdown,
        &export_theme(theme),
        title,
        base_dir,
    )
}

#[cfg(test)]
#[path = "../../../tests/unit/export/html.rs"]
mod tests;
