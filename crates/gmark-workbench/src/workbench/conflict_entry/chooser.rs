// @author kongweiguang

use super::*;

impl Workbench {
    /// Records the qualifications for handling subsequent conflict events that are triggered manually. This path will not be used for background storage purposes.
    pub(in super::super) fn note_manual_save_pending(&mut self, item_id: PaneItemId) {
        let now = Instant::now();
        self.modal_aux
            .pending_manual_saves
            .retain(|_, at| now.duration_since(*at) <= MANUAL_SAVE_CONFLICT_WINDOW);
        self.modal_aux.pending_manual_saves.insert(item_id, now);
    }

    /// Consume the manual save conflict qualification once; for events that are not manually saved or are due to timeout, return false. No pop-up should be displayed.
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

    /// Has removed an entry from the list of items that require manual saving. The entry has either been successfully saved or its actions have been completed.
    pub(in super::super) fn clear_manual_save_pending(&mut self, item_id: PaneItemId) {
        self.modal_aux.pending_manual_saves.remove(&item_id);
    }

    /// Open the small box and advance to the next generation. If the generation number does not match that of the old background task, it will be discarded to prevent writing back to the new generation.
    pub(super) fn open_conflict_chooser_modal(
        &mut self,
        modal: ConflictChooserModal,
        cx: &mut Context<Self>,
    ) {
        self.modal_aux.conflict_modal_generation =
            self.modal_aux.conflict_modal_generation.wrapping_add(1);
        self.open_modal(ModalDialogState::ConflictChooser(modal), cx);
    }

    /// The confirmation box is now open, and the original document has been frozen. The old box contains errors, but the current edits remain intact.
    pub(super) fn open_conflict_chooser(
        &mut self,
        target: ConflictChooserTarget,
        cx: &mut Context<Self>,
    ) {
        self.open_conflict_chooser_modal(ConflictChooserModal::new(target), cx);
    }

    /// Open the small box indicating the current status of the activity. "Checking" indicates that preparations are in progress, while "Working" indicates that data is being written to disk or the location is being determined.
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

    /// Current generation; the backend task callback confirms that this instance still corresponds to the current generation.
    pub(super) fn conflict_modal_generation(&self) -> u64 {
        self.modal_aux.conflict_modal_generation
    }

    /// Determine whether the background callback still points to that unchanged small box.
    pub(super) fn modal_generation_is_current(&self, generation: u64) -> bool {
        self.modal_aux.conflict_modal_generation == generation
            && matches!(
                self.overlays.modal(),
                Some(ModalDialogState::ConflictChooser(_))
            )
    }

    /// When preparing for the conflict binding in the background, open the "Checking" box: Cancel to stop observing, without writing to disk; after completion, update according to the generation.
    // Reason: The boundary needs to pass the state and context separately when calling it. The parameters are removed once a stable context object is obtained.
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

    /// Backend preparation completed: Only those small boxes that are updated while still matching the target criteria will be updated. Any conflicts or errors will be resolved through safe channels.
    // Reason: The boundary needs to pass the state and context separately when calling it. The parameters are removed once a stable context object is obtained.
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
            // Tags/windows have been closed: The notification box is dismissed, and any closing processes that might have been ongoing are also terminated. No notifications will be displayed anymore.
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
                // In the checking stage, the only option is to cancel focusing. After returning to the "View Differences/Save Copies" mode, it will revert to the default security setting.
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

    /// For entry point allocation: Modify the conflict by enabling the "C" comparison tab; for external deletions, enable a security confirmation dialog box. Invalid entries will not be allowed.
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
            // If port C is unavailable, return to the security interface at this stage. It is not allowed to revert to the previous state with the old difference mode.
            self.open_conflict_chooser(target, cx);
        }
        true
    }

    /// Save and intercept: For known conflicts, use the memory-based approach to display a small warning message directly. When disk information is unavailable, display a small warning message in the background for further observation.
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

    /// When the command completion encounters conflicts, it will switch to the protected replica. Otherwise, it will first check for completion.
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

    /// Only when saving for the first time is a conflict detected: Only manual saving triggers the activation of qualifications. Open the "Checking" box to complete the binding process in the backend.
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
            // Automatic saving/background detection, or refreshing the status without pop-up windows or overwriting the current interactions and focus.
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

    /// Open a small box that binds to the original document for the close/exit process; complete memory binding will open it directly, otherwise the background completion will not block the UI.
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

    /// Handling small frame actions; Working mode prohibits cancel/reentrancy. In Checking mode, only cancel operations are allowed. Only in Ready mode can normal actions be accepted.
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
                        // The comparison page saving is completed independently by the C tag. The
                        // original closing process has been clearly terminated, and the host has
                        // been notified to avoid leaving any hanging closed queues without any
                        // notifications.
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

    /// Return the current copy of the small box payload, to avoid conflicts with continuing to borrow the overlay stack and performing other operations after reading.
    pub(super) fn conflict_chooser_state(&self) -> Option<ConflictChooserModal> {
        match self.overlays.modal() {
            Some(ModalDialogState::ConflictChooser(modal)) => Some(modal.clone()),
            _ => None,
        }
    }

    /// Modify the status of small boxes in place. Only those small boxes that still exist will be updated, thereby preventing late callbacks from causing the closure of already closed cards.
    pub(super) fn update_conflict_chooser(
        &mut self,
        update: impl FnOnce(&mut ConflictChooserModal),
    ) {
        if let Some(ModalDialogState::ConflictChooser(modal)) = self.overlays.modal_mut() {
            update(modal);
        }
    }

    /// Cancel the small box: If there is an active close process, all documents will be terminated and retained. Otherwise, only the card will be closed, and the original focus will be restored.
    pub(super) fn cancel_conflict_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.finish_conflict_chooser(window, cx);
        }
    }

    /// The small window can be closed, but the context of the closing process remains unchanged. The caller is responsible for initiating or terminating the closing process.
    pub(super) fn finish_conflict_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.overlays.close_modal(window, cx);
        cx.notify();
    }
}
