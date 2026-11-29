// @author kongweiguang

use super::*;

impl Editor {
    /// 在后台执行新建/撤销并主动刷新窗口，保证慢盘完成状态无需后续输入才可见。
    pub(super) fn execute_workspace_create_plan(
        &mut self,
        plan: super::workspace_file_ops::WorkspaceCreatePlan,
        undo: bool,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.file_operation_task.is_some() {
            return;
        }
        if undo && self.file_path.as_ref() == Some(&plan.path) && self.is_document_dirty() {
            self.workspace.operation_error = Some(
                cx.global::<crate::i18n::I18nManager>()
                    .strings()
                    .workspace_operation_dirty_error
                    .clone(),
            );
            cx.notify();
            return;
        }
        let generation = self.workspace.file_operation_generation.wrapping_add(1);
        self.workspace.file_operation_generation = generation;
        if let Some(dialog) = self.workspace.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.error = None;
        }
        self.workspace.operation_error = None;
        let worker_plan = plan.clone();
        self.workspace.file_operation_task =
            Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let result = cx
                    .background_spawn(async move {
                        if undo {
                            worker_plan.undo()
                        } else {
                            worker_plan.execute()
                        }
                    })
                    .await;
                let _ = this.update(cx, |editor, cx| {
                    if editor.workspace.file_operation_generation != generation {
                        return;
                    }
                    editor.workspace.file_operation_task = None;
                    match result {
                        Ok(()) => {
                            editor.workspace.operation_dialog = None;
                            editor.workspace.operation_error = None;
                            let tree_updated;
                            if undo {
                                if editor.file_path.as_ref() == Some(&plan.path) {
                                    // 新建的源码文件使用 DocumentHost；撤销后必须同时解除后端，
                                    // 避免已删除文件的分页会话继续占据当前空白标签。
                                    editor.document_host = None;
                                    editor.replace_document_from_markdown(String::new(), None, cx);
                                }
                                editor.workspace.undo_file_operation = None;
                                editor.workspace.pinned_empty_directories.remove(&plan.path);
                                let show_hidden_files =
                                    crate::config::EditorSettings::show_hidden_files(cx);
                                let hidden_from_tree = editor.workspace.root.as_deref()
                                    == Some(plan.root.as_path())
                                    && editor.workspace.file_tree.is_some()
                                    && (workspace_path_is_git_metadata_dir(&plan.root, &plan.path)
                                        || (!show_hidden_files
                                            && workspace_path_has_dot_hidden_component(
                                                &plan.root,
                                                &plan.path,
                                            )));
                                tree_updated =
                                    editor.workspace.remove_path(&plan.path) || hidden_from_tree;
                            } else {
                                editor.workspace.undo_file_operation =
                                    Some(WorkspaceUndoOperation::Create(plan.clone()));
                                let show_hidden_files =
                                    crate::config::EditorSettings::show_hidden_files(cx);
                                let insert_outcome = editor.workspace.insert_created_path(
                                    &plan.root,
                                    &plan.path,
                                    plan.kind,
                                    show_hidden_files,
                                );
                                if plan.kind == super::workspace_file_ops::WorkspaceCreateKind::File
                                {
                                    if insert_outcome
                                        != WorkspaceTreeInsertOutcome::HiddenByPreference
                                    {
                                        editor.workspace.selected =
                                            Some(WorkspaceSelection::File(plan.path.clone()));
                                    }
                                    // 所有扩展名都走统一打开策略：Markdown 使用常驻编辑器，
                                    // 代码/数据文件使用安全源码或结构化视图，行为与文件树双击一致。
                                    editor.open_path_in_tab(plan.path.clone(), cx);
                                    crate::app_menu::record_recent_file_from_editor(&plan.path, cx);
                                } else if insert_outcome
                                    != WorkspaceTreeInsertOutcome::HiddenByPreference
                                {
                                    // 只有磁盘创建成功且当前设置允许展示该目录时才更新选中、展开与 pinned，
                                    // 避免隐藏模式下在文件树状态中留下不可见的悬空节点。
                                    editor.workspace.selected =
                                        Some(WorkspaceSelection::File(plan.path.clone()));
                                    editor
                                        .workspace
                                        .expanded
                                        .insert(plan.path.to_string_lossy().into_owned());
                                    editor
                                        .workspace
                                        .pinned_empty_directories
                                        .insert(plan.path.clone());
                                }
                                tree_updated =
                                    insert_outcome != WorkspaceTreeInsertOutcome::Unavailable;
                            }
                            if !tree_updated {
                                editor.invalidate_workspace_file_tree();
                            }
                            editor.sync_workspace_after_document_path_change(cx);
                        }
                        Err(error) => {
                            if let Some(dialog) = editor.workspace.operation_dialog.as_mut() {
                                dialog.running = false;
                                dialog.error = Some(error.to_string());
                            } else {
                                editor.workspace.operation_error = Some(error.to_string());
                            }
                        }
                    }
                    cx.notify();
                    cx.refresh_windows();
                });
            }));
        cx.notify();
    }

    /// 在后台完成当前路径规范化与移动，避免脏文档检查把慢盘 IO 带回 GPUI 回调。
    pub(super) fn execute_workspace_move_plan(
        &mut self,
        plan: super::workspace_file_ops::WorkspaceMovePlan,
        from_dialog: bool,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.file_operation_task.is_some() {
            return;
        }
        let active_path_hint = self.file_path.clone();
        let document_dirty = self.is_document_dirty();
        let selection = self.capture_source_selection_snapshot(cx);
        let view_mode = self.view_mode;
        let generation = self.workspace.file_operation_generation.wrapping_add(1);
        self.workspace.file_operation_generation = generation;
        if let Some(dialog) = self.workspace.operation_dialog.as_mut() {
            dialog.running = true;
            dialog.error = None;
        }
        self.workspace.operation_error = None;
        let worker_plan = plan.clone();
        self.workspace.file_operation_task =
            Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
                // 当前文档路径可能来自 UNC/慢盘别名；规范化与真正执行必须共用后台阶段，
                // 否则“确认移动”仍会在 GPUI 回调先卡一次 metadata。
                let (active_path, affects_dirty_document, result) = cx
                    .background_spawn(async move {
                        let active_path = active_path_hint.as_ref().map(|path| {
                            dunce::canonicalize(path)
                                .ok()
                                .unwrap_or_else(|| path.clone())
                        });
                        let affects_dirty_document = document_dirty
                            && active_path.as_ref().is_some_and(|current| {
                                current.starts_with(&worker_plan.source)
                                    || worker_plan
                                        .rewrites
                                        .iter()
                                        .any(|rewrite| rewrite.before_path == *current)
                            });
                        let result = if affects_dirty_document {
                            Err(anyhow::anyhow!(
                                "workspace operation blocked by dirty document"
                            ))
                        } else {
                            worker_plan.execute()
                        };
                        (active_path, affects_dirty_document, result)
                    })
                    .await;
                let _ = this.update(cx, |editor, cx| {
                    if editor.workspace.file_operation_generation != generation {
                        return;
                    }
                    editor.workspace.file_operation_task = None;
                    if affects_dirty_document {
                        let message = cx
                            .global::<crate::i18n::I18nManager>()
                            .strings()
                            .workspace_operation_dirty_error
                            .clone();
                        if from_dialog {
                            if let Some(dialog) = editor.workspace.operation_dialog.as_mut() {
                                dialog.running = false;
                                dialog.error = Some(message);
                            }
                        } else {
                            editor.workspace.operation_error = Some(message);
                        }
                    } else {
                        match result {
                            Ok(()) => editor.finish_workspace_move(
                                &plan,
                                active_path.as_deref(),
                                &selection,
                                view_mode,
                                cx,
                            ),
                            Err(error) => {
                                if from_dialog {
                                    if let Some(dialog) = editor.workspace.operation_dialog.as_mut()
                                    {
                                        dialog.running = false;
                                        dialog.error = Some(error.to_string());
                                    }
                                } else {
                                    editor.workspace.operation_error = Some(error.to_string());
                                }
                            }
                        }
                    }
                    cx.notify();
                    cx.refresh_windows();
                });
            }));
        cx.notify();
    }
}
