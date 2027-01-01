// @author kongweiguang

//! Application quit coordination.
//!
//! GPUI invokes action handlers while an editor entity is being updated. A quit
//! request made from that callback must therefore be scheduled for the next
//! application turn before it starts updating editor windows. This coordinator
//! owns that hand-off and keeps a single, idempotent quit intent for all menu,
//! shortcut, title-bar, and update-restart entry points.
//!
//! Multi-window invariant (BUG-001, BUG-026):
//! Pending dirty documents are tracked strictly per `WindowId` rather than in a
//! flat process-wide set. Closing Window B can NEVER resolve or mark Window A's
//! unresolved dirty documents as handled, and a document that remains dirty in
//! any live window is never treated as handled.

use std::collections::{BTreeMap, BTreeSet};

use gmark_document_runtime::DocumentId;
use gpui::{App, Global, WindowId};

/// Why the application is being asked to close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuitIntent {
    UserQuit,
    ApplyUpdate,
}

/// Observable lifecycle of the one in-flight application quit request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuitPhase {
    Idle,
    Scheduled,
    Evaluating,
    AwaitingUser,
    Handoff,
    Completed,
}

/// Result recorded for the most recent request or lifecycle transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuitRequestOutcome {
    Scheduled,
    AlreadyInProgress,
    Vetoed,
    Approved,
    Aborted,
}

/// Process-wide quit state. Keeping this separate from editor entities makes
/// multi-window requests idempotent and lets tests inspect the decision without
/// actually terminating their test process.
#[derive(Clone, Debug)]
pub(crate) struct QuitCoordinator {
    intent: Option<QuitIntent>,
    phase: QuitPhase,
    last_outcome: Option<QuitRequestOutcome>,
    /// Documents that already received a confirmed decision during this
    /// process-wide quit attempt and are no longer dirty anywhere.
    handled_documents: BTreeSet<DocumentId>,
    /// Documents currently represented by an unsaved-changes dialog, keyed by
    /// the exact `WindowId` displaying that dialog so closing another window can
    /// never silently swallow unresolved dirty documents (BUG-001).
    pending_by_window: BTreeMap<WindowId, BTreeSet<DocumentId>>,
}

impl Default for QuitCoordinator {
    fn default() -> Self {
        Self {
            intent: None,
            phase: QuitPhase::Idle,
            last_outcome: None,
            handled_documents: BTreeSet::new(),
            pending_by_window: BTreeMap::new(),
        }
    }
}

impl Global for QuitCoordinator {}

impl QuitCoordinator {
    pub(crate) fn ensure(cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
    }

    pub(crate) fn begin(cx: &mut App, intent: QuitIntent) -> QuitRequestOutcome {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        if coordinator.phase != QuitPhase::Idle {
            coordinator.last_outcome = Some(QuitRequestOutcome::AlreadyInProgress);
            return QuitRequestOutcome::AlreadyInProgress;
        }

        coordinator.intent = Some(intent);
        coordinator.phase = QuitPhase::Scheduled;
        coordinator.last_outcome = Some(QuitRequestOutcome::Scheduled);
        coordinator.handled_documents.clear();
        coordinator.pending_by_window.clear();
        QuitRequestOutcome::Scheduled
    }

    /// Resolves only the pending documents owned by `window_id` and transitions
    /// back to `Scheduled` when no other window has an unresolved prompt.
    ///
    /// Documents present in `still_dirty_docs` are NOT marked handled so closing
    /// a secondary view of a shared dirty document never suppresses the prompt
    /// in the remaining window (BUG-001, BUG-026).
    pub(crate) fn schedule_continuation_for_window(
        cx: &mut App,
        window_id: WindowId,
        still_dirty_docs: &BTreeSet<DocumentId>,
    ) -> bool {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        if coordinator.intent.is_none() || !matches!(coordinator.phase, QuitPhase::AwaitingUser) {
            return false;
        }
        coordinator.resolve_window_pending_documents(window_id, still_dirty_docs);
        if coordinator.pending_by_window.is_empty() {
            coordinator.phase = QuitPhase::Scheduled;
            true
        } else {
            false
        }
    }

    /// Legacy continuation entry point used in tests when no specific `WindowId` is available;
    /// promotes pending documents only when they are no longer dirty in any live window.
    #[cfg(test)]
    pub(crate) fn schedule_continuation(
        cx: &mut App,
        still_dirty_docs: &BTreeSet<DocumentId>,
    ) -> bool {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        if coordinator.intent.is_none() || !matches!(coordinator.phase, QuitPhase::AwaitingUser) {
            return false;
        }
        coordinator.resolve_cleared_pending_documents(still_dirty_docs);
        if coordinator.pending_by_window.is_empty() {
            coordinator.phase = QuitPhase::Scheduled;
            true
        } else {
            false
        }
    }

    pub(crate) fn begin_evaluation(cx: &mut App) -> Option<QuitIntent> {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        if coordinator.phase != QuitPhase::Scheduled {
            return None;
        }
        let intent = coordinator.intent?;
        coordinator.phase = QuitPhase::Evaluating;
        Some(intent)
    }

    pub(crate) fn veto(cx: &mut App) {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        if coordinator.intent.is_some() {
            coordinator.phase = QuitPhase::AwaitingUser;
            coordinator.last_outcome = Some(QuitRequestOutcome::Vetoed);
        }
    }

    pub(crate) fn mark_handoff(cx: &mut App) {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        coordinator.phase = QuitPhase::Handoff;
        coordinator.last_outcome = Some(QuitRequestOutcome::Approved);
    }

    pub(crate) fn complete(cx: &mut App) {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        coordinator.intent = None;
        coordinator.phase = QuitPhase::Completed;
        coordinator.last_outcome = Some(QuitRequestOutcome::Approved);
        coordinator.handled_documents.clear();
        coordinator.pending_by_window.clear();
    }

    /// Aborts a pending request after Keep Editing, a save failure, or an
    /// unresolved external-file conflict. No helper is started by this
    /// operation; a later update click may create a fresh intent.
    pub(crate) fn abort(cx: &mut App) -> bool {
        Self::ensure(cx);
        let coordinator = cx.global_mut::<Self>();
        if coordinator.phase == QuitPhase::Idle {
            return false;
        }
        coordinator.intent = None;
        coordinator.phase = QuitPhase::Idle;
        coordinator.last_outcome = Some(QuitRequestOutcome::Aborted);
        coordinator.handled_documents.clear();
        coordinator.pending_by_window.clear();
        true
    }

    /// Registers documents currently shown by `window_id`'s unsaved-changes dialog.
    /// Already-handled documents and duplicate entries within the same window return false.
    pub(crate) fn mark_window_document_pending(
        cx: &mut App,
        window_id: WindowId,
        document_id: DocumentId,
    ) -> bool {
        Self::ensure(cx);
        cx.global_mut::<Self>()
            .mark_pending_in_window(window_id, document_id)
    }

    pub(crate) fn is_document_handled(cx: &App, document_id: DocumentId) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|coordinator| coordinator.handled_documents.contains(&document_id))
    }

    #[cfg(test)]
    pub(crate) fn pending_document_count(&self) -> usize {
        self.pending_by_window
            .values()
            .flat_map(|docs| docs.iter())
            .collect::<BTreeSet<_>>()
            .len()
    }

    #[cfg(test)]
    pub(crate) fn handled_document_count(&self) -> usize {
        self.handled_documents.len()
    }

    fn mark_pending_in_window(&mut self, window_id: WindowId, document_id: DocumentId) -> bool {
        if self.handled_documents.contains(&document_id) {
            return false;
        }
        self.pending_by_window
            .entry(window_id)
            .or_default()
            .insert(document_id)
    }

    fn resolve_window_pending_documents(
        &mut self,
        window_id: WindowId,
        still_dirty_docs: &BTreeSet<DocumentId>,
    ) {
        if let Some(docs) = self.pending_by_window.remove(&window_id) {
            for doc_id in docs {
                if !still_dirty_docs.contains(&doc_id) {
                    self.handled_documents.insert(doc_id);
                }
            }
        }
    }

    #[cfg(test)]
    fn resolve_cleared_pending_documents(&mut self, still_dirty_docs: &BTreeSet<DocumentId>) {
        let mut empty_windows = Vec::new();
        for (&window_id, docs) in &mut self.pending_by_window {
            let resolved: Vec<DocumentId> = docs
                .iter()
                .copied()
                .filter(|doc_id| !still_dirty_docs.contains(doc_id))
                .collect();
            for doc_id in resolved {
                docs.remove(&doc_id);
                self.handled_documents.insert(doc_id);
            }
            if docs.is_empty() {
                empty_windows.push(window_id);
            }
        }
        for window_id in empty_windows {
            self.pending_by_window.remove(&window_id);
        }
    }

    pub(crate) fn is_pending(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|coordinator| coordinator.intent.is_some())
    }

    #[cfg(test)]
    pub(crate) fn phase(cx: &App) -> QuitPhase {
        cx.try_global::<Self>()
            .map_or(QuitPhase::Idle, |coordinator| coordinator.phase)
    }

    #[cfg(test)]
    pub(crate) fn last_outcome(cx: &App) -> Option<QuitRequestOutcome> {
        cx.try_global::<Self>()
            .and_then(|coordinator| coordinator.last_outcome)
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/app/menu/quit.rs"]
mod tests;
