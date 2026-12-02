// @author kongweiguang

//! Per-view presentation mode (`Live` / `Source` / `Split` / `Preview`) for structured documents.

use gmark_document_core::{DocumentMode, DocumentViewId};

/// Active presentation mode inside one structured tab (strictly per-view-instance).
///
/// - `Live`: interactive editable JSON Graph / CSV·TSV Table / JSONL view;
/// - `Source`: shared `SourceSurfaceView`;
/// - `Split`: draggable `SplitViewHost` (left `Source` + right live structured view);
/// - `Preview`: independent read-only projection allowing search, zoom, pan, sort, filter, and copy
///   while blocking all mutations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StructuredViewMode {
    #[default]
    Live,
    Source,
    Split,
    Preview,
}

impl StructuredViewMode {
    /// Returns the canonical `DocumentMode` representation.
    #[must_use]
    pub const fn to_document_mode(self) -> DocumentMode {
        match self {
            Self::Live => DocumentMode::Live,
            Self::Source => DocumentMode::Source,
            Self::Split => DocumentMode::Split,
            Self::Preview => DocumentMode::Preview,
        }
    }

    /// Converts from the unified `DocumentMode` enum.
    #[must_use]
    pub const fn from_document_mode(mode: DocumentMode) -> Self {
        match mode {
            DocumentMode::Live => Self::Live,
            DocumentMode::Source => Self::Source,
            DocumentMode::Split => Self::Split,
            DocumentMode::Preview => Self::Preview,
        }
    }

    /// Returns the `WorkspaceSession` v10 canonical serialized mode string
    /// (`"live"`, `"source"`, `"split"`, or `"preview"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.to_document_mode().as_str()
    }

    /// Returns `true` when this mode is the read-only projection (`Preview`).
    #[must_use]
    pub const fn is_read_only_projection(self) -> bool {
        matches!(self, Self::Preview)
    }

    /// Returns `true` when the full-pane structured projection (`Live` or `Preview`) is active.
    #[must_use]
    pub const fn is_full_structured(self) -> bool {
        matches!(self, Self::Live | Self::Preview)
    }

    /// Parses canonical and legacy `DocumentViewId` mode strings into a [`StructuredViewMode`].
    #[must_use]
    pub fn from_mode_str(raw: &str) -> Option<Self> {
        DocumentMode::from_str_compat(raw).map(Self::from_document_mode)
    }

    /// Maps an initial `DocumentViewId` from `DocumentOpenRequest` to a [`StructuredViewMode`].
    #[must_use]
    pub fn from_document_view_id(view_id: &DocumentViewId) -> Self {
        if view_id == &DocumentViewId::source() {
            Self::Source
        } else {
            Self::from_mode_str(view_id.as_str()).unwrap_or(Self::Live)
        }
    }

    /// Cycles `Live -> Split -> Source -> Preview -> Live` for `ToggleViewMode`.
    #[must_use]
    pub const fn next_cycle(self) -> Self {
        match self {
            Self::Live => Self::Split,
            Self::Split => Self::Source,
            Self::Source => Self::Preview,
            Self::Preview => Self::Live,
        }
    }
}
