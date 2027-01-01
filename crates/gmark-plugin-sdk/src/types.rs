// @author kongweiguang

//! Shared plugin host DTOs: commands, detachment protection, save/discard results, export payloads, persistence policies, shell contributions, and asynchronous events.
//!
//! All structures stay decoupled from concrete plugin implementations, so `gmark-workbench` and every `gmark-plugin-*`
//! interact only through `gmark-plugin-sdk`'s frozen value types and immutable handles, completely avoiding circular dependencies and GPUI re-entrancy.

use std::borrow::Cow;
use std::path::PathBuf;

use gmark_application::OpenEntryPoint;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentViewId, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_source_tools::SourceLanguage;
use gpui::SharedString;
use uuid::Uuid;

use crate::ids::{PaneItemId, PaneSplitDirection};

/// Structured request passed to `DocumentPluginFactory::create_item` when opening or creating a document item.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentOpenRequest {
    /// Target document format identifier.
    pub format_id: FormatId,
    /// Optional file path; `None` for new unnamed documents or pure restoration documents.
    pub path: Option<PathBuf>,
    /// Optional restoration record identifier.
    pub recovery_id: Option<Uuid>,
    /// Optional initial view (when absent, the plugin decides by the format's default view).
    pub initial_view: Option<DocumentViewId>,
    /// Optional strongly-typed persisted view state (passed during session restoration or cross-pane rebuilds).
    pub view_state: Option<WorkspaceSessionPaneViewState>,
    /// Unified entry source that triggered this open.
    pub entry_point: OpenEntryPoint,
    /// Optional existing stable item ID (the original `TabId` is reused during session restoration).
    pub item_id: Option<PaneItemId>,
}

impl DocumentOpenRequest {
    /// Construct a default open request for a new blank document.
    #[must_use]
    pub fn new_untitled(format_id: FormatId) -> Self {
        Self {
            format_id,
            path: None,
            recovery_id: None,
            initial_view: None,
            view_state: None,
            entry_point: OpenEntryPoint::NewWindow,
            item_id: None,
        }
    }

    /// Construct an open request for an on-disk file.
    #[must_use]
    pub fn for_path(format_id: FormatId, path: PathBuf, entry_point: OpenEntryPoint) -> Self {
        Self {
            format_id,
            path: Some(path),
            recovery_id: None,
            initial_view: None,
            view_state: None,
            entry_point,
            item_id: None,
        }
    }
}

/// Explicit protection gate before detaching/closing/cross-pane moving a pane item.
///
/// Forbids forcibly unloading the view during async saving, reloading, or active IME composition, preventing character loss or racy corruption of shared documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DetachGuard {
    /// Safe detachment, moving, or closing is allowed.
    Allowed,
    /// There is currently an unfinished save task.
    Saving,
    /// The document is currently being reloaded from disk.
    Reloading,
    /// Currently in an active IME composition state; the composition must be ended or cancelled first.
    ActiveIme,
}

impl DetachGuard {
    /// Return whether the detachment operation may proceed.
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }

    /// Map the detachment gate to an editing/merging gate; `Allowed` has no blocking reason.
    #[must_use]
    pub const fn edit_block(self) -> Option<DocumentEditBlock> {
        match self {
            Self::Allowed => None,
            Self::Saving => Some(DocumentEditBlock::Saving),
            Self::Reloading => Some(DocumentEditBlock::Reloading),
            Self::ActiveIme => Some(DocumentEditBlock::ActiveIme),
        }
    }

    /// Return a short blocking explanation for user-facing hints.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Allowed => "detach allowed",
            Self::Saving => "cannot detach pane item while a save operation is in progress",
            Self::Reloading => "cannot detach pane item while reloading from disk",
            Self::ActiveIme => "cannot detach pane item while IME composition is active",
        }
    }
}

/// Editing gate reason before diff merging or external binding writes.
///
/// Separate from `DetachGuard` because read-only projections and non-UTF-8 encoding locks do not affect closing, yet must block
/// merge transactions and disk overwrites without encoding confirmation; plugins return precisely per their own view state, and the shell uniformly rejects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DocumentEditBlock {
    /// The current view is in read-only mode or a read-only projection (e.g., Markdown Preview).
    ReadOnly,
    /// Non-UTF-8 encoding still requires user confirmation; merging or disk overwriting must not be silently applied.
    EncodingLocked,
    /// Reloading from disk.
    Reloading,
    /// Saving.
    Saving,
    /// An active IME composition exists and must wait for commit or cancellation.
    ActiveIme,
}

/// Minimal snapshot captured before detaching or moving a tab, preserving path, shared document, and view state.
#[derive(Clone, Debug, PartialEq)]
pub struct DetachedPaneState {
    pub item_id: PaneItemId,
    pub format_id: FormatId,
    pub file_path: Option<PathBuf>,
    pub shared_document_id: Option<DocumentId>,
    pub dirty: bool,
    pub view_state: WorkspaceSessionPaneViewState,
}

/// Save preparation mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveMode {
    /// Save to the original path.
    Save,
    /// Save as the given path.
    SaveAs(PathBuf),
    /// Convert to UTF-8 and save to the given path.
    SaveAsUtf8(PathBuf),
}

/// Structured determination result of `PaneItemHandle::prepare_save`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreparedSave {
    /// Atomic writing can be executed immediately.
    Ready {
        target_path: PathBuf,
        encoding: TextEncoding,
        convert_to_utf8: bool,
    },
    /// No file path is bound yet; the shell needs to initiate a save-as dialog.
    NeedsSaveAs,
    /// Non-UTF-8 documents need confirmation of the encoding conversion policy.
    NeedsEncodingConfirmation {
        target_path: PathBuf,
        encoding: TextEncoding,
    },
    /// An external on-disk change has been detected; the user needs to resolve the conflict.
    NeedsExternalConflictResolution { target_path: PathBuf },
    /// There are currently no unsaved modifications.
    NotDirty,
    /// This format or the current read-only state does not support saving.
    Unsupported(String),
}

/// Result of `PaneItemHandle::discard_unsaved`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscardOutcome {
    /// Unsaved modifications have been safely discarded.
    Discarded {
        document_id: Option<DocumentId>,
        discarded_dirty: bool,
    },
    /// The caller's expected held lease count does not match the shared document's actual active leases; discarding is refused.
    LeaseMismatch {
        expected_owned_leases: usize,
        actual_total_leases: usize,
    },
    /// The document was already clean; nothing to discard.
    NotDirty,
}

/// Strongly-typed content payload provided by plugins to the export pipeline, eliminating `downcast` coupling of the composition root to concrete view entities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportPayload {
    /// Content rendered to HTML/PDF/PNG/Typst through the Markdown pipeline or saved directly as `.md`.
    Markdown(String),
    /// Source and workspace context payload exported to PDF/PNG/SVG through the Typst compiler or converted to Markdown.
    ///
    /// - `main_path`: path of the current `.typ` main file; `None` for unsaved unnamed documents.
    /// - `root_dir`: workspace root directory or parent directory of saved files (used to resolve relative `#include`/images);
    ///   strictly `None` for unsaved unnamed documents, avoiding accidental exposure of host disk paths.
    Typst {
        source: String,
        main_path: Option<PathBuf>,
        root_dir: Option<PathBuf>,
    },
    /// Plain text or structured selection text written to disk as-is in UTF-8.
    PlainText(String),
}

/// Session persistence and single-instance policy of a pane item.
///
/// - `SessionDocument`: regular document tab, participating in `WorkspaceSession` serialization and closed-history records;
/// - `SingletonTool`: window-level single-instance tool tab (e.g., settings page); reopening directly focuses the existing tab, written to neither session nor closed history;
/// - `Ephemeral`: transient display tab, written to neither session nor closed history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum PanePersistencePolicy {
    #[default]
    SessionDocument,
    SingletonTool {
        key: Cow<'static, str>,
    },
    Ephemeral,
}

impl PanePersistencePolicy {
    /// Return whether this item should participate in `WorkspaceSession` serialization and `ClosedTabRecord` history.
    #[must_use]
    pub const fn persists_in_session(&self) -> bool {
        matches!(self, Self::SessionDocument)
    }

    /// If this is a singleton tool item, return its deduplication key.
    #[must_use]
    pub fn singleton_key(&self) -> Option<&str> {
        match self {
            Self::SingletonTool { key } => Some(key.as_ref()),
            Self::SessionDocument | Self::Ephemeral => None,
        }
    }
}

/// Target switching semantics of an unnamed editable document in the bottom-bar type selector.
///
/// Explicitly distinguishes first-class document formats from source highlight languages, preventing the host from guessing by string alone whether to trigger cross-plugin
/// view rebuilds and runtime format rebinding, or to collapse to `FormatId::PLAIN_TEXT` switching only the highlight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UntitledTarget {
    /// Switch to a first-class document format (may trigger cross-plugin view rebuild and runtime format rebinding).
    Format(FormatId),
    /// Switch to a source syntax highlight language (non-first-class document types collapse to `FormatId::PLAIN_TEXT`).
    SourceLanguage(SourceLanguage),
}

/// Semantic document commands uniformly routed by the `Workbench` to the currently focused `PaneItemHandle`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentCommand {
    Find,
    Replace,
    FindNext,
    FindPrevious,
    GoToLine,
    GoToDefinition,
    FindUsages,
    NavigateBack,
    NavigateForward,
    Save,
    SaveAs,
    Undo,
    Redo,
    FormatDocument,
    FormatSelection,
    CancelFormatting,
    CollapseFold,
    ExpandFold,
    CollapseAllFolds,
    ExpandAllFolds,
    ToggleReadOnly,
    ToggleSoftWrap,
    ToggleViewMode,
    SetViewMode(String),
    SetSourceLanguage(String),
    /// Switch the target format or highlight language of an unnamed editable document in the bottom-bar type selector.
    SetUntitledTarget(UntitledTarget),
    ExportHtml,
    ExportImage,
    ExportPdf,
    ExportTypst,
    ExportSvg,
    ExportMarkdown,
    ExportSelection,
    ShowDocumentInfo,
    ShowDocumentOutline,
    ShowStructureView,
    ShowStructuredInspector,
    FocusStructuredFilter,
    FocusStructuredColumns,
    InsertResource,
    NormalizeLineEndings(String),
    Custom(String),
}

/// Command routing execution feedback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandDispatchResult {
    /// The currently focused item consumed this command.
    Handled,
    /// The currently focused item accepts this type but no action is needed in the current state.
    Ignored,
    /// The currently focused item does not support this command.
    Unsupported(String),
}

/// Custom status bar extension segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBarSegment {
    pub id: SharedString,
    pub label: SharedString,
    pub tooltip: Option<SharedString>,
}

/// Declarative metadata contributed by the currently focused pane to the bottom status bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusBarContribution {
    pub mode_label: Option<SharedString>,
    pub cursor_line: Option<usize>,
    pub cursor_column: Option<usize>,
    pub selection_chars: Option<usize>,
    pub encoding_label: Option<SharedString>,
    pub line_ending_label: Option<SharedString>,
    pub word_count: Option<usize>,
    pub language_label: Option<SharedString>,
    pub read_only: bool,
    /// Current soft-wrap state; `None` means the pane does not expose it.
    pub soft_wrap: Option<bool>,
    /// Whether the status bar may offer a read-only toggle.
    pub can_toggle_read_only: bool,
    /// Whether the status bar may offer a source-language picker.
    pub can_pick_language: bool,
    /// Whether the status bar may offer a soft-wrap toggle.
    pub can_toggle_soft_wrap: bool,
    pub custom_segments: Vec<StatusBarSegment>,
}

/// Outline entry description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntryContribution {
    pub id: SharedString,
    pub title: SharedString,
    pub level: u8,
    pub source_line: usize,
}

/// Outline data contributed by the currently focused pane to the document sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutlineContribution {
    pub entries: Vec<OutlineEntryContribution>,
    pub active_entry_id: Option<SharedString>,
}

/// Single menu item description contributed by a plugin to the top bar's exclusive format menu (no reverse `gmark-plugin-*` dependency).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentMenuEntry {
    Action {
        id: SharedString,
        label: SharedString,
        shortcut: Option<SharedString>,
        checked: bool,
        command: DocumentCommand,
        disabled: bool,
    },
    Submenu {
        id: SharedString,
        label: SharedString,
        items: Vec<DocumentMenuEntry>,
    },
    Separator,
}

/// Format-exclusive top-level menu payload contributed by a plugin to the top bar (dynamically inserted immediately before the "Help" menu).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentMenuContribution {
    pub id: SharedString,
    pub label: SharedString,
    pub items: Vec<DocumentMenuEntry>,
}

/// Hint level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// Declarative payload for a subview to request the shell to show or dismiss an overlay.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayRequest {
    /// Open a context menu with the given title and entries.
    OpenContextMenu {
        title: Option<SharedString>,
        anchor_x: f32,
        anchor_y: f32,
        items: Vec<OverlayMenuEntry>,
    },
    /// Open a generic info dialog.
    OpenInfoModal {
        title: SharedString,
        body: SharedString,
    },
    /// Open a custom modal payload.
    OpenCustomModal {
        kind: SharedString,
        title: SharedString,
        detail: SharedString,
    },
    /// Dismiss the current transient overlay.
    DismissTransient,
}

/// Context menu entry description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayMenuEntry {
    pub id: SharedString,
    pub label: SharedString,
    pub shortcut: Option<SharedString>,
    pub disabled: bool,
    pub danger: bool,
    pub command: Option<DocumentCommand>,
}

/// Window-space anchor point (logical pixels, rounded) for positioning symbol navigation popovers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SymbolNavigationAnchor {
    pub x: i32,
    pub y: i32,
    pub line_height: i32,
}

/// Cross-file zero-LSP symbol navigation request forwarded from a source pane to the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SymbolNavigationRequest {
    GoToDefinition {
        symbol: String,
        language: String,
        origin_path: Option<PathBuf>,
        origin_line: usize,
        origin_col: usize,
        anchor: Option<SymbolNavigationAnchor>,
    },
    FindUsages {
        symbol: String,
        language: String,
        origin_path: Option<PathBuf>,
        origin_line: usize,
        origin_col: usize,
        anchor: Option<SymbolNavigationAnchor>,
    },
}

/// The only event channel through which subviews asynchronously report back to the `Workbench` via `window.defer`.
///
/// Plugins are strictly forbidden from synchronously writing back into the `Workbench` while holding locks during rendering or callbacks; all shell coordination must be decoupled through this enum.
#[derive(Clone, Debug, PartialEq)]
pub enum PaneItemEvent {
    DirtyChanged {
        item_id: PaneItemId,
        dirty: bool,
    },
    TitleChanged {
        item_id: PaneItemId,
        title: SharedString,
    },
    ExportProgress {
        item_id: PaneItemId,
        label: SharedString,
        progress: Option<f32>,
        finished: bool,
    },
    RequestOverlay {
        item_id: PaneItemId,
        request: OverlayRequest,
    },
    RequestSplit {
        item_id: PaneItemId,
        direction: PaneSplitDirection,
        fork_current: bool,
    },
    RequestClose {
        item_id: PaneItemId,
    },
    /// Request the workbench to initiate a pane open or reuse a local file path, optionally jumping to the given `#heading` anchor after opening.
    RequestOpenLocalLink {
        item_id: PaneItemId,
        path: PathBuf,
        anchor: Option<String>,
    },
    /// Records a cursor jump so the workbench can maintain cross-pane jump history.
    CursorJumped {
        item_id: PaneItemId,
        file_path: Option<PathBuf>,
        line: usize,
        column: usize,
        forced: bool,
    },
    /// Forwards zero-LSP symbol navigation without coupling the pane to the workbench.
    RequestSymbolNavigation {
        item_id: PaneItemId,
        request: SymbolNavigationRequest,
    },
    /// Emitted when a pane's viewport scrolls, revises content, or evicts rows.
    ///
    /// Viewport-anchored overlays (DefinitionPicker / DefinitionNotFound) listen for this
    /// to dismiss cleanly instead of floating orphaned over the wrong line after the
    /// anchor's document geometry has shifted. Emitted only when the scroll offset or
    /// document revision actually changes, never on identical no-op frames.
    ViewportInvalidated {
        item_id: PaneItemId,
    },
    /// Emitted when Save As / path identity changes on an open document.
    ///
    /// Allows the workbench to notify subscribers (e.g. sidebar active-file sync in
    /// Wave R2) so observers immediately refresh derived state like `focused_file_path`
    /// without polling the pane tree.
    PathChanged {
        item_id: PaneItemId,
        file_path: Option<PathBuf>,
    },
    AccessibilityChanged {
        item_id: PaneItemId,
    },
    Notice {
        item_id: PaneItemId,
        level: NoticeLevel,
        message: SharedString,
    },
}
