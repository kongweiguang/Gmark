// @author kongweiguang

//! 工作区侧栏 GPUI 视图 `WorkspaceSidebarView` 的核心状态与后台扫描管理。
//!
//! 树导航/搜索调度与插槽适配在 `view_nav.rs`，上下文菜单在 `context_menu.rs`，
//! 异步文件操作弹窗在 `view_ops.rs`。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use gmark_ui::text::TextInput;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Point, ScrollStrategy,
    Subscription, Task, UniformListScrollHandle, WeakEntity, Window, prelude::*,
};

use crate::workbench::Workbench;

use super::file_ops::{
    UnconfiguredTrashPort, WorkspaceDeletePlan, WorkspaceMovePlan, WorkspaceTrashPort,
};
use super::paths::{
    file_node_id, normalize_workspace_path, path_identity_key, path_is_within, paths_match,
};
use super::routing::{WorkspaceAction, WorkspaceActionSink};
use super::tree::{
    WorkspaceScanOptions, WorkspaceScanResult, WorkspaceScanState, WorkspaceTreeKind,
    WorkspaceTreeNode, scan_single_directory_children, scan_workspace, sort_workspace_tree,
};
use super::view_search::WorkspaceSearchPanelState;

pub(super) const SIDEBAR_DEFAULT_WIDTH: f32 = 256.0;
pub(super) const SIDEBAR_MIN_WIDTH: f32 = 200.0;
pub(super) const SIDEBAR_MAX_WIDTH: f32 = 380.0;

/// 侧栏主标签页：文件树或工作区全文搜索。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceSidebarTab {
    #[default]
    Files,
    Search,
}

/// 工作区右键菜单目标：在类型层显式隔离空白区与具体节点，防止空白区复用旧文件目标。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceContextTarget {
    /// 文件树空白区域：仅允许根目录级操作，清空历史文件选中。
    BlankArea { workspace_root: PathBuf },
    /// 具体目录节点。
    Directory(PathBuf),
    /// 具体文件节点。
    File(PathBuf),
}

impl WorkspaceContextTarget {
    /// 返回右键目标对应的磁盘路径（空白区返回工作区根目录）。
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::BlankArea { workspace_root } => workspace_root.as_path(),
            Self::Directory(path) | Self::File(path) => path.as_path(),
        }
    }

    /// 返回该右键目标是否为空白区域。
    #[must_use]
    pub const fn is_blank_area(&self) -> bool {
        matches!(self, Self::BlankArea { .. })
    }
}

/// 工作区上下文菜单可执行动作类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceContextMenuItem {
    Open,
    NewFile,
    NewFolder,
    Rename,
    Move,
    CopyPath,
    CopyRelativePath,
    Refresh,
    Delete,
}

/// 当前打开的工作区右键菜单状态。
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceContextMenuState {
    pub target: WorkspaceContextTarget,
    pub anchor: Point<Pixels>,
    pub items: Vec<WorkspaceContextMenuItem>,
}

/// 工作区文件操作弹窗类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceOperationKind {
    NewFile,
    NewFolder,
    Rename,
    Move,
    Delete,
}

/// 工作区文件操作弹窗状态（输入统一使用 `gmark-ui::text::TextInput`）。
pub struct WorkspaceOperationDialogState {
    pub kind: WorkspaceOperationKind,
    pub source_path: PathBuf,
    pub parent_dir: PathBuf,
    pub input: Entity<TextInput>,
    pub pending_move: Option<WorkspaceMovePlan>,
    pub pending_delete: Option<WorkspaceDeletePlan>,
    pub error: Option<String>,
    pub running: bool,
}

/// 与 `WorkspaceSidebarSlot` 共享的轻量元数据镜像，使无 `cx` 的会话持久化插槽方法可实时读取。
#[derive(Clone, Debug)]
pub(super) struct WorkspaceSlotMirror {
    pub(super) workspace_root: Option<PathBuf>,
    pub(super) sidebar_width: f32,
    pub(super) sidebar_open: bool,
}

impl Default for WorkspaceSlotMirror {
    fn default() -> Self {
        Self {
            workspace_root: None,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            sidebar_open: true,
        }
    }
}

/// Unified revision identity for every tree scan and lazy directory load.
///
/// A full scan bumps `scan_generation`; any in-flight lazy load carrying an older
/// revision is discarded on completion, preventing stale merges into a refreshed tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRevision {
    pub root_key: String,
    pub scan_generation: u64,
}

impl TreeRevision {
    /// Builds a revision for the given workspace root and scan generation.
    #[must_use]
    pub fn new(root: &Path, scan_generation: u64) -> Self {
        Self {
            root_key: path_identity_key(root),
            scan_generation,
        }
    }
}

/// 窗口级工作区侧栏视图实体。
pub type WorkspaceOpenFolderHandler = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

pub struct WorkspaceSidebarView {
    pub(super) focus_handle: FocusHandle,
    /// Scroll handle for the virtualized `uniform_list` file tree.
    pub(super) tree_scroll_handle: UniformListScrollHandle,
    pub(super) is_open: bool,
    pub(super) width: f32,
    pub(super) resize_drag: Option<(f32, f32)>,
    pub(super) slot_mirror: Arc<Mutex<WorkspaceSlotMirror>>,
    pub(super) active_tab: WorkspaceSidebarTab,
    pub(super) show_hidden_files: bool,
    pub(super) scan_truncated: bool,
    /// True when any lazy directory load reported truncation.
    pub(super) lazy_truncated: bool,
    pub(super) root: Option<PathBuf>,
    pub(super) file_tree: Option<WorkspaceTreeNode>,
    pub(super) all_files: Vec<PathBuf>,
    pub(super) scan_state: WorkspaceScanState,
    pub(super) scan_generation: u64,
    /// Unified revision carried by every full scan and lazy load.
    pub(super) tree_revision: TreeRevision,
    pub(super) scan_cancel: Option<Arc<AtomicBool>>,
    /// Cancel flag shared by all in-flight lazy loads; replaced on every full scan.
    pub(super) lazy_cancel: Option<Arc<AtomicBool>>,
    pub(super) scan_task: Option<Task<()>>,
    pub(super) expanded: HashSet<String>,
    pub(super) pinned_empty_directories: HashSet<PathBuf>,
    pub(super) selected_path: Option<PathBuf>,
    pub(super) focused_file_path: Option<PathBuf>,
    /// Target file path awaiting sequential ancestor materialization during reveal.
    pub(super) pending_reveal_target: Option<PathBuf>,
    /// Diagnostic: the row index last scrolled to by `reveal_active_file`.
    pub(super) last_revealed_row_index: Option<usize>,
    /// Localized drop-copy feedback notice: `(is_warning, message)`.
    pub(super) drop_copy_notice: Option<(bool, String)>,
    /// Generation counter for external drop-copy tasks; stale results are discarded.
    pub(super) drop_copy_generation: u64,
    pub(super) drop_copy_task: Option<Task<()>>,
    pub(super) search_panel: WorkspaceSearchPanelState,
    pub(super) context_menu: Option<WorkspaceContextMenuState>,
    pub(super) operation_dialog: Option<WorkspaceOperationDialogState>,
    pub(super) operation_generation: u64,
    pub(super) operation_task: Option<Task<()>>,
    pub(super) operation_error: Option<String>,
    pub(super) action_sink: Option<WorkspaceActionSink>,
    pub(super) on_open_folder: Option<WorkspaceOpenFolderHandler>,
    pub(super) trash_port: Arc<dyn WorkspaceTrashPort>,
    pub(super) workbench: Option<WeakEntity<Workbench>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WorkspaceAction> for WorkspaceSidebarView {}

impl Focusable for WorkspaceSidebarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl WorkspaceSidebarView {
    /// 创建默认工作区侧栏视图，全文搜索与替换输入框均由 `gmark-ui::text::TextInput` 承载。
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (search_panel, search_subs) = WorkspaceSearchPanelState::new(cx);

        Self {
            focus_handle: cx.focus_handle(),
            tree_scroll_handle: UniformListScrollHandle::new(),
            is_open: true,
            width: SIDEBAR_DEFAULT_WIDTH,
            resize_drag: None,
            slot_mirror: Arc::new(Mutex::new(WorkspaceSlotMirror::default())),
            active_tab: WorkspaceSidebarTab::Files,
            show_hidden_files: false,
            scan_truncated: false,
            lazy_truncated: false,
            root: None,
            file_tree: None,
            all_files: Vec::new(),
            scan_state: WorkspaceScanState::Idle,
            scan_generation: 0,
            tree_revision: TreeRevision::new(Path::new(""), 0),
            scan_cancel: None,
            lazy_cancel: None,
            scan_task: None,
            expanded: HashSet::new(),
            pinned_empty_directories: HashSet::new(),
            selected_path: None,
            focused_file_path: None,
            pending_reveal_target: None,
            last_revealed_row_index: None,
            drop_copy_notice: None,
            drop_copy_generation: 0,
            drop_copy_task: None,
            search_panel,
            context_menu: None,
            operation_dialog: None,
            operation_generation: 0,
            operation_task: None,
            operation_error: None,
            action_sink: None,
            on_open_folder: None,
            trash_port: Arc::new(UnconfiguredTrashPort),
            workbench: None,
            _subscriptions: search_subs,
        }
    }

    /// 注入向 `Workbench` 上报 `WorkspaceAction` 的异步回调。
    pub fn set_action_sink(&mut self, sink: WorkspaceActionSink) {
        self.action_sink = Some(sink);
    }

    /// 注入删除确认使用的回收站端口（生产注入平台适配器，测试注入隔离目录端口）。
    pub fn set_trash_port(&mut self, port: Arc<dyn WorkspaceTrashPort>) {
        self.trash_port = port;
    }

    /// 绑定所属 `Workbench` 弱引用，供删除前跨整棵 `PaneTree` 检查脏标签并与窗口级浮层栈保持互斥。
    ///
    /// 当 `Workbench` 打开任意模态弹窗或瞬态浮层（如命令面板、QuickOpen）时，自动收起侧栏上下文菜单，
    /// 避免侧栏右键菜单与窗口级浮层残留叠加。
    pub fn set_workbench(&mut self, workbench: WeakEntity<Workbench>, cx: &mut Context<Self>) {
        if let Some(wb) = workbench.upgrade() {
            let sub = cx.observe(&wb, |view, wb, cx| {
                let overlays = wb.read(cx).overlays();
                if (overlays.has_modal() || overlays.has_transient())
                    && view.context_menu.take().is_some()
                {
                    cx.notify();
                }
            });
            self._subscriptions.push(sub);
        }
        self.workbench = Some(workbench);
    }

    /// 设置工作区根目录并异步扫描文件树。
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let normalized = normalize_workspace_path(&root);
        self.root = Some(normalized.clone());
        self.sync_slot_mirror();
        self.selected_path = None;
        self.focused_file_path = None;
        self.expanded.clear();
        self.scan_truncated = false;
        self.lazy_truncated = false;
        self.pending_reveal_target = None;
        self.last_revealed_row_index = None;
        self.drop_copy_notice = None;
        self.context_menu = None;
        self.operation_dialog = None;
        self.operation_error = None;
        self.search_panel.reset_on_root_change();
        self.start_scan(normalized, cx);
    }

    /// 同步执行一次文件树扫描并刷新快照（适用于无头测试或显式刷新）。
    pub fn scan_root_sync(&mut self, root: PathBuf, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let normalized = normalize_workspace_path(&root);
        // Invalidate all in-flight lazy loads before applying the synchronous snapshot.
        self.cancel_all_lazy_loads();
        let options = self.scan_options();
        let cancelled = AtomicBool::new(false);
        let result = scan_workspace(&normalized, &options, &cancelled)?;
        self.scan_generation = self.scan_generation.wrapping_add(1);
        let generation = self.scan_generation;
        self.tree_revision = TreeRevision::new(&normalized, generation);
        self.apply_scan_result(result, generation);
        cx.notify();
        Ok(())
    }

    /// 启动后台文件树扫描；自动取消前一次未完成扫描并按代次丢弃迟到结果。
    ///
    /// 同时使所有进行中的惰性加载失效：新扫描 bump `scan_generation` 并替换
    /// `lazy_cancel`，任何携带旧 `TreeRevision` 的惰性结果完成时都会被立即丢弃。
    pub fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if let Some(prev) = self.scan_cancel.take() {
            prev.store(true, Ordering::Release);
        }
        // Cancel and invalidate ALL in-flight lazy loads on every full scan.
        self.cancel_all_lazy_loads();
        let generation = self.scan_generation.wrapping_add(1);
        self.scan_generation = generation;
        self.tree_revision = TreeRevision::new(&root, generation);
        // Fresh cancel flag for the next generation of lazy loads.
        self.lazy_cancel = Some(Arc::new(AtomicBool::new(false)));
        self.pending_reveal_target = None;
        self.last_revealed_row_index = None;
        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Some(Arc::clone(&cancel));
        self.scan_state = WorkspaceScanState::Scanning { generation };
        let options = self.scan_options();
        self.scan_task = Some(cx.spawn(async move |this, cx| {
            let scanned = cx
                .background_spawn(async move { scan_workspace(&root, &options, &cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.scan_generation != generation {
                    return;
                }
                view.scan_task = None;
                match scanned {
                    Ok(result) => {
                        view.apply_scan_result(result, generation);
                    }
                    Err(error) => {
                        view.scan_state = WorkspaceScanState::Failed {
                            generation,
                            error: error.to_string(),
                        };
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Cancels all in-flight lazy directory loads by signalling the shared cancel flag.
    fn cancel_all_lazy_loads(&mut self) {
        if let Some(cancel) = self.lazy_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    /// 切换工作区侧栏标签（文件树 / 全文搜索）。
    pub fn set_active_tab(&mut self, tab: WorkspaceSidebarTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.context_menu = None;
            cx.notify();
        }
    }

    /// 构造同步与后台扫描共用的选项，避免两个入口的 `.gitignore` 行为漂移。
    fn scan_options(&self) -> WorkspaceScanOptions {
        // 将展开的节点 ID（`file:{path}`）还原为目录路径，供惰性忽略目录判断。
        let expanded_paths: HashSet<PathBuf> = self
            .expanded
            .iter()
            .filter_map(|id| id.strip_prefix("file:"))
            .map(PathBuf::from)
            .collect();
        WorkspaceScanOptions {
            show_hidden_files: self.show_hidden_files,
            exclude_gitignored_from_file_index: true,
            pinned_empty_directories: self.pinned_empty_directories.iter().cloned().collect(),
            expanded_paths,
            ..WorkspaceScanOptions::default()
        }
    }

    /// 应用一次成功快照；同根重扫保留基于稳定路径 ID 的展开态与选中路径。
    fn apply_scan_result(&mut self, result: WorkspaceScanResult, generation: u64) {
        let same_root = self
            .root
            .as_deref()
            .is_some_and(|root| paths_match(root, &result.root));
        if !same_root {
            self.expanded.clear();
            self.selected_path = None;
            self.focused_file_path = None;
        }
        let root_id = result.tree.id.clone();
        self.root = Some(result.root);
        self.file_tree = Some(result.tree);
        self.all_files = result.all_files;
        self.scan_truncated = result.truncated;
        self.lazy_truncated = false;
        self.expanded.insert(root_id);
        self.scan_state = WorkspaceScanState::Ready { generation };
        self.sync_slot_mirror();
    }

    /// 切换是否显示隐藏文件并重新扫描当前工作区。
    pub fn set_show_hidden_files(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_hidden_files == show {
            return;
        }
        self.show_hidden_files = show;
        if let Some(root) = self.root.clone() {
            self.start_scan(root, cx);
        }
    }

    /// 返回当前快照是否因上限或局部读取失败而不完整（含惰性加载截断）。
    #[must_use]
    pub fn scan_truncated(&self) -> bool {
        self.scan_truncated || self.lazy_truncated
    }

    /// 返回最近一次 `reveal_active_file` 滚动定位的行索引（供 GPUI 测试确定性断言）。
    #[must_use]
    pub fn last_revealed_row_index(&self) -> Option<usize> {
        self.last_revealed_row_index
    }

    /// 返回当前是否有待顺序物化的揭示目标（供 GPUI 测试断言顺序加载状态）。
    #[must_use]
    pub fn has_pending_reveal_target(&self) -> bool {
        self.pending_reveal_target.is_some()
    }

    /// 返回当前树修订（供 GPUI 测试断言代次失效行为）。
    #[must_use]
    pub fn tree_revision(&self) -> &TreeRevision {
        &self.tree_revision
    }

    /// 返回当前外部拖放复制的本地化反馈通知（`(is_warning, message)`）。
    #[must_use]
    pub fn drop_copy_notice(&self) -> Option<&(bool, String)> {
        self.drop_copy_notice.as_ref()
    }

    /// 切换侧栏展开/收起状态。
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.is_open != open {
            self.is_open = open;
            self.sync_slot_mirror();
            cx.notify();
        }
    }

    /// 调整侧栏宽度并钳制在合理范围内。
    pub fn set_width(&mut self, width: f32, cx: &mut Context<Self>) {
        if width.is_finite() {
            self.width = width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
            self.sync_slot_mirror();
            cx.notify();
        }
    }

    #[must_use]
    pub fn workspace_root(&self) -> Option<PathBuf> {
        self.root.clone()
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.is_open
    }

    #[must_use]
    pub fn width(&self) -> f32 {
        self.width
    }

    #[must_use]
    pub fn active_tab(&self) -> WorkspaceSidebarTab {
        self.active_tab
    }

    #[must_use]
    pub fn scan_state(&self) -> &WorkspaceScanState {
        &self.scan_state
    }

    #[must_use]
    pub fn file_tree(&self) -> Option<&WorkspaceTreeNode> {
        self.file_tree.as_ref()
    }

    #[must_use]
    pub fn selected_path(&self) -> Option<&Path> {
        self.selected_path.as_deref()
    }

    #[must_use]
    pub fn context_menu(&self) -> Option<&WorkspaceContextMenuState> {
        self.context_menu.as_ref()
    }

    #[must_use]
    pub fn operation_dialog(&self) -> Option<&WorkspaceOperationDialogState> {
        self.operation_dialog.as_ref()
    }

    #[must_use]
    pub fn operation_error(&self) -> Option<&str> {
        self.operation_error.as_deref()
    }

    /// 折叠除根节点外的所有文件夹，保持选中项可见，刷新可见行并通知。
    pub fn collapse_all_folders(&mut self, cx: &mut Context<Self>) {
        let root_id = self.file_tree.as_ref().map(|tree| tree.id.clone());
        self.expanded.retain(|id| Some(id) == root_id.as_ref());
        if let Some(root_id) = root_id {
            self.expanded.insert(root_id);
        }
        cx.notify();
    }

    /// 返回当前是否存在可定位的活动文件（焦点文件位于工作区根内）。
    #[must_use]
    pub fn has_revealable_active_file(&self) -> bool {
        let (Some(root), Some(focused)) = (self.root.as_deref(), self.focused_file_path.as_deref())
        else {
            return false;
        };
        path_is_within(focused, root) && !paths_match(focused, root)
    }

    /// 展开活动文件的所有祖先目录（含惰性加载被忽略的祖先），选中目标文件行并滚动定位。
    ///
    /// 采用顺序祖先物化队列：每次只加载最浅的一个未加载祖先，完成合并后自动推进到
    /// 下一个，直到目标文件行物化；随后选中目标并滚动虚拟列表到对应行。
    /// 返回是否成功触发定位流程。
    pub fn reveal_active_file(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.has_revealable_active_file() {
            return false;
        }
        let Some(focused) = self.focused_file_path.clone() else {
            return false;
        };
        self.expand_ancestors(&focused);
        self.pending_reveal_target = Some(focused);
        self.advance_pending_reveal(cx);
        cx.notify();
        true
    }

    /// 推进顺序祖先物化队列：找到最浅的未加载祖先并启动单个惰性加载；
    /// 若目标行已物化则选中并滚动到该行。
    fn advance_pending_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.pending_reveal_target.clone() else {
            return;
        };
        let Some(root) = self.root.clone() else {
            self.pending_reveal_target = None;
            return;
        };
        let Some(tree) = self.file_tree.clone() else {
            self.pending_reveal_target = None;
            return;
        };

        // Collect ancestors from shallowest to deepest (excluding the root itself).
        let mut ancestors: Vec<PathBuf> = Vec::new();
        let mut current = target.parent();
        while let Some(dir) = current {
            if paths_match(dir, &root) {
                break;
            }
            ancestors.push(dir.to_path_buf());
            current = dir.parent();
        }
        ancestors.reverse();

        // Find the shallowest ancestor whose node is not yet loaded.
        for dir in &ancestors {
            if let Some(node) = find_node_by_path(&tree, dir)
                && node.is_directory()
                && !node.children_loaded
            {
                // Expand it and spawn ONE lazy load under the current TreeRevision.
                self.expanded.insert(file_node_id(dir));
                self.spawn_lazy_load_for_dir(dir, node.ignored, cx);
                cx.notify();
                return;
            }
        }

        // All ancestors are loaded — check if the target row is now materialized.
        self.try_finalize_reveal(&target, cx);
    }

    /// 若目标行已在可见行中物化，则选中它并滚动虚拟列表到该行索引。
    fn try_finalize_reveal(&mut self, target: &Path, cx: &mut Context<Self>) {
        let rows = self.visible_rows(cx);
        if let Some(idx) = rows.iter().position(|row| {
            match &row.kind {
                WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => {
                    paths_match(p, target)
                }
            }
        }) {
            self.selected_path = Some(target.to_path_buf());
            self.last_revealed_row_index = Some(idx);
            self.tree_scroll_handle
                .scroll_to_item(idx, ScrollStrategy::Center);
            self.pending_reveal_target = None;
            cx.notify();
        }
        // If the target row is not yet materialized, the pending target stays set;
        // the next lazy-load completion will call `advance_pending_reveal` again.
    }

    /// 为指定目录启动后台惰性加载，携带当前 `TreeRevision`；完成后合并子节点并推进揭示队列。
    pub(super) fn spawn_lazy_load_for_dir(
        &mut self,
        dir: &Path,
        parent_ignored: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let revision = self.tree_revision.clone();
        // Ensure a fresh cancel flag exists for this generation of lazy loads.
        let cancel = Arc::clone(
            self.lazy_cancel
                .get_or_insert_with(|| Arc::new(AtomicBool::new(false))),
        );
        let options = self.scan_options();
        let dir_path = dir.to_path_buf();
        let dir_path_clone = dir_path.clone();
        cx.spawn(async move |this, cx| {
            let scanned = cx
                .background_spawn(async move {
                    scan_single_directory_children(
                        &root,
                        &dir_path,
                        &options,
                        parent_ignored,
                        &cancel,
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                // Drop immediately if the revision no longer matches (stale result).
                if view.tree_revision != revision {
                    return;
                }
                match scanned {
                    Ok((children, truncated)) => {
                        if truncated {
                            view.lazy_truncated = true;
                        }
                        view.merge_lazy_children(&dir_path_clone, children);
                        // Advance the sequential reveal queue after merging.
                        view.advance_pending_reveal(cx);
                    }
                    Err(_) => {
                        // On failure, clear the pending reveal to avoid infinite retry loops.
                        view.pending_reveal_target = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 将惰性加载的子节点合并到树中对应目录节点。
    fn merge_lazy_children(&mut self, dir: &Path, children: Vec<WorkspaceTreeNode>) {
        let Some(tree) = self.file_tree.as_mut() else {
            return;
        };
        if let Some(node) = find_node_by_path_mut(tree, dir) {
            node.children = children;
            node.children_loaded = true;
            node.has_children = !node.children.is_empty();
            sort_workspace_tree(node);
        }
    }

    /// 在工作区根目录触发新建文件弹窗。
    pub fn trigger_new_file_in_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.open_text_operation_dialog(
            WorkspaceOperationKind::NewFile,
            root.clone(),
            root,
            String::new(),
            window,
            cx,
        );
    }

    /// 在工作区根目录触发新建文件夹弹窗。
    pub fn trigger_new_folder_in_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.open_text_operation_dialog(
            WorkspaceOperationKind::NewFolder,
            root.clone(),
            root,
            String::new(),
            window,
            cx,
        );
    }

    /// 触发文件树刷新（复用现有后台扫描流程）。
    pub fn trigger_refresh_tree(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            self.start_scan(root, cx);
        }
    }


}

/// 按路径在树中查找节点（不可变）。
fn find_node_by_path<'a>(
    node: &'a WorkspaceTreeNode,
    target: &Path,
) -> Option<&'a WorkspaceTreeNode> {
    if paths_match(node.path(), target) {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node_by_path(child, target))
}

/// 按路径在树中查找节点（可变）。
fn find_node_by_path_mut<'a>(
    node: &'a mut WorkspaceTreeNode,
    target: &Path,
) -> Option<&'a mut WorkspaceTreeNode> {
    if paths_match(node.path(), target) {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| find_node_by_path_mut(child, target))
}
