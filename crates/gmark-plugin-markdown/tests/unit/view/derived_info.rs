// @author kongweiguang

use super::*;
use std::sync::Arc;

use gmark_document::{SourceDocument, TextEdit, Transaction as DocumentTransaction};
use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceEdit, Transaction as CoreTransaction,
};

fn apply_single_edit(
    old_text: &str,
    range: Range<usize>,
    replacement: &str,
) -> (DocumentSnapshot, DocumentSnapshot, DocumentMutationMap) {
    let mut document = SourceDocument::new(old_text);
    let old_snapshot = document.snapshot();
    let revision = document.revision();
    let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(revision.get()),
        vec![SourceEdit::new(
            range.start as u64..range.end as u64,
            Arc::<str>::from(replacement),
        )],
    ));
    let new_snapshot = document
        .apply_transaction(DocumentTransaction::new(
            revision,
            vec![TextEdit::new(range, replacement.to_owned())],
        ))
        .expect("test transaction must apply");
    (old_snapshot, new_snapshot, mutation)
}

#[test]
fn incremental_character_count_tracks_grapheme_boundaries_and_multi_edits() {
    let cases = [
        ("e\u{301}x\nhello\n", 3, "\u{301}"),
        ("a👨‍👩‍👧‍👦b\n", "a👨‍👩‍👧‍👦b\n".find('👨').unwrap(), ""),
        ("你好世界\n", 6, "🚀"),
        ("a\nb\n", 1, "\n\n"),
        ("line\n", 5, "\n"),
    ];
    for (old_text, start, replacement) in cases {
        let end = if replacement.is_empty() {
            start + 4
        } else {
            start
        };
        let (old_snapshot, new_snapshot, mutation) =
            apply_single_edit(old_text, start..end.min(old_text.len()), replacement);
        let old_count = count_characters(old_text);
        let expected = count_characters(&new_snapshot.text());
        let actual = incremental_grapheme_count(&old_snapshot, &new_snapshot, old_count, &mutation)
            .expect("incremental grapheme count must converge");
        assert_eq!(
            actual, expected,
            "case old={old_text:?} repl={replacement:?}"
        );
    }

    let old_text = "one\n二\nthree\n";
    let first = old_text.find("one").unwrap();
    let second = old_text.find("three").unwrap();
    let edits_old = [(first..first + 3, "一"), (second..second + 5, "三\n四")];
    let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(0),
        edits_old
            .iter()
            .map(|(range, replacement)| {
                SourceEdit::new(
                    range.start as u64..range.end as u64,
                    Arc::<str>::from(*replacement),
                )
            })
            .collect(),
    ));
    let mut document = SourceDocument::new(old_text);
    let old_snapshot = document.snapshot();
    let revision = document.revision();
    let new_snapshot = document
        .apply_transaction(DocumentTransaction::new(
            revision,
            edits_old
                .iter()
                .map(|(range, replacement)| TextEdit::new(range.clone(), (*replacement).to_owned()))
                .collect(),
        ))
        .expect("multi edit must apply");
    let actual = incremental_grapheme_count(
        &old_snapshot,
        &new_snapshot,
        count_characters(old_text),
        &mutation,
    )
    .expect("multi-edit count must converge");
    assert_eq!(actual, count_characters(&new_snapshot.text()));

    let bad_mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(0),
        vec![SourceEdit::new(0..99, "x")],
    ));
    assert!(
        incremental_grapheme_count(
            &old_snapshot,
            &new_snapshot,
            count_characters(old_text),
            &bad_mutation,
        )
        .is_err()
    );
}

#[test]
fn mutation_analysis_gates_heading_footnote_and_reference_dependencies() {
    let source = "# Title\n\nparagraph\n\n[^n]: body\n\n[ref]: https://a\n";
    let paragraph = source.find("paragraph").unwrap();
    let (old_snapshot, new_snapshot, mutation) =
        apply_single_edit(source, paragraph..paragraph + "paragraph".len(), "changed");
    let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation).unwrap();
    assert!(!analysis.headings);
    assert!(!analysis.footnotes);
    assert!(!analysis.references);
    assert_eq!(analysis.edits.len(), 1);
    assert_eq!(analysis.edits[0].line_delta, 0);

    let title = source.find("Title").unwrap();
    let (old_snapshot, new_snapshot, mutation) =
        apply_single_edit(source, title..title + 5, "Renamed");
    assert!(
        analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
            .unwrap()
            .headings
    );

    let body = source.find("body").unwrap();
    let (old_snapshot, new_snapshot, mutation) =
        apply_single_edit(source, body..body + 4, "changed");
    assert!(
        analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
            .unwrap()
            .footnotes
    );

    let target = source.find("https://a").unwrap();
    let (old_snapshot, new_snapshot, mutation) =
        apply_single_edit(source, target..target + 9, "https://b");
    let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation).unwrap();
    assert!(analysis.references);
}

/// The 16 KiB/256 KiB context windows of real mixed documents may truncate inside CJK/emoji code points;
/// derived analysis and incremental grapheme counting must find line boundaries by raw bytes and must not spuriously fall back legal UTF-8 edits to the background.
#[test]
fn unicode_context_windows_do_not_fall_back_inside_multibyte_characters() {
    let mut source = String::new();
    for _ in 0..3000 {
        source.push_str(&"中".repeat(30));
        source.push('\n');
    }
    let start = source.len() - 1;
    let (old_snapshot, new_snapshot, mutation) = apply_single_edit(&source, start..start, "x");
    let count = incremental_grapheme_count(
        &old_snapshot,
        &new_snapshot,
        count_characters(&source),
        &mutation,
    )
    .expect("multibyte context window must not fail strict text range checks");
    assert_eq!(count, count_characters(&new_snapshot.text()));
    let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
        .expect("line context window must not fail inside a multibyte character");
    assert_eq!(analysis.edits.len(), 1);
    assert!(!analysis.headings);
    assert!(!analysis.footnotes);
}

/// Ordinary same-line input must not rebuild due to existing footnote references/adjacent headings or rules; real headings, Setext,
/// footnote definition/reference changes, and code fences/uncertain cross-line boundaries must trigger a conservative refresh.
#[test]
fn local_line_edits_only_refresh_changed_semantics() {
    let cases = [
        (
            "Text [^note] here\n\n[^note]: body\n",
            "Text",
            "Words",
            false,
            false,
        ),
        (
            "# Heading\n\nordinary paragraph\n\n---\n\n[^note]: body\n",
            "ordinary",
            "changed",
            false,
            false,
        ),
        (
            "Title\n===\n\nordinary paragraph\n",
            "ordinary",
            "changed",
            false,
            false,
        ),
        (
            "Use `[^note]` literal text\n\n[^note]: body\n",
            "literal",
            "changed",
            false,
            false,
        ),
        ("Plain paragraph\n", "Plain", "# Plain", true, false),
        ("# Plain paragraph\n", "# ", "", true, false),
        ("Title\n===\n", "Title", "Renamed", true, false),
        ("Title\n===\n", "===", "---", true, false),
        ("Title\nplain\n", "plain", "===", true, false),
        (
            "Paragraph text\n",
            "Paragraph",
            "Paragraph [^n]",
            false,
            true,
        ),
        ("Paragraph [^a] text\n", "[^a]", "[^b]", false, true),
        ("plain\n", "plain", "```", true, true),
        ("alpha\nbeta\n", "\n", "", true, true),
        (
            "alpha\nbeta\ngamma\n",
            "alpha\nbeta",
            "changed\nlines",
            false,
            false,
        ),
    ];
    for (index, (source, needle, replacement, expect_headings, expect_footnotes)) in
        cases.into_iter().enumerate()
    {
        let start = source.find(needle).expect("case needle must exist");
        let (old_snapshot, new_snapshot, mutation) =
            apply_single_edit(source, start..start + needle.len(), replacement);
        let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
            .expect("dependency analysis case must stay within budget");
        assert_eq!(
            analysis.headings, expect_headings,
            "case {index} heading dependency mismatch"
        );
        assert_eq!(
            analysis.footnotes, expect_footnotes,
            "case {index} footnote dependency mismatch"
        );
        assert_eq!(analysis.edits.len(), 1);
    }
}

#[test]
fn outline_shift_moves_only_suffix_and_rejects_overlapping_heading() {
    let entry = |id: u64, start: usize, line: usize| CachedOutlineEntry {
        entity_id: EntityId::from(id),
        record_id: id as u128,
        id: format!("h{id}"),
        title: format!("title{id}"),
        normalized_title: format!("title{id}"),
        level: 1,
        source_byte_start: start,
        source_byte_end: start + 8,
        source_line: line,
    };
    let mut state = DerivedViewState {
        revision: 0,
        char_count: 0,
        last_snapshot: None,
        outline: RefCell::new(OutlineCache {
            entries: vec![entry(1, 0, 1), entry(2, 20, 3)],
            revision: 0,
            initialized: true,
        }),
        footnote_due: false,
        spellcheck_checked: HashMap::new(),
        _char_count_task: None,
        char_count_generation: 0,
        lazy_outline_rebuilds: Cell::new(0),
        metrics: DerivedInfoMetrics::default(),
    };
    let shift = MutationAnalysis {
        edits: vec![EditDelta {
            old_range: 10..12,
            byte_delta: 3,
            line_delta: 1,
        }],
        ..MutationAnalysis::default()
    };
    assert!(state.apply_outline_shift(&shift));
    assert_eq!(state.outline.borrow().entries[0].source_line, 1);
    assert_eq!(state.outline.borrow().entries[1].source_line, 4);
    assert_eq!(state.outline.borrow().entries[1].source_byte_start, 23);
    assert_eq!(state.metrics.outline_shift_updates, 1);

    let overlap = MutationAnalysis {
        edits: vec![EditDelta {
            old_range: 4..6,
            byte_delta: 2,
            line_delta: 0,
        }],
        ..MutationAnalysis::default()
    };
    assert!(!state.apply_outline_shift(&overlap));
}

/// A mutation chain spanning two consecutive revisions must map inversely onto the old baseline, collapsing into one local count,
/// covering cases where an earlier length change drifts later edit coordinates, and matching the full grapheme count.
#[test]
fn incremental_chain_folds_multi_revision_edits_without_full_text() {
    let old_text = "alpha\nbeta\ngamma\n";
    let first = DocumentMutationMap::with_inverse(
        &[SourceEdit::new(0..5, "一")],
        &[SourceEdit::new(0..3, "alpha")],
    );
    let second = DocumentMutationMap::with_inverse(
        &[SourceEdit::new(4..8, "二\nx")],
        &[SourceEdit::new(4..9, "beta")],
    );
    let mut document = SourceDocument::new(old_text);
    let old_snapshot = document.snapshot();
    let revision = document.revision();
    document
        .apply_transaction(DocumentTransaction::new(
            revision,
            vec![TextEdit::new(0..5, "一".to_owned())],
        ))
        .expect("first edit");
    let revision = document.revision();
    let new_snapshot = document
        .apply_transaction(DocumentTransaction::new(
            revision,
            vec![TextEdit::new(4..8, "二\nx".to_owned())],
        ))
        .expect("second edit");
    let chain = vec![first, second];
    let update = incremental_chain_update(
        &old_snapshot,
        &new_snapshot,
        count_characters(old_text),
        &chain,
    )
    .expect("chain must fold incrementally");
    assert_eq!(update.count, count_characters(&new_snapshot.text()));
    assert_eq!(new_snapshot.text(), "一\n二\nx\ngamma\n");
    assert_eq!(update.analysis.edits.len(), 1);
    assert_eq!(update.analysis.edits[0].old_range, 0..11);
    assert_eq!(update.analysis.edits[0].line_delta, 1);
}
