// @author kongweiguang

//! Markdown 闭环回归测试（三）：表格行列增删对齐、单元格跨格导航、碎片合并、
//! 外部冲突、SaveAs、崩溃恢复真实落盘、块命令与工作区联动。

use std::sync::Arc;
use std::time::Duration;

use gmark_application::{BoundedFileProbePort, OpenEntryPoint, process_external_change};
use gmark_document_core::{DocumentRevision, FormatId};
use gmark_document_runtime::{DocumentEvent, DocumentId, FileIdentity};
use gmark_plugin_markdown::{
    BlockEvent, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, MermaidSvgExportRequest, SharedMarkdownViewState, SharedRenderAssetManager,
    events_include_external_conflict, merge_markdown_table_fragments,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::overlay::ModalDialogState;
use gmark_workbench::workspace::{
    build_jump_line_command, build_path_deleted_command, build_path_renamed_command,
};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PluginFactoryRegistry, Workbench,
};
use gpui::{App, TestAppContext};
use tempfile::TempDir;

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::new_with_language_id("zh-CN"));
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_md_in_workbench<'a>(
    content: &str,
    with_recovery: bool,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    std::path::PathBuf,
    Option<std::path::PathBuf>,
    gpui::Entity<Workbench>,
    gpui::Entity<MarkdownView>,
    &'a mut gpui::VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("doc.md");
    std::fs::write(&md_path, content).expect("write md");
    let recovery_dir = with_recovery.then(|| dir.path().join("recovery"));
    let rec_clone = recovery_dir.clone();

    cx.update(init_globals);
    let (workbench, vcx) = cx.add_window_view(move |_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let opts = MarkdownOpenOptions {
            recovery_dir: rec_clone,
            event_sink: Some(event_sink),
            ..MarkdownOpenOptions::default()
        };
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(MarkdownPluginFactory::new(opts).into_arc())
            .expect("register markdown factory");
        Workbench::with_factories(Arc::new(registry), cx)
    });

    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open md");
            wb.focused_item()
                .expect("focused")
                .view()
                .downcast::<MarkdownView>()
                .expect("markdown view")
        })
    });
    (dir, md_path, recovery_dir, workbench, md_view, vcx)
}

/// 表格行列增删对齐、单元格跨格导航、表格碎片合并与 `markdown:insert_table` / `insert_resource_with_title`。
#[gpui::test]
fn table_axis_operations_and_cell_navigation_and_fragment_merge(cx: &mut TestAppContext) {
    let (_dir, _, _, workbench, md_view, vcx) = open_md_in_workbench(
        "| A | B |\n| --- | --- |\n| 1 | 2 |\n\n| 3 | 4 |\n",
        false,
        cx,
    );

    let merged =
        merge_markdown_table_fragments("| A | B |\n| --- | --- |\n| 1 | 2 |\n\n| 3 | 4 |\n")
            .expect("should merge fragments");
    assert!(merged.contains("| 3 | 4 |"));
    assert!(!merged.contains("\n\n| 3"));

    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            for cmd in [
                "markdown:merge_table_fragments",
                "markdown:table_row:insert_below:1",
                "markdown:table_col:insert_right:0",
                "markdown:table_col:align_center:1",
                "markdown:table_row:delete:1",
                "markdown:table_col:delete:2",
                "markdown:insert_table:2x2",
                "markdown:insert_resource_with_title:SpecDoc",
            ] {
                assert_eq!(
                    wb.dispatch_document_command(
                        DocumentCommand::Custom(cmd.to_owned()),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled,
                    "command must be handled: {cmd}"
                );
            }
        });
    });

    vcx.read(|cx| {
        let text = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            text.contains(":---:"),
            "center alignment must serialize: {text}"
        );
        assert!(
            text.contains("Column 1"),
            "insert_table must append GFM table: {text}"
        );
        assert!(
            text.contains("[SpecDoc]"),
            "insert_resource_with_title must append link: {text}"
        );
    });

    let (c00, c01, c10) = vcx.read(|cx| {
        let table = md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).kind() == BlockKind::Table)
            .expect("table block")
            .entity
            .clone();
        let runtime = table.read(cx).table_runtime.clone().expect("runtime");
        (
            runtime.header[0].clone(),
            runtime.header[1].clone(),
            runtime.rows[0][0].clone(),
        )
    });

    vcx.update(|_window, cx| {
        c00.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestTableCellMoveHorizontal { delta: 1 });
        });
    });
    vcx.read(|cx| {
        assert_eq!(md_view.read(cx).active_block_id(), Some(c01.entity_id()));
    });

    vcx.update(|_window, cx| {
        c00.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestTableCellMoveVertical { delta: 1 });
        });
    });
    vcx.read(|cx| {
        assert_eq!(md_view.read(cx).active_block_id(), Some(c10.entity_id()));
    });
}

/// 外部冲突、SaveAs、崩溃恢复真实落盘与清理、块命令/专注/打字机/大纲、Mermaid SVG 导出与工作区联动命令。
#[gpui::test]
fn external_conflict_save_as_recovery_journal_and_workspace_commands(cx: &mut TestAppContext) {
    let (dir, md_path, recovery_dir, workbench, md_view, vcx) =
        open_md_in_workbench("Line 1\n\nLine 3\n", true, cx);
    let recovery_dir = recovery_dir.expect("recovery_dir");

    let doc_id = DocumentId::new();
    let conflict_events = vec![DocumentEvent::ExternalConflict {
        document_id: doc_id,
        sequence: 1,
        revision: DocumentRevision(1),
        identity: FileIdentity {
            canonical_path: md_path.clone(),
            len: 10,
            modified_nanos: None,
            platform_id: None,
        },
    }];
    assert!(events_include_external_conflict(&conflict_events, doc_id));

    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| view.notify_external_conflict(cx));
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(md_view.read(cx).has_external_conflict());
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ExternalConflict(_))
        ));
    });

    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:set_block:h2".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:toggle_focus_mode".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:toggle_typewriter_mode".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert!(matches!(
                wb.dispatch_document_command(DocumentCommand::ShowDocumentOutline, window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
        });
        let written = md_view
            .update(cx, |view, cx| view.flush_recovery_checkpoint_now(cx))
            .expect("flush recovery");
        assert!(written, "dirty edit must persist recovery journal to disk");
    });

    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert!(view.is_focus_mode());
        assert!(view.is_typewriter_mode());
        assert!(
            view.outline_contribution(cx)
                .entries
                .iter()
                .any(|entry| entry.title.as_ref() == "Line 1"),
            "outline_contribution must expose heading entries for shell sidebar"
        );
        assert!(view.markdown_source_snapshot(cx).starts_with("## Line 1"));
        let journal = view
            .document()
            .recovery_state()
            .journal_path()
            .expect("journal path");
        assert!(journal.starts_with(&recovery_dir));
        assert!(journal.exists(), "recovery journal file must exist on disk");
    });

    let save_as_path = dir.path().join("saved_copy.md");
    let renamed_path = dir.path().join("renamed.md");
    let mermaid_out = dir.path().join("diagram.svg");
    vcx.update(|window, cx| {
        let first_block = md_view.read(cx).tree().visible_blocks()[0].entity.clone();
        first_block.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestExportMermaidSvg(
                MermaidSvgExportRequest {
                    svg: "<svg><rect/></svg>".to_owned(),
                    window: window.window_handle(),
                },
            ));
        });
    });
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom(format!(
                        "document:save_as_path:{}",
                        save_as_path.display()
                    )),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom(format!(
                        "document:export_mermaid_svg:{}",
                        mermaid_out.display()
                    )),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(
                    build_path_renamed_command(&save_as_path, &renamed_path),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(build_jump_line_command(3), window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(build_path_deleted_command(&renamed_path), window, cx),
                CommandDispatchResult::Handled
            );
        });
    });

    assert!(save_as_path.exists());
    assert_eq!(
        std::fs::read_to_string(&mermaid_out).expect("read svg"),
        "<svg><rect/></svg>"
    );
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.file_path().as_deref(), Some(renamed_path.as_path()));
        assert!(view.has_external_conflict());
        assert_eq!(view.cursor_line_and_column().0, 3);
        let journal = view
            .document()
            .recovery_state()
            .journal_path()
            .expect("journal path");
        assert!(
            !journal.exists(),
            "recovery journal must be cleaned up after successful save"
        );
    });
}

/// 监听触发的自动合并保留共享恢复副本，一次撤销后再次观察同盘文件不会立刻重合并。
#[gpui::test]
fn watcher_auto_merge_keeps_recovery_and_undo_does_not_remerge(cx: &mut TestAppContext) {
    let (dir, md_path, recovery_dir, workbench, md_view, vcx) =
        open_md_in_workbench("alpha\n\nbeta\n\ngamma\n\ndelta\n\nepsilon\n", true, cx);
    let recovery_dir = recovery_dir.expect("recovery dir");
    let handle = vcx.read(|cx| md_view.read(cx).document().handle());

    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            view.document()
                .replace_range(0..5, "ALPHA")
                .expect("local edit");
            let _ = view.sync_from_shared_document(cx);
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush recovery")
            );
        });
    });
    std::fs::write(&md_path, "alpha\n\nbeta\n\ngamma\n\ndelta\n\nEPSILON\n")
        .expect("disk merge fixture");
    process_external_change(&handle, &md_path, None, &BoundedFileProbePort)
        .expect("process external change");
    for _ in 0..3 {
        vcx.executor().advance_clock(Duration::from_millis(32));
        vcx.run_until_parked();
    }
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            let text = view.tree().markdown_text(cx);
            assert!(
                text.contains("ALPHA") && text.contains("EPSILON"),
                "merged text: {text}"
            );
            assert!(view.is_dirty());
            assert!(!view.has_external_conflict());
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush merged recovery")
            );
        });
    });
    vcx.read(|cx| {
        assert!(
            workbench.read(cx).overlays().modal().is_none(),
            "watcher auto-merge must not open legacy conflict modal"
        );
        let recovered = gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery");
        assert!(
            recovered
                .iter()
                .any(|doc| doc.source.contains("ALPHA") && doc.source.contains("EPSILON")),
            "recovery copy must retain merged local content"
        );
        assert!(
            recovered
                .iter()
                .any(|doc| doc.source.contains("ALPHA") && !doc.source.contains("EPSILON")),
            "pre-merge local version must remain recoverable"
        );
    });

    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo merge"));
            let _ = view.sync_from_shared_document(cx);
            let text = view.tree().markdown_text(cx);
            assert!(text.contains("ALPHA") && !text.contains("EPSILON"));
            assert!(view.is_dirty());
        });
    });
    process_external_change(&handle, &md_path, None, &BoundedFileProbePort)
        .expect("recheck external change after undo");
    for _ in 0..3 {
        vcx.executor().advance_clock(Duration::from_millis(32));
        vcx.run_until_parked();
    }
    vcx.read(|cx| {
        let view = md_view.read(cx);
        let text = view.tree().markdown_text(cx);
        assert!(text.contains("ALPHA") && !text.contains("EPSILON"));
        assert!(!view.has_external_conflict());
    });
    let _ = dir;
}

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
