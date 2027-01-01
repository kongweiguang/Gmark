// @author kongweiguang

//! Minimal port between the standalone conflict Diff tab and the host: capture a read-only
//! comparison, then confirm once and merge-and-save.
//!
//! The tab itself never touches `DocumentController`, disk, or the dirty truth directly; B adapts A's
//! conflict snapshot/protected write capability into this port and installs it as a global handle, while
//! also owning the entry point, confirmation dialog, and close loss-protection display.
//! Only the minimal types needed by background capture/save are kept here, so no UI or generic framework leaks into the port.

use std::fmt;
use std::sync::Arc;

use gmark_document_core::DocumentRevision;
use gmark_document_runtime::FileIdentity;

use super::tab::ConflictDiffRequest;
use super::{
    DEFAULT_DIFF_BUDGET, DiffCancellation, DiffCapture, DiffError, DiffOutcome, MergeTarget,
    compute_diff, degraded_oversize_outcome,
};

/// The conflict Diff port the host must implement; implementations own real thread safety and identity re-checks internally and hold no GPUI context.
pub trait ConflictDiffPort: Send + Sync {
    /// Captures a fresh "disk version vs current local edit" comparison for the frozen request.
    ///
    /// The implementation must read the local shared snapshot and the disk snapshot under the same target
    /// identity, following the existing `DiffCapture` convention (`old` is the current local edit, `new` is
    /// disk, `target` is the full binding); a missing file or read failure returns `Err` and B takes the
    /// externally-deleted/failure branch without opening a Diff tab. The focused tab must not be used to locate the target.
    fn capture(&self, request: &ConflictDiffRequest) -> Result<DiffCapture, String>;

    /// Confirms once and saves the draft: validates the original document identity/path/revision/local
    /// identity/disk snapshot identity, re-checks before writing, writes `resolved_text` with protection,
    /// and converges the original document to the same result; on success the implementation clears A's conflict state.
    ///
    /// If either side changed after capture, return `Stale` without touching the original document first;
    /// write/convergence failure returns `Failed` while keeping the draft retryable; if the two steps
    /// disagree, report failure rather than success.
    fn save_resolved(
        &self,
        request: ConflictSaveRequest,
    ) -> Result<ConflictSaveOutcome, ConflictSaveError>;
}

/// Merge-and-save request: the frozen target binding from capture time, the local snapshot identity, and the current full draft text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictSaveRequest {
    /// Target binding frozen at capture time (document identity, path, baseline revision, disk identity).
    pub target: MergeTarget,
    /// Local snapshot identity at capture time; together with `target`, lets the port verify before writing that the original document was not replaced.
    pub local_identity: FileIdentity,
    /// Current editable full draft text (normalized LF); A's saved-format snapshot restores the original BOM/line endings/encoding.
    pub resolved_text: String,
}

/// Save-success receipt: carries only the revision actually converged to, letting the state machine mark saved and allow closing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictSaveOutcome {
    pub saved_revision: DocumentRevision,
}

/// Save-failure classification; both kinds keep the draft, but `Stale` forbids retrying with the old binding while `Failed` allows retrying or re-comparing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictSaveError {
    /// Target document, path, revision, disk snapshot, or local identity has changed: reject the stale operation and require re-comparison.
    Stale { message: String },
    /// Write/convergence failure: keeps the draft and failure reason; retryable (the port re-checks the binding on the next attempt).
    Failed { message: String },
}

impl fmt::Display for ConflictSaveError {
    /// Outputs a stable readable reason so the UI can show the failure source directly while keeping the draft.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale { message } | Self::Failed { message } => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ConflictSaveError {}

/// Standalone conflict Diff port handle installed as a GPUI global; shares the same host safety core as `ConflictHostHandle`.
#[derive(Clone)]
pub struct ConflictDiffPortHandle {
    host: Arc<dyn ConflictDiffPort>,
}

impl ConflictDiffPortHandle {
    /// Wraps the host adapter; scripted ports can be injected in composition roots and headless tests.
    #[must_use]
    pub fn new(host: Arc<dyn ConflictDiffPort>) -> Self {
        Self { host }
    }

    /// Returns the underlying read-only port reference so the view can read metadata on the same thread.
    #[must_use]
    pub fn host(&self) -> &dyn ConflictDiffPort {
        self.host.as_ref()
    }

    /// Returns a shared port reference for background capture/save tasks, avoiding blocking the UI thread with synchronous IO.
    #[must_use]
    pub fn host_arc(&self) -> Arc<dyn ConflictDiffPort> {
        Arc::clone(&self.host)
    }
}

impl gpui::Global for ConflictDiffPortHandle {}

/// Reads the current port from the global handle; returns `None` when not installed, letting the open entry report the error explicitly instead of silently degrading.
#[must_use]
pub(crate) fn current_conflict_diff_port(cx: &gpui::App) -> Option<Arc<dyn ConflictDiffPort>> {
    cx.try_global::<ConflictDiffPortHandle>()
        .map(ConflictDiffPortHandle::host_arc)
}

/// Computes capture output with the existing pure diff budget: if the host already supplied an over-budget
/// summary, produce the read-only degraded outcome directly; otherwise run `compute_diff`. Cancellation/internal
/// errors are returned explicitly so a half-finished diff is never installed as a comparable result.
pub(crate) fn compute_conflict_outcome(capture: &DiffCapture) -> Result<DiffOutcome, String> {
    if let Some(outcome) = degraded_oversize_outcome(capture) {
        return Ok(outcome);
    }
    let cancellation = DiffCancellation::new();
    match compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => Ok(outcome),
        Err(DiffError::Cancelled) => Err("差异计算已取消".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/document_diff_tab_save.rs"]
mod tests;
