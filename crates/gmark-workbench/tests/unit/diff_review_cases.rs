// @author kongweiguang

use super::*;

/// Builds the review capture context from the diff result and target; the three scenarios share the same review state machine.
fn capture_for_outcome(
    outcome: &DiffOutcome,
    scenario: DiffScenario,
    target: Option<MergeTarget>,
) -> DiffCapture {
    let (old, new) = match outcome {
        DiffOutcome::Complete(result) => {
            (result.old_snapshot().clone(), result.new_snapshot().clone())
        }
        DiffOutcome::Degraded(degraded) => (
            degraded.old_snapshot().clone(),
            degraded.new_snapshot().clone(),
        ),
    };
    DiffCapture {
        scenario,
        document_id: target.as_ref().map(|target| target.document_id),
        target_path: target.as_ref().map(|target| target.target_path.clone()),
        old,
        new,
        target,
        oversize: None,
    }
}

/// Unchanged selections must not generate an applied revision; explicit override gating still validates against the baseline revision and can be invalidated by a second change.
#[test]
fn noop_selection_rejects_applied_binding_and_guards_explicit_write() {
    let setup = sample_merge_setup();
    let result = match &setup.outcome {
        DiffOutcome::Complete(result) => result,
        DiffOutcome::Degraded(_) => panic!("expected complete"),
    };
    let block_count = result.blocks().len();
    let target = setup.target.clone();
    let old_snapshot = result.old_snapshot().clone();
    let new_snapshot = result.new_snapshot().clone();
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: old_snapshot,
        new: new_snapshot,
        target: Some(target.clone()),
        oversize: None,
    };
    let review = DiffReview::new(capture, setup.outcome);
    assert!(!review.is_readonly());
    assert_eq!(review.choices(), &vec![BlockChoice::KeepLocal; block_count]);
    assert!(!review.has_changes());
    let mut plan = match MergePlan::prepare(review.outcome(), review.choices(), target.clone()) {
        Ok(plan) => plan,
        Err(error) => panic!("plan failed: {error:?}"),
    };
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let confirmed = match plan.confirm(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert!(confirmed.is_noop());
    assert_eq!(confirmed.expected_applied_revision(), Ok(None));
    assert_eq!(
        confirmed
            .bind_applied_revision(DocumentRevision(target.base_revision.0 + 1))
            .err(),
        Some(MergeError::NoChangesToApply)
    );

    let mut review = DiffReview::new(
        capture_for_outcome(
            review.outcome(),
            DiffScenario::ExternalConflict,
            Some(target.clone()),
        ),
        review.outcome().clone(),
    );
    assert_eq!(review.validate_before_disk_write(&observation), Ok(()));
    let mut changed = observation.clone();
    changed.disk_identity = None;
    assert!(matches!(
        review.validate_before_disk_write(&changed),
        Err(MergeError::TargetChanged(_))
    ));
    assert!(review.is_invalidated());
    assert_eq!(
        review.validate_before_disk_write(&observation),
        Err(MergeError::ReconfirmationRequired)
    );
}

/// Interactive review defaults to no-overwrite, supports block navigation and selection, binds revisions precisely, and re-verifies before writing.
#[test]
fn diff_review_navigation_apply_and_write_gate_are_shared() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert_eq!(review.block_count(), 2);
    assert_eq!(review.active_index(), Some(0));
    assert!(review.next_block() == Some(1));
    assert_eq!(review.active_index(), Some(1));
    assert_eq!(review.next_block(), None);
    assert_eq!(review.previous_block(), Some(0));
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.is_preview_pending());
    assert!(review.preview_text().is_none());
    install_preview_now(&mut review);
    assert!(review.has_changes());
    assert!(review.preview_text().is_some());
    assert_eq!(review.choice(0), Some(BlockChoice::KeepIncoming));
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let confirmed = match review.confirm_merge(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert!(!confirmed.is_noop());
    assert_eq!(
        confirmed.expected_applied_revision(),
        Ok(Some(DocumentRevision(target.base_revision.0 + 1)))
    );
    assert_eq!(
        review
            .mark_applied(
                confirmed.clone(),
                DocumentRevision(target.base_revision.0 + 2)
            )
            .err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(target.base_revision.0 + 1),
            actual: DocumentRevision(target.base_revision.0 + 2),
        })
    );
    let applied_revision = DocumentRevision(target.base_revision.0 + 1);
    assert_eq!(review.mark_applied(confirmed, applied_revision), Ok(()));
    assert!(review.is_applied());
    assert!(!review.set_choice(1, BlockChoice::KeepBoth));
    assert_eq!(
        review.confirm_merge(&observation).err(),
        Some(MergeError::AlreadyApplied)
    );
    let applied_observation = matching_observation(
        target.document_id,
        &target.target_path,
        applied_revision,
        &target.disk_identity,
    );
    assert_eq!(
        review.validate_before_disk_write(&applied_observation),
        Ok(())
    );
    let mut stale_revision = applied_observation.clone();
    stale_revision.local_revision = DocumentRevision(applied_revision.0 + 1);
    assert!(matches!(
        review.validate_before_disk_write(&stale_revision),
        Err(MergeError::TargetChanged(changes)) if changes.revision_changed
    ));
    assert!(review.is_invalidated());
    assert_eq!(
        review.validate_before_disk_write(&applied_observation),
        Err(MergeError::ReconfirmationRequired)
    );
}

/// A further change to the target invalidates pre-confirmation review; re-confirming from stale observations is not allowed before refreshing.
#[test]
fn diff_review_stale_target_requires_refresh_and_file_comparison_has_no_target() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    install_preview_now(&mut review);
    let matching = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let mut stale_path = matching.clone();
    stale_path.target_path = PathBuf::from("C:\\docs\\other.md");
    assert!(matches!(
        review.confirm_merge(&stale_path),
        Err(MergeError::TargetChanged(changes)) if changes.path_changed
    ));
    assert!(review.is_invalidated());
    assert_eq!(
        review.confirm_merge(&matching).err(),
        Some(MergeError::ReconfirmationRequired)
    );

    let file_setup = sample_merge_setup();
    let file_capture = capture_for_outcome(&file_setup.outcome, DiffScenario::FileComparison, None);
    let mut file_review = DiffReview::new(file_capture, file_setup.outcome);
    assert!(!file_review.capture().is_shared_document());
    assert!(file_review.set_active_choice(BlockChoice::KeepIncoming));
    install_preview_now(&mut file_review);
    assert!(file_review.has_changes());
    assert_eq!(
        file_review.confirm_merge(&matching).err(),
        Some(MergeError::NoMergeTarget)
    );
}

/// Selections only mark previews as pending-generation, wrong-selection snapshots must not install, and confirmation must wait for the matching preview.
#[test]
fn preview_install_requires_matching_choices_and_confirmation() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert!(!review.has_changes());
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.is_preview_pending());
    assert!(review.has_changes());
    assert!(review.preview_text().is_none());
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    assert_eq!(
        review.confirm_merge(&observation).err(),
        Some(MergeError::PreviewPending)
    );

    let result = review.outcome().complete().expect("complete outcome");
    let choices = review.choices().to_vec();
    let draft = build_merge_draft(result, &choices).expect("draft");
    let mut stale_choices = choices.clone();
    stale_choices[0] = BlockChoice::KeepLocal;
    assert!(!review.install_preview(&stale_choices, Ok(draft.clone())));
    assert!(review.is_preview_pending());
    assert!(review.install_preview(&choices, Ok(draft)));
    assert!(!review.is_preview_pending());
    assert!(review.draft().is_some());
    assert!(review.confirm_merge(&observation).is_ok());
}

/// A canceled preview yields no applicable draft; after the target changes, the selection and the stale preview are invalidated together and must be re-confirmed.
#[test]
fn preview_cancellation_and_invalidation_lock_choices() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    install_preview_now(&mut review);
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let stale = TargetObservation {
        target_path: PathBuf::from("C:\\docs\\other.md"),
        ..observation.clone()
    };
    assert!(matches!(
        review.confirm_merge(&stale),
        Err(MergeError::TargetChanged(changes)) if changes.path_changed
    ));
    assert!(review.is_invalidated());
    assert!(!review.is_preview_pending());
    assert!(review.preview_text().is_none());
    assert!(!review.set_choice(0, BlockChoice::KeepBoth));
    assert_eq!(
        review.confirm_merge(&observation).err(),
        Some(MergeError::ReconfirmationRequired)
    );

    struct Cancelled;
    impl CancellationCheck for Cancelled {
        fn is_cancelled(&self) -> bool {
            true
        }
    }
    let result = review.outcome().complete().expect("complete outcome");
    let choices = vec![BlockChoice::KeepIncoming; result.blocks().len()];
    assert_eq!(
        build_merge_draft_cancellable(result, &choices, &Cancelled),
        Err(MergeError::PreviewCancelled)
    );
}

/// Degraded review is read-only, forbids block selection, and cannot generate a confirmation transaction.
#[test]
fn degraded_review_is_readonly_and_rejects_selection_and_merge() {
    let budget = DiffBudget {
        max_work: 1,
        ..DiffBudget::default()
    };
    let outcome =
        DiffOutcome::Degraded(degraded(run_diff_with_budget("a\nb\n", "a\nB\n", &budget)));
    let capture = capture_for_outcome(&outcome, DiffScenario::FileComparison, None);
    let mut review = DiffReview::new(capture, outcome);
    assert!(review.is_readonly());
    assert_eq!(review.block_count(), 0);
    assert!(!review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.preview_text().is_none());
    assert_eq!(
        review.confirm_merge(&matching_observation(
            DocumentId::new(),
            &PathBuf::new(),
            DocumentRevision(0),
            &identity("C:\\docs\\x.md", 0, 0, "x"),
        )),
        Err(MergeError::ReadOnlyDiff)
    );
}

/// Host over-limit summaries must convert to bounded read-only degraded results without attempting full computation or constructing writable transactions.
#[test]
fn oversize_capture_builds_bounded_readonly_summary() {
    let capture = DiffCapture {
        scenario: DiffScenario::FileComparison,
        document_id: None,
        target_path: None,
        old: DiffSnapshot::plain(""),
        new: DiffSnapshot::plain(""),
        target: None,
        oversize: Some(OversizeSummary {
            old_bytes: 70_000_000,
            new_bytes: 80_000_000,
            old_lines: 10,
            new_lines: 12,
            old_excerpt: "old-prefix".to_owned(),
            new_excerpt: "new-prefix".to_owned(),
            old_truncated: true,
            new_truncated: true,
        }),
    };
    let outcome = match degraded_oversize_outcome(&capture) {
        Some(outcome) => outcome,
        None => panic!("expected degraded oversize outcome"),
    };
    let degraded = match &outcome {
        DiffOutcome::Degraded(degraded) => degraded,
        DiffOutcome::Complete(_) => panic!("oversize capture must not be complete"),
    };
    assert_eq!(degraded.reason(), DiffDegradeReason::InputTooLarge);
    assert_eq!(degraded.summary().old_bytes, 70_000_000);
    assert_eq!(degraded.summary().new_bytes, 80_000_000);
    assert_eq!(degraded.summary().old_lines, 10);
    assert_eq!(degraded.summary().new_lines, 12);
    assert_eq!(degraded.summary().change_blocks, None);
    assert_eq!(degraded.excerpts().len(), 1);
    let mut review = DiffReview::new(capture, outcome);
    assert!(review.is_readonly());
    assert_eq!(review.block_count(), 0);
    assert!(!review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.preview_text().is_none());
}

/// Two ordinary text/Markdown files can reuse diff and merge preview without a shared target, producing a baseline transaction draft.
#[test]
fn plain_two_file_merge_reuses_diff_and_transaction_draft() {
    let old = "# 标题\r\n\r\n旧内容\n";
    let new = "# 标题\r\n\r\n新内容\r\n";
    let old_snapshot = DiffSnapshot::plain(old)
        .with_identity(identity("C:\\docs\\left.md", old.len() as u64, 1, "left"))
        .with_revision(DocumentRevision(7));
    let new_snapshot = DiffSnapshot::plain(new)
        .with_identity(identity("C:\\docs\\right.md", new.len() as u64, 2, "right"))
        .with_revision(DocumentRevision(8));
    let cancellation = DiffCancellation::new();
    let outcome = match compute_diff(
        &old_snapshot,
        &new_snapshot,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("two-file diff failed: {error:?}"),
    };
    assert_eq!(outcome.summary().old_bytes, old.len() as u64);
    assert_eq!(
        outcome.old_snapshot().identity.as_ref(),
        old_snapshot.identity.as_ref()
    );
    assert_eq!(
        outcome.new_snapshot().identity.as_ref(),
        new_snapshot.identity.as_ref()
    );
    let result = complete(outcome);
    assert_eq!(result.old_snapshot().revision, Some(DocumentRevision(7)));
    assert_eq!(result.new_snapshot().revision, Some(DocumentRevision(8)));
    let choices = vec![BlockChoice::KeepIncoming; result.blocks().len()];
    let draft = match build_merge_draft(&result, &choices) {
        Ok(draft) => draft,
        Err(error) => panic!("two-file draft failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, new);
    assert_eq!(draft.edits.len(), 1);
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    assert_eq!(slice(old, &edit.range), "旧内容\n");
    assert_eq!(&*edit.replacement, "新内容\r\n");
    let transaction = draft.transaction(DocumentRevision(12));
    assert_eq!(apply_transaction(old, &transaction), new);
    let mutation = draft.mutation_map(DocumentRevision(12));
    assert_eq!(mutation.edits().len(), 1);
    assert_eq!(
        DocumentMutationMap::from_transaction(&transaction),
        mutation
    );
}

/// Splitting of empty text, trailing newlines, and lone CR must be accurate, never losing or fabricating terminators.
#[test]
fn empty_trailing_newline_and_lone_cr_blocks_are_exact() {
    let empty_to_text = complete(run_diff("", "x"));
    let block = match empty_to_text.blocks().first() {
        Some(block) => block,
        None => panic!("expected insert block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Inserted);
    assert_eq!(block.old_range, 0..0);
    assert_eq!(block.new_range, 0..1);
    assert_eq!(block.old_lines, 0..0);
    assert_eq!(block.new_lines, 0..1);
    let draft = match build_merge_draft(&empty_to_text, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("empty merge failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, "x");
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected insert edit"),
    };
    assert_eq!(edit.range, 0..0);
    assert_eq!(&*edit.replacement, "x");

    let trailing = complete(run_diff("a\r\n", "a\r\nb\r\n"));
    let trailing_block = match trailing.blocks().first() {
        Some(block) => block,
        None => panic!("expected trailing insert block"),
    };
    assert_eq!(trailing_block.kind, DiffBlockKind::Inserted);
    assert_eq!(trailing_block.old_range, 3..3);
    assert_eq!(trailing_block.new_range, 3..6);
    let trailing_draft = match build_merge_draft(&trailing, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("trailing merge failed: {error:?}"),
    };
    assert_eq!(trailing_draft.merged_text, "a\r\nb\r\n");

    let cr_old = "x\ry\r";
    let cr_new = "x\ry\rz";
    let cr_result = complete(run_diff(cr_old, cr_new));
    let cr_block = match cr_result.blocks().first() {
        Some(block) => block,
        None => panic!("expected CR insert block"),
    };
    assert_eq!(cr_block.kind, DiffBlockKind::Inserted);
    assert_eq!(cr_block.old_range, 4..4);
    assert_eq!(cr_block.new_range, 4..5);
    assert_eq!(slice(cr_new, &cr_block.new_range), "z");
    let cr_draft = match build_merge_draft(&cr_result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("CR merge failed: {error:?}"),
    };
    assert_eq!(cr_draft.merged_text, "x\ry\rz");
    assert_eq!(cr_result.summary().old_lines, 2);
    assert_eq!(cr_result.summary().new_lines, 3);
}

/// Host input normalization must strip only the first BOM and unify CRLF/CR to LF, preserving all other body characters.
#[test]
fn normalize_diff_text_strips_bom_and_unifies_line_endings() {
    assert_eq!(&*normalize_diff_text("\u{feff}a\r\nb\rc\n"), "a\nb\nc\n");
    assert_eq!(&*normalize_diff_text("plain\n"), "plain\n");
    assert_eq!(&*normalize_diff_text("\u{feff}only-bom"), "only-bom");
    assert_eq!(
        &*normalize_diff_text("keep\u{feff}inner"),
        "keep\u{feff}inner"
    );
}

/// Normalized CRLF+BOM disk text must not produce a whole-document diff, and merge edits may only write LF.
#[test]
fn normalized_crlf_bom_disk_snapshot_produces_lf_only_merge_edits() {
    let local = normalize_diff_text("\u{feff}alpha\r\nbeta\r\n").into_owned();
    let incoming = normalize_diff_text("\u{feff}alpha\r\nBETA\r\n").into_owned();
    let result = complete(run_diff(&local, &incoming));
    assert_eq!(result.blocks().len(), 1);
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected single modified block"),
    };
    assert_eq!(slice(&local, &block.old_range), "beta\n");
    assert_eq!(slice(&incoming, &block.new_range), "BETA\n");
    let draft = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("normalized merge failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, "alpha\nBETA\n");
    assert_eq!(draft.edits.len(), 1);
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    assert_eq!(&*edit.replacement, "BETA\n");
    assert!(
        draft
            .edits
            .iter()
            .all(|edit| !edit.replacement.contains('\r') && !edit.replacement.contains('\u{feff}'))
    );
}
