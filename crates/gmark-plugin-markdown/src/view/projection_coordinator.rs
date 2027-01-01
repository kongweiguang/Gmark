// @author kongweiguang

//! Document-level projection scheduling coordinator: global single execution, single latest pending task, and shareable immutable result cache per shared document.
//!
//! View count no longer multiplies parsing and background task counts: the first requester starts the background task while other views wait to reuse
//! the same `Arc<PreparedProjection>` result; before installation each view still independently validates document identity, current
//! authoritative snapshot revision, view generation, and the pending-recovery gate, guaranteeing late results never overwrite current editing.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use anyhow::Result as AnyResult;
use gmark_document_runtime::{DocumentHandle, DocumentId};

use crate::projection::{PreparedProjection, ProjectionDependencyImpact, ProjectionUpdateStats};

const MAX_CACHED_PROJECTION_OUTCOMES: usize = 8;

/// Immutable projection result reusable for a shared document; body parse results and statistics are shared across views.
#[derive(Clone)]
pub(super) struct CachedProjectionOutcome {
    pub document_id: DocumentId,
    pub projection: Arc<PreparedProjection>,
    pub stats: Option<ProjectionUpdateStats>,
    pub dependencies: Option<ProjectionDependencyImpact>,
    pub full_parse: bool,
}

/// Document-level latest pending request; only keeps the target revision and fallback strategy, recapturing the latest snapshot at execution time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingDocumentProjectionJob {
    pub document_id: DocumentId,
    pub target_revision: u64,
    pub force_full: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveDocumentProjectionJob {
    generation: u64,
    document_id: DocumentId,
    target_revision: u64,
}

#[derive(Default)]
struct CoordinatorState {
    active: Option<ActiveDocumentProjectionJob>,
    pending: Option<PendingDocumentProjectionJob>,
    results: VecDeque<Arc<CachedProjectionOutcome>>,
    next_generation: u64,
    tasks_started: u64,
}

/// The processing result of one document-level projection request.
pub(super) enum CoordinatorRequest {
    Cached(Arc<CachedProjectionOutcome>),
    Waiting,
    Start(u64),
}

/// Projection coordinator attached to the shared `DocumentHandle`.
#[derive(Default)]
pub(super) struct DocumentProjectionCoordinator {
    state: Mutex<CoordinatorState>,
}

impl DocumentProjectionCoordinator {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, CoordinatorState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Request projection for the given revision: reuse cache on hit; if a task is already executing only register the latest pending task; otherwise atomically claim the start right.
    pub(super) fn request_job(
        &self,
        document_id: DocumentId,
        target_revision: u64,
        force_full: bool,
    ) -> CoordinatorRequest {
        let mut state = self.lock_state();
        if let Some(cached) = find_cached(&state, document_id, target_revision) {
            return CoordinatorRequest::Cached(cached);
        }
        if let Some(active) = state.active.as_ref() {
            if active.document_id != document_id || active.target_revision != target_revision {
                state.pending = Some(PendingDocumentProjectionJob {
                    document_id,
                    target_revision,
                    force_full,
                });
            }
            return CoordinatorRequest::Waiting;
        }
        state.next_generation = state.next_generation.wrapping_add(1).max(1);
        let generation = state.next_generation;
        state.active = Some(ActiveDocumentProjectionJob {
            generation,
            document_id,
            target_revision,
        });
        state.pending = None;
        state.tasks_started = state.tasks_started.saturating_add(1);
        CoordinatorRequest::Start(generation)
    }

    /// Publish a background task result; only results still belonging to the current execution generation are written to the cache and release the execution slot.
    pub(super) fn complete_job(
        &self,
        generation: u64,
        outcome: Arc<CachedProjectionOutcome>,
    ) -> bool {
        let mut state = self.lock_state();
        let Some(active) = state.active.as_ref() else {
            return false;
        };
        if active.generation != generation {
            return false;
        }
        state.active = None;
        insert_cached(&mut state, Arc::clone(&outcome));
        if let Some(pending) = state.pending.as_ref()
            && pending.document_id == outcome.document_id
            && pending.target_revision <= outcome.projection.revision().get()
        {
            state.pending = None;
        }
        true
    }

    /// When this view actively cancels/closes, release the execution slot it holds, allowing other views to reclaim the pending task or the latest revision.
    pub(super) fn abandon_job(&self, generation: u64) {
        let mut state = self.lock_state();
        if state
            .active
            .as_ref()
            .is_some_and(|active| active.generation == generation)
        {
            state.active = None;
        }
    }

    /// Publish main-thread synchronous incremental/full parse results for other views to share directly, without repeated parsing.
    pub(super) fn publish_result(&self, outcome: Arc<CachedProjectionOutcome>) {
        let mut state = self.lock_state();
        let document_id = outcome.document_id;
        let revision = outcome.projection.revision().get();
        insert_cached(&mut state, outcome);
        if let Some(pending) = state.pending.as_ref()
            && pending.document_id == document_id
            && pending.target_revision <= revision
        {
            state.pending = None;
        }
    }

    pub(super) fn cached_for_revision(
        &self,
        document_id: DocumentId,
        revision: u64,
    ) -> Option<Arc<CachedProjectionOutcome>> {
        find_cached(&self.lock_state(), document_id, revision)
    }

    pub(super) fn pending_for(
        &self,
        document_id: DocumentId,
    ) -> Option<PendingDocumentProjectionJob> {
        self.lock_state()
            .pending
            .filter(|pending| pending.document_id == document_id)
    }

    pub(super) fn active_job_count(&self) -> usize {
        usize::from(self.lock_state().active.is_some())
    }

    pub(super) fn pending_job_count(&self) -> usize {
        usize::from(self.lock_state().pending.is_some())
    }

    pub(super) fn pending_revision(&self, document_id: DocumentId) -> Option<u64> {
        self.lock_state()
            .pending
            .filter(|pending| pending.document_id == document_id)
            .map(|pending| pending.target_revision)
    }

    pub(super) fn tasks_started(&self) -> u64 {
        self.lock_state().tasks_started
    }

    /// When the last view closes, release cached projections and pending tasks, avoiding that the shared document handle extends the lifetime of whole-document snapshots.
    pub(super) fn clear_all(&self) {
        let mut state = self.lock_state();
        state.active = None;
        state.pending = None;
        state.results.clear();
    }
}

/// Cache hit requires matching document identity and exact revision; misses or differing revisions count as misses, forbidding stale results from posing as the latest.
fn find_cached(
    state: &CoordinatorState,
    document_id: DocumentId,
    revision: u64,
) -> Option<Arc<CachedProjectionOutcome>> {
    state
        .results
        .iter()
        .rev()
        .find(|outcome| {
            outcome.document_id == document_id && outcome.projection.revision().get() == revision
        })
        .cloned()
}

/// Write immutable results and bound the cache entry count; for the same revision prefer keeping incremental parse results to reduce later dependency graph loss.
fn insert_cached(state: &mut CoordinatorState, outcome: Arc<CachedProjectionOutcome>) {
    let revision = outcome.projection.revision().get();
    if let Some(existing) = state.results.iter_mut().find(|existing| {
        existing.document_id == outcome.document_id
            && existing.projection.revision().get() == revision
    }) {
        // For the same revision prefer keeping the incremental parse result, avoiding full parses overwriting more precise dependency information.
        if existing.full_parse && !outcome.full_parse {
            *existing = outcome;
        }
        return;
    }
    state.results.push_back(outcome);
    while state.results.len() > MAX_CACHED_PROJECTION_OUTCOMES {
        state.results.pop_front();
    }
}

/// Install the unique shared projection coordinator per document so all views and sources share the same execution/pending/result.
pub(super) fn shared_projection_coordinator(
    handle: &DocumentHandle,
) -> AnyResult<Arc<DocumentProjectionCoordinator>> {
    if let Some(existing) = handle
        .shared_extension::<DocumentProjectionCoordinator>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    let candidate = Arc::new(DocumentProjectionCoordinator::default());
    handle
        .install_shared_extension(candidate)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}
