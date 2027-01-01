// @author kongweiguang

use super::*;

/// Identical text must produce no diff blocks and a complete summary, and selecting all-local produces no write-back edits.
#[test]
fn identical_text_is_noop_and_keeps_original_bytes() {
    let text = "第一行\r\nsecond\nkeep\r";
    let result = complete(run_diff(text, text));
    assert!(result.is_identical());
    assert!(result.blocks().is_empty());
    assert_eq!(result.summary().change_blocks, Some(0));
    assert_eq!(result.summary().old_bytes, text.len() as u64);
    assert_eq!(result.summary().new_bytes, text.len() as u64);
    assert_eq!(result.summary().old_lines, 3);
    assert_eq!(result.summary().new_lines, 3);
    assert_eq!(result.summary().equal_prefix_bytes, text.len() as u64);
    assert_eq!(result.summary().equal_suffix_bytes, 0);
    assert_eq!(result.next_change(None), None);
    assert_eq!(result.previous_change(None), None);
    let draft = match build_merge_draft(&result, &[]) {
        Ok(draft) => draft,
        Err(error) => panic!("empty merge draft failed: {error:?}"),
    };
    assert!(draft.is_noop());
    assert!(draft.edits.is_empty());
    assert_eq!(draft.merged_text, text);
}

/// Line diffs and merge selections must preserve CRLF, LF, and mixed line endings; replacing a single line must not rewrite adjacent line endings.
#[test]
fn line_diff_and_merge_preserve_mixed_line_endings() {
    let old = "alpha\r\nbeta\nkeep\r\ngamma";
    let new = "alpha\r\nBETA\nkeep\r\ngamma";
    let result = complete(run_diff(old, new));
    assert_eq!(result.summary().change_blocks, Some(1));
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected one block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Modified);
    let old_line_start = offset_in(old, "beta\n");
    assert_eq!(
        block.old_range,
        old_line_start as u64..(old_line_start + "beta\n".len()) as u64
    );
    assert_eq!(
        block.new_range,
        old_line_start as u64..(old_line_start + "BETA\n".len()) as u64
    );
    assert_eq!(slice(old, &block.old_range), "beta\n");
    assert_eq!(slice(new, &block.new_range), "BETA\n");
    assert_eq!(block.old_lines, 1..2);
    assert_eq!(block.new_lines, 1..2);
    assert_inline_covers(block, old, new);
    let draft = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("merge draft failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, new);
    assert_eq!(draft.edits.len(), 1);
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected one edit"),
    };
    assert_eq!(edit.range, block.old_range);
    assert_eq!(&*edit.replacement, "BETA\n");
    let transaction = draft.transaction(DocumentRevision(3));
    assert_eq!(transaction.base_revision, DocumentRevision(3));
    assert_eq!(apply_transaction(old, &transaction), new);
}

/// Line-ending-only changes must still be comparable diffs, and selecting either side keeps that side's original terminator bytes.
#[test]
fn line_ending_only_change_preserves_selected_ending() {
    let old = "a\r\nb\r\n";
    let new = "a\nb\r\n";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 1);
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Modified);
    assert_eq!(slice(old, &block.old_range), "a\r\n");
    assert_eq!(slice(new, &block.new_range), "a\n");
    assert_inline_covers(block, old, new);
    let keep_local = match build_merge_draft(&result, &[BlockChoice::KeepLocal]) {
        Ok(draft) => draft,
        Err(error) => panic!("keep local failed: {error:?}"),
    };
    assert!(keep_local.is_noop());
    assert_eq!(keep_local.merged_text, old);
    let keep_incoming = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("keep incoming failed: {error:?}"),
    };
    assert_eq!(keep_incoming.merged_text, new);
    assert_eq!(keep_incoming.edits.len(), 1);
    assert_eq!(
        &*match keep_incoming.edits.first() {
            Some(edit) => edit.replacement.clone(),
            None => panic!("expected edit"),
        },
        "a\n"
    );
    let keep_both = match build_merge_draft(&result, &[BlockChoice::KeepBoth]) {
        Ok(draft) => draft,
        Err(error) => panic!("keep both failed: {error:?}"),
    };
    assert_eq!(keep_both.merged_text, "a\r\na\nb\r\n");
}

/// English word-level diffs split by words and punctuation while preserving unchanged context, rather than marking the whole line as replaced.
#[test]
fn word_diff_highlights_changed_words_inside_line() {
    let old = "The quick brown fox jumps.\r\n";
    let new = "The quick red fox leaps!\r\n";
    let result = complete(run_diff(old, new));
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Modified);
    assert_inline_covers(block, old, new);
    let spans = inline_texts(block, old, new);
    let equal_texts: Vec<&str> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Equal)
        .map(|(_, old_text, _)| old_text.as_str())
        .collect();
    assert!(equal_texts.contains(&"The quick "));
    assert!(equal_texts.contains(&" fox "));
    let changed: Vec<(&str, &str)> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Replace)
        .map(|(_, old_text, new_text)| (old_text.as_str(), new_text.as_str()))
        .collect();
    assert!(changed.contains(&("brown", "red")));
    assert!(
        changed
            .iter()
            .any(|(old_text, new_text)| old_text.starts_with("jumps")
                && new_text.starts_with("leaps"))
    );
    assert!(changed.iter().all(|(old_text, new_text)| {
        !old_text.contains("The quick") && !new_text.contains("The quick")
    }));
}

/// Continuous Chinese text must split per character and highlight the actually changed characters while preserving shared prefixes and English words.
#[test]
fn chinese_diff_highlights_character_level_changes() {
    let old = "你好世界，欢迎使用 GMark 文档对比。\r\n";
    let new = "你好朋友，欢迎使用 GMark 文档比较。\r\n";
    let result = complete(run_diff(old, new));
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    assert_inline_covers(block, old, new);
    let spans = inline_texts(block, old, new);
    let changed: Vec<(&str, &str)> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Replace)
        .map(|(_, old_text, new_text)| (old_text.as_str(), new_text.as_str()))
        .collect();
    assert!(changed.contains(&("世界", "朋友")));
    // Two near-identical words share one character; character-level diffing should only delete/insert the differing characters instead of rewriting whole words.
    assert!(spans.iter().any(|(kind, old_text, new_text)| {
        *kind == InlineSpanKind::Delete && old_text == "对" && new_text.is_empty()
    }));
    assert!(spans.iter().any(|(kind, old_text, new_text)| {
        *kind == InlineSpanKind::Insert && old_text.is_empty() && new_text == "较"
    }));
    let equal_texts: Vec<&str> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Equal)
        .map(|(_, old_text, _)| old_text.as_str())
        .collect();
    assert!(equal_texts.contains(&"你好"));
    assert!(equal_texts.iter().any(|text| text.contains("GMark")));
    assert!(equal_texts.contains(&"比"));
    assert!(
        changed
            .iter()
            .all(|(old_text, _)| old_text.len() <= "世界".len())
    );

    let single_old = "你好世界";
    let single_new = "你好世纪";
    let single = complete(run_diff(single_old, single_new));
    let single_block = match single.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    let single_spans = inline_texts(single_block, single_old, single_new);
    let single_changed: Vec<(&str, &str)> = single_spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Replace)
        .map(|(_, old_text, new_text)| (old_text.as_str(), new_text.as_str()))
        .collect();
    assert!(single_changed.contains(&("界", "纪")));
    assert!(
        single_changed.iter().all(
            |(old_text, new_text)| old_text.len() == "界".len() && new_text.len() == "纪".len()
        )
    );
}

/// Multi-block diff navigation, block types, and line/byte ranges must precisely correspond to insertions, deletions, and modifications.
#[test]
fn blocks_navigation_and_insert_modify_ranges() {
    let old = "a\nb\nc\nd\ne\n";
    let new = "a\nB\nc\nadded\nd\nE\n";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 3);
    assert_eq!(result.next_change(None), Some(0));
    assert_eq!(result.next_change(Some(0)), Some(1));
    assert_eq!(result.next_change(Some(1)), Some(2));
    assert_eq!(result.next_change(Some(2)), None);
    assert_eq!(result.previous_change(None), Some(2));
    assert_eq!(result.previous_change(Some(2)), Some(1));
    assert_eq!(result.previous_change(Some(1)), Some(0));
    assert_eq!(result.previous_change(Some(0)), None);

    let first = match result.blocks().first() {
        Some(block) => block,
        None => panic!("missing block 0"),
    };
    let second = match result.blocks().get(1) {
        Some(block) => block,
        None => panic!("missing block 1"),
    };
    let third = match result.blocks().get(2) {
        Some(block) => block,
        None => panic!("missing block 2"),
    };
    assert_eq!(first.index, 0);
    assert_eq!(first.kind, DiffBlockKind::Modified);
    assert_eq!(slice(old, &first.old_range), "b\n");
    assert_eq!(slice(new, &first.new_range), "B\n");
    assert_eq!(first.old_lines, 1..2);
    assert_eq!(first.new_lines, 1..2);

    assert_eq!(second.index, 1);
    assert_eq!(second.kind, DiffBlockKind::Inserted);
    assert_eq!(slice(old, &second.old_range), "");
    assert_eq!(slice(new, &second.new_range), "added\n");
    assert_eq!(second.old_lines, 3..3);
    assert_eq!(second.new_lines, 3..4);
    assert_eq!(second.inline.len(), 1);
    assert_eq!(
        second.inline.first().map(|span| span.kind),
        Some(InlineSpanKind::Insert)
    );

    assert_eq!(third.index, 2);
    assert_eq!(third.kind, DiffBlockKind::Modified);
    assert_eq!(slice(old, &third.old_range), "e\n");
    assert_eq!(slice(new, &third.new_range), "E\n");
    assert_inline_covers(first, old, new);
    assert_inline_covers(third, old, new);
}

/// Pure deletion blocks carry the full deletion range and line range on the old side, landing as an empty range at the deletion point on the new side.
#[test]
fn deleted_block_has_empty_new_range_at_boundary() {
    let old = "a\r\nb\r\nc";
    let new = "a\r\nc";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 1);
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected delete block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Deleted);
    assert_eq!(slice(old, &block.old_range), "b\r\n");
    assert_eq!(slice(new, &block.new_range), "");
    assert_eq!(block.old_lines, 1..2);
    assert_eq!(block.new_lines, 1..1);
    assert_eq!(
        block.inline.first().map(|span| span.kind),
        Some(InlineSpanKind::Delete)
    );
    let draft = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("delete merge failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, new);
    assert_eq!(draft.edits.len(), 1);
}

/// When selecting local, incoming, or both per block, only minimal edits for the changed blocks are generated without inventing separators.
#[test]
fn block_selection_builds_minimal_preview_without_touching_equal_source() {
    let old = "a\r\nb\nc\rd";
    let new = "a\r\nB\nc\rD";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 2);
    let mixed = match build_merge_draft(
        &result,
        &[BlockChoice::KeepLocal, BlockChoice::KeepIncoming],
    ) {
        Ok(draft) => draft,
        Err(error) => panic!("mixed merge failed: {error:?}"),
    };
    assert_eq!(mixed.merged_text, "a\r\nb\nc\rD");
    assert_eq!(mixed.edits.len(), 1);
    let d_block = match result.blocks().get(1) {
        Some(block) => block,
        None => panic!("missing second block"),
    };
    let edit = match mixed.edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    assert_eq!(edit.range, d_block.old_range);
    assert_eq!(&*edit.replacement, "D");

    let reversed = match build_merge_draft(
        &result,
        &[BlockChoice::KeepIncoming, BlockChoice::KeepLocal],
    ) {
        Ok(draft) => draft,
        Err(error) => panic!("reversed merge failed: {error:?}"),
    };
    assert_eq!(reversed.merged_text, "a\r\nB\nc\rd");

    let both = match build_merge_draft(&result, &[BlockChoice::KeepBoth, BlockChoice::KeepBoth]) {
        Ok(draft) => draft,
        Err(error) => panic!("both merge failed: {error:?}"),
    };
    assert_eq!(both.merged_text, "a\r\nb\nB\nc\rdD");
    assert_eq!(both.edits.len(), 2);

    let mismatch = build_merge_draft(&result, &[BlockChoice::KeepLocal]);
    assert_eq!(
        mismatch,
        Err(MergeError::ChoiceCountMismatch {
            expected: 2,
            actual: 1
        })
    );
}

/// A shared-document merge plan must bind the original snapshot and target identity, producing a single transaction and a usable selection mapping after confirmation.
#[test]
fn merge_plan_confirms_single_transaction_and_maps_selection() {
    let document_id = DocumentId::new();
    let base_revision = DocumentRevision(41);
    let local_identity = identity("C:\\docs\\note.md", 90, 1, "local");
    let disk_identity = identity("C:\\docs\\note.md", 95, 2, "disk");
    let old = "head\r\nold one\r\nkeep\r\nold two\r\ntail\r\n";
    let new = "head\r\nnewer\r\nkeep\r\nnew two\r\ntail\r\n";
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
        Err(error) => panic!("diff failed: {error:?}"),
    };
    let result = match outcome.complete() {
        Some(result) => result,
        None => panic!("expected complete result"),
    };
    assert_eq!(result.blocks().len(), 2);
    let target = MergeTarget {
        document_id,
        target_path: PathBuf::from("C:\\docs\\note.md"),
        base_revision,
        disk_identity: disk_identity.clone(),
    };
    let choices = [BlockChoice::KeepIncoming, BlockChoice::KeepLocal];
    let mut plan = match MergePlan::prepare(&outcome, &choices, target.clone()) {
        Ok(plan) => plan,
        Err(error) => panic!("plan failed: {error:?}"),
    };
    assert_eq!(
        plan.preview_text(),
        "head\r\nnewer\r\nkeep\r\nold two\r\ntail\r\n"
    );
    assert_eq!(plan.draft().merged_text, plan.preview_text());
    assert_eq!(plan.target(), &target);
    let observation = matching_observation(
        document_id,
        &target.target_path,
        base_revision,
        &disk_identity,
    );
    let confirmed = match plan.confirm(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert_eq!(confirmed.transaction().base_revision, base_revision);
    assert_eq!(confirmed.transaction().edits, confirmed.draft().edits);
    assert_eq!(confirmed.transaction().edits.len(), 1);
    let edit = match confirmed.transaction().edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    let old_start = offset_in(old, "old one\r\n");
    assert_eq!(
        edit.range,
        old_start as u64..(old_start + "old one\r\n".len()) as u64
    );
    assert_eq!(&*edit.replacement, "newer\r\n");
    assert_eq!(
        apply_transaction(old, confirmed.transaction()),
        confirmed.draft().merged_text
    );
    assert_eq!(
        confirmed.draft().merged_text,
        "head\r\nnewer\r\nkeep\r\nold two\r\ntail\r\n"
    );
    assert!(!confirmed.draft().merged_text.contains("new two"));
    assert_eq!(confirmed.mutation_map().edits().len(), 1);
    assert_eq!(confirmed.mutation_map().edits()[0].range, edit.range);
    assert_eq!(
        confirmed.mutation_map().edits()[0].replacement_len,
        edit.replacement.len() as u64
    );

    let head_anchor = SourceAnchor::new(2, SourceAffinity::Before);
    let mapped_head = confirmed.mutation_map().map_anchor(head_anchor);
    assert_eq!(mapped_head, head_anchor);

    let inside_old = SourceAnchor::new(old_start as u64 + 2, SourceAffinity::Before);
    let inside_new = SourceAnchor::new(old_start as u64 + 2, SourceAffinity::After);
    let mapped_before = confirmed.mutation_map().map_anchor(inside_old);
    let mapped_after = confirmed.mutation_map().map_anchor(inside_new);
    assert_eq!(mapped_before.byte_offset, old_start as u64);
    assert_eq!(
        mapped_after.byte_offset,
        old_start as u64 + "newer\r\n".len() as u64
    );

    let tail_old = offset_in(old, "tail\r\n") as u64;
    let tail_new = offset_in(&confirmed.draft().merged_text, "tail\r\n") as u64;
    let selection = SourceSelection::from_range(0..old.len() as u64, false);
    let mapped_selection = confirmed.map_selection(selection);
    assert_eq!(mapped_selection.range().start, 0);
    assert_eq!(
        mapped_selection.range().end,
        confirmed.draft().merged_text.len() as u64
    );
    let tail_anchor = SourceAnchor::new(tail_old, SourceAffinity::Before);
    assert_eq!(
        confirmed.mutation_map().map_anchor(tail_anchor).byte_offset,
        tail_new
    );
}
