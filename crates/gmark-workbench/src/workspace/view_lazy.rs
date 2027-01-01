// @author kongweiguang

//! Lazy directory loading, sequential ancestor reveal, and collapse-all logic for `WorkspaceSidebarView`.
//!
//! Key invariants:
//! - Every full scan refreshes the `TreeRevision` and replaces the shared cancel flag; late lazy results from older generations are discarded outright;
//! - Lazy loads are keyed to `applied_revision`; they do not start while a scan is in flight, and reconciliation backfills them after the scan is applied;
//! - In-flight lazy loads for the same directory are deduplicated via `loading_dirs`; parent directory create/delete generation changes discard stale results and reload;
//! - On failure the expansion state of the currently unloaded directory is rolled back, and reveal is only terminated when the reveal target lies inside that subtree.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

use gpui::{Context, ScrollStrategy, prelude::*};

use super::paths::{file_node_id, path_identity_eq, path_identity_is_within, path_identity_key};
use super::tree::{
    WorkspaceTreeKind, WorkspaceTreeNode, scan_single_directory_children, sort_workspace_tree,
};
use super::view::WorkspaceSidebarView;

/// Upper bound on concurrent lazy directory loads, preventing one expansion of multiple large directories from saturating background tasks.
pub(super) const MAX_CONCURRENT_LAZY_LOADS: usize = 4;

impl WorkspaceSidebarView {
    /// Collapses all folders except the root node; if the selection becomes hidden, moves it to the root path, rebuilds visible rows, and notifies.
    pub fn collapse_all_folders(&mut self, cx: &mut Context<Self>) {
        let root_id = self.file_tree.as_ref().map(|tree| tree.id.clone());
        self.expanded.retain(|id| Some(id) == root_id.as_ref());
        if let Some(root_id) = root_id {
            self.expanded.insert(root_id);
        }
        self.rebuild_visible_rows();
        if self.selected_path.is_some() && self.selected_row_index().is_none() {
            self.selected_path = self.root.clone();
        }
        cx.notify();
    }

    /// Returns whether there is currently a revealable active file (the focused file is inside the workspace root and is not the root itself).
    #[must_use]
    pub fn has_revealable_active_file(&self) -> bool {
        let (Some(root), Some(focused)) = (self.root.as_deref(), self.focused_file_path.as_deref())
        else {
            return false;
        };
        path_identity_is_within(focused, root) && !path_identity_eq(focused, root)
    }

    /// Expands all ancestor directories of the active file (including lazy-loading ancestors of ignored or deferred directories), selects the target file row, and scrolls it into view.
    ///
    /// Uses a sequential ancestor materialization queue: only the shallowest unloaded ancestor is loaded at a time, and after each merge completes it automatically advances to
    /// the next, until the target file row materializes; then the target is selected and the virtual list scrolls to the corresponding row.
    /// Returns whether the reveal flow was successfully triggered.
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

    /// Advances the sequential ancestor materialization queue: finds the shallowest unloaded ancestor and starts a single lazy load;
    /// once all ancestors are loaded, enters the finalization check; a missing or hidden target also clears the pending reveal state.
    pub(super) fn advance_pending_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.pending_reveal_target.clone() else {
            return;
        };
        let Some(root) = self.root.clone() else {
            self.pending_reveal_target = None;
            return;
        };
        if self.file_tree.is_none() {
            // While a full scan is in flight (e.g. right after switching roots), keep the reveal target and advance after apply_scan_result (BUG-038).
            if self.applied_revision == self.tree_revision {
                self.pending_reveal_target = None;
            }
            return;
        }

        // Collects ancestors from shallowest to deepest (excluding the workspace root itself).
        let mut ancestors: Vec<PathBuf> = Vec::new();
        let mut current = target.parent();
        while let Some(dir) = current {
            if path_identity_eq(dir, &root) {
                break;
            }
            ancestors.push(dir.to_path_buf());
            current = dir.parent();
        }
        ancestors.reverse();

        // Finds the shallowest not-yet-loaded directory node without cloning the whole tree.
        let next_unloaded = self.file_tree.as_ref().and_then(|tree| {
            ancestors.iter().find_map(|dir| {
                let node = find_node_by_path(tree, dir)?;
                (node.is_directory() && !node.children_loaded).then(|| (dir.clone(), node.ignored))
            })
        });
        if let Some((dir, ignored)) = next_unloaded {
            let node_id = self
                .file_tree
                .as_ref()
                .and_then(|tree| find_node_by_path(tree, &dir))
                .map(|node| node.id.clone())
                .unwrap_or_else(|| file_node_id(&dir));
            self.expanded.insert(node_id);
            self.rebuild_visible_rows();
            self.enqueue_lazy_load(&dir, ignored, true, cx);
            cx.notify();
            return;
        }

        // While a full scan is in flight, reveal must not terminate early; wait for the new snapshot to be applied before continuing or backfilling ancestors (BUG-038).
        if self.applied_revision != self.tree_revision {
            return;
        }
        // All available ancestors are loaded; enter a definitive terminal state whether or not the target exists.
        self.try_finalize_reveal(&target, cx);
    }

    /// If the target row has materialized in the visible rows, selects it and scrolls to that row index; the pending reveal target is cleared either way.
    fn try_finalize_reveal(&mut self, target: &Path, cx: &mut Context<Self>) {
        self.pending_reveal_target = None;
        if let Some(idx) = self
            .cached_visible_rows
            .iter()
            .position(|row| row.contains_path(target))
        {
            let row_path = row_target_path(&self.cached_visible_rows[idx], target);
            self.selected_path = Some(row_path);
            self.last_revealed_row_index = Some(idx);
            self.tree_scroll_handle
                .scroll_to_item(idx, ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// Adds a directory to the unified bounded lazy-load queue; when `high_priority` is true it is inserted at the front (e.g. Locate Reveal).
    ///
    /// If a full scan is still in flight (`applied_revision != tree_revision`), the request is still enqueued with its priority preserved,
    /// and replayed uniformly by `drain_lazy_load_queue` / `reconcile_expanded_unloaded_dirs` after the scan is applied (BUG-038).
    pub(super) fn enqueue_lazy_load(
        &mut self,
        dir: &Path,
        parent_ignored: bool,
        high_priority: bool,
        cx: &mut Context<Self>,
    ) {
        let dir_key = path_identity_key(dir);
        if self.loading_dirs.contains(&dir_key) {
            return;
        }
        if let Some(pos) = self
            .lazy_load_queue
            .iter()
            .position(|(queued, _)| path_identity_key(queued) == dir_key)
        {
            if high_priority
                && pos > 0
                && let Some(entry) = self.lazy_load_queue.remove(pos)
            {
                self.lazy_load_queue.push_front(entry);
            }
            return;
        }
        if high_priority {
            self.lazy_load_queue
                .push_front((dir.to_path_buf(), parent_ignored));
        } else {
            self.lazy_load_queue
                .push_back((dir.to_path_buf(), parent_ignored));
        }
        if self.applied_revision == self.tree_revision {
            self.drain_lazy_load_queue(cx);
        }
    }

    /// Continuously starts background load tasks from the unified queue within the `MAX_CONCURRENT_LAZY_LOADS` limit.
    pub(super) fn drain_lazy_load_queue(&mut self, cx: &mut Context<Self>) {
        if self.applied_revision != self.tree_revision {
            return;
        }
        while self.loading_dirs.len() < MAX_CONCURRENT_LAZY_LOADS {
            let Some((dir, parent_ignored)) = self.lazy_load_queue.pop_front() else {
                break;
            };
            self.start_lazy_load_task(&dir, parent_ignored, cx);
        }
    }

    /// Starts a background lazy load for the given directory (throttled through the unified queue), carrying the applied revision and directory mutation generation.
    pub(super) fn spawn_lazy_load_for_dir(
        &mut self,
        dir: &Path,
        parent_ignored: bool,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_lazy_load(dir, parent_ignored, false, cx);
    }

    /// Actually dispatches a single background lazy-load task; callers must ensure concurrency stays below `MAX_CONCURRENT_LAZY_LOADS`.
    fn start_lazy_load_task(&mut self, dir: &Path, parent_ignored: bool, cx: &mut Context<Self>) {
        // Lazy loads never start while a full scan is in flight; after the scan is applied, reconcile backfills them uniformly under the new applied_revision.
        if self.applied_revision != self.tree_revision {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let dir_key = path_identity_key(dir);
        if !self.loading_dirs.insert(dir_key.clone()) {
            return;
        }
        let revision = self.applied_revision.clone();
        let expected_version = self
            .dir_mutation_versions
            .get(&dir_key)
            .copied()
            .unwrap_or(0);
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
            let _ =
                this.update(cx, |view, cx| {
                    if view.applied_revision != revision || view.tree_revision != revision {
                        return;
                    }
                    view.loading_dirs.remove(&dir_key);
                    let dir_id = view
                        .file_tree
                        .as_ref()
                        .and_then(|tree| find_node_by_path(tree, &dir_path_clone))
                        .map(|node| node.id.clone())
                        .unwrap_or_else(|| file_node_id(&dir_path_clone));
                    let current_version = view
                        .dir_mutation_versions
                        .get(&dir_key)
                        .copied()
                        .unwrap_or(0);
                    if current_version != expected_version {
                        // A create/delete happened in the parent directory during loading: discard the stale children and reload from the latest state to avoid resurrecting deleted entries.
                        view.rebuild_visible_rows();
                        // Skip reloading when the user has already collapsed the directory, avoiding wasted background I/O.
                        if view.expanded.contains(&dir_id) {
                            view.enqueue_lazy_load(&dir_path_clone, parent_ignored, false, cx);
                        }
                        view.drain_lazy_load_queue(cx);
                        view.reconcile_expanded_unloaded_dirs(cx);
                        cx.notify();
                        return;
                    }
                    match scanned {
                        Ok((children, truncated)) => {
                            if truncated {
                                view.truncated_dir_ids.insert(dir_id);
                            } else {
                                view.truncated_dir_ids.remove(&dir_id);
                            }
                            view.merge_lazy_children(&dir_path_clone, children);
                            view.drain_lazy_load_queue(cx);
                            view.reconcile_expanded_unloaded_dirs(cx);
                            view.advance_pending_reveal(cx);
                        }
                        Err(_) => {
                            view.expanded.remove(&dir_id);
                            view.rebuild_visible_rows();
                            if view.pending_reveal_target.as_deref().is_some_and(|target| {
                                path_identity_is_within(target, &dir_path_clone)
                            }) {
                                view.pending_reveal_target = None;
                            }
                            view.drain_lazy_load_queue(cx);
                            view.reconcile_expanded_unloaded_dirs(cx);
                        }
                    }
                    cx.notify();
                });
        })
        .detach();
    }

    /// Lazy-load requests enqueued during a same-root rescan must not be dropped (BUG-038):
    /// keep directories that still exist in the new snapshot and are not yet loaded, refreshing their latest ignored state; clear everything on a cross-root switch.
    pub(super) fn retain_pending_lazy_loads_after_scan(&mut self, same_root: bool) {
        if !same_root {
            self.lazy_load_queue.clear();
            return;
        }
        let mut kept = VecDeque::new();
        if let Some(tree) = self.file_tree.as_ref() {
            for (dir, _old_ignored) in self.lazy_load_queue.drain(..) {
                if let Some(node) = find_node_by_path(tree, &dir)
                    && node.is_directory()
                    && !node.children_loaded
                {
                    kept.push_back((dir, node.ignored));
                }
            }
        }
        self.lazy_load_queue = kept;
    }

    /// Re-issues lazy loads (throttled through the unified queue) for currently visible, expanded, not-yet-loaded directories; used for reconciliation after scan application and load completion.
    pub(super) fn reconcile_expanded_unloaded_dirs(&mut self, cx: &mut Context<Self>) {
        if self.applied_revision != self.tree_revision {
            return;
        }
        // First replay the high-priority requests queued during the scan, so front-of-queue priority is not crowded out by subsequently expanded directories (BUG-038).
        self.drain_lazy_load_queue(cx);
        let mut candidates = Vec::new();
        for row in self.cached_visible_rows.iter() {
            if !(row.expanded && !row.children_loaded) {
                continue;
            }
            let WorkspaceTreeKind::Directory(path) = &row.kind else {
                continue;
            };
            let key = path_identity_key(path);
            if self.loading_dirs.contains(&key) {
                continue;
            }
            candidates.push((path.clone(), row.ignored));
        }
        for (path, ignored) in candidates {
            self.enqueue_lazy_load(&path, ignored, false, cx);
        }
    }

    /// Returns the index of the selected path in the visible rows (supports hitting any segment of a compact folder chain).
    pub(super) fn selected_row_index(&self) -> Option<usize> {
        let selected = self.selected_path.as_deref()?;
        self.cached_visible_rows
            .iter()
            .position(|row| row.contains_path(selected))
    }

    /// Returns whether the given directory is currently loading in the background or queued.
    pub(super) fn is_dir_loading(&self, path: &Path) -> bool {
        let key = path_identity_key(path);
        self.loading_dirs.contains(&key)
    }

    /// Bumps the create/delete mutation generation of a parent directory, invalidating stale lazy-load results and triggering a reload.
    pub(super) fn bump_dir_mutation_version(&mut self, dir: &Path) {
        let key = path_identity_key(dir);
        let entry = self.dir_mutation_versions.entry(key).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    /// Merges lazily loaded children into the corresponding directory node in the tree, backfills the `all_files` index, and refreshes the visible-row cache.
    ///
    /// Only when non-ignored files actually exist, builds a one-shot hash set keyed by `path_identity_key` for deduplication,
    /// reducing the original O(|children| * |all_files|) repeated identity comparisons to O(|children| + |all_files|).
    fn merge_lazy_children(&mut self, dir: &Path, children: Vec<WorkspaceTreeNode>) {
        let has_indexable = children
            .iter()
            .any(|child| !child.is_directory() && !child.ignored);
        if has_indexable {
            let mut existing_keys: HashSet<String> = self
                .all_files
                .iter()
                .map(|existing| path_identity_key(existing))
                .collect();
            let mut index_changed = false;
            for child in &children {
                if !child.is_directory() && !child.ignored {
                    let path = child.path();
                    if existing_keys.insert(path_identity_key(path)) {
                        self.all_files.push(path.to_path_buf());
                        index_changed = true;
                    }
                }
            }
            if index_changed {
                self.file_index_revision = self.file_index_revision.wrapping_add(1);
            }
        }
        if let Some(tree) = self.file_tree.as_mut()
            && let Some(node) = find_node_by_path_mut(tree, dir)
        {
            node.children = children;
            node.children_loaded = true;
            node.has_children = !node.children.is_empty();
            sort_workspace_tree(node);
        }
        self.rebuild_visible_rows();
    }
}

/// If the target path hits an intermediate directory segment of a compact row, keeps that segment's path; otherwise returns the row tail path.
fn row_target_path(row: &super::tree::VisibleTreeRow, target: &Path) -> PathBuf {
    row.compact_segments
        .iter()
        .find(|seg| path_identity_eq(&seg.path, target))
        .map(|seg| seg.path.clone())
        .unwrap_or_else(|| row.path().to_path_buf())
}

/// Finds a node in the tree by path identity (immutable, zero filesystem I/O).
pub(super) fn find_node_by_path<'a>(
    node: &'a WorkspaceTreeNode,
    target: &Path,
) -> Option<&'a WorkspaceTreeNode> {
    if path_identity_eq(node.path(), target) {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node_by_path(child, target))
}

/// Finds a node in the tree by path identity (mutable, zero filesystem I/O).
pub(super) fn find_node_by_path_mut<'a>(
    node: &'a mut WorkspaceTreeNode,
    target: &Path,
) -> Option<&'a mut WorkspaceTreeNode> {
    if path_identity_eq(node.path(), target) {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| find_node_by_path_mut(child, target))
}

#[cfg(test)]
#[path = "../../tests/unit/workspace_lazy_queue.rs"]
mod tests;
