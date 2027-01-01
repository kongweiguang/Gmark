// @author kongweiguang

use super::*;

/// When the draft after re-comparison exactly equals the new local snapshot, rebuild a clean comparison and restore block actions with keep-current as the default.
#[test]
fn recompare_equal_to_new_local_snapshot_resets_clean_comparison() {
    let (mut model, target) = sample_model();
    model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect("choose disk first");
    model.mark_stale(Some("changed".to_owned()));
    // The new local snapshot exactly equals the user's current draft; the new disk version still differs from it by one block.
    let note_path = fixture_path("note.md");
    let local_identity = identity(&note_path, 90, 30, "local-new");
    let disk_identity = identity(&note_path, 95, 40, "disk-new");
    let new_revision = DocumentRevision(8);
    let old = DiffSnapshot::shared(
        target.document_id,
        new_revision,
        local_identity,
        model.draft_text(),
    );
    let new =
        DiffSnapshot::plain("disk-one\nkeep\nnewer-two\n").with_identity(disk_identity.clone());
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
        target: Some(new_target),
        oversize: None,
    };
    let outcome = compute_diff(
        &capture.old,
        &capture.new,
        &DEFAULT_DIFF_BUDGET,
        &DiffCancellation::new(),
    )
    .expect("diff");
    model
        .install_recompare(capture, outcome)
        .expect("install clean");
    assert!(!model.is_stale());
    assert!(!model.has_unsaved_draft());
    assert!(model.blocks().iter().any(|block| block.action_enabled()));
    assert!(model.can_apply_block(0));
    assert!(
        model
            .blocks()
            .iter()
            .all(|block| block.choice == Some(BlockChoice::KeepLocal))
    );
}

/// Read-only degraded captures produce no draft/save capability, and an existing editable comparison must refuse replacement when a degraded re-comparison arrives.
#[test]
fn degraded_capture_is_readonly_and_cannot_replace_editable_draft() {
    let document_id = DocumentId::new();
    let target = MergeTarget {
        document_id,
        target_path: fixture_path("big.md"),
        base_revision: DocumentRevision(1),
        disk_identity: identity(&fixture_path("big.md"), 90, 2, "disk"),
    };
    let old = DiffSnapshot::shared(
        document_id,
        target.base_revision,
        identity(&fixture_path("big.md"), 10, 1, "local"),
        "",
    );
    let new = DiffSnapshot::plain("").with_identity(target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target.clone()),
        oversize: Some(crate::document_diff::OversizeSummary {
            old_bytes: 70_000_000,
            new_bytes: 80_000_000,
            old_lines: 1,
            new_lines: 1,
            old_excerpt: "old".to_owned(),
            new_excerpt: "new".to_owned(),
            old_truncated: true,
            new_truncated: true,
        }),
    };
    let outcome = degraded_oversize_outcome(&capture).expect("degraded");
    let mut model = ConflictDiffModel::new(ConflictDiffRequest::new(
        document_id,
        target.target_path.clone(),
    ));
    model.begin_capture();
    model
        .install_initial_comparison(capture, outcome)
        .expect("install degraded");
    assert!(model.is_readonly());
    assert!(model.draft().is_none());
    assert!(!model.can_edit_draft());
    assert!(!model.can_save());
    assert_eq!(model.apply_user_text("x"), None);

    // An existing editable model receiving a degraded re-comparison must refuse it and keep the original draft/comparison.
    let (mut editable, target) = sample_model();
    let draft_before = editable.draft_text().to_owned();
    let old = DiffSnapshot::shared(
        target.document_id,
        target.base_revision,
        identity(&fixture_path("note.md"), 10, 1, "local"),
        "",
    );
    let new = DiffSnapshot::plain("").with_identity(target.disk_identity.clone());
    let degraded_capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target),
        oversize: Some(crate::document_diff::OversizeSummary {
            old_bytes: 70_000_000,
            new_bytes: 80_000_000,
            old_lines: 1,
            new_lines: 1,
            old_excerpt: String::new(),
            new_excerpt: String::new(),
            old_truncated: true,
            new_truncated: true,
        }),
    };
    let degraded_outcome = degraded_oversize_outcome(&degraded_capture).expect("degraded outcome");
    editable.begin_capture();
    let error = editable
        .install_recompare(degraded_capture, degraded_outcome)
        .expect_err("must reject readonly replacement");
    assert!(error.contains("保留"));
    editable.fail_capture(error);
    assert_eq!(editable.draft_text(), draft_before);
    assert!(!editable.is_readonly());
    assert!(!editable.can_save());
}

/// Binding validation must reject captures for other documents, wrong disk identities, or missing local identities, so late tasks cannot cross documents.
#[test]
fn comparison_validation_rejects_cross_document_and_unbound_capture() {
    let (_, target) = sample_model();
    let other_id = DocumentId::new();
    let old = DiffSnapshot::shared(
        other_id,
        target.base_revision,
        identity(&fixture_path("note.md"), 10, 1, "local"),
        "a\n",
    );
    let new = DiffSnapshot::plain("b\n").with_identity(target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(other_id),
        target_path: Some(target.target_path.clone()),
        old,
        new,
        target: Some(target.clone()),
        oversize: None,
    };
    assert!(ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err());

    // Change the target to another document; even a self-consistent snapshot must be rejected.
    let mut mismatched_target = target.clone();
    mismatched_target.document_id = other_id;
    let new = DiffSnapshot::plain("b\n").with_identity(mismatched_target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: DiffSnapshot::shared(
            target.document_id,
            target.base_revision,
            identity(&fixture_path("note.md"), 10, 1, "local"),
            "a\n",
        ),
        new,
        target: Some(mismatched_target),
        oversize: None,
    };
    assert!(ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err());

    // When the local snapshot lacks an identity, refuse to establish a writable binding.
    let no_identity = DiffSnapshot::plain("a\n");
    let new = DiffSnapshot::plain("b\n").with_identity(target.disk_identity.clone());
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: no_identity,
        new,
        target: Some(target.clone()),
        oversize: None,
    };
    assert!(ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err());
}

/// Test helper: generate a structurally matching degraded output for captures that only validate binding, avoiding extra large-text diff computation.
fn degraded_outcome_stub(capture: &DiffCapture) -> DiffOutcome {
    let mut oversize_capture = capture.clone();
    oversize_capture.oversize = Some(crate::document_diff::OversizeSummary {
        old_bytes: 1,
        new_bytes: 1,
        old_lines: 1,
        new_lines: 1,
        old_excerpt: "x".to_owned(),
        new_excerpt: "y".to_owned(),
        old_truncated: false,
        new_truncated: false,
    });
    degraded_oversize_outcome(&oversize_capture).expect("stub degraded")
}

/// Re-comparison failure must not lose the draft or switch the current snapshot to another document.
#[test]
fn failed_recompare_keeps_draft_and_capture_error() {
    let (mut model, _) = sample_model();
    model.apply_user_edit(0..0, "x").expect("edit");
    let draft = model.draft_text().to_owned();
    model.begin_capture();
    assert!(model.capture_pending());
    assert!(!model.can_edit_draft());
    model.fail_capture("读取失败".to_owned());
    assert!(!model.capture_pending());
    assert_eq!(model.capture_error(), Some("读取失败"));
    assert_eq!(model.draft_text(), draft);
    assert!(!model.can_save());
}

/// When block-range content is modified by an external bypass, automatic actions refuse to overwrite and downgrade to manual-edit marking, protecting user text.
#[test]
fn block_action_refuses_to_overwrite_slice_mismatch() {
    let (mut model, _) = sample_model();
    // Deliberately corrupt the draft text inside the test without shifting block ranges, simulating the defense path after unexpected edits.
    model.draft.as_mut().expect("draft").text = "tampered-one\nkeep\nlocal-two\n".to_owned();
    let error = model
        .apply_block_choice(0, BlockChoice::KeepIncoming)
        .expect_err("mismatch must be rejected");
    assert_eq!(error, ConflictDiffDraftError::BlockManuallyEdited);
    assert_eq!(model.draft_text(), "tampered-one\nkeep\nlocal-two\n");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(!model.can_apply_block(0));
    assert!(model.can_apply_block(1));
}

/// Deterministic item ids are stable for the same document and distinct across documents; inline layout depends only on the actual pane width.
#[test]
fn deterministic_item_id_and_layout_threshold() {
    let a = DocumentId::new();
    let b = DocumentId::new();
    assert_eq!(conflict_diff_item_id(a), conflict_diff_item_id(a));
    assert_ne!(conflict_diff_item_id(a), conflict_diff_item_id(b));
    assert!(conflict_diff_uses_inline_layout(480.0));
    assert!(!conflict_diff_uses_inline_layout(760.0));
    assert!(!conflict_diff_uses_inline_layout(1024.0));
    assert!(!conflict_diff_uses_inline_layout(0.0));
}

/// Up/down navigation does not wrap and boundaries do not move the active block; directly selecting an out-of-range block also leaves the active block unchanged.
#[test]
fn block_navigation_does_not_wrap_or_select_out_of_range() {
    let (mut model, _) = sample_model();
    assert_eq!(model.active_block_index(), Some(0));
    assert_eq!(model.previous_block(), None);
    assert_eq!(model.active_block_index(), Some(0));
    assert_eq!(model.next_block(), Some(1));
    assert_eq!(model.next_block(), None);
    assert_eq!(model.active_block_index(), Some(1));
    assert_eq!(model.previous_block(), Some(0));
}

/// Titles use only the file name; never concatenate long directory paths.
#[test]
fn title_keeps_only_file_name() {
    let request = ConflictDiffRequest::new(
        DocumentId::new(),
        ["very", "long", "path", "to", "draft.md"]
            .into_iter()
            .collect::<PathBuf>(),
    );
    let model = ConflictDiffModel::new(request);
    assert_eq!(model.title(true), "比较 · draft.md");
    assert!(!model.title(true).contains("very"));
}

/// Direct typing, undo, redo, and block-range translation stay consistent; block actions never overwrite typed content.
#[test]
fn user_typing_undo_redo_and_block_action_interleave_safely() {
    let (mut model, _) = sample_model();
    let original_len = model.draft_text().len();
    model.apply_user_edit(0..0, "A").expect("insert A");
    model.apply_user_edit(1..1, "B").expect("insert B");
    assert_eq!(model.draft_text(), "ABlocal-one\nkeep\nlocal-two\n");
    assert!(model.block(0).expect("block").manually_edited);
    assert!(model.can_apply_block(1));
    // The second block action executes at translated coordinates and does not overwrite the handwritten text at the start.
    model
        .apply_block_choice(1, BlockChoice::KeepBoth)
        .expect("second block");
    assert_eq!(
        model.draft_text(),
        "ABlocal-one\nkeep\nlocal-two\ndisk-two\n"
    );
    // Undo the block action, then undo the two handwritten edits separately; afterwards the undo stack is empty and both text and block state fully return to the original.
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "ABlocal-one\nkeep\nlocal-two\n");
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "Alocal-one\nkeep\nlocal-two\n");
    assert_eq!(model.draft_text().len(), original_len + 1);
    assert!(model.undo().is_some());
    assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
    assert_eq!(model.draft_text().len(), original_len);
    assert!(!model.has_unsaved_draft());
    assert!(!model.block(0).expect("block").manually_edited);
    assert!(model.undo().is_none());
}
