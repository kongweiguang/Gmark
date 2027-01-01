// @author kongweiguang

use super::*;

#[gpui::test]
fn duplicate_paragraph_conflict_rejects_wrong_sibling_target(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Same\n\nSame\n", cx);
    let second = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .get(1)
            .expect("second duplicate paragraph")
            .entity
            .clone()
    });
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(6..10, "Other")
            .expect("sibling changes the same target root");
    });
    emit_block_text_change(&second, "Same2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Same\n\nOther\n");
        assert!(
            view_ref
                .pending_recovery_backup_text()
                .expect("backup")
                .contains("Same2")
        );
    });
}

#[gpui::test]
fn delete_then_reinsert_same_text_is_rejected_by_mutation_overlap(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Keep\n\nTarget\n", cx);
    vcx.update(|_window, cx| {
        let doc = view.read(cx).document();
        doc.replace_range(6..12, "Other")
            .expect("sibling deletes target text");
        doc.replace_range(6..11, "Target")
            .expect("sibling reinserts same text");
    });
    replace_block_text(&view, "Target", "Target2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Keep\n\nTarget\n");
        assert!(
            view_ref
                .pending_recovery_backup_text()
                .expect("backup")
                .contains("Target2")
        );
    });
}

#[gpui::test]
fn interleaved_edits_across_two_views_map_through_mutation_chain(cx: &mut TestAppContext) {
    let (_dir, view_a, vcx) = open_view("Alpha\n\nBeta\n\nGamma\n", cx);
    let view_b = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view_a, MarkdownViewConfig::default(), cx)
            .expect("fork second view")
    });
    replace_block_text(&view_a, "Alpha", "Alpha2", vcx);
    replace_block_text(&view_b, "Beta", "Beta2", vcx);
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            assert!(view.sync_from_shared_document(cx));
        });
    });
    replace_block_text(&view_a, "Gamma", "Gamma2", vcx);
    vcx.update(|_window, cx| {
        view_b.update(cx, |view, cx| {
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| {
        let expected = "Alpha2\n\nBeta2\n\nGamma2\n";
        assert_eq!(view_a.read(cx).document().text(), expected);
        assert_eq!(view_b.read(cx).document().text(), expected);
        assert!(!view_a.read(cx).has_pending_recovery_input());
        assert!(!view_b.read(cx).has_pending_recovery_input());
    });
}

/// Interleaved commits across two panes make view_a's derived revision skip two levels at once:
/// the character count must fold increments along the shared mutation chain, without full-text
/// reads or a synchronous full-text recount fallback on the UI thread.
#[gpui::test]
fn cross_revision_derived_count_folds_mutation_chain_without_ui_full_read(cx: &mut TestAppContext) {
    let (_dir, view_a, vcx) = open_view("Alpha\n\nBeta\n\nGamma\n", cx);
    let view_b = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view_a, MarkdownViewConfig::default(), cx)
            .expect("fork second view")
    });
    replace_block_text(&view_b, "Beta", "Beta2", vcx);
    replace_block_text(&view_b, "Gamma", "Gamma2", vcx);
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| {
        let expected_text = "Alpha\n\nBeta2\n\nGamma2\n";
        let view_ref = view_a.read(cx);
        assert_eq!(view_ref.document().text(), expected_text);
        assert_eq!(
            view_ref.derived_character_count(),
            crate::count_characters(expected_text)
        );
        let metrics = view_ref.derived_info_metrics();
        assert!(
            metrics.incremental_char_updates >= 1,
            "cross-revision count must fold the mutation chain incrementally"
        );
        assert_eq!(metrics.full_char_recomputes, 0, "UI 线程不得做全文计数回退");
        assert_eq!(metrics.background_char_recomputes, 0);
        assert_eq!(metrics.mutation_fallbacks, 0);
        assert_eq!(
            view_ref.cached_character_count(),
            crate::count_characters(expected_text)
        );
    });
}

/// When the cross-revision mutation chain is unavailable, the character count must move to the
/// background and be validated against the latest revision before installation; the UI thread
/// reads the stale cache and never performs a synchronous full-text recompute.
#[gpui::test]
fn missing_cross_revision_chain_counts_in_background_and_validates_revision(
    cx: &mut TestAppContext,
) {
    let (_dir, view_a, vcx) = open_view("Alpha\n\nBeta\n\nGamma\n", cx);
    let view_b = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view_a, MarkdownViewConfig::default(), cx)
            .expect("fork second view")
    });
    replace_block_text(&view_b, "Beta", "Beta2", vcx);
    replace_block_text(&view_b, "Gamma", "Gamma2", vcx);
    let stale_count = vcx.read(|cx| view_a.read(cx).derived_character_count());
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            view.document().forget_live_mutation_chain_for_test();
            assert!(view.sync_from_shared_document(cx));
            assert_eq!(
                view.derived_character_count(),
                stale_count,
                "后台计数完成前 UI 线程只返回缓存值，不物化全文"
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, _cx| {
            let expected_text = "Alpha\n\nBeta2\n\nGamma2\n";
            assert_eq!(
                view.derived_character_count(),
                crate::count_characters(expected_text)
            );
            let metrics = view.derived_info_metrics();
            assert_eq!(metrics.full_char_recomputes, 0);
            assert!(
                metrics.background_char_recomputes >= 1,
                "missing chain must recompute in background"
            );
            assert_eq!(metrics.mutation_fallbacks, 1);
            assert_eq!(
                view.cached_character_count(),
                crate::count_characters(expected_text)
            );
        });
    });
}

#[gpui::test]
fn secondary_input_during_recovery_is_preserved_in_backup_payload(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("One\n\nTwo\n", cx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(8..8, "X")
            .expect("sibling edit on target root");
    });
    replace_block_text(&view, "Two", "Two2", vcx);
    vcx.read(|cx| assert!(view.read(cx).has_pending_recovery_input()));
    // Editing another root block during recovery: it must not be written into the authoritative text, but must be merged into the pending recovery payload and backup.
    replace_block_text(&view, "One", "One2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "One\n\nTwoX\n");
        let backup = view_ref.pending_recovery_backup_text().expect("backup");
        assert!(backup.contains("One2"));
        assert!(backup.contains("Two2"));
        assert!(backup.contains("TwoX"));
    });
}

#[gpui::test]
fn stale_find_matches_are_rejected_until_recomputed(cx: &mut TestAppContext) {
    let source = "Alpha\n\nBeta";
    let (_dir, view, vcx) = open_view(source, cx);
    let (query_input, replace_input) = vcx.read(|cx| {
        let state = &view.read(cx).find_state;
        (state.query_input.clone(), state.replace_input.clone())
    });
    vcx.update(|_window, cx| {
        query_input.update(cx, |input, cx| input.set_text("Alpha", cx));
        replace_input.update(cx, |input, cx| input.set_text("New", cx));
        view.update(cx, |view, _cx| view.find_state.open(false));
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.recompute_find_highlights(cx);
            assert_eq!(view.find_state.matches.len(), 1);
        });
        view.read(cx)
            .document()
            .replace_range(source.len() as u64..source.len() as u64, "X")
            .expect("sibling edit after matches computed");
    });
    let first =
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.replace_current_match(cx)));
    assert!(!first, "旧 revision 的查找命中必须先拒绝并重算");
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "Alpha\n\nBetaX"));
    let second =
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.replace_current_match(cx)));
    assert!(second, "重算后的命中有新 revision 时可正常替换");
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "New\n\nBetaX"));
}

#[gpui::test]
fn structural_live_commit_preserves_untouched_source_and_supports_followup_edit(
    cx: &mut TestAppContext,
) {
    let source = "*  保留原标记\n\nAlpha\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let alpha = block_entity_by_text(&view, "Alpha", vcx);
    vcx.update(|_window, cx| {
        alpha.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestNewline {
                trailing: InlineTextTree::plain("Beta"),
                source_already_mutated: false,
                insert_before: false,
            });
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).document().text(),
            "*  保留原标记\n\nAlpha\n\nBeta\n"
        );
        assert!(!view.read(cx).has_pending_recovery_input());
    });

    replace_block_text(&view, "Beta", "Beta2", vcx);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).document().text(),
            "*  保留原标记\n\nAlpha\n\nBeta2\n"
        );
    });
}

#[gpui::test]
fn ime_preedit_does_not_write_document_until_final_commit(cx: &mut TestAppContext) {
    let source = "Before\n\nTail\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());

    vcx.update(|window, cx| {
        window.activate_window();
        block.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            block.composition_started(window, cx);
            block.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), source);
        assert_eq!(view_ref.document().revision(), 0);
        assert!(!view_ref.document().is_dirty());
    });

    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), source));

    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.composition_started(window, cx);
            block.replace_text_in_range(None, "中文", window, cx);
            block.composition_ended(CompositionEnd::Committed, window, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref.document().text().contains("中文"),
            "IME 终态应进入权威正文: {}",
            view_ref.document().text()
        );
        assert!(view_ref.document().text().ends_with("\n\nTail\n"));
        assert!(!view_ref.has_pending_recovery_input());
    });
}

/// Backspace paragraph merging generates edits scoped to the local root block and the adjacent separator; untouched prefixes keep their original bytes and subsequent input still uses trusted offsets.
#[gpui::test]
fn local_structural_merge_preserves_untouched_source_and_rebinds_suffix(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Keep\n\nAlpha\n\nBeta\n", cx);
    let beta = block_entity_by_text(&view, "Beta", vcx);
    vcx.update(|_window, cx| {
        beta.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestMergeIntoPrev {
                content: InlineTextTree::plain("Beta"),
            });
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), "Keep\n\nAlphaBeta\n");
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.tree().live_root_bindings().len(), 2);
    });
    replace_block_text(&view, "Keep", "Keep2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), "Keep2\n\nAlphaBeta\n");
        assert!(!view_ref.has_pending_recovery_input());
    });
}

/// Both explicit plain-text paste and Live smart paste must normalize isolated CR to LF, and the whole paste occupies a single undo record.
#[gpui::test]
fn isolated_cr_paste_normalizes_in_live_and_explicit_plain_text(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Start\n", cx);
    let block = block_entity_by_text(&view, "Start", vcx);
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            blk.selected_range = 0..5;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\rAlice\t30".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(block.entity_id(), PasteIntent::PlainText, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let text = view_ref.document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert!(text.contains("Name\tAge"));
        assert!(text.contains("Alice\t30"));
        assert!(
            !text.contains("| ---"),
            "plain text paste must not convert TSV"
        );
        assert_eq!(
            view_ref.document().revision(),
            1,
            "one paste is one transaction"
        );
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo paste"));
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "Start\n"));

    let block = block_entity_by_text(&view, "Start", vcx);
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            blk.selected_range = 0..5;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Alpha\rBeta".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(block.entity_id(), PasteIntent::Smart, cx);
        });
    });
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert!(text.contains("Alpha") && text.contains("Beta"));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo smart paste"));
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "Start\n"));
}

/// Cross-block paste normalizes isolated CR before entering the shared document and remains a single undo.
#[gpui::test]
fn isolated_cr_paste_normalizes_in_cross_block(cx: &mut TestAppContext) {
    let source = "First\n\nSecond\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (first_id, last_id, last_len) = vcx.read(|cx| {
        let visible = view.read(cx).tree().visible_blocks().to_vec();
        let first = visible.first().expect("first block").entity.entity_id();
        let last = visible.last().expect("last block").entity.clone();
        let last_len = last.read(cx).display_text().len();
        (first, last.entity_id(), last_len)
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: first_id,
                    anchor_offset: 0,
                    head_block: last_id,
                    head_offset: last_len,
                }),
                cx,
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("A\rB".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(first_id, PasteIntent::Smart, cx);
        });
    });
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert!(text.contains('A') && text.contains('B'));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo cross-block paste"));
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), source));
}

/// The Markdown Source path likewise normalizes isolated CR before entering the shared document and remains a single undo.
#[gpui::test]
fn isolated_cr_paste_normalizes_in_markdown_source_context(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Start\n", cx);
    let block_id = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.entity_id());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Source, cx);
            let len = view.document().len();
            let _ = view
                .document()
                .set_selection(SourceSelection::from_range(0..len, false));
        });
        cx.write_to_clipboard(ClipboardItem::new_string("A\rB".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(block_id, PasteIntent::Smart, cx);
        });
    });
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert_eq!(text, "A\nB");
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo markdown source paste"));
            let _ = view.sync_from_shared_document(cx);
        });
    });
    vcx.read(|cx| {
        assert_eq!(view.read(cx).document().text(), "Start\n");
    });
}

/// Installs a newly created image guard into the pending recovery state, used to verify the retry/backup/abandon resolution paths.
#[allow(clippy::too_many_arguments)]
pub(super) fn install_pending_image(
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
    file_path: &Path,
    snippet: &str,
    destination: &str,
    base_revision: u64,
    edits: Vec<LiveEditPlan>,
    visible_markdown: String,
) {
    std::fs::write(file_path, b"pasted-image-bytes").expect("write pasted image");
    let mut file = PastedImageFile::track(file_path.to_path_buf(), true);
    file.set_references(snippet.to_owned(), destination.to_owned());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.pending_live_recovery = Some(PendingLiveRecovery {
                base_revision,
                reason: "test pending image commit".to_owned(),
                edits,
                visible_markdown,
                owned_images: vec![file],
            });
            view.document
                .mark_live_recovery_pending("test pending image commit".to_owned());
            cx.notify();
        });
    });
}

/// After an image commit failure enters pending recovery, a successful retry must preserve the document reference and the newly created file.
#[gpui::test]
fn pending_recovery_image_retry_keeps_reference_and_file(cx: &mut TestAppContext) {
    let (dir, view, vcx) = open_view("Target\n", cx);
    let file_path = dir.path().join("pasted-image.png");
    let snippet = "![image](./pasted-image.png)";
    let edit = LiveEditPlan {
        root_block_id: 0,
        root_range: 0..6,
        root_expected_source: "Target".to_owned(),
        edit_range: 0..6,
        expected_source: "Target".to_owned(),
        replacement: snippet.to_owned(),
    };
    install_pending_image(
        &view,
        vcx,
        &file_path,
        snippet,
        "./pasted-image.png",
        0,
        vec![edit],
        format!("{snippet}\n"),
    );
    let retried = vcx
        .update(|_window, cx| view.update(cx, |view, cx| view.retry_pending_recovery_commit(cx)));
    assert!(retried, "pending edit should commit on retry");
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert!(view_ref.document().text().contains(snippet));
    });
    assert!(
        file_path.is_file(),
        "successful retry must keep referenced image"
    );
}
