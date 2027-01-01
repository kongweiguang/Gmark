// @author kongweiguang

use super::conflicts::install_pending_image;
use super::*;

/// 复制备份清空待恢复时必须保留备份文本仍链接的图片，只清理真正无引用的新建文件。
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

/// 放弃待恢复时只清理任务新建且未被权威正文引用的未修改文件，保留用户改动和有效引用。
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

/// 公式二维结构面板 Ctrl+V 必须与源码/正文共用归一入口：孤立 CR 先转 LF，
/// 不把原始 CR 写入公式标题后提交到权威文档，并保持公式内容可继续提交。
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

/// 待恢复期间防抖到期不写日志，复制备份后已有权威脏编辑必须重新调度恢复日志写入，
/// 且恢复日志只包含权威正文，不写入未提交的待恢复可见内容。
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

    // 待恢复期间让已有防抖自然到期；此时不得把待恢复可见内容写入恢复日志。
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

/// 干净权威文档复制备份只恢复权威投影，不得为待恢复可见文字创建恢复日志或复活内容。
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

/// 备份补调度的旧修订日志已落盘后再立即丢弃，必须删除已写日志且旧任务不得复活文档。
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
    // 消费待恢复前旧防抖任务，确保旧日志只能由备份后的补调度产生。
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );
    assert!(backup_pending_recovery(&view, vcx));

    // 先确认旧修订 Record 已经落盘，再立即触发丢弃。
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

/// 重试清空待恢复但整树无差异时，已有权威脏编辑仍须重新安排恢复日志写入。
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
    // 消费待恢复前旧防抖任务，确保后续日志只能由重试后的补调度产生。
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

/// 待恢复载荷无差异被放弃时，已有权威脏编辑仍须重新调度恢复日志而非留空。
#[gpui::test]
fn abandoned_noop_pending_recovery_reschedules_dirty_authority_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Original\n", cx);
    replace_block_text(&view, "Original", "Dirty", vcx);
    mark_noop_pending_recovery(&view, vcx, "test no-op pending abandon", "Dirty\n");
    // 消费待恢复前旧防抖任务，确保后续日志只能由放弃载荷后的补调度产生。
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

/// 备份补调度的旧修订日志已落盘后立即引入新编辑，最终日志必须只保留新修订正文。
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
    // 消费待恢复前旧防抖任务，确保首条日志只能由备份后的补调度产生。
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );
    assert!(backup_pending_recovery(&view, vcx));

    // 确认旧修订已落盘，再立即引入新权威编辑。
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

/// 已保存或重载后的合并前副本必须清理，内容未变且仍有未保存编辑时必须保留。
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
