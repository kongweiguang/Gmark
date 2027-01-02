// @author kongweiguang

//! 工作区侧栏、文件树、安全文件操作、全文搜索、文档大纲容器与统一打开路由（`S2-WB-Workspace`）。
//!
//! 关键架构不变量：
//! - 保留 `S2-WB-Core` 冻结的 `WorkbenchWorkspaceSlot` / `WorkspaceSlotSnapshot` / `NoopWorkspaceSlot`；
//! - 文件树点击、回车打开、全文搜索结果跳转与外部拖放统一经 `WorkspaceAction` 交由 `Workbench`
//!   走 `gmark_session::OpenRouter` + `DocumentService` 单飞路由（根治 BUG-03）；
//! - 新建文件保持零内容且首帧可编辑；空白区右键显式隔离上下文目标绝不复用旧文件；
//!   删除确认经后台任务调用注入的 `WorkspaceTrashPort` 保持窗口响应；
//! - 文档大纲侧栏纯消费当前焦点 `PaneItemHandle::outline_contribution(cx)` 并精准派发跳转命令。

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
    scan_workspace, scan_workspace_root_preview, snapshot_path_is_directory, sort_workspace_tree,
    stable_node_hash,
};
pub use view::{
    TreeRevision, WorkspaceContextMenuItem, WorkspaceContextMenuState, WorkspaceContextTarget,
    WorkspaceOperationDialogState, WorkspaceOperationKind, WorkspaceSidebarTab,
    WorkspaceSidebarView,
};
pub use view_nav::WorkspaceSidebarSlot;

/// 传递给工作区侧栏渲染的只读上下文快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSlotSnapshot {
    pub workspace_root: Option<PathBuf>,
    pub focused_file_path: Option<PathBuf>,
}

/// 窗口级工作区侧栏插槽，由 `WorkspaceSidebarSlot` 注入真实文件树与搜索视图。
pub trait WorkbenchWorkspaceSlot {
    /// 返回当前打开的工作区根目录。
    fn workspace_root(&self) -> Option<PathBuf> {
        None
    }

    /// 渲染可选左侧工作区文件树停靠面板。
    fn render_sidebar(
        &self,
        _snapshot: &WorkspaceSlotSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// 按 `Workbench` 本帧分配的有效宽度渲染侧栏；默认委托原渲染方法保持既有插槽兼容。
    fn render_sidebar_with_width(
        &self,
        snapshot: &WorkspaceSlotSnapshot,
        _effective_width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_sidebar(snapshot, window, cx)
    }

    /// 返回工作区停靠面板宽度（供 `WorkspaceSession` 持久化）。
    fn sidebar_width(&self) -> Option<f32> {
        None
    }

    /// 更新左侧工作区停靠面板偏好宽度（供 `Workbench` 统一拖拽和双击重置调用）。
    fn set_sidebar_width(&mut self, _width: f32, _cx: &mut App) {}

    /// 返回工作区停靠面板是否处于打开状态。
    fn sidebar_open(&self) -> Option<bool> {
        None
    }

    /// 返回可安全继承代码阅读快捷键的文件树焦点；输入框/搜索/对话框焦点返回 `None`。
    fn code_reading_focus_handle(&self, _cx: &App) -> Option<FocusHandle> {
        None
    }
}

/// 默认空工作区插槽，供无侧栏单测与最小壳使用。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopWorkspaceSlot;

impl WorkbenchWorkspaceSlot for NoopWorkspaceSlot {}
