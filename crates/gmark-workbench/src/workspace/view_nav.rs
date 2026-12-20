// @author kongweiguang

//! `WorkspaceSidebarView` 的树导航、全文检索任务调度与 `WorkspaceSidebarSlot` 适配器。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::{AnyElement, App, Context, Entity, Window, prelude::*};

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

    /// 返回当前展开态下的可见文件树行。
    #[must_use]
    pub fn visible_rows(&self, _cx: &App) -> Vec<VisibleTreeRow> {
        let Some(root) = self.file_tree.as_ref() else {
            return Vec::new();
        };
        flatten_visible_rows(std::slice::from_ref(root), &self.expanded, false)
    }

    /// 切换目录节点展开/折叠状态。
    pub fn toggle_directory(&mut self, node_id: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(node_id) {
            self.expanded.insert(node_id.to_owned());
        }
        cx.notify();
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
        let rows = self.visible_rows(cx);
        let target = self.selected_path.as_ref().and_then(|sel| {
            rows.iter()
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

    /// 键盘上下移动文件树选中项。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.visible_rows(cx);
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
        cx.notify();
    }

    /// 响应外部拖放文件：统一发出 `WorkspaceAction::OpenDroppedPaths`。
    pub fn handle_external_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        self.emit_action(
            WorkspaceAction::OpenDroppedPaths {
                paths,
                target_pane: None,
            },
            window,
            cx,
        );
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
    }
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

    /// Delegates the toggle to the real view so its normal rescan and notification path is reused.
    fn toggle_respect_gitignore(&mut self, cx: &mut App) -> bool {
        self.view.update(cx, |view, cx| {
            view.toggle_respect_gitignore(cx);
        });
        true
    }
}
