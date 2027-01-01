// @author kongweiguang

use super::*;

/// Boundary changes in headings, lists, tables, fences, formulas, Callouts, and HTML must not reuse stale regions.
#[test]
fn special_block_boundaries_are_locally_reparsed_or_explicitly_fallback() {
    let cases = [
        ("heading level", "# Heading One", "## Heading One"),
        (
            "list indentation and numbering",
            "- item one\n- item two\n  - nested item\n1. first numbered",
            "- item one\n  - reindented item\n    - nested item\n7. first numbered",
        ),
        (
            "table alignment row",
            "| A | B |\n| --- | --- |\n| 1 | 2 |",
            "| A | B |\n| :--- | ---: |\n| 1 | 2 |",
        ),
        (
            "fenced code fence extension",
            "```rust\nfn main() {}\n```",
            "```rust\nfn main() {}\n```\n\n```rust\nfn second() {}\n```",
        ),
        (
            "display math body",
            "$$\nx^2 + y^2\n$$",
            "$$\nx^3 + y^2\n$$",
        ),
        (
            "callout body",
            "> [!NOTE] Callout title\n> Callout body",
            "> [!WARNING] Callout title\n> Callout body changed",
        ),
        (
            "html close tag",
            "<div>\nhtml body\n</div>",
            "<div>\nhtml body\n<span>inner</span>\n</div>",
        ),
    ];

    for (name, old_fragment, new_fragment) in cases {
        let document_id = DocumentId::new();
        let source = RICH_DOCUMENT.replace(old_fragment, new_fragment);
        let mut document = SourceDocument::new(RICH_DOCUMENT);
        let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
        let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &source);
        assert_eq!(document.text(), source, "case {name} must update document");

        let outcome = apply_incremental(
            &previous,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        match outcome {
            ProjectionUpdate::Applied { projection, .. } => {
                let projection = *projection;
                assert_projection_equivalent(&projection, &expected, &source);
            }
            ProjectionUpdate::Fallback(reason) => {
                assert_fallback_reason(reason);
                // A conservative fallback must only read the same authoritative snapshot and must not rewrite any unedited source.
                assert_eq!(
                    document.text(),
                    source,
                    "case {name} source changed on fallback"
                );
            }
        }
    }
}

/// Deciding whether a list item continues across blank lines requires looking back at the previous List, not just rescanning the Blank.
#[test]
fn list_lookahead_across_blank_region_keeps_boundaries_equivalent() {
    let document_id = DocumentId::new();
    let source = "- item\n\nparagraph\n\ntail\n";
    let mut document = SourceDocument::new(source);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = source.replace("paragraph", "  continuation");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);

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
        panic!("list continuation edit should be locally reparsed");
    };
    let projection = *projection;
    assert!(
        stats.reused_suffix_regions >= 1,
        "tail after the list must still be reused"
    );
    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert_projection_equivalent(&projection, &expected, &next_text);
    let projection_first = projection.region(0).expect("first region must exist");
    let expected_first = expected.region(0).expect("first region must exist");
    assert_eq!(projection_first.kind, expected_first.kind);
    assert_eq!(projection_first.lines, expected_first.lines);
}

/// A previously unclosed fence may be closed by a later edit and must fall back instead of reusing the old prefix.
#[test]
fn unclosed_forward_construct_forces_fallback_when_later_edit_closes_it() {
    let document_id = DocumentId::new();
    let source = "```rust\nunclosed\n\nlater paragraph\n";
    let mut document = SourceDocument::new(source);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = source.replace("later paragraph", "```\n\nlater paragraph");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);

    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    assert!(
        matches!(
            outcome,
            ProjectionUpdate::Fallback(
                ProjectionFallbackReason::ForwardDependencyUnresolved
                    | ProjectionFallbackReason::BudgetExceeded
            )
        ),
        "closing an earlier potentially-open fence must not reuse stale prefix"
    );
    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert!(expected.snapshot().matches_text(&next_text));
    assert_eq!(document.text(), next_text);
}

/// Changes to link/image reference definitions and footnote definitions must trigger a cross-block dependency fallback.
#[test]
fn reference_and_footnote_definition_changes_require_fallback() {
    let mutations = [
        (
            "[ref]: https://example.org",
            "[ref]: https://changed.example.org",
            "link target",
        ),
        (
            "[^note]: footnote body",
            "[^other]: footnote body",
            "footnote id",
        ),
        (
            "Final paragraph.\n",
            "Final paragraph.\n\n[new]: https://new.example.org\n",
            "added definition",
        ),
    ];

    for (old_fragment, new_fragment, name) in mutations {
        let document_id = DocumentId::new();
        let source = RICH_DOCUMENT.replace(old_fragment, new_fragment);
        let mut document = SourceDocument::new(RICH_DOCUMENT);
        let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
        let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &source);

        let outcome = apply_incremental(
            &previous,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        match outcome {
            ProjectionUpdate::Fallback(
                ProjectionFallbackReason::ReferenceDefinitionChanged
                | ProjectionFallbackReason::FootnoteDefinitionChanged,
            ) => {}
            ProjectionUpdate::Fallback(other) => {
                panic!("case {name} returned unexpected fallback {other:?}");
            }
            ProjectionUpdate::Applied { projection, .. } => {
                let projection = *projection;
                let expected =
                    PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
                assert_projection_equivalent(&projection, &expected, &source);
                panic!("case {name} reused stale cross-block dependency state");
            }
        }
        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        assert_ne!(
            previous.link_reference_definitions(),
            expected.link_reference_definitions(),
            "case {name} must change a cross-block definition dependency"
        );
        assert_eq!(document.text(), source);
    }
}

/// Document identity, original revision, and invalid UTF-8 changes must report explicit errors instead of silently falling back.
#[test]
fn document_identity_revision_and_mutation_contract_failures_are_explicit() {
    let document_id = DocumentId::new();
    let other_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = RICH_DOCUMENT.replace("Final paragraph.", "Final paragraph edited.");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);

    let identity_error = PreparedProjection::try_update_incremental(
        &previous,
        request(other_id, base_revision, &next_snapshot, &mutation),
    )
    .expect_err("document identity mismatch must be an error");
    assert_eq!(
        identity_error,
        ProjectionUpdateError::DocumentIdentityMismatch {
            previous: document_id,
            requested: other_id,
        }
    );

    let revision_error = PreparedProjection::try_update_incremental(
        &previous,
        request(
            document_id,
            Revision::from_u64(base_revision.get() + 99),
            &next_snapshot,
            &mutation,
        ),
    )
    .expect_err("base revision mismatch must be an error");
    assert_eq!(
        revision_error,
        ProjectionUpdateError::BaseRevisionMismatch {
            previous: base_revision,
            base_revision: Revision::from_u64(base_revision.get() + 99),
        }
    );

    let out_of_bounds = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(base_revision.get()),
        vec![SourceEdit::new(
            (RICH_DOCUMENT.len() as u64 - 1)..(RICH_DOCUMENT.len() as u64 + 5),
            "x",
        )],
    ));
    let bounds_error = PreparedProjection::try_update_incremental(
        &previous,
        request(document_id, base_revision, &next_snapshot, &out_of_bounds),
    )
    .expect_err("out-of-bounds mutation must be rejected");
    assert!(matches!(
        bounds_error,
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::RangeOutOfBounds { .. })
    ));

    let mid_char = RICH_DOCUMENT.find('中').expect("fixture contains CJK") + 1;
    let bad_mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(base_revision.get()),
        vec![SourceEdit::new(mid_char as u64..mid_char as u64, "x")],
    ));
    let boundary_error = PreparedProjection::try_update_incremental(
        &previous,
        request(document_id, base_revision, &next_snapshot, &bad_mutation),
    )
    .expect_err("non-UTF-8 boundary mutation must be rejected");
    assert!(matches!(
        boundary_error,
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::NonUtf8Boundary { .. })
    ));
}

/// Multiple edits within one mutation map must be rescanned together with cumulative offsets while staying equivalent.
#[test]
fn multiple_edits_in_one_mutation_map_preserve_equivalence() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let old_revision = document.revision();

    let first = RICH_DOCUMENT
        .find("# Heading One")
        .expect("fixture heading exists");
    let second = RICH_DOCUMENT
        .find("Final paragraph.")
        .expect("fixture tail exists");
    let first_range = first..first + "# Heading One".len();
    let second_range = second..second + "Final paragraph.".len();
    let edits = vec![
        SourceEdit::new(
            first_range.start as u64..first_range.end as u64,
            "# Renamed Heading",
        ),
        SourceEdit::new(
            second_range.start as u64..second_range.end as u64,
            "Final paragraph edited.",
        ),
    ];
    let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(old_revision.get()),
        edits.clone(),
    ));
    let text_edits = edits
        .iter()
        .map(|edit| {
            TextEdit::new(
                edit.range.start as usize..edit.range.end as usize,
                Arc::clone(&edit.replacement),
            )
        })
        .collect();
    let next_snapshot = document
        .apply_transaction(DocumentTransaction::new(old_revision, text_edits))
        .expect("multi-edit transaction must apply");
    let next_text = document.text();

    let outcome = apply_incremental(
        &previous,
        document_id,
        old_revision,
        &next_snapshot,
        &mutation,
    );
    match outcome {
        ProjectionUpdate::Applied { projection, .. } => {
            let projection = *projection;
            let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
            assert_projection_equivalent(&projection, &expected, &next_text);
        }
        ProjectionUpdate::Fallback(reason) => {
            assert_fallback_reason(reason);
        }
    }
}

/// Budget exhaustion returns an explicit fallback reason; the authoritative snapshot and document body remain unchanged.
#[test]
fn budget_exhaustion_returns_explicit_fallback_without_touching_source() {
    let document_id = DocumentId::new();
    let long_source = (0..400)
        .map(|index| format!("paragraph {index}\n\n"))
        .collect::<String>();
    let mut document = SourceDocument::new(&long_source);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let edited = long_source.replace("paragraph 5\n", "paragraph 5 edited\n");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &edited);

    let mut update_request = request(document_id, base_revision, &next_snapshot, &mutation);
    update_request.budget = ProjectionBudget {
        max_scan_bytes: 0,
        max_scan_lines: 0,
        max_rescanned_regions: 0,
    };
    let outcome = PreparedProjection::try_update_incremental(&previous, update_request)
        .expect("budget exhaustion is a fallback, not a contract error");
    match outcome {
        ProjectionUpdate::Fallback(reason) => {
            assert!(matches!(
                reason,
                ProjectionFallbackReason::BudgetExceeded
                    | ProjectionFallbackReason::MutationSpanExceedsBudget
            ));
        }
        ProjectionUpdate::Applied { .. } => panic!("zero budget must not apply incremental scan"),
    }
    assert_eq!(document.text(), edited);
    assert!(
        next_snapshot.matches_text(&edited),
        "fallback path must leave authoritative snapshot untouched"
    );
}

/// Same revision with no changes reuses the old projection directly, producing no rescan work.
#[test]
fn unchanged_revision_without_edits_reuses_projection() {
    let document_id = DocumentId::new();
    let document = SourceDocument::new(RICH_DOCUMENT);
    let snapshot = document.snapshot();
    let previous = PreparedProjection::from_snapshot(document_id, snapshot.clone());
    let outcome = PreparedProjection::try_update_incremental(
        &previous,
        request(
            document_id,
            snapshot.revision(),
            &snapshot,
            &DocumentMutationMap::empty(),
        ),
    )
    .expect("same snapshot without edits is a valid no-op");
    let ProjectionUpdate::Applied {
        projection, stats, ..
    } = outcome
    else {
        panic!("no-op update must reuse previous projection");
    };
    let projection = *projection;
    assert_eq!(stats.rescanned_regions, 0);
    assert_eq!(stats.reused_prefix_regions, previous.region_count());
    assert_eq!(stats.reused_suffix_regions, 0);
    assert_projection_equivalent(&projection, &previous, RICH_DOCUMENT);
}

/// Builds a stable corpus of exactly 100,000 lines and 50,000 paragraph regions.
fn hundred_thousand_line_source() -> String {
    let mut source = String::with_capacity(2 * 1024 * 1024);
    for index in 0..50_000usize {
        if index > 0 {
            source.push_str("\n\n");
        }
        write!(&mut source, "paragraph {index}").expect("writing to String cannot fail");
    }
    source.push('\n');
    source
}

/// Edits at the start, middle, and end of a 100k-line document must keep the work local and match a full parse semantically item by item.
#[test]
fn hundred_thousand_line_edits_at_begin_middle_end_stay_local() {
    let source = hundred_thousand_line_source();
    assert_eq!(source.split('\n').count(), 100_000);
    let document_id = DocumentId::new();
    let base_document = SourceDocument::new(&source);
    let baseline = PreparedProjection::from_snapshot(document_id, base_document.snapshot());
    assert_eq!(baseline.line_count(), 100_000);
    let base_regions = baseline.region_count();
    assert!(base_regions >= 100_000);

    let targets = [0usize, 25_000, 49_999];
    let mut measured = Vec::new();
    for target in targets {
        let mut document = SourceDocument::new(&source);
        let needle = format!("paragraph {target}");
        let replacement = format!("paragraph {target} edited");
        let next_text = source.replacen(&needle, &replacement, 1);
        assert_ne!(next_text, source);
        let (base_revision, next_snapshot, mutation) =
            single_edit_update(&mut document, &next_text);

        let outcome = apply_incremental(
            &baseline,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        let (projection, stats) = match outcome {
            ProjectionUpdate::Applied {
                projection, stats, ..
            } => (*projection, stats),
            ProjectionUpdate::Fallback(reason) => {
                panic!("target {target} must use local incremental path, got {reason:?}")
            }
        };
        assert!(
            stats.rescanned_regions <= 4,
            "target {target} rescanned too many regions: {stats:?}"
        );
        assert!(
            stats.scanned_lines <= 2_048,
            "target {target} scanned too many lines: {stats:?}"
        );
        assert!(
            stats.scanned_bytes <= 64 * 1024,
            "target {target} scanned too many bytes: {stats:?}"
        );
        assert!(
            stats.structural_entries <= 2_048,
            "target {target} cloned too many region entries: {stats:?}"
        );
        assert!(
            stats.tree_nodes_allocated <= 512,
            "target {target} allocated too many tree nodes: {stats:?}"
        );
        assert!(
            stats.tree_nodes_allocated > 0,
            "target {target} must report tree update work"
        );
        assert!(
            stats.reused_prefix_regions + stats.reused_suffix_regions >= base_regions - 4,
            "target {target} must reuse almost all regions: {stats:?}"
        );

        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        assert_projection_entries_equivalent(&projection, &expected, &next_text);

        let target_line = target * 2;
        let expected_line = next_text
            .split('\n')
            .nth(target_line)
            .expect("edited line must exist");
        assert_eq!(
            projection
                .line_text(target_line)
                .expect("edited line must be readable"),
            expected_line
        );
        let target_region = projection
            .entry_for_line(target_line)
            .expect("edited line must resolve to a region");
        let expected_region = expected
            .entry_for_line(target_line)
            .expect("edited line must resolve in full parse");
        assert_eq!(target_region.index, expected_region.index);
        assert_eq!(target_region.region, expected_region.region);
        let target_byte = next_text
            .find(&replacement)
            .expect("replacement must exist in updated source");
        let by_byte = projection
            .entry_for_byte(target_byte)
            .expect("edited byte must resolve to a region");
        let expected_by_byte = expected
            .entry_for_byte(target_byte)
            .expect("edited byte must resolve in full parse");
        assert_eq!(by_byte.index, expected_by_byte.index);
        assert_eq!(by_byte.region, expected_by_byte.region);
        let last_index = projection.region_count().saturating_sub(1);
        assert_eq!(
            projection
                .region_markdown(last_index)
                .expect("last region must be readable"),
            expected
                .region_markdown(last_index)
                .expect("last region must be readable in full parse")
        );
        measured.push(stats);
    }
    for stats in measured {
        assert!(stats.tree_nodes_allocated <= 512);
        assert!(stats.structural_entries <= 2_048);
    }
}

/// Fixed-seed random edits may take the fast path or an explicit fallback, but must never diverge from a full parse.
#[test]
fn seeded_random_edits_never_diverge_from_full_parse() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let mut previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut applied = 0usize;
    let mut fallback = 0usize;
    let replacements = [
        "x", "文", "🚀", "\n", "`", "```", "- ", "> ", "[", "]", "# ", " ",
    ];

    for step in 0..80 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let current = document.text();
        let boundaries = current
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(current.len()))
            .collect::<Vec<_>>();
        let pick = |salt: u64| -> usize {
            let raw = state
                .wrapping_add(salt.wrapping_mul(0xBF58_476D_1CE4_E5B9))
                .rotate_left(17) as usize;
            boundaries[raw % boundaries.len()]
        };
        let start = pick(1);
        let end = match step % 4 {
            0 => {
                let next_index = boundaries
                    .iter()
                    .position(|boundary| *boundary > start)
                    .unwrap_or(boundaries.len() - 1);
                boundaries[next_index]
            }
            1 => start,
            _ => {
                let raw_end = pick(2);
                raw_end.max(start)
            }
        };
        let replacement = replacements[(state as usize + step) % replacements.len()];
        let mut next = String::with_capacity(current.len() + replacement.len());
        next.push_str(&current[..start]);
        next.push_str(replacement);
        next.push_str(&current[end..]);
        if next == current {
            continue;
        }

        let old_revision = document.revision();
        let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
            DocumentRevision(old_revision.get()),
            vec![SourceEdit::new(start as u64..end as u64, replacement)],
        ));
        let snapshot = document
            .apply_transaction(DocumentTransaction::new(
                old_revision,
                vec![TextEdit::new(start..end, replacement)],
            ))
            .expect("random edit must apply to SourceDocument");
        assert_eq!(document.text(), next);

        let outcome = apply_incremental(&previous, document_id, old_revision, &snapshot, &mutation);
        match outcome {
            ProjectionUpdate::Applied { projection, .. } => {
                applied += 1;
                let projection = *projection;
                let expected = PreparedProjection::from_snapshot(document_id, snapshot.clone());
                assert_projection_equivalent(&projection, &expected, &next);
                previous = projection;
            }
            ProjectionUpdate::Fallback(reason) => {
                fallback += 1;
                assert_fallback_reason(reason);
                // After a fallback, rebuild fully from the authoritative snapshot before continuing the next round of random edits.
                previous = PreparedProjection::from_snapshot(document_id, snapshot.clone());
                assert_projection_equivalent(&previous, &previous, &next);
            }
        }
        assert_eq!(previous.revision(), snapshot.revision());
        assert!(previous.snapshot().matches_text(&next));
    }
    assert!(
        applied > 0,
        "seeded edits should exercise the local fast path (fallback={fallback})"
    );
}

/// For plain edits near headings/Setext/footnotes and real reference changes in a mixed document, incremental results must be item-by-item equivalent to
/// a full parse; footnote definition changes still fall back explicitly, avoiding a split between local line gating and full projection semantics.
#[test]
fn mixed_heading_setext_footnote_edits_match_full_parse() {
    let source = "# Heading One\n\nSetext Title\n---\n\nPlain paragraph with [^note] reference.\n\n---\n\n[^note]: footnote body\n";
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(source);
    let mut previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let mut current_text = source.to_owned();

    for (old, new) in [
        ("Plain paragraph", "Plain paragraph edited"),
        ("reference.", "changed reference."),
        ("Setext Title", "Setext Renamed"),
        ("Heading One", "Heading Renamed"),
    ] {
        let next_text = current_text.replacen(old, new, 1);
        assert_ne!(next_text, current_text, "{old} edit must change source");
        let (base_revision, next_snapshot, mutation) =
            single_edit_update(&mut document, &next_text);
        let outcome = apply_incremental(
            &previous,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        let ProjectionUpdate::Applied { projection, .. } = outcome else {
            panic!("mixed local edit {old:?} must stay on the incremental path");
        };
        let projection = *projection;
        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        assert_projection_equivalent(&projection, &expected, &next_text);
        previous = projection;
        current_text = next_text;
    }

    let next_text = current_text.replacen("[^note]: footnote body", "[^note]: footnote changed", 1);
    assert_ne!(next_text, current_text);
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);
    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    match outcome {
        ProjectionUpdate::Fallback(ProjectionFallbackReason::FootnoteDefinitionChanged) => {
            let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
            assert_projection_equivalent(&expected, &expected, &next_text);
        }
        other => panic!("footnote definition change must explicitly fall back, got {other:?}"),
    }
    assert_eq!(document.text(), next_text);
}
