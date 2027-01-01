// @author kongweiguang

//! Wave B Markdown regression tests (group 1):
//! - precise Unicode/CJK character counting with steady-state caching keyed by `document.revision()` (zero repeated clones);
//! - selection character counts by grapheme clusters (not UTF-8 byte differences), real-time Live cursor line/column mapping, Preview hiding line/column;
//! - `focus_mode` dimming opacity and `typewriter_mode` centering padding and scrolling;
//! - `InsertResource` file picker (selecting a real file opens the title dialog / cancel has zero side effects) and dead-code cleanup acceptance.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_markdown::{
    BlockEvent, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
    TYPEWRITER_MIN_TOP_PADDING, count_characters, editor_bottom_padding, editor_top_padding,
    focus_row_opacity, typewriter_target_y,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::overlay::ModalDialogState;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PluginFactoryRegistry, Workbench,
};
use gpui::{App, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_markdown_in_workbench<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let file_path = dir.path().join("doc.md");
    std::fs::write(&file_path, content).expect("write markdown");
    cx.update(init_test_globals);
    let (workbench, vcx) = cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(
                MarkdownPluginFactory::new(MarkdownOpenOptions {
                    event_sink: Some(event_sink),
                    ..MarkdownOpenOptions::default()
                })
                .into_arc(),
            )
            .expect("register markdown plugin");
        Workbench::with_factories(Arc::new(registry), cx)
    });
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    file_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open markdown");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast markdown view")
        })
    });
    (dir, workbench, md_view, vcx)
}

#[test]
fn unicode_grapheme_counter_handles_chinese_crlf_and_zwj_emoji() {
    let chinese_500 = "汉".repeat(500);
    assert_eq!(count_characters(&chinese_500), 500);
    assert_eq!(count_characters("你好"), 2);
    assert_eq!(count_characters("a\r\nb"), 3);
    assert_eq!(count_characters("👨‍👩‍👧‍👦"), 1);
}

#[test]
fn focus_and_typewriter_pure_layout_helpers_match_expected_ratios() {
    assert_eq!(focus_row_opacity(false, false, false), 1.0);
    assert_eq!(focus_row_opacity(true, true, false), 1.0);
    assert!(focus_row_opacity(true, false, true) > focus_row_opacity(true, false, false));
    assert!(focus_row_opacity(true, false, false) < 0.6);

    assert_eq!(
        editor_top_padding(MarkdownViewMode::Live, true, 800.0, 24.0),
        360.0
    );
    assert_eq!(
        editor_top_padding(MarkdownViewMode::Live, true, 100.0, 24.0),
        TYPEWRITER_MIN_TOP_PADDING
    );
    assert_eq!(
        editor_top_padding(MarkdownViewMode::Preview, true, 800.0, 24.0),
        24.0
    );
    assert_eq!(editor_bottom_padding(true, 800.0, 24.0), 424.0);
    assert_eq!(editor_bottom_padding(false, 800.0, 24.0), 24.0);
    assert_eq!(typewriter_target_y(100.0, 800.0), 460.0);
}

#[gpui::test]
fn status_bar_caches_chinese_char_count_tracks_live_cursor_and_hides_preview_cursor(
    cx: &mut TestAppContext,
) {
    let chinese_500 = "中".repeat(500);
    let initial = format!("# 标题一\n\n你好世界abc\n\n{chinese_500}");
    let expected_chars = count_characters(&initial);
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(&initial, cx);

    // 1. A 500-character CJK steady-state query is cached by revision, never degenerating to split_whitespace=1, with zero recomputation across repeated calls.
    vcx.read(|cx| {
        let view = md_view.read(cx);
        let first = view.status_bar_contribution();
        assert_eq!(first.word_count, Some(expected_chars));
        assert!(first.word_count.unwrap() >= 500);
        let recomputes_after_first = view.char_count_recompute_count();
        assert_eq!(recomputes_after_first, 1);

        for _ in 0..5 {
            let steady = view.status_bar_contribution();
            assert_eq!(steady.word_count, Some(expected_chars));
        }
        assert_eq!(
            view.char_count_recompute_count(),
            recomputes_after_first,
            "steady-state frames on same revision must reuse cached char count"
        );
    });

    // 2. Live mode maps the active block's cursor and CJK selection in real time into document 1-based line/column and grapheme character count (not UTF-8 byte difference).
    let second_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|_window, cx| {
        second_block.update(cx, |blk, cx| {
            // The two Han characters occupy 6 bytes.
            blk.selected_range = 0..6;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    vcx.read(|cx| {
        let status = md_view.read(cx).status_bar_contribution();
        assert_eq!(
            status.cursor_line,
            Some(3),
            "block 1 starts on document line 3"
        );
        assert_eq!(
            status.cursor_column,
            Some(3),
            "after two Chinese chars column must be 3 (not UTF-8 byte 7)"
        );
        assert_eq!(
            status.selection_chars,
            Some(2),
            "selecting two Chinese chars must report 2 (not 6 UTF-8 bytes)"
        );
    });

    // 2b. Live moving the cursor inside the CJK heading: offsets synced to the shared selection must land on valid UTF-8 character boundaries.
    let heading_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        heading_block.update(cx, |blk, cx| {
            blk.selected_range = 0..3; // at the first Han character
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    vcx.read(|cx| {
        let doc = md_view.read(cx).document();
        let text = doc.text();
        let sel = doc.selection().range();
        assert!(text.is_char_boundary(sel.start as usize));
        assert!(text.is_char_boundary(sel.end as usize));
    });

    // 2c. Restore the second block's 2-character selection, preparing to verify no stale Live selection survives switching to Source.
    vcx.update(|_window, cx| {
        second_block.update(cx, |blk, cx| {
            blk.selected_range = 0..6;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });

    // 3. Switch to Source mode: an empty selection must return None (must not be shadowed by the old Live Some(2)); selecting 3 Han characters returns Some(3).
    dispatch_handled(
        &workbench,
        DocumentCommand::SetViewMode("source".to_owned()),
        vcx,
    );
    vcx.update(|_window, cx| {
        let doc = md_view.read(cx).document().clone();
        doc.set_selection(SourceSelection::collapsed(
            0,
            gmark_document_core::SourceAffinity::After,
        ))
        .expect("clear source selection");
    });
    vcx.read(|cx| {
        let status = md_view.read(cx).status_bar_contribution();
        assert_eq!(
            status.selection_chars, None,
            "empty Source selection must report None even after Live had a selection"
        );
    });
    vcx.update(|_window, cx| {
        let doc = md_view.read(cx).document().clone();
        // In the CJK heading, the title characters occupy bytes 2..11 (9 bytes = 3 Han characters, unlike Live's 2 characters).
        doc.set_selection(SourceSelection::from_range(2..11, false))
            .expect("set source selection");
    });
    vcx.read(|cx| {
        let status = md_view.read(cx).status_bar_contribution();
        assert_eq!(status.selection_chars, Some(3));
        assert_eq!(status.cursor_line, Some(1));
        assert_eq!(status.cursor_column, Some(6));
    });

    // 3b. Switch to Split mode and move the cursor in the right rendered area: the status bar line/column and selection character count must refresh in real time.
    dispatch_handled(
        &workbench,
        DocumentCommand::SetViewMode("split".to_owned()),
        vcx,
    );
    let split_second = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|_window, cx| {
        split_second.update(cx, |blk, cx| {
            blk.selected_range = 0..9; // the first 3 Han characters
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    vcx.read(|cx| {
        let status = md_view.read(cx).status_bar_contribution();
        assert_eq!(status.cursor_line, Some(3));
        assert_eq!(status.cursor_column, Some(4));
        assert_eq!(status.selection_chars, Some(3));
    });

    // 4. Switch to Preview read-only mode: hide the meaningless Ln/Col.
    dispatch_handled(
        &workbench,
        DocumentCommand::SetViewMode("preview".to_owned()),
        vcx,
    );
    vcx.read(|cx| {
        let status = md_view.read(cx).status_bar_contribution();
        assert_eq!(status.cursor_line, None);
        assert_eq!(status.cursor_column, None);
    });

    // 5. After the document revision advances, the character count cache refreshes exactly once.
    vcx.update(|_window, cx| {
        let doc = md_view.read(cx).document().clone();
        let len = doc.len();
        doc.replace_range(len..len, "新增").expect("append chinese");
    });
    vcx.read(|cx| {
        let view = md_view.read(cx);
        let updated = view.status_bar_contribution();
        assert_eq!(updated.word_count, Some(expected_chars + 2));
        assert_eq!(view.char_count_recompute_count(), 2);
    });
}

#[gpui::test]
fn focus_mode_dims_inactive_blocks_and_typewriter_mode_expands_vertical_padding(
    cx: &mut TestAppContext,
) {
    let content =
        "# Heading One\n\nParagraph One\n\nParagraph Two\n\nParagraph Three\n\nParagraph Four";
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(content, cx);

    let (heading_id, p1_id, p2_id) = vcx.read(|cx| {
        let vis = md_view.read(cx).tree().visible_blocks();
        (
            vis[0].entity.entity_id(),
            vis[1].entity.entity_id(),
            vis[2].entity.entity_id(),
        )
    });

    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_active_block_id(Some(p1_id), cx);
        });
        workbench.update(cx, |wb, cx| {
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
        });
    });

    vcx.run_until_parked();
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert!(view.is_focus_mode());
        assert!(view.is_typewriter_mode());
        assert_eq!(view.rendered_row_opacity_for_block(p1_id, cx), 1.0);
        assert!(view.rendered_row_opacity_for_block(heading_id, cx) < 1.0);
        assert!(
            view.rendered_row_opacity_for_block(p2_id, cx)
                < view.rendered_row_opacity_for_block(heading_id, cx)
        );
        let (top_pad, bottom_pad) = view.rendered_vertical_padding_px(800.0, 24.0);
        assert_eq!(top_pad, 360.0);
        assert_eq!(bottom_pad, 424.0);
    });
}

#[gpui::test]
fn insert_resource_prompts_for_file_path_and_dead_toolbar_is_empty(cx: &mut TestAppContext) {
    let (dir, workbench, md_view, vcx) = open_markdown_in_workbench("# Doc\n\nBody", cx);
    let external_pdf = dir.path().join("architecture-spec.pdf");
    std::fs::write(&external_pdf, b"%PDF-1.4").expect("write pdf");

    // 1. ShowDocumentOutline is handled by the shell (the redundant toolbar_contribution contract has been removed repo-wide).
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _item = wb.focused_item().expect("focused item");
            assert!(matches!(
                wb.dispatch_document_command(DocumentCommand::ShowDocumentOutline, window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
        });
    });

    // 2. User cancels the file picker: the resource title dialog must never pop up, and the current .md must not be stuffed into pending_resource_path.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::InsertResource, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.simulate_path_prompt_response(|options| {
        assert!(options.files);
        assert!(!options.directories);
        assert!(!options.multiple);
        None
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            workbench.read(cx).overlays().modal().is_none(),
            "canceling file picker must leave OverlayStack clean"
        );
    });

    // 3. User selects a real target file: open the resource title editing dialog carrying the selected path (rather than doc.md).
    let selected = external_pdf.clone();
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::InsertResource, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![selected.clone()])
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        match workbench.read(cx).overlays().modal() {
            Some(ModalDialogState::ResourceTitle(modal)) => {
                assert_eq!(modal.default_title.as_ref(), "architecture-spec");
                assert_eq!(
                    modal.source_path, external_pdf,
                    "modal source_path must match selected resource file"
                );
            }
            other => panic!("expected resource title modal after selecting file, got: {other:?}"),
        }
        assert!(md_view.read(cx).file_path().is_some());
    });
}

fn dispatch_handled(
    workbench: &Entity<Workbench>,
    cmd: DocumentCommand,
    vcx: &mut VisualTestContext,
) {
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(cmd, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
}

#[gpui::test]
fn context_menu_handles_source_bold_split_rendered_and_raw_code_blocks(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("# Title\n\nHello world\n\n```rust\nlet x = 1;\n```", cx);

    // 1. Source-mode right-click "bold" wraps only the source selection and must not accidentally modify Block 0.
    dispatch_handled(
        &workbench,
        DocumentCommand::SetViewMode("source".to_owned()),
        vcx,
    );
    vcx.update(|_window, cx| {
        let doc = md_view.read(cx).document().clone();
        let pos = doc.text().find("world").expect("find world") as u64;
        doc.set_selection(SourceSelection::from_range(pos..(pos + 5), false))
            .expect("select world");
    });
    dispatch_handled(
        &workbench,
        DocumentCommand::Custom("markdown:context:bold".to_owned()),
        vcx,
    );
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.starts_with("# Title\n"),
            "Block 0 must stay untouched: {md}"
        );
        assert!(
            md.contains("**world**"),
            "Source selection must be wrapped: {md}"
        );
    });

    // 2. After selecting in the Split right rendered area, copy_markdown preserves the bold syntax, and code blocks are sliced from the original text with no offset misalignment.
    dispatch_handled(
        &workbench,
        DocumentCommand::SetViewMode("split".to_owned()),
        vcx,
    );
    let (para, code) = vcx.read(|cx| {
        let vis = md_view.read(cx).tree().visible_blocks();
        (vis[1].entity.clone(), vis[2].entity.clone())
    });
    vcx.update(|_window, cx| {
        para.update(cx, |blk, cx| {
            let start = blk.display_text().find("world").expect("find world");
            blk.selected_range = start..(start + 5);
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    dispatch_handled(
        &workbench,
        DocumentCommand::Custom("markdown:context:copy_markdown".to_owned()),
        vcx,
    );
    vcx.read(|cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("**world**")
        );
    });

    vcx.update(|_window, cx| {
        code.update(cx, |blk, cx| {
            let start = blk.display_text().find("let x").expect("find code");
            blk.selected_range = start..(start + 5);
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    dispatch_handled(
        &workbench,
        DocumentCommand::Custom("markdown:context:copy_markdown".to_owned()),
        vcx,
    );
    vcx.read(|cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("let x")
        );
    });
}
