// @author kongweiguang

//! GMark Source & Paged large-file document plugin (`Layer 4`).
//!
//! Provides:
//! - [`SourceSurfaceView`]: Reusable plain-text and >16 MiB Paged source editor built on
//!   `gmark_ui::text::{SourceLine, TextInput}` (zero Markdown `Block` or root `gmark` dependency),
//!   also embedded by downstream `gmark-plugin-structured` Split views;
//! - [`SourcePluginFactory`] & [`SourcePaneItemHandle`]: Non-reentrant `Workbench` plugin
//!   implementing `FormatId::PLAIN_TEXT` and `DocumentBackendKind::Paged` fallback opening;
//! - [`SharedSourceDocument`], [`FoldProjectionIndex`], and [`SharedRecoveryState`].

#![forbid(unsafe_code)]

pub mod folding;
pub mod highlight;
pub mod i18n;
mod info;
mod menu;
pub mod plugin;
pub mod recovery;
pub mod shared_doc;
pub mod surface;
pub mod window;

pub use folding::{FoldProjectionIndex, FoldRegion, discover_fold_regions};
pub use highlight::{
    HighlightBatchOutput, SourceHighlightState, resolve_source_language,
    resolve_source_language_with_content,
};
pub use plugin::{
    SourceOpenOptions, SourcePaneItemHandle, SourcePluginFactory, builtin_source_descriptor,
};
pub use recovery::{
    RecoveryJob, RetiredRecoveryJournal, SharedRecoveryState, SourceRecoveryJournal,
    flush_recovery_workers, retired_recovery_journal_path, retry_retired_recovery_artifacts,
    shutdown_recovery_workers, suppression_marker_path,
};
pub use shared_doc::{SharedSourceDocument, build_session_for_path};
pub use surface::{
    PointerDragSession, SOURCE_COPY_COMMAND, SOURCE_CUT_COMMAND, SOURCE_PASTE_COMMAND,
    SOURCE_SELECT_ALL_COMMAND, SourceEditorSettings, SourceSurfaceConfig, SourceSurfaceEvent,
    SourceSurfaceView, SourceTextPoint, SourceTextRange, StickyScope, VisualRange, VisualRow,
    VisualRowProjection, compute_sticky_scopes, project_reading_ranges, source_gutter_extra_gap,
    visual_columns_for_width, wrap_logical_line,
};
pub use window::{
    BoundedLineWindow, BoundedSourceReader, MAX_RENDERED_LINE_BYTES, SOURCE_LIST_WINDOW_ROWS,
    read_bounded_line_window, source_row_height_px, text_encoding_label,
};
