// @author kongweiguang

use super::conflicts::install_pending_image;
use super::*;

/// Copying the backup must keep images still linked by the backup text when clearing pending recovery, cleaning only newly created files that are truly unreferenced.
#[gpui::test]
fn pending_recovery_backup_keeps_linked_image_and_cleans_unreferenced(cx: &mut TestAppContext) {
    let (dir, view, vcx) = open_view("Target\n", cx);
    let linked_path = dir.path().join("pasted-image.png");
    let snippet = "![image](./pasted-image.png)";
    install_pending_image(
        &view,
        vcx,
        &linked_path,
        snippet,
        "./pasted-image.png",
        0,
        Vec::new(),
        format!("{snippet}\n"),
    );
    let backed_up = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.backup_pending_recovery_to_clipboard(cx))
    });
    assert!(backed_up);
    assert!(
        linked_path.is_file(),
        "copy recovery backup link must stay resolvable"
    );
    vcx.read(|cx| {
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            clipboard
                .as_deref()
                .is_some_and(|text| text.contains(snippet))
        );
        assert!(!view.read(cx).has_pending_recovery_input());
    });

    let orphan_path = dir.path().join("orphan-image.png");
    let orphan_snippet = "![orphan](./orphan-image.png)";
    install_pending_image(
        &view,
        vcx,
        &orphan_path,
        orphan_snippet,
        "./orphan-image.png",
        0,
        Vec::new(),
        "No image reference here\n".to_owned(),
    );
    let orphan_backed_up = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.backup_pending_recovery_to_clipboard(cx))
    });
    assert!(orphan_backed_up);
    assert!(
        !orphan_path.exists(),
        "unreferenced task-created image should be cleaned on backup clear"
    );
}

/// Abandoning pending recovery cleans only unmodified files created by the task and not referenced by the authoritative text, preserving user changes and valid references.
#[gpui::test]
fn pending_recovery_abandon_cleans_only_safe_unreferenced_images(cx: &mut TestAppContext) {
    let (dir, view, vcx) = open_view("Target\n", cx);
    let orphan_path = dir.path().join("orphan.png");
    install_pending_image(
        &view,
        vcx,
        &orphan_path,
        "![orphan](./orphan.png)",
        "./orphan.png",
        0,
        Vec::new(),
        "![orphan](./orphan.png)\n".to_owned(),
    );
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.clear_pending_live_recovery_after_abandon()
        });
    });
    assert!(
        !orphan_path.exists(),
        "unreferenced unchanged image should be cleaned"
    );

    let modified_path = dir.path().join("modified.png");
    install_pending_image(
        &view,
        vcx,
        &modified_path,
        "![modified](./modified.png)",
        "./modified.png",
        0,
        Vec::new(),
        "![modified](./modified.png)\n".to_owned(),
    );
    std::fs::write(&modified_path, b"user-edited-image").expect("user edit");
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.clear_pending_live_recovery_after_abandon()
        });
    });
    assert!(
        modified_path.is_file(),
        "user-edited image must not be deleted"
    );

    let referenced_path = dir.path().join("referenced.png");
    let referenced_snippet = "![referenced](./referenced.png)";
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            let len = view.document().len();
            view.document()
                .replace_range(0..len, format!("{referenced_snippet}\n"))
                .expect("reference image in authority");
        });
    });
    install_pending_image(
        &view,
        vcx,
        &referenced_path,
        referenced_snippet,
        "./referenced.png",
        1,
        Vec::new(),
        format!("{referenced_snippet}\n"),
    );
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.clear_pending_live_recovery_after_abandon()
        });
    });
    assert!(
        referenced_path.is_file(),
        "authority-referenced image must not be deleted"
    );
}

/// Ctrl+V in the math 2D structure palette must share the same normalization entry as source/body:
/// isolated CR is converted to LF first, raw CR is never written into the formula title and then
/// committed to the authoritative document, and the formula content remains committable.
#[gpui::test]
fn math_palette_paste_normalizes_isolated_cr_before_live_commit(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("$$\n\\frac{a}{b}\n$$\n", cx);
    let math = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).kind() == BlockKind::MathBlock)
            .expect("math block")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        math.update(cx, |block, cx| {
            block.sync_math_edit_focus(true, window, cx);
        });
        assert!(
            math.read(cx)
                .math_state()
                .is_some_and(|m| m.edit_session.is_some()),
            "MathBlock must enter 2D session for paste shortcut"
        );
    });
    let paste_event = KeyDownEvent {
        keystroke: Keystroke::parse("ctrl-v").expect("paste keystroke"),
        is_held: false,
        prefer_character_input: false,
    };
    vcx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("A\rB".to_owned()));
        math.update(cx, |block, cx| {
            block.on_math_structure_key_down(&paste_event, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let text = view_ref.document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached formula document: {text:?}"
        );
        assert!(text.contains('A') && text.contains('B'));
        assert!(!view_ref.has_pending_recovery_input());
    });
}

/// A debounce expiring during pending recovery writes no journal; after copying the backup, an
/// existing authoritative dirty edit must be rescheduled for recovery journal writing, and the
/// recovery journal contains only the authoritative text, never uncommitted pending visible content.
#[gpui::test]
fn backup_pending_recovery_reschedules_authoritative_dirty_edit(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("First\n\nSecond\n", cx);

    replace_block_text(&view, "First", "First2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().is_dirty());
        assert_eq!(view_ref.document().text(), "First2\n\nSecond\n");
    });

    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(14..14, "X")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "First2\n\nSecondX\n");
    });

    // Let the existing debounce expire naturally during pending recovery; at this point the pending visible content must not be written into the recovery journal.
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );

    assert!(backup_pending_recovery(&view, vcx));
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "First2\n\nSecondX\n");
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            clipboard
                .as_deref()
                .is_some_and(|text| text.contains("Second2") && text.contains("SecondX"))
        );
    });

    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        recovered,
        vec!["First2\n\nSecondX\n".to_owned()],
        "backup clearing pending must reschedule recovery journal for already dirty authority"
    );
    assert!(
        !recovered[0].contains("Second2"),
        "uncommitted visible pending text must stay out of authoritative recovery journal"
    );
}

/// Copying the backup of a clean authoritative document only restores the authoritative projection; it must not create a recovery journal or resurrect content for pending visible text.
#[gpui::test]
fn backup_pending_recovery_on_clean_document_writes_no_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Clean\n", cx);
    mark_noop_pending_recovery(&view, vcx, "test clean pending", "Visible pending text\n");

    assert!(backup_pending_recovery(&view, vcx));
    advance_recovery_debounce(vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert!(!view_ref.document().is_dirty());
        assert_eq!(view_ref.document().text(), "Clean\n");
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            clipboard
                .as_deref()
                .is_some_and(|text| text.contains("Visible pending text"))
        );
    });
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan clean recovery")
            .is_empty(),
        "clean document must not create a recovery journal from backup-only pending text"
    );
    assert!(vcx.read(|cx| {
        view.read(cx)
            .document()
            .recovery_state()
            .journal_path()
            .is_none()
    }));
}

/// Discarding immediately after the backup-rescheduled old-revision journal has landed must delete the written journal, and the old task must not resurrect the document.
#[gpui::test]
fn backup_pending_recovery_then_discard_never_resurrects_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("First\n\nSecond\n", cx);
    replace_block_text(&view, "First", "First2", vcx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(14..14, "X")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    vcx.read(|cx| assert!(view.read(cx).has_pending_recovery_input()));
    // Consume the pre-pending old debounce task, ensuring the old journal can only be produced by the backup-triggered reschedule.
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );
    assert!(backup_pending_recovery(&view, vcx));

    // Confirm the old-revision record has landed first, then trigger the discard immediately.
    advance_recovery_debounce(vcx);
    let old_sources = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        old_sources,
        vec!["First2\n\nSecondX\n".to_owned()],
        "backup reschedule must persist the old revision before discard"
    );
    let old_journal = vcx
        .read(|cx| view.read(cx).document().recovery_state().journal_path())
        .expect("landed recovery journal path");
    assert!(
        old_journal.is_file(),
        "old revision journal must exist before discard"
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            let outcome = view.discard_unsaved(1).expect("discard unsaved");
            assert!(matches!(outcome, DiscardOutcome::Discarded { .. }));
            view.checkpoint_discarded_recovery()
                .expect("checkpoint discarded recovery");
            assert!(view.document().recovery_state().is_discarded());
        });
    });
    assert!(
        !old_journal.exists(),
        "discard must remove the already landed recovery journal"
    );
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan after discard")
            .is_empty(),
        "discarded document must not resurrect journal from old recovery task"
    );
    vcx.read(|cx| {
        assert!(
            !view
                .read(cx)
                .document()
                .recovery_state()
                .has_active_journal()
        );
    });
}

/// When retrying clears pending recovery but the whole tree has no diff, an existing authoritative dirty edit must still be rescheduled for recovery journal writing.
#[gpui::test]
fn retry_pending_recovery_noop_reschedules_dirty_authority_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Original\n", cx);
    replace_block_text(&view, "Original", "Dirty", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().is_dirty());
        assert_eq!(view_ref.document().text(), "Dirty\n");
        assert_eq!(view_ref.document().revision(), 1);
    });
    mark_noop_pending_recovery(&view, vcx, "test no-op pending retry", "Dirty\n");
    // Consume the pre-pending old debounce task, ensuring subsequent journals can only be produced by the retry-triggered reschedule.
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );

    let retried = vcx
        .update(|_window, cx| view.update(cx, |view, cx| view.retry_pending_recovery_commit(cx)));
    assert!(retried);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Dirty\n");
        assert_eq!(view_ref.document().revision(), 1);
    });
    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(recovered, vec!["Dirty\n".to_owned()]);
}

/// When a no-diff pending recovery payload is abandoned, an existing authoritative dirty edit must still be rescheduled for recovery journal writing rather than left empty.
#[gpui::test]
fn abandoned_noop_pending_recovery_reschedules_dirty_authority_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Original\n", cx);
    replace_block_text(&view, "Original", "Dirty", vcx);
    mark_noop_pending_recovery(&view, vcx, "test no-op pending abandon", "Dirty\n");
    // Consume the pre-pending old debounce task, ensuring subsequent journals can only be produced by the abandon-triggered reschedule.
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.commit_live_tree_change(cx));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Dirty\n");
        assert!(view_ref.document().is_dirty());
    });
    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(recovered, vec!["Dirty\n".to_owned()]);
}

/// Introducing a new edit immediately after the backup-rescheduled old-revision journal has landed must leave only the new revision text in the final journal.
#[gpui::test]
fn backup_rescheduled_recovery_old_task_cannot_overwrite_newer_edit(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("First\n\nSecond\n", cx);
    replace_block_text(&view, "First", "First2", vcx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(14..14, "X")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    // Consume the pre-pending old debounce task, ensuring the first journal can only be produced by the backup-triggered reschedule.
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );
    assert!(backup_pending_recovery(&view, vcx));

    // Confirm the old revision has landed, then immediately introduce a new authoritative edit.
    advance_recovery_debounce(vcx);
    let old_sources = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        old_sources,
        vec!["First2\n\nSecondX\n".to_owned()],
        "backup reschedule must persist the old revision before newer edit"
    );
    replace_block_text(&view, "First2", "First3", vcx);
    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        recovered,
        vec!["First3\n\nSecondX\n".to_owned()],
        "newer authoritative edit must win over older recovered revision"
    );
}

/// The pre-merge backup copy must be cleaned after a save or reload; it must be retained when the content is unchanged and unsaved edits remain.
#[gpui::test]
fn external_resolution_cleans_obsolete_merge_backup(cx: &mut TestAppContext) {
    use gmark_document_core::DocumentRevision;
    use gmark_document_runtime::ExternalSyncResolution;

    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Original\n", cx);
    std::fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    for resolution in [
        ExternalSyncResolution::Reloaded,
        ExternalSyncResolution::IdenticalContent,
    ] {
        let backup = recovery_dir.join("merge-backup.journal");
        std::fs::write(&backup, "merge backup").expect("write merge backup");
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| {
                view.merge_backup_journal = Some(backup.clone());
                view.apply_external_sync_resolution(DocumentRevision(0), false, resolution, cx);
            });
        });
        assert!(!backup.exists(), "resolved document retained merge backup");
        assert!(vcx.read(|cx| view.read(cx).merge_backup_journal.is_none()));
    }

    replace_block_text(&view, "Original", "Dirty", vcx);
    let backup = recovery_dir.join("pending-merge-backup.journal");
    std::fs::write(&backup, "merge backup").expect("write merge backup");
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.merge_backup_journal = Some(backup.clone());
            view.apply_external_sync_resolution(
                DocumentRevision(1),
                true,
                ExternalSyncResolution::ContentUnchanged,
                cx,
            );
        });
    });
    assert!(
        backup.exists(),
        "unchanged disk must retain unsaved merge backup"
    );
}
