// @author kongweiguang

//! Close the step executor of the workflow: save, discard, restore checkpoint notifications, and unmount the final target.

use gmark_application::workflows::{CloseTargetScope, CloseWorkflowStep, DirtyDocumentTask};
use gmark_document_runtime::DocumentId;
use gpui::{Context, SharedString, Window};

use crate::contracts::{AnyPaneItem, DiscardOutcome, NoticeLevel};
use crate::i18n::current_i18n;
use crate::overlay::{EncodingConversionModal, ModalDialogState};
use crate::pane_tree::{PaneId, PaneTabEntry, TabId};

use super::close::{ActiveCloseWorkflow, CloseStepOutcome};
use super::{Workbench, WorkbenchEvent};

impl Workbench {
    pub(super) fn drive_close_step(
        &mut self,
        mut workflow: ActiveCloseWorkflow,
        mut step: CloseWorkflowStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        let is_window = workflow.state.scope() == CloseTargetScope::Window;
        loop {
            match step {
                CloseWorkflowStep::ExecuteSave {
                    document_id,
                    target_path,
                    convert_to_utf8,
                } => {
                    let Some(item) =
                        self.find_representative_item(document_id, workflow.single_target, cx)
                    else {
                        let _ = workflow
                            .state
                            .mark_current_failed("document handle missing");
                        return self.abort_close_modal(
                            is_window,
                            "document handle missing",
                            window,
                            cx,
                        );
                    };
                    match item.execute_save(&target_path, convert_to_utf8, window, cx) {
                        Ok(()) => match workflow.state.mark_current_saved() {
                            Ok(next) => step = next,
                            Err(error) => {
                                return self.abort_close_modal(
                                    is_window,
                                    &error.to_string(),
                                    window,
                                    cx,
                                );
                            }
                        },
                        Err(error) => {
                            let msg = error.to_string();
                            let _ = workflow.state.mark_current_failed(&msg);
                            let outcome = self.abort_close_modal(is_window, &msg, window, cx);
                            self.push_notice(NoticeLevel::Error, SharedString::from(msg), cx);
                            return outcome;
                        }
                    }
                }
                CloseWorkflowStep::ExecuteDiscard { documents } => {
                    if let Err(reason) =
                        self.execute_discard_tasks(&documents, workflow.single_target, cx)
                    {
                        self.push_notice(
                            NoticeLevel::Error,
                            SharedString::from(reason.clone()),
                            cx,
                        );
                        return self.abort_close_modal(is_window, &reason, window, cx);
                    }
                    self.complete_close_target(
                        workflow.state.scope(),
                        workflow.single_target,
                        workflow.pane_target,
                        window,
                        cx,
                    );
                    return CloseStepOutcome::Completed;
                }
                CloseWorkflowStep::CloseReady => {
                    self.complete_close_target(
                        workflow.state.scope(),
                        workflow.single_target,
                        workflow.pane_target,
                        window,
                        cx,
                    );
                    return CloseStepOutcome::Completed;
                }
                CloseWorkflowStep::PromptSaveAs { document_id, .. } => {
                    self.active_close = Some(workflow);
                    if self.trigger_host_save_as(true, Some(document_id), window, cx) {
                        let _ = self.overlays.close_modal(window, cx);
                    }
                    cx.notify();
                    return CloseStepOutcome::AwaitingUserInput;
                }
                CloseWorkflowStep::PromptUser { .. } => {
                    self.active_close = Some(workflow);
                    cx.notify();
                    return CloseStepOutcome::AwaitingUserInput;
                }
                CloseWorkflowStep::PromptExternalConflict {
                    document_id,
                    target_path,
                } => {
                    let target_item_id = self
                        .find_representative_item(document_id, workflow.single_target, cx)
                        .map(|item| item.item_id());
                    self.active_close = Some(workflow);
                    if cx
                        .try_global::<crate::contracts::ConflictHostHandle>()
                        .is_some()
                    {
                        if self.open_conflict_chooser_for_close(
                            document_id,
                            target_path,
                            window,
                            cx,
                        ) {
                            return CloseStepOutcome::AwaitingUserInput;
                        }
                        // When a new conflict host is installed, the return of the old difference mode is prohibited. If the binding cannot be frozen, the process will be terminated and a prompt will be displayed.
                        let message = crate::workbench::conflict_entry::notice_text(
                            cx,
                            "无法建立冲突绑定，请重新保存或查看差异",
                            "Could not bind the conflict; save again or view the differences",
                        );
                        if let Some(mut workflow) = self.active_close.take() {
                            let is_window = workflow.state.scope() == CloseTargetScope::Window;
                            let _ = workflow.state.choose_cancel();
                            if is_window {
                                cx.emit(WorkbenchEvent::WindowCloseAborted);
                            }
                        }
                        let _ = self.overlays.close_modal(window, cx);
                        self.push_notice(NoticeLevel::Warning, message, cx);
                        return CloseStepOutcome::AwaitingUserInput;
                    }
                    // No conflicting hosts in the fallback: Keep the simple three-button conflict confirmation window.
                    let strings = current_i18n(cx);
                    let message = strings
                        .shell
                        .external_change_disk_modified_template
                        .replace("{path}", &target_path.display().to_string());
                    self.open_modal_bound(
                        ModalDialogState::ExternalConflict(crate::overlay::ExternalConflictModal {
                            document_id,
                            target_path,
                            message: SharedString::from(message),
                        }),
                        target_item_id,
                        cx,
                    );
                    return CloseStepOutcome::AwaitingUserInput;
                }
                CloseWorkflowStep::PromptEncodingConversion {
                    document_id,
                    target_path,
                    encoding,
                } => {
                    let target_item_id = self
                        .find_representative_item(document_id, workflow.single_target, cx)
                        .map(|item| item.item_id());
                    self.active_close = Some(workflow);
                    self.open_modal_bound(
                        ModalDialogState::EncodingConversion(EncodingConversionModal {
                            document_id,
                            target_path,
                            encoding,
                        }),
                        target_item_id,
                        cx,
                    );
                    return CloseStepOutcome::AwaitingUserInput;
                }
                CloseWorkflowStep::Aborted { reason } => {
                    return self.abort_close_modal(is_window, &reason, window, cx);
                }
            }
        }
    }

    fn abort_close_modal(
        &mut self,
        is_window: bool,
        reason: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        let _ = self.overlays.close_modal(window, cx);
        if is_window {
            cx.emit(WorkbenchEvent::WindowCloseAborted);
        }
        cx.notify();
        CloseStepOutcome::Aborted(reason.to_owned())
    }

    fn execute_discard_tasks(
        &self,
        documents: &[DirtyDocumentTask],
        single_target: Option<(PaneId, TabId)>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        for task in documents {
            if !task.can_discard_safely() {
                continue;
            }
            let Some(item) = self.find_representative_item(task.document_id, single_target, cx)
            else {
                return Err(format!(
                    "cannot discard missing document {:?}",
                    task.document_id
                ));
            };
            match item.discard_unsaved(task.owned_leases, cx) {
                Ok(DiscardOutcome::LeaseMismatch {
                    expected_owned_leases,
                    actual_total_leases,
                }) => {
                    return Err(format!(
                        "lease mismatch while discarding {:?}: expected {expected_owned_leases}, actual {actual_total_leases}",
                        task.document_id
                    ));
                }
                Ok(_) => {}
                Err(error) => return Err(error.to_string()),
            }

            let related = self.pane_tree.items_for_document(task.document_id, cx);
            if related.is_empty() {
                item.checkpoint_discarded_recovery(cx)
                    .map_err(|error| error.to_string())?;
            } else {
                for (_, _, view_item) in related {
                    view_item
                        .checkpoint_discarded_recovery(cx)
                        .map_err(|error| error.to_string())?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn find_representative_item(
        &self,
        document_id: DocumentId,
        single_target: Option<(PaneId, TabId)>,
        cx: &Context<Self>,
    ) -> Option<AnyPaneItem> {
        if let Some(entry) = single_target.and_then(|(pid, tid)| self.pane_tree.tab(pid, tid))
            && Self::effective_document_id(entry, cx) == document_id
        {
            return Some(entry.item.clone());
        }

        self.pane_tree
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| Self::effective_document_id(entry, cx) == document_id)
            .map(|(_, entry)| entry.item.clone())
    }

    fn effective_document_id(entry: &PaneTabEntry, cx: &Context<Self>) -> DocumentId {
        entry
            .item
            .shared_document_id(cx)
            .unwrap_or_else(|| DocumentId::from_uuid(entry.tab_id.as_uuid()))
    }

    pub(super) fn complete_close_target(
        &mut self,
        scope: CloseTargetScope,
        single_target: Option<(PaneId, TabId)>,
        pane_target: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.overlays.close_modal(window, cx);
        match scope {
            CloseTargetScope::SingleTab { .. } => {
                if let Some((pane_id, tab_id)) = single_target {
                    self.finish_close_single_tab(pane_id, tab_id, window, cx);
                }
            }
            CloseTargetScope::Pane { .. } => {
                if let Some(pane_id) = pane_target {
                    self.finish_close_pane_tabs(pane_id, window, cx);
                }
            }
            CloseTargetScope::Window => {
                self.window_close_completed = true;
                cx.emit(WorkbenchEvent::WindowCloseCompleted);
            }
        }
        cx.notify();
    }

    /// Close all tags within the specified pane (close each record one by one). Empty non-root leaf
    /// nodes will automatically fold into their sibling boundaries. Even if the window is closed
    /// and reduced to a single empty leaf node, the window will never be closed. Instead, the focus
    /// will be moved back to the workbench root handle, allowing access to the empty state welcome
    /// page.
    pub(super) fn finish_close_pane_tabs(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin_documents = self
            .pane_tree
            .pane(pane_id)
            .map(|leaf| {
                leaf.tabs()
                    .iter()
                    .filter_map(|entry| {
                        crate::document_diff::conflict_diff_origin_document_id(&entry.item, cx)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let (tab_ids, document_ids): (Vec<TabId>, Vec<DocumentId>) = self
            .pane_tree
            .pane(pane_id)
            .map(|leaf| {
                let tab_ids = leaf.tabs().iter().map(|entry| entry.tab_id).collect();
                let mut document_ids = Vec::new();
                for entry in leaf.tabs() {
                    if let Some(document_id) = entry.item.shared_document_id(cx)
                        && !document_ids.contains(&document_id)
                    {
                        document_ids.push(document_id);
                    }
                }
                (tab_ids, document_ids)
            })
            .unwrap_or_default();
        if tab_ids.is_empty() {
            let _ = self.pane_tree.close_pane(pane_id);
        } else {
            for tab_id in tab_ids {
                if let Ok(removed) = self.pane_tree.close_tab_entry(pane_id, tab_id) {
                    self.record_closed_tab(pane_id, &removed, cx);
                }
            }
        }
        for document_id in document_ids {
            self.forget_diff_document_if_unmounted(document_id, cx);
        }
        if !self.focus_first_conflict_origin(&origin_documents, window, cx) {
            self.restore_focus_after_tab_close(window, cx);
        }
        cx.notify();
    }

    pub(super) fn finish_close_single_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closed_entry = self.pane_tree.tab(pane_id, tab_id);
        let document_id = closed_entry.and_then(|entry| entry.item.shared_document_id(cx));
        let origin = closed_entry.and_then(|entry| {
            crate::document_diff::conflict_diff_origin_document_id(&entry.item, cx)
        });
        if let Ok(removed) = self.pane_tree.close_tab_entry(pane_id, tab_id) {
            self.record_closed_tab(pane_id, &removed, cx);
        }
        if let Some(document_id) = document_id {
            self.forget_diff_document_if_unmounted(document_id, cx);
        }
        if !origin
            .map(|document_id| self.focus_first_conflict_origin(&[document_id], window, cx))
            .unwrap_or(false)
        {
            self.restore_focus_after_tab_close(window, cx);
        }
        cx.notify();
    }

    /// After closing the independent Diff tab, it is preferred to return to the original document tab that is still mounted. This aligns with the focus expectation of "not losing the original document during comparison".
    fn focus_first_conflict_origin(
        &mut self,
        origins: &[DocumentId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let focused_pane = self.focused_pane_id();
        let mut fallback = None;
        for origin in origins {
            for (pane_id, tab_id, _item) in self.pane_tree.items_for_document(*origin, cx) {
                if pane_id == focused_pane {
                    fallback = Some((pane_id, tab_id));
                    break;
                }
                if fallback.is_none() {
                    fallback = Some((pane_id, tab_id));
                }
            }
            if fallback.is_some() {
                break;
            }
        }
        if let Some((pane_id, tab_id)) = fallback {
            let _ = self.set_active_tab(pane_id, tab_id, window, cx);
            true
        } else {
            false
        }
    }

    /// When the tag or pane is closed, the focus is synchronized: If there is still a focused document, it will be focused on that document. If there are no tags, the focus will immediately revert to `self.focus_handle` to ensure that the shortcut keys remain available in the empty state.
    fn restore_focus_after_tab_close(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.pane_tree.focused_item() {
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }
}
