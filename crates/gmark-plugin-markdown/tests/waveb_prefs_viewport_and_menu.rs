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
    BlockEvent, InlineTextTree, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, PastedImageSource, SharedMarkdownViewState, SharedRenderAssetManager,
    TableAxisKind, build_editor_context_menu_items,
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
    App, ClipboardItem, Entity, Image, ImageFormat, Modifiers, MouseButton, TestAppContext,
    VisualTestContext, point, px,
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
