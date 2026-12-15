// @author kongweiguang

use super::*;

impl Workbench {
    /// 启动后台捕获与差异计算；相同 generation 之外的迟到结果会被完成回调丢弃。
    pub(super) fn begin_document_diff(
        &mut self,
        request: DiffRequest,
        close_flow: bool,
        auto_opened: bool,
        target_item_id: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = Self::document_diff_host(cx) else {
            return false;
        };
        self.clear_document_diff_state();
        self.modal_aux.next_diff_generation = self.modal_aux.next_diff_generation.wrapping_add(1);
        let generation = self.modal_aux.next_diff_generation;
        let cancel = DiffCancellation::new();
        let dialog = Arc::new(DiffDialogState::loading(
            request.scenario,
            request.document_id,
            request.target_path.clone(),
        ));
        self.modal_aux.document_diff = Some(Arc::new(ActiveDocumentDiff {
            request: request.clone(),
            target_item_id,
            dialog,
            generation,
            cancel: cancel.clone(),
            preview_cancel: DiffCancellation::new(),
            preview_generation: 0,
            close_flow,
            auto_opened,
        }));
        let host_task = Arc::clone(&host);
        let cancel_task = cancel;
        let request_task = request;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let capture = match request_task.scenario {
                        DiffScenario::ExternalConflict => {
                            let Some(document_id) = request_task.document_id else {
                                return Err("missing document id".to_owned());
                            };
                            host_task
                                .capture_external_conflict(document_id, &request_task.target_path)?
                        }
                        DiffScenario::RecoveryComparison => {
                            let Some(document_id) = request_task.document_id else {
                                return Ok(None);
                            };
                            match host_task.capture_recovery_conflict(document_id) {
                                Ok(Some(capture)) => capture,
                                Ok(None) => return Ok(None),
                                Err(error) => return Err(error),
                            }
                        }
                        DiffScenario::FileComparison => {
                            let Some(left) = request_task.left_path.as_ref() else {
                                return Err("missing left comparison path".to_owned());
                            };
                            let Some(right) = request_task.right_path.as_ref() else {
                                return Err("missing right comparison path".to_owned());
                            };
                            host_task.capture_files(left, right)?
                        }
                    };
                    if let Some(outcome) = degraded_oversize_outcome(&capture) {
                        return Ok(Some(ComputedDiff { capture, outcome }));
                    }
                    match compute_diff(
                        &capture.old,
                        &capture.new,
                        &DEFAULT_DIFF_BUDGET,
                        &cancel_task,
                    ) {
                        Ok(outcome) => Ok(Some(ComputedDiff { capture, outcome })),
                        Err(DiffError::Cancelled) => Ok(None),
                        Err(error) => Err(error.to_string()),
                    }
                })
                .await;
            let _ = this.update(cx, |workbench, cx| {
                workbench.finish_document_diff_capture(generation, result, cx);
            });
        })
        .detach();
        true
    }

    /// 后台差异任务完成：只在 generation 仍匹配时安装结果，自动恢复无差异时静默跳过。
    pub(super) fn finish_document_diff_capture(
        &mut self,
        generation: u64,
        result: Result<Option<ComputedDiff>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.modal_aux.document_diff.as_ref().map(Arc::clone) else {
            return;
        };
        if active.generation != generation {
            return;
        }
        match result {
            Ok(Some(ComputedDiff { capture, outcome })) => {
                let review = DiffReview::new(capture, outcome);
                if active.auto_opened && review.is_identical() {
                    self.clear_document_diff_state();
                    cx.notify();
                    return;
                }
                if active.auto_opened {
                    let document_id = review.capture().document_id.unwrap_or_default();
                    let target_path = review.capture().target_path.clone().unwrap_or_default();
                    let message = current_i18n(cx).recovery_conflict_status.clone();
                    self.open_modal(
                        ModalDialogState::ExternalConflict(ExternalConflictModal {
                            document_id,
                            target_path,
                            message: SharedString::from(message),
                        }),
                        cx,
                    );
                    let mut restored = (*active).clone();
                    let mut dialog = (*restored.dialog).clone();
                    dialog.scenario = review.scenario();
                    dialog.document_id = review.capture().document_id;
                    if let Some(path) = review.capture().target_path.clone() {
                        dialog.target_path = path;
                    }
                    dialog.loading = false;
                    dialog.error = None;
                    dialog.status = None;
                    dialog.review = Some(review);
                    restored.dialog = Arc::new(dialog);
                    self.modal_aux.document_diff = Some(Arc::new(restored));
                    cx.notify();
                } else {
                    self.replace_document_diff_review(generation, review, cx);
                }
            }
            Ok(None) => {
                if active.auto_opened {
                    self.clear_document_diff_state();
                    cx.notify();
                } else {
                    let dialog = DiffDialogState::failed(
                        active.request.scenario,
                        active.request.document_id,
                        active.request.target_path.clone(),
                        notice_text(cx, "差异计算已取消", "Diff calculation cancelled").to_string(),
                    );
                    self.set_diff_dialog(generation, dialog, cx);
                }
            }
            Err(error) => {
                if active.auto_opened {
                    self.clear_document_diff_state();
                    cx.notify();
                    return;
                }
                // 捕获失败必须保留失败态弹窗以提供重试、另存为与身份复核后覆盖，
                // 不能清空 diff 状态后让旧弹窗落回被宿主门禁永久拒绝的不可达分支。
                let dialog = DiffDialogState::failed(
                    active.request.scenario,
                    active.request.document_id,
                    active.request.target_path.clone(),
                    error,
                );
                self.set_diff_dialog(generation, dialog, cx);
            }
        }
    }

    /// 在相同 generation 下安装新的弹窗态，避免取消后旧任务覆盖新目标。
    pub(super) fn set_diff_dialog(
        &mut self,
        generation: u64,
        dialog: DiffDialogState,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.modal_aux.document_diff.as_mut()
            && active.generation == generation
        {
            let active = Arc::make_mut(active);
            active.dialog = Arc::new(dialog);
            cx.notify();
        }
    }

    /// 安装新的就绪审阅，同时保留当前 generation 与关闭流程关联。
    pub(super) fn replace_document_diff_review(
        &mut self,
        generation: u64,
        review: DiffReview,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.modal_aux.document_diff.as_mut()
            && active.generation == generation
        {
            let active = Arc::make_mut(active);
            let mut dialog = (*active.dialog).clone();
            dialog.scenario = review.scenario();
            dialog.document_id = review.capture().document_id;
            if let Some(path) = review.capture().target_path.clone() {
                dialog.target_path = path;
            }
            dialog.loading = false;
            dialog.error = None;
            dialog.status = None;
            dialog.review = Some(review);
            active.dialog = Arc::new(dialog);
            cx.notify();
        }
    }

    /// 重新捕获同一场景的最新快照并重新计算差异，使旧确认失效后必须重新确认。
    pub(in super::super) fn refresh_document_diff(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.modal_aux.document_diff.as_ref().map(Arc::clone) else {
            return;
        };
        let close_flow = active.close_flow;
        let auto_opened = active.auto_opened;
        let target_item_id = active.target_item_id;
        let request = active.request.clone();
        self.clear_document_diff_state();
        if !self.begin_document_diff(request, close_flow, auto_opened, target_item_id, cx) {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(
                    cx,
                    "差异宿主不可用，无法刷新",
                    "Diff host unavailable; cannot refresh",
                ),
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// 外部冲突入口：在旧冲突弹窗已展示后启动差异捕获，失败时自然保留旧安全回退。
    pub(in super::super) fn begin_external_conflict_diff(
        &mut self,
        document_id: DocumentId,
        target_path: PathBuf,
        close_flow: bool,
        target_item_id: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) {
        if target_path.as_os_str().is_empty() || Self::document_diff_host(cx).is_none() {
            return;
        }
        let request = DiffRequest {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(document_id),
            target_path,
            left_path: None,
            right_path: None,
        };
        self.begin_document_diff(request, close_flow, false, target_item_id, cx);
        cx.notify();
    }

    /// 挂载恢复文档后尝试捕获原文件对比；自动打开的差异无变化时不弹窗。
    pub(in super::super) fn maybe_begin_recovery_diff(
        &mut self,
        document_id: DocumentId,
        file_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.modal_aux.document_diff.is_some() || self.overlays.has_modal() {
            return;
        }
        let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) else {
            return;
        };
        let Some(host) = Self::document_diff_host(cx) else {
            return;
        };
        if !host.has_recovery_seed(document_id) {
            return;
        }
        let request = DiffRequest {
            scenario: DiffScenario::RecoveryComparison,
            document_id: Some(document_id),
            target_path: path,
            left_path: None,
            right_path: None,
        };
        let target_item_id = self
            .find_diff_target_item(document_id, cx)
            .map(|item| item.item_id());
        self.begin_document_diff(request, false, true, target_item_id, cx);
    }

    /// 弹出文件选择器并启动两个文本/Markdown 文件的差异对比。
    pub fn prompt_file_comparison(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if Self::document_diff_host(cx).is_none() {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(cx, "差异对比宿主尚未就绪", "Diff host is not available"),
                cx,
            );
            return;
        }
        let prompt_title = crate::i18n::document_diff_compare_files_prompt(&current_i18n(cx));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from(prompt_title)),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && paths.len() >= 2
            {
                let left = paths[0].clone();
                let right = paths[1].clone();
                let _ = this.update(cx, |workbench, cx| {
                    workbench.open_file_comparison(left, right, cx);
                });
            }
        })
        .detach();
    }

    /// 直接以两个路径打开文件对比，供命令入口、宿主与行为测试复用。
    pub fn open_file_comparison(&mut self, left: PathBuf, right: PathBuf, cx: &mut Context<Self>) {
        if Self::document_diff_host(cx).is_none() {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(cx, "差异对比宿主尚未就绪", "Diff host is not available"),
                cx,
            );
            return;
        }
        let request = DiffRequest {
            scenario: DiffScenario::FileComparison,
            document_id: None,
            target_path: right.clone(),
            left_path: Some(left.clone()),
            right_path: Some(right.clone()),
        };
        self.open_modal(
            ModalDialogState::DocumentDiff(DocumentDiffModal {
                left_path: left,
                right_path: right,
            }),
            cx,
        );
        if !self.begin_document_diff(request, false, false, None, cx) {
            self.close_modal_and_cleanup_after_diff_failure(cx);
        } else {
            cx.notify();
        }
    }

    /// 文件对比宿主不可用时关闭刚打开的占位弹窗并提示错误。
    pub(super) fn close_modal_and_cleanup_after_diff_failure(&mut self, cx: &mut Context<Self>) {
        self.clear_document_diff_state();
        self.modal_aux.clear();
        cx.notify();
    }

    /// 打开旧冲突弹窗占位并启动外部冲突差异捕获（保存/关闭/退出一致入口）。
    pub(in super::super) fn open_external_conflict_with_diff(
        &mut self,
        document_id: DocumentId,
        target_path: PathBuf,
        message: SharedString,
        close_flow: bool,
        target_item_id: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) {
        self.open_modal(
            ModalDialogState::ExternalConflict(ExternalConflictModal {
                document_id,
                target_path: target_path.clone(),
                message,
            }),
            cx,
        );
        self.begin_external_conflict_diff(document_id, target_path, close_flow, target_item_id, cx);
    }

    /// 统一分派差异弹窗动作；旧冲突弹窗无差异状态时仍委托原有三按钮行为。
    pub(in super::super) fn handle_document_diff_action(
        &mut self,
        action: DocumentDiffAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.modal_aux.document_diff.as_ref().map(Arc::clone) else {
            match action {
                DocumentDiffAction::Cancel => self.cancel_close_workflow(window, cx),
                DocumentDiffAction::Reload => self.handle_external_conflict_reload(window, cx),
                DocumentDiffAction::SaveAs => self.handle_external_conflict_save_as(window, cx),
                DocumentDiffAction::Overwrite | DocumentDiffAction::WriteDisk => {
                    self.handle_external_conflict_overwrite(window, cx);
                }
                _ => {}
            }
            return;
        };
        match action {
            DocumentDiffAction::PreviousBlock
            | DocumentDiffAction::NextBlock
            | DocumentDiffAction::SetChoice(_) => {
                self.update_document_diff_navigation(&active, action, cx);
            }
            DocumentDiffAction::Cancel => self.cancel_document_diff(window, cx),
            DocumentDiffAction::Refresh => self.refresh_document_diff(cx),
            DocumentDiffAction::ApplyMerge => self.apply_document_diff_merge(active, cx),
            DocumentDiffAction::WriteDisk => self.write_document_diff(active, window, cx),
            DocumentDiffAction::Overwrite => self.overwrite_document_diff(active, window, cx),
            DocumentDiffAction::SaveAs => self.save_as_document_diff(active, window, cx),
            DocumentDiffAction::Reload => self.reload_document_diff(active, window, cx),
        }
    }

    /// 原地更新块导航与逐块选择；选择变化只标记预览待生成，整文构建转入后台。
    pub(super) fn update_document_diff_navigation(
        &mut self,
        active: &ActiveDocumentDiff,
        action: DocumentDiffAction,
        cx: &mut Context<Self>,
    ) {
        let mut preview_request = None;
        let mut cancel_preview = false;
        if let Some(current) = self.modal_aux.document_diff.as_mut() {
            if current.generation != active.generation {
                return;
            }
            let current = Arc::make_mut(current);
            let dialog = Arc::make_mut(&mut current.dialog);
            if let Some(review) = dialog.review_mut() {
                match action {
                    DocumentDiffAction::PreviousBlock => {
                        let _ = review.previous_block();
                    }
                    DocumentDiffAction::NextBlock => {
                        let _ = review.next_block();
                    }
                    DocumentDiffAction::SetChoice(choice) => {
                        let previous = review.active_index().and_then(|index| review.choice(index));
                        if review.set_active_choice(choice) && previous != Some(choice) {
                            if review.is_preview_pending() {
                                preview_request =
                                    Some((review.outcome().clone(), review.choices().to_vec()));
                            } else {
                                cancel_preview = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some((outcome, choices)) = preview_request {
            self.start_document_diff_preview(active.generation, outcome, choices, cx);
        } else if cancel_preview
            && let Some(current) = self.modal_aux.document_diff.as_mut()
            && current.generation == active.generation
        {
            Arc::make_mut(current).preview_cancel.cancel();
        }
        cx.notify();
    }

    /// 启动可取消的后台合并预览；选择再次变化或弹窗关闭时旧任务立即失效。
    pub(super) fn start_document_diff_preview(
        &mut self,
        generation: u64,
        outcome: DiffOutcome,
        choices: Vec<BlockChoice>,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.modal_aux.document_diff.as_mut() else {
            return;
        };
        if current.generation != generation {
            return;
        }
        let current = Arc::make_mut(current);
        current.preview_cancel.cancel();
        let cancel = DiffCancellation::new();
        current.preview_cancel = cancel.clone();
        current.preview_generation = current.preview_generation.wrapping_add(1);
        let preview_generation = current.preview_generation;
        let task_choices = choices.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match outcome {
                        DiffOutcome::Complete(result) => {
                            build_merge_draft_cancellable(&result, &task_choices, &cancel)
                        }
                        DiffOutcome::Degraded(_) => Err(MergeError::ReadOnlyDiff),
                    }
                })
                .await;
            let _ = this.update(cx, |workbench, cx| {
                workbench.finish_document_diff_preview(
                    generation,
                    preview_generation,
                    &choices,
                    result,
                    cx,
                );
            });
        })
        .detach();
    }

    /// 安装与当前选择匹配的后台预览；迟到或已取消的结果绝不覆盖新选择。
    pub(super) fn finish_document_diff_preview(
        &mut self,
        generation: u64,
        preview_generation: u64,
        choices: &[BlockChoice],
        result: Result<crate::document_diff::MergeDraft, MergeError>,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.modal_aux.document_diff.as_mut() else {
            return;
        };
        if current.generation != generation || current.preview_generation != preview_generation {
            return;
        }
        let Some(mut review) = current.dialog.review().cloned() else {
            return;
        };
        if !review.install_preview(choices, result) {
            return;
        }
        let current = Arc::make_mut(current);
        let dialog = Arc::make_mut(&mut current.dialog);
        dialog.review = Some(review);
        cx.notify();
    }

    /// 取消差异弹窗：关闭流程同步取消状态机并通知宿主中止退出，普通场景直接恢复焦点。
    pub(super) fn cancel_document_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.close_modal_and_cleanup(window, cx);
        }
    }
}
