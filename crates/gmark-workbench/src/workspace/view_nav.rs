// @author kongweiguang

//! Tree navigation, full-text search task dispatch, and the `WorkspaceSidebarSlot` adapter for `WorkspaceSidebarView`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::{AnyElement, App, Context, Entity, ScrollStrategy, Window, prelude::*};

use crate::i18n::{current_i18n, is_chinese_strings};

use super::drop_copy::{
    copy_external_paths_to_workspace_dir, format_drop_copy_notice, resolve_drop_target_dir,
};
use super::file_ops::has_dirty_affected_pane_tabs;
use super::paths::{file_node_id, normalize_workspace_path, path_identity_eq, path_identity_key};
use super::routing::WorkspaceAction;
use super::tree::{
    FlattenTreeOptions, VisibleTreeRow, WorkspaceTreeKind, flatten_visible_rows_with_options,
};
use super::view::{WorkspaceOpenFolderHandler, WorkspaceSidebarView, WorkspaceSlotMirror};
use super::view_lazy::find_node_by_path;
use super::{WorkbenchWorkspaceSlot, WorkspaceSlotSnapshot};

impl WorkspaceSidebarView {
    /// Registers the host callback for the empty-workspace "Open Folder" primary action button.
    pub fn set_on_open_folder(&mut self, callback: WorkspaceOpenFolderHandler) {
        self.on_open_folder = Some(callback);
    }

    /// Triggers the "Open Folder" host flow.
    pub fn trigger_open_folder(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(callback) = self.on_open_folder.as_ref() else {
            return false;
        };
        callback(window, cx);
        true
    }

    /// Returns a slice of all scanned disk file paths in the current workspace (reused by `[[` link completion, etc.).
    #[must_use]
    pub fn all_files(&self) -> &[PathBuf] {
        &self.all_files
    }

    /// Writes the already-normalized focused path; clears the stale pending reveal target when the path identity changes.
    fn assign_focused_file_path(&mut self, normalized: Option<PathBuf>) {
        let changed = match (self.focused_file_path.as_deref(), normalized.as_deref()) {
            (Some(current), Some(next)) => !path_identity_eq(current, next),
            (None, None) => false,
            _ => true,
        };
        self.focused_file_path = normalized;
        if changed {
            self.pending_reveal_target = None;
        }
    }

    /// Sets the current focused file path with zero filesystem I/O; use `normalize_workspace_path` only when the caller needs normalization.
    ///
    /// Host wiring should use `set_focused_file_path_with_context` so state changes refresh the Locate button immediately.
    pub fn set_focused_file_path(&mut self, path: Option<PathBuf>) {
        self.assign_focused_file_path(path);
    }

    /// Sets the current focused file path, notifying the view and clearing the pending reveal target only when the path identity changes.
    ///
    /// Uses the zero-I/O `path_identity_eq` comparison throughout, avoiding `fs::canonicalize` on the UI thread
    /// from high-frequency workbench notifications (e.g. zoom dragging).
    pub fn set_focused_file_path_with_context(
        &mut self,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let changed = match (self.focused_file_path.as_deref(), path.as_deref()) {
            (Some(current), Some(next)) => !path_identity_eq(current, next),
            (None, None) => false,
            _ => true,
        };
        if !changed {
            return;
        }
        self.assign_focused_file_path(path);
        cx.notify();
    }

    /// Rebuilds the flattened visible-row cache and computes the visible truncation state in one pass; call after every change to the tree/expansion/truncation/compact-folding sets.
    pub(super) fn rebuild_visible_rows(&mut self) {
        let options = FlattenTreeOptions {
            compact_folders: self.compact_folders,
            truncated_dir_ids: Some(&self.truncated_dir_ids),
        };
        let rows = self
            .file_tree
            .as_ref()
            .map(|root| {
                flatten_visible_rows_with_options(
                    std::slice::from_ref(root),
                    &self.expanded,
                    false,
                    &options,
                )
            })
            .unwrap_or_default();
        self.has_visible_truncated_dir = rows
            .iter()
            .any(|row| row.expanded && self.truncated_dir_ids.contains(&row.id));
        self.cached_visible_rows = Arc::new(rows);
        self.sync_watcher_filter_state();
    }

    /// Returns the visible file-tree rows under the current expansion state (cloned from cache, avoiding repeated whole-tree traversal).
    #[must_use]
    pub fn visible_rows(&self, _cx: &App) -> Vec<VisibleTreeRow> {
        self.cached_visible_rows.as_ref().clone()
    }

    /// Returns the cached visible-row slice as a zero-copy `Arc`, used by `uniform_list` and hot-path navigation.
    #[must_use]
    pub(super) fn cached_visible_rows(&self) -> Arc<Vec<VisibleTreeRow>> {
        Arc::clone(&self.cached_visible_rows)
    }

    /// Toggles a directory node's expanded/collapsed state; compact rows synchronously write or remove the IDs of the entire single-child directory chain,
    /// ensuring ancestor expansion state stays consistent when the chain is later split or compact mode is turned off.
    pub fn toggle_directory(&mut self, node_id: &str, cx: &mut Context<Self>) {
        let (tail_id, chain_ids) = self
            .cached_visible_rows
            .iter()
            .find(|row| row.contains_id(node_id))
            .map(|row| {
                let ids = if row.is_compact() {
                    row.compact_segments
                        .iter()
                        .map(|seg| seg.id.clone())
                        .collect::<Vec<_>>()
                } else {
                    vec![row.id.clone()]
                };
                (row.id.clone(), ids)
            })
            .unwrap_or_else(|| (node_id.to_owned(), vec![node_id.to_owned()]));
        let was_expanded = chain_ids.iter().all(|id| self.expanded.contains(id));
        if was_expanded {
            for id in &chain_ids {
                self.expanded.remove(id);
            }
            self.expanded.remove(node_id);
        } else {
            for id in &chain_ids {
                self.expanded.insert(id.clone());
            }
        }
        self.rebuild_visible_rows();
        if was_expanded {
            if self.selected_path.is_some()
                && self.selected_row_index().is_none()
                && let Some(path) = self
                    .file_tree
                    .as_ref()
                    .and_then(|tree| find_node_by_id(tree, &tail_id))
                    .map(|node| node.path().to_path_buf())
            {
                self.selected_path = Some(path);
            }
        } else {
            // When transitioning from collapsed to expanded with unloaded children, trigger the background lazy load.
            self.maybe_lazy_load_directory(&tail_id, cx);
        }
        cx.notify();
    }

    /// Clicking a directory segment in a compact folder row: selects that segment's path and expands or collapses the whole directory chain in one action.
    pub fn activate_compact_segment(
        &mut self,
        row: &VisibleTreeRow,
        segment_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        self.selected_path = Some(segment_path);
        self.toggle_directory(&row.id, cx);
    }

    /// If the node is a not-yet-loaded lazy directory, starts a background load of its direct children (without cloning the whole file tree).
    fn maybe_lazy_load_directory(&mut self, node_id: &str, cx: &mut Context<Self>) {
        let target = self.file_tree.as_ref().and_then(|tree| {
            let node = find_node_by_id(tree, node_id)?;
            (node.is_directory() && !node.children_loaded)
                .then(|| (node.path().to_path_buf(), node.ignored))
        });
        if let Some((path, ignored)) = target {
            self.spawn_lazy_load_for_dir(&path, ignored, cx);
        }
    }

    /// Selects and activates the given file-tree row: directories toggle expansion, files uniformly emit `WorkspaceAction::OpenPath`.
    pub fn activate_row(
        &mut self,
        row: &VisibleTreeRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        match &row.kind {
            WorkspaceTreeKind::Directory(path) => {
                self.selected_path = Some(path.clone());
                self.toggle_directory(&row.id, cx);
            }
            WorkspaceTreeKind::File(path) => {
                self.selected_path = Some(path.clone());
                self.emit_action(
                    WorkspaceAction::OpenPath {
                        path: path.clone(),
                        target_pane: None,
                    },
                    window,
                    cx,
                );
                cx.notify();
            }
        }
    }

    /// Handles keyboard Enter: files uniformly emit `WorkspaceAction::OpenPath`,
    /// directories close the context menu and toggle expansion, while preserving the current selected path (avoiding clobbering intermediate-segment selection on compact chains).
    pub fn activate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.selected_path.as_ref().and_then(|sel| {
            self.cached_visible_rows
                .iter()
                .find(|row| row.contains_path(sel))
                .cloned()
        });
        if let Some(row) = target {
            match &row.kind {
                WorkspaceTreeKind::Directory(_) => {
                    self.context_menu = None;
                    self.toggle_directory(&row.id, cx);
                }
                WorkspaceTreeKind::File(_) => {
                    self.activate_row(&row, window, cx);
                }
            }
        }
    }

    /// Moves the file-tree selection up/down via keyboard and scrolls the virtual list to keep it visible.
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = &self.cached_visible_rows;
        if rows.is_empty() {
            return;
        }
        let current = self
            .selected_path
            .as_ref()
            .and_then(|sel| rows.iter().position(|row| row.contains_path(sel)));
        let next = match current {
            Some(idx) => {
                let raw = idx as isize + delta;
                raw.clamp(0, rows.len().saturating_sub(1) as isize) as usize
            }
            None => 0,
        };
        let path = match &rows[next].kind {
            WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => p.clone(),
        };
        self.selected_path = Some(path);
        self.tree_scroll_handle
            .scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Handles external drag-and-drop: files are still opened as documents via the existing route; directories are safely copied into the workspace root when one exists,
    /// and routed through the "Open Folder" host callback when no root exists — never silently discarded.
    pub fn handle_external_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let mut files = Vec::new();
        let mut directories = Vec::new();
        for path in paths {
            if path.is_dir() {
                directories.push(path);
            } else {
                files.push(path);
            }
        }
        // Files go through the existing open route, staying consistent with the Workbench single-flight open behavior.
        if !files.is_empty() {
            self.emit_action(
                WorkspaceAction::OpenDroppedPaths {
                    paths: files,
                    target_pane: None,
                },
                window,
                cx,
            );
        }
        // Directories: safely copied into the workspace root when one exists; mounted directly as the workspace root when rootless.
        if !directories.is_empty() {
            if let Some(root) = self.root.clone() {
                self.handle_external_drop_into_target(directories, root, cx);
            } else if let Some(first_dir) = directories.into_iter().next() {
                self.set_root(first_dir, cx);
                self.set_open(true, cx);
                self.set_active_tab(super::view::WorkspaceSidebarTab::Files, cx);
            }
        }
    }

    /// Asynchronously copies externally dropped paths into the given target directory, then refreshes the tree, selects the first copied item, and shows localized feedback.
    ///
    /// Copying goes through the workspace boundary validation entry; tasks bind to the root identity at initiation, so late results after a root switch never pollute the new workspace.
    pub fn handle_external_drop_into_target(
        &mut self,
        paths: Vec<PathBuf>,
        target_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let origin_root_key = path_identity_key(&root);
        let generation = self.drop_copy_generation.wrapping_add(1);
        self.drop_copy_generation = generation;
        let target_dir_clone = target_dir.clone();
        self.drop_copy_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    copy_external_paths_to_workspace_dir(&root, &paths, &target_dir)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.drop_copy_generation != generation {
                    return;
                }
                view.drop_copy_task = None;
                if view.root.as_deref().map(path_identity_key).as_deref()
                    != Some(origin_root_key.as_str())
                {
                    return;
                }
                let strings = current_i18n(cx);
                let chinese = is_chinese_strings(&strings);
                match result {
                    Ok(report) => {
                        // Surface localized copy/rename/skip/failure feedback.
                        view.drop_copy_notice = format_drop_copy_notice(&report, chinese);
                        if !report.copied.is_empty() {
                            view.workspace_mutation_revision =
                                view.workspace_mutation_revision.wrapping_add(1);
                        }
                        // Expands the target directory and selects the first copied item.
                        let target_id = file_node_id(&target_dir_clone);
                        view.expanded.insert(target_id);
                        if let Some(first) = report.copied.first() {
                            let normalized = normalize_workspace_path(first);
                            view.selected_path = Some(normalized.clone());
                            view.expand_ancestors(&normalized);
                        } else {
                            view.rebuild_visible_rows();
                        }
                        // Refreshes the file tree to reflect the newly copied files.
                        if let Some(root) = view.root.clone() {
                            view.start_scan(root, cx);
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        let message = if chinese {
                            format!("复制失败：{error}")
                        } else {
                            format!("Copy failed: {error}")
                        };
                        view.drop_copy_notice = Some((true, message));
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    /// Resolves the target directory from the hovered row and performs the external drop copy.
    pub fn handle_external_drop_on_row(
        &mut self,
        paths: Vec<PathBuf>,
        row_path: Option<&Path>,
        row_is_dir: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let target_dir = resolve_drop_target_dir(&root, row_path, row_is_dir);
        self.handle_external_drop_into_target(paths, target_dir, cx);
    }

    pub(super) fn sync_slot_mirror(&self) {
        if let Ok(mut mirror) = self.slot_mirror.lock() {
            mirror.workspace_root = self.root.clone();
            mirror.sidebar_width = self.width;
            mirror.sidebar_open = self.is_open;
        }
    }

    pub(super) fn emit_action(
        &self,
        action: WorkspaceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(action.clone());
        if let Some(sink) = &self.action_sink {
            sink(action, window, cx);
        }
    }

    pub(super) fn has_dirty_tabs_for_path(&self, target: &Path, cx: &App) -> bool {
        self.workbench
            .as_ref()
            .and_then(|weak| weak.upgrade())
            .is_some_and(|wb| has_dirty_affected_pane_tabs(wb.read(cx).pane_tree(), target, cx))
    }

    pub(super) fn workbench_has_modal(&self, cx: &App) -> bool {
        self.workbench
            .as_ref()
            .and_then(|weak| weak.upgrade())
            .is_some_and(|wb| wb.read(cx).overlays().has_modal())
    }

    /// Normalizes ancestor paths and prefers reusing existing tree node IDs, avoiding expansion ID mismatches caused by Windows case differences.
    pub(super) fn expand_ancestors(&mut self, path: &Path) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let normalized = normalize_workspace_path(path);
        let mut current = normalized.parent();
        while let Some(dir) = current {
            let node_id = self
                .file_tree
                .as_ref()
                .and_then(|tree| find_node_by_path(tree, dir))
                .map(|node| node.id.clone())
                .unwrap_or_else(|| file_node_id(dir));
            self.expanded.insert(node_id);
            if path_identity_eq(dir, &root) {
                break;
            }
            current = dir.parent();
        }
        self.rebuild_visible_rows();
    }

    /// Keyboard Left: collapses an expanded directory first; otherwise moves the selection to the parent directory row and scrolls to the nearest visible position.
    pub(super) fn collapse_or_select_parent(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_row_index() else {
            return;
        };
        let row = self.cached_visible_rows[idx].clone();
        if matches!(row.kind, WorkspaceTreeKind::Directory(_)) && row.expanded {
            self.toggle_directory(&row.id, cx);
            return;
        }
        let Some(parent_id) = row.parent_id else {
            return;
        };
        let Some(parent_idx) = self
            .cached_visible_rows
            .iter()
            .position(|candidate| candidate.id == parent_id)
        else {
            return;
        };
        let parent_path = match &self.cached_visible_rows[parent_idx].kind {
            WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => p.clone(),
        };
        self.selected_path = Some(parent_path);
        self.tree_scroll_handle
            .scroll_to_item(parent_idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Keyboard Right: expands a collapsed directory first; for an expanded directory, if the next visible row is its first child, selects it and scrolls it into view.
    pub(super) fn expand_or_select_first_child(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_row_index() else {
            return;
        };
        let row = self.cached_visible_rows[idx].clone();
        if !matches!(row.kind, WorkspaceTreeKind::Directory(_)) {
            return;
        }
        if row.has_children && !row.expanded {
            self.toggle_directory(&row.id, cx);
            return;
        }
        if !row.expanded {
            return;
        }
        let Some(child_idx) = self.cached_visible_rows.get(idx + 1).and_then(|next| {
            (next.parent_id.as_deref() == Some(row.id.as_str())).then_some(idx + 1)
        }) else {
            return;
        };
        let child_path = match &self.cached_visible_rows[child_idx].kind {
            WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => p.clone(),
        };
        self.selected_path = Some(child_path);
        self.tree_scroll_handle
            .scroll_to_item(child_idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Keyboard Home/End: selects the first or last visible row and scrolls the virtual list to the nearest visible position.
    pub(super) fn select_edge(&mut self, first: bool, cx: &mut Context<Self>) {
        if self.cached_visible_rows.is_empty() {
            return;
        }
        let idx = if first {
            0
        } else {
            self.cached_visible_rows.len() - 1
        };
        let path = match &self.cached_visible_rows[idx].kind {
            WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => p.clone(),
        };
        self.selected_path = Some(path);
        self.tree_scroll_handle
            .scroll_to_item(idx, ScrollStrategy::Nearest);
        cx.notify();
    }
}

/// Finds a node in the tree by node ID.
fn find_node_by_id<'a>(
    node: &'a super::tree::WorkspaceTreeNode,
    id: &str,
) -> Option<&'a super::tree::WorkspaceTreeNode> {
    if node.id == id {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node_by_id(child, id))
}

/// Standard slot implementation bridging `Entity<WorkspaceSidebarView>` to `Workbench::set_workspace_slot`.
#[derive(Clone)]
pub struct WorkspaceSidebarSlot {
    view: Entity<WorkspaceSidebarView>,
    mirror: Arc<Mutex<WorkspaceSlotMirror>>,
}

impl WorkspaceSidebarSlot {
    /// Creates a sidebar slot from an already-constructed `WorkspaceSidebarView` and shares the metadata mirror.
    #[must_use]
    pub fn new(view: Entity<WorkspaceSidebarView>, cx: &App) -> Self {
        let mirror = Arc::clone(&view.read(cx).slot_mirror);
        Self { view, mirror }
    }

    /// Returns the underlying sidebar view handle.
    #[must_use]
    pub fn view(&self) -> &Entity<WorkspaceSidebarView> {
        &self.view
    }

    /// Injects the effective width before a single-frame render and reuses the existing focus sync logic; never modifies the persisted preferred width.
    fn render_sidebar_at_width(
        &self,
        snapshot: &WorkspaceSlotSnapshot,
        effective_width: Option<f32>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let is_open = self.view.read(cx).is_open();
        if !is_open {
            return None;
        }
        let focused_changed = {
            let view = self.view.read(cx);
            view.set_render_width_override(effective_width);
            match (
                view.focused_file_path.as_deref(),
                snapshot.focused_file_path.as_deref(),
            ) {
                (Some(current), Some(next)) => !path_identity_eq(current, next),
                (None, None) => false,
                _ => true,
            }
        };
        if focused_changed {
            let next_focused = snapshot.focused_file_path.clone();
            self.view.update(cx, |view, _cx| {
                view.set_focused_file_path(next_focused);
            });
        }
        Some(self.view.clone().into_any_element())
    }
}

impl WorkbenchWorkspaceSlot for WorkspaceSidebarSlot {
    fn workspace_root(&self) -> Option<PathBuf> {
        self.mirror
            .lock()
            .ok()
            .and_then(|mirror| mirror.workspace_root.clone())
    }

    fn render_sidebar(
        &self,
        snapshot: &WorkspaceSlotSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_sidebar_at_width(snapshot, None, window, cx)
    }

    fn render_sidebar_with_width(
        &self,
        snapshot: &WorkspaceSlotSnapshot,
        effective_width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_sidebar_at_width(snapshot, Some(effective_width), window, cx)
    }

    fn sidebar_width(&self) -> Option<f32> {
        self.mirror.lock().ok().map(|mirror| mirror.sidebar_width)
    }

    /// Writes the preferred width from the `Workbench`'s unified drag/double-click reset into the underlying view and syncs the persisted mirror.
    fn set_sidebar_width(&mut self, width: f32, cx: &mut App) {
        self.view.update(cx, |view, cx| view.set_width(width, cx));
    }

    fn sidebar_open(&self) -> Option<bool> {
        self.mirror.lock().ok().map(|mirror| mirror.sidebar_open)
    }

    /// Excludes search and operation-input focus while allowing file-tree code navigation.
    fn code_reading_focus_handle(&self, cx: &App) -> Option<gpui::FocusHandle> {
        let view = self.view.read(cx);
        (view.active_tab == super::view::WorkspaceSidebarTab::Files
            && view.operation_dialog.is_none())
        .then(|| view.focus_handle.clone())
    }
}
