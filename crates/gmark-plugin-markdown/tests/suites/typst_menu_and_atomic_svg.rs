// @author kongweiguang

//! Regression tests for the Markdown export menu Typst entries and atomic Mermaid SVG write-to-disk.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockEvent, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MermaidSvgExportRequest, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_plugin_sdk::DocumentMenuEntry;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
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

fn find_export_submenu(items: &[DocumentMenuEntry]) -> &[DocumentMenuEntry] {
    items
        .iter()
        .find_map(|entry| match entry {
            DocumentMenuEntry::Submenu { id, items, .. } if id.as_ref() == "menu.format.export" => {
                Some(items.as_slice())
            }
            _ => None,
        })
        .expect("menu.format.export submenu")
}

#[gpui::test]
fn markdown_export_menu_includes_localized_typst_entry(cx: &mut TestAppContext) {
    let (_dir, _workbench, md_view, vcx) = open_markdown_in_workbench("paper.md", "# Title", cx);

    // 1. en-US locale
    vcx.update(|_window, cx| {
        cx.set_global(I18nManager::new_with_language_id("en-US"));
    });
    vcx.read(|cx| {
        let menu = md_view.read(cx).document_menu_contribution(cx);
        let export_items = find_export_submenu(&menu.items);
        assert_eq!(export_items.len(), 4);
        let typst_entry = export_items.iter().find_map(|entry| match entry {
            DocumentMenuEntry::Action {
                id,
                label,
                command,
                disabled,
                ..
            } if id.as_ref() == "menu.format.export.typst" => {
                Some((label.as_ref().to_owned(), command.clone(), *disabled))
            }
            _ => None,
        });
        assert_eq!(
            typst_entry,
            Some((
                "Export Typst (.typ)".to_owned(),
                DocumentCommand::ExportTypst,
                false
            ))
        );
    });

    // 2. zh-CN locale
    vcx.update(|_window, cx| {
        cx.set_global(I18nManager::new_with_language_id("zh-CN"));
    });
    vcx.read(|cx| {
        let menu = md_view.read(cx).document_menu_contribution(cx);
        let export_items = find_export_submenu(&menu.items);
        let typst_label = export_items.iter().find_map(|entry| match entry {
            DocumentMenuEntry::Action {
                id,
                label,
                command,
                disabled,
                ..
            } if id.as_ref() == "menu.format.export.typst" => {
                assert_eq!(*command, DocumentCommand::ExportTypst);
                assert!(!*disabled);
                Some(label.as_ref().to_owned())
            }
            _ => None,
        });
        assert_eq!(typst_label.as_deref(), Some("导出 Typst (.typ)"));
    });
}

#[gpui::test]
fn mermaid_svg_export_writes_atomically_and_leaves_no_orphan_temp_files(cx: &mut TestAppContext) {
    let (dir, workbench, md_view, vcx) = open_markdown_in_workbench("chart.md", "Hello", cx);
    let blk = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());

    let first_svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\"/></svg>";
    let second_svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"8\"/></svg>";

    let export_dir = dir.path().join("exports").join("nested");
    let target_file = export_dir.join("diagram.svg");

    // 1. Trigger RequestExportMermaidSvg to cache SVG, then export into a new nested path.
    vcx.update(|window, cx| {
        let handle = window.window_handle();
        blk.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestExportMermaidSvg(
                MermaidSvgExportRequest {
                    svg: first_svg.to_owned(),
                    window: handle,
                },
            ));
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let result = workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(
                DocumentCommand::Custom(format!(
                    "document:export_mermaid_svg:{}",
                    target_file.display()
                )),
                window,
                cx,
            )
        });
        assert_eq!(result, CommandDispatchResult::Handled);
    });

    assert_eq!(
        std::fs::read_to_string(&target_file).expect("read exported svg"),
        first_svg
    );
    let entries_after_create: Vec<_> = std::fs::read_dir(&export_dir)
        .expect("read export_dir")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(
        entries_after_create.len(),
        1,
        "no leftover temp files expected after create"
    );

    // 2. Overwrite existing target atomically with updated SVG content.
    vcx.update(|window, cx| {
        let handle = window.window_handle();
        blk.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestExportMermaidSvg(
                MermaidSvgExportRequest {
                    svg: second_svg.to_owned(),
                    window: handle,
                },
            ));
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let result = workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(
                DocumentCommand::Custom(format!(
                    "document:export_mermaid_svg:{}",
                    target_file.display()
                )),
                window,
                cx,
            )
        });
        assert_eq!(result, CommandDispatchResult::Handled);
    });
    assert_eq!(
        std::fs::read_to_string(&target_file).expect("read overwritten svg"),
        second_svg
    );
    let entries_after_overwrite: Vec<_> = std::fs::read_dir(&export_dir)
        .expect("read export_dir")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(
        entries_after_overwrite.len(),
        1,
        "no leftover temp files expected after atomic replace"
    );

    // 3. Failing persist (target is an existing directory) returns Ignored and cleans up temp file.
    let dir_target = export_dir.join("occupied_dir");
    std::fs::create_dir_all(&dir_target).expect("create occupied dir");
    vcx.update(|window, cx| {
        let result = workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(
                DocumentCommand::Custom(format!(
                    "document:export_mermaid_svg:{}",
                    dir_target.display()
                )),
                window,
                cx,
            )
        });
        assert_eq!(result, CommandDispatchResult::Ignored);
    });
    let entries_after_fail: Vec<_> = std::fs::read_dir(&export_dir)
        .expect("read export_dir")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(
        entries_after_fail.len(),
        2,
        "failed atomic persist must clean up sibling temp file"
    );
}
