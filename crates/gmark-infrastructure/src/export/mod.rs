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
    ExportMediaDisplay, ExportMediaMode, ExportOptions, PreparedHtmlResources,
    contains_tibetan_text, copy_export_asset_cancellable, count_local_resource_cards,
    prepare_html_resources, prepare_html_resources_with_progress,
    render_chromium_pdf_html_with_base_dir, render_clipboard_fragment_with_base_dir, render_html,
    render_html_with_base_dir, render_html_with_options,
};
pub use image::{png_screenshot_params, render_png, render_png_cancellable};
pub use pdf::{chromium_pdf_params, file_url_from_path, render_pdf, render_pdf_cancellable};
