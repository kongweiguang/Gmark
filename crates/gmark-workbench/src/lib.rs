// @author kongweiguang

#![recursion_limit = "256"]
//! GMark window-level single-track workbench shell (Layer 3).
//!
//! Strictly follows the five-layer architecture boundaries:
//! - Depends only on `gmark-ui`, `gmark-application`, and lower-level pure domain crates;
//! - Must not depend on `gmark`, `gmark-plugin-*`, `gmark-infrastructure`, or any platform window package;
//! - Freezes the plugin host contract (`contracts`), single-track `PaneTree` (`pane_tree`), the window-level
//!   unique overlay stack (`overlay`), the unified Windows Terminal tab strip (`tabs`), and the `chrome`/`workspace` slots.

pub mod chrome;
pub mod contracts;
pub mod document_diff;
pub(crate) mod i18n;
pub mod navigation;
pub mod overlay;
pub mod pane_tree;
pub mod settings;
pub mod tabs;
mod tabs_drag;
pub mod workbench;
pub mod workspace;

pub use chrome::{ChromeSnapshot, NoopChromeSlot, WorkbenchChromeSlot};
pub use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandDispatchResult, DetachGuard, DetachedPaneState,
    DiscardOutcome, DocumentCommand, DocumentEditBlock, DocumentMenuContribution,
    DocumentMenuEntry, DocumentOpenRequest, DocumentPluginFactory, ExportPayload, MenuContribution,
    NoticeLevel, OutlineContribution, OutlineEntryContribution, OverlayMenuEntry, OverlayRequest,
    PaneItemEvent, PaneItemEventSink, PaneItemHandle, PaneItemId, PanePersistencePolicy,
    PluginContributionError, PluginContributionRegistry, PluginFactoryRegistry,
    PluginFactoryRegistryError, PluginHostContext, PreparedSave, SaveMode,
    SettingsSectionContribution, SidebarPanelContribution, SourceLanguage, SplitViewHost,
    SplitViewState, StatusBarContribution, StatusBarSegment, SymbolNavigationAnchor,
    SymbolNavigationRequest, UntitledTarget,
};
pub use navigation::{
    MAX_NAVIGATION_SPOTS, NAVIGATION_FAR_LINES, NavigationHistory, NavigationSpot,
};
pub use overlay::{
    AnchoredOverlayLayout, CommandPaletteOverlay, ContextMenuOverlay, CustomModal,
    DEFINITION_PICKER_MAX_LIST_HEIGHT, DEFINITION_PICKER_WIDTH, DefinitionNotFoundOverlay,
    DefinitionPickerItem, DefinitionPickerKind, DefinitionPickerOverlay, DiagramOverlayModal,
    DiagramZoomAction, DocumentDiffModal, DropReplaceModal, EncodingConversionModal,
    ExportProgressModal, ExternalConflictModal, InfoModal, ModalDialogState, NewTabMenuOverlay,
    OverlayArrowDirection, OverlayDismissOutcome, OverlayRenderCallbacks, OverlayStack,
    QuickOpenOverlay, ResourceTitleModal, SplitMenuOverlay, StatusPickerOverlay,
    TableFragmentMergeModal, TableInsertModal, TransientOverlayState, UnsavedChangesModal,
    WorkspaceLinkCompletionOverlay, WorkspaceOpModal, definition_not_found_layout,
    definition_picker_layout, render_overlay_stack,
};
pub use pane_tree::{
    DEFAULT_SPLIT_RATIO, FocusDirection, MAX_PANES, MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneError,
    PaneId, PaneLeafState, PaneNode, PaneRect, PaneSplitDirection, PaneTabEntry, PaneTree,
    RATIO_KEYBOARD_DELTA, RATIO_KEYBOARD_SHIFT_DELTA, SessionChromeMetadata, SplitAxis, TabId,
    collect_pane_rects, restore_pane_tree_session, restore_pane_tree_session_with_requests,
    serialize_pane_tree_session,
};
pub use settings::{GlobalEditorSettings, GlobalLoadingPolicy};
pub use tabs::{
    PaneTabContextMenuAction, PaneTabDropAction, PaneTabStripCallbacks, PaneTabStripMetrics,
    WORKBENCH_TAB_STRIP_HEIGHT, pane_tab_strip_metrics, render_pane_tab_strip,
};
pub use tabs_drag::TabDragPayload;
pub use workbench::{
    COMPACT_DRAWER_SCRIM_MARGIN, CloseRequestOutcome, CloseStepOutcome, ClosedTabRecord,
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, DOCUMENT_SIDEBAR_MIN_WIDTH, EMPTY_ACTION_FONT_SIZE,
    EMPTY_MAX_RECENT_FILES, EMPTY_RECENT_NAME_FONT_SIZE, EMPTY_RECENT_PATH_FONT_SIZE,
    EMPTY_SECTION_FONT_SIZE, EMPTY_SHORTCUT_FONT_SIZE, EMPTY_SUBTITLE_FONT_SIZE,
    EMPTY_TITLE_FONT_SIZE, EmptyWorkbenchActionItem, EmptyWorkbenchActionKind, EmptyWorkbenchModel,
    EmptyWorkbenchRecentItem, EmptyWorkbenchView, ExportCommandHandler, ExternalDropHandler,
    ExternalFolderDropHandler, MAX_CLOSED_TABS_HISTORY, OpenLocalLinkHandler, PANE_LEAF_MIN_HEIGHT,
    PANE_LEAF_MIN_WIDTH, ResponsiveWorkbenchLayout, SIDEBAR_WIDTH_STORAGE_MAX,
    SINGLE_EDITOR_MIN_WIDTH, SaveAsPromptHandler, SaveAsPromptRequest, SidebarGeometry,
    SidebarPresentation, SidebarSide, SidebarWidths, SymbolNavigationCandidate,
    SymbolNavigationKind, SymbolNavigationPlan, ViewModeFallbackHandler,
    WORKBENCH_COMPACT_BREAKPOINT_PX, WORKSPACE_SIDEBAR_DEFAULT_WIDTH, WORKSPACE_SIDEBAR_MIN_WIDTH,
    Workbench, WorkbenchEvent, allocate_two_widths, filter_symbol_candidates,
    normalize_preferred_width, pane_tree_min_height, pane_tree_min_width, plan_symbol_navigation,
    resolve_sidebar_drag_width, resolve_sidebar_geometry, resolve_workbench_layout,
    symbol_language_badge,
};
pub use workspace::{NoopWorkspaceSlot, WorkbenchWorkspaceSlot, WorkspaceSlotSnapshot};
