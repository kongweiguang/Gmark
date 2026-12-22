// @author kongweiguang

//! `WorkspaceSidebarView` 的树导航、全文检索任务调度与 `WorkspaceSidebarSlot` 适配器。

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
    /// 注册空工作区「打开文件夹」主操作按钮的宿主回调。
    pub fn set_on_open_folder(&mut self, callback: WorkspaceOpenFolderHandler) {
        self.on_open_folder = Some(callback);
    }

    /// 触发「打开文件夹」宿主流程。
    pub fn trigger_open_folder(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(callback) = self.on_open_folder.as_ref() else {
            return false;
        };
        callback(window, cx);
        true
    }

    /// 返回当前工作区已扫描的全部磁盘文件路径切片（供 `[[` 链接补全等复用）。
    #[must_use]
    pub fn all_files(&self) -> &[PathBuf] {
        &self.all_files
    }

    /// 写入已规范化的焦点路径；路径身份变化时清空旧的待揭示目标。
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

    /// 设置当前焦点文件路径，零文件系统 I/O；仅在调用方需要规范化时使用 `normalize_workspace_path`。
    ///
    /// 宿主接线应使用 `set_focused_file_path_with_context`，以便状态变化立即刷新 Locate 按钮。
    pub fn set_focused_file_path(&mut self, path: Option<PathBuf>) {
        self.assign_focused_file_path(path);
    }

    /// 设置当前焦点文件路径，仅在路径身份变化时通知视图刷新并清空待揭示目标。
    ///
    /// 全程采用零 I/O 的 `path_identity_eq` 比较，避免工作台高频通知（如缩放拖拽）在 UI 线程触发
    /// `fs::canonicalize`。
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

    /// 重建扁平可见行缓存并一次性计算可见截断态；每次修改树/展开/截断/紧凑折叠集合后调用。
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
    }

    /// 返回当前展开态下的可见文件树行（从缓存克隆，避免重复遍历整棵树）。
    #[must_use]
    pub fn visible_rows(&self, _cx: &App) -> Vec<VisibleTreeRow> {
        self.cached_visible_rows.as_ref().clone()
    }

    /// 以零拷贝 `Arc` 返回缓存的可见行切片，供 `uniform_list` 与热路径导航使用。
    #[must_use]
    pub(super) fn cached_visible_rows(&self) -> Arc<Vec<VisibleTreeRow>> {
        Arc::clone(&self.cached_visible_rows)
    }

    /// 切换目录节点展开/折叠状态；紧凑行会同步写入或移除整条单子目录链的 ID，
    /// 以确保后续拆分链或关闭紧凑模式时祖先展开态保持一致。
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
            // 从折叠变为展开且尚未加载子节点时，触发后台惰性加载。
            self.maybe_lazy_load_directory(&tail_id, cx);
        }
        cx.notify();
    }

    /// 点击紧凑文件夹行中的某个目录段：选中该段路径并一键展开或折叠整条目录链。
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

    /// 若节点是尚未加载的惰性目录，启动后台加载其直接子节点（不克隆整棵文件树）。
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

    /// 选中并激活指定文件树行：目录切换展开，文件统一发出 `WorkspaceAction::OpenPath`。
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

    /// 响应键盘回车：若当前选中项为文件则统一发出 `WorkspaceAction::OpenPath`，
    /// 目录则关闭上下文菜单并切换展开，同时保留当前选中路径（避免覆盖紧凑链上的中间段选中态）。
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

    /// 键盘上下移动文件树选中项，并同步将虚拟列表滚动到可见区域。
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

    /// 响应外部拖放：文件仍按既有路由打开为文档；目录在根存在时安全复制到工作区根，
    /// 根不存在时通过「打开文件夹」宿主回调路由，绝不静默丢弃。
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
        // 文件走既有打开路由，保持与 Workbench 单飞打开行为一致。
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
        // 目录：有根时安全复制到工作区根；无根时路由到「打开文件夹」宿主流程。
        if !directories.is_empty() {
            if let Some(root) = self.root.clone() {
                self.handle_external_drop_into_target(directories, root, cx);
            } else {
                // No workspace root: route dropped folders through the open-folder action
                // instead of silently discarding them.
                self.trigger_open_folder(window, cx);
            }
        }
    }

    /// 将外部拖放的路径异步复制到指定目标目录，完成后刷新树、选中首个复制项并显示本地化反馈。
    ///
    /// 复制通过工作区边界校验入口；任务绑定发起时根身份，切换根目录后迟到结果绝不污染新工作区。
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
                        // 展开目标目录并选中首个复制项。
                        let target_id = file_node_id(&target_dir_clone);
                        view.expanded.insert(target_id);
                        if let Some(first) = report.copied.first() {
                            let normalized = normalize_workspace_path(first);
                            view.selected_path = Some(normalized.clone());
                            view.expand_ancestors(&normalized);
                        } else {
                            view.rebuild_visible_rows();
                        }
                        // 刷新文件树以反映新复制的文件。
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

    /// 根据悬停行解析目标目录并执行外部拖放复制。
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

    /// 规范化祖先路径并优先复用树中已有节点 ID，避免 Windows 大小写差异导致展开 ID 失配。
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

    /// 键盘 Left：展开中的目录先折叠，否则把选中项移到父目录行并滚动到最近可见位置。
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

    /// 键盘 Right：折叠目录先展开，已展开目录若下一可见行是其首个子项则选中并滚动到可见位置。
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

    /// 键盘 Home/End：选中可见行首或行尾并把虚拟列表滚动到最近可见位置。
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

/// 按节点 ID 在树中查找节点。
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

/// 将 `Entity<WorkspaceSidebarView>` 桥接到 `Workbench::set_workspace_slot` 的标准插槽实现。
#[derive(Clone)]
pub struct WorkspaceSidebarSlot {
    view: Entity<WorkspaceSidebarView>,
    mirror: Arc<Mutex<WorkspaceSlotMirror>>,
}

impl WorkspaceSidebarSlot {
    /// 使用已构造的 `WorkspaceSidebarView` 创建侧栏插槽并共享元数据镜像。
    #[must_use]
    pub fn new(view: Entity<WorkspaceSidebarView>, cx: &App) -> Self {
        let mirror = Arc::clone(&view.read(cx).slot_mirror);
        Self { view, mirror }
    }

    /// 返回底层侧栏视图句柄。
    #[must_use]
    pub fn view(&self) -> &Entity<WorkspaceSidebarView> {
        &self.view
    }

    /// 在单帧渲染前注入有效宽度并复用既有焦点同步逻辑；绝不修改持久化偏好宽度。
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

    /// 将 `Workbench` 统一拖拽/双击重置的偏好宽度写入底层视图并同步持久化镜像。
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
