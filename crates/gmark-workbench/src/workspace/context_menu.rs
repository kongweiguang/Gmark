// @author kongweiguang

//! `WorkspaceSidebarView` 的上下文菜单控制流。
//!
//! 严格遵守 `AGENTS.md` 硬纠错规则：空白区右键通过 `WorkspaceContextTarget::BlankArea`
//! 与显式清除 `selected_path` 彻底杜绝复用旧文件目标。

use std::path::{Path, PathBuf};

use gmark_ui::i18n::I18nStrings;
use gpui::{ClipboardItem, Context, Pixels, Point, SharedString, Window};

use crate::i18n::is_chinese_strings;

use super::paths::{paths_match, relative_display};
use super::routing::WorkspaceAction;
use super::tree::snapshot_path_is_directory;
use super::view::{
    WorkspaceContextMenuItem, WorkspaceContextMenuState, WorkspaceContextTarget,
    WorkspaceOperationKind, WorkspaceSidebarView,
};

/// Returns a localized context-menu label, including the current `.gitignore` toggle state.
///
/// The checked mark makes the action discoverable without adding a persistent file-tree toolbar.
#[must_use]
pub fn workspace_context_menu_label(
    item: WorkspaceContextMenuItem,
    respect_gitignore: bool,
    strings: &I18nStrings,
) -> SharedString {
    match item {
        WorkspaceContextMenuItem::Open => strings.workspace_open.clone().into(),
        WorkspaceContextMenuItem::NewFile => strings.workspace_new_file.clone().into(),
        WorkspaceContextMenuItem::NewFolder => strings.workspace_new_folder.clone().into(),
        WorkspaceContextMenuItem::Rename => strings.workspace_rename.clone().into(),
        WorkspaceContextMenuItem::Move => strings.workspace_move.clone().into(),
        WorkspaceContextMenuItem::CopyPath => strings.workspace_copy_path.clone().into(),
        WorkspaceContextMenuItem::CopyRelativePath => {
            strings.workspace_copy_relative_path.clone().into()
        }
        WorkspaceContextMenuItem::Refresh => strings.workspace_refresh.clone().into(),
        WorkspaceContextMenuItem::ToggleRespectGitignore => {
            let checked = if respect_gitignore { "☑" } else { "☐" };
            if is_chinese_strings(strings) {
                format!("{checked} 遵循 .gitignore").into()
            } else {
                format!("{checked} Respect .gitignore").into()
            }
        }
        WorkspaceContextMenuItem::Delete => strings.workspace_delete.clone().into(),
    }
}

impl WorkspaceSidebarView {
    /// 在具体文件或目录节点上打开上下文菜单；若窗口级存在模态弹窗则拒绝打开以保持互斥。
    pub fn open_node_context_menu(
        &mut self,
        path: PathBuf,
        is_directory: bool,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.operation_dialog.is_some() || self.workbench_has_modal(cx) {
            return;
        }
        let is_root = self
            .root
            .as_deref()
            .is_some_and(|root| paths_match(root, &path));
        self.selected_path = Some(path.clone());
        let (target, items) = if is_directory {
            let mut items = vec![
                WorkspaceContextMenuItem::NewFile,
                WorkspaceContextMenuItem::NewFolder,
                WorkspaceContextMenuItem::CopyPath,
                WorkspaceContextMenuItem::CopyRelativePath,
                WorkspaceContextMenuItem::Refresh,
                WorkspaceContextMenuItem::ToggleRespectGitignore,
            ];
            if !is_root {
                items.push(WorkspaceContextMenuItem::Rename);
                items.push(WorkspaceContextMenuItem::Move);
                items.push(WorkspaceContextMenuItem::Delete);
            }
            (WorkspaceContextTarget::Directory(path), items)
        } else {
            (
                WorkspaceContextTarget::File(path),
                vec![
                    WorkspaceContextMenuItem::Open,
                    WorkspaceContextMenuItem::NewFile,
                    WorkspaceContextMenuItem::NewFolder,
                    WorkspaceContextMenuItem::Rename,
                    WorkspaceContextMenuItem::Move,
                    WorkspaceContextMenuItem::CopyPath,
                    WorkspaceContextMenuItem::CopyRelativePath,
                    WorkspaceContextMenuItem::Refresh,
                    WorkspaceContextMenuItem::Delete,
                ],
            )
        };
        self.context_menu = Some(WorkspaceContextMenuState {
            target,
            anchor,
            items,
        });
        cx.notify();
    }

    /// 在文件树空白区打开上下文菜单：显式清除旧文件选中，仅提供根目录级安全动作。
    pub fn open_blank_area_context_menu(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        if self.operation_dialog.is_some() || self.workbench_has_modal(cx) {
            return;
        }
        let Some(root) = self.root.clone() else {
            self.selected_path = None;
            self.context_menu = None;
            cx.notify();
            return;
        };
        // 严格遵循 AGENTS.md：空白区右键绝不得复用旧文件目标，显式清除历史选中。
        self.selected_path = None;
        self.context_menu = Some(WorkspaceContextMenuState {
            target: WorkspaceContextTarget::BlankArea {
                workspace_root: root,
            },
            anchor,
            items: vec![
                WorkspaceContextMenuItem::NewFile,
                WorkspaceContextMenuItem::NewFolder,
                WorkspaceContextMenuItem::Refresh,
                WorkspaceContextMenuItem::ToggleRespectGitignore,
            ],
        });
        cx.notify();
    }

    /// 关闭当前打开的上下文菜单。
    pub fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    /// 执行上下文菜单中的指定动作；空白区拒绝重命名/移动/删除。
    pub fn trigger_context_menu_item(
        &mut self,
        item: WorkspaceContextMenuItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        let target = menu.target;
        match item {
            WorkspaceContextMenuItem::Open => {
                if let WorkspaceContextTarget::File(path) = target {
                    self.emit_action(
                        WorkspaceAction::OpenPath {
                            path,
                            target_pane: None,
                        },
                        window,
                        cx,
                    );
                }
            }
            WorkspaceContextMenuItem::NewFile => {
                let parent = self.creation_parent_for_target(&target);
                self.open_text_operation_dialog(
                    WorkspaceOperationKind::NewFile,
                    target.path().to_path_buf(),
                    parent,
                    "untitled.md".to_owned(),
                    window,
                    cx,
                );
            }
            WorkspaceContextMenuItem::NewFolder => {
                let parent = self.creation_parent_for_target(&target);
                self.open_text_operation_dialog(
                    WorkspaceOperationKind::NewFolder,
                    target.path().to_path_buf(),
                    parent,
                    "new-folder".to_owned(),
                    window,
                    cx,
                );
            }
            WorkspaceContextMenuItem::Rename => {
                if target.is_blank_area() {
                    cx.notify();
                    return;
                }
                let source = target.path().to_path_buf();
                let parent = source
                    .parent()
                    .map(Path::to_path_buf)
                    .or_else(|| self.root.clone())
                    .unwrap_or_else(|| source.clone());
                let initial = source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.open_text_operation_dialog(
                    WorkspaceOperationKind::Rename,
                    source,
                    parent,
                    initial,
                    window,
                    cx,
                );
            }
            WorkspaceContextMenuItem::Move => {
                if target.is_blank_area() {
                    cx.notify();
                    return;
                }
                let source = target.path().to_path_buf();
                let initial = self
                    .root
                    .as_deref()
                    .map(|root| relative_display(root, &source))
                    .unwrap_or_else(|| source.to_string_lossy().replace('\\', "/"));
                let parent = self.root.clone().unwrap_or_else(|| source.clone());
                self.open_text_operation_dialog(
                    WorkspaceOperationKind::Move,
                    source,
                    parent,
                    initial,
                    window,
                    cx,
                );
            }
            WorkspaceContextMenuItem::CopyPath => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    target.path().to_string_lossy().into_owned(),
                ));
            }
            WorkspaceContextMenuItem::CopyRelativePath => {
                let text = self
                    .root
                    .as_deref()
                    .map(|root| relative_display(root, target.path()))
                    .unwrap_or_else(|| target.path().to_string_lossy().replace('\\', "/"));
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            WorkspaceContextMenuItem::Refresh => {
                if let Some(root) = self.root.clone() {
                    self.start_scan(root, cx);
                }
            }
            WorkspaceContextMenuItem::ToggleRespectGitignore => {
                self.toggle_respect_gitignore(cx);
            }
            WorkspaceContextMenuItem::Delete => {
                if !target.is_blank_area() {
                    self.open_delete_dialog(target.path().to_path_buf(), window, cx);
                }
            }
        }
        cx.notify();
    }

    fn creation_parent_for_target(&self, target: &WorkspaceContextTarget) -> PathBuf {
        match target {
            WorkspaceContextTarget::BlankArea { workspace_root } => workspace_root.clone(),
            WorkspaceContextTarget::Directory(dir) => dir.clone(),
            WorkspaceContextTarget::File(file) => {
                if self
                    .file_tree
                    .as_ref()
                    .and_then(|tree| snapshot_path_is_directory(tree, file))
                    == Some(true)
                {
                    file.clone()
                } else {
                    file.parent()
                        .map(Path::to_path_buf)
                        .or_else(|| self.root.clone())
                        .unwrap_or_else(|| file.clone())
                }
            }
        }
    }
}
