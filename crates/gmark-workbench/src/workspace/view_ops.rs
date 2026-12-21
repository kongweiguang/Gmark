// @author kongweiguang

//! `WorkspaceSidebarView` 的异步文件操作弹窗（新建、重命名、移动、删除确认）执行流。
//!
//! 关键不变量：
//! - 全部弹窗输入统一采用 `gmark-ui::text::TextInput`；
//! - 新建文件严格零字节落盘并立即发出 `WorkspaceAction::OpenCreatedFile`（保证首帧可编辑）；
//! - 删除确认经 `cx.background_spawn` 异步调用注入的 `WorkspaceTrashPort`，保持窗口响应，
//!   完成后发出 `WorkspaceAction::PathDeleted` 同步整棵 `PaneTree`。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_ui::text::{TextInput, TextInputOptions};
use gpui::{Context, Focusable, Window, prelude::*};

use super::file_ops::{
    WorkspaceCreateKind, WorkspaceCreatePlan, WorkspaceMovePlan, plan_workspace_create,
    plan_workspace_delete, plan_workspace_move, plan_workspace_rename,
};
use super::paths::{file_node_id, path_is_within, paths_match};
use super::routing::WorkspaceAction;
use super::tree::{
    insert_workspace_directory, insert_workspace_file, remove_workspace_path, sort_workspace_tree,
};
use super::view::{WorkspaceOperationDialogState, WorkspaceOperationKind, WorkspaceSidebarView};

impl WorkspaceSidebarView {
    /// 打开基于 `gmark-ui::text::TextInput` 的新建/重命名/移动弹窗并聚焦输入框。
    ///
    /// 若所属 `Workbench` 当前已存在窗口级模态弹窗则拒绝打开，维护全窗口模态互斥。
    pub fn open_text_operation_dialog(
        &mut self,
        kind: WorkspaceOperationKind,
        source_path: PathBuf,
        parent_dir: PathBuf,
        initial_text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workbench_has_modal(cx) {
            return;
        }
        let placeholder = match kind {
            WorkspaceOperationKind::NewFile => "File name...",
            WorkspaceOperationKind::NewFolder => "Folder name...",
            WorkspaceOperationKind::Rename => "New name...",
            WorkspaceOperationKind::Move => "Relative destination path...",
            WorkspaceOperationKind::Delete => "",
        };
        let weak_submit = cx.entity().downgrade();
        let weak_cancel = cx.entity().downgrade();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: placeholder.into(),
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            );
            input.set_text_silent(initial_text, cx);
            input.on_submit(move |value, window, cx| {
                let value = value.to_owned();
                let _ = weak_submit.update(cx, |view, cx| {
                    view.submit_operation_value(&value, window, cx);
                });
            });
            input.on_cancel(move |window, cx| {
                let _ = weak_cancel.update(cx, |view, cx| {
                    view.cancel_operation_dialog(window, cx);
                });
            });
            input
        });
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.context_menu = None;
        self.operation_dialog = Some(WorkspaceOperationDialogState {
            kind,
            source_path,
            parent_dir,
            input,
            pending_move: None,
            pending_delete: None,
            error: None,
            running: false,
        });
        self.operation_error = None;
        cx.notify();
    }

    /// 打开删除确认弹窗并在后台执行边界/符号链接规划校验。
    ///
    /// 若所属 `Workbench` 当前已存在窗口级模态弹窗则直接忽略；打开后显式将窗口键盘焦点
    /// 切到侧栏 `focus_handle`，确保即使原焦点在编辑区，按 `Escape`/`Enter` 也能触达弹窗键盘闭环。
    pub fn open_delete_dialog(
        &mut self,
        target_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workbench_has_modal(cx) {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let input = cx.new(|cx| TextInput::new(cx, TextInputOptions::default()));
        let parent_dir = target_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.clone());
        self.context_menu = None;
        self.operation_dialog = Some(WorkspaceOperationDialogState {
            kind: WorkspaceOperationKind::Delete,
            source_path: target_path.clone(),
            parent_dir,
            input,
            pending_move: None,
            pending_delete: None,
            error: None,
            running: true,
        });
        self.operation_error = None;
        window.focus(&self.focus_handle, cx);
        let generation = self.operation_generation.wrapping_add(1);
        self.operation_generation = generation;
        self.operation_task = Some(cx.spawn(async move |this, cx| {
            let planned = cx
                .background_spawn(async move { plan_workspace_delete(&root, &target_path) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.operation_generation != generation {
                    return;
                }
                view.operation_task = None;
                match planned {
                    Ok(plan) => {
                        let dirty = view.has_dirty_tabs_for_path(&plan.workspace_path, cx);
                        if let Some(dialog) = view.operation_dialog.as_mut() {
                            dialog.running = false;
                            if dirty {
                                dialog.error = Some(
                                    "Save or discard modified tabs before deleting this item."
                                        .to_owned(),
                                );
                            } else {
                                dialog.pending_delete = Some(plan);
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(dialog) = view.operation_dialog.as_mut() {
                            dialog.running = false;
                            dialog.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 取消当前文件操作弹窗并恢复侧栏焦点。
    pub fn cancel_operation_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.operation_generation = self.operation_generation.wrapping_add(1);
        self.operation_task = None;
        self.operation_dialog = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 点击弹窗确认按钮时读取 `TextInput` 当前文本并提交。
    pub fn submit_operation_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.operation_dialog.as_ref() else {
            return;
        };
        if dialog.kind == WorkspaceOperationKind::Delete {
            self.confirm_delete_operation(window, cx);
            return;
        }
        let value = dialog.input.read(cx).text().to_owned();
        self.submit_operation_value(&value, window, cx);
    }

    /// 提交新建/重命名/移动表单值：新建执行零字节落盘并打开，重命名/移动落盘后通知全 `PaneTree`。
    pub fn submit_operation_value(
        &mut self,
        raw_value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(dialog) = self.operation_dialog.as_mut() else {
            return;
        };
        if dialog.running {
            return;
        }
        let value = raw_value.trim().to_owned();
        if value.is_empty() {
            dialog.error = Some("Name must not be empty.".to_owned());
            cx.notify();
            return;
        }
        let kind = dialog.kind;
        let source = dialog.source_path.clone();
        let parent_dir = dialog.parent_dir.clone();

        match kind {
            WorkspaceOperationKind::NewFile | WorkspaceOperationKind::NewFolder => {
                let create_kind = if kind == WorkspaceOperationKind::NewFile {
                    WorkspaceCreateKind::File
                } else {
                    WorkspaceCreateKind::Directory
                };
                match plan_workspace_create(&root, &parent_dir, &value, create_kind) {
                    Ok(plan) => self.run_create_plan(plan, window, cx),
                    Err(error) => {
                        dialog.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            }
            WorkspaceOperationKind::Rename | WorkspaceOperationKind::Move => {
                let planned = if kind == WorkspaceOperationKind::Rename {
                    plan_workspace_rename(&root, &source, &value)
                } else {
                    plan_workspace_move(&root, &source, &root.join(&value))
                };
                match planned {
                    Ok(plan) => self.run_move_plan(plan, window, cx),
                    Err(error) => {
                        dialog.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            }
            WorkspaceOperationKind::Delete => {
                self.confirm_delete_operation(window, cx);
            }
        }
    }

    /// 确认删除：通过 `cx.background_spawn` 异步把目标送入注入的 `WorkspaceTrashPort`，绝不阻塞窗口。
    pub fn confirm_delete_operation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self
            .operation_dialog
            .as_ref()
            .and_then(|dialog| dialog.pending_delete.clone())
        else {
            return;
        };
        if self.has_dirty_tabs_for_path(&plan.workspace_path, cx) {
            if let Some(dialog) = self.operation_dialog.as_mut() {
                dialog.error =
                    Some("Save or discard modified tabs before deleting this item.".to_owned());
            }
            cx.notify();
            return;
        }
        let generation = self.operation_generation.wrapping_add(1);
        self.operation_generation = generation;
        if let Some(dialog) = self.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.error = None;
        }
        let trash = Arc::clone(&self.trash_port);
        let worker_plan = plan.clone();
        self.operation_task = Some(cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { worker_plan.execute(trash.as_ref()) })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.operation_generation != generation {
                    return;
                }
                view.operation_task = None;
                match outcome {
                    Ok(()) => {
                        view.apply_deleted_path(&plan.workspace_path, window, cx);
                        view.operation_dialog = None;
                    }
                    Err(error) => {
                        if let Some(dialog) = view.operation_dialog.as_mut() {
                            dialog.running = false;
                            dialog.error = Some(error.to_string());
                        } else {
                            view.operation_error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn run_create_plan(
        &mut self,
        plan: WorkspaceCreatePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.operation_generation.wrapping_add(1);
        self.operation_generation = generation;
        if let Some(dialog) = self.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.error = None;
        }
        let worker_plan = plan.clone();
        self.operation_task = Some(cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { worker_plan.execute() })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.operation_generation != generation {
                    return;
                }
                view.operation_task = None;
                match outcome {
                    Ok(()) => {
                        view.apply_created_plan(&plan, window, cx);
                        view.operation_dialog = None;
                    }
                    Err(error) => {
                        if let Some(dialog) = view.operation_dialog.as_mut() {
                            dialog.running = false;
                            dialog.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn run_move_plan(
        &mut self,
        plan: WorkspaceMovePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.operation_generation.wrapping_add(1);
        self.operation_generation = generation;
        if let Some(dialog) = self.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.error = None;
            dialog.pending_move = Some(plan.clone());
        }
        let worker_plan = plan.clone();
        self.operation_task = Some(cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { worker_plan.execute() })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.operation_generation != generation {
                    return;
                }
                view.operation_task = None;
                match outcome {
                    Ok(()) => {
                        view.apply_moved_plan(&plan, window, cx);
                        view.operation_dialog = None;
                    }
                    Err(error) => {
                        if let Some(dialog) = view.operation_dialog.as_mut() {
                            dialog.running = false;
                            dialog.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn apply_created_plan(
        &mut self,
        plan: &WorkspaceCreatePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tree) = self.file_tree.as_mut() {
            match plan.kind {
                WorkspaceCreateKind::File => {
                    insert_workspace_file(tree, &plan.root, &plan.path);
                    if !self.all_files.iter().any(|p| paths_match(p, &plan.path)) {
                        self.all_files.push(plan.path.clone());
                    }
                }
                WorkspaceCreateKind::Directory => {
                    insert_workspace_directory(tree, &plan.root, &plan.path);
                    self.pinned_empty_directories.insert(plan.path.clone());
                    self.expanded.insert(file_node_id(&plan.path));
                }
            }
            sort_workspace_tree(tree);
        }
        self.expand_ancestors(&plan.path);
        self.selected_path = Some(plan.path.clone());
        if plan.kind == WorkspaceCreateKind::File {
            self.emit_action(
                WorkspaceAction::OpenCreatedFile {
                    path: plan.path.clone(),
                    target_pane: None,
                },
                window,
                cx,
            );
        }
    }

    fn apply_moved_plan(
        &mut self,
        plan: &WorkspaceMovePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_path = Some(plan.destination.clone());
        self.expand_ancestors(&plan.destination);
        self.emit_action(
            WorkspaceAction::PathRenamed {
                from: plan.source.clone(),
                to: plan.destination.clone(),
            },
            window,
            cx,
        );
        if let Some(root) = self.root.clone() {
            self.start_scan(root, cx);
        }
    }

    fn apply_deleted_path(
        &mut self,
        deleted_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tree) = self.file_tree.as_mut() {
            let _ = remove_workspace_path(tree, deleted_path);
        }
        self.rebuild_visible_rows();
        self.all_files
            .retain(|candidate| !path_is_within(candidate, deleted_path));
        self.pinned_empty_directories
            .retain(|candidate| !path_is_within(candidate, deleted_path));
        if self
            .selected_path
            .as_deref()
            .is_some_and(|selected| path_is_within(selected, deleted_path))
        {
            self.selected_path = None;
        }
        self.emit_action(
            WorkspaceAction::PathDeleted {
                path: deleted_path.to_path_buf(),
            },
            window,
            cx,
        );
    }
}
