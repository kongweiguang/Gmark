// @author kongweiguang

//! Core state and background scan management of the workspace sidebar GPUI view `WorkspaceSidebarView`.
//!
//! Tree navigation/search dispatch and slot adaptation live in `view_nav.rs`, the context menu in `context_menu.rs`,
//! and asynchronous file-operation dialogs in `view_ops.rs`.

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

/// Sidebar main tab: file tree or workspace full-text search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceSidebarTab {
    #[default]
    Files,
    Search,
}

/// Workspace context menu target: explicitly isolates blank area from concrete nodes at the type level, preventing blank areas from reusing a stale file target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceContextTarget {
    /// Blank area of the file tree: only root-level operations are allowed, and any historical file selection is cleared.
    BlankArea { workspace_root: PathBuf },
    /// A concrete directory node.
    Directory(PathBuf),
    /// A concrete file node.
    File(PathBuf),
}

impl WorkspaceContextTarget {
    /// Returns the disk path of the context target (blank area returns the workspace root).
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::BlankArea { workspace_root } => workspace_root.as_path(),
            Self::Directory(path) | Self::File(path) => path.as_path(),
        }
    }

    /// Returns whether this context target is a blank area.
    #[must_use]
    pub const fn is_blank_area(&self) -> bool {
        matches!(self, Self::BlankArea { .. })
    }
}

/// Executable action types of the workspace context menu.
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

/// State of the currently open workspace context menu.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceContextMenuState {
    pub target: WorkspaceContextTarget,
    pub anchor: Point<Pixels>,
    pub items: Vec<WorkspaceContextMenuItem>,
}

/// Workspace file-operation dialog types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceOperationKind {
    NewFile,
    NewFolder,
    Rename,
    Move,
    Delete,
}

/// Workspace file-operation dialog state (input uniformly uses `gmark-ui::text::TextInput`).
pub struct WorkspaceOperationDialogState {
    pub kind: WorkspaceOperationKind,
    pub source_path: PathBuf,
    pub parent_dir: PathBuf,
    pub input: Entity<TextInput>,
    pub pending_delete: Option<WorkspaceDeletePlan>,
    pub error: Option<String>,
    pub running: bool,
    /// True only while a background disk mutation (create, rename/move, confirmed trash deletion) is executing, preventing cancellation from losing the reconciliation task.
    pub executing: bool,
}

/// Lightweight metadata mirror shared with `WorkspaceSidebarSlot`, allowing session-persistence slot methods without `cx` to read live values.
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

/// Window-level workspace sidebar view entity.
pub type WorkspaceOpenFolderHandler = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

pub struct WorkspaceSidebarView {
    pub(super) focus_handle: FocusHandle,
    /// Scroll handle for the virtualized `uniform_list` file tree.
    pub(super) tree_scroll_handle: UniformListScrollHandle,
    pub(super) is_open: bool,
    /// The user's persisted preferred width; the effective render width never writes back to this field.
    pub(super) width: f32,
    /// Effective render width injected by the host `Workbench` for the current frame; affects drawing only, never written to the persisted mirror.
    pub(super) render_width_override: Cell<Option<f32>>,
    pub(super) slot_mirror: Arc<Mutex<WorkspaceSlotMirror>>,
    pub(super) active_tab: WorkspaceSidebarTab,
    pub(super) show_hidden_files: bool,
    /// Visibility/search policy revision; bumped on every `show_hidden_files` toggle to invalidate stale search results and replace plans.
    pub(super) visibility_policy_revision: u64,
    pub(super) compact_folders: bool,
    pub(super) scan_max_entries: usize,
    /// Whether any visible expanded row is a directory whose own direct children were truncated; computed once in `rebuild_visible_rows` to keep `scan_truncated` O(1).
    pub(super) has_visible_truncated_dir: bool,
    /// IDs of directory nodes whose own direct children were actually truncated or unreadable (unified source for full scans and lazy loads).
    pub(super) truncated_dir_ids: HashSet<String>,
    /// Map from parent directory identity key to mutation generation; invalidates and reloads stale lazy-load results after concurrent create/delete.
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
    /// The revision most recently applied to tree state; updated only in `apply_scan_result`, ensuring lazy results never merge across generations.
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
    /// Creates the default workspace sidebar view; full-text search and replace inputs are both hosted by `gmark-ui::text::TextInput`.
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

    /// Injects the async callback that reports `WorkspaceAction`s to the `Workbench`.
    pub fn set_action_sink(&mut self, sink: WorkspaceActionSink) {
        self.action_sink = Some(sink);
    }

    /// Injects the trash port used for delete confirmation (production injects the platform adapter, tests inject an isolated-directory port).
    pub fn set_trash_port(&mut self, port: Arc<dyn WorkspaceTrashPort>) {
        self.trash_port = port;
    }

    /// Binds a weak reference to the owning `Workbench`, used to check dirty tabs across the whole `PaneTree` before deletion and to stay mutually exclusive with the window-level overlay stack.
    ///
    /// When the `Workbench` opens any modal dialog or transient overlay (e.g. command palette, QuickOpen), the sidebar context menu is automatically dismissed,
    /// avoiding overlap between the sidebar context menu and leftover window-level overlays.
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

    /// Sets the workspace root and scans the file tree asynchronously; switching roots synchronously and atomically clears the old workspace state.
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let normalized = normalize_workspace_path(&root);
        let same_root = self
            .root
            .as_deref()
            .is_some_and(|current| path_identity_eq(current, &normalized));
        if !same_root {
            // Old workspace rows must never continue to be displayed or routed before or after the new scan completes.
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

    /// Synchronously runs one file-tree scan and refreshes the snapshot (suitable for headless tests or explicit refresh).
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

    /// Starts a background file-tree scan; automatically cancels any unfinished previous scan and discards late results by generation.
    ///
    /// Also invalidates all in-flight lazy loads: the new scan bumps `scan_generation` and replaces
    /// `lazy_cancel`, so any lazy result carrying an old `TreeRevision` is discarded immediately on completion.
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
                            // A successful disk mutation happened during the full scan: never overwrite the incremental tree with a stale snapshot;
                            // instead keep the current tree and coalesce into one replacement rescan.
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

    /// Switches the workspace sidebar tab (file tree / full-text search).
    pub fn set_active_tab(&mut self, tab: WorkspaceSidebarTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.context_menu = None;
            cx.notify();
        }
    }

    /// Builds the options shared by synchronous and background scans, avoiding `.gitignore` behavior drift between the two entry points.
    pub(super) fn scan_options(&self) -> WorkspaceScanOptions {
        // Restores expanded node IDs (`file:{path}`) back to directory paths for lazy ignored-directory checks.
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

    /// Applies one successful snapshot; same-root rescans preserve expansion state and selection based on stable path IDs.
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

    /// Adjusts the maximum entry count per scan (at least 1), used for tuning on large repositories and boundary regression tests.
    pub fn set_scan_max_entries(&mut self, max_entries: usize) {
        self.scan_max_entries = max_entries.max(1);
    }

    /// Toggles whether hidden files are shown: bumps the policy revision, immediately invalidates stale search/replace plans, and rescans the current workspace.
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

    /// Returns whether compact folding of single-child directories is currently enabled.
    #[must_use]
    pub fn compact_folders(&self) -> bool {
        self.compact_folders
    }

    /// Toggles compact folding of single-child directories, rebuilding only the visible-row projection without rescanning the disk.
    ///
    /// If the previously selected deep path is no longer in a visible row after the toggle, falls back along the ancestor chain to the nearest visible directory (root path as last resort).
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

    /// Returns whether any currently visible expanded directory had its own direct children actually truncated due to limits or read failure.
    #[must_use]
    pub fn scan_truncated(&self) -> bool {
        self.has_visible_truncated_dir
    }

    /// Returns the row index last scrolled to by `reveal_active_file` (for deterministic assertions in GPUI tests).
    #[must_use]
    pub fn last_revealed_row_index(&self) -> Option<usize> {
        self.last_revealed_row_index
    }

    /// Returns whether there is a reveal target pending sequential materialization (for GPUI tests to assert sequential loading state).
    #[must_use]
    pub fn has_pending_reveal_target(&self) -> bool {
        self.pending_reveal_target.is_some()
    }

    /// Returns the current tree revision (for GPUI tests to assert generation-invalidation behavior).
    #[must_use]
    pub fn tree_revision(&self) -> &TreeRevision {
        &self.tree_revision
    }

    /// Returns the file index revision; lets consumers like link completion do an O(1) skip on ordinary UI notifications.
    #[must_use]
    pub fn file_index_revision(&self) -> u64 {
        self.file_index_revision
    }

    /// Returns the current external drop-copy localized feedback notice (`(is_warning, message)`).
    #[must_use]
    pub fn drop_copy_notice(&self) -> Option<&(bool, String)> {
        self.drop_copy_notice.as_ref()
    }

    /// Dismisses the external drop-copy feedback bar.
    pub fn dismiss_drop_copy_notice(&mut self, cx: &mut Context<Self>) {
        if self.drop_copy_notice.take().is_some() {
            cx.notify();
        }
    }

    /// Dismisses the sidebar operation error feedback bar.
    pub fn dismiss_operation_error(&mut self, cx: &mut Context<Self>) {
        if self.operation_error.take().is_some() {
            cx.notify();
        }
    }

    /// Toggles the sidebar expanded/collapsed state.
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.is_open != open {
            self.is_open = open;
            self.sync_slot_mirror();
            cx.notify();
        }
    }

    /// Adjusts the sidebar preferred width: invalid input (NaN/Inf) keeps the existing width, valid values are clamped to the shared minimum and storage maximum,
    /// and clears the temporary override width injected by the host last frame so it never masks the latest preference update.
    pub fn set_width(&mut self, width: f32, cx: &mut Context<Self>) {
        if let Some(clamped) = sanitize_runtime_width_update(width, WORKSPACE_SIDEBAR_MIN_WIDTH) {
            self.width = clamped;
            self.render_width_override.set(None);
            self.sync_slot_mirror();
            cx.notify();
        }
    }

    /// Records the effective render width allocated by the host for this frame; non-finite or negative values fall back to the preferred width.
    pub(super) fn set_render_width_override(&self, width: Option<f32>) {
        self.render_width_override.set(
            width
                .filter(|width| width.is_finite() && *width >= 0.0)
                .map(|width| {
                    width.min(crate::workbench::sidebar_layout::SIDEBAR_WIDTH_STORAGE_MAX)
                }),
        );
    }

    /// Returns the actual drawing width for this frame: host-injected effective width wins, standalone test rendering falls back to the preferred width.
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

    /// Triggers the new-file dialog in the workspace root.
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

    /// Triggers the new-folder dialog in the workspace root.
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

    /// Triggers a file-tree refresh (reusing the existing background scan flow).
    pub fn trigger_refresh_tree(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            self.start_scan(root, cx);
        }
    }
}
