// @author kongweiguang

//! GPUI-independent HTML, PDF, and PNG document export.
//!
//! The crate deliberately accepts serializable-looking theme values and a tiny
//! cancellation trait. Application shells own UI, theme conversion, dialogs,
//! and atomic destination writes; this crate owns only rendering and temporary
//! export resources.

#![forbid(unsafe_code)]

mod chromium;
mod clipboard;
mod html;
mod images;
mod inline_events;
mod markup;
mod math;
mod mermaid_theme;
mod options;
mod resources;
mod templates;
mod theme;
mod toc;
mod typst_backend;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub use chromium::{
    chromium_pdf_params, chromium_pdf_params_for_paper, file_url_from_path,
    normalize_export_base_dir, png_screenshot_params, render_pdf, render_pdf_cancellable,
    render_pdf_cancellable_with_options, render_pdf_request, render_pdf_request_with_backend,
    render_png, render_png_cancellable, render_png_cancellable_with_options, render_png_request,
    render_png_request_with_backend,
};
pub use clipboard::{
    ClipboardFragment, ClipboardSelection, export_clipboard_fragment,
    export_clipboard_fragment_with_options,
};
pub use gmark_typst::TypstPaperSize;
pub use html::{
    contains_tibetan_text, render_chromium_pdf_html_request,
    render_chromium_pdf_html_with_base_dir, render_chromium_pdf_html_with_locale,
    render_chromium_pdf_html_with_options, render_html, render_html_fragment_request,
    render_html_fragment_with_base_dir, render_html_fragment_with_locale,
    render_html_fragment_with_options, render_html_request, render_html_with_base_dir,
    render_html_with_locale, render_html_with_options,
};
pub use images::resolve_local_image_path_with_root;
pub use math::{RenderedMathSvg, render_latex_svg_hex};
pub use gmark_markdown::mermaid;
pub use mermaid::{
    MERMAID_BASE_FONT_SIZE, MERMAID_FONT_FAMILY, MermaidPalette, blend_rgb,
    build_mermaid_render_options, contrast_text_rgb, detect_mermaid_diagram_label,
    looks_like_supported_mermaid, relative_luminance, render_mermaid_svg, rgb_to_hex,
};
pub use mermaid_theme::mermaid_palette_from_export_theme;
pub use options::{
    ExportBackend, ExportEngine, ExportLocale, ExportMediaDisplay, ExportMediaMode, ExportOptions,
    ExportRequest,
};
pub use resources::{
    PreparedHtmlResources, copy_export_asset_cancellable, count_local_export_resources,
    count_local_resource_cards, prepare_html_resources, prepare_html_resources_with_locale,
    prepare_html_resources_with_options, prepare_html_resources_with_progress,
};
pub use templates::{
    EXPORT_TEMPLATE_SCHEMA_VERSION, ExportTemplateDiagnostic, ExportTemplateDiagnosticSeverity,
    ExportTemplatePack, ExportTemplatePaperSize, ExportTemplateRegistry, ExportTemplateSummary,
    ExportTemplateTarget, HtmlTemplateConfig, MAX_TEMPLATE_CUSTOM_CSS_BYTES,
    MAX_TEMPLATE_HEADING_NUMBERING_CHARS, MAX_TEMPLATE_ID_BYTES, MAX_TEMPLATE_TEXT_CHARS,
    ResolvedExportTemplate, TypstTemplateConfig, export_paper_size_from_typst,
    export_paper_size_to_typst, parse_hex_color, validate_custom_css, validate_export_template,
    validate_heading_numbering, validate_hex_color, validate_template_id,
};
pub use theme::{
    ExportColor, ExportColorScheme, ExportFontWeight, ExportTheme, ExportThemeColors,
    ExportThemeDimensions, ExportThemeTypography,
};
pub use typst_backend::{
    TypstExportBackend, render_typst_doc_markdown, render_typst_doc_pdf,
    render_typst_doc_pdf_with_package_policy, render_typst_doc_pdf_with_shadows,
    render_typst_doc_png, render_typst_doc_png_with_package_policy,
    render_typst_doc_png_with_shadows, render_typst_doc_svg,
    render_typst_doc_svg_with_package_policy, render_typst_doc_svg_with_shadows,
    render_typst_source,
};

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

/// Small cancellation boundary shared by synchronous resource work and
/// Chromium-backed rendering. Integrators may use [`AtomicBool`] directly.
pub trait ExportCancellation {
    /// Returns whether the caller requested that export stop as soon as safely possible.
    fn is_cancelled(&self) -> bool;
}

impl ExportCancellation for AtomicBool {
    fn is_cancelled(&self) -> bool {
        self.load(Ordering::Acquire)
    }
}

impl<T: ExportCancellation + ?Sized> ExportCancellation for &T {
    fn is_cancelled(&self) -> bool {
        (**self).is_cancelled()
    }
}

/// Cloneable cancellation handle for integrations that do not already keep an
/// [`AtomicBool`].
#[derive(Clone, Default)]
pub struct ExportCancellationHandle {
    cancelled: Arc<AtomicBool>,
}

impl ExportCancellationHandle {
    /// Requests cancellation of associated export work.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Clears a previous cancellation request so the handle can be reused.
    pub fn reset(&self) {
        self.cancelled.store(false, Ordering::Release);
    }
}

impl ExportCancellation for ExportCancellationHandle {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}
