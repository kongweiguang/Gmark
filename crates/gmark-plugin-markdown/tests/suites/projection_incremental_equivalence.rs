// @author kongweiguang

//! Behavioral equivalence and fallback-contract regression for localized incremental projection.
//!
//! These tests do not launch GPUI: they drive incremental updates directly with an immutable `DocumentSnapshot`, the old revision, and
//! `DocumentMutationMap`, then compare the result item by item against a full parse of the same snapshot.

use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use gmark_document::{
    DocumentSnapshot, Revision, SourceDocument, TextEdit, Transaction as DocumentTransaction,
};
use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceEdit, Transaction as CoreTransaction,
};
use gmark_document_runtime::DocumentId;
use gmark_plugin_markdown::PreparedBlockNode;
use gmark_plugin_markdown::projection::{
    PreparedProjection, ProjectionBudget, ProjectionFallbackReason, ProjectionMutationError,
    ProjectionUpdate, ProjectionUpdateError, ProjectionUpdateRequest,
};

const RICH_DOCUMENT: &str = concat!(
    "---\n",
    "title: Incremental Projection 中文\n",
    "---\n\n",
    "# Heading One\n\n",
    "Paragraph with **bold**, `inline`, [link][ref], and [^note].\n\n",
    "## Subheading\n\n",
    "- item one\n",
    "- item two\n",
    "  - nested item\n",
    "1. first numbered\n",
    "2. second numbered\n\n",
    "> [!NOTE] Callout title\n",
    "> Callout body\n\n",
    "| A | B |\n",
    "| --- | --- |\n",
    "| 1 | 2 |\n\n",
    "```rust\n",
    "fn main() {}\n",
    "```\n\n",
    "$$\n",
    "x^2 + y^2\n",
    "$$\n\n",
    "<div>\n",
    "html body\n",
    "</div>\n\n",
    "[ref]: https://example.org\n\n",
    "[^note]: footnote body\n\n",
    "Final paragraph.\n",
);

/// Compresses test edits into a single contiguous UTF-8 replacement so each case exercises the real minimal transaction range.
fn minimal_edit(previous: &str, current: &str) -> (Range<usize>, Arc<str>) {
    assert_ne!(previous, current, "test edit must change source");
    let prefix = previous
        .as_bytes()
        .iter()
        .zip(current.as_bytes())
        .take_while(|(left, right)| left == right)
        .count();
    let mut prefix = prefix;
    while prefix > 0 && (!previous.is_char_boundary(prefix) || !current.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let previous_tail = &previous[prefix..];
    let current_tail = &current[prefix..];
    let mut suffix = previous_tail
        .as_bytes()
        .iter()
        .rev()
        .zip(current_tail.as_bytes().iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    while suffix > 0
        && (!previous_tail.is_char_boundary(previous_tail.len() - suffix)
            || !current_tail.is_char_boundary(current_tail.len() - suffix))
    {
        suffix -= 1;
    }
    let range = prefix..previous.len() - suffix;
    let replacement: Arc<str> = Arc::from(&current[prefix..current.len() - suffix]);
    (range, replacement)
}

/// Advances the revision through real `SourceDocument` transactions and produces a `DocumentMutationMap` in the old coordinate system.
fn single_edit_update(
    document: &mut SourceDocument,
    next_text: &str,
) -> (Revision, DocumentSnapshot, DocumentMutationMap) {
    let old_revision = document.revision();
    let old_text = document.text();
    let (range, replacement) = minimal_edit(&old_text, next_text);
    let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(old_revision.get()),
        vec![SourceEdit::new(
            range.start as u64..range.end as u64,
            Arc::clone(&replacement),
        )],
    ));
    let transaction =
        DocumentTransaction::new(old_revision, vec![TextEdit::new(range, replacement)]);
    let snapshot = document
        .apply_transaction(transaction)
        .expect("behavior test transaction must apply");
    (old_revision, snapshot, mutation)
}

/// Constructs update requests uniformly so no behavior case omits the identity, original revision, or change mapping.
fn request<'a>(
    document_id: DocumentId,
    base_revision: Revision,
    snapshot: &'a DocumentSnapshot,
    mutation: &'a DocumentMutationMap,
) -> ProjectionUpdateRequest<'a> {
    ProjectionUpdateRequest {
        document_id,
        base_revision,
        snapshot,
        mutation,
        budget: ProjectionBudget::default(),
    }
}

/// Calls the incremental entry point and turns caller-contract errors into test failures; fallbacks are returned as-is for assertion.
fn apply_incremental(
    previous: &PreparedProjection,
    document_id: DocumentId,
    base_revision: Revision,
    snapshot: &DocumentSnapshot,
    mutation: &DocumentMutationMap,
) -> ProjectionUpdate {
    PreparedProjection::try_update_incremental(
        previous,
        request(document_id, base_revision, snapshot, mutation),
    )
    .expect("valid update request must not be rejected")
}

/// Recursively compares node types, hierarchy, table/HTML/resource semantics, and visible text, ignoring newly created UUIDs.
fn assert_node_equivalent(actual: &PreparedBlockNode, expected: &PreparedBlockNode) {
    let actual_record = &actual.record;
    let expected_record = &expected.record;
    assert_eq!(actual_record.kind, expected_record.kind);
    assert_eq!(actual_record.title, expected_record.title);
    assert_eq!(actual_record.raw_fallback, expected_record.raw_fallback);
    assert_eq!(
        actual_record.ordered_list_start,
        expected_record.ordered_list_start
    );
    assert_eq!(actual_record.table, expected_record.table);
    assert_eq!(actual_record.html, expected_record.html);
    assert_eq!(actual_record.resource, expected_record.resource);
    assert_eq!(
        actual_record.is_source_blank(),
        expected_record.is_source_blank()
    );
    assert_eq!(actual.children.len(), expected.children.len());
    for (actual_child, expected_child) in actual.children.iter().zip(&expected.children) {
        assert_node_equivalent(actual_child, expected_child);
    }
}

/// Compares all top-level nodes parsed for a single region slot.
fn assert_node_slots_equivalent(
    actual: Option<&Arc<[PreparedBlockNode]>>,
    expected: Option<&Arc<[PreparedBlockNode]>>,
) {
    match (actual, expected) {
        (None, None) => {}
        (Some(actual_nodes), Some(expected_nodes)) => {
            assert_eq!(actual_nodes.len(), expected_nodes.len());
            for (actual_node, expected_node) in actual_nodes.iter().zip(expected_nodes.iter()) {
                assert_node_equivalent(actual_node, expected_node);
            }
        }
        (actual, expected) => {
            panic!(
                "node slot presence diverged: actual={}, expected={}",
                actual.is_some(),
                expected.is_some()
            )
        }
    }
}

/// Compares the complete region index, node semantics, reference definitions, and snapshot consistency item by item (without reading the source line by line).
fn assert_projection_entries_equivalent(
    actual: &PreparedProjection,
    expected: &PreparedProjection,
    expected_text: &str,
) {
    assert_eq!(actual.document_id(), expected.document_id());
    assert_eq!(actual.revision(), expected.revision());
    assert_eq!(actual.line_count(), expected.line_count());
    assert_eq!(actual.region_count(), expected.region_count());
    assert!(
        actual.snapshot().matches_text(expected_text),
        "projection snapshot must stay aligned with authoritative source"
    );
    let mut actual_entries = actual.entries();
    let mut expected_entries = expected.entries();
    loop {
        match (actual_entries.next(), expected_entries.next()) {
            (None, None) => break,
            (Some(actual_entry), Some(expected_entry)) => {
                assert_eq!(actual_entry.index, expected_entry.index);
                assert_eq!(
                    actual_entry.region, expected_entry.region,
                    "region kind/line/byte range must match full parse at index {}",
                    actual_entry.index
                );
                assert_eq!(
                    actual_entry.forward_dependency, expected_entry.forward_dependency,
                    "forward dependency flag must match full parse at index {}",
                    actual_entry.index
                );
                assert_node_slots_equivalent(actual_entry.node, expected_entry.node);
            }
            (actual_entry, expected_entry) => panic!(
                "projection entry count diverged: actual_present={}, expected_present={}",
                actual_entry.is_some(),
                expected_entry.is_some()
            ),
        }
    }
    assert_eq!(
        actual.link_reference_definitions(),
        expected.link_reference_definitions(),
        "link reference definitions must match full parse"
    );
    assert_eq!(
        actual.image_reference_definitions(),
        expected.image_reference_definitions(),
        "image reference definitions must match full parse"
    );
}

/// Compares complete entry semantics and checks the authoritative source text read from the snapshot line by line and region by region.
fn assert_projection_equivalent(
    actual: &PreparedProjection,
    expected: &PreparedProjection,
    expected_text: &str,
) {
    assert_projection_entries_equivalent(actual, expected, expected_text);
    let lines = expected_text.split('\n').collect::<Vec<_>>();
    assert_eq!(lines.len(), actual.line_count());
    for (index, line) in lines.iter().enumerate() {
        let actual_line = actual
            .line_text(index)
            .expect("line index within projection must be readable");
        assert_eq!(&actual_line, line, "line {index} must match source");
    }
    for index in 0..expected.region_count() {
        let region = expected
            .region(index)
            .expect("expected region index must exist");
        let actual_region = actual
            .region_markdown(index)
            .expect("region index within projection must be readable");
        let expected_region = &expected_text[region.bytes.clone()];
        assert_eq!(
            actual_region, expected_region,
            "region {index} source range must match authoritative bytes"
        );
    }
}

/// The fallback reason must be an explicitly classifiable cause, preventing newly added uncovered fallback branches from silently passing later.
fn assert_fallback_reason(reason: ProjectionFallbackReason) {
    match reason {
        ProjectionFallbackReason::EmptyMutationWithChangedRevision
        | ProjectionFallbackReason::MutationSpanExceedsBudget
        | ProjectionFallbackReason::BudgetExceeded
        | ProjectionFallbackReason::ForwardDependencyUnresolved
        | ProjectionFallbackReason::FootnoteDefinitionChanged
        | ProjectionFallbackReason::ReferenceDefinitionChanged => {}
    }
}

/// Rewriting a plain paragraph only rescans locally, reuses the prefix and suffix, and aligns the full parse with the suffix offset item by item.
#[test]
fn ordinary_paragraph_edit_reuses_both_sides_and_matches_full_parse() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let initial_snapshot = document.snapshot();
    let previous = PreparedProjection::from_snapshot(document_id, initial_snapshot);
    let original_regions = previous
        .entries()
        .map(|entry| entry.region)
        .collect::<Vec<_>>();

    let next_text = RICH_DOCUMENT.replace(
        "Paragraph with **bold**, `inline`, [link][ref], and [^note].",
        "Paragraph with **bold**, `inline`, 中文与 emoji 🚀, [link][ref], and [^note].",
    );
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);
    assert_eq!(
        document.text(),
        next_text,
        "test edit must only change the target paragraph"
    );

    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    let ProjectionUpdate::Applied {
        projection,
        stats,
        dependencies,
    } = outcome
    else {
        panic!("ordinary paragraph edit must take the local incremental path");
    };
    let projection = *projection;
    assert!(
        stats.reused_prefix_regions >= 1,
        "regions before the edited paragraph must be reused"
    );
    assert!(
        stats.reused_suffix_regions >= 1,
        "regions after the edited paragraph must be reused"
    );
    assert!(
        stats.rescanned_regions <= 3,
        "ordinary paragraph edit should only rescan its local neighborhood"
    );
    assert!(dependencies.footnote_markers_touched);

    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert_projection_equivalent(&projection, &expected, &next_text);
    assert_eq!(
        projection
            .entries_in(2..5)
            .map(|entry| entry.index)
            .collect::<Vec<_>>(),
        vec![2, 3, 4],
        "local entry iteration must start directly at the requested index"
    );
    assert_eq!(
        projection
            .entry(2)
            .map(|entry| entry.region)
            .expect("indexed entry must exist"),
        expected.region(2).expect("full entry must exist")
    );

    let byte_delta = next_text.len() as isize - RICH_DOCUMENT.len() as isize;
    let line_delta =
        next_text.matches('\n').count() as isize - RICH_DOCUMENT.matches('\n').count() as isize;
    assert_ne!(
        byte_delta, 0,
        "fixture replacement changes UTF-8 byte length"
    );
    assert_eq!(
        line_delta, 0,
        "fixture replacement keeps line count unchanged"
    );
    assert_eq!(
        projection.region_count(),
        original_regions.len(),
        "local paragraph edit must not alter unrelated region count"
    );
    let old_tail = original_regions
        .last()
        .expect("fixture must have a trailing region");
    let new_tail = projection
        .region(projection.region_count().saturating_sub(1))
        .expect("updated projection must have a trailing region");
    assert_eq!(new_tail.lines, old_tail.lines);
    assert_eq!(
        new_tail.bytes.start as isize - old_tail.bytes.start as isize,
        byte_delta,
        "suffix byte offsets must shift by the accumulated UTF-8 delta"
    );
}

/// After inserting a newline, the reused suffix must shift its line numbers and UTF-8 byte ranges in sync.
#[test]
fn newline_insertion_shifts_suffix_line_and_byte_ranges() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = RICH_DOCUMENT.replace(
        "Paragraph with **bold**",
        "Paragraph with **bold**\ninserted line 中文",
    );
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);
    let byte_delta = next_text.len() as isize - RICH_DOCUMENT.len() as isize;
    let line_delta = 1isize;

    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    let ProjectionUpdate::Applied {
        projection, stats, ..
    } = outcome
    else {
        panic!("single-line insertion must stay local");
    };
    let projection = *projection;
    assert!(stats.reused_suffix_regions >= 1);

    let old_suffix = previous
        .entries()
        .map(|entry| entry.region)
        .find(|region| region.lines.start >= 20)
        .expect("fixture must contain a suffix region");
    let expected_lines = (old_suffix.lines.start as isize + line_delta) as usize;
    let expected_bytes_start = (old_suffix.bytes.start as isize + byte_delta) as usize;
    assert!(
        projection.entries().any(|entry| {
            entry.region.lines.start == expected_lines
                && entry.region.bytes.start == expected_bytes_start
        }),
        "all reused suffix regions must shift by cumulative line and byte deltas"
    );
    assert_eq!(projection.line_count(), previous.line_count() + 1);
    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert_projection_equivalent(&projection, &expected, &next_text);
}

#[path = "projection_incremental_equivalence/boundaries.rs"]
mod boundaries;
