// @author kongweiguang

//! Wave B Markdown regression tests (group 2):
//! - 4 `image_paste_behavior` write-to-disk strategies (local paths and clipboard images);
//! - live consumption and close-down cleanup of the `editor_font_family` and `spell_check` preferences;
//! - selection floating toolbar viewport-boundary injection (Live and Split);
//! - body right-click context menu (localization, read-only/no-selection disabled states, command loop closure, and zero conflict with table-axis right-click).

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

    // 1. None: do not copy files into the document directory.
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

    // 2. CopyToDocumentFolder: copy into the document's sibling directory.
    emit_local_paste(ResourceInsertBehavior::CopyToDocumentFolder, &src_doc, vcx);
    assert!(dir.path().join("doc.png").is_file());
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![doc.png](./doc.png)"),
            "CopyToDocumentFolder mismatch: {md}"
        );
    });

    // 3. CopyToAssetsFolder: copy into the assets/ directory.
    emit_local_paste(ResourceInsertBehavior::CopyToAssetsFolder, &src_assets, vcx);
    assert!(dir.path().join("assets").join("assets.png").is_file());
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![assets.png](./assets/assets.png)"),
            "CopyToAssetsFolder mismatch: {md}"
        );
    });

    // 4. CopyToNamedAssetsFolder: copy into the notes.assets/ directory (including clipboard image verification).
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

    // Completion after focus moved to another block: the stale image task must not rewrite the first block nor steal focus back.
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

    // Target selection changed during the wait: reject the stale content and clean up the temporary file.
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

    // Completion during an active IME composition: must not write into the old block, and composition state stays unchanged.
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
        // While the first image is still being saved in the background, switch to the second block and issue a second paste request.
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

#[path = "waveb_prefs_viewport_and_menu/interactions.rs"]
mod interactions;
