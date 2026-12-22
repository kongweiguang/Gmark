// @author kongweiguang

//! `WorkspaceSidebarView` 的异步文件操作弹窗（新建、重命名、移动、删除确认）执行流。
//!
//! 关键不变量：
//! - 全部弹窗输入统一采用 `gmark-ui::text::TextInput`；
//! - 新建文件严格零字节落盘并立即发出 `WorkspaceAction::OpenCreatedFile`（保证首帧可编辑）；
//! - 删除确认经 `cx.background_spawn` 异步调用注入的 `WorkspaceTrashPort`，保持窗口响应，
//!   完成后发出 `WorkspaceAction::PathDeleted` 同步整棵 `PaneTree`。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_ui::text::{TextInput, TextInputOptions};
use gpui::{Context, Focusable, Window, prelude::*};

use super::file_ops::{
    WorkspaceCreateKind, WorkspaceCreatePlan, WorkspaceMovePlan, map_moved_path,
    plan_workspace_create, plan_workspace_delete, plan_workspace_move, plan_workspace_rename,
};
use super::gitignore::GitIgnoreStack;
use super::paths::{
    file_node_id, path_identity_eq, path_identity_is_within, path_identity_key,
    strip_workspace_prefix, workspace_path_is_hidden,
};
use super::routing::WorkspaceAction;
use super::tree::{
    insert_workspace_directory, insert_workspace_file, is_always_excluded_dir_name,
    remove_workspace_path, sort_workspace_tree,
};
use super::view::{WorkspaceOperationDialogState, WorkspaceOperationKind, WorkspaceSidebarView};
use super::view_lazy::{find_node_by_path, find_node_by_path_mut};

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
            pending_delete: None,
            error: None,
            running: false,
            executing: false,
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
            pending_delete: None,
            error: None,
            running: true,
            executing: false,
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

    /// 取消当前文件操作弹窗并恢复侧栏焦点；已提交落盘执行期间拒绝取消以保留完成对账。
    pub fn cancel_operation_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .operation_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.executing)
        {
            return;
        }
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
        if dialog.running || dialog.executing {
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

    /// 确认删除：消费待删计划后异步执行回收站删除，重复 Enter 或并发确认绝不重复触发。
    pub fn confirm_delete_operation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.operation_dialog.as_ref() else {
            return;
        };
        if dialog.running || dialog.executing {
            return;
        }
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
        if self
            .operation_dialog
            .as_mut()
            .and_then(|dialog| dialog.pending_delete.take())
            .is_none()
        {
            return;
        }
        let origin_root_key = path_identity_key(&plan.root);
        let generation = self.operation_generation.wrapping_add(1);
        self.operation_generation = generation;
        if let Some(dialog) = self.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.executing = true;
            dialog.error = None;
        }
        let trash = Arc::clone(&self.trash_port);
        let worker_plan = plan.clone();
        // 已提交执行的磁盘删除任务通过 `detach()` 独立完成对账，避免切根丢弃 `PathDeleted`。
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { worker_plan.execute(trash.as_ref()) })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                let same_root = view.root.as_deref().map(path_identity_key).as_deref()
                    == Some(origin_root_key.as_str());
                if outcome.is_ok() {
                    if !same_root {
                        view.emit_action(
                            WorkspaceAction::PathDeleted {
                                path: plan.workspace_path.clone(),
                            },
                            window,
                            cx,
                        );
                        return;
                    }
                    view.workspace_mutation_revision =
                        view.workspace_mutation_revision.wrapping_add(1);
                    if view.operation_generation == generation {
                        view.operation_task = None;
                        view.operation_dialog = None;
                    }
                    view.apply_deleted_path(&plan.workspace_path, window, cx);
                    cx.notify();
                    return;
                }
                if view.operation_generation != generation {
                    return;
                }
                view.operation_task = None;
                let Err(error) = outcome else {
                    return;
                };
                if let Some(dialog) = view.operation_dialog.as_mut() {
                    dialog.running = false;
                    dialog.executing = false;
                    // 失败时恢复待删计划，允许用户在原对话框直接重试而无需重新打开。
                    dialog.pending_delete = Some(plan);
                    dialog.error = Some(error.to_string());
                } else {
                    view.operation_error = Some(error.to_string());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn run_create_plan(
        &mut self,
        plan: WorkspaceCreatePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin_root_key = path_identity_key(&plan.root);
        let generation = self.operation_generation.wrapping_add(1);
        self.operation_generation = generation;
        if let Some(dialog) = self.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.executing = true;
            dialog.error = None;
        }
        let show_hidden_files = self.show_hidden_files;
        let worker_plan = plan.clone();
        // 在后台一并计算 `.gitignore` 与隐藏属性，保证 UI 回调零磁盘 I/O；
        // `detach()` 确保切根后已落盘文件的状态对账不被提前取消。
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    worker_plan.execute()?;
                    let parent_dir = worker_plan
                        .path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| worker_plan.root.clone());
                    let is_dir = worker_plan.kind == WorkspaceCreateKind::Directory;
                    let mut stack = GitIgnoreStack::new(&worker_plan.root);
                    let mut ancestors: Vec<&Path> = parent_dir
                        .ancestors()
                        .filter(|ancestor| path_identity_is_within(ancestor, &worker_plan.root))
                        .collect();
                    ancestors.reverse();
                    for ancestor in ancestors {
                        let _ = stack.push_dir(ancestor);
                    }
                    let entry_ignored = stack.is_entry_ignored(&worker_plan.path, is_dir);
                    let is_excluded_metadata =
                        strip_workspace_prefix(&worker_plan.root, &worker_plan.path).is_some_and(
                            |relative| {
                                relative.components().any(|component| {
                                    is_always_excluded_dir_name(component.as_os_str())
                                })
                            },
                        );
                    let is_hidden = is_excluded_metadata
                        || (!show_hidden_files
                            && workspace_path_is_hidden(&worker_plan.root, &worker_plan.path));
                    Ok::<(bool, bool), anyhow::Error>((entry_ignored, is_hidden))
                })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                let same_root = view.root.as_deref().map(path_identity_key).as_deref()
                    == Some(origin_root_key.as_str());
                match outcome {
                    Ok((entry_ignored, is_hidden)) => {
                        if !same_root {
                            return;
                        }
                        view.workspace_mutation_revision =
                            view.workspace_mutation_revision.wrapping_add(1);
                        if view.operation_generation == generation {
                            view.operation_task = None;
                            view.operation_dialog = None;
                        }
                        view.apply_created_plan(&plan, entry_ignored, is_hidden, window, cx);
                    }
                    Err(error) => {
                        if view.operation_generation != generation {
                            return;
                        }
                        view.operation_task = None;
                        if let Some(dialog) = view.operation_dialog.as_mut() {
                            dialog.running = false;
                            dialog.executing = false;
                            dialog.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn run_move_plan(
        &mut self,
        plan: WorkspaceMovePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin_root_key = path_identity_key(&plan.root);
        let generation = self.operation_generation.wrapping_add(1);
        self.operation_generation = generation;
        if let Some(dialog) = self.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.executing = true;
            dialog.error = None;
        }
        let worker_plan = plan.clone();
        // 已提交执行的磁盘移动任务通过 `detach()` 独立完成对账，避免切根丢弃 `PathRenamed`。
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { worker_plan.execute() })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                let same_root = view.root.as_deref().map(path_identity_key).as_deref()
                    == Some(origin_root_key.as_str());
                match outcome {
                    Ok(()) => {
                        if !same_root {
                            view.emit_action(
                                WorkspaceAction::PathRenamed {
                                    from: plan.source.clone(),
                                    to: plan.destination.clone(),
                                },
                                window,
                                cx,
                            );
                            return;
                        }
                        view.workspace_mutation_revision =
                            view.workspace_mutation_revision.wrapping_add(1);
                        if view.operation_generation == generation {
                            view.operation_task = None;
                            view.operation_dialog = None;
                        }
                        view.apply_moved_plan(&plan, window, cx);
                    }
                    Err(error) => {
                        if view.operation_generation != generation {
                            return;
                        }
                        view.operation_task = None;
                        if let Some(dialog) = view.operation_dialog.as_mut() {
                            dialog.running = false;
                            dialog.executing = false;
                            dialog.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_created_plan(
        &mut self,
        plan: &WorkspaceCreatePlan,
        entry_ignored: bool,
        is_hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 隐藏模式下新建隐藏条目时照常在标签页打开文件，但绝不向树写入不可见的悬空选中或固定空目录。
        if is_hidden {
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
            return;
        }
        let parent_dir = plan
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| plan.root.clone());
        let (parent_ignored, parent_unloaded) = self
            .file_tree
            .as_ref()
            .and_then(|tree| find_node_by_path(tree, &parent_dir))
            .map(|node| (node.ignored, !node.children_loaded))
            .unwrap_or((false, false));
        let entry_ignored = parent_ignored || entry_ignored;
        if let Some(tree) = self.file_tree.as_mut() {
            match plan.kind {
                WorkspaceCreateKind::File => {
                    insert_workspace_file(tree, &plan.root, &plan.path);
                }
                WorkspaceCreateKind::Directory => {
                    insert_workspace_directory(tree, &plan.root, &plan.path);
                    self.pinned_empty_directories.insert(plan.path.clone());
                    self.expanded.insert(file_node_id(&plan.path));
                }
            }
            if let Some(node) = find_node_by_path_mut(tree, &plan.path) {
                node.ignored = entry_ignored;
            }
            sort_workspace_tree(tree);
        }
        if plan.kind == WorkspaceCreateKind::File
            && !entry_ignored
            && !self
                .all_files
                .iter()
                .any(|p| path_identity_eq(p, &plan.path))
        {
            self.all_files.push(plan.path.clone());
            self.file_index_revision = self.file_index_revision.wrapping_add(1);
        }
        self.bump_dir_mutation_version(&parent_dir);
        self.expand_ancestors(&plan.path);
        self.selected_path = Some(plan.path.clone());
        if parent_unloaded {
            self.enqueue_lazy_load(&parent_dir, parent_ignored, false, cx);
        }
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
        let mut remapped_expanded = HashSet::with_capacity(self.expanded.len());
        for id in self.expanded.drain() {
            if let Some(raw) = id.strip_prefix("file:") {
                let path = Path::new(raw);
                if path_identity_is_within(path, &plan.source) {
                    let mapped = map_moved_path(path, &plan.source, &plan.destination);
                    remapped_expanded.insert(file_node_id(&mapped));
                    continue;
                }
            }
            remapped_expanded.insert(id);
        }
        self.expanded = remapped_expanded;
        let mut remapped_pinned = HashSet::with_capacity(self.pinned_empty_directories.len());
        for path in self.pinned_empty_directories.drain() {
            if path_identity_is_within(&path, &plan.source) {
                remapped_pinned.insert(map_moved_path(&path, &plan.source, &plan.destination));
            } else {
                remapped_pinned.insert(path);
            }
        }
        self.pinned_empty_directories = remapped_pinned;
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
        let parent_path = deleted_path.parent().map(Path::to_path_buf);
        let parent_truncated = parent_path.as_deref().is_some_and(|parent| {
            let parent_id = self
                .file_tree
                .as_ref()
                .and_then(|tree| find_node_by_path(tree, parent))
                .map(|node| node.id.clone())
                .unwrap_or_else(|| file_node_id(parent));
            self.truncated_dir_ids.contains(&parent_id)
        });
        if let Some(tree) = self.file_tree.as_mut() {
            let _ = remove_workspace_path(tree, deleted_path);
            if parent_truncated
                && let Some(parent) = parent_path.as_deref()
                && let Some(node) = find_node_by_path_mut(tree, parent)
            {
                node.has_children = true;
            }
        }
        let is_descendant_node_id = |id: &str| {
            id.strip_prefix("file:")
                .is_some_and(|raw| path_identity_is_within(Path::new(raw), deleted_path))
        };
        self.expanded.retain(|id| !is_descendant_node_id(id));
        self.truncated_dir_ids
            .retain(|id| !is_descendant_node_id(id));
        self.loading_dirs
            .retain(|key| !path_identity_is_within(Path::new(key), deleted_path));
        self.lazy_load_queue
            .retain(|(path, _)| !path_identity_is_within(path, deleted_path));
        self.pinned_empty_directories
            .retain(|candidate| !path_identity_is_within(candidate, deleted_path));
        if let Some(parent) = parent_path.as_deref() {
            self.bump_dir_mutation_version(parent);
        }
        let prev_files_len = self.all_files.len();
        self.all_files
            .retain(|candidate| !path_identity_is_within(candidate, deleted_path));
        if self.all_files.len() != prev_files_len {
            self.file_index_revision = self.file_index_revision.wrapping_add(1);
        }
        if self
            .selected_path
            .as_deref()
            .is_some_and(|selected| path_identity_is_within(selected, deleted_path))
        {
            self.selected_path = None;
        }
        if self
            .pending_reveal_target
            .as_deref()
            .is_some_and(|target| path_identity_is_within(target, deleted_path))
        {
            self.pending_reveal_target = None;
        }
        self.last_revealed_row_index = None;
        self.rebuild_visible_rows();
        self.emit_action(
            WorkspaceAction::PathDeleted {
                path: deleted_path.to_path_buf(),
            },
            window,
            cx,
        );
    }
}
