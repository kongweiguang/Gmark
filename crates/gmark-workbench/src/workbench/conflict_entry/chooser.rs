// @author kongweiguang

use super::*;

impl Workbench {
    /// 记录手动保存触发的后续冲突事件资格；后台保存不会调用此路径。
    pub(in super::super) fn note_manual_save_pending(&mut self, item_id: PaneItemId) {
        let now = Instant::now();
        self.modal_aux
            .pending_manual_saves
            .retain(|_, at| now.duration_since(*at) <= MANUAL_SAVE_CONFLICT_WINDOW);
        self.modal_aux.pending_manual_saves.insert(item_id, now);
    }

    /// 消费一次手动保存冲突资格；非手动保存或超时事件返回 false，不得弹窗。
    pub(super) fn consume_manual_save_pending(&mut self, item_id: PaneItemId) -> bool {
        let now = Instant::now();
        self.modal_aux
            .pending_manual_saves
            .retain(|_, at| now.duration_since(*at) <= MANUAL_SAVE_CONFLICT_WINDOW);
        self.modal_aux
            .pending_manual_saves
            .remove(&item_id)
            .is_some()
    }

    /// 清除某条目待定手动保存资格（成功保存或事件已处理）。
    pub(in super::super) fn clear_manual_save_pending(&mut self, item_id: PaneItemId) {
        self.modal_aux.pending_manual_saves.remove(&item_id);
    }

    /// 打开小框并推进模态代次；旧后台任务完成时代次不匹配即丢弃，避免写回新模态。
    pub(super) fn open_conflict_chooser_modal(
        &mut self,
        modal: ConflictChooserModal,
        cx: &mut Context<Self>,
    ) {
        self.modal_aux.conflict_modal_generation =
            self.modal_aux.conflict_modal_generation.wrapping_add(1);
        self.open_modal(ModalDialogState::ConflictChooser(modal), cx);
    }

    /// 打开就绪小框并冻结原文档目标；清掉旧小框错误但保留当前编辑。
    pub(super) fn open_conflict_chooser(
        &mut self,
        target: ConflictChooserTarget,
        cx: &mut Context<Self>,
    ) {
        self.open_conflict_chooser_modal(ConflictChooserModal::new(target), cx);
    }

    /// 打开指定活动状态的小框（Checking 用于后台准备，Working 用于写盘/选址）。
    pub(super) fn open_conflict_chooser_with_activity(
        &mut self,
        target: ConflictChooserTarget,
        activity: ConflictChooserActivity,
        cx: &mut Context<Self>,
    ) {
        let mut modal = ConflictChooserModal::new(target);
        modal.set_activity(activity);
        self.open_conflict_chooser_modal(modal, cx);
    }

    /// 当前小框代次；后台任务回调凭此确认自身仍对应当前小框。
    pub(super) fn conflict_modal_generation(&self) -> u64 {
        self.modal_aux.conflict_modal_generation
    }

    /// 判断后台回调是否仍指向当前未替换的小框。
    pub(super) fn modal_generation_is_current(&self, generation: u64) -> bool {
        self.modal_aux.conflict_modal_generation == generation
            && matches!(
                self.overlays.modal(),
                Some(ModalDialogState::ConflictChooser(_))
            )
    }

    /// 在后台准备冲突绑定时打开 Checking 小框：取消可中止观察，不写盘；完成后按代次更新。
    // 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_chooser_with_background_prepare(
        &mut self,
        item_id: Option<PaneItemId>,
        document_id: DocumentId,
        path: PathBuf,
        fallback_revision: DocumentRevision,
        target: ConflictChooserTarget,
        mode: ConflictPrepareMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        self.open_conflict_chooser_with_activity(target, ConflictChooserActivity::Checking, cx);
        let generation = self.conflict_modal_generation();
        let expected_path = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match mode {
                        ConflictPrepareMode::ObserveOnly => {
                            observe_conflict_background(host.as_ref(), document_id, &path)
                        }
                        ConflictPrepareMode::Discover => discover_conflict_background(
                            host.as_ref(),
                            document_id,
                            &path,
                            fallback_revision,
                        ),
                    }
                })
                .await;
            let _ = this.update_in(cx, |workbench, window, cx| {
                workbench.finish_conflict_prepare(
                    generation,
                    item_id,
                    document_id,
                    &expected_path,
                    result,
                    window,
                    cx,
                );
            });
        })
        .detach();
        true
    }

    /// 后台准备完成：只更新代次仍匹配且目标一致的小框；冲突解除/错误按安全路径收口。
    // 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_conflict_prepare(
        &mut self,
        generation: u64,
        item_id: Option<PaneItemId>,
        document_id: DocumentId,
        path: &Path,
        result: Result<Option<ConflictEntrySnapshot>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_generation_is_current(generation) {
            return;
        }
        let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal() else {
            return;
        };
        if modal.target.document_id != document_id
            || !same_conflict_path(&modal.target.path, path)
            || modal.activity != ConflictChooserActivity::Checking
        {
            return;
        }
        if let Some(item_id) = item_id
            && self.pane_tree.find_item(item_id).is_none()
        {
            // 标签/窗口已关闭：收口小框并中止可能存在的关闭流程，不留下悬挂等待。
            if self.active_close.is_some() {
                self.cancel_close_workflow(window, cx);
            } else {
                self.finish_conflict_chooser(window, cx);
            }
            return;
        }
        match result {
            Ok(Some(snapshot)) => {
                self.update_conflict_chooser(|modal| {
                    apply_snapshot_to_modal_target(modal, snapshot);
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.error = None;
                });
                // Checking 阶段只有取消可聚焦；恢复 Ready 后回到默认安全“查看差异/另存副本”。
                self.overlays.request_modal_default_focus();
                cx.notify();
            }
            Ok(None) => self.handle_conflict_disappeared(window, cx),
            Err(error) => {
                let message = write_failed_notice(cx, &error);
                self.update_conflict_chooser(|modal| {
                    modal.set_activity(ConflictChooserActivity::Ready);
                    modal.set_error(message);
                });
                cx.notify();
            }
        }
    }

    /// 入口点击分派：修改冲突打开 C 的比较标签；外删改开安全操作小框，不提供无效入口。
    pub(super) fn open_conflict_entry_for_target(
        &mut self,
        target: ConflictChooserTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if target.kind == ConflictChooserKind::Deleted {
            self.open_conflict_chooser(target, cx);
            return true;
        }
        if !self.open_conflict_diff_for_target(&target, window, cx) {
            // C 端口不可用时退回本阶段安全小框，禁止回流旧差异模态。
            self.open_conflict_chooser(target, cx);
        }
        true
    }

    /// 保存拦截：已知冲突优先用内存绑定直接开小框；缺少磁盘身份时开 Checking 小框后台观察。
    pub(in super::super) fn intercept_conflicted_save(
        &mut self,
        item: &AnyPaneItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ) {
            return true;
        }
        let Some(document_id) = item.shared_document_id(cx) else {
            return false;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, &path) else {
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let pane_tab = self.pane_tree.find_item(item.item_id());
        let target = frozen_target(item, document_id, &snapshot, pane_tab, false, cx);
        if snapshot.is_complete() {
            self.open_conflict_chooser(target, cx);
        } else {
            let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
            self.open_chooser_with_background_prepare(
                Some(item.item_id()),
                document_id,
                path,
                fallback_revision,
                target,
                ConflictPrepareMode::ObserveOnly,
                window,
                cx,
            );
        }
        true
    }

    /// 直接另存命令命中冲突时走受保护副本：完整内存绑定直接进入选址；否则先 Checking 补全。
    pub(in super::super) fn intercept_conflicted_save_as(
        &mut self,
        item: &AnyPaneItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(document_id) = item.shared_document_id(cx) else {
            return false;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, &path) else {
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let pane_tab = self.pane_tree.find_item(item.item_id());
        let target = frozen_target(item, document_id, &snapshot, pane_tab, false, cx);
        if snapshot.is_complete() {
            self.begin_conflict_save_copy(ConflictChooserModal::new(target), window, cx, false);
        } else {
            let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
            self.open_chooser_with_background_prepare(
                Some(item.item_id()),
                document_id,
                path,
                fallback_revision,
                target,
                ConflictPrepareMode::ObserveOnly,
                window,
                cx,
            );
        }
        true
    }

    /// 首次保存才发现冲突：仅手动保存触发资格生效；打开 Checking 小框后台补全绑定。
    pub(crate) fn handle_external_conflict_overlay_event(
        &mut self,
        item_id: Option<PaneItemId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item_id) = item_id else {
            cx.notify();
            return;
        };
        let item = self
            .pane_tree
            .find_item(item_id)
            .and_then(|(pane_id, tab_id)| self.pane_tree.tab(pane_id, tab_id))
            .map(|entry| entry.item.clone());
        let Some(item) = item else {
            cx.notify();
            return;
        };
        let is_manual = self.consume_manual_save_pending(item_id);
        if !is_manual || self.overlays.has_modal() {
            // 自动保存/后台检测或已有模态只刷新状态重绘，不弹窗、不覆盖当前交互与焦点。
            cx.notify();
            return;
        }
        let Some(host) = conflict_host(cx) else {
            cx.notify();
            return;
        };
        let Some(document_id) = item.shared_document_id(cx) else {
            cx.notify();
            return;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            cx.notify();
            return;
        };
        let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
        let snapshot = host
            .conflict_state(document_id, &path)
            .map(|observation| ConflictEntrySnapshot::from_observation(&observation))
            .unwrap_or_else(|| ConflictEntrySnapshot {
                kind: ConflictChooserKind::Modified,
                document_revision: fallback_revision,
                path: path.clone(),
                disk_identity: None,
            });
        let pane_tab = self.pane_tree.find_item(item_id);
        let target = frozen_target(&item, document_id, &snapshot, pane_tab, false, cx);
        self.open_chooser_with_background_prepare(
            Some(item_id),
            document_id,
            path,
            fallback_revision,
            target,
            ConflictPrepareMode::Discover,
            window,
            cx,
        );
    }

    /// 为关闭/退出流程打开绑定原文档的小框；完整内存绑定直接打开，否则后台补全不阻塞 UI。
    pub(in super::super) fn open_conflict_chooser_for_close(
        &mut self,
        document_id: DocumentId,
        target_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let single_target = self
            .active_close
            .as_ref()
            .and_then(|workflow| workflow.single_target);
        let Some(item) = self.find_representative_item(document_id, single_target, cx) else {
            return false;
        };
        let fallback_revision = item.content_revision(cx).unwrap_or(DocumentRevision(0));
        let cached = host
            .conflict_state(document_id, &target_path)
            .or_else(|| host.conflict_state(document_id, &item.file_path(cx)?))
            .map(|observation| ConflictEntrySnapshot::from_observation(&observation));
        let (snapshot, mode) = match cached {
            Some(snapshot) if snapshot.is_complete() => (snapshot, None),
            Some(snapshot) => (snapshot, Some(ConflictPrepareMode::ObserveOnly)),
            None => (
                ConflictEntrySnapshot {
                    kind: ConflictChooserKind::Modified,
                    document_revision: fallback_revision,
                    path: target_path.clone(),
                    disk_identity: None,
                },
                Some(ConflictPrepareMode::Discover),
            ),
        };
        let pane_tab = self.pane_tree.find_item(item.item_id());
        let target = frozen_target(&item, document_id, &snapshot, pane_tab, true, cx);
        if let Some(mode) = mode {
            self.open_chooser_with_background_prepare(
                Some(item.item_id()),
                document_id,
                target_path,
                fallback_revision,
                target,
                mode,
                window,
                cx,
            )
        } else {
            self.open_conflict_chooser(target, cx);
            true
        }
    }

    /// 处理小框动作；Working 禁止取消/重入，Checking 只允许取消，Ready 才接受普通动作。
    pub(in super::super) fn handle_conflict_chooser_action(
        &mut self,
        action: ConflictChooserAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ModalDialogState::ConflictDraftClose(modal)) = self.overlays.modal().cloned() {
            match action {
                ConflictChooserAction::Cancel | ConflictChooserAction::Back => {
                    self.finish_conflict_chooser(window, cx);
                }
                ConflictChooserAction::Confirm => {
                    self.finish_conflict_chooser(window, cx);
                    self.resume_close_after_conflict_draft(modal, window, cx);
                }
                _ => {}
            }
            return;
        }
        let Some(data) = self.conflict_chooser_state() else {
            return;
        };
        if data.activity == ConflictChooserActivity::Working {
            return;
        }
        if action == ConflictChooserAction::Cancel {
            self.cancel_conflict_chooser(window, cx);
            return;
        }
        if data.activity != ConflictChooserActivity::Ready {
            return;
        }
        match action {
            ConflictChooserAction::Cancel => {}
            ConflictChooserAction::ToggleMore => {
                self.update_conflict_chooser(|modal| modal.toggle_more());
                cx.notify();
            }
            ConflictChooserAction::Back => {
                self.update_conflict_chooser(|modal| modal.back());
                cx.notify();
            }
            ConflictChooserAction::ViewDiff => {
                if data.is_deleted() {
                    return;
                }
                if self.open_conflict_diff_for_target(&data.target, window, cx) {
                    self.finish_conflict_chooser(window, cx);
                    if data.target.close_flow && self.active_close.is_some() {
                        // 比较页保存由 C 独立标签完成，原关闭流程明确中止并通知宿主，
                        // 避免留下无弹窗推进的悬挂关闭队列。
                        self.cancel_close_workflow(window, cx);
                    }
                }
            }
            ConflictChooserAction::UseDisk => {
                if data.is_deleted() {
                    return;
                }
                self.update_conflict_chooser(|modal| {
                    modal.request_confirm(ConflictConfirmKind::UseDisk)
                });
                cx.notify();
            }
            ConflictChooserAction::Overwrite => {
                let kind = if data.is_deleted() {
                    ConflictConfirmKind::Recreate
                } else {
                    ConflictConfirmKind::Overwrite
                };
                self.update_conflict_chooser(|modal| modal.request_confirm(kind));
                cx.notify();
            }
            ConflictChooserAction::SaveCopy => {
                self.begin_conflict_save_copy(data, window, cx, true)
            }
            ConflictChooserAction::SafeClose => {
                self.safe_close_conflicted_document(&data.target, window, cx)
            }
            ConflictChooserAction::Confirm => {
                self.start_confirmed_conflict_action(data, window, cx)
            }
        }
    }

    /// 返回当前小框载荷副本，避免读取后继续借用浮层栈与执行其它操作冲突。
    pub(super) fn conflict_chooser_state(&self) -> Option<ConflictChooserModal> {
        match self.overlays.modal() {
            Some(ModalDialogState::ConflictChooser(modal)) => Some(modal.clone()),
            _ => None,
        }
    }

    /// 原地修改小框状态；只更新仍存在的小框，防止迟到回调写回已关闭卡片。
    pub(super) fn update_conflict_chooser(
        &mut self,
        update: impl FnOnce(&mut ConflictChooserModal),
    ) {
        if let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal_mut() {
            update(modal);
        }
    }

    /// 取消小框：有活动关闭流程时中止并保留全部文档，否则只关卡片并恢复原焦点。
    pub(super) fn cancel_conflict_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.finish_conflict_chooser(window, cx);
        }
    }

    /// 关闭小框但不改动关闭流程上下文；调用方负责推进或中止活动关闭流程。
    pub(super) fn finish_conflict_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.overlays.close_modal(window, cx);
        cx.notify();
    }
}
