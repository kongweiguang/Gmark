// @author kongweiguang

//! Window-level unique modal pop-up and transient overlay state machine (completely fixes BUG-08).
//!
//! Replace the 25+ Boolean switches scattered throughout the old shell layer:
//! - Only one `ModalDialogState` can exist in the same window.
//! - Only one `TransientOverlayState` can exist in the same window.
//! - Force the overlay to automatically collapse when the modal window is opened; prevent the overlay from covering the overlay during the modal activation period.
//! - Blur, blur restoration, and returning to the original focus are all managed under this state machine.

mod conflict_chooser;
mod definition_picker;
mod modal_focus;
mod render;
mod render_modals;
mod render_modals_content;
mod status_picker_match;
mod status_picker_render;

use std::ops::Range;
use std::path::PathBuf;

use gmark_application::workflows::CloseTargetScope;
use gmark_document_core::TextEncoding;
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::SymbolNavigationAnchor;
use gpui::{App, FocusHandle, SharedString, Window};

use crate::contracts::{DocumentCommand, OverlayMenuEntry};
use crate::pane_tree::{PaneId, TabId};

/// Command prefix used to invalidate anchored symbol UI after outside/close dismissal.
pub(crate) const SYMBOL_OVERLAY_DISMISS_COMMAND_PREFIX: &str = "wb:symbol_overlay_dismiss:";

/// Builds a dismissal command tied to one picker generation.
pub(crate) fn symbol_overlay_dismiss_command(generation: u64) -> DocumentCommand {
    DocumentCommand::Custom(format!(
        "{SYMBOL_OVERLAY_DISMISS_COMMAND_PREFIX}{generation}"
    ))
}

pub use conflict_chooser::{
    ConflictChooserAction, ConflictChooserActivity, ConflictChooserKind, ConflictChooserModal,
    ConflictChooserTarget, ConflictConfirmKind, ConflictDraftCloseModal,
};
pub use definition_picker::{
    AnchoredOverlayLayout, DEFINITION_PICKER_MAX_LIST_HEIGHT, DEFINITION_PICKER_WIDTH,
    OverlayArrowDirection, definition_not_found_layout, definition_picker_layout,
};
pub(crate) use modal_focus::{ModalFocusControl, ModalFocusState};
pub(crate) use render::resolve_diagram_viewport_size;
pub use render::{DiagramZoomAction, OverlayRenderCallbacks, render_overlay_stack};
pub use status_picker_match::{is_status_picker_entry_active, mode_picker_icon_for_item_id};
pub use status_picker_render::{
    SYMBOL_STATUS_PICKER_WIDTH, resolve_status_picker_width, status_picker_surface_style,
};

/// The confirmation modal for modifications has not been saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsavedChangesModal {
    pub scope: CloseTargetScope,
    pub target_pane_tab: Option<(PaneId, TabId)>,
    pub dirty_count: usize,
    pub summary: SharedString,
}

/// External disk conflict resolution modal load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalConflictModal {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub message: SharedString,
}

/// The difference between the two text/Markdown files is in modal loads; shared conflicts still use the `ExternalConflict` slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentDiffModal {
    pub left_path: PathBuf,
    pub right_path: PathBuf,
}

/// The confirmation modal data is saved in a non-UTF-8 encoding format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodingConversionModal {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub encoding: TextEncoding,
}

/// Drag-and-drop replacement confirmation modal load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropReplaceModal {
    pub target_pane: PaneId,
    pub target_tab: TabId,
    pub incoming_paths: Vec<PathBuf>,
}

/// Export progress modal load (Generally, it cannot be silently canceled using Esc while it is in progress.)
#[derive(Clone, Debug, PartialEq)]
pub struct ExportProgressModal {
    pub label: SharedString,
    pub progress: Option<f32>,
    pub cancellable: bool,
}

/// General information/fault-related modal loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoModal {
    pub title: SharedString,
    pub body: SharedString,
    pub warning: bool,
}

/// Workspace file operation confirmation (creation/renaming/ deletion confirmation) modal load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceOpModal {
    pub operation: SharedString,
    pub target_path: PathBuf,
    pub detail: SharedString,
    pub destructive: bool,
}

/// Resource insertion heading input modal load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceTitleModal {
    pub source_path: PathBuf,
    pub default_title: SharedString,
}

/// Insert table rows and columns to configure modal loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableInsertModal {
    pub rows: usize,
    pub columns: usize,
}

/// Modal loads have been confirmed for the merging of table fragments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableFragmentMergeModal {
    pub fragment_count: usize,
    pub summary: SharedString,
}

/// Chart (Mermaid/SVG) allows for full-screen viewing of load values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagramOverlayModal {
    pub title: SharedString,
    pub diagram_kind: SharedString,
}

/// Custom modal loads for plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomModal {
    pub kind: SharedString,
    pub title: SharedString,
    pub detail: SharedString,
}

/// Enumeration of window-level mutual exclusion modal pop-up states.
#[derive(Clone, Debug, PartialEq)]
pub enum ModalDialogState {
    UnsavedChanges(UnsavedChangesModal),
    ExternalConflict(ExternalConflictModal),
    DocumentDiff(DocumentDiffModal),
    EncodingConversion(EncodingConversionModal),
    DropReplace(DropReplaceModal),
    ExportProgress(ExportProgressModal),
    Info(InfoModal),
    WorkspaceOp(WorkspaceOpModal),
    ResourceTitle(ResourceTitleModal),
    TableInsert(TableInsertModal),
    TableFragmentMerge(TableFragmentMergeModal),
    DiagramOverlay(DiagramOverlayModal),
    ConflictChooser(ConflictChooserModal),
    ConflictDraftClose(ConflictDraftCloseModal),
    Custom(CustomModal),
}

impl ModalDialogState {
    /// Determine whether it is allowed to cancel the closure using the Escape key.
    #[must_use]
    pub const fn is_escape_dismissible(&self) -> bool {
        match self {
            Self::ExportProgress(progress) => progress.cancellable,
            Self::ConflictChooser(chooser) => !matches!(
                chooser.activity,
                conflict_chooser::ConflictChooserActivity::Working
            ),
            _ => true,
        }
    }

    /// Returns the stable mode category identifiers used for debugging and assertion purposes.
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::UnsavedChanges(_) => "unsaved_changes",
            Self::ExternalConflict(_) => "external_conflict",
            Self::DocumentDiff(_) => "document_diff",
            Self::EncodingConversion(_) => "encoding_conversion",
            Self::DropReplace(_) => "drop_replace",
            Self::ExportProgress(_) => "export_progress",
            Self::Info(_) => "info",
            Self::WorkspaceOp(_) => "workspace_op",
            Self::ResourceTitle(_) => "resource_title",
            Self::TableInsert(_) => "table_insert",
            Self::TableFragmentMerge(_) => "table_fragment_merge",
            Self::DiagramOverlay(_) => "diagram_overlay",
            Self::ConflictChooser(_) => "conflict_chooser",
            Self::ConflictDraftClose(_) => "conflict_draft_close",
            Self::Custom(_) => "custom",
        }
    }

    /// Returns a list of modal action labels that can be exposed via snapshots (slot `0` is fixed to cancel/close, aligned with dispatcher and `CLOSE_*_ID`).
    #[must_use]
    pub fn accessibility_actions(&self) -> Vec<String> {
        let labels: &[&str] = match self {
            Self::UnsavedChanges(_) => &["Cancel", "Discard", "Save"],
            Self::ExternalConflict(_) => &["Cancel", "Reload", "Overwrite"],
            Self::DocumentDiff(_) => &["Cancel", "Save As"],
            Self::EncodingConversion(_) => &["Cancel", "Keep Original", "Convert to UTF-8"],
            Self::DropReplace(_) => &["Cancel", "Open in New Tab", "Replace Current Tab"],
            Self::ExportProgress(p) if p.cancellable => &["Cancel"],
            Self::ExportProgress(_) => &[],
            Self::Info(_) | Self::Custom(_) | Self::DiagramOverlay(_) | Self::WorkspaceOp(_) => {
                &["Close"]
            }
            Self::TableInsert(_) | Self::TableFragmentMerge(_) | Self::ResourceTitle(_) => {
                &["Cancel", "Confirm"]
            }
            Self::ConflictChooser(modal) if modal.is_deleted() => {
                &["Cancel", "Save as Copy", "More Options"]
            }
            Self::ConflictChooser(_) => &["Cancel", "View Diff", "More Options"],
            Self::ConflictDraftClose(_) => &["Cancel", "Discard"],
        };
        labels.iter().map(|label| (*label).to_owned()).collect()
    }
}

/// Context menu transient overlay state.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMenuOverlay {
    pub title: Option<SharedString>,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub items: Vec<OverlayMenuEntry>,
}

/// Command panel transient overlay status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandPaletteOverlay {
    pub query: SharedString,
    pub selected_index: usize,
    pub commands: Vec<OverlayMenuEntry>,
}

/// Quickly turn on the overlay state of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickOpenOverlay {
    pub query: SharedString,
    pub selected_index: usize,
    pub candidates: Vec<PathBuf>,
}

/// Status bar selector (encoding/line wrap/language/mode/document type) overlay status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusPickerOverlay {
    pub category: SharedString,
    /// Optional localized title rendered above the options (for example, usage count).
    pub title: Option<SharedString>,
    /// Explicit checked item, independent of view-mode/EOL label matching.
    pub active_option_id: Option<SharedString>,
    pub options: Vec<OverlayMenuEntry>,
    /// Optional reason for disabling, which should be long enough to match `options` or can be left empty. This is displayed as a tooltip when hovered over the relevant element.
    pub option_tooltips: Vec<Option<SharedString>>,
    /// An optional subtitle that is equal to `options` in length or empty. When it is not `None`,
    /// it is rendered within the outer scroll container of the options. Ensure that
    /// `ScrollHandle::scroll_to_item(index)` corresponds strictly 1:1 to the subtitle.
    pub section_headers: Vec<Option<SharedString>>,
    /// Extended logos that are equal in length to `options` or empty at all, such as `md`, `json`, `rs`.
    pub option_badges: Vec<Option<SharedString>>,
    /// Should a search box be displayed fixed above the scrolling container? (Requires the host to inject `status_picker_search_input` at the same time.)
    pub searchable: bool,
    /// Search input placeholder text.
    pub search_placeholder: Option<SharedString>,
    /// When the filtering results are empty, a centered and faded message will be displayed.
    pub empty_state_label: Option<SharedString>,
}

impl StatusPickerOverlay {
    /// Returns the explanation for why the `index` option is disabled, if any.
    #[must_use]
    pub fn tooltip_for(&self, index: usize) -> Option<&SharedString> {
        self.option_tooltips.get(index).and_then(Option::as_ref)
    }

    /// Return the segmented heading that precedes the `index` option, if any.
    #[must_use]
    pub fn header_for(&self, index: usize) -> Option<&SharedString> {
        self.section_headers.get(index).and_then(Option::as_ref)
    }

    /// Return to the extension icon displayed on the right side of the `index` option (if available).
    #[must_use]
    pub fn badge_for(&self, index: usize) -> Option<&SharedString> {
        self.option_badges.get(index).and_then(Option::as_ref)
    }

    /// Search in the specified direction (`+1` downward, `-1` upward) for the next non-disabled option. If all options are disabled, `None` will be returned.
    #[must_use]
    pub fn step_enabled_index(&self, current: Option<usize>, delta: isize) -> Option<usize> {
        let len = self.options.len();
        if len == 0 {
            return None;
        }
        let start = current.map(|idx| idx % len);
        for offset in 1..=len {
            let candidate = match start {
                Some(base) => {
                    if delta >= 0 {
                        (base + offset) % len
                    } else {
                        (base + len - (offset % len)) % len
                    }
                }
                None => {
                    if delta >= 0 {
                        offset - 1
                    } else {
                        len - offset
                    }
                }
            };
            if self.options.get(candidate).is_some_and(|e| !e.disabled) {
                return Some(candidate);
            }
        }
        None
    }
}

/// The kind of symbol result shown in an anchored definition picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefinitionPickerKind {
    Definition,
    Usages,
}

/// One display row and its generation-checked jump command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionPickerItem {
    pub language_badge: SharedString,
    pub file_name: SharedString,
    pub relative_path: SharedString,
    pub line: usize,
    pub column: usize,
    pub preview: SharedString,
    pub match_range: Option<Range<usize>>,
    pub command: DocumentCommand,
}

/// Anchored, transient definition/usage picker state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionPickerOverlay {
    pub symbol: SharedString,
    pub kind: DefinitionPickerKind,
    pub origin_display_path: Option<SharedString>,
    pub candidates: Vec<DefinitionPickerItem>,
    pub selected_index: usize,
    pub anchor: Option<SymbolNavigationAnchor>,
    pub generation: u64,
}

impl DefinitionPickerOverlay {
    /// Returns the currently selected row, if the picker has candidates.
    #[must_use]
    pub fn selected_item(&self) -> Option<&DefinitionPickerItem> {
        self.candidates.get(self.selected_index)
    }

    /// Moves the selection with wrapping, keeping the footer and keyboard in sync.
    pub fn step_selection(&mut self, delta: isize) {
        let len = self.candidates.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let current = self.selected_index.min(len - 1);
        self.selected_index = if delta >= 0 {
            current.saturating_add(delta as usize) % len
        } else {
            (current + len - (delta.unsigned_abs() % len)) % len
        };
    }

    /// Localized header title for the current result kind.
    #[must_use]
    pub fn title(&self, chinese: bool) -> SharedString {
        match (self.kind, chinese) {
            (DefinitionPickerKind::Definition, true) => {
                SharedString::from(format!("{} 的定义", self.symbol))
            }
            (DefinitionPickerKind::Definition, false) => {
                SharedString::from(format!("Definitions of {}", self.symbol))
            }
            (DefinitionPickerKind::Usages, true) => {
                SharedString::from(format!("{} 的引用", self.symbol))
            }
            (DefinitionPickerKind::Usages, false) => {
                SharedString::from(format!("Usages of {}", self.symbol))
            }
        }
    }

    /// Localized result count displayed beside the origin path.
    #[must_use]
    pub fn count_label(&self, chinese: bool) -> SharedString {
        let count = self.candidates.len();
        match (self.kind, chinese) {
            (DefinitionPickerKind::Definition, true) => {
                SharedString::from(format!("{count} 处定义"))
            }
            (DefinitionPickerKind::Definition, false) => {
                SharedString::from(format!("{count} definitions"))
            }
            (DefinitionPickerKind::Usages, true) => SharedString::from(format!("{count} 处引用")),
            (DefinitionPickerKind::Usages, false) => SharedString::from(format!("{count} usages")),
        }
    }
}

/// Anchored not-found bubble; it deliberately has no global notice payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionNotFoundOverlay {
    pub symbol: SharedString,
    pub kind: DefinitionPickerKind,
    pub anchor: Option<SymbolNavigationAnchor>,
    pub generation: u64,
}

impl DefinitionNotFoundOverlay {
    /// Returns the exact localized bubble text.
    #[must_use]
    pub fn message(&self, chinese: bool) -> SharedString {
        match (self.kind, chinese) {
            (DefinitionPickerKind::Definition, true) => {
                SharedString::from(format!("未找到「{}」的定义", self.symbol))
            }
            (DefinitionPickerKind::Definition, false) => {
                SharedString::from(format!("No definition found for \"{}\"", self.symbol))
            }
            (DefinitionPickerKind::Usages, true) => {
                SharedString::from(format!("未找到「{}」的引用", self.symbol))
            }
            (DefinitionPickerKind::Usages, false) => {
                SharedString::from(format!("No usages found for \"{}\"", self.symbol))
            }
        }
    }
}

/// Create a new overlay for the tag type menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTabMenuOverlay {
    pub target_pane: PaneId,
    pub options: Vec<OverlayMenuEntry>,
}

/// Split pane direction menu overlay status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitMenuOverlay {
    pub target_pane: PaneId,
    pub options: Vec<OverlayMenuEntry>,
}

/// The workspace links automatically complete the status of the overlay.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceLinkCompletionOverlay {
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub prefix: SharedString,
    pub suggestions: Vec<SharedString>,
    pub selected_index: usize,
}

/// Window-level mutual exclusion transient overlay state enumeration.
#[derive(Clone, Debug, PartialEq)]
pub enum TransientOverlayState {
    ContextMenu(ContextMenuOverlay),
    CommandPalette(CommandPaletteOverlay),
    QuickOpen(QuickOpenOverlay),
    StatusPicker(StatusPickerOverlay),
    DefinitionPicker(DefinitionPickerOverlay),
    DefinitionNotFound(DefinitionNotFoundOverlay),
    NewTabMenu(NewTabMenuOverlay),
    SplitMenu(SplitMenuOverlay),
    WorkspaceLinkCompletion(WorkspaceLinkCompletionOverlay),
}

impl TransientOverlayState {
    /// Returns the stable transient category identifiers used for debugging and assertion purposes.
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::ContextMenu(_) => "context_menu",
            Self::CommandPalette(_) => "command_palette",
            Self::QuickOpen(_) => "quick_open",
            Self::StatusPicker(_) => "status_picker",
            Self::DefinitionPicker(_) => "definition_picker",
            Self::DefinitionNotFound(_) => "definition_not_found",
            Self::NewTabMenu(_) => "new_tab_menu",
            Self::SplitMenu(_) => "split_menu",
            Self::WorkspaceLinkCompletion(_) => "workspace_link_completion",
        }
    }

    /// Extract candidate slices for command execution in the overlay section of menu-related elements (if any).
    #[must_use]
    pub fn command_entries(&self) -> Option<&[OverlayMenuEntry]> {
        match self {
            Self::ContextMenu(menu) => Some(&menu.items),
            Self::CommandPalette(palette) => Some(&palette.commands),
            Self::StatusPicker(picker) => Some(&picker.options),
            Self::NewTabMenu(menu) => Some(&menu.options),
            Self::SplitMenu(menu) => Some(&menu.options),
            Self::QuickOpen(_)
            | Self::WorkspaceLinkCompletion(_)
            | Self::DefinitionPicker(_)
            | Self::DefinitionNotFound(_) => None,
        }
    }

    /// Returns the document commands carried by the specified command entry within the overlay.
    #[must_use]
    pub fn command_at(&self, index: usize) -> Option<&DocumentCommand> {
        self.command_entries()?
            .get(index)
            .and_then(|entry| entry.command.as_ref())
    }
}

/// Escape hides the execution feedback of the action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayDismissOutcome {
    /// Currently, no overlay is open.
    NoneOpen,
    /// Discard the current transient overlay.
    DismissedTransient,
    /// Canceled the currently active cancelable modal window.
    DismissedModal,
    /// The current modal window cannot be closed using the Escape key.
    BlockedByNonDismissibleModal,
}

/// Window-level unique overlay stack: Manages mutually exclusive modal windows, mutually exclusive transient overlays, and the original focus handle uniformly.
#[derive(Clone, Debug, Default)]
pub struct OverlayStack {
    modal: Option<ModalDialogState>,
    transient: Option<TransientOverlayState>,
    saved_focus: Option<FocusHandle>,
    modal_focus: Option<ModalFocusState>,
}

impl OverlayStack {
    /// Create an empty overlay stack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn modal(&self) -> Option<&ModalDialogState> {
        self.modal.as_ref()
    }

    /// Return the variable reference of the currently active modal window (used for in-place updates of interactive states such as table row and column stepping).
    pub fn modal_mut(&mut self) -> Option<&mut ModalDialogState> {
        self.modal.as_mut()
    }

    #[must_use]
    pub fn transient(&self) -> Option<&TransientOverlayState> {
        self.transient.as_ref()
    }

    /// Mutable access for generation-checked picker selection updates.
    pub(crate) fn transient_mut(&mut self) -> Option<&mut TransientOverlayState> {
        self.transient.as_mut()
    }

    #[must_use]
    pub fn has_modal(&self) -> bool {
        self.modal.is_some()
    }

    #[must_use]
    pub fn has_transient(&self) -> bool {
        self.transient.is_some()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.modal.is_none() && self.transient.is_none()
    }

    /// Returns the currently recorded focus handle that needs to be restored (for testing and focus auditing purposes).
    #[must_use]
    pub fn saved_focus(&self) -> Option<&FocusHandle> {
        self.saved_focus.as_ref()
    }

    /// Open the modal window: Automatically collapse all overlay layers, and capture the original focus only when entering the overlay stack for the first time.
    pub fn open_modal(&mut self, modal: ModalDialogState, focus_to_restore: Option<FocusHandle>) {
        self.open_modal_with_focus(modal, focus_to_restore, None);
    }

    /// Open the modal window and bind the focus lifecycle handle table of this window; the same modal background progress refresh can reuse the original handle table.
    pub(crate) fn open_modal_with_focus(
        &mut self,
        modal: ModalDialogState,
        focus_to_restore: Option<FocusHandle>,
        modal_focus: Option<ModalFocusState>,
    ) {
        if self.saved_focus.is_none() {
            self.saved_focus = focus_to_restore;
        }
        self.transient = None;
        self.modal = Some(modal);
        self.modal_focus = modal_focus;
    }

    /// Returns the current modal focus state for the render layer to register control layouts and bind focus handles.
    #[must_use]
    pub(crate) fn modal_focus_state(&self) -> Option<&ModalFocusState> {
        self.modal_focus.as_ref()
    }

    /// After each frame of render is completed, the modal focus is adjusted: when entering the
    /// default safe mode for the first time, or when the focus escapes or the current control is
    /// disabled/moved away, it reverts to the safe default state. This must be called by the root
    /// render of the unique workbench.
    pub(crate) fn sync_modal_focus(&self, window: &mut Window, cx: &mut App) {
        if self.modal.is_none() {
            return;
        }
        if let Some(focus) = self.modal_focus.as_ref() {
            focus.sync(window, cx);
        }
    }

    /// Windowless event contexts (such as the Tab key used in resource heading input boxes) trigger a focus cycle during the next render.
    pub(crate) fn request_modal_focus_cycle(&self, backwards: bool) {
        if let Some(focus) = self.modal_focus.as_ref() {
            focus.request_cycle(backwards);
        }
    }

    /// When the background preparation is completed and the small box becomes available for operation, request the next frame to focus on the default security actions for this mode.
    pub(crate) fn request_modal_default_focus(&self) {
        if let Some(focus) = self.modal_focus.as_ref() {
            focus.request_default_focus();
        }
    }

    /// Returns the identifier of the modal control that currently has the focus, for use in focus auditing and regression assertions.
    #[must_use]
    pub fn modal_focused_control(&self, window: &Window, cx: &App) -> Option<&'static str> {
        let focus = self.modal_focus.as_ref()?;
        let focused = window.focused(cx)?;
        focus
            .control_for_handle(&focused)
            .map(ModalFocusControl::as_str)
    }

    /// Open the overlay: Replace the old overlay to achieve mutual exclusion. If there is a modal window currently open, the operation will be rejected and `false` will be returned.
    pub fn open_transient(
        &mut self,
        transient: TransientOverlayState,
        focus_to_restore: Option<FocusHandle>,
    ) -> bool {
        if self.modal.is_some() {
            return false;
        }
        if self.saved_focus.is_none() {
            self.saved_focus = focus_to_restore;
        }
        self.transient = Some(transient);
        true
    }

    /// Close the current overlay; if the overlay stack is subsequently cleared, the focus will be restored to the handle before entering the overlay.
    pub fn close_transient(&mut self, window: &mut Window, cx: &mut gpui::App) -> bool {
        if self.transient.take().is_none() {
            return false;
        }
        self.restore_focus_if_empty(window, cx);
        true
    }

    /// Removes a transient without moving focus, for timer/caret-driven not-found dismissal.
    pub(crate) fn dismiss_transient_without_focus(&mut self) -> bool {
        if self.transient.take().is_none() {
            return false;
        }
        if self.modal.is_none() {
            self.saved_focus = None;
        }
        true
    }

    /// Close the current modal window; if the overlay stack is cleared later, the focus will be restored to the handle before entering the overlay.
    pub fn close_modal(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<ModalDialogState> {
        let closed = self.modal.take()?;
        self.modal_focus = None;
        self.restore_focus_if_empty(window, cx);
        Some(closed)
    }

    /// Handle the overlay uniformly: Prioritize collapsing the transient overlay, followed by collapsing the cancelable modal. When the stack is empty, restore the original focus automatically.
    pub fn dismiss_escape(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> OverlayDismissOutcome {
        if self.transient.take().is_some() {
            self.restore_focus_if_empty(window, cx);
            return OverlayDismissOutcome::DismissedTransient;
        }
        if let Some(modal) = &self.modal {
            if !modal.is_escape_dismissible() {
                return OverlayDismissOutcome::BlockedByNonDismissibleModal;
            }
            self.modal = None;
            self.modal_focus = None;
            self.restore_focus_if_empty(window, cx);
            return OverlayDismissOutcome::DismissedModal;
        }
        OverlayDismissOutcome::NoneOpen
    }

    /// When the window or overlay is blurred, the transient overlay automatically hides, ensuring that the modal window remains unaffected and does not interfere with the user's new focus.
    pub fn dismiss_on_blur(&mut self) -> bool {
        if self.transient.take().is_none() {
            return false;
        }
        if self.modal.is_none() {
            self.saved_focus = None;
        }
        true
    }

    /// Force the clearance of all modal and transient overlays, and restore the focus as necessary.
    pub fn clear_all(&mut self, window: &mut Window, cx: &mut gpui::App) {
        self.transient = None;
        self.modal = None;
        self.modal_focus = None;
        self.restore_focus_if_empty(window, cx);
    }

    fn restore_focus_if_empty(&mut self, window: &mut Window, cx: &mut gpui::App) {
        if self.is_empty()
            && let Some(handle) = self.saved_focus.take()
        {
            window.focus(&handle, cx);
        }
    }
}
