// @author kongweiguang

use super::*;

/// For watching conflicts, only the status is set, editing/ focusing/ restoring logs are retained, and no old-style modal dialogs are displayed.
#[gpui::test]
fn watcher_conflict_is_silent_and_preserves_edit_focus_and_recovery(cx: &mut TestAppContext) {
    let (_dir, md_path, recovery_dir, workbench, md_view, vcx) =
        open_md_in_workbench("one\n\ntwo\n\nthree\n", true, cx);
    let recovery_dir = recovery_dir.expect("recovery dir");
    let handle = vcx.read(|cx| md_view.read(cx).document().handle());
    let active_before = vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.document()
                .replace_range(0..3, "LOCAL")
                .expect("local edit");
            let _ = view.sync_from_shared_document(cx);
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush recovery")
            );
            let focus = view.restore_focus_handle(cx);
            window.focus(&focus, cx);
            view.active_block_id()
        })
    });

    std::fs::write(&md_path, "DISK\n\ntwo\n\nthree\n").expect("disk conflict fixture");
    process_external_change(&handle, &md_path, None, &BoundedFileProbePort)
        .expect("process external conflict");
    for _ in 0..6 {
        vcx.executor().advance_clock(Duration::from_millis(64));
        vcx.run_until_parked();
    }
    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            let text = view.tree().markdown_text(cx);
            assert!(text.contains("LOCAL") && !text.contains("DISK"));
            assert!(view.is_dirty());
            assert!(view.has_external_conflict());
            assert!(view.external_conflict_reason().is_some());
            assert_eq!(view.active_block_id(), active_before);
            assert!(view.restore_focus_handle(cx).is_focused(window));
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush conflict recovery")
            );
        });
    });
    vcx.read(|cx| {
        assert!(
            workbench.read(cx).overlays().modal().is_none(),
            "watcher conflict must not open legacy modal"
        );
        let recovered = gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery");
        assert!(recovered.iter().any(|doc| doc.source.contains("LOCAL")));
    });

    // After the disk returns to its baseline state, any conflicts are resolved. Local edits and recovery logs are retained, ensuring that any "dirty" files are not accidentally deleted.
    std::fs::write(&md_path, "one\n\ntwo\n\nthree\n").expect("disk reverted to baseline");
    process_external_change(&handle, &md_path, None, &BoundedFileProbePort)
        .expect("process reverted external change");
    for _ in 0..6 {
        vcx.executor().advance_clock(Duration::from_millis(64));
        vcx.run_until_parked();
    }
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            let text = view.tree().markdown_text(cx);
            assert!(text.contains("LOCAL") && !text.contains("DISK"));
            assert!(view.is_dirty());
            assert!(!view.has_external_conflict());
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush recovery after resolution")
            );
        });
    });
    vcx.read(|_cx| {
        let recovered = gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery after resolution");
        assert!(recovered.iter().any(|doc| doc.source.contains("LOCAL")));
    });
}

/// Regression verification: `workspace:outline_jump:` supports dual prefixes, and triggers a confirmation pop-up when there is an external conflict or the file is saved in a non-UTF-8 encoding.
#[gpui::test]
fn workspace_outline_jump_and_save_gate_modals_trigger_overlays(cx: &mut TestAppContext) {
    let content = "# Intro\n\nBody A\n\n## Section B\n\nBody B\n";
    let (_dir, _path, _rec, workbench, md_view, vcx) = open_md_in_workbench(content, false, cx);

    // 1. Workspace:outline_jump:<line>:<id> and Workspace:outline_jump:<line> both allow navigation to the specified location.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("workspace:outline_jump:5:section-b".into()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        assert_eq!(md_view.read(cx).cursor_line_and_column().0, 5);
    });

    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("workspace:outline_jump:1".into()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        assert_eq!(md_view.read(cx).cursor_line_and_column().0, 1);
    });

    // 2. When an external conflict occurs, press Ctrl+S (DocumentCommand::Save) to reopen the external_conflict modal window.
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            let _ = view
                .document()
                .replace_range(0..0, " ")
                .expect("dirty conflict doc");
            view.notify_external_conflict(cx);
        });
    });
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dismiss_escape(window, cx);
            assert!(wb.overlays().modal().is_none(), "modal should be dismissed");
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Save, window, cx),
                CommandDispatchResult::Handled
            );
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ExternalConflict(_))
        ));
    });

    // 3. For non-UTF-8 documents, when in a dirty state, a modal window for encoding_conversion will be displayed upon clicking "Save".
    let dir_enc = TempDir::new().expect("tempdir");
    let gbk_path = dir_enc.path().join("gbk.md");
    // GB18030 encoded "# heading\n\nChinese content\n", avoiding reliance on external crates.
    let gbk_bytes: &[u8] = &[
        b'#', b' ', 0xB1, 0xEA, 0xCC, 0xE2, b'\n', b'\n', 0xD6, 0xD0, 0xCE, 0xC4, 0xC4, 0xDA, 0xC8,
        0xDD, b'\n',
    ];
    std::fs::write(&gbk_path, gbk_bytes).expect("write gbk");
    let gbk_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dismiss_escape(window, cx);
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    gbk_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open gbk");
            wb.focused_item()
                .expect("focused")
                .view()
                .downcast::<MarkdownView>()
                .expect("gbk md view")
        })
    });
    vcx.update(|window, cx| {
        gbk_view.update(cx, |view, cx| {
            let _ = view
                .document()
                .replace_range(0..0, " ")
                .expect("dirty non-utf8");
            cx.notify();
        });
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Save, window, cx),
                CommandDispatchResult::Handled
            );
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::EncodingConversion(_))
        ));
    });
}

/// After the external conflict pop-up window triggers the Reload, the reconstructed/replaced block
/// entities should still return the focus to the valid and editable blocks. Users can input
/// immediately without overwriting any other paragraphs after the reload.
#[gpui::test]
fn conflict_modal_keyboard_reload_restores_new_block_focus_and_typing(cx: &mut TestAppContext) {
    let (_dir, md_path, _rec, workbench, md_view, vcx) =
        open_md_in_workbench("Local draft\n\nSecond local\n", false, cx);
    let draw_frame = |vcx: &mut gpui::VisualTestContext| {
        vcx.update(|window, cx| {
            md_view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    };
    draw_frame(vcx);
    let old_blocks = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    vcx.update(|window, cx| {
        window.activate_window();
        old_blocks[0].update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            let end = block.display_text().len();
            let display = block.clean_to_current_range(end..end).start;
            block.move_to(display, cx);
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    draw_frame(vcx);
    std::fs::write(&md_path, "Disk reload\n\nSecond disk\n").expect("rewrite disk");
    let document_id = vcx.read(|cx| {
        md_view
            .read(cx)
            .document()
            .document_id()
            .expect("document id")
    });
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExternalConflict(gmark_workbench::ExternalConflictModal {
                    document_id,
                    target_path: md_path.clone(),
                    message: "changed on disk".into(),
                }),
                cx,
            );
        });
        window.refresh();
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    draw_frame(vcx);
    vcx.simulate_keystrokes("tab");
    vcx.simulate_keystrokes("space");
    vcx.run_until_parked();
    draw_frame(vcx);
    draw_frame(vcx);
    vcx.read(|cx| {
        assert_eq!(
            md_view.read(cx).markdown_source_snapshot(cx),
            "Disk reload\n\nSecond disk\n",
            "reload must install disk content"
        );
    });
    let reloaded_block = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                visible
                    .entity
                    .read(cx)
                    .selectable_clean_text()
                    .starts_with("Disk reload")
            })
            .expect("reloaded first block")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        assert!(
            reloaded_block.read(cx).focus_handle.is_focused(window),
            "reload modal close must restore focus to the valid reloaded block"
        );
    });
    vcx.update(|window, cx| {
        assert!(
            !reloaded_block.read(cx).is_read_only(),
            "reloaded editor block must be writable"
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("Z".to_owned()));
        window.dispatch_action(Box::new(gmark_ui::actions::Paste), cx);
    });
    draw_frame(vcx);
    vcx.read(|cx| {
        let source = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            source.contains('Z') && source.ends_with("Second disk\n"),
            "keyboard input after reload must reach the restored block without touching other paragraphs: {source:?}"
        );
        assert!(
            reloaded_block.read(cx).selectable_clean_text().contains('Z'),
            "pasted text must land in the restored first block"
        );
    });
}

/// During the installation of a new entity after overloading, if the user has already moved the
/// focus to another valid block, the delayed restoration must be discarded. The focus should not be
/// reclaimed for the previous active block or the view root.
#[gpui::test]
fn reload_focus_restore_does_not_steal_newer_block_focus(cx: &mut TestAppContext) {
    let (_dir, md_path, _rec, _workbench, md_view, vcx) =
        open_md_in_workbench("Old first\n\nSecond old\n", false, cx);
    let draw_frame = |vcx: &mut gpui::VisualTestContext| {
        vcx.update(|window, cx| {
            md_view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    };
    draw_frame(vcx);
    let old_blocks = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    vcx.update(|window, cx| {
        window.activate_window();
        old_blocks[0].update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            let end = block.display_text().len();
            let display = block.clean_to_current_range(end..end).start;
            block.move_to(display, cx);
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    draw_frame(vcx);
    std::fs::write(&md_path, "New first\n\nSecond new\n").expect("rewrite disk");
    vcx.update(|_window, cx| {
        md_view
            .update(cx, |view, cx| view.reload_from_disk(cx))
            .expect("reload from disk");
    });
    let new_blocks = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    vcx.update(|window, cx| {
        let handle = new_blocks[1].read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    draw_frame(vcx);
    draw_frame(vcx);
    vcx.update(|window, cx| {
        assert!(
            new_blocks[1].read(cx).focus_handle.is_focused(window),
            "newer focus on another block must not be stolen by pending reload restore"
        );
        assert!(
            !new_blocks[0].read(cx).focus_handle.is_focused(window),
            "stale reload restore must not focus the old active block"
        );
    });
}

/// For the installation of projection-based segmentation technology in large documents, when
/// replacing the root entity in subsequent frames, the focus should be set back to an editable
/// block after the new entity is fully installed.
#[gpui::test]
fn reload_focus_restore_survives_staged_projection_install(cx: &mut TestAppContext) {
    let make_doc = |prefix: &str| {
        (0..80)
            .map(|index| format!("{prefix} {index} {}", "正文内容".repeat(180)))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let old_text = make_doc("Old");
    let new_text = make_doc("New");
    let (_dir, md_path, _rec, _workbench, md_view, vcx) =
        open_md_in_workbench(&old_text, false, cx);
    let draw_frame = |vcx: &mut gpui::VisualTestContext| {
        vcx.update(|window, cx| {
            md_view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    };
    draw_frame(vcx);
    let old_block = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first old block")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        window.activate_window();
        old_block.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    draw_frame(vcx);
    std::fs::write(&md_path, &new_text).expect("rewrite large disk file");
    vcx.update(|_window, cx| {
        md_view
            .update(cx, |view, cx| view.reload_from_disk(cx))
            .expect("reload large markdown");
    });
    for _ in 0..16 {
        draw_frame(vcx);
    }
    let reloaded = vcx.read(|cx| {
        let source = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            source.starts_with("New 0 "),
            "staged reload must install the new revision"
        );
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                visible
                    .entity
                    .read(cx)
                    .selectable_clean_text()
                    .starts_with("New 0 ")
            })
            .expect("first reloaded block")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        assert!(
            !reloaded.read(cx).is_read_only(),
            "staged reloaded block must remain writable"
        );
        assert!(
            reloaded.read(cx).focus_handle.is_focused(window),
            "focus must restore to the staged-installed replacement block"
        );
    });
}

/// When saving files, if there is any change in the disk identity, the conflict handling process
/// will take over. In this case, the original English error messages will no longer be displayed at
/// the top of the editor. Meanwhile, the localized status messages and the accessible interface for
/// resolving conflicts will remain intact.
#[gpui::test]
fn save_external_conflict_suppresses_raw_banner_but_keeps_recovery_flow(cx: &mut TestAppContext) {
    let (_dir, md_path, _rec, workbench, md_view, vcx) =
        open_md_in_workbench("Local base\n", false, cx);
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, _cx| {
            view.document()
                .replace_range(0..0, "LOCAL ")
                .expect("make local document dirty");
        });
    });
    std::fs::write(&md_path, "EXTERNAL DISK\n").expect("rewrite disk externally");
    vcx.update(|window, cx| {
        assert_eq!(
            workbench.update(cx, |wb, cx| wb.dispatch_document_command(
                DocumentCommand::Save,
                window,
                cx
            )),
            CommandDispatchResult::Handled
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert!(
            view.has_external_conflict(),
            "SourceChanged save failure must hand off to the external conflict flow"
        );
        assert_eq!(
            view.accessibility_snapshot(cx).error.as_deref(),
            None,
            "raw 'the source file changed on disk' banner must not duplicate the conflict modal"
        );
        let notice = workbench.read(cx).last_notice().cloned();
        let message = notice
            .as_ref()
            .map(|(_, message)| message.to_string())
            .unwrap_or_default();
        assert!(
            !message.is_empty() && message.contains("外部"),
            "localized conflict status must remain visible, got {notice:?}"
        );
        assert!(
            matches!(
                workbench.read(cx).overlays().modal(),
                Some(ModalDialogState::ExternalConflict(_) | ModalDialogState::DocumentDiff(_))
            ),
            "conflict modal must remain the clear recovery entry"
        );
    });
}

/// Normal persist to disk I/O errors (not due to external conflicts) still need to be visible in the error bar at the top of the editor.
#[gpui::test]
fn ordinary_save_io_error_remains_visible(cx: &mut TestAppContext) {
    let (dir, _md_path, _rec, _workbench, md_view, vcx) =
        open_md_in_workbench("Plain\n", false, cx);
    let target_dir = dir.path().join("target-as-directory");
    std::fs::create_dir_all(&target_dir).expect("create directory target");
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            view.document()
                .replace_range(0..0, "DIRTY ")
                .expect("make document dirty");
            assert!(
                view.execute_save(&target_dir, false, cx).is_err(),
                "writing over a directory must fail"
            );
        });
    });
    vcx.read(|cx| {
        let error = md_view.read(cx).accessibility_snapshot(cx).error.clone();
        assert!(
            error.as_deref().is_some_and(|message| !message.is_empty()),
            "ordinary I/O error must stay visible in the error banner"
        );
    });
}
