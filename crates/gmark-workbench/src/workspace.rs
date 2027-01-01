// @author kongweiguang

//! Workspace sidebar, file tree, safe file operations, full-text search, document outline container, and unified open routing (`S2-WB-Workspace`).
//!
//! Key architectural invariants:
//! - Preserve the `S2-WB-Core`-frozen `WorkbenchWorkspaceSlot` / `WorkspaceSlotSnapshot` / `NoopWorkspaceSlot`;
//! - File tree clicks, Enter-to-open, search-result jumps, and external drops uniformly flow through `WorkspaceAction` to `Workbench`
//!   and the `gmark_application::OpenRouter` + `DocumentService` single-flight route (permanent fix for BUG-03);
//! - Newly created files stay zero-content and editable on the first frame; blank-area right-clicks explicitly isolate the context target and never reuse a stale file;
//!   deletion confirmation invokes the injected `WorkspaceTrashPort` in a background task to keep the window responsive;
//! - The document outline sidebar purely consumes the focused `PaneItemHandle::outline_contribution(cx)` and precisely dispatches jump commands.

mod context_menu;
pub mod drop_copy;
pub mod file_ops;
pub mod gitignore;
pub mod outline;
mod outline_render;
mod pane_sync;
mod paths;
pub mod render;
mod render_dialogs;
mod render_search;
mod render_search_banners;
mod render_search_results;
pub mod replace;
pub mod routing;
mod routing_helpers;
pub mod search;
mod search_matcher;
pub mod tree;
pub mod view;
mod view_lazy;
mod view_nav;
mod view_ops;
mod view_replace;
mod view_search;
mod watcher;

use std::path::PathBuf;

use gpui::{AnyElement, App, FocusHandle, Window};

pub use context_menu::workspace_context_menu_label;
pub use drop_copy::{
    ExternalDropCopyError, ExternalDropCopyReport, ExternalDropSkip, copy_external_paths_to_dir,
    copy_external_paths_to_workspace_dir, format_drop_copy_notice, resolve_drop_target_dir,
};
pub use file_ops::{
    AffectedPaneTab, DirectoryTrashPort, PATH_DELETED_COMMAND_PREFIX, PATH_RENAMED_COMMAND_PREFIX,
    UnconfiguredTrashPort, WorkspaceCreateKind, WorkspaceCreatePlan, WorkspaceDeletePlan,
    WorkspaceMovePlan, WorkspacePathSyncReport, WorkspaceTrashPort, build_path_deleted_command,
    build_path_renamed_command, collect_affected_pane_tabs, has_dirty_affected_pane_tabs,
    map_moved_path, parse_path_deleted_command, parse_path_renamed_command, plan_workspace_create,
    plan_workspace_delete, plan_workspace_move, plan_workspace_rename, sync_pane_tree_path_deleted,
    sync_pane_tree_path_renamed,
};
pub use gitignore::{GitIgnoreStack, PathFilterSet};
pub use outline::{
    DocumentSidebarHeader, OUTLINE_JUMP_COMMAND_PREFIX, OutlineJumpHandler, OutlineJumpTarget,
    OutlineSidebarState, OutlineToggleHandler, OutlineTreeNode, VisibleOutlineRow,
    build_outline_hierarchy, build_outline_jump_command, dispatch_outline_jump,
    document_sidebar_header, fallback_document_info_entries, flatten_outline_rows,
    parse_outline_jump_command, render_document_sidebar_panel, render_outline_sidebar_panel,
};
pub use pane_sync::{
    WorkspaceFilesReloadReport, collect_open_tab_replace_states, sync_pane_tree_files_replaced,
};
pub use replace::{
    FileDiskFingerprint, OpenFileTabState, OpenTabReplaceState, WorkspaceReplaceFileError,
    WorkspaceReplaceFilePlan, WorkspaceReplacePlan, WorkspaceReplaceReport,
    execute_workspace_replace, plan_workspace_replace,
};
pub use routing::{
    WORKSPACE_JUMP_LINE_COMMAND_PREFIX, WorkspaceAction, WorkspaceActionOutcome,
    WorkspaceActionSink, WorkspaceLoadingPolicyProvider, WorkspaceOpenResult, WorkspaceOpenRouter,
    WorkspacePathOpen, build_jump_line_command, parse_jump_line_command,
};
pub use search::{
    SEARCH_MAX_FILE_BYTES, SEARCH_MAX_RESULTS, WorkspaceSearchFileGroup, WorkspaceSearchMatch,
    WorkspaceSearchOptions, WorkspaceSearchOutcome, search_workspace, search_workspace_grouped,
};
pub use tree::{
    CompactFolderSegment, FlattenTreeOptions, VisibleTreeRow, WORKSPACE_SCAN_MAX_DEPTH,
    WORKSPACE_SCAN_MAX_ENTRIES, WorkspaceScanOptions, WorkspaceScanResult, WorkspaceScanState,
    WorkspaceTreeKind, WorkspaceTreeNode, canonicalize_parent_preserving_leaf, file_node_id,
    filter_workspace_tree, flatten_visible_rows, flatten_visible_rows_with_options,
    insert_workspace_directory, insert_workspace_file, normalize_workspace_path, path_is_within,
    paths_match, relative_display, remove_workspace_path, scan_single_directory_children,
    scan_workspace, snapshot_path_is_directory, sort_workspace_tree, stable_node_hash,
};
pub use view::{
    TreeRevision, WorkspaceContextMenuItem, WorkspaceContextMenuState, WorkspaceContextTarget,
    WorkspaceOperationDialogState, WorkspaceOperationKind, WorkspaceSidebarTab,
    WorkspaceSidebarView,
};
pub use view_nav::WorkspaceSidebarSlot;

/// Read-only context snapshot passed to workspace sidebar rendering.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSlotSnapshot {
    pub workspace_root: Option<PathBuf>,
    pub focused_file_path: Option<PathBuf>,
}

/// Window-level workspace sidebar slot, injected by `WorkspaceSidebarSlot` with the real file tree and search views.
pub trait WorkbenchWorkspaceSlot {
    /// Return the currently open workspace root directory.
    fn workspace_root(&self) -> Option<PathBuf> {
        None
    }

    /// Render the optional left workspace file tree docked panel.
    fn render_sidebar(
        &self,
        _snapshot: &WorkspaceSlotSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// Render the sidebar at the effective width allocated by `Workbench` this frame; defaults to delegating to the original render method for existing slot compatibility.
    fn render_sidebar_with_width(
        &self,
        snapshot: &WorkspaceSlotSnapshot,
        _effective_width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_sidebar(snapshot, window, cx)
    }

    /// Return the workspace docked panel width (for `WorkspaceSession` persistence).
    fn sidebar_width(&self) -> Option<f32> {
        None
    }

    /// Update the left workspace docked panel's preferred width (called by `Workbench`'s unified drag and double-click reset).
    fn set_sidebar_width(&mut self, _width: f32, _cx: &mut App) {}

    /// Return whether the workspace docked panel is open.
    fn sidebar_open(&self) -> Option<bool> {
        None
    }

    /// Return the file tree focus that can safely inherit code-reading shortcuts; returns `None` for input box/search/dialog focus.
    fn code_reading_focus_handle(&self, _cx: &App) -> Option<FocusHandle> {
        None
    }
}

/// Default empty workspace slot for sidebar-less unit tests and minimal shells.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopWorkspaceSlot;

impl WorkbenchWorkspaceSlot for NoopWorkspaceSlot {}
