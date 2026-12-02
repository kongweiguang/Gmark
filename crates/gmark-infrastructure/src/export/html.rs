// @author kongweiguang

//! GPUI-free HTML and clipboard export wrappers over `gmark-export`.

use std::path::Path;

pub use gmark_export::{
    ExportMediaDisplay, ExportMediaMode, ExportOptions, ExportTheme, PreparedHtmlResources,
    contains_tibetan_text, copy_export_asset_cancellable, count_local_resource_cards,
    prepare_html_resources, prepare_html_resources_with_progress,
};

/// Renders a standalone themed HTML document without resolving relative assets.
pub fn render_html(markdown: &str, theme: &ExportTheme, title: &str) -> String {
    gmark_export::render_html(markdown, theme, title)
}

/// Renders a standalone themed HTML document, inlining local images relative to `base_dir`.
pub fn render_html_with_base_dir(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
) -> String {
    gmark_export::render_html_with_base_dir(markdown, theme, title, base_dir)
}

/// Renders a standalone themed HTML document using explicit media display export options.
pub fn render_html_with_options(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
    options: &ExportOptions,
) -> String {
    gmark_export::render_html_with_options(markdown, theme, title, base_dir, options)
}

/// Renders a safe HTML body fragment for rich clipboard transfer.
pub fn render_clipboard_fragment_with_base_dir(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
) -> String {
    gmark_export::render_html_fragment_with_base_dir(markdown, theme, base_dir)
}

/// Renders print-layout HTML tailored for Chromium PDF generation.
pub fn render_chromium_pdf_html_with_base_dir(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
) -> String {
    gmark_export::render_chromium_pdf_html_with_base_dir(markdown, theme, title, base_dir)
}
