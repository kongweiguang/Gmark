// @author kongweiguang

//! Native `.typ` document plugin (`gmark.typst`, Layer 4).
//!
//! Provides:
//! - [`TypstDocumentView`]: single-lease three-mode composite view (`Source` / `Split` / `Preview`)
//!   pairing `gmark_plugin_source::SourceSurfaceView` with a live compiled [`TypstPreviewView`]
//!   inside `gmark_plugin_sdk::SplitViewHost`;
//! - [`TypstPreviewView`]: continuous virtualized paged canvas backed by a dedicated incremental
//!   Typst compilation worker (`TypstWorker`), content-hash VRAM-safe texture cache, click-to-source
//!   reverse sync, floating pill toolbar, and collapsible diagnostic bar;
//! - [`TypstPaneItemHandle`] & [`TypstPluginFactory`]: non-reentrant `PaneItemHandle` and
//!   `DocumentPluginFactory` for `FormatId::TYPST`.

#![forbid(unsafe_code)]

pub mod document;
pub mod factory;
pub mod handle;
mod handle_status;
pub mod hooks;
pub mod i18n;
pub mod menu;
pub mod preview;
pub mod state_codec;

pub use document::{TypstDocumentView, TypstSnippetKind, TypstViewMode};
pub use factory::{TYPST_FORMAT_IDS, TYPST_PLUGIN_ID, TypstPluginFactory, typst_plugin_descriptor};
pub use handle::TypstPaneItemHandle;
pub use hooks::{
    TypstCompileCadence, TypstDefaultFit, TypstEditorSettings, TypstHostHooks,
    TypstLeaseAcquireCallback, TypstPreviewConfig, TypstRuntimePreferences, TypstSandboxPolicy,
    TypstWorkspaceRootProvider,
};
pub use i18n::TypstStrings;
pub use menu::build_typst_menu_contribution;
pub use preview::cache::{CachedPageImage, PageCacheKey, TypstPageCache, bgra_to_render_image};
pub use preview::canvas::TypstCanvasElement;
pub use preview::diagnostics::{DIAGNOSTIC_BAR_HEIGHT, count_diagnostics, render_diagnostic_bar};
pub use preview::layout::{
    MAX_ZOOM, MIN_ZOOM, PAGE_GAP, PAGE_MARGIN, PT_TO_LPX, PageLayoutRect, ScrollbarGeometry,
    TypstFitMode, TypstPreviewLayout, ZOOM_STEPS,
};
pub use preview::toolbar::{
    TypstToolbarAction, TypstToolbarTier, render_typst_toolbar, toolbar_tier_for_width,
};
pub use preview::worker::{
    PageRenderRequest, TYPST_COMPILE_DEBOUNCE_MS, TypstWorker, TypstWorkerEvent,
};
pub use preview::{
    CanvasSyncOutcome, RecompileCallback, SourceJumpCallback, TypstPreviewView, current_theme,
};
pub use state_codec::{
    TYPST_STATE_PLUGIN_ID, TYPST_STATE_VERSION, TypstViewState, decode_view_state,
    encode_view_state, sanitize_zoom,
};
