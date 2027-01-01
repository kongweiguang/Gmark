// @author kongweiguang

//! 工作区侧栏 GPUI 视图 `WorkspaceSidebarView` 的核心状态与后台扫描管理。
//!
//! 树导航/搜索调度与插槽适配在 `view_nav.rs`，上下文菜单在 `context_menu.rs`，
//! 异步文件操作弹窗在 `view_ops.rs`。

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use gmark_ui::text::TextInput;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Point, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, prelude::*,
};

use crate::workbench::Workbench;
use crate::workbench::sidebar_layout::{
    WORKSPACE_SIDEBAR_DEFAULT_WIDTH, WORKSPACE_SIDEBAR_MIN_WIDTH, sanitize_runtime_width_update,
};

use super::file_ops::{UnconfiguredTrashPort, WorkspaceDeletePlan, WorkspaceTrashPort};
use super::paths::{file_node_id, normalize_workspace_path, path_identity_eq, path_identity_key};
use super::routing::{WorkspaceAction, WorkspaceActionSink};
use super::tree::{
    VisibleTreeRow, WORKSPACE_SCAN_MAX_ENTRIES, WorkspaceScanOptions, WorkspaceScanResult,
    WorkspaceScanState, WorkspaceTreeNode, scan_workspace,
};
use super::view_lazy::find_node_by_path;
use super::view_search::WorkspaceSearchPanelState;
use super::watcher::WorkspaceFsWatcher;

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
    pub pending_delete: Option<WorkspaceDeletePlan>,
    pub error: Option<String>,
    pub running: bool,
    /// 仅在后台落盘变更（新建、重命名/移动、已确认回收站删除）执行期间为真，阻止取消丢失对账任务。
    pub executing: bool,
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
            sidebar_width: WORKSPACE_SIDEBAR_DEFAULT_WIDTH,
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
    /// 用户偏好的持久化宽度；有效渲染宽度不会回写此字段。
    pub(super) width: f32,
    /// 宿主 `Workbench` 本帧注入的有效渲染宽度；仅影响绘制，不写入持久化镜像。
    pub(super) render_width_override: Cell<Option<f32>>,
    pub(super) slot_mirror: Arc<Mutex<WorkspaceSlotMirror>>,
    pub(super) active_tab: WorkspaceSidebarTab,
    pub(super) show_hidden_files: bool,
    /// 可见性/搜索策略修订号；每次切换 `show_hidden_files` 递增以失效旧搜索结果与替换计划。
    pub(super) visibility_policy_revision: u64,
    pub(super) compact_folders: bool,
    pub(super) scan_max_entries: usize,
    /// 可见展开行中是否存在自身直接子项被截断的目录；在 `rebuild_visible_rows` 一次计算保持 `scan_truncated` O(1)。
    pub(super) has_visible_truncated_dir: bool,
    /// 自身直接子项确实被截断或不可读的目录节点 ID 集合（全量扫描与惰性加载统一来源）。
    pub(super) truncated_dir_ids: HashSet<String>,
    /// 父目录身份键到变更代次的映射；并发创建/删除后使旧惰性加载结果失效并重载。
    pub(super) dir_mutation_versions: HashMap<String, u64>,
    /// Normalized path keys of directories currently running an in-flight lazy load.
    pub(super) loading_dirs: HashSet<String>,
    /// Bounded FIFO/priority queue for pending lazy directory loads (`(dir_path, parent_ignored)`).
    pub(super) lazy_load_queue: VecDeque<(PathBuf, bool)>,
    /// Monotonic revision bumped on every successful disk mutation in the current root.
    pub(super) workspace_mutation_revision: u64,
    /// Monotonic revision bumped whenever `all_files` changes (scan, lazy merge, create, delete).
    pub(super) file_index_revision: u64,
    pub(super) root: Option<PathBuf>,
    pub(super) file_tree: Option<WorkspaceTreeNode>,
    /// Cached flattened rows rebuilt only on tree/expansion changes for O(1) virtualized rendering.
    pub(super) cached_visible_rows: Arc<Vec<VisibleTreeRow>>,
    pub(super) all_files: Vec<PathBuf>,
    pub(super) scan_state: WorkspaceScanState,
    pub(super) scan_generation: u64,
    /// Unified revision carried by every full scan and lazy load.
    pub(super) tree_revision: TreeRevision,
    /// 最近一次真正应用到树状态的修订；仅在 `apply_scan_result` 更新，用于确保惰性结果不跨代合并。
    pub(super) applied_revision: TreeRevision,
    pub(super) scan_cancel: Option<Arc<AtomicBool>>,
    /// Cancel flag shared by all in-flight lazy loads; replaced on every full scan.
    pub(super) lazy_cancel: Option<Arc<AtomicBool>>,
    pub(super) scan_task: Option<Task<()>>,
    /// Debounced filesystem watcher keeping the tree synced with external disk changes (BUG-045).
    pub(super) fs_watcher: Option<WorkspaceFsWatcher>,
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
            width: WORKSPACE_SIDEBAR_DEFAULT_WIDTH,
            render_width_override: Cell::new(None),
            slot_mirror: Arc::new(Mutex::new(WorkspaceSlotMirror::default())),
            active_tab: WorkspaceSidebarTab::Files,
            show_hidden_files: true,
            visibility_policy_revision: 0,
            compact_folders: true,
            scan_max_entries: WORKSPACE_SCAN_MAX_ENTRIES,
            has_visible_truncated_dir: false,
            truncated_dir_ids: HashSet::new(),
            dir_mutation_versions: HashMap::new(),
            loading_dirs: HashSet::new(),
            lazy_load_queue: VecDeque::new(),
            workspace_mutation_revision: 0,
            file_index_revision: 0,
            root: None,
            file_tree: None,
            cached_visible_rows: Arc::new(Vec::new()),
            all_files: Vec::new(),
            scan_state: WorkspaceScanState::Idle,
            scan_generation: 0,
            tree_revision: TreeRevision::new(Path::new(""), 0),
            applied_revision: TreeRevision::new(Path::new(""), 0),
            scan_cancel: None,
            lazy_cancel: None,
            scan_task: None,
            fs_watcher: None,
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

    /// 设置工作区根目录并异步扫描文件树；切换根目录时同步原子清空旧工作区状态。
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let normalized = normalize_workspace_path(&root);
        let same_root = self
            .root
            .as_deref()
            .is_some_and(|current| path_identity_eq(current, &normalized));
        if !same_root {
            // 新扫描完成前后都不得继续显示或路由旧工作区行。
            self.file_tree = None;
            self.all_files.clear();
            self.file_index_revision = self.file_index_revision.wrapping_add(1);
            self.workspace_mutation_revision = 0;
            self.pinned_empty_directories.clear();
            self.cached_visible_rows = Arc::new(Vec::new());
            self.has_visible_truncated_dir = false;
            self.tree_scroll_handle = UniformListScrollHandle::new();
            self.operation_generation = self.operation_generation.wrapping_add(1);
            self.drop_copy_generation = self.drop_copy_generation.wrapping_add(1);
            self.operation_task = None;
            self.drop_copy_task = None;
        }
        self.root = Some(normalized.clone());
        self.sync_slot_mirror();
        self.selected_path = None;
        self.focused_file_path = None;
        self.expanded.clear();
        self.truncated_dir_ids.clear();
        self.loading_dirs.clear();
        self.lazy_load_queue.clear();
        self.dir_mutation_versions.clear();
        self.pending_reveal_target = None;
        self.rebuild_visible_rows();
        self.last_revealed_row_index = None;
        self.drop_copy_notice = None;
        self.context_menu = None;
        self.operation_dialog = None;
        self.operation_error = None;
        self.search_panel.reset_on_root_change();
        self.ensure_fs_watcher(&normalized, cx);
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
        self.apply_scan_result(result, generation, cx);
        cx.notify();
        Ok(())
    }

    /// 启动后台文件树扫描；自动取消前一次未完成扫描并按代次丢弃迟到结果。
    ///
    /// 同时使所有进行中的惰性加载失效：新扫描 bump `scan_generation` 并替换
    /// `lazy_cancel`，任何携带旧 `TreeRevision` 的惰性结果完成时都会被立即丢弃。
    pub fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let root = normalize_workspace_path(&root);
        if let Some(prev) = self.scan_cancel.take() {
            prev.store(true, Ordering::Release);
        }
        // Cancel and invalidate ALL in-flight lazy loads on every full scan.
        self.cancel_all_lazy_loads();
        let generation = self.scan_generation.wrapping_add(1);
        self.scan_generation = generation;
        self.tree_revision = TreeRevision::new(&root, generation);
        let start_mutation_revision = self.workspace_mutation_revision;
        let origin_root_key = path_identity_key(&root);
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
                        let same_root = view.root.as_deref().map(path_identity_key).as_deref()
                            == Some(origin_root_key.as_str());
                        if same_root && view.workspace_mutation_revision != start_mutation_revision
                        {
                            // 全量扫描期间发生了成功的磁盘变更：绝不用过期快照覆盖增量树，
                            // 改为保留当前树并合并触发一次替代重扫。
                            if let Some(current_root) = view.root.clone() {
                                view.start_scan(current_root, cx);
                            }
                            return;
                        }
                        view.apply_scan_result(result, generation, cx);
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

    /// Cancels all in-flight lazy directory loads and clears pending queue entries.
    fn cancel_all_lazy_loads(&mut self) {
        if let Some(cancel) = self.lazy_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.loading_dirs.clear();
        self.lazy_load_queue.clear();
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
    pub(super) fn scan_options(&self) -> WorkspaceScanOptions {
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
            max_entries: self.scan_max_entries,
            pinned_empty_directories: self.pinned_empty_directories.iter().cloned().collect(),
            expanded_paths,
            ..WorkspaceScanOptions::default()
        }
    }

    /// 应用一次成功快照；同根重扫保留基于稳定路径 ID 的展开态与选中路径。
    fn apply_scan_result(
        &mut self,
        result: WorkspaceScanResult,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let same_root = self
            .root
            .as_deref()
            .is_some_and(|root| path_identity_eq(root, &result.root));
        if !same_root {
            self.fs_watcher = None;
            self.expanded.clear();
            self.selected_path = None;
            self.focused_file_path = None;
            self.pinned_empty_directories.clear();
            self.pending_reveal_target = None;
            self.last_revealed_row_index = None;
            self.operation_generation = self.operation_generation.wrapping_add(1);
            self.drop_copy_generation = self.drop_copy_generation.wrapping_add(1);
            self.operation_task = None;
            self.drop_copy_task = None;
        }
        let root_id = result.tree.id.clone();
        let applied_revision = TreeRevision::new(&result.root, generation);
        let truncated_dirs = result.truncated_dirs;
        self.root = Some(result.root);
        self.file_tree = Some(result.tree);
        self.all_files = result.all_files;
        self.truncated_dir_ids.clear();
        for dir in &truncated_dirs {
            let node_id = self
                .file_tree
                .as_ref()
                .and_then(|tree| find_node_by_path(tree, dir))
                .map(|node| node.id.clone())
                .unwrap_or_else(|| file_node_id(dir));
            self.truncated_dir_ids.insert(node_id);
        }
        self.loading_dirs.clear();
        self.retain_pending_lazy_loads_after_scan(same_root);
        self.dir_mutation_versions.clear();
        self.file_index_revision = self.file_index_revision.wrapping_add(1);
        self.expanded.insert(root_id);
        self.applied_revision = applied_revision;
        self.scan_state = WorkspaceScanState::Ready { generation };
        self.rebuild_visible_rows();
        self.sync_slot_mirror();
        self.reconcile_expanded_unloaded_dirs(cx);
        self.advance_pending_reveal(cx);
    }

    /// 调整单次扫描最大条目数上限（至少 1），供大仓库调优与边界回归测试使用。
    pub fn set_scan_max_entries(&mut self, max_entries: usize) {
        self.scan_max_entries = max_entries.max(1);
    }

    /// 切换是否显示隐藏文件：递增策略修订号、立即失效旧搜索/替换计划并重扫当前工作区。
    pub fn set_show_hidden_files(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_hidden_files == show {
            return;
        }
        self.show_hidden_files = show;
        if let Some(watcher) = self.fs_watcher.as_ref() {
            watcher.set_show_hidden_files(show);
        }
        self.visibility_policy_revision = self.visibility_policy_revision.wrapping_add(1);
        self.invalidate_search_on_visibility_change(cx);
        if let Some(root) = self.root.clone() {
            self.start_scan(root, cx);
        }
    }

    /// 返回当前是否启用单子目录紧凑折叠显示。
    #[must_use]
    pub fn compact_folders(&self) -> bool {
        self.compact_folders
    }

    /// 切换单子目录紧凑折叠显示，仅重建可见行投影而无需重新扫描磁盘。
    ///
    /// 若切换后原先选中的深层路径不再处于可见行中，则沿祖先链回退到最近的可见目录（兜底根路径）。
    pub fn set_compact_folders(&mut self, compact: bool, cx: &mut Context<Self>) {
        if self.compact_folders == compact {
            return;
        }
        self.compact_folders = compact;
        self.rebuild_visible_rows();
        if let Some(selected) = self.selected_path.clone()
            && self.selected_row_index().is_none()
        {
            let fallback = selected
                .ancestors()
                .find(|ancestor| {
                    self.cached_visible_rows
                        .iter()
                        .any(|row| row.contains_path(ancestor))
                })
                .map(Path::to_path_buf)
                .or_else(|| self.root.clone());
            self.selected_path = fallback;
        }
        cx.notify();
    }

    /// 返回当前是否存在可见展开目录，其自身直接子项确实因上限或读取失败而被截断。
    #[must_use]
    pub fn scan_truncated(&self) -> bool {
        self.has_visible_truncated_dir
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

    /// 返回文件索引修订号；供链接补全等消费者在普通 UI 通知时执行 O(1) 跳过。
    #[must_use]
    pub fn file_index_revision(&self) -> u64 {
        self.file_index_revision
    }

    /// 返回当前外部拖放复制的本地化反馈通知（`(is_warning, message)`）。
    #[must_use]
    pub fn drop_copy_notice(&self) -> Option<&(bool, String)> {
        self.drop_copy_notice.as_ref()
    }

    /// 关闭外部拖放复制反馈条。
    pub fn dismiss_drop_copy_notice(&mut self, cx: &mut Context<Self>) {
        if self.drop_copy_notice.take().is_some() {
            cx.notify();
        }
    }

    /// 关闭侧栏操作错误反馈条。
    pub fn dismiss_operation_error(&mut self, cx: &mut Context<Self>) {
        if self.operation_error.take().is_some() {
            cx.notify();
        }
    }

    /// 切换侧栏展开/收起状态。
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.is_open != open {
            self.is_open = open;
            self.sync_slot_mirror();
            cx.notify();
        }
    }

    /// 调整侧栏偏好宽度：非法输入（NaN/Inf）保留既有宽度，合法值按共享最小值与存储上限钳制，
    /// 并清除上一帧宿主注入的临时覆盖宽度以免遮蔽最新偏好更新。
    pub fn set_width(&mut self, width: f32, cx: &mut Context<Self>) {
        if let Some(clamped) = sanitize_runtime_width_update(width, WORKSPACE_SIDEBAR_MIN_WIDTH) {
            self.width = clamped;
            self.render_width_override.set(None);
            self.sync_slot_mirror();
            cx.notify();
        }
    }

    /// 记录宿主本帧分配的有效渲染宽度；非有限或负值回退到偏好宽度。
    pub(super) fn set_render_width_override(&self, width: Option<f32>) {
        self.render_width_override.set(
            width
                .filter(|width| width.is_finite() && *width >= 0.0)
                .map(|width| {
                    width.min(crate::workbench::sidebar_layout::SIDEBAR_WIDTH_STORAGE_MAX)
                }),
        );
    }

    /// 返回本帧实际绘制宽度：宿主注入有效宽度优先，独立测试渲染回退到偏好宽度。
    #[must_use]
    pub(super) fn effective_render_width(&self) -> f32 {
        self.render_width_override
            .get()
            .unwrap_or(self.width)
            .clamp(
                0.0,
                crate::workbench::sidebar_layout::SIDEBAR_WIDTH_STORAGE_MAX,
            )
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
