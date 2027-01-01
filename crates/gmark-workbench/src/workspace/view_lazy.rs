// @author kongweiguang

//! `WorkspaceSidebarView` 的惰性目录加载、顺序祖先揭示与全部折叠逻辑。
//!
//! 关键不变量：
//! - 每次全量扫描刷新 `TreeRevision` 并替换共享取消标志，迟到的旧代惰性结果直接丢弃；
//! - 惰性加载以 `applied_revision` 为代次，扫描在途期间不启动，扫描应用后统一对账补载；
//! - 同一目录在途惰性加载通过 `loading_dirs` 去重，父目录创建/删除代次变化会丢弃旧结果并重载；
//! - 失败时回滚当前未加载目录的展开态，仅在揭示目标位于该子树内时终止揭示。

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

use gpui::{Context, ScrollStrategy, prelude::*};

use super::paths::{file_node_id, path_identity_eq, path_identity_is_within, path_identity_key};
use super::tree::{
    WorkspaceTreeKind, WorkspaceTreeNode, scan_single_directory_children, sort_workspace_tree,
};
use super::view::WorkspaceSidebarView;

/// 同时进行的惰性目录加载上限，避免一次展开多个大目录时占满后台任务。
pub(super) const MAX_CONCURRENT_LAZY_LOADS: usize = 4;

impl WorkspaceSidebarView {
    /// 折叠除根节点外的所有文件夹；若选中项被隐藏则把选中移到根路径，刷新可见行并通知。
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

    /// 返回当前是否存在可定位的活动文件（焦点文件位于工作区根内且不是根）。
    #[must_use]
    pub fn has_revealable_active_file(&self) -> bool {
        let (Some(root), Some(focused)) = (self.root.as_deref(), self.focused_file_path.as_deref())
        else {
            return false;
        };
        path_identity_is_within(focused, root) && !path_identity_eq(focused, root)
    }

    /// 展开活动文件的所有祖先目录（含惰性加载被忽略或延迟目录的祖先），选中目标文件行并滚动定位。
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
    /// 若所有祖先都已加载则进入终止判定，目标缺失或隐藏时也清理待揭示状态。
    pub(super) fn advance_pending_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.pending_reveal_target.clone() else {
            return;
        };
        let Some(root) = self.root.clone() else {
            self.pending_reveal_target = None;
            return;
        };
        if self.file_tree.is_none() {
            // 全量扫描在途（例如刚切换根目录）时保留揭示目标，待 apply_scan_result 后再推进（BUG-038）。
            if self.applied_revision == self.tree_revision {
                self.pending_reveal_target = None;
            }
            return;
        }

        // 收集从最浅到最深的祖先（不含工作区根自身）。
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

        // 找到最浅的尚未加载目录节点，避免克隆整棵树。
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

        // 全量扫描在途时不得提前终止揭示，等待新快照应用后继续判定或补载祖先（BUG-038）。
        if self.applied_revision != self.tree_revision {
            return;
        }
        // 所有可用祖先均已加载，无论目标是否存在都进入确定终止状态。
        self.try_finalize_reveal(&target, cx);
    }

    /// 若目标行已在可见行中物化则选中它并滚动到该行索引；无论命中与否都清空待揭示目标。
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

    /// 将目录加入统一的有界惰性加载队列；`high_priority` 为真时插到队首（如 Locate Reveal）。
    ///
    /// 若全量扫描仍在途（`applied_revision != tree_revision`），请求仍入队并保留优先级，
    /// 由扫描应用后的 `drain_lazy_load_queue` / `reconcile_expanded_unloaded_dirs` 统一回放（BUG-038）。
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

    /// 在 `MAX_CONCURRENT_LAZY_LOADS` 上限内持续从统一队列启动后台加载任务。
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

    /// 为指定目录启动后台惰性加载（经统一队列限流），携带已应用修订与目录变更代次。
    pub(super) fn spawn_lazy_load_for_dir(
        &mut self,
        dir: &Path,
        parent_ignored: bool,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_lazy_load(dir, parent_ignored, false, cx);
    }

    /// 实际派发单个后台惰性加载任务；调用方须确保并发数低于 `MAX_CONCURRENT_LAZY_LOADS`。
    fn start_lazy_load_task(&mut self, dir: &Path, parent_ignored: bool, cx: &mut Context<Self>) {
        // 全量扫描在途时不启动惰性加载，扫描应用后由 reconcile 按新 applied_revision 统一补载。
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
                        // 加载期间父目录发生创建/删除，丢弃旧子项并按最新状态重新加载，避免复活已删条目。
                        view.rebuild_visible_rows();
                        // 用户已折叠该目录时不再重载，避免浪费后台 I/O。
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

    /// 同一根目录重扫期间新入队的惰性加载请求不得丢弃（BUG-038）：
    /// 保留新快照中仍存在且尚未加载的目录，并刷新其最新的忽略状态；跨根切换则清空。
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

    /// 对当前可见展开且尚未加载的目录补发惰性加载（经统一队列限流），用于扫描应用与加载完成后的对账。
    pub(super) fn reconcile_expanded_unloaded_dirs(&mut self, cx: &mut Context<Self>) {
        if self.applied_revision != self.tree_revision {
            return;
        }
        // 先回放扫描期间排队的高优先级请求，保持队首优先级不被后续展开目录挤占（BUG-038）。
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

    /// 返回选中路径当前在可见行中的索引（支持命中紧凑文件夹链中的任意段）。
    pub(super) fn selected_row_index(&self) -> Option<usize> {
        let selected = self.selected_path.as_deref()?;
        self.cached_visible_rows
            .iter()
            .position(|row| row.contains_path(selected))
    }

    /// 返回指定目录是否正处于后台惰性加载或排队中。
    pub(super) fn is_dir_loading(&self, path: &Path) -> bool {
        let key = path_identity_key(path);
        self.loading_dirs.contains(&key)
    }

    /// 递增父目录的创建/删除变更代次，使旧惰性加载结果失效并触发重载。
    pub(super) fn bump_dir_mutation_version(&mut self, dir: &Path) {
        let key = path_identity_key(dir);
        let entry = self.dir_mutation_versions.entry(key).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    /// 将惰性加载的子节点合并到树中对应目录节点，同步补齐 `all_files` 索引并刷新可见行缓存。
    ///
    /// 仅在确实存在非忽略文件时按 `path_identity_key` 构建一次性哈希表去重，
    /// 将原先 O(|children| * |all_files|) 的重复身份比较降至 O(|children| + |all_files|)。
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

/// 若目标路径命中紧凑行中的中间目录段则保留该段路径，否则返回行尾路径。
fn row_target_path(row: &super::tree::VisibleTreeRow, target: &Path) -> PathBuf {
    row.compact_segments
        .iter()
        .find(|seg| path_identity_eq(&seg.path, target))
        .map(|seg| seg.path.clone())
        .unwrap_or_else(|| row.path().to_path_buf())
}

/// 按路径身份在树中查找节点（不可变，零文件系统 I/O）。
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

/// 按路径身份在树中查找节点（可变，零文件系统 I/O）。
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
