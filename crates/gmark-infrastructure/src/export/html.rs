// @author kongweiguang

//! GPUI-free HTML and clipboard export adapters backed by `gmark-export`.

use std::path::Path;

pub use gmark_export::{
    ClipboardFragment, ClipboardSelection, ExportBackend, ExportCancellation,
    ExportCancellationHandle, ExportEngine, ExportLocale, ExportMediaDisplay, ExportMediaMode,
    ExportOptions, ExportRequest, ExportTheme, PreparedHtmlResources, RenderedMathSvg,
    TypstExportBackend, TypstPaperSize, contains_tibetan_text, copy_export_asset_cancellable,
    count_local_export_resources, count_local_resource_cards, export_clipboard_fragment,
    export_clipboard_fragment_with_options, prepare_html_resources,
    prepare_html_resources_with_locale, prepare_html_resources_with_options,
    prepare_html_resources_with_progress, render_chromium_pdf_html_request,
    render_chromium_pdf_html_with_base_dir, render_chromium_pdf_html_with_locale,
    render_chromium_pdf_html_with_options, render_html, render_html_fragment_request,
    render_html_fragment_with_base_dir, render_html_fragment_with_locale,
    render_html_fragment_with_options, render_html_request, render_html_with_base_dir,
    render_html_with_locale, render_html_with_options, render_latex_svg_hex,
    render_typst_doc_markdown, render_typst_doc_pdf, render_typst_doc_pdf_with_shadows,
    render_typst_doc_png, render_typst_doc_png_with_shadows, render_typst_doc_svg,
    render_typst_doc_svg_with_shadows, render_typst_source, resolve_local_image_path_with_root,
};

/// Renders a safe HTML body fragment for rich clipboard transfer using default options.
pub fn render_clipboard_fragment_with_base_dir(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
) -> String {
    gmark_export::render_html_fragment_with_base_dir(markdown, theme, base_dir)
}

/// Renders a safe HTML body fragment for rich clipboard transfer forwarding all [`ExportOptions`].
pub fn render_clipboard_fragment_with_options(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
    options: &ExportOptions,
) -> String {
    gmark_export::render_html_fragment_with_options(markdown, theme, base_dir, options)
}
