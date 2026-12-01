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

use gmark_ui::text::{TextInput, TextInputEvent, TextInputOptions};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Point, ScrollHandle,
    Subscription, Task, WeakEntity, Window, prelude::*,
};

use crate::i18n::current_i18n;
use crate::workbench::Workbench;

use super::file_ops::{
    UnconfiguredTrashPort, WorkspaceDeletePlan, WorkspaceMovePlan, WorkspaceTrashPort,
};
use super::paths::normalize_workspace_path;
use super::routing::{WorkspaceAction, WorkspaceActionSink};
use super::search::{WorkspaceSearchMatch, WorkspaceSearchOptions};
use super::tree::{WorkspaceScanOptions, WorkspaceScanState, WorkspaceTreeNode, scan_workspace};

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

/// 窗口级工作区侧栏视图实体。
pub type WorkspaceOpenFolderHandler = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

pub struct WorkspaceSidebarView {
    pub(super) focus_handle: FocusHandle,
    pub(super) scroll_handle: ScrollHandle,
    pub(super) is_open: bool,
    pub(super) width: f32,
    pub(super) slot_mirror: Arc<Mutex<WorkspaceSlotMirror>>,
    pub(super) active_tab: WorkspaceSidebarTab,
    pub(super) show_hidden_files: bool,
    pub(super) root: Option<PathBuf>,
    pub(super) file_tree: Option<WorkspaceTreeNode>,
    pub(super) all_files: Vec<PathBuf>,
    pub(super) scan_state: WorkspaceScanState,
    pub(super) scan_generation: u64,
    pub(super) scan_cancel: Option<Arc<AtomicBool>>,
    pub(super) scan_task: Option<Task<()>>,
    pub(super) expanded: HashSet<String>,
    pub(super) pinned_empty_directories: HashSet<PathBuf>,
    pub(super) selected_path: Option<PathBuf>,
    pub(super) focused_file_path: Option<PathBuf>,
    pub(super) filter_input: Entity<TextInput>,
    pub(super) search_input: Entity<TextInput>,
    pub(super) search_options: WorkspaceSearchOptions,
    pub(super) search_results: Vec<WorkspaceSearchMatch>,
    pub(super) search_error: Option<String>,
    pub(super) search_running: bool,
    pub(super) search_generation: u64,
    pub(super) search_cancel: Option<Arc<AtomicBool>>,
    pub(super) search_task: Option<Task<()>>,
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
    /// 创建默认工作区侧栏视图，过滤与搜索框均由 `gmark-ui::text::TextInput` 承载。
    pub fn new(cx: &mut Context<Self>) -> Self {
        let strings = current_i18n(cx);
        let filter_placeholder: gpui::SharedString = strings.quick_open_prompt.clone().into();
        let search_placeholder: gpui::SharedString = strings.workspace_search_prompt.clone().into();
        let filter_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: filter_placeholder,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_slot(super::render_dialogs::search_input_prefix_slot(), cx);
            input
        });
        let search_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: search_placeholder,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_slot(super::render_dialogs::search_input_prefix_slot(), cx);
            input
        });

        let filter_sub = cx.subscribe(&filter_input, |_this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed(_)) {
                cx.notify();
            }
        });
        let search_sub =
            cx.subscribe(
                &search_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(query) | TextInputEvent::Submitted(query) => {
                        this.start_search(query.to_string(), cx);
                    }
                    TextInputEvent::Cancelled => {
                        this.cancel_search(cx);
                    }
                    _ => {}
                },
            );

        Self {
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            is_open: true,
            width: SIDEBAR_DEFAULT_WIDTH,
            slot_mirror: Arc::new(Mutex::new(WorkspaceSlotMirror::default())),
            active_tab: WorkspaceSidebarTab::Files,
            show_hidden_files: false,
            root: None,
            file_tree: None,
            all_files: Vec::new(),
            scan_state: WorkspaceScanState::Idle,
            scan_generation: 0,
            scan_cancel: None,
            scan_task: None,
            expanded: HashSet::new(),
            pinned_empty_directories: HashSet::new(),
            selected_path: None,
            focused_file_path: None,
            filter_input,
            search_input,
            search_options: WorkspaceSearchOptions::default(),
            search_results: Vec::new(),
            search_error: None,
            search_running: false,
            search_generation: 0,
            search_cancel: None,
            search_task: None,
            context_menu: None,
            operation_dialog: None,
            operation_generation: 0,
            operation_task: None,
            operation_error: None,
            action_sink: None,
            on_open_folder: None,
            trash_port: Arc::new(UnconfiguredTrashPort),
            workbench: None,
            _subscriptions: vec![filter_sub, search_sub],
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
        self.context_menu = None;
        self.operation_dialog = None;
        self.operation_error = None;
        self.start_scan(normalized, cx);
    }

    /// 同步执行一次文件树扫描并刷新快照（适用于无头测试或显式刷新）。
    pub fn scan_root_sync(&mut self, root: PathBuf, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let normalized = normalize_workspace_path(&root);
        let options = WorkspaceScanOptions {
            show_hidden_files: self.show_hidden_files,
            pinned_empty_directories: self.pinned_empty_directories.iter().cloned().collect(),
            ..WorkspaceScanOptions::default()
        };
        let cancelled = AtomicBool::new(false);
        let result = scan_workspace(&normalized, &options, &cancelled)?;
        self.scan_generation = self.scan_generation.wrapping_add(1);
        let root_id = result.tree.id.clone();
        self.root = Some(result.root);
        self.file_tree = Some(result.tree);
        self.all_files = result.all_files;
        self.expanded.insert(root_id);
        self.scan_state = WorkspaceScanState::Ready {
            generation: self.scan_generation,
        };
        self.sync_slot_mirror();
        cx.notify();
        Ok(())
    }

    /// 启动后台文件树扫描；自动取消前一次未完成扫描并按代次丢弃迟到结果。
    pub fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if let Some(prev) = self.scan_cancel.take() {
            prev.store(true, Ordering::Release);
        }
        let generation = self.scan_generation.wrapping_add(1);
        self.scan_generation = generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Some(Arc::clone(&cancel));
        self.scan_state = WorkspaceScanState::Scanning { generation };
        let options = WorkspaceScanOptions {
            show_hidden_files: self.show_hidden_files,
            pinned_empty_directories: self.pinned_empty_directories.iter().cloned().collect(),
            ..WorkspaceScanOptions::default()
        };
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
                        let root_id = result.tree.id.clone();
                        view.root = Some(result.root);
                        view.file_tree = Some(result.tree);
                        view.all_files = result.all_files;
                        view.expanded.insert(root_id);
                        view.scan_state = WorkspaceScanState::Ready { generation };
                        view.sync_slot_mirror();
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

    /// 切换工作区侧栏标签（文件树 / 全文搜索）。
    pub fn set_active_tab(&mut self, tab: WorkspaceSidebarTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.context_menu = None;
            cx.notify();
        }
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

    #[must_use]
    pub fn filter_input(&self) -> &Entity<TextInput> {
        &self.filter_input
    }

    #[must_use]
    pub fn search_input(&self) -> &Entity<TextInput> {
        &self.search_input
    }

    #[must_use]
    pub fn search_results(&self) -> &[WorkspaceSearchMatch] {
        &self.search_results
    }

    #[must_use]
    pub fn search_error(&self) -> Option<&str> {
        self.search_error.as_deref()
    }

    #[must_use]
    pub fn is_search_running(&self) -> bool {
        self.search_running
    }
}
