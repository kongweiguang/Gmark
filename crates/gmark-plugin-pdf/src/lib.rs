// @author kongweiguang

//! Native GPUI PDF reader plugin (`gmark.pdf`) for GMark.
//!
//! Provides a non-blocking PDFium worker engine (`engine`), continuous virtualized
//! page layout (`viewer::layout`), bounded VRAM-safe tile/text caching (`viewer::cache`),
//! physical-pixel-aligned canvas rendering (`viewer::canvas`), floating glass toolbar and
//! search bar (`viewer::toolbar`, `viewer::find_bar`), session state persistence
//! (`viewer::state_codec`), and `gmark-plugin-sdk` host integration (`handle`, `factory`).

#![forbid(unsafe_code)]

pub mod actions;
pub mod engine;
pub mod factory;
pub mod handle;
mod handle_commands;
pub mod i18n;
pub mod viewer;

pub use actions::{
    PdfHostHooks, PdfRetryCallback, PdfSystemActionPort, StdPdfSystemActionPort,
    format_windows_explorer_select_arg, normalize_windows_shell_path,
};
pub use engine::text::{
    PageRect, PageText, PdfGlyph, PdfLink, PdfLinkTarget, PdfTextLine, SearchMatch,
    SelectionGranularity, TextAnchor,
};
pub use engine::{
    MATCH_LIMIT, PageSize, PdfBitmap, PdfDocInfo, PdfEngine, PdfEvent, PdfLoadError,
    PdfOutlineItem, PdfWanted, THUMBNAIL_WIDTH, TILE_EDGE, TileKey, WHOLE_PAGE_RENDER_MAX_PIXELS,
    page_pixels,
};
pub use factory::{PDF_FORMAT_IDS, PDF_PLUGIN_ID, PdfPluginFactory, pdf_plugin_descriptor};
pub use handle::PdfPaneItemHandle;
pub use i18n::{PdfLocale, PdfStrings, current_locale, current_strings, format_file_size};
pub use viewer::PdfViewerView;
pub use viewer::cache::{CachedTile, PdfTileCache};
pub use viewer::layout::{
    FitMode, LayoutRect, MAX_ZOOM, MIN_ZOOM, PAGE_GAP, PAGE_MARGIN, PT_TO_LPX, PdfLayout,
    ZOOM_STEPS,
};
pub use viewer::state_codec::{
    PDF_STATE_PLUGIN_ID, PDF_STATE_VERSION, PdfViewState, decode_view_state, encode_view_state,
    sanitize_zoom,
};
