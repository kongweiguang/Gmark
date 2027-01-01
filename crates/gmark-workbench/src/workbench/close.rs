// @author kongweiguang

//! Single tag, pane, and entire window closure workflows, as well as user decision-making processes (rooting out BUGs-01 and BUG-02).
//!
//! - Close the target `(PaneId, TabId)` with a single tag. Discard any dirty tags that are not saved during modifications, to avoid accidentally affecting other panes.
//! - Deduplicate all documents by traversing the entire `PaneTree` and saving each dirty document
//!   using `gmark_application::workflows::CloseWorkflowState` and `DocumentId`.
//! - Any tag that is set to `Saving` / `Reloading` / `ActiveIme` will be explicitly intercepted by `can_detach(cx)`.

use std::collections::HashMap;
use std::path::PathBuf;

use gmark_application::workflows::{
    CloseTargetScope, CloseWorkflowState, CloseWorkflowStep, DirtyDocumentCandidate,
    EncodingConversionDecision, ExternalConflictDecision,
};
use gmark_document_runtime::DocumentId;
use gpui::{Context, SharedString, Window};

use crate::contracts::{DetachGuard, NoticeLevel};
use crate::i18n::current_i18n;
use crate::overlay::{ConflictDraftCloseModal, ModalDialogState, UnsavedChangesModal};
use crate::pane_tree::{PaneId, TabId};

use super::modal_actions::EncodingConfirmationCheck;
use super::{Workbench, WorkbenchEvent};

/// The immediate result of the request to close the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseRequestOutcome {
    /// No unsaved conflicts or shared documents were found. All relevant views currently hold ownership of those documents, so the closing process was successfully completed.
    ClosedImmediately,
    /// There are some dirty documents that need to be confirmed. A window-level modal pop-up has appeared, waiting for the user to take action.
    PromptingUser { dirty_count: usize },
    /// Blocked by the gate `can_detach` of the target item. The original state remains unchanged.
    Blocked(DetachGuard),
    /// The target pane or tab does not exist.
    NotFound,
}

/// Close the results obtained after each step of the process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseStepOutcome {
    /// All saving/discarding operations are completed. The target pane/window has been cleaned up.
    Completed,
    /// Currently, the process is stuck in the step of saving the file path, confirmation of the encoding method, or handling external conflicts. The system is waiting for user input.
    AwaitingUserInput,
    /// If the save fails or the user cancels it, the process will be terminated, and all unclosed documents will be retained.
    Aborted(String),
}

/// The only ongoing workflow context that can be closed on the workbench currently.
#[derive(Clone, Debug)]
pub(super) struct ActiveCloseWorkflow {
    pub(super) id: uuid::Uuid,
    pub(super) state: CloseWorkflowState,
    pub(super) single_target: Option<(PaneId, TabId)>,
    pub(super) pane_target: Option<PaneId>,
}

impl Workbench {
    /// Prevent the closure of the entry when an unresolved conflict/difficulty window exists, to avoid the new closure process overwriting the current review.
    fn block_close_during_open_diff(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<CloseRequestOutcome> {
        let open_diff = matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ExternalConflict(_) | ModalDialogState::DocumentDiff(_))
        );
        if !open_diff {
            return None;
        }
        let strings = current_i18n(cx);
        let message = if crate::i18n::is_chinese_strings(&strings) {
            "请先处理当前差异冲突，再执行关闭或退出"
        } else {
            "Resolve the open diff conflict before closing or quitting"
        };
        self.push_notice(NoticeLevel::Warning, SharedString::from(message), cx);
        Some(CloseRequestOutcome::Blocked(DetachGuard::Saving))
    }

    /// Count the number of independent Diff drafts that were not saved during the shutdown process. The read-only memory model does not trigger any disk queries.
    fn conflict_draft_count_in_scope(
        &self,
        scope: CloseTargetScope,
        target: Option<(PaneId, TabId)>,
        pane_target: Option<PaneId>,
        cx: &Context<Self>,
    ) -> usize {
        let mut count = 0usize;
        let mut check = |item: &crate::contracts::AnyPaneItem| {
            if crate::document_diff::has_unsaved_draft(item, cx) {
                count += 1;
            }
        };
        match scope {
            CloseTargetScope::SingleTab { .. } => {
                if let Some((pane, tab)) = target
                    && let Some(entry) = self.pane_tree.tab(pane, tab)
                {
                    check(&entry.item);
                }
            }
            CloseTargetScope::Pane { .. } => {
                if let Some(pane) = pane_target
                    && let Some(leaf) = self.pane_tree.pane(pane)
                {
                    for entry in leaf.tabs() {
                        check(&entry.item);
                    }
                }
            }
            CloseTargetScope::Window => {
                for (_, entry) in self.pane_tree.all_tabs() {
                    check(&entry.item);
                }
            }
        }
        count
    }

    /// When canceling the closed range that includes manual changes, first confirm with a light tap; if canceled and stopped, continue with the original cancellation of the gate.
    fn prompt_conflict_draft_close_if_needed(
        &mut self,
        scope: CloseTargetScope,
        target: Option<(PaneId, TabId)>,
        pane_target: Option<PaneId>,
        cx: &mut Context<Self>,
    ) -> Option<CloseRequestOutcome> {
        let draft_count = self.conflict_draft_count_in_scope(scope, target, pane_target, cx);
        if draft_count == 0 {
            return None;
        }
        self.open_modal(
            ModalDialogState::ConflictDraftClose(ConflictDraftCloseModal {
                scope,
                pane_id: pane_target,
                pane_tab: target,
                draft_count,
            }),
            cx,
        );
        Some(CloseRequestOutcome::PromptingUser {
            dirty_count: draft_count,
        })
    }

    /// Filter out those candidates with suspicious Diff tags. This feature prevents the deletion of items due to incorrect confirmation from the top-level drafts, thereby avoiding unnecessary pop-ups during the saving process.
    fn filter_conflict_diff_candidates(
        &self,
        candidates: Vec<DirtyDocumentCandidate>,
        cx: &Context<Self>,
    ) -> Vec<DirtyDocumentCandidate> {
        candidates
            .into_iter()
            .filter(|candidate| {
                !self.pane_tree.all_tabs().into_iter().any(|(pane, entry)| {
                    pane.short_u64() == candidate.pane_id
                        && entry.tab_id.short_u64() == candidate.tab_id
                        && crate::document_diff::is_conflict_diff_item(&entry.item, cx)
                })
            })
            .collect()
    }

    /// When the independent conflict dialog box or draft confirmation is open, keep the current interaction to prevent the modal state from being overwritten by newly closed requests.
    fn close_blocked_by_conflict_modal(&self) -> bool {
        matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ConflictChooser(_) | ModalDialogState::ConflictDraftClose(_))
        )
    }

    /// Request to close the specified `(pane_id, tab_id)`; strictly lock the target tag, and never reference active tags (completely fix BUG-01).
    pub fn request_close_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.tab(pane_id, tab_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if self.close_blocked_by_conflict_modal() {
            return CloseRequestOutcome::PromptingUser { dirty_count: 0 };
        }
        // The attachment of the gate occurs before the draft confirmation. The Diff tags in the saved/IME combination are directly blocked, without displaying a discard box first.
        if let Some(entry) = self.pane_tree.tab(pane_id, tab_id) {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        let scope = CloseTargetScope::SingleTab {
            pane_id: pane_id.short_u64(),
            tab_id: tab_id.short_u64(),
        };
        if let Some(outcome) =
            self.prompt_conflict_draft_close_if_needed(scope, Some((pane_id, tab_id)), None, cx)
        {
            return outcome;
        }
        self.request_close_tab_inner(pane_id, tab_id, window, cx)
    }

    /// After the draft is confirmed, continue to close the single tag. The old difference mode and attached gate will still be used, and there will be no need to reconfirm the draft again.
    pub(super) fn request_close_tab_inner(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.tab(pane_id, tab_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if let Some(outcome) = self.block_close_during_open_diff(cx) {
            return outcome;
        }
        let Some(entry) = self.pane_tree.tab(pane_id, tab_id) else {
            return CloseRequestOutcome::NotFound;
        };
        let guard = entry.item.can_detach(cx);
        if !guard.is_allowed() {
            self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
            return CloseRequestOutcome::Blocked(guard);
        }

        let scope = CloseTargetScope::SingleTab {
            pane_id: pane_id.short_u64(),
            tab_id: tab_id.short_u64(),
        };
        let candidates = self.filter_conflict_diff_candidates(
            self.pane_tree
                .collect_dirty_candidates(scope, Some((pane_id, tab_id)), cx),
            cx,
        );
        let needs_prompt = candidates
            .iter()
            .any(|candidate| candidate.owned_leases >= candidate.total_leases);
        if !needs_prompt {
            self.finish_close_single_tab(pane_id, tab_id, window, cx);
            return CloseRequestOutcome::ClosedImmediately;
        }

        let workflow = CloseWorkflowState::begin(scope, candidates);
        self.begin_close_workflow(workflow, Some((pane_id, tab_id)), None, window, cx)
    }

    /// Request to close the specified non-root pane and all its tabs.
    pub fn request_close_pane(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.pane(pane_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if self.close_blocked_by_conflict_modal() {
            return CloseRequestOutcome::PromptingUser { dirty_count: 0 };
        }
        if let Some(leaf) = self.pane_tree.pane(pane_id) {
            for entry in leaf.tabs() {
                let guard = entry.item.can_detach(cx);
                if !guard.is_allowed() {
                    self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                    return CloseRequestOutcome::Blocked(guard);
                }
            }
        }
        let scope = CloseTargetScope::Pane {
            pane_id: pane_id.short_u64(),
        };
        if let Some(outcome) =
            self.prompt_conflict_draft_close_if_needed(scope, None, Some(pane_id), cx)
        {
            return outcome;
        }
        self.request_close_pane_inner(pane_id, window, cx)
    }

    /// After the draft is confirmed, the pane will be closed. The process of saving documents attached to the gate and dirty documents remains unchanged.
    pub(super) fn request_close_pane_inner(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.pane(pane_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if let Some(outcome) = self.block_close_during_open_diff(cx) {
            return outcome;
        }
        let Some(leaf) = self.pane_tree.pane(pane_id) else {
            return CloseRequestOutcome::NotFound;
        };
        for entry in leaf.tabs() {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        let scope = CloseTargetScope::Pane {
            pane_id: pane_id.short_u64(),
        };
        let candidates = self.filter_conflict_diff_candidates(
            self.pane_tree.collect_dirty_candidates(scope, None, cx),
            cx,
        );
        // First, aggregate all leases contained in this pane based on DocumentId, and then compare
        // them with the total_leases of the entire tree. This prevents data from being accidentally
        // filtered out due to individual instances being smaller than others when two or more views
        // containing the same dirty documents are displayed in the same pane.
        let mut pane_owned_by_doc: HashMap<DocumentId, usize> = HashMap::new();
        for candidate in &candidates {
            *pane_owned_by_doc.entry(candidate.document_id).or_insert(0) += candidate.owned_leases;
        }
        let filtered: Vec<_> = candidates
            .into_iter()
            .filter(|candidate| {
                pane_owned_by_doc
                    .get(&candidate.document_id)
                    .copied()
                    .unwrap_or(0)
                    >= candidate.total_leases
            })
            .collect();
        if filtered.is_empty() {
            self.finish_close_pane_tabs(pane_id, window, cx);
            return CloseRequestOutcome::ClosedImmediately;
        }
        let workflow = CloseWorkflowState::begin(scope, filtered);
        self.begin_close_workflow(workflow, None, Some(pane_id), window, cx)
    }

    /// Request to close the entire window: Traverse the entire `PaneTree` and deduplicate all dirty documents using `DocumentId` (to completely fix BUG-02).
    pub fn request_close_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        self.request_close_window_with_mode(false, window, cx)
    }

    /// Special coordination for exiting windows across different windows: Documents shared among
    /// multiple windows should also be considered as items requiring approval (BUG-026). This
    /// prevents Window A from being closed prematurely due to `owned_leases < total_leases`, when
    /// both Window A and B are sharing the same dirty documents.
    pub fn request_close_window_for_quit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        self.request_close_window_with_mode(true, window, cx)
    }

    fn request_close_window_with_mode(
        &mut self,
        include_cross_window_shared: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.close_blocked_by_conflict_modal() {
            return CloseRequestOutcome::PromptingUser { dirty_count: 0 };
        }
        for (_, entry) in self.pane_tree.all_tabs() {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        if let Some(outcome) =
            self.prompt_conflict_draft_close_if_needed(CloseTargetScope::Window, None, None, cx)
        {
            return outcome;
        }
        self.request_close_window_inner_with_mode(include_cross_window_shared, window, cx)
    }

    /// After the draft is confirmed, the entire window will be closed. The status of independent diff candidates is determined based on the draft confirmation process. Other dirty documents will still be notified as usual.
    pub(super) fn request_close_window_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        self.request_close_window_inner_with_mode(false, window, cx)
    }

    fn request_close_window_inner_with_mode(
        &mut self,
        include_cross_window_shared: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if let Some(outcome) = self.block_close_during_open_diff(cx) {
            return outcome;
        }
        for (_, entry) in self.pane_tree.all_tabs() {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        let scope = CloseTargetScope::Window;
        let mut candidates = self.filter_conflict_diff_candidates(
            self.pane_tree.collect_dirty_candidates(scope, None, cx),
            cx,
        );
        if include_cross_window_shared {
            for candidate in &mut candidates {
                // Force the quit prompt on shared dirty documents so no window closes early.
                if candidate.owned_leases < candidate.total_leases {
                    candidate.owned_leases = candidate.total_leases;
                }
            }
        }
        let workflow = CloseWorkflowState::begin(scope, candidates);
        self.begin_close_workflow(workflow, None, None, window, cx)
    }

    /// When the user selects "Save and Close" in the confirmation window without saving it, proceed with `DocumentId` to deduplicate the data, persist it to disk, and complete the closing process.
    pub fn confirm_close_save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, CloseWorkflowState::choose_save_all)
    }

    /// If the user chooses "Discard Without Saving" in the confirmation window, only the documents within the specified range will be discarded. The system will also notify the associated views to restore the checkpoint.
    pub fn confirm_close_discard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, CloseWorkflowState::choose_discard_all)
    }

    /// The user specifies a new target path for the currently unnamed document, and continues to save it in that location.
    pub fn provide_close_save_as_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, |state| state.provide_save_as_path(path))
    }

    /// Users have confirmed the non-UTF-8 encoding conversion strategy for the current document, and now can proceed with saving the queue.
    ///
    /// Whether through buttons, accessible actions, or public APIs, the process starts with closing
    /// the pop-up window to verify the identity of the target path, document, and local revisions.
    /// When the revisions expire, a pop-up will appear asking for reconfirmation. No queue will be
    /// pushed to persist to disk.
    pub fn confirm_close_encoding_conversion(
        &mut self,
        decision: EncodingConversionDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        if !matches!(decision, EncodingConversionDecision::Cancel) {
            match self.check_encoding_confirmation(window, cx) {
                EncodingConfirmationCheck::Ready { .. } => {}
                EncodingConfirmationCheck::StaleRefreshed => {
                    return CloseStepOutcome::AwaitingUserInput;
                }
                EncodingConfirmationCheck::Invalid => {
                    if self.active_close.is_some() {
                        self.cancel_close_workflow(window, cx);
                    }
                    return CloseStepOutcome::Aborted(
                        "encoding confirmation target changed or is stale".to_owned(),
                    );
                }
            }
        }
        self.advance_active_close(window, cx, |state| {
            state.confirm_encoding_conversion(decision)
        })
    }

    /// The user has decided on the method to handle conflicts with external disks in the current document, and now can proceed with saving the queue.
    pub fn resolve_close_external_conflict(
        &mut self,
        decision: ExternalConflictDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, |state| {
            state.resolve_external_conflict(decision)
        })
    }

    /// Cancel the currently closed process, close the modal window, and restore the original focus. If the entire window is closed, notify the host to stop the exit queue.
    pub fn cancel_close_workflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_window_close = self.active_close.take().is_some_and(|mut workflow| {
            let is_window = workflow.state.scope() == CloseTargetScope::Window;
            let _ = workflow.state.choose_cancel();
            is_window
        });
        self.modal_aux.clear();
        let _ = self.overlays.close_modal(window, cx);
        if was_window_close {
            cx.emit(WorkbenchEvent::WindowCloseAborted);
        }
        cx.notify();
    }

    /// Returns the number of deduplicate dirty documents that are currently waiting to be closed in the workflow.
    #[must_use]
    pub fn pending_close_dirty_count(&self) -> usize {
        self.active_close
            .as_ref()
            .map(|workflow| workflow.state.dirty_documents().len())
            .unwrap_or(0)
    }

    fn advance_active_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        transition: impl FnOnce(
            &mut CloseWorkflowState,
        )
            -> Result<CloseWorkflowStep, gmark_application::WorkflowTransitionError>,
    ) -> CloseStepOutcome {
        let Some(mut workflow) = self.active_close.take() else {
            return CloseStepOutcome::Aborted("no active close workflow".to_owned());
        };
        match transition(&mut workflow.state) {
            Ok(step) => self.drive_close_step(workflow, step, window, cx),
            Err(error) => {
                self.active_close = Some(workflow);
                CloseStepOutcome::Aborted(error.to_string())
            }
        }
    }

    fn begin_close_workflow(
        &mut self,
        workflow: CloseWorkflowState,
        single_target: Option<(PaneId, TabId)>,
        pane_target: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        match workflow.initial_step() {
            CloseWorkflowStep::CloseReady => {
                self.complete_close_target(
                    workflow.scope(),
                    single_target,
                    pane_target,
                    window,
                    cx,
                );
                CloseRequestOutcome::ClosedImmediately
            }
            CloseWorkflowStep::PromptUser { dirty_count } => {
                let strings = current_i18n(cx);
                let summary = if dirty_count == 1 {
                    let name = workflow
                        .dirty_documents()
                        .first()
                        .map(|task| task.display_name.as_str())
                        .unwrap_or("document");
                    SharedString::from(
                        strings
                            .shell
                            .unsaved_changes_single_template
                            .replace("{name}", name),
                    )
                } else {
                    SharedString::from(
                        strings
                            .shell
                            .unsaved_changes_multi_template
                            .replace("{count}", &dirty_count.to_string()),
                    )
                };
                let modal = ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: workflow.scope(),
                    target_pane_tab: single_target,
                    dirty_count,
                    summary,
                });
                self.active_close = Some(ActiveCloseWorkflow {
                    id: uuid::Uuid::new_v4(),
                    state: workflow,
                    single_target,
                    pane_target,
                });
                self.open_modal(modal, cx);
                CloseRequestOutcome::PromptingUser { dirty_count }
            }
            CloseWorkflowStep::Aborted { reason } => {
                self.push_notice(NoticeLevel::Warning, SharedString::from(reason), cx);
                CloseRequestOutcome::NotFound
            }
            _ => CloseRequestOutcome::NotFound,
        }
    }
}
