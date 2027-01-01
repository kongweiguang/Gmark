// @author kongweiguang

use super::*;

/// The internal implementation of merging is handled in a way that cancels only at the block boundary and during playback editing, ensuring that memory usage is bounded and stops promptly.
pub(super) fn build_merge_draft_inner(
    result: &DiffResult,
    choices: &[BlockChoice],
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<MergeDraft, MergeError> {
    check_preview_cancelled(cancellation)?;
    let blocks = result.blocks();
    if choices.len() != blocks.len() {
        return Err(MergeError::ChoiceCountMismatch {
            expected: blocks.len(),
            actual: choices.len(),
        });
    }
    let old_text: &str = &result.old_snapshot().text;
    let new_text: &str = &result.new_snapshot().text;
    let mut merged = String::new();
    let mut edits = Vec::new();
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for (block, choice) in blocks.iter().zip(choices.iter().copied()) {
        check_preview_cancelled(cancellation)?;
        let old_start = usize::try_from(block.old_range.start)
            .map_err(|_| MergeError::UnsafeMerge("旧范围溢出"))?;
        let old_end = usize::try_from(block.old_range.end)
            .map_err(|_| MergeError::UnsafeMerge("旧范围溢出"))?;
        let new_start = usize::try_from(block.new_range.start)
            .map_err(|_| MergeError::UnsafeMerge("新范围溢出"))?;
        let new_end = usize::try_from(block.new_range.end)
            .map_err(|_| MergeError::UnsafeMerge("新范围溢出"))?;
        if old_start < old_cursor
            || new_start < new_cursor
            || old_end < old_start
            || new_end < new_start
        {
            return Err(MergeError::UnsafeMerge("块范围交叠或倒序"));
        }
        let equal_old = old_text
            .get(old_cursor..old_start)
            .ok_or(MergeError::UnsafeMerge("旧相等区不是有效 UTF-8 范围"))?;
        let equal_new = new_text
            .get(new_cursor..new_start)
            .ok_or(MergeError::UnsafeMerge("新相等区不是有效 UTF-8 范围"))?;
        if equal_old != equal_new {
            return Err(MergeError::UnsafeMerge("未编辑区两侧不一致"));
        }
        push_str_checked(&mut merged, equal_old)?;
        let old_piece = old_text
            .get(old_start..old_end)
            .ok_or(MergeError::UnsafeMerge("旧块不是有效 UTF-8 范围"))?;
        let new_piece = new_text
            .get(new_start..new_end)
            .ok_or(MergeError::UnsafeMerge("新块不是有效 UTF-8 范围"))?;
        match choice {
            BlockChoice::KeepLocal => {
                push_str_checked(&mut merged, old_piece)?;
            }
            BlockChoice::KeepIncoming => {
                push_str_checked(&mut merged, new_piece)?;
                if new_piece != old_piece {
                    edits.push(SourceEdit::new(block.old_range.clone(), new_piece));
                }
            }
            BlockChoice::KeepBoth => {
                push_str_checked(&mut merged, old_piece)?;
                push_str_checked(&mut merged, new_piece)?;
                let mut combined = String::new();
                push_str_checked(&mut combined, old_piece)?;
                push_str_checked(&mut combined, new_piece)?;
                if combined != old_piece {
                    edits.push(SourceEdit::new(block.old_range.clone(), combined));
                }
            }
        }
        old_cursor = old_end;
        new_cursor = new_end;
    }
    let tail_old = old_text
        .get(old_cursor..)
        .ok_or(MergeError::UnsafeMerge("旧尾部不是有效 UTF-8 范围"))?;
    let tail_new = new_text
        .get(new_cursor..)
        .ok_or(MergeError::UnsafeMerge("新尾部不是有效 UTF-8 范围"))?;
    if tail_old != tail_new {
        return Err(MergeError::UnsafeMerge("未编辑尾部两侧不一致"));
    }
    push_str_checked(&mut merged, tail_old)?;
    verify_conservative_edits(old_text, &edits, &merged, cancellation)?;
    Ok(MergeDraft {
        merged_text: merged,
        edits,
    })
}

/// Respond to the cancel signal during the preview build; the cancel operation does not result in partial previews being returned, nor does it disguise itself as an ordinary invalid range.
pub(super) fn check_preview_cancelled(
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<(), MergeError> {
    if let Some(cancellation) = cancellation
        && cancellation.is_cancelled()
    {
        return Err(MergeError::PreviewCancelled);
    }
    Ok(())
}

/// Failed to append segments to the string and explicitly report the capacity limit. This prevents silent overflow during preview merging, or even terminates the process altogether.
pub(super) fn push_str_checked(output: &mut String, text: &str) -> Result<(), MergeError> {
    output
        .try_reserve(text.len())
        .map_err(|_| MergeError::CapacityExceeded)?;
    output.push_str(text);
    Ok(())
}

/// Fallback is used for minimal editing and comparison with the preview. Any inconsistencies in scope, order, or results will be rejected based on conservative fallback strategies.
pub(super) fn verify_conservative_edits(
    old_text: &str,
    edits: &[SourceEdit],
    merged_text: &str,
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<(), MergeError> {
    let mut output = String::new();
    let mut cursor = 0usize;
    for edit in edits {
        check_preview_cancelled(cancellation)?;
        let start = usize::try_from(edit.range.start)
            .map_err(|_| MergeError::UnsafeMerge("编辑起点溢出"))?;
        let end =
            usize::try_from(edit.range.end).map_err(|_| MergeError::UnsafeMerge("编辑终点溢出"))?;
        if start < cursor || end < start || end > old_text.len() {
            return Err(MergeError::UnsafeMerge("编辑范围交叠或越界"));
        }
        if !old_text.is_char_boundary(start) || !old_text.is_char_boundary(end) {
            return Err(MergeError::UnsafeMerge("编辑范围不在 UTF-8 边界"));
        }
        let unchanged = old_text
            .get(cursor..start)
            .ok_or(MergeError::UnsafeMerge("未编辑区范围失效"))?;
        push_str_checked(&mut output, unchanged)?;
        push_str_checked(&mut output, &edit.replacement)?;
        cursor = end;
    }
    let tail = old_text
        .get(cursor..)
        .ok_or(MergeError::UnsafeMerge("尾部范围失效"))?;
    push_str_checked(&mut output, tail)?;
    if output != merged_text {
        return Err(MergeError::UnsafeMerge("编辑重放与预览不一致"));
    }
    Ok(())
}

/// Pending confirmation of the merge plan: The preview is saved, but transactions will only be generated after confirmation. This prevents unconfirmed results from being applied directly.
#[derive(Clone, Debug)]
pub struct MergePlan {
    pub(super) target: MergeTarget,
    pub(super) draft: Arc<MergeDraft>,
    pub(super) invalidated: bool,
}

impl MergePlan {
    /// Construct a confirmation plan based on the complete difference, block selection, and target binding; direct rejection if the degrade result does not match the snapshot.
    pub fn prepare(
        outcome: &DiffOutcome,
        choices: &[BlockChoice],
        target: MergeTarget,
    ) -> Result<Self, MergeError> {
        let outcome = match outcome {
            DiffOutcome::Complete(result) => result,
            DiffOutcome::Degraded(_) => return Err(MergeError::ReadOnlyDiff),
        };
        let old = outcome.old_snapshot();
        let new = outcome.new_snapshot();
        if old.document_id != Some(target.document_id) {
            return Err(MergeError::LocalDocumentMismatch);
        }
        if old.revision != Some(target.base_revision) {
            return Err(MergeError::LocalRevisionMismatch);
        }
        if old.identity.is_none() {
            return Err(MergeError::SnapshotIdentityMissing);
        }
        if new.identity.as_ref() != Some(&target.disk_identity) {
            return Err(MergeError::IncomingIdentityMismatch);
        }
        let draft = Arc::new(build_merge_draft(outcome, choices)?);
        Ok(Self {
            target,
            draft,
            invalidated: false,
        })
    }

    /// The preview generated during the reuse review phase is already associated with the current selection. This prevents the need for re-building and replaying the entire application process before applying the preview.
    pub(crate) fn prepare_with_draft(
        outcome: &DiffOutcome,
        target: MergeTarget,
        draft: Arc<MergeDraft>,
    ) -> Result<Self, MergeError> {
        let result = match outcome {
            DiffOutcome::Complete(result) => result,
            DiffOutcome::Degraded(_) => return Err(MergeError::ReadOnlyDiff),
        };
        let old = result.old_snapshot();
        let new = result.new_snapshot();
        if old.document_id != Some(target.document_id) {
            return Err(MergeError::LocalDocumentMismatch);
        }
        if old.revision != Some(target.base_revision) {
            return Err(MergeError::LocalRevisionMismatch);
        }
        if old.identity.is_none() {
            return Err(MergeError::SnapshotIdentityMissing);
        }
        if new.identity.as_ref() != Some(&target.disk_identity) {
            return Err(MergeError::IncomingIdentityMismatch);
        }
        Ok(Self {
            target,
            draft,
            invalidated: false,
        })
    }

    /// Returns the preview text and minimum editing requirements for confirmation purposes. This information is displayed before the actual confirmation process begins.
    pub fn draft(&self) -> &MergeDraft {
        self.draft.as_ref()
    }

    /// Return a read-only reference to the merged text.
    pub fn preview_text(&self) -> &str {
        &self.draft.merged_text
    }

    /// Returns the target identity that the plan is associated with.
    pub fn target(&self) -> &MergeTarget {
        &self.target
    }

    /// Since the target has changed, the original plan becomes ineffective permanently. It's necessary to re-evaluate and confirm everything again.
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// Confirm the document, path, disk identity, and local baseline revisions before proceeding. Only after confirmation will a single transaction and mapping table be generated.
    pub fn confirm(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<ConfirmedMerge, MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let changes = self
            .target
            .detect_changes(self.target.base_revision, observation);
        if changes.any() {
            self.invalidated = true;
            return Err(MergeError::TargetChanged(changes));
        }
        let transaction = self.draft.transaction(self.target.base_revision);
        let mutation = DocumentMutationMap::from_transaction(&transaction);
        Ok(ConfirmedMerge {
            target: self.target.clone(),
            draft: Arc::clone(&self.draft),
            transaction,
            mutation,
        })
    }
}

/// The merging result has been confirmed: it is the only single transaction entry that can be shared with other documents, along with a mapping that re-locates the selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedMerge {
    pub(super) target: MergeTarget,
    pub(super) draft: Arc<MergeDraft>,
    pub(super) transaction: Transaction,
    pub(super) mutation: DocumentMutationMap,
}

impl ConfirmedMerge {
    /// Returns the confirmed preview draft, which can be used for display or verification before implementation.
    pub fn draft(&self) -> &MergeDraft {
        self.draft.as_ref()
    }

    /// Returns individual transactions that have been constructed using the baseline revision mechanism. When applied, they must go through the shared document command interface.
    pub fn transaction(&self) -> &Transaction {
        &self.transaction
    }

    /// Return the corresponding `DocumentMutationMap` for the transaction.
    pub fn mutation_map(&self) -> &DocumentMutationMap {
        &self.mutation
    }

    /// Reposition the baseline selection or anchor according to the original mapping rules, to avoid unnecessary calculations of offsets in different views.
    pub fn map_selection(&self, selection: SourceSelection) -> SourceSelection {
        self.mutation.map_selection(selection)
    }

    /// Determine whether the confirmation result should be kept locally. If there are no changes, it means that the transaction cannot be impersonated.
    pub fn is_noop(&self) -> bool {
        self.draft.is_noop()
    }

    /// If a single non-empty transaction is successful, the revision must be incremented by 1 exactly. If there are no changes, no binding revisions will be generated.
    pub fn expected_applied_revision(&self) -> Result<Option<DocumentRevision>, MergeError> {
        if self.draft.edits.is_empty() {
            return Ok(None);
        }
        self.target
            .base_revision
            .0
            .checked_add(1)
            .map(|revision| Some(DocumentRevision(revision)))
            .ok_or(MergeError::InvalidAppliedRevision)
    }

    /// Revisions made after binding shared documents into a unified structure are allowed. Only precise changes of one level are accepted; any larger revisions are not permitted.
    pub fn bind_applied_revision(
        &self,
        applied_revision: DocumentRevision,
    ) -> Result<AppliedMerge, MergeError> {
        let Some(expected) = self.expected_applied_revision()? else {
            return Err(MergeError::NoChangesToApply);
        };
        if applied_revision != expected {
            return Err(MergeError::UnexpectedAppliedRevision {
                expected,
                actual: applied_revision,
            });
        }
        Ok(AppliedMerge {
            target: self.target.clone(),
            applied_revision,
            invalidated: false,
        })
    }
}

/// The persist to disk of the applied transactions has been tracked through the gate. Conflicts that are saved, closed, and exited are all processed using the same target and revision review mechanism.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedMerge {
    pub(super) target: MergeTarget,
    pub(super) applied_revision: DocumentRevision,
    pub(super) invalidated: bool,
}

impl AppliedMerge {
    /// Returns the local revisions that were associated with the merged transaction application.
    pub fn applied_revision(&self) -> DocumentRevision {
        self.applied_revision
    }

    /// Return to the target binding that remains effective.
    pub fn target(&self) -> &MergeTarget {
        &self.target
    }

    /// After recording a target change, the gate becomes permanently invalidated. This prevents the same confirmation from being allowed again after the change falls back to its original state.
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// Before persisting to disk, it is necessary to recheck the target document, path, disk identity, and any local revisions made after application. Any changes must be refreshed and rechecked before proceeding.
    pub fn validate_before_disk_write(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<(), MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let changes = self
            .target
            .detect_changes(self.applied_revision, observation);
        if changes.any() {
            self.invalidated = true;
            return Err(MergeError::TargetChanged(changes));
        }
        Ok(())
    }
}
