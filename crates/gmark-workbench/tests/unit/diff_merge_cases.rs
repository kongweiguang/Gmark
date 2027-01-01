// @author kongweiguang

use super::*;

/// Budget exhaustion, edit-distance overflow, input-size or token overflow must all degrade to a bounded read-only summary that cannot be merged.
#[test]
fn budget_overrun_degrades_to_bounded_readonly_summary() {
    let old = "a\nb\nc\nd\ne\n";
    let new = "a\nB\nc\nD\ne\n";

    let work_budget = DiffBudget {
        max_work: 3,
        max_summary_excerpt_bytes: 3,
        ..DiffBudget::default()
    };
    let degraded_work = degraded(run_diff_with_budget(old, new, &work_budget));
    assert_eq!(
        degraded_work.reason(),
        DiffDegradeReason::WorkBudgetExceeded
    );
    assert_eq!(degraded_work.summary().old_bytes, old.len() as u64);
    assert_eq!(degraded_work.summary().new_bytes, new.len() as u64);
    assert_eq!(degraded_work.summary().old_lines, 5);
    assert_eq!(degraded_work.summary().new_lines, 5);
    assert_eq!(degraded_work.summary().equal_prefix_bytes, 2);
    assert_eq!(degraded_work.summary().equal_suffix_bytes, 3);
    assert_eq!(degraded_work.summary().change_blocks, None);
    assert!(degraded_work.excerpts().len() <= 1);
    for excerpt in degraded_work.excerpts() {
        assert!(excerpt.old_text.len() <= 3);
        assert!(excerpt.new_text.len() <= 3);
        assert!(excerpt.old_line >= 1);
    }
    let outcome = DiffOutcome::Degraded(degraded_work.clone());
    assert!(outcome.is_readonly());
    assert!(outcome.complete().is_none());
    assert!(outcome.degraded().is_some());
    assert_eq!(outcome.old_snapshot().text.as_ref(), old);
    assert_eq!(outcome.new_snapshot().text.as_ref(), new);
    assert_eq!(outcome.summary(), degraded_work.summary());
    assert_eq!(degraded_work.old_snapshot().text.as_ref(), old);
    assert_eq!(degraded_work.new_snapshot().text.as_ref(), new);
    let setup = sample_merge_setup();
    assert_eq!(
        MergePlan::prepare(&outcome, &[], setup.target).err(),
        Some(MergeError::ReadOnlyDiff)
    );

    let distance_budget = DiffBudget {
        max_edit_distance: 0,
        ..DiffBudget::default()
    };
    let degraded_distance = degraded(run_diff_with_budget("a\nb\n", "a\nB\n", &distance_budget));
    assert_eq!(
        degraded_distance.reason(),
        DiffDegradeReason::EditDistanceExceeded
    );
    assert_eq!(degraded_distance.summary().change_blocks, None);

    let blocks_budget = DiffBudget {
        max_blocks: 0,
        ..DiffBudget::default()
    };
    let degraded_blocks = degraded(run_diff_with_budget("a\nb\n", "a\nB\n", &blocks_budget));
    assert_eq!(degraded_blocks.reason(), DiffDegradeReason::TooManyBlocks);
    assert_eq!(degraded_blocks.summary().change_blocks, None);

    let bytes_budget = DiffBudget {
        max_input_bytes_per_side: 4,
        max_summary_items: 0,
        ..DiffBudget::default()
    };
    let degraded_bytes = degraded(run_diff_with_budget("12345", "1234", &bytes_budget));
    assert_eq!(degraded_bytes.reason(), DiffDegradeReason::InputTooLarge);
    assert_eq!(degraded_bytes.summary().old_bytes, 5);
    assert_eq!(degraded_bytes.summary().new_bytes, 4);
    assert_eq!(degraded_bytes.summary().old_lines, 1);
    assert_eq!(degraded_bytes.summary().new_lines, 1);
    assert!(degraded_bytes.excerpts().is_empty());

    let lines_budget = DiffBudget {
        max_input_lines_per_side: 1,
        ..DiffBudget::default()
    };
    let degraded_lines = degraded(run_diff_with_budget("a\nb\n", "a\n", &lines_budget));
    assert_eq!(
        degraded_lines.reason(),
        DiffDegradeReason::TooManyInputLines
    );
    assert_eq!(degraded_lines.summary().old_lines, 2);
    assert_eq!(degraded_lines.summary().new_lines, 1);

    let token_budget = DiffBudget {
        max_inline_tokens_per_block: 2,
        ..DiffBudget::default()
    };
    let degraded_tokens = degraded(run_diff_with_budget(
        "abcdefghij\n",
        "ABCDEFGHIJ\n",
        &token_budget,
    ));
    assert_eq!(
        degraded_tokens.reason(),
        DiffDegradeReason::InlineTokensExceeded
    );
    assert!(degraded_tokens.excerpts().len() <= 1);
}

/// Cancellation checks must take priority over degraded summaries: pre-canceled, mid-computation canceled, and summary-scan canceled all return cancellation errors.
#[test]
fn cancellation_aborts_without_partial_or_degraded_result() {
    let cancellation = DiffCancellation::new();
    cancellation.cancel();
    assert!(cancellation.is_cancelled());
    let pre_cancelled = compute_diff(
        &DiffSnapshot::plain("a\nb\n"),
        &DiffSnapshot::plain("a\nB\n"),
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    );
    assert_eq!(pre_cancelled, Err(DiffError::Cancelled));

    let immediate = CancelAfter {
        checks: AtomicUsize::new(0),
        cancel_at: 1,
    };
    let immediate_result = compute_diff(
        &DiffSnapshot::plain("a\nb\n"),
        &DiffSnapshot::plain("a\nB\n"),
        &DEFAULT_DIFF_BUDGET,
        &immediate,
    );
    assert_eq!(immediate_result, Err(DiffError::Cancelled));

    let mid_run = CancelAfter {
        checks: AtomicUsize::new(0),
        cancel_at: 5,
    };
    let mid_result = compute_diff(
        &DiffSnapshot::plain("a\nb\nc\nd\n"),
        &DiffSnapshot::plain("a\nB\nc\nD\n"),
        &DEFAULT_DIFF_BUDGET,
        &mid_run,
    );
    assert_eq!(mid_result, Err(DiffError::Cancelled));
    assert!(mid_run.checks.load(Ordering::SeqCst) >= 5);

    let during_summary = CancelAfter {
        checks: AtomicUsize::new(0),
        cancel_at: 3,
    };
    let budget = DiffBudget {
        max_input_bytes_per_side: 1,
        ..DiffBudget::default()
    };
    let summary_result = compute_diff(
        &DiffSnapshot::plain("ab"),
        &DiffSnapshot::plain("cd"),
        &budget,
        &during_summary,
    );
    assert_eq!(summary_result, Err(DiffError::Cancelled));
}

/// Before constructing a plan, snapshots must be rejected for local documents, revisions, missing identity, or external identity not matching the target.
#[test]
fn merge_plan_rejects_snapshot_identity_mismatches() {
    let setup = sample_merge_setup();
    let outcome = setup.outcome;
    let target = setup.target;
    let choices = incoming_choices(&outcome);
    let mut wrong_document = target.clone();
    wrong_document.document_id = DocumentId::new();
    assert_eq!(
        MergePlan::prepare(&outcome, &choices, wrong_document).err(),
        Some(MergeError::LocalDocumentMismatch)
    );
    let mut wrong_revision = target.clone();
    wrong_revision.base_revision = DocumentRevision(target.base_revision.0 + 1);
    assert_eq!(
        MergePlan::prepare(&outcome, &choices, wrong_revision).err(),
        Some(MergeError::LocalRevisionMismatch)
    );
    let mut wrong_incoming = target.clone();
    wrong_incoming.disk_identity = identity("C:\\docs\\note.md", 121, 20, "disk-file");
    assert_eq!(
        MergePlan::prepare(&outcome, &choices, wrong_incoming).err(),
        Some(MergeError::IncomingIdentityMismatch)
    );

    let document_id = DocumentId::new();
    let revision = DocumentRevision(5);
    let disk_identity = identity("C:\\docs\\note.md", 12, 2, "disk");
    let old_without_identity = DiffSnapshot {
        text: Arc::from("old\r\n"),
        document_id: Some(document_id),
        revision: Some(revision),
        identity: None,
    };
    let new_with_identity = DiffSnapshot::plain("new\r\n").with_identity(disk_identity.clone());
    let cancellation = DiffCancellation::new();
    let outcome_without_identity = match compute_diff(
        &old_without_identity,
        &new_with_identity,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("diff failed: {error:?}"),
    };
    let target_without_identity = MergeTarget {
        document_id,
        target_path: PathBuf::from("C:\\docs\\note.md"),
        base_revision: revision,
        disk_identity,
    };
    assert_eq!(
        MergePlan::prepare(
            &outcome_without_identity,
            &[BlockChoice::KeepIncoming],
            target_without_identity,
        )
        .err(),
        Some(MergeError::SnapshotIdentityMissing)
    );
}

/// Before confirming, re-verify the document, path, local revision, and on-disk identity; any change refuses and permanently invalidates the old plan.
#[test]
fn merge_confirmation_rejects_stale_target_and_requires_reconfirmation() {
    type Mutation = fn(&mut TargetObservation);
    let cases: [(&str, Mutation, TargetChanges); 4] = [
        (
            "document",
            |observation| observation.document_id = DocumentId::new(),
            TargetChanges {
                document_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "path",
            |observation| observation.target_path = PathBuf::from("C:\\docs\\other.md"),
            TargetChanges {
                path_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "revision",
            |observation| observation.local_revision = DocumentRevision(999),
            TargetChanges {
                revision_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "disk",
            |observation| observation.disk_identity = None,
            TargetChanges {
                disk_identity_changed: true,
                ..TargetChanges::default()
            },
        ),
    ];
    for (_name, mutate, expected_changes) in cases {
        let mut fixture = prepare_sample_plan();
        let plan_matching = fixture.matching_observation();
        let mut stale = plan_matching.clone();
        mutate(&mut stale);
        let before = fixture.plan.clone();
        let failure = fixture.plan.confirm(&stale);
        match failure {
            Err(MergeError::TargetChanged(changes)) => {
                assert_eq!(changes, expected_changes);
                assert!(changes.any());
                assert!(!changes.unchanged());
            }
            other => panic!("unexpected stale result: {other:?}"),
        }
        assert!(!before.is_invalidated());
        assert!(fixture.plan.is_invalidated());
        assert_eq!(
            fixture.plan.confirm(&plan_matching).err(),
            Some(MergeError::ReconfirmationRequired)
        );
    }

    let mut fresh_fixture = prepare_sample_plan();
    let fresh_matching = fresh_fixture.matching_observation();
    let mut altered_disk = fresh_fixture.target.disk_identity.clone();
    altered_disk.len += 1;
    let mut disk_changed = fresh_matching.clone();
    disk_changed.disk_identity = Some(altered_disk);
    match fresh_fixture.plan.confirm(&disk_changed) {
        Err(MergeError::TargetChanged(changes)) => {
            assert!(changes.disk_identity_changed);
            assert!(!changes.document_changed);
            assert!(!changes.path_changed);
            assert!(!changes.revision_changed);
        }
        other => panic!("unexpected disk change result: {other:?}"),
    }
    assert_eq!(
        fresh_fixture.plan.confirm(&fresh_matching).err(),
        Some(MergeError::ReconfirmationRequired)
    );
}

/// The revision must advance after applying; the pre-write gate reuses the same target-field validation and refuses repeated passes after invalidation.
#[test]
fn applied_merge_gate_rechecks_revision_and_target_before_disk_write() {
    let mut fixture = prepare_applied_fixture();
    let applied_revision = fixture.matching.local_revision;
    let target_path = fixture.matching.target_path.clone();
    assert_eq!(fixture.applied.applied_revision(), applied_revision);
    assert_eq!(fixture.applied.target().target_path, target_path);
    assert_eq!(
        fixture
            .applied
            .validate_before_disk_write(&fixture.matching),
        Ok(())
    );
    assert_eq!(
        fixture
            .applied
            .validate_before_disk_write(&fixture.matching),
        Ok(())
    );

    let mut invalid_fixture = prepare_sample_plan();
    let base_observation = invalid_fixture.matching_observation();
    let invalid_base = invalid_fixture.target.base_revision;
    let confirmed = match invalid_fixture.plan.confirm(&base_observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert_eq!(
        confirmed.bind_applied_revision(invalid_base).err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(invalid_base.0 + 1),
            actual: invalid_base,
        })
    );
    assert_eq!(
        confirmed.bind_applied_revision(DocumentRevision(0)).err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(invalid_base.0 + 1),
            actual: DocumentRevision(0),
        })
    );
    assert_eq!(
        confirmed
            .bind_applied_revision(DocumentRevision(invalid_base.0 + 2))
            .err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(invalid_base.0 + 1),
            actual: DocumentRevision(invalid_base.0 + 2),
        })
    );

    let mut newer_fixture = prepare_sample_plan();
    let newer_base_observation = newer_fixture.matching_observation();
    let newer_base = newer_fixture.target.base_revision;
    let newer_confirmed = match newer_fixture.plan.confirm(&newer_base_observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    let next_revision = DocumentRevision(newer_base.0 + 1);
    let mut newer_applied = match newer_confirmed.bind_applied_revision(next_revision) {
        Ok(applied) => applied,
        Err(error) => panic!("bind applied failed: {error:?}"),
    };
    let newer_matching = TargetObservation {
        local_revision: next_revision,
        ..newer_fixture.matching_observation()
    };
    assert_eq!(
        newer_applied.validate_before_disk_write(&newer_matching),
        Ok(())
    );

    type ObservationMutation = fn(&mut TargetObservation);
    type ObservationCase = (&'static str, ObservationMutation, TargetChanges);
    let cases: [ObservationCase; 4] = [
        (
            "document",
            |observation| observation.document_id = DocumentId::new(),
            TargetChanges {
                document_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "path",
            |observation| observation.target_path = PathBuf::from("C:\\docs\\other.md"),
            TargetChanges {
                path_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "revision",
            |observation| observation.local_revision = DocumentRevision(99),
            TargetChanges {
                revision_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "disk",
            |observation| observation.disk_identity = None,
            TargetChanges {
                disk_identity_changed: true,
                ..TargetChanges::default()
            },
        ),
    ];
    for (_name, mutate, expected_changes) in cases {
        let fixture = prepare_applied_fixture();
        let mut candidate = fixture.applied;
        let matching_candidate = fixture.matching;
        assert_eq!(
            candidate.validate_before_disk_write(&matching_candidate),
            Ok(())
        );
        let mut stale = matching_candidate.clone();
        mutate(&mut stale);
        match candidate.validate_before_disk_write(&stale) {
            Err(MergeError::TargetChanged(changes)) => assert_eq!(changes, expected_changes),
            other => panic!("unexpected write gate result: {other:?}"),
        }
        assert!(candidate.is_invalidated());
        assert_eq!(
            candidate.validate_before_disk_write(&matching_candidate),
            Err(MergeError::ReconfirmationRequired)
        );
    }
}

/// When diff blocks are manually corrupted, conservative merge validation must refuse rather than rewriting unedited source.
#[test]
fn conservative_merge_rejects_equal_region_mismatch_and_invalid_boundaries() {
    let summary = DiffSummary {
        old_bytes: 4,
        new_bytes: 4,
        old_lines: 1,
        new_lines: 1,
        equal_prefix_bytes: 0,
        equal_suffix_bytes: 0,
        change_blocks: Some(1),
    };
    let mismatched = DiffResult {
        blocks: vec![DiffBlock {
            index: 0,
            kind: DiffBlockKind::Modified,
            old_range: 2..4,
            new_range: 2..4,
            old_lines: 0..1,
            new_lines: 0..1,
            inline: Vec::new(),
        }],
        summary: summary.clone(),
        old_snapshot: DiffSnapshot::plain("aaa\n"),
        new_snapshot: DiffSnapshot::plain("bbb\n"),
    };
    assert!(matches!(
        build_merge_draft(&mismatched, &[BlockChoice::KeepIncoming]),
        Err(MergeError::UnsafeMerge(_))
    ));

    let invalid_boundary = DiffResult {
        blocks: vec![DiffBlock {
            index: 0,
            kind: DiffBlockKind::Modified,
            old_range: 1..2,
            new_range: 0..1,
            old_lines: 0..1,
            new_lines: 0..1,
            inline: Vec::new(),
        }],
        summary,
        old_snapshot: DiffSnapshot::plain("é"),
        new_snapshot: DiffSnapshot::plain("x"),
    };
    assert!(matches!(
        build_merge_draft(&invalid_boundary, &[BlockChoice::KeepIncoming]),
        Err(MergeError::UnsafeMerge(_))
    ));
}
