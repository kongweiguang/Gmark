// @author kongweiguang

use super::*;

/// 监听冲突只设置状态、保留编辑/焦点/恢复日志，不弹旧式模态。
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
    for _ in 0..3 {
        vcx.executor().advance_clock(Duration::from_millis(32));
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

    // 磁盘回到基线后冲突解除：保留本地编辑与恢复日志，不误清 dirty。
    std::fs::write(&md_path, "one\n\ntwo\n\nthree\n").expect("disk reverted to baseline");
    process_external_change(&handle, &md_path, None, &BoundedFileProbePort)
        .expect("process reverted external change");
    for _ in 0..3 {
        vcx.executor().advance_clock(Duration::from_millis(32));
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

/// 回归验证：`workspace:outline_jump:` 双前缀兼容，以及外部冲突 / 非 UTF-8 编码保存门禁触发确认弹窗。
#[gpui::test]
fn workspace_outline_jump_and_save_gate_modals_trigger_overlays(cx: &mut TestAppContext) {
    let content = "# Intro\n\nBody A\n\n## Section B\n\nBody B\n";
    let (_dir, _path, _rec, workbench, md_view, vcx) = open_md_in_workbench(content, false, cx);

    // 1. workspace:outline_jump:<line>:<id> 与 workspace:outline_jump:<line> 均能跳转定位。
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

    // 2. 外部冲突时按 Ctrl+S（DocumentCommand::Save）重新请求 external_conflict 模态弹窗。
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

    // 3. 非 UTF-8 文档在脏态按 Save 时请求 encoding_conversion 模态弹窗。
    let dir_enc = TempDir::new().expect("tempdir");
    let gbk_path = dir_enc.path().join("gbk.md");
    // GB18030 编码的 "# 标题\n\n中文内容\n"，避免依赖外部 crate。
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

/// 外部冲突弹窗键盘触发 Reload 后，重建/替换块实体仍应把焦点交还有效可编辑块，
/// 立即可输入且不改写重载后的其它段落。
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

/// 重载后安装新实体期间若用户已把焦点移到另一有效块，延迟恢复必须丢弃，
/// 不得把焦点抢回旧活动块或视图根。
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

/// 大文档重载走分帧投影安装、在后续帧替换根实体时，
/// 焦点应等新实体安装完成后恢复到有效可编辑块。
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

/// 保存遇到磁盘身份变化时，冲突流程接管后不得在编辑器顶部显示原始英文错误条，
/// 同时保留本地化状态/提示与可恢复的冲突弹窗入口。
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

/// 普通落盘 I/O 错误（非外部冲突）仍必须在编辑器顶部错误条中可见。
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
