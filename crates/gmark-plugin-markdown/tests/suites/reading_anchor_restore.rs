// @author kongweiguang

//! 2.5 Reading-anchor behavior regression: session round-trips, legacy-session pixel fallback, edit mapping, content reflow, and four-view switching.
//!
//! Tests read the real `rendered_scroll_handle` offset, block `last_bounds`, and visible lines of the source surface directly,
//! without depending on private implementation order; all documents and sessions are isolated in temporary directories.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench};
use gpui::{
    App, Entity, Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, point, px, size,
};
use tempfile::TempDir;

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn long_markdown_fixture() -> String {
    let mut lines = vec!["# 阅读锚点测试文档".to_owned(), String::new()];
    for section in 1..=12 {
        lines.push(format!("## 第 {section} 节"));
        lines.push(String::new());
        for paragraph in 1..=6 {
            lines.push(format!(
                "第 {section} 节第 {paragraph} 段用于撑开文档高度并验证阅读锚点在窗口、宽度、模式切换后仍停留在同一段内容。"
            ));
            lines.push(String::new());
        }
    }
    lines.join("\n")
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
    cx.update(init_globals);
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
    render_frames(vcx, &md_view, 3);
    (dir, workbench, md_view, vcx)
}

fn open_with_view_state(
    workbench: &Entity<Workbench>,
    vcx: &mut VisualTestContext,
    path: &std::path::Path,
    view_state: WorkspaceSessionPaneViewState,
) -> Entity<MarkdownView> {
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let mut request = DocumentOpenRequest::for_path(
                FormatId::MARKDOWN,
                path.to_path_buf(),
                OpenEntryPoint::SessionRestore,
            );
            request.view_state = Some(view_state);
            wb.open_document(request, None, window, cx)
                .expect("open restored markdown");
            wb.focused_item()
                .expect("focused restored item")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast restored markdown view")
        })
    })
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

fn scroll_rendered_to(vcx: &mut VisualTestContext, md_view: &Entity<MarkdownView>, offset_y: f32) {
    vcx.update(|_window, cx| {
        md_view
            .read(cx)
            .rendered_scroll_handle()
            .set_offset(point(px(0.0), px(offset_y)));
    });
    render_frames(vcx, md_view, 4);
}

/// The same rendered column must be directly locatable from a resting state in all three hosts, and the scrollbar must not steal the list's wheel input.
#[gpui::test]
fn rendered_scrollbar_follows_the_active_column(cx: &mut TestAppContext) {
    let (_dir, _workbench, view, vcx) =
        open_markdown_in_workbench("scroll.md", &long_markdown_fixture(), cx);
    for mode in [
        MarkdownViewMode::Live,
        MarkdownViewMode::Preview,
        MarkdownViewMode::Split,
    ] {
        vcx.update(|_, cx| view.update(cx, |view, cx| view.set_view_mode(mode, cx)));
        render_frames(vcx, &view, 4);
        let bounds = vcx.read(|cx| view.read(cx).rendered_viewport_bounds());
        let track = point(bounds.right() - px(7.), bounds.center().y);
        let initial = vcx
            .debug_bounds("markdown-rendered-scrollbar-thumb")
            .expect("visible thumb");
        assert!(
            initial.bottom() < track.y,
            "{mode:?} thumb must include offscreen rows: {initial:?}"
        );
        vcx.simulate_mouse_move(track, None, Modifiers::none());
        vcx.simulate_click(track, Modifiers::none());
        render_frames(vcx, &view, 3);
        let offset = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
        assert!(offset < -100., "{mode:?} track should scroll, got {offset}");
        let thumb = vcx
            .debug_bounds("markdown-rendered-scrollbar-thumb")
            .expect("visible thumb");
        assert!(bounds.contains(&thumb.center()));
        vcx.simulate_event(ScrollEvent {
            position: thumb.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
            ..Default::default()
        });
        render_frames(vcx, &view, 3);
        assert!(vcx.read(|cx| view.read(cx).rendered_scroll_offset_y()) < offset - 10.);
        let thumb = vcx
            .debug_bounds("markdown-rendered-scrollbar-thumb")
            .expect("scrolled thumb");
        let end = point(bounds.center().x, bounds.bottom() + px(20.));
        vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        render_frames(vcx, &view, 4);
        vcx.read(|cx| {
            let view = view.read(cx);
            assert_eq!(
                view.rendered_list_state().is_scrolled_to_end(),
                Some(true),
                "{mode:?}"
            );
            assert!(!view.rendered_list_state().is_scrollbar_dragging());
            assert!(
                (view.rendered_scroll_offset_y() + view.rendered_max_scroll_offset_y()).abs() < 1.
            );
        });
        scroll_rendered_to(vcx, &view, 0.);
    }
}

/// The release event may be missed while a tab is hidden; ordinary mouse movement after restoration must end the drag and preserve the reading position.
#[gpui::test]
fn rendered_scrollbar_recovers_from_missing_mouse_up(cx: &mut TestAppContext) {
    let (_dir, _workbench, view, vcx) =
        open_markdown_in_workbench("missing-up.md", &long_markdown_fixture(), cx);
    let thumb = vcx
        .debug_bounds("markdown-rendered-scrollbar-thumb")
        .expect("visible thumb");
    vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::none());
    assert!(vcx.read(|cx| view.read(cx).rendered_list_state().is_scrollbar_dragging()));
    let bounds = vcx.read(|cx| view.read(cx).rendered_viewport_bounds());
    vcx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    render_frames(vcx, &view, 2);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert!(!view.rendered_list_state().is_scrollbar_dragging());
        assert!(view.rendered_scroll_offset_y().abs() < 1.0);
    });
}

/// Switching to source while holding the thumb unloads the rendered column, so the original hit region cannot be relied upon to receive the mouse release.
#[gpui::test]
fn rendered_scrollbar_releases_drag_on_mode_change(cx: &mut TestAppContext) {
    let (_dir, _workbench, view, vcx) =
        open_markdown_in_workbench("drag.md", &long_markdown_fixture(), cx);
    let thumb = vcx
        .debug_bounds("markdown-rendered-scrollbar-thumb")
        .expect("visible thumb");
    vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::none());
    assert!(vcx.read(|cx| view.read(cx).rendered_list_state().is_scrollbar_dragging()));
    vcx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Source, cx)
        })
    });
    render_frames(vcx, &view, 2);
    vcx.simulate_mouse_up(thumb.center(), MouseButton::Left, Modifiers::none());
    assert!(!vcx.read(|cx| view.read(cx).rendered_list_state().is_scrollbar_dragging()));
}

#[gpui::test]
fn reading_anchor_round_trip_and_legacy_pixel_fallback(cx: &mut TestAppContext) {
    let (dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("reading.md", &long_markdown_fixture(), cx);

    scroll_rendered_to(vcx, &md_view, -680.0);
    let (saved, saved_anchor) = vcx.read(|cx| {
        let view = md_view.read(cx);
        let saved = view.serialize_view_state(cx);
        let anchor = saved
            .reading_anchor
            .as_ref()
            .and_then(|anchor| anchor.rendered.as_ref())
            .expect("rendered reading anchor after scrolling")
            .clone();
        assert!(saved.scroll_y.unwrap_or_default() < -200.0);
        assert!(anchor.source_offset > 0);
        (saved, anchor)
    });

    // A new path with the same content simulates closing and reopening a tab: the new session fields should restore the same source anchor instead of jumping back to the top.
    let restored_path = dir.path().join("reading-restored.md");
    std::fs::write(&restored_path, long_markdown_fixture()).expect("write restored fixture");
    let restored = open_with_view_state(&workbench, vcx, &restored_path, saved);
    render_frames(vcx, &restored, 5);
    vcx.read(|cx| {
        let view = restored.read(cx);
        let state = view.serialize_view_state(cx);
        let rendered = state
            .reading_anchor
            .as_ref()
            .and_then(|anchor| anchor.rendered.as_ref())
            .expect("restored anchor");
        assert!(
            f32::from(view.rendered_scroll_handle().offset().y) < -200.0,
            "restored viewport must remain scrolled, got {:?}",
            view.rendered_scroll_handle().offset()
        );
        assert!(
            rendered.source_offset.abs_diff(saved_anchor.source_offset) < 160,
            "restored source anchor must stay near saved content: {} vs {}",
            rendered.source_offset,
            saved_anchor.source_offset
        );
    });

    // When a legacy session has no usable anchor, restore by pixel scroll_y.
    let legacy_path = dir.path().join("reading-legacy.md");
    std::fs::write(&legacy_path, long_markdown_fixture()).expect("write legacy fixture");
    let legacy_state = WorkspaceSessionPaneViewState {
        scroll_y: Some(-320.0),
        view_mode: Some("live".to_owned()),
        ..Default::default()
    };
    let legacy = open_with_view_state(&workbench, vcx, &legacy_path, legacy_state);
    render_frames(vcx, &legacy, 3);
    vcx.read(|cx| {
        let offset = f32::from(legacy.read(cx).rendered_scroll_handle().offset().y);
        assert!(
            (offset + 320.0).abs() < 8.0,
            "legacy session must fall back to pixel scroll, got {offset}"
        );
    });
}

#[gpui::test]
fn edit_above_anchor_remaps_source_offset_and_keeps_content(cx: &mut TestAppContext) {
    let (_dir, _workbench, md_view, vcx) =
        open_markdown_in_workbench("edit-anchor.md", &long_markdown_fixture(), cx);

    scroll_rendered_to(vcx, &md_view, -760.0);
    let before = vcx.read(|cx| {
        md_view
            .read(cx)
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .expect("anchor before edit")
    });

    let prefix =
        "## 新增前导章节\n\n新增前导段落，用于验证编辑上方内容后锚点按 mutation map 平移。\n\n";
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            let current_len = view.document().len();
            view.document()
                .replace_range(0..0, prefix.to_owned())
                .expect("insert prefix");
            assert!(view.document().len() > current_len);
            assert!(view.sync_from_shared_document(cx));
        });
    });
    render_frames(vcx, &md_view, 5);

    vcx.read(|cx| {
        let view = md_view.read(cx);
        let after = view
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .expect("anchor after edit");
        let expected = before.source_offset + prefix.len() as u64;
        assert!(
            after.source_offset.abs_diff(expected) <= 8,
            "anchor must map through inserted prefix: {} vs {expected}",
            after.source_offset
        );
        assert!(
            f32::from(view.rendered_scroll_handle().offset().y) < -200.0,
            "viewport must stay scrolled to the same content after prefix insertion"
        );
    });
}

#[gpui::test]
fn resize_and_four_view_switch_keep_reading_content(cx: &mut TestAppContext) {
    let (_dir, _workbench, md_view, vcx) =
        open_markdown_in_workbench("modes-anchor.md", &long_markdown_fixture(), cx);

    scroll_rendered_to(vcx, &md_view, -720.0);
    let initial_anchor = vcx.read(|cx| {
        md_view
            .read(cx)
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .expect("initial rendered anchor")
    });

    vcx.simulate_resize(size(px(720.0), px(520.0)));
    render_frames(vcx, &md_view, 5);
    let resized_anchor = vcx.read(|cx| {
        md_view
            .read(cx)
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .expect("resized rendered anchor")
    });
    assert!(
        resized_anchor
            .source_offset
            .abs_diff(initial_anchor.source_offset)
            < 220,
        "narrower window must keep the same reading content: {} vs {}",
        resized_anchor.source_offset,
        initial_anchor.source_offset
    );

    let expected_line = vcx.read(|cx| {
        md_view
            .read(cx)
            .document()
            .line_for_offset(initial_anchor.source_offset)
            .unwrap_or(0) as usize
    });

    // Live -> Source: the source column should be near the target line, not at the top.
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Source, cx)
        });
    });
    render_frames(vcx, &md_view, 5);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Source);
        let lines: Vec<usize> = view
            .source_surface()
            .read(cx)
            .accessibility_snapshot(cx)
            .lines
            .iter()
            .map(|(line, _)| *line as usize)
            .collect();
        let first_line = *lines
            .first()
            .expect("source visible lines after mode switch");
        let last_line = *lines.last().unwrap_or(&first_line);
        assert!(
            expected_line.saturating_add(2) >= first_line
                && expected_line <= last_line.saturating_add(2),
            "source view must open near target line: {first_line}..={last_line} vs {expected_line}"
        );
        assert!(view.source_scroll_offset_y(cx) < -100.0);
    });

    // Source -> Preview: the rendered column restores the same source anchor rather than the old scroll position.
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Preview, cx)
        });
    });
    render_frames(vcx, &md_view, 5);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Preview);
        let anchor = view
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .expect("preview anchor");
        assert!(anchor.source_offset.abs_diff(initial_anchor.source_offset) < 260);
        assert!(f32::from(view.rendered_scroll_handle().offset().y) < -150.0);
    });

    // Preview -> Split: both sides should be near the same source content.
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Split, cx)
        });
    });
    render_frames(vcx, &md_view, 6);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Split);
        assert!(view.source_scroll_offset_y(cx) < -80.0);
        assert!(f32::from(view.rendered_scroll_handle().offset().y) < -100.0);
        let anchor = view
            .serialize_view_state(cx)
            .reading_anchor
            .expect("split anchors");
        assert!(anchor.rendered.is_some());
        assert!(anchor.source.is_some());
    });

    // Split -> Live: return to the rendered column and continue the same passage.
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Live, cx)
        });
    });
    render_frames(vcx, &md_view, 5);
    vcx.read(|cx| {
        let view = md_view.read(cx);
        let anchor = view
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .expect("live anchor after split");
        assert!(anchor.source_offset.abs_diff(initial_anchor.source_offset) < 300);
        assert!(f32::from(view.rendered_scroll_handle().offset().y) < -100.0);
    });
}

#[gpui::test]
fn giant_code_and_table_reading_anchor_persist_slice_line(cx: &mut TestAppContext) {
    let mut code_source = String::from("```rust\n");
    for line in 0..300 {
        code_source.push_str(&format!("let value_{line} = {line};\n"));
    }
    code_source.push_str("```\n");
    let (code_dir, workbench, code_view, vcx) =
        open_markdown_in_workbench("giant-code.md", &code_source, cx);
    vcx.update(|_window, cx| {
        code_view.update(cx, |view, cx| {
            view.jump_to_source_line(250, None, cx);
        });
    });
    render_frames(vcx, &code_view, 7);
    let saved_code_state = vcx.read(|cx| code_view.read(cx).serialize_view_state(cx));
    let saved_code_line = saved_code_state
        .reading_anchor
        .as_ref()
        .and_then(|anchor| anchor.rendered.as_ref())
        .and_then(|position| position.code_line)
        .expect("giant code anchor persists code line");
    assert!(
        (240..=260).contains(&saved_code_line),
        "saved code line should stay near go-to target, got {saved_code_line}"
    );
    let restored_code_path = code_dir.path().join("giant-code-restored.md");
    std::fs::write(&restored_code_path, &code_source).expect("write code fixture");
    let restored_code =
        open_with_view_state(&workbench, vcx, &restored_code_path, saved_code_state);
    render_frames(vcx, &restored_code, 8);
    vcx.read(|cx| {
        let view = restored_code.read(cx);
        assert_eq!(
            view.rendered_list_state().logical_scroll_top().item_ix,
            2,
            "restoring giant code anchor must scroll to its slice, not the first slice"
        );
        let restored_line = view
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .and_then(|position| position.code_line)
            .expect("restored code line");
        assert!(
            restored_line.abs_diff(saved_code_line) <= 3,
            "restored code line {restored_line} should stay near saved {saved_code_line}"
        );
    });

    let mut table_source = String::from("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        table_source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    let (table_dir, table_workbench, table_view, table_vcx) =
        open_markdown_in_workbench("giant-table.md", &table_source, cx);
    table_vcx.update(|_window, cx| {
        table_view.update(cx, |view, cx| {
            view.jump_to_source_line(202, None, cx);
        });
    });
    render_frames(table_vcx, &table_view, 7);
    let saved_table_state = table_vcx.read(|cx| table_view.read(cx).serialize_view_state(cx));
    let saved_table_row = saved_table_state
        .reading_anchor
        .as_ref()
        .and_then(|anchor| anchor.rendered.as_ref())
        .and_then(|position| position.table_row)
        .expect("giant table anchor persists table row");
    assert!(
        (190..=215).contains(&saved_table_row),
        "saved table row should stay near go-to target, got {saved_table_row}"
    );
    let restored_table_path = table_dir.path().join("giant-table-restored.md");
    std::fs::write(&restored_table_path, &table_source).expect("write table fixture");
    let restored_table = open_with_view_state(
        &table_workbench,
        table_vcx,
        &restored_table_path,
        saved_table_state,
    );
    render_frames(table_vcx, &restored_table, 8);
    table_vcx.read(|cx| {
        let view = restored_table.read(cx);
        assert_eq!(
            view.rendered_list_state().logical_scroll_top().item_ix,
            2,
            "restoring giant table anchor must scroll to its slice, not the first slice"
        );
        let restored_row = view
            .serialize_view_state(cx)
            .reading_anchor
            .and_then(|anchor| anchor.rendered)
            .and_then(|position| position.table_row)
            .expect("restored table row");
        assert!(
            restored_row.abs_diff(saved_table_row) <= 3,
            "restored table row {restored_row} should stay near saved {saved_table_row}"
        );
    });
}
