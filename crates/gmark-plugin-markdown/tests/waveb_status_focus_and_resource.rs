// @author kongweiguang

//! Wave B Markdown 回归测试（第一组）：
//! - Unicode/中文字符数精确统计与按 `document.revision()` 稳态缓存（零重复克隆）；
//! - 选区字符数按字素簇计数（非 UTF-8 字节差）、Live 光标实时行列映射、Preview 隐藏行列；
//! - `focus_mode` 淡化不透明度与 `typewriter_mode` 居中留白与滚动；
//! - `InsertResource` 文件选择器（选中真实文件打开标题弹窗 / 取消零副作用）与死代码清理验收。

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

    // 1. 500 字中文稳态查询按 revision 缓存，绝不退化为 split_whitespace=1，且多次调用零重算。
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

    // 2. Live 模式将活动块的光标与中文选区实时映射为文档 1-based 行列与字素字符数（非 UTF-8 字节差）。
    let second_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|_window, cx| {
        second_block.update(cx, |blk, cx| {
            // "你好" 占 6 字节，2 个汉字。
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

    // 2b. Live 在中文标题 `# 标题一` 内部移动光标：同步到共享选区的偏移必须落在合法 UTF-8 字符边界。
    let heading_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        heading_block.update(cx, |blk, cx| {
            blk.selected_range = 0..3; // "标"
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

    // 2c. 恢复第二块 2 字选区，准备验证切到 Source 时不会残留旧 Live 选区。
    vcx.update(|_window, cx| {
        second_block.update(cx, |blk, cx| {
            blk.selected_range = 0..6;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });

    // 3. 切到 Source 模式：空选区必须返回 None（不得被旧 Live 的 Some(2) 遮蔽），选 3 个汉字返回 Some(3)。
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
        // "# 标题一" 中 "标题一" 位于字节 2..11（9 字节，3 个汉字，与 Live 的 2 字不同）。
        doc.set_selection(SourceSelection::from_range(2..11, false))
            .expect("set source selection");
    });
    vcx.read(|cx| {
        let status = md_view.read(cx).status_bar_contribution();
        assert_eq!(status.selection_chars, Some(3));
        assert_eq!(status.cursor_line, Some(1));
        assert_eq!(status.cursor_column, Some(6));
    });

    // 3b. 切到 Split 模式并在右侧渲染区移动光标：状态栏行列与选区字符数必须实时刷新。
    dispatch_handled(
        &workbench,
        DocumentCommand::SetViewMode("split".to_owned()),
        vcx,
    );
    let split_second = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|_window, cx| {
        split_second.update(cx, |blk, cx| {
            blk.selected_range = 0..9; // "你好世"（3 汉字）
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

    // 4. 切到 Preview 只读模式：隐藏无意义的 Ln/Col。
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

    // 5. 文档修订号前进后，字符数缓存自动刷新一次。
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

    // 1. ShowDocumentOutline 交由壳层处理（冗余 toolbar_contribution 契约已全仓移除）。
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _item = wb.focused_item().expect("focused item");
            assert!(matches!(
                wb.dispatch_document_command(DocumentCommand::ShowDocumentOutline, window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
        });
    });

    // 2. 用户取消文件选择器：绝不弹出资源标题弹窗，也不把当前 .md 塞进 pending_resource_path。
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

    // 3. 用户选中真实目标文件：携带选中路径（而非 doc.md）打开资源标题编辑弹窗。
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

    // 1. Source 模式右键“加粗”只包裹源码选区，不误改 Block 0。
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

    // 2. Split 右侧渲染区选中后 copy_markdown 保留加粗语法，代码块按原文切片无偏移错位。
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
