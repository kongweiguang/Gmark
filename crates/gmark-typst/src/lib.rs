// @author kongweiguang

#![forbid(unsafe_code)]

//! Pure-Rust Typst 0.15.1 compilation, rendering, export, syntax highlighting,
//! and Markdown-to-Typst engine.
//!
//! All internal `typst::*` types are strictly encapsulated inside this crate so
//! downstream GMark crates stay decoupled from upstream Typst API churn.

pub mod compiler;
pub mod export;
pub mod fonts;
pub mod highlight;
pub mod markdown;
pub mod pixel;
pub mod sync;
pub mod to_markdown;
pub mod world;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use thiserror::Error;

pub use compiler::{
    CompiledTypstDoc, MAX_PREVIEW_RENDER_EDGE, MAX_PREVIEW_RENDER_PIXELS, RenderedPageBgra,
    RenderedPageRgba, TypstCompileResult, TypstCompilerSession, TypstDiagnostic,
    TypstDiagnosticSeverity, TypstOutlineItem, TypstPageMeta, TypstPreviewLocation,
    TypstPreviewTone, TypstSourceLocation, clamp_preview_render_scale, compile_document,
    jump_from_click, jump_from_cursor, premultiplied_rgba_to_straight_bgra,
    premultiplied_rgba_to_straight_bgra_with_tone, premultiplied_rgba_to_straight_rgba,
    render_page_rgba, render_page_straight_bgra, render_page_straight_bgra_with_tone,
};
pub use export::{
    DEFAULT_PNG_PPI, LONG_IMAGE_DEFAULT_WIDTH_PT, MAX_PNG_EDGE, MAX_PNG_PIXELS, PngExportOptions,
    PngExportResult, export_long_png, export_pdf, export_pdf_cancellable, export_png_pages,
    export_svg_pages, export_svg_pages_cancellable,
};
pub use fonts::{
    SharedFonts, default_body_font_families, default_mono_font_families, escape_typst_string,
    format_typst_font_list, shared_fonts,
};
pub use highlight::{TypstHighlightSpan, TypstTokenKind, highlight_typst};
pub use markdown::{
    NoopAssetProvider, PreRenderedAssetProvider, PreRenderedImage, PreRenderedMathSvg,
    ResourceCardInfo, TypstColor, TypstMarkdownColors, TypstMarkdownOutput, TypstMarkdownTheme,
    TypstPageMode, TypstPaperSize, markdown_to_typst, markdown_to_typst_cancellable,
};
pub use to_markdown::typst_to_markdown;
pub use world::TypstWorldMode;

/// Cooperative cancellation signal polled throughout Typst conversion and export operations.
pub trait TypstCancellation {
    /// Returns `true` once the caller has requested cancellation.
    fn is_cancelled(&self) -> bool;
}

/// Default non-cancelling implementation of [`TypstCancellation`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopCancellation;

impl TypstCancellation for NoopCancellation {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl TypstCancellation for AtomicBool {
    fn is_cancelled(&self) -> bool {
        self.load(Ordering::Acquire)
    }
}

impl TypstCancellation for AtomicUsize {
    fn is_cancelled(&self) -> bool {
        self.load(Ordering::Acquire) != 0
    }
}

impl<F> TypstCancellation for F
where
    F: Fn() -> bool,
{
    fn is_cancelled(&self) -> bool {
        self()
    }
}

/// Errors produced by `gmark-typst` compilation, rendering, and export operations.
#[derive(Debug, Error)]
pub enum TypstError {
    #[error("operation cancelled")]
    Cancelled,
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
    #[error("page index {index} out of bounds (document has {page_count} pages)")]
    PageOutOfBounds { index: usize, page_count: usize },
    #[error(
        "rendered image dimensions {width}x{height} exceed safety limits (max edge {max_edge}px, max pixels {max_pixels}); reduce document height or export as paged PDF"
    )]
    RenderTooLarge {
        width: u32,
        height: u32,
        max_edge: u32,
        max_pixels: u64,
    },
    #[error("{0}")]
    ExportFailed(String),
}

/// Result alias for `gmark-typst` operations.
pub type TypstResult<T> = Result<T, TypstError>;
