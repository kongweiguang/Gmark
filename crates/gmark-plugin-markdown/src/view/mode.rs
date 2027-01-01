// @author kongweiguang

//! `MarkdownView` view modes, configuration, navigation history, and event DTOs.
//!
//! Each `MarkdownView` instance independently holds its own [`MarkdownViewMode`] and `split_ratio`,
//! and never broadcasts overrides to sibling panes during rendering or focus switches (root fix for BUG-07).

use std::path::PathBuf;

use gmark_document_core::{DocumentMode, DocumentViewId, TextEncoding};
use gmark_plugin_sdk::{
    PaneItemEventSink, PaneItemId, SPLIT_VIEW_DEFAULT_RATIO, SPLIT_VIEW_MAX_RATIO,
    SPLIT_VIEW_MIN_RATIO,
};
use gmark_ui::accessibility::AccessibilityMode;
use serde::{Deserialize, Serialize};

use crate::link_completion::WorkspaceMarkdownProvider;

/// Default source/preview column ratio in Split mode (consistent with `SplitViewHost`).
pub const DEFAULT_SPLIT_RATIO: f32 = SPLIT_VIEW_DEFAULT_RATIO;
/// Minimum allowed lower bound of the Split ratio (consistent with `SplitViewHost`, preventing narrow-column collapse).
pub const MIN_SPLIT_RATIO: f32 = SPLIT_VIEW_MIN_RATIO;
/// Maximum allowed upper bound of the Split ratio (consistent with `SplitViewHost`).
pub const MAX_SPLIT_RATIO: f32 = SPLIT_VIEW_MAX_RATIO;

/// Modal category constants submitted to the `Workbench` `OverlayStack` via `OverlayRequest::OpenCustomModal`.
pub mod overlay_kind {
    pub const TABLE_INSERT: &str = "table_insert";
    pub const TABLE_FRAGMENT_MERGE: &str = "table_fragment_merge";
    pub const DIAGRAM_OVERLAY: &str = "diagram_overlay";
    pub const MERMAID_SVG: &str = "mermaid_svg";
    pub const RESOURCE_TITLE: &str = "resource_title";
    pub const EXTERNAL_CONFLICT: &str = "external_conflict";
    pub const ENCODING_CONVERSION: &str = "encoding_conversion";
}

/// Independent view mode of a single Markdown pane instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MarkdownViewMode {
    /// Directly editable rich-text live rendering state.
    #[default]
    Live,
    /// Plain Markdown source editing state (with line numbers and syntax highlighting).
    Source,
    /// Read-only rich-text preview state.
    Preview,
    /// Linked split editing state with source on the left and rendering on the right.
    Split,
}

impl MarkdownViewMode {
    /// Parse the view mode from `WorkspaceSession` v1-v10 or `DocumentCommand::SetViewMode` text.
    #[must_use]
    pub fn from_mode_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "live" | "rendered" | "markdown-live" => Some(Self::Live),
            "source" | "markdown-source" => Some(Self::Source),
            "preview" | "markdown-preview" => Some(Self::Preview),
            "split" | "markdown-split" => Some(Self::Split),
            _ => None,
        }
    }

    /// Derive the initial Markdown view mode from the core `DocumentViewId` (compatible with canonical IDs such as `markdown-split` / `markdown-preview`).
    #[must_use]
    pub fn from_document_view_id(view_id: &DocumentViewId) -> Self {
        Self::from_mode_str(view_id.as_str()).unwrap_or(Self::Live)
    }

    /// Serialize to the canonical string accepted by `WorkspaceSession` v10 `normalize_view_state`.
    #[must_use]
    pub const fn as_session_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Source => "source",
            Self::Preview => "preview",
            Self::Split => "split",
        }
    }

    /// Convert to the unified cross-plugin `DocumentMode`.
    #[must_use]
    pub const fn to_document_mode(self) -> DocumentMode {
        match self {
            Self::Live => DocumentMode::Live,
            Self::Source => DocumentMode::Source,
            Self::Preview => DocumentMode::Preview,
            Self::Split => DocumentMode::Split,
        }
    }

    /// Return the short canonical English mode label used for status bar and toolbar display.
    #[must_use]
    pub const fn status_label(self) -> &'static str {
        match self {
            Self::Live => "Live",
            Self::Source => "Source",
            Self::Preview => "Preview",
            Self::Split => "Split",
        }
    }

    /// Return the canonical four-mode names localized for the current UI language (Chinese: Live/Source/Split/Preview equivalents; English: `Live`/`Source`/`Split`/`Preview`).
    #[must_use]
    pub fn localized_label(self, cx: &gpui::App) -> String {
        let ui = crate::i18n::markdown_strings(cx);
        match self {
            Self::Live => ui.mode_live,
            Self::Source => ui.mode_source,
            Self::Split => ui.mode_split,
            Self::Preview => ui.mode_preview,
        }
    }

    /// Return the next cycling mode for `ToggleViewMode`.
    #[must_use]
    pub const fn next_toggle(self) -> Self {
        match self {
            Self::Live => Self::Source,
            Self::Source => Self::Split,
            Self::Split => Self::Preview,
            Self::Preview => Self::Live,
        }
    }

    /// Return whether this mode is a read-only preview projection.
    #[must_use]
    pub const fn is_read_only_projection(self) -> bool {
        matches!(self, Self::Preview)
    }

    /// Return whether this mode includes a source editing column.
    #[must_use]
    pub const fn shows_source(self) -> bool {
        matches!(self, Self::Source | Self::Split)
    }

    /// Return whether this mode includes a rich-text block tree column.
    #[must_use]
    pub const fn shows_rendered(self) -> bool {
        matches!(self, Self::Live | Self::Preview | Self::Split)
    }
}

impl From<MarkdownViewMode> for AccessibilityMode {
    fn from(mode: MarkdownViewMode) -> Self {
        match mode {
            MarkdownViewMode::Live => Self::Live,
            MarkdownViewMode::Source => Self::Source,
            MarkdownViewMode::Preview => Self::Preview,
            MarkdownViewMode::Split => Self::Split,
        }
    }
}

/// A single navigation history record within a pane (outline jumps, footnote jumps, Go-To-Line), supporting v10 session persistence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownNavigationEntry {
    pub line: usize,
    pub column: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_id: Option<String>,
}

/// Configuration payload for constructing a `MarkdownView`; strictly forbidden from carrying any window shell fields.
#[derive(Clone)]
pub struct MarkdownViewConfig {
    pub item_id: PaneItemId,
    pub initial_mode: MarkdownViewMode,
    pub split_ratio: f32,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
    /// Workspace file snapshot; Wiki filters Markdown, standard links cover file/image and heading targets.
    pub workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
}

impl Default for MarkdownViewConfig {
    fn default() -> Self {
        Self {
            item_id: PaneItemId::new(),
            initial_mode: MarkdownViewMode::Live,
            split_ratio: DEFAULT_SPLIT_RATIO,
            recovery_dir: None,
            event_sink: None,
            workspace_markdown_provider: None,
        }
    }
}

/// Fine-grained internal events emitted by `MarkdownView` to upper-layer observers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownViewEvent {
    ContentChanged { revision: u64, dirty: bool },
    ViewModeChanged(MarkdownViewMode),
    Saved(PathBuf),
    EncodingChanged(TextEncoding),
}

/// Normalize an externally provided split ratio into the legal display range.
#[must_use]
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
    } else {
        DEFAULT_SPLIT_RATIO
    }
}
