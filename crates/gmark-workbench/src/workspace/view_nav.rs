// @author kongweiguang

//! `WorkspaceSidebarView` 的树导航、全文检索任务调度与 `WorkspaceSidebarSlot` 适配器。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::{AnyElement, App, Context, Entity, ScrollStrategy, Window, prelude::*};

use crate::i18n::{current_i18n, is_chinese_strings};

use super::drop_copy::{
    copy_external_paths_to_dir, format_drop_copy_notice, resolve_drop_target_dir,
};
use super::file_ops::has_dirty_affected_pane_tabs;
use super::paths::{file_node_id, paths_match};
use super::routing::WorkspaceAction;
use super::tree::{VisibleTreeRow, WorkspaceTreeKind, flatten_visible_rows};
use super::view::{WorkspaceOpenFolderHandler, WorkspaceSidebarView, WorkspaceSlotMirror};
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

    /// 设置当前焦点文件路径，保留给没有视图上下文的既有调用方。
    ///
    /// 宿主接线应使用 `set_focused_file_path_with_context`，以便状态变化立即刷新 Locate 按钮。
    pub fn set_focused_file_path(&mut self, path: Option<PathBuf>) {
        self.focused_file_path = path;
    }

    /// 设置当前焦点文件路径，且仅在路径真正变化时通知视图刷新。
    ///
    /// 该上下文感知入口避免活动标签切换后 Locate 按钮依赖下一帧才更新，同时重复同步不会产生重绘。
    pub fn set_focused_file_path_with_context(
        &mut self,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.focused_file_path.as_deref() == path.as_deref() {
            return;
        }
        self.set_focused_file_path(path);
        cx.notify();
    }

    /// 重建扁平可见行缓存；每次修改 `file_tree` 或 `expanded` 后调用，确保渲染与滚动为 O(1)。
    pub(super) fn rebuild_visible_rows(&mut self) {
        let rows = self
            .file_tree
            .as_ref()
            .map(|root| flatten_visible_rows(std::slice::from_ref(root), &self.expanded, false))
            .unwrap_or_default();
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

    /// 切换目录节点展开/折叠状态；展开惰性目录时触发后台加载。
    pub fn toggle_directory(&mut self, node_id: &str, cx: &mut Context<Self>) {
        let was_expanded = self.expanded.contains(node_id);
        if !self.expanded.remove(node_id) {
            self.expanded.insert(node_id.to_owned());
        }
        self.rebuild_visible_rows();
        // 如果是从折叠变为展开，且该目录尚未加载子节点，触发后台惰性加载。
        if !was_expanded {
            self.maybe_lazy_load_directory(node_id, cx);
        }
        cx.notify();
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

    /// 响应键盘回车：若当前选中项为文件则统一发出 `WorkspaceAction::OpenPath`，目录则切换展开。
    pub fn activate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.selected_path.as_ref().and_then(|sel| {
            self.cached_visible_rows
                .iter()
                .find(|row| match &row.kind {
                    WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => {
                        paths_match(p, sel)
                    }
                })
                .cloned()
        });
        if let Some(row) = target {
            self.activate_row(&row, window, cx);
        }
    }

    /// 键盘上下移动文件树选中项，并同步将虚拟列表滚动到可见区域。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = &self.cached_visible_rows;
        if rows.is_empty() {
            return;
        }
        let current = self.selected_path.as_ref().and_then(|sel| {
            rows.iter().position(|row| match &row.kind {
                WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => paths_match(p, sel),
            })
        });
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
    pub fn handle_external_drop_into_target(
        &mut self,
        paths: Vec<PathBuf>,
        target_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let generation = self.drop_copy_generation.wrapping_add(1);
        self.drop_copy_generation = generation;
        let target_dir_clone = target_dir.clone();
        self.drop_copy_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { copy_external_paths_to_dir(&paths, &target_dir) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.drop_copy_generation != generation {
                    return;
                }
                view.drop_copy_task = None;
                let strings = current_i18n(cx);
                let chinese = is_chinese_strings(&strings);
                match result {
                    Ok(report) => {
                        // Surface localized copy/rename/skip/failure feedback.
                        view.drop_copy_notice = format_drop_copy_notice(&report, chinese);
                        // 展开目标目录并选中首个复制项。
                        let target_id = file_node_id(&target_dir_clone);
                        view.expanded.insert(target_id);
                        if let Some(first) = report.copied.first() {
                            view.selected_path = Some(first.clone());
                            view.expand_ancestors(first);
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

    pub(super) fn expand_ancestors(&mut self, path: &Path) {
        let Some(root) = self.root.as_ref() else {
            return;
        };
        let mut current = path.parent();
        while let Some(dir) = current {
            self.expanded.insert(file_node_id(dir));
            if paths_match(dir, root) {
                break;
            }
            current = dir.parent();
        }
        self.rebuild_visible_rows();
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
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let is_open = self.view.read(cx).is_open();
        if !is_open {
            return None;
        }
        let focused_changed = self.view.read(cx).focused_file_path != snapshot.focused_file_path;
        if focused_changed {
            let next_focused = snapshot.focused_file_path.clone();
            self.view.update(cx, |view, _cx| {
                view.focused_file_path = next_focused;
            });
        }
        Some(self.view.clone().into_any_element())
    }

    fn sidebar_width(&self) -> Option<f32> {
        self.mirror.lock().ok().map(|mirror| mirror.sidebar_width)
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
