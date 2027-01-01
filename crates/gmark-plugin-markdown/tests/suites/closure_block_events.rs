// @author kongweiguang

//! End-to-end regression testing for Markdown (Part 2): Core `BlockEvent` wiring (merging, navigation, indent/undo indent/degrade, drag and reflow, multi-line/picture pasting, cross-block selection replacement, link anchor points).

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockDropPlacement, BlockEvent, BlockKind, CrossBlockSelection, EditingCommandId,
    InlineTextTree, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, PastedImageSource, SharedMarkdownViewState, SharedRenderAssetManager,
    UndoCaptureKind,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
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
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    gpui::Entity<Workbench>,
    gpui::Entity<MarkdownView>,
    &'a mut gpui::VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("doc.md");
    std::fs::write(&md_path, content).expect("write md");

    cx.update(init_globals);
    let (workbench, vcx) = cx.add_window_view(move |_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let opts = MarkdownOpenOptions {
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
    (dir, workbench, md_view, vcx)
}

/// Core `BlockEvent` features: merging, navigating up and down, adjusting the indent of selections, reflowing, dragging and reflowing, pasting multiple lines/pictures, editing commands for slashes, and replacing selections with anchors.
#[gpui::test]
fn core_block_events_are_wired_end_to_end(cx: &mut TestAppContext) {
    let (dir, _wb, md_view, vcx) =
        open_md_in_workbench("# Intro\n\n- Item A\n- Item B\n\nAlpha\n\nBeta\n", cx);

    // 1. Indentation -> Degrade sub-paragraphs -> Reverse indentation.
    let item_b = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).display_text() == "Item B")
            .expect("Item B")
            .entity
            .clone()
    });
    vcx.update(|_, cx| item_b.update(cx, |_, cx| cx.emit(BlockEvent::RequestIndent)));
    vcx.read(|cx| {
        assert!(
            md_view
                .read(cx)
                .tree()
                .find_block_location(item_b.entity_id())
                .expect("loc")
                .parent
                .is_some(),
            "RequestIndent must nest Item B under Item A"
        );
    });
    vcx.update(|_, cx| {
        item_b.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestDowngradeNestedListItemToChildParagraph);
        });
    });
    vcx.read(|cx| assert_eq!(item_b.read(cx).kind(), BlockKind::Paragraph));

    vcx.update(|_, cx| item_b.update(cx, |_, cx| cx.emit(BlockEvent::RequestOutdent)));
    vcx.read(|cx| {
        assert!(
            md_view
                .read(cx)
                .tree()
                .find_block_location(item_b.entity_id())
                .expect("loc")
                .parent
                .is_none(),
            "RequestOutdent must lift block back to root"
        );
    });

    // 2. RequestFocusPrev / RequestBlockDown / RequestMoveBlock / RequestMergeIntoPrev。
    let (alpha, beta) = vcx.read(|cx| {
        let visible = md_view.read(cx).tree().visible_blocks();
        let a = visible
            .iter()
            .find(|v| v.entity.read(cx).display_text() == "Alpha")
            .expect("Alpha")
            .entity
            .clone();
        let b = visible
            .iter()
            .find(|v| v.entity.read(cx).display_text() == "Beta")
            .expect("Beta")
            .entity
            .clone();
        (a, b)
    });

    vcx.update(|_, cx| {
        beta.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestFocusPrev { preferred_x: None });
        });
    });
    vcx.read(|cx| assert_eq!(md_view.read(cx).active_block_id(), Some(alpha.entity_id())));

    vcx.update(|_, cx| alpha.update(cx, |_, cx| cx.emit(BlockEvent::RequestBlockDown)));
    vcx.read(|cx| assert_eq!(md_view.read(cx).active_block_id(), Some(beta.entity_id())));

    vcx.update(|_, cx| {
        alpha.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestMoveBlock {
                source: beta.entity_id(),
                placement: BlockDropPlacement::Before,
            });
        });
    });
    vcx.update(|_, cx| {
        alpha.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestMergeIntoPrev {
                content: InlineTextTree::plain(" Alpha"),
            });
        });
    });
    vcx.read(|cx| {
        assert!(
            md_view.read(cx).document().text().contains("Beta Alpha"),
            "merge into prev must combine text: {}",
            md_view.read(cx).document().text()
        );
    });

    // 3. RequestPasteMultiline / RequestOpenLink(#intro) / RequestPasteImage / RequestReplaceCrossBlockSelection。
    vcx.update(|_, cx| {
        beta.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestPasteMultiline {
                leading: InlineTextTree::plain("Start "),
                lines: vec!["L1".to_owned(), "L2".to_owned()],
                trailing: InlineTextTree::plain(" End"),
                split_physical_lines: true,
            });
        });
    });
    vcx.read(|cx| {
        let after_paste = md_view.read(cx).document().text();
        assert!(after_paste.contains("Start L1"));
        assert!(after_paste.contains("L2 End"));
    });

    vcx.update(|_, cx| {
        beta.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: "#intro".to_owned(),
                open_target: "#intro".to_owned(),
            });
        });
    });
    vcx.read(|cx| {
        let heading_id = md_view.read(cx).tree().visible_blocks()[0]
            .entity
            .entity_id();
        assert_eq!(md_view.read(cx).active_block_id(), Some(heading_id));
    });

    let png_path = dir.path().join("pic.png");
    std::fs::write(&png_path, [0x89, b'P', b'N', b'G']).expect("write png");
    vcx.update(|_, cx| {
        beta.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestPasteImage {
                leading: InlineTextTree::plain(""),
                source: PastedImageSource::LocalPath(png_path.clone()),
                trailing: InlineTextTree::plain(""),
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| assert!(md_view.read(cx).document().text().contains("![pic.png]")));

    let first_block = vcx.update(|_, cx| {
        let visible = md_view.read(cx).tree().visible_blocks().to_vec();
        let first_id = visible.first().expect("first").entity.entity_id();
        let last_id = visible.last().expect("last").entity.entity_id();
        let last_len = visible
            .last()
            .expect("last")
            .entity
            .read(cx)
            .display_text()
            .len();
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
        assert!(md_view.read(cx).selected_markdown_snapshot(cx).is_some());
        visible[0].entity.clone()
    });
    vcx.update(|_, cx| {
        first_block.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestReplaceCrossBlockSelection {
                text: "ReplacedAll".to_owned(),
                selected_range_relative: None,
                mark_inserted_text: false,
                undo_kind: UndoCaptureKind::NonCoalescible,
            });
        });
    });
    vcx.read(|cx| assert!(md_view.read(cx).document().text().contains("ReplacedAll")));

    // 4. RequestEditingCommand (DuplicateBlock / CalloutNote) affects the behavior of Callout/Quote elements. This also impacts any breaks that are applied to these elements.
    let (blk, before_count) = vcx.read(|cx| {
        let vis = md_view.read(cx).tree().visible_blocks();
        (vis[0].entity.clone(), vis.len())
    });
    vcx.update(|_, cx| {
        blk.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestEditingCommand {
                command: EditingCommandId::DuplicateBlock,
            });
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            md_view.read(cx).tree().visible_blocks().len(),
            before_count + 1
        );
    });
    vcx.update(|_, cx| {
        blk.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestEditingCommand {
                command: EditingCommandId::CalloutNote,
            });
        });
    });
    vcx.update(|_, cx| blk.update(cx, |_, cx| cx.emit(BlockEvent::RequestEnterCalloutBody)));
    vcx.read(|cx| assert!(!blk.read(cx).children.is_empty()));
    vcx.update(|_, cx| blk.update(cx, |_, cx| cx.emit(BlockEvent::RequestCalloutBreak)));
    vcx.update(|_, cx| blk.update(cx, |_, cx| cx.emit(BlockEvent::RequestQuoteBreak)));
}

#[gpui::test]
fn dropped_image_custom_command_inserts_relative_markdown_and_respects_preview_readonly(
    cx: &mut TestAppContext,
) {
    let (dir, workbench, md_view, vcx) = open_md_in_workbench("# Drop Target\n\nIntro", cx);
    let external_dir = TempDir::new().expect("external image dir");
    let external_img = external_dir.path().join("diagram.png");
    std::fs::write(&external_img, b"fake-png-bytes").expect("write external image");

    // 1. For end-to-end processing, use Workbench::handle_external_drop to dispatch the command markdown:insert_dropped_image:<path>.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_external_drop(vec![external_img.clone()], window, cx);
        });
    });
    vcx.read(|cx| {
        let source = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            source.contains("![diagram.png](./assets/diagram.png)"),
            "dropped external image must be copied and inserted as relative markdown: {source}"
        );
        assert!(
            dir.path().join("assets").join("diagram.png").is_file(),
            "external dropped image should be materialized into assets/"
        );
    });

    // 2. Image paths that are located in the assets directory and contain spaces: Simply reuse these paths, and use the CommonMark style for escaping any spaces in the path.
    let spaced_img = dir.path().join("assets").join("my shot.png");
    std::fs::write(&spaced_img, b"fake-spaced-png").expect("write spaced image");
    let spaced_result = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(
                DocumentCommand::Custom(format!(
                    "markdown:insert_dropped_image:{}",
                    spaced_img.display()
                )),
                window,
                cx,
            )
        })
    });
    assert!(matches!(spaced_result, CommandDispatchResult::Handled));
    vcx.read(|cx| {
        let source = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            source.contains("![my shot.png](<./assets/my shot.png>)"),
            "spaced asset path must use angle-bracket escaping: {source}"
        );
    });

    // 3. In read-only Preview mode, insertion is rejected and the item is marked as "Ignored". The source code remains unchanged.
    let before_readonly = vcx.read(|cx| md_view.read(cx).markdown_source_snapshot(cx));
    let preview_result = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            );
            wb.dispatch_document_command(
                DocumentCommand::Custom(format!(
                    "markdown:insert_dropped_image:{}",
                    external_img.display()
                )),
                window,
                cx,
            )
        })
    });
    assert!(matches!(preview_result, CommandDispatchResult::Ignored));
    vcx.read(|cx| {
        assert_eq!(
            md_view.read(cx).markdown_source_snapshot(cx),
            before_readonly
        );
    });
}
