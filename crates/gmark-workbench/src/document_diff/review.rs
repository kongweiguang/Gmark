// @author kongweiguang

//! Diff-comparison entry scenarios, host bridging, and the interactive review state.
//!
//! This layer only holds immutable snapshot references, block choices, and target/write gating state;
//! it never touches GPUI or the filesystem directly. Background disk reads and shared-document
//! transactions are performed by the host through `DocumentDiffHost`, ensuring all three scenarios
//! share the same block-choice, single-transaction confirmation, and pre-write double-check constraints.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_document_core::{DocumentRevision, Transaction};
use gmark_document_runtime::{DocumentId, FileIdentity};

use super::{
    AppliedMerge, BlockChoice, ConfirmedMerge, DegradedDiff, DiffBlock, DiffDegradeReason,
    DiffExcerpt, DiffOutcome, DiffResult, DiffSnapshot, DiffSummary, MergeDraft, MergeError,
    MergePlan, MergeTarget, TargetObservation,
};

/// Determines whether a block's current choice produces a minimal edit; drives button state without needing a full-text preview.
fn block_choice_has_edit(block: &DiffBlock, choice: BlockChoice, result: &DiffResult) -> bool {
    if choice == BlockChoice::KeepLocal {
        return false;
    }
    let old_text: &str = &result.old_snapshot().text;
    let new_text: &str = &result.new_snapshot().text;
    let Ok(old_start) = usize::try_from(block.old_range.start) else {
        return true;
    };
    let Ok(old_end) = usize::try_from(block.old_range.end) else {
        return true;
    };
    let Ok(new_start) = usize::try_from(block.new_range.start) else {
        return true;
    };
    let Ok(new_end) = usize::try_from(block.new_range.end) else {
        return true;
    };
    let Some(old_piece) = old_text.get(old_start..old_end) else {
        return true;
    };
    let Some(new_piece) = new_text.get(new_start..new_end) else {
        return true;
    };
    match choice {
        BlockChoice::KeepLocal => false,
        BlockChoice::KeepIncoming => new_piece != old_piece,
        BlockChoice::KeepBoth => !new_piece.is_empty(),
    }
}

/// Business scenarios that trigger a diff comparison; all three share the same diff model and merge-confirmation constraints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffScenario {
    /// Local shared document conflicts with the external on-disk version.
    ExternalConflict,
    /// Crash-recovery content compared against the original disk file.
    RecoveryComparison,
    /// Comparison of two ordinary text or Markdown files.
    FileComparison,
}

/// Host's read-only summary of over-budget input; the body keeps only the first bounded excerpt instead of loading the entire oversized text into memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OversizeSummary {
    pub old_bytes: u64,
    pub new_bytes: u64,
    pub old_lines: u64,
    pub new_lines: u64,
    pub old_excerpt: String,
    pub new_excerpt: String,
    pub old_truncated: bool,
    pub new_truncated: bool,
}

/// Diff context captured by the host; shared scenarios must carry the document target binding from the same instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffCapture {
    pub scenario: DiffScenario,
    pub document_id: Option<DocumentId>,
    pub target_path: Option<PathBuf>,
    pub old: DiffSnapshot,
    pub new: DiffSnapshot,
    pub target: Option<MergeTarget>,
    /// Bounded summary provided by the host when input exceeds the diff byte budget; when present, full diff computation is skipped.
    pub oversize: Option<OversizeSummary>,
}

/// Final write-to-disk binding error: `SourceChanged` means the disk target identity has changed and must be refreshed and re-confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundWriteError {
    SourceChanged,
    Rejected(String),
}

impl std::fmt::Display for BoundWriteError {
    /// Provides a stable readable rejection reason, letting the UI distinguish target changes from other write failures.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceChanged => formatter.write_str("磁盘目标在写入前已变化"),
            Self::Rejected(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for BoundWriteError {}

/// Builds a read-only degraded outcome from the host's oversize summary; the body is empty but snapshot identity and target metadata are preserved.
pub fn degraded_oversize_outcome(capture: &DiffCapture) -> Option<DiffOutcome> {
    let oversize = capture.oversize.as_ref()?;
    let summary = DiffSummary {
        old_bytes: oversize.old_bytes,
        new_bytes: oversize.new_bytes,
        old_lines: oversize.old_lines,
        new_lines: oversize.new_lines,
        equal_prefix_bytes: 0,
        equal_suffix_bytes: 0,
        change_blocks: None,
    };
    let mut excerpts = Vec::new();
    if !oversize.old_excerpt.is_empty() || !oversize.new_excerpt.is_empty() {
        excerpts.push(DiffExcerpt {
            old_line: 1,
            new_line: 1,
            old_text: oversize.old_excerpt.clone(),
            new_text: oversize.new_excerpt.clone(),
            old_truncated: oversize.old_truncated,
            new_truncated: oversize.new_truncated,
        });
    }
    Some(DiffOutcome::Degraded(DegradedDiff {
        reason: DiffDegradeReason::InputTooLarge,
        summary,
        excerpts,
        old_snapshot: capture.old.clone(),
        new_snapshot: capture.new.clone(),
    }))
}

impl DiffCapture {
    /// Shared scenarios may only produce write-back transactions when a document target is also bound; plain file comparisons merge read-only.
    pub fn is_shared_document(&self) -> bool {
        self.document_id.is_some() && self.target.is_some()
    }
}

/// Host bridge: reads snapshot/disk identities and applies merge transactions, keeping the workbench independent of concrete backends and plugin implementations.
pub trait DocumentDiffHost: Send + Sync {
    /// Captures the local shared snapshot and the current disk snapshot; both must use the same path and read-time identity.
    fn capture_external_conflict(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DiffCapture, String>;

    /// Takes the pending crash-recovery comparison seed; returns `None` when no seed exists or the original file is unreadable.
    fn capture_recovery_conflict(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<DiffCapture>, String>;

    /// Reads two ordinary files as comparison snapshots; no shared target binding.
    fn capture_files(&self, left: &Path, right: &Path) -> Result<DiffCapture, String>;

    /// Returns whether the given document has a pending recovery comparison seed, avoiding pointless background probing on ordinary opens.
    fn has_recovery_seed(&self, _document_id: DocumentId) -> bool {
        false
    }

    /// Clears the recovery comparison seed and routing after a document is saved, discarded, or closed, avoiding repeated popups when the same `DocumentId` is remounted.
    fn forget_document(&self, _document_id: DocumentId) {}

    /// Re-observes the shared document revision, path, and disk identity, used for the double-check before confirmation and before writing to disk.
    fn observe_target(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<TargetObservation, String>;

    /// Applies a single merge transaction through the shared document Controller and returns the actual new revision.
    fn apply_merge_transaction(
        &self,
        document_id: DocumentId,
        transaction: &Transaction,
    ) -> Result<DocumentRevision, String>;

    /// Atomic overwrite write bound to the expected revision and the confirmed disk identity; must reject if the target or revision has changed.
    fn write_bound_overwrite(
        &self,
        document_id: DocumentId,
        path: &Path,
        expected_revision: DocumentRevision,
        expected_disk_identity: &FileIdentity,
    ) -> Result<(), BoundWriteError>;
}

/// Interactive diff review state: all blocks default to keeping local, and any write takes effect only after explicit confirmation.
#[derive(Clone, Debug)]
pub struct DiffReview {
    capture: DiffCapture,
    outcome: DiffOutcome,
    choices: Vec<BlockChoice>,
    active: Option<usize>,
    draft: Option<Arc<MergeDraft>>,
    draft_error: Option<MergeError>,
    applied: Option<AppliedMerge>,
    invalidated: bool,
    preview_pending: bool,
    preview_choices: Option<Vec<BlockChoice>>,
}

impl DiffReview {
    /// Initializes the review from the capture context and diff outcome; defaults to `KeepLocal` so the initial preview cannot overwrite local content by mistake.
    pub fn new(capture: DiffCapture, outcome: DiffOutcome) -> Self {
        let block_count = outcome.complete().map_or(0, |result| result.blocks().len());
        let choices = vec![BlockChoice::KeepLocal; block_count];
        let active = outcome
            .complete()
            .and_then(|result| result.next_change(None));
        // Do not pre-generate a full-text preview while everything defaults to keep-local, avoiding copying the entire body as soon as a large document conflict opens.
        Self {
            capture,
            outcome,
            choices,
            active,
            draft: None,
            draft_error: None,
            applied: None,
            invalidated: false,
            preview_pending: false,
            preview_choices: None,
        }
    }

    /// Returns the capture context (snapshots, scenario, and target binding).
    pub fn capture(&self) -> &DiffCapture {
        &self.capture
    }

    /// Returns the current scenario.
    pub fn scenario(&self) -> DiffScenario {
        self.capture.scenario
    }

    /// Returns the complete or degraded diff outcome.
    pub fn outcome(&self) -> &DiffOutcome {
        &self.outcome
    }

    /// Degraded outcomes are view-only: blocks cannot be chosen and no transaction can be generated.
    pub fn is_readonly(&self) -> bool {
        self.outcome.is_readonly()
    }

    /// Returns the number of diff blocks in a complete outcome; degraded or error outcomes return 0.
    pub fn block_count(&self) -> usize {
        self.blocks().len()
    }

    /// Returns the diff block list; degraded outcomes return an empty slice.
    pub fn blocks(&self) -> &[DiffBlock] {
        self.outcome
            .complete()
            .map_or(&[][..], |result| result.blocks())
    }

    /// Returns the active block index for navigation and highlighting.
    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// Returns the current active block.
    pub fn active_block(&self) -> Option<&DiffBlock> {
        self.active.and_then(|index| self.blocks().get(index))
    }

    /// Selects the given diff block; out-of-range indexes or degraded outcomes return false.
    pub fn select_block(&mut self, index: usize) -> bool {
        if self.outcome.is_readonly() || index >= self.blocks().len() {
            return false;
        }
        self.active = Some(index);
        true
    }

    /// Navigates to the next diff block; returns None at the end without implicitly wrapping.
    pub fn next_block(&mut self) -> Option<usize> {
        let result = self.outcome.complete()?;
        let next = result.next_change(self.active)?;
        self.active = Some(next);
        Some(next)
    }

    /// Navigates to the previous diff block; returns None at the start without implicitly wrapping.
    pub fn previous_block(&mut self) -> Option<usize> {
        let result = self.outcome.complete()?;
        let previous = result.previous_change(self.active)?;
        self.active = Some(previous);
        Some(previous)
    }

    /// Returns the choice of the given block; out-of-range indexes return None.
    pub fn choice(&self, index: usize) -> Option<BlockChoice> {
        self.choices.get(index).copied()
    }

    /// Returns the current choices of all blocks, for the UI and preview cross-checking.
    pub fn choices(&self) -> &[BlockChoice] {
        &self.choices
    }

    /// Changes a block's choice and marks the preview as pending; rejects modification when read-only, already applied, out of range, or invalidated.
    pub fn set_choice(&mut self, index: usize, choice: BlockChoice) -> bool {
        if self.outcome.is_readonly()
            || self.applied.is_some()
            || self.invalidated
            || index >= self.choices.len()
        {
            return false;
        }
        if self.choices[index] == choice {
            return true;
        }
        self.choices[index] = choice;
        self.clear_preview_state();
        let has_changes = self.has_changes();
        self.preview_pending = has_changes;
        true
    }

    /// Clears the installed preview and its bound choices; the next installation must match the new choice snapshot.
    fn clear_preview_state(&mut self) {
        self.draft = None;
        self.draft_error = None;
        self.preview_choices = None;
    }

    /// Returns whether a merge preview is pending; apply/save-as must wait or cancel during that time.
    pub fn is_preview_pending(&self) -> bool {
        self.preview_pending
    }

    /// Installs a background preview result; takes effect only when the choice snapshot exactly matches the current choices — late or cancelled results must not overwrite.
    pub fn install_preview(
        &mut self,
        choices: &[BlockChoice],
        result: Result<MergeDraft, MergeError>,
    ) -> bool {
        if self.invalidated || self.applied.is_some() || choices != self.choices.as_slice() {
            return false;
        }
        self.preview_pending = false;
        match result {
            Ok(draft) => {
                self.draft = Some(Arc::new(draft));
                self.draft_error = None;
                self.preview_choices = Some(self.choices.clone());
            }
            Err(MergeError::PreviewCancelled) => {
                self.clear_preview_state();
            }
            Err(error) => {
                self.draft = None;
                self.draft_error = Some(error);
                self.preview_choices = None;
            }
        }
        true
    }

    /// Changes the active block's choice, saving the UI from repeatedly passing the index; the preview is generated in the background and installed by the caller.
    pub fn set_active_choice(&mut self, choice: BlockChoice) -> bool {
        let Some(index) = self.active else {
            return false;
        };
        self.set_choice(index, choice)
    }

    /// Returns the current conservative merge preview; None when not yet generated, degraded, or the preview failed.
    pub fn draft(&self) -> Option<&MergeDraft> {
        self.draft.as_deref()
    }

    /// Returns the current preview error (if any).
    pub fn draft_error(&self) -> Option<&MergeError> {
        self.draft_error.as_ref()
    }

    /// Returns the merge text pending confirmation, for the UI to display before applying.
    pub fn preview_text(&self) -> Option<&str> {
        self.draft.as_ref().map(|draft| draft.merged_text.as_str())
    }

    /// Whether there are actual differences pending write-back; does not depend on the full-text preview, so it can be answered immediately after a choice changes.
    pub fn has_changes(&self) -> bool {
        let Some(result) = self.outcome.complete() else {
            return false;
        };
        result
            .blocks()
            .iter()
            .zip(self.choices.iter().copied())
            .any(|(block, choice)| block_choice_has_edit(block, choice, result))
    }

    /// Returns the write-to-disk gating state of a successfully applied merge bound to its revision.
    pub fn applied(&self) -> Option<&AppliedMerge> {
        self.applied.as_ref()
    }

    /// Whether the merge transaction has been applied; after applying, choices are locked and only write-to-disk/save-as/cancel remain.
    pub fn is_applied(&self) -> bool {
        self.applied.is_some()
    }

    /// Whether the target ever changed, invalidating the old confirmation; after invalidation the host must re-capture snapshots to refresh the review.
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// Whether the two snapshots are identical (used to silently skip auto-opening recovery comparisons).
    pub fn is_identical(&self) -> bool {
        self.outcome
            .complete()
            .is_some_and(DiffResult::is_identical)
    }

    /// Returns the shared document target binding (None for plain file comparisons).
    pub fn target(&self) -> Option<&MergeTarget> {
        self.capture.target.as_ref()
    }

    /// Re-checks the target before confirmation and generates the single transaction; a target change permanently invalidates the current review until refreshed.
    pub fn confirm_merge(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<ConfirmedMerge, MergeError> {
        if self.outcome.is_readonly() {
            return Err(MergeError::ReadOnlyDiff);
        }
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        if self.applied.is_some() {
            return Err(MergeError::AlreadyApplied);
        }
        let target = self
            .capture
            .target
            .clone()
            .ok_or(MergeError::NoMergeTarget)?;
        if self.preview_pending {
            return Err(MergeError::PreviewPending);
        }
        if let Some(error) = &self.draft_error {
            return Err(error.clone());
        }
        if self.preview_choices.as_deref() != Some(self.choices.as_slice()) {
            return Err(MergeError::PreviewPending);
        }
        let draft = self.draft.clone().ok_or(MergeError::PreviewPending)?;
        let mut plan = match MergePlan::prepare_with_draft(&self.outcome, target, draft) {
            Ok(plan) => plan,
            Err(error) => {
                self.preview_pending = false;
                self.draft = None;
                self.preview_choices = None;
                self.draft_error = Some(error.clone());
                return Err(error);
            }
        };
        match plan.confirm(observation) {
            Ok(confirmed) => Ok(confirmed),
            Err(error) => {
                self.invalidated = true;
                self.preview_pending = false;
                self.clear_preview_state();
                Err(error)
            }
        }
    }

    /// Binds the exact new revision after the transaction is successfully applied to the shared document; a no-change choice must not accept a forged "applied" state.
    pub fn mark_applied(
        &mut self,
        confirmed: ConfirmedMerge,
        actual_revision: DocumentRevision,
    ) -> Result<(), MergeError> {
        if self.outcome.is_readonly() {
            return Err(MergeError::ReadOnlyDiff);
        }
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        if self.applied.is_some() {
            return Err(MergeError::AlreadyApplied);
        }
        if self.draft_error.is_some() {
            return Err(MergeError::UnsafeMerge("预览无效"));
        }
        let applied = confirmed.bind_applied_revision(actual_revision)?;
        self.applied = Some(applied);
        Ok(())
    }

    /// Reuses the same target re-check between confirmation and writing to disk; an already-merged state uses the exact-revision gate, an explicit overwrite uses the baseline-revision gate.
    pub fn validate_before_disk_write(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<(), MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let target = self
            .capture
            .target
            .clone()
            .ok_or(MergeError::NoMergeTarget)?;
        let outcome = if let Some(applied) = self.applied.as_mut() {
            applied.validate_before_disk_write(observation)
        } else {
            let changes = target.detect_changes(target.base_revision, observation);
            if changes.any() {
                Err(MergeError::TargetChanged(changes))
            } else {
                Ok(())
            }
        };
        if matches!(
            outcome,
            Err(MergeError::TargetChanged(_)) | Err(MergeError::ReconfirmationRequired)
        ) {
            self.invalidated = true;
            self.preview_pending = false;
            self.clear_preview_state();
        }
        outcome
    }
}
