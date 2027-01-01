// @author kongweiguang

//! Regression testing for Markdown outline navigation and Go-To-Line real viewport scrolling.
//!
//! Overwrite the jump paths of `outline:jump:`, `workspace:outline_jump:` and
//! `workspace:jump_line:` in the four modes: `Live` / `Preview` / `Split` / `Source`. Assert
//! directly:
//! - The render column `rendered_scroll_handle.offset().y` actually scrolls down, and the target heading appears in the visible viewport;
//! - The fold and empty paragraphs of the callout group do not affect the positioning of the visible render index.
//! - Source line `source_scroll_handle.logical_scroll_top_index()` is synchronously scrolled to the target source line.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::workspace::build_outline_jump_command;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PluginFactoryRegistry, Workbench,
};
use gpui::{App, Entity, TestAppContext, VisualTestContext, px, size};
use tempfile::TempDir;

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn build_long_markdown_fixture() -> String {
    let mut lines = vec![
        "# GMark 渲染能力总览".to_owned(),
        String::new(),
        "> [!NOTE] 提示块".to_owned(),
        "> 多行提示块会把多个块归并进单一顶层 Callout 行，用于验证渲染行索引与块索引分离。"
            .to_owned(),
        String::new(),
    ];
    for section in 1..=5 {
        lines.push(format!("## {section}. 第 {section} 节正文内容"));
        lines.push(String::new());
        for p in 1..=8 {
            lines.push(format!(
                "这是第 {section} 节的第 {p} 段较长示例正文，用来撑开文档总高度使后续标题完全落在首屏视口之外。"
            ));
            lines.push(String::new());
        }
    }
    lines.push("## 6. 代码、公式与图表".to_owned());
    lines.push(String::new());
    lines.push("```rust".to_owned());
    lines.push("fn target_marker() -> usize { 42 }".to_owned());
    lines.push("```".to_owned());
    lines.push(String::new());
    for tail in 1..=10 {
        lines.push(format!(
            "尾声补充段落 {tail}，确保第 6 节之后仍有充足可滚内容。"
        ));
        lines.push(String::new());
    }
    lines.join("\n")
}

fn open_long_markdown(
    cx: &mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    VisualTestContext,
) {
    cx.update(init_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("outline_scroll.md");
    std::fs::write(&path, build_long_markdown_fixture()).expect("write long md");

    let handle = cx.open_window(size(px(1000.0), px(520.0)), |_window, cx| {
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
            .expect("register markdown factory");
        Workbench::with_factories(Arc::new(registry), cx)
    });
    let workbench = handle.entity(cx).expect("workbench entity");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);

    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open long markdown");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("markdown view")
        })
    });
    render_frames(&mut vcx, &md_view, 2);
    (dir, workbench, md_view, vcx)
}

fn render_frames(vcx: &mut VisualTestContext, md_view: &Entity<MarkdownView>, frames: usize) {
    for _ in 0..frames {
        vcx.update(|window, cx| {
            md_view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

#[gpui::test]
fn outline_jump_and_jump_line_scroll_viewport_across_live_preview_split_and_source(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, md_view, mut vcx) = open_long_markdown(cx);
    let vcx = &mut vcx;

    // Confirm that the initial position is at the top of the document, and that the rendered scroll container directly tracks all top-level document rows (rather than individual wrapper divs).
    let (first_entry, target_entry) = vcx.read(|cx| {
        let view = md_view.read(cx);
        assert!(
            f32::from(view.rendered_scroll_handle().offset().y).abs() < 0.5,
            "initial rendered scroll offset should be at top"
        );
        assert!(
            view.rendered_virtual_row_count() > 20 && !view.visible_root_ids().is_empty(),
            "virtual row plan and stable visible root ids must be available after first paint"
        );
        let outline = view.outline_contribution(cx);
        let first = outline.entries.first().expect("first heading").clone();
        let target = outline
            .entries
            .iter()
            .find(|e| e.title.as_ref().contains("6. 代码、公式与图表"))
            .expect("section 6 heading")
            .clone();
        assert!(
            target.source_line > 80,
            "section 6 must be far down the document"
        );
        (first, target)
    });

    // 1. In Live mode: Use the standard outline:jump command to jump to section 6. Ensure that rendered_scroll_handle indicates real scrolling, and the heading appears in the viewport.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(build_outline_jump_command(&target_entry), window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        let scroll_y = f32::from(view.rendered_scroll_handle().offset().y);
        assert!(
            scroll_y < -200.0,
            "Live outline jump must scroll rendered viewport down, got offset.y={scroll_y}"
        );
        let viewport = view.rendered_viewport_bounds();
        let active_id = view.active_block_id().expect("active heading block");
        let heading_bounds = view
            .tree()
            .block_entity_by_id(active_id)
            .and_then(|blk| blk.read(cx).last_bounds)
            .expect("target heading must have painted bounds");
        assert!(
            heading_bounds.top() >= viewport.top() - px(4.0)
                && heading_bounds.bottom() <= viewport.bottom() + px(4.0),
            "target heading bounds {heading_bounds:?} must be visible within viewport {viewport:?}"
        );
        assert_eq!(
            view.outline_contribution(cx).active_entry_id.as_ref(),
            Some(&target_entry.id)
        );
    });

    // Jump back to the first heading and return to the top (keep the top padding, offset.y == 0).
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(build_outline_jump_command(&first_entry), window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.read(|cx| {
        let scroll_y = f32::from(md_view.read(cx).rendered_scroll_handle().offset().y);
        assert!(
            scroll_y.abs() < 0.5,
            "jumping back to first heading must reset scroll offset to top, got {scroll_y}"
        );
    });

    // 2. Preview mode: You can use the syntax "workspace:outline_jump:<line>::<id) " to navigate to the desired location and verify that the actual scrolling behavior is as expected.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("preview".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let cmd = format!(
                "workspace:outline_jump:{}:{}",
                target_entry.source_line, target_entry.id
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Custom(cmd), window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Preview);
        let scroll_y = f32::from(view.rendered_scroll_handle().offset().y);
        assert!(
            scroll_y < -200.0,
            "Preview outline jump must scroll rendered viewport down, got offset.y={scroll_y}"
        );
    });

    // 3. Split mode: First, reset to the first line, then jump to section 6. Assert that the rendering column on the right side scrolls synchronously with the source code column on the left side.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("split".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(build_outline_jump_command(&first_entry), window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(build_outline_jump_command(&target_entry), window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Split);
        let scroll_y = f32::from(view.rendered_scroll_handle().offset().y);
        let source_scroll_y = view.source_scroll_offset_y(cx);
        assert!(
            scroll_y < -200.0,
            "Split outline jump must scroll right rendered column, got offset.y={scroll_y}"
        );
        assert!(
            source_scroll_y < -200.0,
            "Split outline jump must scroll left source column, got source offset.y={source_scroll_y}"
        );
    });

    // 4. In the Source mode, when working in the workspace: jump_line: mode, the source code column will immediately scroll into view. When switching back to the Live mode, the rendering column will also be synchronized to the correct position.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(build_outline_jump_command(&first_entry), window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("source".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let cmd = format!("workspace:jump_line:{}", target_entry.source_line);
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Custom(cmd), window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Source);
        assert_eq!(view.cursor_line_and_column().0, target_entry.source_line);
        let source_scroll_y = view.source_scroll_offset_y(cx);
        assert!(
            source_scroll_y < -200.0,
            "Source jump_line must scroll SourceSurfaceView, got source offset.y={source_scroll_y}"
        );
    });

    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("live".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    render_frames(vcx, &md_view, 2);
    vcx.read(|cx| {
        let scroll_y = f32::from(md_view.read(cx).rendered_scroll_handle().offset().y);
        assert!(
            scroll_y < -200.0,
            "switching to Live after Source jump_line must scroll rendered viewport, got offset.y={scroll_y}"
        );
    });
}
