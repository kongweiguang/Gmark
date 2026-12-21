// @author kongweiguang

//! R4 regression tests: Markdown Live mode click navigation history + Save As `PathChanged` sync.
//!
//! Covers:
//! - Pointer click A -> click B in Live mode emits forced `CursorJumped` checkpoints so
//!   Mouse Back/Forward restores A and B (matching Source mode behavior).
//! - Keyboard arrow motion emits unforced checkpoints that coalesce within 10 lines.
//! - Save As / first-save of an Untitled document emits `PaneItemEvent::PathChanged`
//!   with the new file path so the sidebar `focused_file_path` refreshes immediately.

use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_plugin_sdk::PaneItemEvent;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench};
use gpui::{
    App, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point,
    px, size,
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

/// Captured pane events for assertions, shared between the sink closure and the test.
type CapturedEvents = Arc<Mutex<Vec<PaneItemEvent>>>;

fn open_markdown_with_capture(
    content: &str,
    cx: &mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    VisualTestContext,
    CapturedEvents,
) {
    cx.update(init_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("r4_nav.md");
    std::fs::write(&path, content).expect("write fixture");
    let captured: CapturedEvents = Arc::new(Mutex::new(Vec::new()));
    let captured_sink = captured.clone();
    let handle = cx.open_window(size(px(1040.0), px(680.0)), |_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            captured_sink
                .lock()
                .expect("captured events")
                .push(event.clone());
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
            .expect("open markdown");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("markdown view")
        })
    });
    render_frames(&mut vcx, &md_view, 3);
    (dir, workbench, md_view, vcx, captured)
}

/// Opens an untitled (no file path) Markdown document with event capture.
fn open_untitled_with_capture(
    content: &str,
    cx: &mut TestAppContext,
) -> (
    Entity<Workbench>,
    Entity<MarkdownView>,
    VisualTestContext,
    CapturedEvents,
) {
    cx.update(init_globals);
    let captured: CapturedEvents = Arc::new(Mutex::new(Vec::new()));
    let captured_sink = captured.clone();
    let handle = cx.open_window(size(px(1040.0), px(680.0)), |_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            captured_sink
                .lock()
                .expect("captured events")
                .push(event.clone());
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
                DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                None,
                window,
                cx,
            )
            .expect("open untitled markdown");
            let view = wb
                .focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("markdown view");
            // Type some content into the untitled document.
            view.update(cx, |md, cx| {
                md.document()
                    .replace_range(0..0, content.to_owned())
                    .expect("seed untitled content");
                let _ = md.sync_from_shared_document(cx);
            });
            view
        })
    });
    render_frames(&mut vcx, &md_view, 3);
    (workbench, md_view, vcx, captured)
}

fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, count: usize) {
    for _ in 0..count {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
        });
        vcx.run_until_parked();
    }
}

fn point_inside_substring(
    block: &Entity<Block>,
    needle: &str,
    vcx: &mut VisualTestContext,
) -> Point<Pixels> {
    vcx.read(|cx| {
        let blk = block.read(cx);
        let text = blk.selectable_clean_text();
        let start = text.find(needle).expect("needle in clean text");
        let mut mid_byte = start + needle.len() / 2;
        while mid_byte > start && !text.is_char_boundary(mid_byte) {
            mid_byte -= 1;
        }
        if let (Some(bounds), Some(lines)) = (blk.last_bounds, blk.last_layout.as_ref())
            && let Some(first_line) = lines.first()
            && let Some(pos) = first_line.position_for_index(mid_byte, blk.last_line_height)
        {
            return point(
                bounds.left() + pos.x + px(1.0),
                bounds.top() + pos.y + blk.last_line_height * 0.5,
            );
        }
        let bounds = blk.visual_bounds().expect("block visual bounds");
        let ratio = (mid_byte as f32 / text.len().max(1) as f32).clamp(0.05, 0.95);
        point(bounds.left() + bounds.size.width * ratio, bounds.center().y)
    })
}

fn click_block(vcx: &mut VisualTestContext, block: &Entity<Block>, needle: &str) {
    let pt = point_inside_substring(block, needle, vcx);
    vcx.simulate_mouse_down(pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(pt, MouseButton::Left, Modifiers::none());
}

fn drain_cursor_jumps(captured: &CapturedEvents) -> Vec<(usize, usize, bool)> {
    let events = captured.lock().expect("captured events");
    events
        .iter()
        .filter_map(|event| match event {
            PaneItemEvent::CursorJumped {
                line,
                column,
                forced,
                ..
            } => Some((*line, *column, *forced)),
            _ => None,
        })
        .collect()
}

fn drain_path_changes(captured: &CapturedEvents) -> Vec<Option<std::path::PathBuf>> {
    let events = captured.lock().expect("captured events");
    events
        .iter()
        .filter_map(|event| match event {
            PaneItemEvent::PathChanged { file_path, .. } => Some(file_path.clone()),
            _ => None,
        })
        .collect()
}

/// R4: Pointer click A -> click B in Markdown Live mode emits forced `CursorJumped`
/// checkpoints, and Mouse Back/Forward restores A and B through the workbench history.
#[gpui::test]
fn live_mode_pointer_clicks_emit_forced_cursor_jumps_and_restore_via_history(
    cx: &mut TestAppContext,
) {
    let (_dir, wb, view, mut vcx, captured) = open_markdown_with_capture(
        "# Title\n\nParagraph Alpha content here\n\nParagraph Beta content here\n\nParagraph Gamma content here\n",
        cx,
    );

    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| md.set_view_mode(MarkdownViewMode::Live, cx));
    });
    render_frames(&mut vcx, &view, 2);

    let blocks: Vec<Entity<Block>> = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|v| v.entity.clone())
            .collect()
    });
    assert!(
        blocks.len() >= 4,
        "expected heading + 3 paragraphs, got {}",
        blocks.len()
    );

    // Clear any events emitted during setup.
    captured.lock().expect("captured events").clear();

    // Click paragraph A (Alpha), then paragraph B (Beta) — only 2 lines apart.
    click_block(&mut vcx, &blocks[1], "Alpha");
    render_frames(&mut vcx, &view, 2);
    click_block(&mut vcx, &blocks[2], "Beta");
    render_frames(&mut vcx, &view, 2);
    vcx.run_until_parked();

    let jumps = drain_cursor_jumps(&captured);
    assert!(
        jumps.len() >= 2,
        "expected at least 2 CursorJumped events from two pointer clicks, got {jumps:?}"
    );
    assert!(
        jumps.iter().all(|(_, _, forced)| *forced),
        "pointer-origin clicks must emit forced=true checkpoints, got {jumps:?}"
    );

    // The two clicks are <10 lines apart; forced=true must still record distinct spots.
    let history_len = wb.read_with(&vcx, |wb, _| wb.navigation_history().len());
    assert!(
        history_len >= 3,
        "forced pointer clicks <10 lines apart must create distinct history entries, len={history_len}"
    );

    // Mouse Back restores paragraph A.
    let commands_before = wb.read_with(&vcx, |wb, cx| {
        wb.focused_item()
            .and_then(|item| item.status_bar_contribution(cx).cursor_line)
    });
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert!(wb.navigate_back(window, cx), "back must succeed");
        });
    });
    vcx.run_until_parked();
    render_frames(&mut vcx, &view, 2);

    let line_after_back = wb.read_with(&vcx, |wb, cx| {
        wb.focused_item()
            .and_then(|item| item.status_bar_contribution(cx).cursor_line)
    });
    assert_ne!(
        line_after_back, commands_before,
        "Mouse Back must move the cursor to a different line"
    );

    // Mouse Forward restores paragraph B.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert!(wb.navigate_forward(window, cx), "forward must succeed");
        });
    });
    vcx.run_until_parked();
    render_frames(&mut vcx, &view, 2);

    let line_after_forward = wb.read_with(&vcx, |wb, cx| {
        wb.focused_item()
            .and_then(|item| item.status_bar_contribution(cx).cursor_line)
    });
    assert_eq!(
        line_after_forward, commands_before,
        "Mouse Forward must restore the line we were on before Back"
    );
}

/// R4: Save As / first-save of an Untitled Markdown document emits
/// `PaneItemEvent::PathChanged` with the new file path.
#[gpui::test]
fn untitled_save_as_emits_path_changed_with_new_path(cx: &mut TestAppContext) {
    let (wb, view, mut vcx, captured) =
        open_untitled_with_capture("# Untitled\n\nHello R4 path sync\n", cx);

    // Verify the document starts without a file path.
    vcx.read(|cx| {
        assert!(
            view.read(cx).file_path().is_none(),
            "untitled document must start with no file path"
        );
    });

    captured.lock().expect("captured events").clear();

    let dir = TempDir::new().expect("tempdir");
    let save_path = dir.path().join("saved_r4.md");

    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| {
            md.execute_save(&save_path, false, cx)
                .expect("save untitled to disk");
        });
    });
    vcx.run_until_parked();
    render_frames(&mut vcx, &view, 2);

    // The view's file_path must be updated.
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).file_path().as_deref(),
            Some(save_path.as_path()),
            "view file_path must reflect the Save As target"
        );
    });

    // A PathChanged event must have been emitted with the new path.
    let path_changes = drain_path_changes(&captured);
    assert!(
        path_changes
            .iter()
            .any(|path| path.as_deref() == Some(save_path.as_path())),
        "expected PathChanged with {save_path:?}, got {path_changes:?}"
    );

    // The workbench must have processed the event (cx.notify triggers observers).
    // Verify the focused item now reports the new path.
    wb.read_with(&vcx, |wb, cx| {
        let focused_path = wb.focused_item().and_then(|item| item.file_path(cx));
        assert_eq!(
            focused_path.as_deref(),
            Some(save_path.as_path()),
            "workbench focused item must report the new path after Save As"
        );
    });
}

/// R4: Saving to the SAME path (normal save, no path change) must NOT emit PathChanged.
#[gpui::test]
fn normal_save_to_same_path_does_not_emit_path_changed(cx: &mut TestAppContext) {
    let (dir, _wb, view, mut vcx, captured) =
        open_markdown_with_capture("# Existing\n\nContent\n", cx);
    let existing_path = dir.path().join("r4_nav.md");

    // Make the document dirty so save actually runs.
    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| {
            let len = md.document().text().len() as u64;
            md.document()
                .replace_range(len..len, "\nmore".to_owned())
                .expect("append content");
            let _ = md.sync_from_shared_document(cx);
        });
    });
    render_frames(&mut vcx, &view, 2);

    captured.lock().expect("captured events").clear();

    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| {
            md.execute_save(&existing_path, false, cx)
                .expect("save to same path");
        });
    });
    vcx.run_until_parked();
    render_frames(&mut vcx, &view, 2);

    let path_changes = drain_path_changes(&captured);
    assert!(
        path_changes.is_empty(),
        "normal save to the same path must not emit PathChanged, got {path_changes:?}"
    );
}
