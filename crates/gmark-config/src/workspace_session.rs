// @author kongweiguang

//! Domain types and file store for versioned, multi-window workspace sessions.

use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

use anyhow::{Context as _, Result, bail};
use gmark_document_core::{SourceAffinity, SourceAnchor, SourceSelection};
use serde::{Deserialize, Serialize};

use crate::{AppDirs, persistence::atomic_write_private, workspace_codec};

/// Workspace registry version written currently.
pub const WORKSPACE_SESSION_VERSION: u32 = workspace_codec::CURRENT_REGISTRY_VERSION;

/// Whether a selection anchor sits before or after a character boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSessionAffinity {
    /// The anchor sits before the boundary.
    #[default]
    Before,
    /// The anchor sits after the boundary.
    After,
}

/// Text anchor independent of any document implementation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionAnchor {
    /// Byte offset.
    pub byte_offset: u64,
    /// Affinity relative to that offset.
    pub affinity: WorkspaceSessionAffinity,
}

impl SessionAnchor {
    /// Constructs a text anchor.
    #[must_use]
    pub const fn new(byte_offset: u64, affinity: WorkspaceSessionAffinity) -> Self {
        Self {
            byte_offset,
            affinity,
        }
    }
}

/// Text selection independent of any document implementation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionSelection {
    /// Fixed-end anchor.
    pub anchor: SessionAnchor,
    /// Active-end anchor.
    pub head: SessionAnchor,
}

impl SessionSelection {
    /// Constructs a collapsed selection.
    #[must_use]
    pub const fn collapsed(byte_offset: u64, affinity: WorkspaceSessionAffinity) -> Self {
        let anchor = SessionAnchor::new(byte_offset, affinity);
        Self {
            anchor,
            head: anchor,
        }
    }

    /// Constructs a selection from a range and direction, using the existing directional affinity defaults.
    #[must_use]
    pub fn from_range(range: std::ops::Range<u64>, reversed: bool) -> Self {
        if range.is_empty() {
            return Self::collapsed(range.start, WorkspaceSessionAffinity::Before);
        }
        let start = SessionAnchor::new(range.start, WorkspaceSessionAffinity::Before);
        let end = SessionAnchor::new(range.end, WorkspaceSessionAffinity::After);
        if reversed {
            Self {
                anchor: end,
                head: start,
            }
        } else {
            Self {
                anchor: start,
                head: end,
            }
        }
    }

    /// Returns the covered directionless range.
    #[must_use]
    pub fn range(self) -> std::ops::Range<u64> {
        self.anchor.byte_offset.min(self.head.byte_offset)
            ..self.anchor.byte_offset.max(self.head.byte_offset)
    }

    /// Returns whether the active end is before the fixed end.
    #[must_use]
    pub fn reversed(self) -> bool {
        self.head.byte_offset < self.anchor.byte_offset
    }
}

/// Persisted selection compatible with `workspace-session.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSessionSelection {
    /// Start of the selected range.
    pub start: usize,
    /// End of the selected range.
    pub end: usize,
    /// Whether this is a backward selection.
    pub reversed: bool,
    /// Anchor affinity; missing fields from v1-v7 are preserved as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_affinity: Option<WorkspaceSessionAffinity>,
    /// Active-end affinity; missing fields from v1-v7 are preserved as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_affinity: Option<WorkspaceSessionAffinity>,
}

impl WorkspaceSessionSelection {
    /// Converts the document-core selection used by the existing UI adapter
    /// into the versioned persistence representation.
    #[must_use]
    pub fn from_source_selection(selection: SourceSelection) -> Self {
        let range = selection.range();
        Self {
            start: range.start.min(usize::MAX as u64) as usize,
            end: range.end.min(usize::MAX as u64) as usize,
            reversed: selection.reversed(),
            anchor_affinity: Some(selection.anchor.affinity.into()),
            head_affinity: Some(selection.head.affinity.into()),
        }
    }

    /// Converts a neutral selection into a persisted value.
    #[must_use]
    pub fn from_selection(selection: SessionSelection) -> Self {
        let range = selection.range();
        Self {
            start: range.start.min(usize::MAX as u64) as usize,
            end: range.end.min(usize::MAX as u64) as usize,
            reversed: selection.reversed(),
            anchor_affinity: Some(selection.anchor.affinity),
            head_affinity: Some(selection.head.affinity),
        }
    }

    /// Builds a neutral selection from a restored range.
    #[must_use]
    pub fn selection_for_range(&self, range: std::ops::Range<usize>) -> SessionSelection {
        let fallback = SessionSelection::from_range(
            range.start as u64..range.end.max(range.start) as u64,
            self.reversed,
        );
        SessionSelection {
            anchor: SessionAnchor::new(
                fallback.anchor.byte_offset,
                self.anchor_affinity.unwrap_or(fallback.anchor.affinity),
            ),
            head: SessionAnchor::new(
                fallback.head.byte_offset,
                self.head_affinity.unwrap_or(fallback.head.affinity),
            ),
        }
    }

    /// Restores the document-core selection expected by the UI adapter.
    #[must_use]
    pub fn source_selection_for_range(&self, range: std::ops::Range<usize>) -> SourceSelection {
        let fallback = SourceSelection::from_range(
            range.start as u64..range.end.max(range.start) as u64,
            self.reversed,
        );
        SourceSelection {
            anchor: SourceAnchor::new(
                fallback.anchor.byte_offset,
                self.anchor_affinity
                    .map(Into::into)
                    .unwrap_or(fallback.anchor.affinity),
            ),
            head: SourceAnchor::new(
                fallback.head.byte_offset,
                self.head_affinity
                    .map(Into::into)
                    .unwrap_or(fallback.head.affinity),
            ),
        }
    }
}

impl From<SourceAffinity> for WorkspaceSessionAffinity {
    fn from(value: SourceAffinity) -> Self {
        match value {
            SourceAffinity::Before => Self::Before,
            SourceAffinity::After => Self::After,
        }
    }
}

impl From<WorkspaceSessionAffinity> for SourceAffinity {
    fn from(value: WorkspaceSessionAffinity) -> Self {
        match value {
            WorkspaceSessionAffinity::Before => Self::Before,
            WorkspaceSessionAffinity::After => Self::After,
        }
    }
}

/// Window display state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSessionWindowState {
    /// Normal window.
    #[default]
    Windowed,
    /// Maximized window.
    Maximized,
    /// Fullscreen window.
    Fullscreen,
}

/// Window geometry saved in the session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSessionWindow {
    /// Screen coordinate x.
    pub x: f32,
    /// Screen coordinate y.
    pub y: f32,
    /// Window width.
    pub width: f32,
    /// Window height.
    pub height: f32,
    /// Window state.
    #[serde(default)]
    pub state: WorkspaceSessionWindowState,
    /// Associated monitor UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_uuid: Option<uuid::Uuid>,
}

/// Stable workspace pane identifier.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct WorkspaceSessionPaneId(pub uuid::Uuid);

impl WorkspaceSessionPaneId {
    /// Generates a new pane identifier.
    #[must_use]
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }

    /// Returns the underlying UUID.
    #[must_use]
    pub const fn as_uuid(self) -> uuid::Uuid {
        self.0
    }
}

impl From<uuid::Uuid> for WorkspaceSessionPaneId {
    fn from(value: uuid::Uuid) -> Self {
        Self(value)
    }
}

impl From<WorkspaceSessionPaneId> for uuid::Uuid {
    fn from(value: WorkspaceSessionPaneId) -> Self {
        value.0
    }
}

/// Pane tree split direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSessionSplitAxis {
    /// Left-right split.
    #[default]
    Horizontal,
    /// Top-bottom split.
    Vertical,
}

/// Workspace document reference; recovered documents have no file path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSessionDocumentRef {
    /// File document.
    File(PathBuf),
    /// Recovery-area document.
    Recovery(uuid::Uuid),
}

impl WorkspaceSessionDocumentRef {
    /// Returns the path of a file reference.
    #[must_use]
    pub fn file_path(&self) -> Option<&std::path::Path> {
        match self {
            Self::File(path) => Some(path),
            Self::Recovery(_) => None,
        }
    }
}

/// Stable, host-independent JSON value of Markdown folding state.
pub type WorkspaceSessionMarkdownFold = serde_json::Value;

/// Reading anchor of a single view surface: source coordinates, intra-block relative position and viewport displacement.
///
/// Optionally stores a context fragment for bounded relocation after external modification; all numbers are validated during normalization,
/// and legacy sessions without this structure fall back to the `scroll_x`/`scroll_y` pixel positions at the host.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSessionReadingPosition {
    /// UTF-8 byte offset in the current revision's normalized LF source.
    #[serde(default)]
    pub source_offset: u64,
    /// Stable block identity (`BlockRecord.id`); when a fresh parse cannot match it, only source and context are relied on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<uuid::Uuid>,
    /// Intra-block relative source byte offset.
    #[serde(default)]
    pub block_offset: u64,
    /// Intra-block vertical relative position (0..=1), keeping in-block content after image/formula/table height or width reflow.
    #[serde(default)]
    pub block_progress: f32,
    /// Pixel displacement of the reading point relative to the viewport top.
    #[serde(default)]
    pub viewport_offset: f32,
    /// Bounded context fragment for relocation across external modification/reopen without a change chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Byte offset of the anchor inside the context fragment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_anchor_offset: Option<u32>,
    /// Horizontal scroll offset (source surfaces reuse the existing pixel/paged byte-window semantics).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizontal_offset: Option<f32>,
    /// Giant code slice: 0-based code content hard line; legacy sessions lacking it fall back to source offset/first-segment compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_line: Option<u32>,
    /// Giant table slice: 0-based visual row (0 header, 1+ body); legacy sessions lacking it fall back to the first segment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_row: Option<u32>,
}

/// Reading anchor snapshot of one pane; records both the rendered column and the source column, covering both sides of Split.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSessionReadingAnchor {
    /// View mode when the anchor was captured (live/source/preview/split).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_mode: Option<String>,
    /// Document revision number when the anchor was captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// Reading position of the rendered column (Live / Preview / Split right side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered: Option<WorkspaceSessionReadingPosition>,
    /// Reading position of the source column (Source / Split left side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<WorkspaceSessionReadingPosition>,
}

/// Stable, host-independent JSON value of table layout state.
pub type WorkspaceSessionTableLayout = serde_json::Value;

/// Stable, host-independent JSON value of a history stack entry.
pub type WorkspaceSessionHistoryEntry = serde_json::Value;

/// View state within one pane; independent of GPUI or any concrete document implementation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSessionPaneViewState {
    /// Text selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<WorkspaceSessionSelection>,
    /// Horizontal scroll offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_x: Option<f32>,
    /// Vertical scroll offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_y: Option<f32>,
    /// Host-interpreted view mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_mode: Option<String>,
    /// Ratio of the Split view between source/preview columns (distinct from the pane tree ratio).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_ratio: Option<f32>,
    /// Markdown folding snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_fold: Option<WorkspaceSessionMarkdownFold>,
    /// Multi-region Markdown folding snapshot; compatible with different hosts alongside the single-value field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markdown_folds: Vec<WorkspaceSessionMarkdownFold>,
    /// Table column layout snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_layout: Option<WorkspaceSessionTableLayout>,
    /// Forward history stack, capped at 32 entries when written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forward: Vec<WorkspaceSessionHistoryEntry>,
    /// Backward history stack, capped at 32 entries when written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub back: Vec<WorkspaceSessionHistoryEntry>,
    /// Optional reading anchor; legacy sessions without this field are restored by pixel scroll position at the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading_anchor: Option<WorkspaceSessionReadingAnchor>,
}

impl WorkspaceSessionPaneViewState {}

/// One document tab saved in the session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSessionTab {
    /// Stable identifier of the view instance.
    #[serde(default = "uuid::Uuid::new_v4")]
    pub id: uuid::Uuid,
    /// Document reference.
    #[serde(default = "default_document_ref")]
    pub document: WorkspaceSessionDocumentRef,
    /// Whether the tab is pinned.
    #[serde(default)]
    pub pinned: bool,
    /// Neutral view state.
    #[serde(default)]
    pub state: WorkspaceSessionPaneViewState,
}

fn default_document_ref() -> WorkspaceSessionDocumentRef {
    WorkspaceSessionDocumentRef::File(PathBuf::new())
}

impl Default for WorkspaceSessionTab {
    fn default() -> Self {
        Self::new(PathBuf::new(), false)
    }
}

impl WorkspaceSessionTab {
    /// Constructs a file tab with the default view state.
    #[must_use]
    pub fn new(path: PathBuf, pinned: bool) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            document: WorkspaceSessionDocumentRef::File(path.clone()),
            pinned,
            state: WorkspaceSessionPaneViewState::default(),
        }
    }

    /// Constructs a tab from a recovery document reference.
    #[must_use]
    pub fn recovery(document_id: uuid::Uuid, pinned: bool) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            document: WorkspaceSessionDocumentRef::Recovery(document_id),
            pinned,
            state: WorkspaceSessionPaneViewState::default(),
        }
    }

    /// Returns the document path (`None` for recovery documents).
    #[must_use]
    pub fn document_path(&self) -> Option<&std::path::Path> {
        self.document.file_path()
    }
}

/// Tab collection and active view instance of one pane.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSessionPane {
    /// Tabs in the pane.
    #[serde(default)]
    pub tabs: Vec<WorkspaceSessionTab>,
    /// View instance ID of the active tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab: Option<uuid::Uuid>,
}

impl WorkspaceSessionPane {
    /// Constructs a pane.
    #[must_use]
    pub fn new(tabs: Vec<WorkspaceSessionTab>, active_tab: Option<uuid::Uuid>) -> Self {
        Self { tabs, active_tab }
    }
}

/// Recursive pane tree; leaf contents are looked up through the `panes` map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSessionPaneNode {
    /// A pane leaf.
    Leaf(WorkspaceSessionPaneId),
    /// Split of two subtrees.
    Split {
        /// Split direction.
        axis: WorkspaceSessionSplitAxis,
        /// Ratio of the first subtree, normalized to `.1..=.9`.
        ratio: f32,
        /// First subtree.
        first: Box<Self>,
        /// Second subtree.
        second: Box<Self>,
    },
}

pub type WorkspaceSessionPaneTree = WorkspaceSessionPaneNode;

/// Restorable workspace session of one window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSession {
    /// Stable window ID.
    pub id: uuid::Uuid,
    /// Pane tree root node.
    pub root: WorkspaceSessionPaneNode,
    /// Pane content map.
    #[serde(default)]
    pub panes: BTreeMap<WorkspaceSessionPaneId, WorkspaceSessionPane>,
    /// Currently focused pane.
    pub focused_pane: WorkspaceSessionPaneId,
    /// Workspace root directory.
    #[serde(default)]
    pub workspace_root: Option<PathBuf>,
    /// Window geometry state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WorkspaceSessionWindow>,
    /// Workspace panel width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_panel_width: Option<f32>,
    /// Whether the workspace dock panel is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_docked_open: Option<bool>,
    /// Document sidebar width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_sidebar_width: Option<f32>,
    /// Whether the document sidebar is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_sidebar_docked_open: Option<bool>,
    /// Legacy split ratio field; the v10 tree ratio is the source of truth for pane layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_pane_ratio: Option<f32>,
}

impl WorkspaceSession {
    /// Constructs an empty single-leaf pane.
    #[must_use]
    pub fn single_pane(id: uuid::Uuid, workspace_root: Option<PathBuf>) -> Self {
        let pane_id = WorkspaceSessionPaneId::new();
        let mut panes = BTreeMap::new();
        panes.insert(pane_id, WorkspaceSessionPane::default());
        Self {
            id,
            root: WorkspaceSessionPaneNode::Leaf(pane_id),
            panes,
            focused_pane: pane_id,
            workspace_root,
            window: None,
            workspace_panel_width: None,
            workspace_docked_open: None,
            document_sidebar_width: None,
            document_sidebar_docked_open: None,
            split_pane_ratio: None,
        }
    }

    /// Returns the currently focused pane.
    #[must_use]
    pub fn focused(&self) -> Option<&WorkspaceSessionPane> {
        self.panes.get(&self.focused_pane)
    }

    /// Returns a mutable reference to the currently focused pane.
    pub fn focused_mut(&mut self) -> Option<&mut WorkspaceSessionPane> {
        self.panes.get_mut(&self.focused_pane)
    }

    /// Returns whether the session contains at least one tab.
    #[must_use]
    pub fn has_tabs(&self) -> bool {
        self.panes.values().any(|pane| !pane.tabs.is_empty())
    }

    /// Removes the given path; returns `None` when no recoverable tabs remain.
    #[must_use]
    pub fn without_paths(mut self, excluded: &[PathBuf]) -> Option<Self> {
        let excluded = excluded
            .iter()
            .map(|path| workspace_codec::path_identity(path))
            .collect::<HashSet<_>>();
        for pane in self.panes.values_mut() {
            pane.tabs.retain(|tab| {
                !tab.document
                    .file_path()
                    .is_some_and(|path| excluded.contains(&workspace_codec::path_identity(path)))
            });
            normalize_active_tab(pane);
        }
        if !self.has_tabs() {
            return None;
        }
        Some(self)
    }
}

fn normalize_active_tab(pane: &mut WorkspaceSessionPane) {
    pane.active_tab = pane
        .active_tab
        .filter(|id| pane.tabs.iter().any(|tab| tab.id == *id))
        .or_else(|| pane.tabs.first().map(|tab| tab.id));
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct WorkspaceSessionRegistry {
    pub(crate) version: u32,
    pub(crate) windows: Vec<WorkspaceSession>,
}

mod store;
pub use store::*;
