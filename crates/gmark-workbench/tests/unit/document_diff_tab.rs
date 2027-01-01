// @author kongweiguang

use super::*;
use crate::document_diff::{
    DEFAULT_DIFF_BUDGET, DiffCancellation, DiffSnapshot, compute_diff, degraded_oversize_outcome,
};
use std::sync::Arc;

/// Builds a test snapshot with stable identity and path.
fn identity(path: &Path, len: u64, modified: u128, platform: &str) -> FileIdentity {
    FileIdentity {
        canonical_path: path.to_path_buf(),
        len,
        modified_nanos: Some(modified),
        platform_id: Some(Arc::from(platform)),
    }
}

/// Builds cross-platform test document paths, avoiding backslashes being treated as file-name characters on Unix.
fn fixture_path(name: &str) -> PathBuf {
    Path::new("docs").join(name)
}

/// Builds a complete external-conflict model over two modification blocks: local is "local-one / keep / local-two",
/// disk is "disk-one / keep / disk-two", making it easy to verify per-block actions only change their corresponding ranges.
fn sample_model() -> (ConflictDiffModel, MergeTarget) {
    let document_id = DocumentId::new();
    let base_revision = DocumentRevision(7);
    let path = fixture_path("note.md");
    let local_identity = identity(&path, 80, 10, "local");
    let disk_identity = identity(&path, 90, 20, "disk");
    let local = "local-one\nkeep\nlocal-two\n";
    let disk = "disk-one\nkeep\ndisk-two\n";
    let old = DiffSnapshot::shared(document_id, base_revision, local_identity.clone(), local);
    let new = DiffSnapshot::plain(disk).with_identity(disk_identity.clone());
    let target = MergeTarget {
        document_id,
        target_path: path,
        base_revision,
        disk_identity,
    };
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target.clone()),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("compute diff");
    let request = ConflictDiffRequest::new(document_id, target.target_path.clone());
    let mut model = ConflictDiffModel::new(request);
    model.begin_capture();
    model
        .install_initial_comparison(capture, outcome)
        .expect("install comparison");
    (model, target)
}

/// Builds a new capture of the same document so the regression covers real revision updates rather than just replacing draft text.
fn recompare_capture(target: &MergeTarget, local: &str, disk: &str) -> (DiffCapture, DiffOutcome) {
    let revision = DocumentRevision(target.base_revision.0 + 1);
    let local_identity = identity(&fixture_path("note.md"), 101, 30, "local-new");
    let disk_identity = identity(&fixture_path("note.md"), 111, 40, "disk-new");
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: DiffSnapshot::shared(target.document_id, revision, local_identity, local),
        new: DiffSnapshot::plain(disk).with_identity(disk_identity.clone()),
        target: Some(MergeTarget {
            document_id: target.document_id,
            target_path: target.target_path.clone(),
            base_revision: revision,
            disk_identity,
        }),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("compute recompare");
    (capture, outcome)
}

/// When manual edits and upstream updates land in different positions, the saved new revision must include both sides' modifications.
#[test]
fn recompare_merges_independent_manual_and_original_edits() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .expect("edit draft");
    model.mark_stale(None);
    let (capture, outcome) = recompare_capture(
        &target,
        "local-one\nkeep\nnew-original-two\n",
        "disk-one\nkeep\ndisk-two\n",
    );
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("recompare");
    let request = model.begin_save().expect("safe merged save");
    assert_eq!(request.target.base_revision, DocumentRevision(8));
    assert_eq!(request.resolved_text, "draft-one\nkeep\nnew-original-two\n");
}

/// Drafts produced by selecting disk blocks likewise bind to the upstream baseline and must not overwrite subsequent upstream input.
#[test]
fn recompare_merges_independent_selected_block_and_original_edits() {
    let (mut model, target) = sample_model();
    model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect("select disk block");
    model.mark_stale(None);
    let (capture, outcome) = recompare_capture(
        &target,
        "local-one\nkeep\nnew-original-two\n",
        "disk-one\nkeep\ndisk-two\n",
    );
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("recompare");
    let request = model.begin_save().expect("safe merged save");
    assert_eq!(request.resolved_text, "disk-one\nkeep\nnew-original-two\n");
}

/// Modifications at the same position cannot be auto-adjudicated; the old draft must be kept and binding a new revision for saving must be forbidden.
#[test]
fn recompare_rejects_overlapping_draft_and_original_edits() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .expect("edit draft");
    let previous_draft = model.draft_text().to_owned();
    model.mark_stale(None);
    let (capture, outcome) = recompare_capture(
        &target,
        "original-one\nkeep\nlocal-two\n",
        "disk-one\nkeep\ndisk-two\n",
    );
    model.begin_capture();
    assert!(model.install_recompare(capture, outcome).is_err());
    assert_eq!(model.draft_text(), previous_draft);
    assert!(!model.can_save());
    assert!(model.begin_save().is_none());
    assert_eq!(
        model.comparison().unwrap().target().base_revision,
        target.base_revision
    );
}

/// Reproduces QA4's first-line manual edit plus upstream append; a draft missing the appended content must not be written to the new revision.
#[test]
fn recompare_preserves_the_qa4_original_append() {
    let (_, target) = sample_model();
    let (first, first_diff) = recompare_capture(&target, "original local\n", "external disk\n");
    let first_target = first.target.clone().expect("first target");
    let mut model = ConflictDiffModel::new(ConflictDiffRequest::new(
        target.document_id,
        target.target_path.clone(),
    ));
    model.begin_capture();
    model
        .install_initial_comparison(first, first_diff)
        .expect("initial capture");
    model
        .apply_user_edit(0..0, "manual draft: ")
        .expect("edit draft");
    model.mark_stale(None);
    let (fresh, fresh_diff) = recompare_capture(
        &first_target,
        "original local\nNEW ORIGINAL EDIT\n",
        "external disk\n",
    );
    model.begin_capture();
    match model.install_recompare(fresh, fresh_diff) {
        Ok(()) => {
            let request = model.begin_save().expect("merged save");
            assert!(request.resolved_text.contains("manual draft:"));
            assert!(request.resolved_text.contains("NEW ORIGINAL EDIT"));
        }
        Err(error) => {
            model.fail_capture(error);
            assert_eq!(model.draft_text(), "manual draft: original local\n");
            assert!(model.has_rebase_conflict());
            assert!(model.begin_save().is_none());
        }
    }
}

/// After an overlap failure, repeated re-comparison, undo/redo, and further mid-capture changes must not bypass the old baseline.
#[test]
fn conflicting_recompare_preserves_history_until_a_safe_retry() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .unwrap();
    let changed = "original-one\nkeep\nlocal-two\n";
    for _ in 0..2 {
        let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
        model.begin_capture();
        let error = model
            .install_recompare(capture, outcome)
            .expect_err("overlap");
        model.fail_capture(error);
        assert!(model.has_rebase_conflict());
        assert!(model.has_unsaved_draft());
        assert!(model.begin_save().is_none());
        assert_eq!(model.draft_text(), "draft-one\nkeep\nlocal-two\n");
    }
    model.undo().expect("undo remains available");
    model.redo().expect("redo remains available");
    assert!(model.begin_save().is_none());
    model.undo().expect("undo to old original");
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model.mark_stale(None);
    let error = model
        .install_recompare(capture, outcome)
        .expect_err("late change");
    model.fail_capture(error);
    assert!(model.begin_save().is_none());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("safe retry");
    let request = model.begin_save().expect("current original can be saved");
    assert_eq!(request.resolved_text, changed);
}

/// Confirm-reset also takes effect only after the new capture is valid; errors, degradation, and mid-flight invalidation all keep the old draft.
#[test]
fn confirmed_discard_requires_a_fresh_successful_capture() {
    let (mut model, target) = sample_model();
    model
        .apply_user_text("draft-one\nkeep\nlocal-two\n")
        .unwrap();
    let changed = "original-one\nkeep\nlocal-two\n";
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    let error = model
        .install_recompare(capture, outcome)
        .expect_err("overlap");
    model.fail_capture(error);
    let preserved = model.draft_text().to_owned();
    model.begin_capture();
    model.fail_capture("read failed".to_owned());
    assert_eq!(model.draft_text(), preserved);
    assert!(model.begin_save().is_none());
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model.mark_stale(None);
    let error = model
        .install_discarded_recompare(capture, outcome)
        .expect_err("late change");
    model.fail_capture(error);
    assert_eq!(model.draft_text(), preserved);
    assert!(model.begin_save().is_none());
    let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
    model.begin_capture();
    model
        .install_discarded_recompare(capture, outcome)
        .expect("confirmed fresh reset");
    assert!(!model.has_unsaved_draft());
    assert_eq!(
        model
            .begin_save()
            .expect("save fresh original")
            .resolved_text,
        changed
    );
}

/// The initial state keeps the local original text as the draft, avoiding accidental changes to upstream semantics when opening the comparison.
#[test]
fn fresh_model_starts_from_local_edit_and_keeps_blocks_aligned() {
    let (model, _) = sample_model();
    assert!(model.is_ready());
    assert!(!model.has_unsaved_draft());
    assert!(!model.is_stale());
    assert_eq!(model.blocks().len(), 2);
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(model.active_block_index(), Some(0));
    for block in model.blocks() {
        assert_eq!(block.choice, Some(BlockChoice::KeepLocal));
        assert!(!block.manually_edited);
        assert!(block.action_enabled());
    }
    assert!(model.can_save());
    assert_eq!(model.title(true), "比较 · note.md");
    assert_eq!(model.title(false), "Compare · note.md");
}

/// Per-block actions only replace the corresponding draft range; subsequent block ranges shift accurately, and undo/redo works.
#[test]
fn block_actions_only_change_their_range_and_undo_redo() {
    let (mut model, _) = sample_model();
    let first_range = model
        .block(0)
        .and_then(|block| block.draft_range.clone())
        .expect("range");
    let second_range = model
        .block(1)
        .and_then(|block| block.draft_range.clone())
        .expect("range");
    let result = model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect("apply disk to first");
    assert_eq!(
        result.range,
        first_range.start..first_range.start + "disk-one\n".len(),
        "edit result points at the replacement range in new draft coordinates"
    );
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(0).expect("block").choice,
        Some(BlockChoice::KeepIncoming)
    );
    let shifted_second = model
        .block(1)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    let delta = "disk-one\n".len() as isize - "local-one\n".len() as isize;
    assert_eq!(
        shifted_second.start as isize,
        second_range.start as isize + delta
    );
    assert!(model.has_unsaved_draft());
    assert!(model.can_apply_block(1));

    // Applying "keep both" to the second block: only replaces its shifted range without touching the first block's new text.
    model
        .apply_block_choice(1, BlockChoice::KeepBoth)
        .expect("keep both second");
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\ndisk-two\n");
    assert_eq!(
        model.block(1).expect("block").choice,
        Some(BlockChoice::KeepBoth)
    );

    // Undo restores the second block; undoing again restores the first block.
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(1).expect("block").choice,
        Some(BlockChoice::KeepLocal)
    );
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(0).expect("block").choice,
        Some(BlockChoice::KeepLocal)
    );
    assert!(!model.has_unsaved_draft());

    // Redoing both steps restores both blocks' selections and ranges.
    assert!(model.redo().is_some());
    assert!(model.redo().is_some());
    assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\ndisk-two\n");
    assert_eq!(
        model.block(0).expect("block").choice,
        Some(BlockChoice::KeepIncoming)
    );
}

/// After manual edits overlapping the first block, only that block's actions are disabled; the second block can still act without overwriting the manual edits,
/// and undoing the manual edit restores the first block's actionability and original range.
#[test]
fn manual_edit_disables_only_touched_block_and_preserves_text() {
    let (mut model, _) = sample_model();
    let first_range = model
        .block(0)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    // Insert manual text in the middle of the first block.
    let insert_at = first_range.start + "local".len();
    model
        .apply_user_edit(insert_at..insert_at, "手写")
        .expect("manual edit");
    assert_eq!(model.draft_text(), "local手写-one\nkeep\nlocal-two\n");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(!model.can_apply_block(0));
    assert!(model.can_apply_block(1));
    assert_eq!(
        model.apply_block_choice(0, BlockChoice::KeepIncoming),
        Err(ConflictDiffDraftError::BlockManuallyEdited)
    );

    // The second block can still adopt disk content at its shifted range, with the manual text preserved.
    model
        .apply_block_choice(1, BlockChoice::KeepIncoming)
        .expect("second block stays actionable");
    assert_eq!(model.draft_text(), "local手写-one\nkeep\ndisk-two\n");
    assert!(model.draft_text().contains("手写"));

    // Undo twice back to the original text; the manual-edit marker and the first block's usability restore together.
    assert!(model.undo().is_some());
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert!(!model.block(0).expect("block").manually_edited);
    assert!(model.can_apply_block(0));
    assert!(!model.has_unsaved_draft());
}

/// Deleting an entire span across blocks and then redoing must keep subsequent block ranges valid, with unaffected blocks still acting precisely.
#[test]
fn cross_block_user_edit_touches_all_overlapping_blocks_and_keeps_later_blocks_usable() {
    let (mut model, _) = sample_model();
    let first = model
        .block(0)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    let second = model
        .block(1)
        .and_then(|b| b.draft_range.clone())
        .expect("range");
    // Delete from the end of the first block to the start of the second, spanning the keep region and touching both block boundaries.
    let start = first.end.saturating_sub(2);
    let end = second.start + 2;
    model
        .apply_user_edit(start..end, "")
        .expect("cross-block delete");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(model.block(1).expect("block").manually_edited);
    let edited = model.draft_text().to_owned();
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(
        model.block(0).and_then(|b| b.draft_range.clone()),
        Some(first.clone()),
        "undo must restore first block range exactly"
    );
    assert_eq!(
        model.block(1).and_then(|b| b.draft_range.clone()),
        Some(second.clone()),
        "undo must restore second block range exactly"
    );
    assert!(model.can_apply_block(0));
    assert!(model.can_apply_block(1));
    assert!(model.redo().is_some());
    assert_eq!(model.draft_text(), edited);
    // After redo, both blocks remain protected by the manual edit; automatic actions cannot overwrite the post-deletion text.
    assert!(model.block(0).is_some_and(|b| b.manually_edited));
    assert!(model.block(1).is_some_and(|b| b.manually_edited));
}

/// Edits and repeated saves are frozen while saving; Failed keeps the draft for retry, Stale marks outdated and disables operations bound to the old binding,
/// re-comparing refreshes the binding while keeping the user draft, but block actions are disabled because they are detached from the baseline.
#[test]
fn save_failure_and_stale_recompare_keep_draft_without_crossing_bindings() {
    let (mut model, target) = sample_model();
    model.apply_user_edit(0..0, "手改: ").expect("manual edit");
    let draft_before = model.draft_text().to_owned();
    let request = model.begin_save().expect("save request");
    assert_eq!(request.resolved_text, draft_before);
    assert_eq!(request.target, target);
    assert_eq!(request.local_identity.platform_id.as_deref(), Some("local"));
    assert!(!model.can_save());
    assert!(!model.can_edit_draft());
    assert!(model.begin_save().is_none());
    assert_eq!(model.apply_user_text("ignored"), None);

    model.finish_save_error(ConflictSaveError::Failed {
        message: "磁盘忙".to_owned(),
    });
    assert!(model.can_save());
    assert!(model.can_edit_draft());
    assert_eq!(model.draft_text(), draft_before);
    assert!(model.has_unsaved_draft());

    // Re-saving hits Stale: the draft is kept, and the old binding disables saving and block actions.
    let _ = model.begin_save().expect("retry save");
    model.finish_save_error(ConflictSaveError::Stale {
        message: "磁盘已变化".to_owned(),
    });
    assert!(model.is_stale());
    assert!(!model.can_save());
    assert!(!model.can_apply_block(0));
    assert_eq!(model.draft_text(), draft_before);
    assert!(model.can_edit_draft());
    assert_eq!(
        model.apply_block_choice(0, BlockChoice::KeepIncoming),
        Err(ConflictDiffDraftError::StaleComparison)
    );

    // Re-comparing returns a new binding and a fresh local snapshot: the draft is still kept, with block actions detached from the old coordinates.
    let new_local = "local-one\nkeep\nlocal-two\n";
    let new_disk = "new-disk\nkeep\nlocal-two\n";
    let local_identity = identity(&fixture_path("note.md"), 101, 30, "local-new");
    let disk_identity = identity(&fixture_path("note.md"), 111, 40, "disk-new");
    let new_revision = DocumentRevision(9);
    let old = DiffSnapshot::shared(target.document_id, new_revision, local_identity, new_local);
    let new = DiffSnapshot::plain(new_disk).with_identity(disk_identity.clone());
    let new_target = MergeTarget {
        document_id: target.document_id,
        target_path: target.target_path.clone(),
        base_revision: new_revision,
        disk_identity,
    };
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(new_target.clone()),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("recompare diff");
    model.begin_capture();
    model
        .install_recompare(capture, outcome)
        .expect("recompare install");
    assert!(!model.is_stale());
    assert!(model.can_save());
    assert_eq!(model.draft_text(), draft_before);
    assert!(
        model
            .blocks()
            .iter()
            .all(|block| block.draft_range.is_none())
    );
    assert!(!model.can_apply_block(0));
    let next_request = model
        .begin_save()
        .expect("save preserved draft with new binding");
    assert_eq!(next_request.target, new_target);
    assert_eq!(next_request.resolved_text, draft_before);
    model.finish_save_ok(ConflictSaveOutcome {
        saved_revision: DocumentRevision(10),
    });
    assert!(!model.has_unsaved_draft());
    assert!(!model.can_save());
    assert_eq!(
        model.save_state().clone(),
        ConflictDiffSaveState::Saved {
            revision: DocumentRevision(10),
        }
    );
}

#[path = "document_diff_tab_later.rs"]
mod later;
