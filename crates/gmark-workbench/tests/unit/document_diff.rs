// @author kongweiguang

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceAffinity, SourceAnchor, SourceSelection,
    Transaction,
};
use gmark_document_runtime::{DocumentId, FileIdentity};

use super::*;

/// Builds a stable file identity covering the four comparison fields: path, length, modification time, and platform file ID.
fn identity(path: &str, len: u64, modified: u128, platform: &str) -> FileIdentity {
    FileIdentity {
        canonical_path: PathBuf::from(path),
        len,
        modified_nanos: Some(modified),
        platform_id: Some(Arc::from(platform)),
    }
}

/// Runs the default-budget diff and fails directly on non-complete results, preventing tests from treating degraded results as complete diffs.
fn complete(outcome: DiffOutcome) -> DiffResult {
    match outcome {
        DiffOutcome::Complete(result) => result,
        DiffOutcome::Degraded(degraded) => {
            panic!(
                "expected complete diff, got degraded: {:?}",
                degraded.reason()
            )
        }
    }
}

/// Runs the default-budget diff and asserts a degraded result is returned.
fn degraded(outcome: DiffOutcome) -> DegradedDiff {
    match outcome {
        DiffOutcome::Degraded(degraded) => degraded,
        DiffOutcome::Complete(_) => panic!("expected degraded diff"),
    }
}

/// Synchronously generates and installs the review preview, keeping existing pure-model tests independent of GPUI background tasks.
fn install_preview_now(review: &mut DiffReview) {
    let result = match review.outcome().complete() {
        Some(result) => result,
        None => panic!("readonly review cannot build preview"),
    };
    let choices = review.choices().to_vec();
    let draft = match build_merge_draft(result, &choices) {
        Ok(draft) => draft,
        Err(error) => panic!("preview build failed: {error:?}"),
    };
    assert!(review.install_preview(&choices, Ok(draft)));
}

/// Runs the plain-text diff with the default budget and a not-canceled flag.
fn run_diff(old: &str, new: &str) -> DiffOutcome {
    let cancellation = DiffCancellation::new();
    match compute_diff(
        &DiffSnapshot::plain(old),
        &DiffSnapshot::plain(new),
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("unexpected diff error: {error:?}"),
    }
}

/// Runs the plain-text diff with a given budget, reused by degradation-boundary tests.
fn run_diff_with_budget(old: &str, new: &str, budget: &DiffBudget) -> DiffOutcome {
    let cancellation = DiffCancellation::new();
    match compute_diff(
        &DiffSnapshot::plain(old),
        &DiffSnapshot::plain(new),
        budget,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("unexpected diff error: {error:?}"),
    }
}

/// Safely converts a u64 source offset to usize; in tests, failure errors directly instead of silently truncating.
fn usize_from(value: u64) -> usize {
    match usize::try_from(value) {
        Ok(converted) => converted,
        Err(_) => panic!("offset does not fit usize"),
    }
}

/// Finds exact byte offsets in the test corpus, avoiding hand-written offsets drifting as examples change.
fn offset_in(text: &str, needle: &str) -> usize {
    match text.find(needle) {
        Some(offset) => offset,
        None => panic!("needle not found: {needle:?}"),
    }
}

/// Slices by UTF-8 range, asserting the range always lands on character boundaries, and returns the text.
fn slice<'a>(text: &'a str, range: &Range<u64>) -> &'a str {
    let start = usize_from(range.start);
    let end = usize_from(range.end);
    match text.get(start..end) {
        Some(slice) => slice,
        None => panic!("invalid UTF-8 slice {start}..{end}"),
    }
}

/// Extracts each inline segment's type and both sides' text within a block, making it easy to assert word/CJK highlight granularity directly.
fn inline_texts(block: &DiffBlock, old: &str, new: &str) -> Vec<(InlineSpanKind, String, String)> {
    block
        .inline
        .iter()
        .map(|span| {
            (
                span.kind,
                slice(old, &span.old_range).to_owned(),
                slice(new, &span.new_range).to_owned(),
            )
        })
        .collect()
}

/// Verifies inline segments contiguously cover the entire block range, with only Equal having identical text on both sides and other types satisfying their empty-side constraints.
fn assert_inline_covers(block: &DiffBlock, old: &str, new: &str) {
    let mut old_cursor = usize_from(block.old_range.start);
    let mut new_cursor = usize_from(block.new_range.start);
    for span in &block.inline {
        let old_start = usize_from(span.old_range.start);
        let old_end = usize_from(span.old_range.end);
        let new_start = usize_from(span.new_range.start);
        let new_end = usize_from(span.new_range.end);
        assert_eq!(old_start, old_cursor);
        assert_eq!(new_start, new_cursor);
        assert!(old_end >= old_start);
        assert!(new_end >= new_start);
        let old_piece = match old.get(old_start..old_end) {
            Some(piece) => piece,
            None => panic!("old inline span is not valid UTF-8 boundary"),
        };
        let new_piece = match new.get(new_start..new_end) {
            Some(piece) => piece,
            None => panic!("new inline span is not valid UTF-8 boundary"),
        };
        match span.kind {
            InlineSpanKind::Equal => assert_eq!(old_piece, new_piece),
            InlineSpanKind::Delete => assert!(new_start == new_end),
            InlineSpanKind::Insert => assert!(old_start == old_end),
            InlineSpanKind::Replace => {
                assert!(old_start < old_end && new_start < new_end);
            }
        }
        old_cursor = old_end;
        new_cursor = new_end;
    }
    assert_eq!(old_cursor, usize_from(block.old_range.end));
    assert_eq!(new_cursor, usize_from(block.new_range.end));
}

/// Simulates applying a single transaction at the baseline revision of a shared document; used only to independently cross-check edit ranges against the preview.
fn apply_transaction(local: &str, transaction: &Transaction) -> String {
    let mut text = local.to_owned();
    let mut previous_end = 0usize;
    for edit in &transaction.edits {
        let start = usize_from(edit.range.start);
        let end = usize_from(edit.range.end);
        assert!(start >= previous_end);
        previous_end = end;
    }
    for edit in transaction.edits.iter().rev() {
        let start = usize_from(edit.range.start);
        let end = usize_from(edit.range.end);
        assert!(text.is_char_boundary(start));
        assert!(text.is_char_boundary(end));
        text.replace_range(start..end, &edit.replacement);
    }
    text
}

/// Merges test base diffs with target binding, avoiding scattered duplicated identity fields across tests.
struct SampleSetup {
    outcome: DiffOutcome,
    target: MergeTarget,
}

/// Builds a merge fixture with two differing document identities, reused by confirmation and write-gate tests.
fn sample_merge_setup() -> SampleSetup {
    let document_id = DocumentId::new();
    let base_revision = DocumentRevision(9);
    let local_identity = identity("C:\\docs\\note.md", 100, 10, "local-file");
    let disk_identity = identity("C:\\docs\\note.md", 120, 20, "disk-file");
    let old = "alpha\r\nbeta\r\ngamma\r\n";
    let new = "alpha\r\nBETA\r\ngamma\r\ndelta\r\n";
    let old_snapshot = DiffSnapshot::shared(document_id, base_revision, local_identity, old);
    let new_snapshot = DiffSnapshot::plain(new).with_identity(disk_identity.clone());
    let cancellation = DiffCancellation::new();
    let outcome = match compute_diff(
        &old_snapshot,
        &new_snapshot,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("sample diff failed: {error:?}"),
    };
    let target = MergeTarget {
        document_id,
        target_path: PathBuf::from("C:\\docs\\note.md"),
        base_revision,
        disk_identity,
    };
    SampleSetup { outcome, target }
}

/// Generates a selection list keeping all incoming content, matching the fixture's diff-block count.
fn incoming_choices(outcome: &DiffOutcome) -> Vec<BlockChoice> {
    let count = match outcome.complete() {
        Some(result) => result.blocks().len(),
        None => panic!("sample diff must be complete"),
    };
    vec![BlockChoice::KeepIncoming; count]
}

/// Builds a target observation consistent with the fixture target, reducing boilerplate in confirmation-gate tests.
fn matching_observation(
    document_id: DocumentId,
    target_path: &Path,
    revision: DocumentRevision,
    disk_identity: &FileIdentity,
) -> TargetObservation {
    TargetObservation {
        document_id,
        target_path: target_path.to_path_buf(),
        local_revision: revision,
        disk_identity: Some(disk_identity.clone()),
    }
}

/// A pending-confirmation plan and its target fixture; the method uniformly generates the baseline observation, reducing field-combination errors.
struct SamplePlanFixture {
    target: MergeTarget,
    plan: MergePlan,
}

impl SamplePlanFixture {
    /// Generates a pre-confirmation observation from the current target fields, letting invalidation tests apply local mutations on a clean observation.
    fn matching_observation(&self) -> TargetObservation {
        matching_observation(
            self.target.document_id,
            &self.target.target_path,
            self.target.base_revision,
            &self.target.disk_identity,
        )
    }
}

/// Builds a pending-confirmation plan so each field-invalidation test starts from a clean state.
fn prepare_sample_plan() -> SamplePlanFixture {
    let setup = sample_merge_setup();
    let choices = incoming_choices(&setup.outcome);
    let plan = match MergePlan::prepare(&setup.outcome, &choices, setup.target.clone()) {
        Ok(plan) => plan,
        Err(error) => panic!("sample plan failed: {error:?}"),
    };
    SamplePlanFixture {
        target: setup.target,
        plan,
    }
}

/// A confirmed write-gate fixture bound to the post-apply revision, plus its expected observation.
struct AppliedFixture {
    applied: AppliedMerge,
    matching: TargetObservation,
}

/// Builds a confirmed write-gate fixture bound to the post-apply revision.
fn prepare_applied_fixture() -> AppliedFixture {
    let fixture = prepare_sample_plan();
    let observation = fixture.matching_observation();
    let mut plan = fixture.plan;
    let confirmed = match plan.confirm(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("sample confirmation failed: {error:?}"),
    };
    let applied_revision = DocumentRevision(fixture.target.base_revision.0 + 1);
    let applied = match confirmed.bind_applied_revision(applied_revision) {
        Ok(applied) => applied,
        Err(error) => panic!("sample applied binding failed: {error:?}"),
    };
    AppliedFixture {
        applied,
        matching: TargetObservation {
            local_revision: applied_revision,
            ..observation
        },
    }
}

/// Scripted cancellation probe for tests: starts returning canceled at the `cancel_at`-th check, covering mid-computation cancellation paths.
struct CancelAfter {
    checks: AtomicUsize,
    cancel_at: usize,
}

impl CancellationCheck for CancelAfter {
    /// Uses an atomic counter so cancellation happens at a deterministic checkpoint, avoiding multi-threaded timing flakiness.
    fn is_cancelled(&self) -> bool {
        let count = self.checks.fetch_add(1, Ordering::SeqCst) + 1;
        count >= self.cancel_at
    }
}

#[path = "diff_calculation_cases.rs"]
mod calculation_cases;
#[path = "diff_merge_cases.rs"]
mod merge_cases;
#[path = "diff_review_cases.rs"]
mod review_cases;
