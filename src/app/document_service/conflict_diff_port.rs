// @author kongweiguang

//! Thin root-crate adapter for branch C's independent Diff tab port: only type mapping; all safe disk writes/captures reuse `RootConflictHost`.
//!
//! This adapter holds no GPUI context, so C can call it from background threads; capture and save still bind to the frozen
//! `DocumentId + target_path` and never resolve targets through the currently focused document. Missing disk files or read failures
//! return `Err` directly, handled by B's external-deletion/failure branches.

use std::sync::Arc;

use gmark_workbench::contracts::{ConflictExpected, ConflictKind, ConflictWriteError};
use gmark_workbench::document_diff::{
    ConflictDiffPort, ConflictDiffRequest, ConflictSaveError, ConflictSaveOutcome,
    ConflictSaveRequest, DiffCapture,
};

use super::conflict_host::RootConflictHost;

/// Root-crate implementation installed as `ConflictDiffPortHandle`; shares the same state with `ConflictHostHandle`.
pub(super) struct RootConflictDiffPort {
    host: Arc<RootConflictHost>,
}

impl RootConflictDiffPort {
    /// Construct the thin adapter from the shared safe core, avoiding a second set of disk identity, digest cache, or save logic.
    pub(super) fn new(host: Arc<RootConflictHost>) -> Self {
        Self { host }
    }
}

impl ConflictDiffPort for RootConflictDiffPort {
    /// Re-capture local and disk snapshots per the frozen request; resolving targets through focus outside the request is forbidden, and missing/unreadable targets fail explicitly.
    fn capture(&self, request: &ConflictDiffRequest) -> Result<DiffCapture, String> {
        self.host
            .capture_for_request(request.document_id, &request.target_path)
    }

    /// Map C's frozen target and draft into the same protected save core, guaranteeing staleness/failure classification identical to branch B's small pane.
    fn save_resolved(
        &self,
        request: ConflictSaveRequest,
    ) -> Result<ConflictSaveOutcome, ConflictSaveError> {
        let expected = ConflictExpected {
            document_id: request.target.document_id,
            path: request.target.target_path,
            document_revision: request.target.base_revision,
            disk_identity: Some(request.target.disk_identity),
            kind: ConflictKind::Modified,
        };
        match self.host.save_resolved_expected(
            &expected,
            &request.local_identity,
            &request.resolved_text,
        ) {
            Ok(saved_revision) => Ok(ConflictSaveOutcome { saved_revision }),
            Err(ConflictWriteError::Stale) => Err(ConflictSaveError::Stale {
                message: "冲突目标已变化，请重新比较".to_owned(),
            }),
            Err(ConflictWriteError::Failed(message)) => Err(ConflictSaveError::Failed { message }),
        }
    }
}

/// Only for explicitly annotating the port type inside the document service module; keeps the UI independent of root-crate concrete types.
pub(super) fn installable_port(host: Arc<RootConflictHost>) -> Arc<dyn ConflictDiffPort> {
    Arc::new(RootConflictDiffPort::new(host))
}
