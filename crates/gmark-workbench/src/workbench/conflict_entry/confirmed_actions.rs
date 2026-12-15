// @author kongweiguang

use super::*;

impl Workbench {
    /// 二次确认动作：门禁通过后立即切 Working 并移交后台观察与写盘，防双击重入。
    pub(super) fn start_confirmed_conflict_action(
        &mut self,
        data: ConflictChooserModal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(confirm) = data.confirm else {
            return;
        };
        if data.is_deleted() && confirm == ConflictConfirmKind::UseDisk {
            return;
        }
        if !data.is_deleted() && confirm == ConflictConfirmKind::Recreate {
            return;
        }
        // 使用磁盘版本与外删重建都以原始编码/格式恢复目标文件，不要求先走 UTF-8 转换；
        // 覆盖已修改磁盘仍受未确认编码锁定门禁保护。
        if let Some(blocked) = write_gate_notice(
            self,
            &data.target,
            matches!(
                confirm,
                ConflictConfirmKind::UseDisk | ConflictConfirmKind::Recreate
            ),
            cx,
        ) {
            self.update_conflict_chooser(|modal| modal.set_error(blocked));
            cx.notify();
            return;
        }
        let Some(host) = conflict_host(cx) else {
            let message = notice_text(
                cx,
                "冲突写入端口不可用，无法写入磁盘",
                "The conflict write port is unavailable; cannot write to disk",
            );
            self.update_conflict_chooser(|modal| modal.set_error(message));
            cx.notify();
            return;
        };
        let expected = expected_from_target(&data.target);
        let generation = self.conflict_modal_generation();
        self.update_conflict_chooser(|modal| {
            modal.set_activity(ConflictChooserActivity::Working);
            modal.error = None;
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    run_confirmed_action_background(host, expected, confirm)
                })
                .await;
            let _ = this.update_in(cx, |workbench, window, cx| {
                workbench
                    .finish_confirmed_conflict_background(generation, confirm, outcome, window, cx);
            });
        })
        .detach();
    }

    /// 后台确认动作完成：只回收当前代次写盘模态；成功才清冲突/推进关闭，失败保留可重试。
    pub(super) fn finish_confirmed_conflict_background(
        &mut self,
        generation: u64,
        confirm: ConflictConfirmKind,
        outcome: ConflictActionOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.activity != ConflictChooserActivity::Working || modal.confirm.is_none() {
            return;
        }
        let modal_data = modal.clone();
        match outcome {
            ConflictActionOutcome::Done => {
                self.finish_confirmed_conflict_action(modal_data, confirm, window, cx)
            }
            ConflictActionOutcome::Stale(fresh) => {
                let message =
                    SharedString::from(current_i18n(cx).shell.conflict_chooser_stale.clone());
                match fresh {
                    Some(snapshot) => {
                        self.update_conflict_chooser(|modal| {
                            apply_snapshot_to_modal_target(modal, snapshot);
                            modal.confirm = None;
                            modal.more_open = true;
                            modal.set_activity(ConflictChooserActivity::Ready);
                            modal.set_error(message.clone());
                        });
                        self.push_notice(NoticeLevel::Warning, message, cx);
                        cx.notify();
                    }
                    None => self.handle_conflict_disappeared(window, cx),
                }
            }
            ConflictActionOutcome::Failed(error) => {
                let message = write_failed_notice(cx, &error);
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.set_error(message);
                });
                cx.notify();
            }
            ConflictActionOutcome::ObserveFailed(error) => {
                let message = notice_text(
                    cx,
                    &format!("无法复查冲突目标：{error}"),
                    &format!("Unable to re-check the conflict target: {error}"),
                );
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.set_error(message);
                });
                cx.notify();
            }
        }
    }

    /// 写前观察发现冲突已消失：不自动写盘，中止旧动作/关闭并保留编辑。
    pub(super) fn handle_conflict_disappeared(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = SharedString::from(current_i18n(cx).shell.conflict_chooser_stale.clone());
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.finish_conflict_chooser(window, cx);
        }
        self.push_notice(NoticeLevel::Warning, message, cx);
        cx.notify();
    }

    /// 端口写成功后关闭小框并推进关闭流程（重载在外层按既有中止语义处理）。
    pub(super) fn finish_confirmed_conflict_action(
        &mut self,
        data: ConflictChooserModal,
        confirm: ConflictConfirmKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !data.target.close_flow || self.active_close.is_none() {
            self.finish_conflict_chooser(window, cx);
            return;
        }
        if confirm == ConflictConfirmKind::UseDisk {
            self.finish_conflict_chooser(window, cx);
            self.cancel_close_workflow(window, cx);
            return;
        }
        self.finish_conflict_chooser(window, cx);
        let Some(mut workflow) = self.active_close.take() else {
            return;
        };
        match workflow
            .state
            .resolve_external_conflict(ExternalConflictDecision::OverwriteDisk)
        {
            Ok(CloseWorkflowStep::ExecuteSave { document_id, .. })
                if document_id == data.target.document_id =>
            {
                // 端口已完成受保护写盘，跳过重复 execute_save，仅推进关闭队列。
                match workflow.state.mark_current_saved() {
                    Ok(next) => {
                        let _ = self.drive_close_step(workflow, next, window, cx);
                    }
                    Err(error) => {
                        self.active_close = Some(workflow);
                        self.push_notice(
                            NoticeLevel::Error,
                            SharedString::from(error.to_string()),
                            cx,
                        );
                    }
                }
            }
            Ok(step) => {
                let _ = self.drive_close_step(workflow, step, window, cx);
            }
            Err(error) => {
                self.active_close = Some(workflow);
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// 另存副本：保持小框 Working 并弹出原生选址；选定后后台复核写入，取消恢复就绪小框。
    pub(super) fn begin_conflict_save_copy(
        &mut self,
        data: ConflictChooserModal,
        window: &mut Window,
        cx: &mut Context<Self>,
        reopen_on_cancel: bool,
    ) {
        let target = data.target.clone();
        if !matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ) {
            self.open_conflict_chooser_with_activity(
                target.clone(),
                ConflictChooserActivity::Working,
                cx,
            );
        }
        self.update_conflict_chooser(|modal| {
            modal.more_open = true;
            modal.error = None;
            modal.set_activity(ConflictChooserActivity::Working);
        });
        cx.notify();
        let generation = self.conflict_modal_generation();
        let default_dir = target
            .path
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| self.workspace_slot.workspace_root())
            .unwrap_or_else(std::env::temp_dir);
        let suggested = copy_file_name(&target.path);
        let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        let window_handle = window.window_handle();
        let entity = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            let response = prompt.await;
            let _ = window_handle.update(cx, |_, window, cx| match response {
                Ok(Ok(Some(path))) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        workbench.start_conflict_save_copy_task(
                            generation,
                            target.clone(),
                            path,
                            window,
                            cx,
                        );
                    });
                }
                Ok(Ok(None)) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        workbench.finish_save_copy_prompt_cancel(
                            generation,
                            reopen_on_cancel,
                            window,
                            cx,
                        );
                    });
                }
                Ok(Err(error)) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        let message = write_failed_notice(cx, &error.to_string());
                        workbench.finish_save_copy_prompt_error(generation, message, window, cx);
                    });
                }
                Err(_) => {
                    let _ = entity.update(cx, |workbench, cx| {
                        workbench.finish_save_copy_prompt_cancel(
                            generation,
                            reopen_on_cancel,
                            window,
                            cx,
                        );
                    });
                }
            });
        })
        .detach();
    }

    /// 原生选址取消：从 Working 恢复就绪小框；直接另存命令取消时直接关闭小框。
    pub(super) fn finish_save_copy_prompt_cancel(
        &mut self,
        generation: u64,
        reopen_on_cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        if reopen_on_cancel {
            self.update_conflict_chooser(|modal| {
                modal.set_activity(ConflictChooserActivity::Ready);
                modal.error = None;
            });
            cx.notify();
        } else {
            self.finish_conflict_chooser(window, cx);
        }
    }

    /// 原生选址失败：保留小框可重试并显示本地化错误。
    pub(super) fn finish_save_copy_prompt_error(
        &mut self,
        generation: u64,
        message: SharedString,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        self.update_conflict_chooser(|modal| {
            modal.set_activity(ConflictChooserActivity::Ready);
            modal.set_error(message);
        });
        cx.notify();
    }

    /// 选定路径后在后台复核冻结原文档并执行 save_copy，避免 UI 线程锁等待/大文件复制。
    pub(super) fn start_conflict_save_copy_task(
        &mut self,
        generation: u64,
        target: ConflictChooserTarget,
        destination: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.activity != ConflictChooserActivity::Working
            || modal.target.document_id != target.document_id
            || !same_conflict_path(&modal.target.path, &target.path)
        {
            return;
        }
        let fail = |this: &mut Self, message: SharedString, cx: &mut Context<Self>| {
            this.update_conflict_chooser(|modal| {
                modal.set_activity(ConflictChooserActivity::Ready);
                modal.more_open = true;
                modal.set_error(message);
            });
            cx.notify();
        };
        if target_item(self, &target, cx).is_none() {
            fail(
                self,
                SharedString::from(
                    current_i18n(cx)
                        .shell
                        .conflict_chooser_target_missing
                        .clone(),
                ),
                cx,
            );
            return;
        }
        if let Some(blocked) = write_gate_notice(self, &target, true, cx) {
            fail(self, blocked, cx);
            return;
        }
        let Some(host) = conflict_host(cx) else {
            let message = notice_text(
                cx,
                "冲突写入端口不可用，无法另存副本",
                "The conflict write port is unavailable; cannot save a copy",
            );
            fail(self, message, cx);
            return;
        };
        let expected = expected_from_target(&target);
        let destination_for_task = destination.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    run_save_copy_background(host, expected, destination_for_task)
                })
                .await;
            let _ = this.update_in(cx, |workbench, window, cx| {
                workbench.finish_save_copy_background(
                    generation,
                    target,
                    destination,
                    outcome,
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    /// 后台副本完成：成功才关闭小框/推进关闭队列；过期刷新绑定、失败保留小框可重试。
    // 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_save_copy_background(
        &mut self,
        generation: u64,
        target: ConflictChooserTarget,
        destination: PathBuf,
        outcome: ConflictActionOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.activity != ConflictChooserActivity::Working {
            return;
        }
        match outcome {
            ConflictActionOutcome::Done => {
                self.finish_conflict_chooser(window, cx);
                let strings = current_i18n(cx);
                let message = SharedString::from(
                    strings
                        .shell
                        .conflict_chooser_saved_copy
                        .replace("{path}", &destination.display().to_string()),
                );
                if target.close_flow && self.active_close.is_some() {
                    self.resume_close_after_save_copy(&target, destination, message, window, cx);
                } else {
                    self.push_notice(NoticeLevel::Info, message, cx);
                }
                cx.notify();
            }
            ConflictActionOutcome::Stale(fresh) => {
                let message =
                    SharedString::from(current_i18n(cx).shell.conflict_chooser_stale.clone());
                match fresh {
                    Some(snapshot) => {
                        self.update_conflict_chooser(|modal| {
                            apply_snapshot_to_modal_target(modal, snapshot);
                            modal.set_activity(ConflictChooserActivity::Ready);
                            modal.more_open = true;
                            modal.set_error(message.clone());
                        });
                        self.push_notice(NoticeLevel::Warning, message, cx);
                        cx.notify();
                    }
                    None => self.handle_conflict_disappeared(window, cx),
                }
            }
            ConflictActionOutcome::Failed(error) => {
                let message = write_failed_notice(cx, &error);
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.more_open = true;
                    modal.set_error(message);
                });
                cx.notify();
            }
            ConflictActionOutcome::ObserveFailed(error) => {
                let message = notice_text(
                    cx,
                    &format!("无法复查冲突目标：{error}"),
                    &format!("Unable to re-check the conflict target: {error}"),
                );
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.more_open = true;
                    modal.set_error(message);
                });
                cx.notify();
            }
        }
    }
}
