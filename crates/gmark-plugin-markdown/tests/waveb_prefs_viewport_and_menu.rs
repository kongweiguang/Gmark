// @author kongweiguang

//! Wave B Markdown 回归测试（第二组）：
//! - 4 种 `image_paste_behavior` 落盘策略（本地路径与剪贴板图片）；
//! - `editor_font_family` 与 `spell_check` 偏好实时消费与关闭清理；
//! - 选区浮动工具栏视口边界注入（Live 与 Split 分屏）；
//! - 正文右键上下文菜单（本地化、只读/无选区禁用态、命令闭环与表格轴右键零冲突）。

use std::sync::Arc;
use std::time::Duration;

use gmark_application::{EditorSettingsState, OpenEntryPoint};
use gmark_config::ResourceInsertBehavior;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockEvent, BlockKind, CrossBlockSelection, InlineTextTree, MarkdownEditorSettings,
    MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView, PastedImageSource,
    SharedMarkdownViewState, SharedRenderAssetManager, TableAxisKind,
    build_editor_context_menu_items,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::overlay::TransientOverlayState;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PluginFactoryRegistry, Workbench,
};
use gpui::{
    App, ClipboardItem, Entity, EntityInputHandler, Image, ImageFormat, Modifiers, MouseButton,
    TestAppContext, VisualTestContext, point, px,
};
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
    file_name: &str,
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let file_path = dir.path().join(file_name);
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

#[gpui::test]
fn image_paste_behavior_honors_all_four_strategies_for_local_and_clipboard_images(
    cx: &mut TestAppContext,
) {
    let ext_dir = TempDir::new().expect("external dir");
    let src_none = ext_dir.path().join("none.png");
    let src_doc = ext_dir.path().join("doc.png");
    let src_assets = ext_dir.path().join("assets.png");
    let src_named = ext_dir.path().join("named.png");
    for path in [&src_none, &src_doc, &src_assets, &src_named] {
        std::fs::write(path, b"png-bytes").expect("write src image");
    }

    let (dir, _workbench, md_view, vcx) = open_markdown_in_workbench("notes.md", "Start", cx);

    let emit_local_paste =
        |behavior: ResourceInsertBehavior, src: &std::path::Path, vcx: &mut VisualTestContext| {
            let blk = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
            let src_path = src.to_path_buf();
            vcx.update(|_window, cx| {
                MarkdownEditorSettings::set_image_paste_behavior(behavior, cx);
                blk.update(cx, |_, cx| {
                    cx.emit(BlockEvent::RequestPasteImage {
                        leading: InlineTextTree::plain(""),
                        source: PastedImageSource::LocalPath(src_path),
                        trailing: InlineTextTree::plain(""),
                    });
                });
            });
            vcx.run_until_parked();
        };

    // 1. None：不复制文件到文档目录。
    emit_local_paste(ResourceInsertBehavior::None, &src_none, vcx);
    assert!(!dir.path().join("none.png").exists());
    assert!(!dir.path().join("assets").join("none.png").exists());
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("none.png"),
            "None must link original image: {md}"
        );
        assert!(!md.contains("./assets/none.png"));
    });

    // 2. CopyToDocumentFolder：复制到文档同级目录。
    emit_local_paste(ResourceInsertBehavior::CopyToDocumentFolder, &src_doc, vcx);
    assert!(dir.path().join("doc.png").is_file());
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![doc.png](./doc.png)"),
            "CopyToDocumentFolder mismatch: {md}"
        );
    });

    // 3. CopyToAssetsFolder：复制到 assets/ 目录。
    emit_local_paste(ResourceInsertBehavior::CopyToAssetsFolder, &src_assets, vcx);
    assert!(dir.path().join("assets").join("assets.png").is_file());
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![assets.png](./assets/assets.png)"),
            "CopyToAssetsFolder mismatch: {md}"
        );
    });

    // 4. CopyToNamedAssetsFolder：复制到 notes.assets/ 目录（含剪贴板图片验证）。
    emit_local_paste(
        ResourceInsertBehavior::CopyToNamedAssetsFolder,
        &src_named,
        vcx,
    );
    assert!(dir.path().join("notes.assets").join("named.png").is_file());
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![named.png](./notes.assets/named.png)"),
            "CopyToNamedAssetsFolder mismatch: {md}"
        );
    });

    let blk = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        MarkdownEditorSettings::set_image_paste_behavior(
            ResourceInsertBehavior::CopyToNamedAssetsFolder,
            cx,
        );
        let clip_image = Image::from_bytes(ImageFormat::Png, b"clip-png".to_vec());
        blk.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestPasteImage {
                leading: InlineTextTree::plain(""),
                source: PastedImageSource::ClipboardImage(clip_image),
                trailing: InlineTextTree::plain(""),
            });
        });
    });
    vcx.run_until_parked();
    assert!(
        dir.path()
            .join("notes.assets")
            .join("pasted-image.png")
            .is_file()
    );
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![image](./notes.assets/pasted-image.png)"),
            "clipboard image must honor CopyToNamedAssetsFolder: {md}"
        );
    });
}

#[gpui::test]
fn async_image_paste_rejects_stale_focus_selection_and_ime_without_refocusing(
    cx: &mut TestAppContext,
) {
    let ext_dir = TempDir::new().expect("external dir");
    let stale_focus_src = ext_dir.path().join("stale-focus.png");
    let stale_selection_src = ext_dir.path().join("stale-selection.png");
    let stale_ime_src = ext_dir.path().join("stale-ime.png");
    for path in [&stale_focus_src, &stale_selection_src, &stale_ime_src] {
        std::fs::write(path, b"png-bytes").expect("write src image");
    }
    let (dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("stale-image.md", "First\n\nSecond", cx);
    vcx.update(|_window, cx| {
        MarkdownEditorSettings::set_image_paste_behavior(
            ResourceInsertBehavior::CopyToDocumentFolder,
            cx,
        );
    });
    let blocks = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    let first = blocks[0].clone();
    let second = blocks[1].clone();

    // 焦点切到另一块后完成：旧图片任务不得改写首块，也不得抢回焦点。
    vcx.update(|window, cx| {
        let first_focus = first.read(cx).focus_handle.clone();
        first_focus.focus(window, cx);
        first.update(cx, |_, cx| cx.emit(BlockEvent::SelectionChanged));
        first.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestPasteImage {
                leading: InlineTextTree::plain(""),
                source: PastedImageSource::LocalPath(stale_focus_src.clone()),
                trailing: InlineTextTree::plain(""),
            });
        });
    });
    vcx.update(|window, cx| {
        second.update(cx, |_, cx| cx.emit(BlockEvent::SelectionChanged));
        let second_focus = second.read(cx).focus_handle.clone();
        second_focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert_eq!(
            md_view.read(cx).active_block_id(),
            Some(second.entity_id()),
            "stale completion must not change active block"
        );
        assert!(
            second.read(cx).focus_handle.is_focused(window),
            "stale completion must not steal focus back"
        );
        assert_eq!(first.read(cx).record.title.visible_text(), "First");
        assert!(matches!(
            workbench.read(cx).last_notice(),
            Some((gmark_plugin_sdk::NoticeLevel::Warning, _))
        ));
    });
    assert!(!dir.path().join("stale-focus.png").exists());

    // 目标选区在等待期间变化：拒绝旧内容并清理临时文件。
    vcx.update(|window, cx| {
        let first_focus = first.read(cx).focus_handle.clone();
        first_focus.focus(window, cx);
        first.update(cx, |_, cx| cx.emit(BlockEvent::SelectionChanged));
        first.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestPasteImage {
                leading: InlineTextTree::plain(""),
                source: PastedImageSource::LocalPath(stale_selection_src.clone()),
                trailing: InlineTextTree::plain(""),
            });
        });
    });
    vcx.update(|_window, cx| {
        first.update(cx, |blk, cx| {
            blk.selected_range = 0..1;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(first.read(cx).record.title.visible_text(), "First");
        assert!(matches!(
            workbench.read(cx).last_notice(),
            Some((gmark_plugin_sdk::NoticeLevel::Warning, _))
        ));
    });
    assert!(!dir.path().join("stale-selection.png").exists());

    // 活动 IME 组合期间完成：不得写入旧块，组合状态保持不变。
    vcx.update(|window, cx| {
        first.update(cx, |blk, _| {
            blk.selected_range = 0..0;
            blk.selection_reversed = false;
        });
        let first_focus = first.read(cx).focus_handle.clone();
        first_focus.focus(window, cx);
        first.update(cx, |blk, cx| {
            blk.composition_started(window, cx);
            cx.emit(BlockEvent::RequestPasteImage {
                leading: InlineTextTree::plain(""),
                source: PastedImageSource::LocalPath(stale_ime_src.clone()),
                trailing: InlineTextTree::plain(""),
            });
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert_eq!(first.read(cx).record.title.visible_text(), "First");
        assert!(first.read(cx).has_ime_composition());
        assert!(matches!(
            workbench.read(cx).last_notice(),
            Some((gmark_plugin_sdk::NoticeLevel::Warning, _))
        ));
        first.update(cx, |blk, cx| {
            blk.composition_ended(gpui::CompositionEnd::Cancelled, window, cx);
        });
    });
    assert!(!dir.path().join("stale-ime.png").exists());
}

#[gpui::test]
fn consecutive_image_pastes_do_not_drop_second_request_or_mutate_old_block(
    cx: &mut TestAppContext,
) {
    let ext_dir = TempDir::new().expect("external dir");
    let first_src = ext_dir.path().join("first.png");
    let second_src = ext_dir.path().join("second.png");
    std::fs::write(&first_src, b"first-png").expect("write first image");
    std::fs::write(&second_src, b"second-png").expect("write second image");
    let (dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("two-images.md", "First\n\nSecond", cx);
    vcx.update(|_window, cx| {
        MarkdownEditorSettings::set_image_paste_behavior(
            ResourceInsertBehavior::CopyToDocumentFolder,
            cx,
        );
    });
    let blocks = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    let first = blocks[0].clone();
    let second = blocks[1].clone();
    vcx.update(|window, cx| {
        first.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestPasteImage {
                leading: InlineTextTree::plain(""),
                source: PastedImageSource::LocalPath(first_src.clone()),
                trailing: InlineTextTree::plain(""),
            });
        });
        // 首张尚在后台保存时切到第二块并发出第二次粘贴请求。
        second.update(cx, |_, cx| cx.emit(BlockEvent::SelectionChanged));
        let second_focus = second.read(cx).focus_handle.clone();
        second_focus.focus(window, cx);
        second.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestPasteImage {
                leading: InlineTextTree::plain(""),
                source: PastedImageSource::LocalPath(second_src.clone()),
                trailing: InlineTextTree::plain(""),
            });
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![second.png](./second.png)"),
            "second image paste was dropped by stale global revision: {md}"
        );
        assert!(
            !md.contains("first.png"),
            "stale first paste must not mutate the old block: {md}"
        );
        assert!(matches!(
            workbench.read(cx).last_notice(),
            Some((gmark_plugin_sdk::NoticeLevel::Warning, _))
        ));
    });
    assert!(!dir.path().join("first.png").exists());
    assert!(dir.path().join("second.png").is_file());
}

#[gpui::test]
fn smart_context_paste_wraps_selected_text_with_url_label(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench("smart-url.md", "Label", cx);
    let block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.selected_range = 0..5;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
        cx.write_to_clipboard(ClipboardItem::new_string(
            "https://example.com/pic.png".to_owned(),
        ));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("[Label](https://example.com/pic.png)"),
            "selected text must become the URL label: {md}"
        );
    });
}

#[gpui::test]
fn smart_context_paste_converts_tsv_to_native_table(cx: &mut TestAppContext) {
    let (_table_dir, table_workbench, table_view, table_vcx) =
        open_markdown_in_workbench("smart-table.md", "", cx);
    table_vcx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\nAlice\t30".to_owned()));
        table_workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    table_vcx.run_until_parked();
    table_vcx.read(|cx| {
        let md = table_view.read(cx).markdown_source_snapshot(cx);
        assert!(md.contains("| Name | Age |"), "TSV header missing: {md}");
        assert!(md.contains("| Alice | 30 |"), "TSV row missing: {md}");
        assert!(
            table_view
                .read(cx)
                .tree()
                .visible_blocks()
                .iter()
                .any(|block| block.entity.read(cx).kind() == BlockKind::Table),
            "TSV paste must materialize a native table block"
        );
    });
    table_vcx.update(|window, cx| {
        table_workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    table_vcx.run_until_parked();
    table_vcx.read(|cx| {
        let md = table_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.trim().is_empty(),
            "one undo must revert the whole smart table paste: {md}"
        );
    });
}

#[gpui::test]
fn smart_context_paste_preserves_affix_text_around_structured_table(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("smart-affix.md", "Before Target After", cx);
    let block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            blk.selected_range = 7..13;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    vcx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\nAlice\t30".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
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
        let md = view.markdown_source_snapshot(cx);
        assert!(md.contains("Before"), "prefix text must be preserved: {md}");
        assert!(md.contains("| Name | Age |"), "table header missing: {md}");
        assert!(md.contains("| Alice | 30 |"), "table row missing: {md}");
        assert!(md.contains("After"), "suffix text must be preserved: {md}");
        assert!(
            !md.contains("Target"),
            "selected text must be replaced: {md}"
        );
        assert!(
            view.tree()
                .visible_blocks()
                .iter()
                .any(|item| item.entity.read(cx).kind() == BlockKind::Table),
            "structured paste must still materialize a native table"
        );
    });
}

#[gpui::test]
fn smart_context_paste_replaces_cross_block_selection_with_native_table(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("smart-cross.md", "First\n\nSecond", cx);
    vcx.update(|window, cx| {
        let (first_id, last_id, last_len) = {
            let view = md_view.read(cx);
            let visible = view.tree().visible_blocks();
            let first = visible.first().expect("first block").entity.entity_id();
            let last_block = visible.last().expect("last block").entity.clone();
            let last_len = last_block.read(cx).display_text().len();
            (first, last_block.entity_id(), last_len)
        };
        md_view.update(cx, |view, cx| {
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
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\nAlice\t30".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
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
        let md = view.markdown_source_snapshot(cx);
        assert!(
            md.contains("| Name | Age |"),
            "cross TSV header missing: {md}"
        );
        assert!(md.contains("| Alice | 30 |"), "cross TSV row missing: {md}");
        assert!(
            !md.contains("First"),
            "cross-block prefix must be replaced: {md}"
        );
        assert!(
            !md.contains("Second"),
            "cross-block suffix must be replaced: {md}"
        );
        assert!(
            view.tree()
                .visible_blocks()
                .iter()
                .any(|block| block.entity.read(cx).kind() == BlockKind::Table),
            "cross-block TSV paste must materialize a native table block"
        );
    });
}

#[gpui::test]
fn smart_context_paste_replaces_cross_block_selection_with_clipboard_image(
    cx: &mut TestAppContext,
) {
    let (dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("smart-cross-image.md", "First\n\nSecond", cx);
    vcx.update(|window, cx| {
        let (first_id, last_id, last_len) = {
            let view = md_view.read(cx);
            let visible = view.tree().visible_blocks();
            let first = visible.first().expect("first block").entity.entity_id();
            let last_block = visible.last().expect("last block").entity.clone();
            let last_len = last_block.read(cx).display_text().len();
            (first, last_block.entity_id(), last_len)
        };
        md_view.update(cx, |view, cx| {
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
        MarkdownEditorSettings::set_image_paste_behavior(
            ResourceInsertBehavior::CopyToDocumentFolder,
            cx,
        );
        let item = ClipboardItem {
            entries: vec![gpui::ClipboardEntry::Image(Image::from_bytes(
                ImageFormat::Png,
                b"cross-block-png".to_vec(),
            ))],
        };
        cx.write_to_clipboard(item);
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![image]"),
            "cross-block image link missing: {md}"
        );
        assert!(
            !md.contains("First"),
            "cross-block prefix must be replaced: {md}"
        );
        assert!(
            !md.contains("Second"),
            "cross-block suffix must be replaced: {md}"
        );
    });
    assert!(dir.path().join("pasted-image.png").is_file());
}

#[gpui::test]
fn cross_block_plain_replacement_removes_folded_hidden_roots_without_reordering(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "folded-plain.md",
        "Before\n\n# Folded\n\nhidden one\n\nhidden two\n\n# Tail\n\nafter",
        cx,
    );
    vcx.update(|window, cx| {
        let (fold_key, before_id, before_len, tail_id) = {
            let view = md_view.read(cx);
            let blocks = view.tree().visible_blocks();
            let fold_key = blocks[1]
                .entity
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .expect("folded heading key")
                .to_string();
            (
                fold_key,
                blocks[0].entity.entity_id(),
                blocks[0].entity.read(cx).selectable_clean_text().len(),
                blocks[4].entity.entity_id(),
            )
        };
        md_view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&fold_key, true, cx));
        });
        md_view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: before_id,
                    anchor_offset: before_len,
                    head_block: tail_id,
                    head_offset: 0,
                }),
                cx,
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("X".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert_eq!(md.trim(), "BeforeXTail\n\nafter", "source={md}");
        assert!(!md.contains("hidden one"));
        assert!(!md.contains("hidden two"));
        assert_eq!(md_view.read(cx).tree().visible_blocks().len(), 2);
    });
}

#[gpui::test]
fn cross_block_structured_paste_removes_folded_hidden_roots_without_reordering(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "folded-structured.md",
        "Before\n\n# Folded\n\nhidden one\n\nhidden two\n\n# Tail\n\nafter",
        cx,
    );
    vcx.update(|window, cx| {
        let (fold_key, before_id, before_len, tail_id) = {
            let view = md_view.read(cx);
            let blocks = view.tree().visible_blocks();
            let fold_key = blocks[1]
                .entity
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .expect("folded heading key")
                .to_string();
            (
                fold_key,
                blocks[0].entity.entity_id(),
                blocks[0].entity.read(cx).selectable_clean_text().len(),
                blocks[4].entity.entity_id(),
            )
        };
        md_view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&fold_key, true, cx));
        });
        md_view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: before_id,
                    anchor_offset: before_len,
                    head_block: tail_id,
                    head_offset: 0,
                }),
                cx,
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\nAlice\t30".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(!md.contains("hidden one"), "source={md}");
        assert!(!md.contains("hidden two"), "source={md}");
        assert!(!md.contains("Folded"), "source={md}");
        let before = md.find("Before").expect("prefix preserved");
        let table = md.find("| Name | Age |").expect("table inserted");
        let tail = md.find("Tail").expect("suffix preserved");
        let after = md.find("after").expect("following block preserved");
        assert!(
            before < table && table < tail && tail < after,
            "unexpected order: {md}"
        );
        assert!(md.contains("| Alice | 30 |"));
    });
}

#[gpui::test]
fn editor_font_family_and_spell_check_preferences_apply_and_clear_cleanly(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "spell.md",
        "Ths is a mispelled sentnce for spellchecking.",
        cx,
    );

    // 1. 字体族配置读取与默认回落。
    vcx.update(|_window, cx| {
        assert_eq!(MarkdownEditorSettings::editor_font_family(cx), None);
        let next = EditorSettingsState {
            editor_font_family: "LXGW WenKai".to_owned(),
            spell_check: false,
            ..EditorSettingsState::default()
        };
        MarkdownEditorSettings::set(next, cx);
        assert_eq!(
            MarkdownEditorSettings::editor_font_family(cx).as_deref(),
            Some("LXGW WenKai")
        );
    });
    vcx.run_until_parked();

    // 2. spell_check = false 时拼写诊断保持为空。
    vcx.background_executor
        .advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let block = md_view.read(cx).tree().visible_blocks()[0].entity.read(cx);
        assert!(
            block.spelling_diagnostics.is_empty(),
            "spell_check disabled must not produce diagnostics"
        );
    });

    // 3. 开启 spell_check = true 并刷新，经防抖后写入拼写错误区间。
    vcx.update(|_window, cx| {
        let mut next = MarkdownEditorSettings::current(cx);
        next.spell_check = true;
        MarkdownEditorSettings::set(next, cx);
        md_view.update(cx, |view, cx| view.refresh_spellcheck(cx));
    });
    vcx.background_executor
        .advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let block = md_view.read(cx).tree().visible_blocks()[0].entity.read(cx);
        assert!(
            !block.spelling_diagnostics.is_empty(),
            "spell_check enabled must populate Harper spelling diagnostics"
        );
        let display = block.display_text();
        for diag in block.spelling_diagnostics.iter() {
            assert!(display.is_char_boundary(diag.range.start));
            assert!(display.is_char_boundary(diag.range.end));
        }
    });

    // 4. 关闭 spell_check = false 并在渲染帧生效后立即清空全部拼写标记。
    vcx.update(|window, cx| {
        let mut next = MarkdownEditorSettings::current(cx);
        next.spell_check = false;
        next.editor_font_family.clear();
        MarkdownEditorSettings::set(next, cx);
        workbench.update(cx, |_, cx| cx.notify());
        window.refresh();
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(MarkdownEditorSettings::editor_font_family(cx), None);
        let block = md_view.read(cx).tree().visible_blocks()[0].entity.read(cx);
        assert!(
            block.spelling_diagnostics.is_empty(),
            "disabling spell_check must clear existing spelling diagnostics"
        );
    });
}

#[gpui::test]
fn selection_toolbar_receives_rendered_column_viewport_and_body_context_menu_executes(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "menu.md",
        "# Title\n\nHello **BoldWord** world\n\n| A | B |\n| --- | --- |\n| 1 | 2 |",
        cx,
    );

    // 1. 渲染两帧使 rendered_scroll_handle.bounds() 注入全部可见块。
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        md_view.update(cx, |_, cx| cx.notify());
        window.refresh();
    });
    vcx.run_until_parked();

    let live_viewport = vcx.read(|cx| {
        md_view.read(cx).tree().visible_blocks()[0]
            .entity
            .read(cx)
            .selection_toolbar_viewport
    });
    let live_bounds = live_viewport.expect("Live blocks must receive selection_toolbar_viewport");
    assert!(f32::from(live_bounds.size.width) > 100.0);
    assert!(f32::from(live_bounds.size.height) > 100.0);

    // 2. 切到 Split 模式：右侧渲染列视口窄于整窗且起点右移。
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("split".to_owned()),
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        md_view.update(cx, |_, cx| cx.notify());
        window.refresh();
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let split_vp = md_view.read(cx).tree().visible_blocks()[0]
            .entity
            .read(cx)
            .selection_toolbar_viewport
            .expect("Split rendered blocks must receive column viewport bounds");
        assert!(
            f32::from(split_vp.size.width) < f32::from(live_bounds.size.width),
            "Split rendered column viewport must be narrower than full Live column"
        );
    });

    // 3. 切回 Live 模式并验证本地化正文右键菜单项、右键触发及命令执行闭环。
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("live".to_owned()),
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    let zh_items = build_editor_context_menu_items(false, true, true);
    assert!(
        zh_items
            .iter()
            .any(|e| e.label.as_ref() == "剪切" && !e.disabled)
    );
    assert!(
        zh_items
            .iter()
            .any(|e| e.label.as_ref() == "复制为 Markdown")
    );
    let ro_items = build_editor_context_menu_items(true, false, false);
    assert!(
        ro_items
            .iter()
            .any(|e| e.label.as_ref() == "Cut" && e.disabled)
    );
    assert!(
        ro_items
            .iter()
            .any(|e| e.label.as_ref() == "Copy" && e.disabled)
    );

    // 右键点击渲染区触发 OverlayStack ContextMenu。
    let click_pos = point(
        live_bounds.origin.x + px(80.0),
        live_bounds.origin.y + px(80.0),
    );
    vcx.simulate_mouse_down(click_pos, MouseButton::Right, Modifiers::none());
    vcx.run_until_parked();
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => {
            assert!(
                menu.items.len() >= 10,
                "body context menu must include full edit/format/insert items"
            );
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "markdown-ctx-copy-markdown")
            );
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "markdown-ctx-insert-resource")
            );
        }
        other => panic!("expected body context menu in OverlayStack, got: {other:?}"),
    });

    // 选中 "BoldWord" 并执行 "复制为 Markdown" -> 剪贴板应保留 **BoldWord**。
    let para_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|_window, cx| {
        para_block.update(cx, |blk, cx| {
            // "Hello BoldWord world" 中 "BoldWord" 位于 6..14。
            blk.selected_range = 6..14;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:copy_markdown".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        let clip = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("clipboard text after copy_markdown");
        assert_eq!(clip, "**BoldWord**");
    });

    // 执行上下文剪切与粘贴。
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:cut".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Replaced".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("Replaced"),
            "context paste must update document: {md}"
        );
    });

    // 表格轴右键仍走独立表格轴菜单，与正文右键互不冲突。
    let table_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[2].entity.clone());
    vcx.update(|_window, cx| {
        table_block.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                kind: TableAxisKind::Column,
                index: 0,
                position: point(px(120.0), px(160.0)),
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => {
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "table-col-align-center")
            );
        }
        other => panic!("expected table axis context menu, got: {other:?}"),
    });
}
