// @author kongweiguang

//! GPUI-free export adapters backed by `gmark-export`.
//!
//! Callers pass a serializable [`gmark_export::ExportTheme`] converted at the
//! UI boundary; this module never depends on GPUI or theme entities.

pub mod html;
pub mod image;
pub mod pdf;

/// Export target selected from the app menu or command palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// Full HTML document with embedded theme CSS.
    Html,
    /// Full-document PNG rendered from the themed HTML document.
    Png,
    /// PDF bytes rendered from the themed HTML document.
    Pdf,
}

impl ExportFormat {
    /// File extension used for save-dialog defaults.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Png => "png",
            Self::Pdf => "pdf",
        }
    }
}

pub use gmark_export::mermaid;
pub use html::{
    ClipboardFragment, ClipboardSelection, ExportBackend, ExportCancellation,
    ExportCancellationHandle, ExportEngine, ExportLocale, ExportMediaDisplay, ExportMediaMode,
    ExportOptions, ExportRequest, PreparedHtmlResources, RenderedMathSvg, TypstExportBackend,
    TypstPaperSize, contains_tibetan_text, copy_export_asset_cancellable,
    count_local_export_resources, count_local_resource_cards, export_clipboard_fragment,
    export_clipboard_fragment_with_options, prepare_html_resources,
    prepare_html_resources_with_locale, prepare_html_resources_with_options,
    prepare_html_resources_with_progress, render_chromium_pdf_html_request,
    render_chromium_pdf_html_with_base_dir, render_chromium_pdf_html_with_locale,
    render_chromium_pdf_html_with_options, render_clipboard_fragment_with_base_dir,
    render_clipboard_fragment_with_options, render_html, render_html_fragment_request,
    render_html_fragment_with_base_dir, render_html_fragment_with_locale,
    render_html_fragment_with_options, render_html_request, render_html_with_base_dir,
    render_html_with_locale, render_html_with_options, render_latex_svg_hex,
    render_typst_doc_markdown, render_typst_doc_pdf, render_typst_doc_pdf_with_shadows,
    render_typst_doc_png, render_typst_doc_png_with_shadows, render_typst_doc_svg,
    render_typst_doc_svg_with_shadows, render_typst_source, resolve_local_image_path_with_root,
};
pub use image::{
    png_screenshot_params, render_png, render_png_cancellable, render_png_cancellable_with_options,
    render_png_request, render_png_request_with_backend,
};
pub use pdf::{
    chromium_pdf_params, file_url_from_path, render_pdf, render_pdf_cancellable,
    render_pdf_cancellable_with_options, render_pdf_request, render_pdf_request_with_backend,
};
