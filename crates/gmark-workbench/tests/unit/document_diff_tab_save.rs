// @author kongweiguang

use super::*;
use crate::document_diff::{DiffScenario, DiffSnapshot};
use gmark_document_runtime::DocumentId;
use std::path::Path;

/// Capture output follows the existing budget: complete inputs produce a full diff, over-limit summaries downgrade directly to read-only and skip the full computation.
#[test]
fn compute_conflict_outcome_uses_existing_budget_and_degrade_path() {
    let document_id = DocumentId::new();
    let target_path = Path::new("docs").join("note.md");
    let target = MergeTarget {
        document_id,
        target_path: target_path.clone(),
        base_revision: DocumentRevision(1),
        disk_identity: FileIdentity {
            canonical_path: target_path,
            len: 20,
            modified_nanos: Some(2),
            platform_id: Some(Arc::from("disk")),
        },
    };
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(document_id),
        target_path: Some(target.target_path.clone()),
        old: DiffSnapshot::shared(
            document_id,
            target.base_revision,
            FileIdentity {
                canonical_path: target.target_path.clone(),
                len: 10,
                modified_nanos: Some(1),
                platform_id: Some(Arc::from("local")),
            },
            "a\nb\n",
        ),
        new: DiffSnapshot::plain("a\nc\n").with_identity(target.disk_identity.clone()),
        target: Some(target),
        oversize: None,
    };
    let outcome = compute_conflict_outcome(&capture).expect("complete diff");
    assert!(outcome.complete().is_some());
    assert_eq!(outcome.complete().expect("complete").blocks().len(), 1);

    let mut oversize = capture;
    oversize.oversize = Some(crate::document_diff::OversizeSummary {
        old_bytes: 70_000_000,
        new_bytes: 80_000_000,
        old_lines: 1,
        new_lines: 1,
        old_excerpt: "a".to_owned(),
        new_excerpt: "b".to_owned(),
        old_truncated: true,
        new_truncated: true,
    });
    let outcome = compute_conflict_outcome(&oversize).expect("degraded outcome");
    assert!(outcome.is_readonly());
    assert!(outcome.complete().is_none());
}
