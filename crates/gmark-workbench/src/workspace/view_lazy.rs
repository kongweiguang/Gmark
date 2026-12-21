// @author kongweiguang

//! `WorkspaceSidebarView` 的惰性目录加载、顺序祖先揭示与全部折叠逻辑。
//!
//! 关键不变量：
//! - 每次全量扫描刷新 `TreeRevision` 并替换共享取消标志，迟到的旧代惰性结果直接丢弃；
//! - 同一目录在途惰性加载通过 `loading_dirs` 去重，防止快速双击触发并发重复扫描；
//! - 惰性截断按目录节点 ID 记账在 `lazy_truncated_dirs`，仅当对应目录处于可见展开态时展示截断提示；
//! - 失败时回滚未加载目录的展开态并清空 `pending_reveal_target`，避免界面卡死在空展开态或无限重试。

use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

use gpui::{Context, ScrollStrategy, prelude::*};

use super::paths::{file_node_id, path_identity_key, path_is_within, paths_match};
use super::tree::{
    WorkspaceTreeKind, WorkspaceTreeNode, scan_single_directory_children, sort_workspace_tree,
};
use super::view::WorkspaceSidebarView;

impl WorkspaceSidebarView {
    /// 折叠除根节点外的所有文件夹，保持选中项可见，刷新可见行并通知。
    pub fn collapse_all_folders(&mut self, cx: &mut Context<Self>) {
        let root_id = self.file_tree.as_ref().map(|tree| tree.id.clone());
        self.expanded.retain(|id| Some(id) == root_id.as_ref());
        if let Some(root_id) = root_id {
            self.expanded.insert(root_id);
        }
        self.rebuild_visible_rows();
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
    /// 若目标行已物化则选中并滚动到该行。
    pub(super) fn advance_pending_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.pending_reveal_target.clone() else {
            return;
        };
        let Some(root) = self.root.clone() else {
            self.pending_reveal_target = None;
            return;
        };
        if self.file_tree.is_none() {
            self.pending_reveal_target = None;
            return;
        }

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

        // Find the shallowest ancestor whose node is not yet loaded without cloning the tree.
        let next_unloaded = self.file_tree.as_ref().and_then(|tree| {
            ancestors.iter().find_map(|dir| {
                let node = find_node_by_path(tree, dir)?;
                (node.is_directory() && !node.children_loaded).then(|| (dir.clone(), node.ignored))
            })
        });
        if let Some((dir, ignored)) = next_unloaded {
            self.expanded.insert(file_node_id(&dir));
            self.rebuild_visible_rows();
            self.spawn_lazy_load_for_dir(&dir, ignored, cx);
            cx.notify();
            return;
        }

        // All ancestors are loaded — check if the target row is now materialized.
        self.try_finalize_reveal(&target, cx);
    }

    /// 若目标行已在可见行中物化，则选中它并滚动虚拟列表到该行索引。
    fn try_finalize_reveal(&mut self, target: &Path, cx: &mut Context<Self>) {
        if let Some(idx) = self
            .cached_visible_rows
            .iter()
            .position(|row| match &row.kind {
                WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => {
                    paths_match(p, target)
                }
            })
        {
            self.selected_path = Some(target.to_path_buf());
            self.last_revealed_row_index = Some(idx);
            self.tree_scroll_handle
                .scroll_to_item(idx, ScrollStrategy::Center);
            self.pending_reveal_target = None;
            cx.notify();
        }
    }

    /// 为指定目录启动后台惰性加载，携带当前 `TreeRevision` 并按路径去重；完成后合并子节点并推进揭示队列。
    pub(super) fn spawn_lazy_load_for_dir(
        &mut self,
        dir: &Path,
        parent_ignored: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let dir_key = path_identity_key(dir);
        if !self.loading_dirs.insert(dir_key.clone()) {
            return;
        }
        let revision = self.tree_revision.clone();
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
                if view.tree_revision != revision {
                    return;
                }
                view.loading_dirs.remove(&dir_key);
                let dir_id = file_node_id(&dir_path_clone);
                match scanned {
                    Ok((children, truncated)) => {
                        if truncated {
                            view.lazy_truncated_dirs.insert(dir_id);
                        } else {
                            view.lazy_truncated_dirs.remove(&dir_id);
                        }
                        view.merge_lazy_children(&dir_path_clone, children);
                        view.advance_pending_reveal(cx);
                    }
                    Err(_) => {
                        view.expanded.remove(&dir_id);
                        view.rebuild_visible_rows();
                        view.pending_reveal_target = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 将惰性加载的子节点合并到树中对应目录节点并同步刷新扁平可见行缓存。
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
        self.rebuild_visible_rows();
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
