// @author kongweiguang

//! Real GPUI right-click interaction regression: from block/table cell/code slice hits and event
//! propagation, to `OverlayStack` menu and paste target validate. Overwrite within the selected
//! area, offset outside the area based on hits, rejection for blank/ expired/readonly/IME
//! conditions, as well as table, code, cross-block hits, empty documents, and direct keyboard/menu
//! paths.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, CrossBlockSelection, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, MarkdownViewMode, SharedMarkdownViewState,
    SharedRenderAssetManager, build_editor_context_menu_items,
};
use gmark_plugin_sdk::PaneItemEvent;
use gmark_ui::actions::{Paste, install_keybindings};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::chrome::{MenuBarView, ShellChromeAction, StandardChromeSlot};
use gmark_workbench::overlay::TransientOverlayState;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, InfoModal, ModalDialogState,
    PaneItemEventSink, PluginFactoryRegistry, Workbench,
};
use gpui::{
    App, AppContext as _, ClipboardItem, CompositionEnd, Entity, EntityInputHandler, Modifiers,
    MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
};
use tempfile::TempDir;

/// Initialize the real shortcut binding and the global state dependent on the workbench, so that both the right-click menu and Ctrl+V follow the same path.
fn init_globals(cx: &mut App) {
    install_keybindings(cx, &Default::default());
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

type OpenedMarkdownCapturing<'a> = (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
    Arc<Mutex<Vec<PaneItemEvent>>>,
);

/// Open the workbench's Markdown window in the isolated temporary directory. Collect the
/// declarative events sent by the view. This prevents exposure of real user data and system
/// clipboard content. It also makes it easier to verify that the links opened by right-clicking are
/// consistent with those opened by Ctrl+click.
fn open_markdown_in_workbench_capturing_events<'a>(
    file_name: &str,
    content: &str,
    cx: &'a mut TestAppContext,
) -> OpenedMarkdownCapturing<'a> {
    let dir = TempDir::new().expect("tempdir");
    let file_path = dir.path().join(file_name);
    std::fs::write(&file_path, content).expect("write markdown");
    cx.update(init_globals);
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_sink = Arc::clone(&captured);
    let (workbench, vcx) = cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            captured_sink
                .lock()
                .expect("lock captured events")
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
    (dir, workbench, md_view, vcx, captured)
}

/// Open the workbench's Markdown window in the isolated temporary directory, using the same path as when capturing events.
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
    let (dir, workbench, md_view, vcx, _captured) =
        open_markdown_in_workbench_capturing_events(file_name, content, cx);
    (dir, workbench, md_view, vcx)
}

/// Continuously draw several frames, consuming right-click queue resources, delaying the rendering of GPUI frames related to focus and layout detection.
fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, count: usize) {
    for _ in 0..count {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

/// Read the snapshot of the currently visible block entities, so that right-click input can be constructed according to the actual render order and hit coordinates.
fn visible_blocks(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) -> Vec<Entity<Block>> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect()
    })
}

/// Move the focus and fold caret to the specified block's offset, simulating the scenario where there are other focus blocks before the right-click operation.
fn focus_and_caret(vcx: &mut VisualTestContext, block: &Entity<Block>, clean_offset: usize) {
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let display_offset = blk.clean_to_current_range(clean_offset..clean_offset).start;
            blk.move_to(display_offset, cx);
        });
    });
}

/// According to the layout geometry of the same frame, replace the clean offset with window
/// coordinates. Also, allow the horizontal offset of the probe to fall outside the edge of the
/// specified glyph. In the absence of geometry, revert to the position visible in the block or
/// viewport.
fn point_at_clean_offset_with_dx(
    block: &Entity<Block>,
    clean_offset: usize,
    dx: Pixels,
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
) -> Point<Pixels> {
    vcx.read(|cx| {
        let blk = block.read(cx);
        let display_offset = blk.clean_to_current_range(clean_offset..clean_offset).start;
        if let (Some(bounds), Some(lines)) = (blk.last_bounds, blk.last_layout.as_ref())
            && let Some(line) = lines.first()
            && let Some(pos) = line.position_for_index(display_offset, blk.last_line_height)
        {
            return point(
                bounds.left() + pos.x + dx,
                bounds.top() + pos.y + blk.last_line_height * 0.5,
            );
        }
        if let Some(bounds) = blk.visual_bounds() {
            return point(bounds.left() + px(4.0), bounds.center().y);
        }
        let viewport = view.read(cx).rendered_viewport_bounds();
        point(viewport.left() + px(80.0), viewport.top() + px(40.0))
    })
}

/// According to the geometric layout of the same frame, replace the clean offset with window
/// coordinates; horizontally, it should fall within 0.5px to the left of the offset character
/// boundary, avoiding floating-point boundary jitter and ensuring that GPUI`closest_index_for_x`
/// retreats to the end of the text within the last character.
fn point_at_clean_offset(
    block: &Entity<Block>,
    clean_offset: usize,
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
) -> Point<Pixels> {
    point_at_clean_offset_with_dx(block, clean_offset, px(-0.5), view, vcx)
}

/// It only writes to the simulated clipboard of the GPUI testing platform, and never touches the host's actual clipboard.
fn write_test_clipboard(vcx: &mut VisualTestContext, text: &str) {
    vcx.update(|_window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    });
}

/// Send the real GPUI right-click event and draw one frame, triggering the event propagation for hit blocks/empty areas, as well as the overlay delivery.
fn right_click_at(
    vcx: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    position: Point<Pixels>,
) {
    vcx.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    render_frames(vcx, view, 1);
}

/// The assertion window uniquely `OverlayStack` has displayed the main menu, and checked that the paste items are disabled.
fn assert_context_menu_open(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    paste_disabled: bool,
) {
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => {
            let paste = menu
                .items
                .iter()
                .find(|item| item.id.as_ref() == "markdown-ctx-paste")
                .expect("paste item");
            assert_eq!(
                paste.disabled, paste_disabled,
                "paste disabled state mismatch; items={:?}",
                menu.items
            );
        }
        other => panic!("expected OverlayStack context menu, got: {other:?}"),
    });
}

/// Simulated command routing after clicking on the `OverlayStack` menu item. This ensures that the same routing chain is used as in the actual menu execution.
fn dispatch_context_command(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    action: &str,
) -> CommandDispatchResult {
    let custom = format!("markdown:context:{action}");
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(DocumentCommand::Custom(custom), window, cx)
        })
    })
}

/// Simulate the command routing after pasting `OverlayStack`, and reuse the unified command distribution assistant.
fn dispatch_context_paste(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
) -> CommandDispatchResult {
    dispatch_context_command(vcx, workbench, "paste")
}

/// Read the snapshot of the current context menu items to verify that there are no new items or linked items added by right-clicking, as well as to check the localization of commands.
fn context_menu_item(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    id: &str,
) -> Option<(String, bool, Option<DocumentCommand>)> {
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => menu
            .items
            .iter()
            .find(|item| item.id.as_ref() == id)
            .map(|item| (item.label.to_string(), item.disabled, item.command.clone())),
        _ => None,
    })
}

/// Returns the number of menu items in the current context menu. This is useful to ensure that there are no additional menu items added due to right-click operations.
fn context_menu_item_count(vcx: &mut VisualTestContext, workbench: &Entity<Workbench>) -> usize {
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => menu.items.len(),
        _ => 0,
    })
}

/// Record and retrieve the local link generated by the view, and verify that the path and anchor reuse the existing parsing results.
fn take_open_local_links(
    captured: &Arc<Mutex<Vec<PaneItemEvent>>>,
) -> Vec<(std::path::PathBuf, Option<String>)> {
    captured
        .lock()
        .expect("lock captured events")
        .iter()
        .filter_map(|event| match event {
            PaneItemEvent::RequestOpenLocalLink { path, anchor, .. } => {
                Some((path.clone(), anchor.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Clean up the snapshot to prevent interference from previous operations when opening or canceling links, which could affect subsequent assertions.
fn clear_captured_events(captured: &Arc<Mutex<Vec<PaneItemEvent>>>) {
    captured.lock().expect("lock captured events").clear();
}

/// Close the current transient menu through the overlay protocol, to prevent the overlay from blocking the next right-click event when it is in full screen mode.
fn dismiss_context_menu(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) {
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| view.dismiss_transient_overlay(window, cx));
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}

/// Verify that non-active blocks are written with real offset when right-clicked, retain the original selection within the selection area, clear those outside the selection area, and fold them into the hit position.
#[gpui::test]
fn right_click_targets_hit_block_offset_and_preserves_selection(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-hit.md", "Alpha\n\nBravo\n\nCharlie", cx);
    render_frames(vcx, &view, 3);

    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 5);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "X");

    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(
            blocks[1].read(cx).selection_clean_range(),
            2..2,
            "right click outside selection must place caret at actual hit offset"
        );
    });
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Alpha\n\nBrXavo\n\nCharlie",
            "context paste must write the right-clicked block, not the previously focused block"
        );
    });
    dismiss_context_menu(vcx, &view);

    // Right-click on the selection to keep the original selection intact. The paste operation will still replace the selected text.
    let blocks = visible_blocks(vcx, &view);
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let range = blk.clean_to_current_range(1..3);
            blk.selected_range = range;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    render_frames(vcx, &view, 2);
    let hit = point_at_clean_offset(&blocks[0], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).selected_text_snapshot(cx).as_deref(),
            Some("lp"),
            "right click inside selection must retain the original selection"
        );
    });
    write_test_clipboard(vcx, "Y");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AYha\n\nBrXavo\n\nCharlie"
        );
    });
    dismiss_context_menu(vcx, &view);

    // When right-clicking outside the selection, the block and offset are folded together. The old selection is cleared.
    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[2], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).selected_text_snapshot(cx), None);
        assert_eq!(blocks[2].read(cx).selection_clean_range(), 2..2);
    });
    write_test_clipboard(vcx, "Z");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AYha\n\nBrXavo\n\nChZarlie"
        );
    });
}

/// After verifying that the changes made to the blank area are rejected by right-clicking on the menu, there will be no fallback to the active block or the first block.
#[gpui::test]
fn right_click_blank_and_stale_target_never_paste(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-blank-stale.md", "One\n\nTwo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 3);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "BAD");

    let (viewport, last_bottom) = vcx.read(|cx| {
        (
            view.read(cx).rendered_viewport_bounds(),
            blocks[1]
                .read(cx)
                .visual_bounds()
                .expect("last block bounds")
                .bottom(),
        )
    });
    let blank_y = (last_bottom + px(48.0)).min(viewport.bottom() - px(12.0));
    assert!(
        blank_y > last_bottom,
        "fixture must leave blank space below the last block"
    );
    let blank = point(viewport.center().x, blank_y);
    right_click_at(vcx, &view, blank);
    assert_context_menu_open(vcx, &workbench, true);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "One\n\nTwo");
    });
    dismiss_context_menu(vcx, &view);

    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[1], 1, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.document()
                .commit_minimal_text_change("One!\n\nTwo")
                .expect("mutate document after menu opened");
        });
    });
    write_test_clipboard(vcx, "BAD");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored,
        "stale right-click target must be rejected after document revision changes"
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "One!\n\nTwo",
            "stale target must not fall back to active/first block"
        );
    });
}

/// Verify that in the combination of "Preview" and "Read-Only" mode, right-clicking does not change the selection, nor does it interrupt the input process. Paste clearly refuses to be used in this scenario.
#[gpui::test]
fn right_click_read_only_and_ime_are_safe(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-ro-ime.md", "Left\n\nRight", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 4);
    render_frames(vcx, &view, 2);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Preview, cx)
        });
    });
    render_frames(vcx, &view, 3);
    write_test_clipboard(vcx, "NO");
    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, true);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Left\n\nRight",
            "read-only right-click paste must not mutate document"
        );
    });
    dismiss_context_menu(vcx, &view);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Live, cx)
        });
    });
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.composition_started(window, cx);
            blk.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        });
    });
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert!(view.read(cx).has_active_ime_composition(cx));
    });
    write_test_clipboard(vcx, "NO");
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, true);
    vcx.read(|cx| {
        assert!(
            blocks[0].read(cx).has_ime_composition(),
            "right click during IME must not cancel or rewrite composition"
        );
    });
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "Left\n\nRight");
        assert!(view.read(cx).has_active_ime_composition(cx));
    });
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "Left\n\nRight");
    });
}

/// Verify that the table cells and code blocks right-clicked each hit the actual entities and offsets correctly, and that there is no overlapping between adjacent paragraphs.
#[gpui::test]
fn right_click_targets_table_cells_and_code_blocks(cx: &mut TestAppContext) {
    let source =
        "| Name | Value |\n| --- | --- |\n| one | two |\n\nLeft\n\n```rust\nlet target = 1;\n```";
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-table-code.md", source, cx);
    render_frames(vcx, &view, 3);

    let (cell, paragraph) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        let table = blocks
            .iter()
            .find(|visible| visible.entity.read(cx).kind() == BlockKind::Table)
            .expect("table block")
            .entity
            .clone();
        let runtime = table.read(cx).table_runtime.clone().expect("table runtime");
        let cell = runtime.rows[0][1].clone();
        let paragraph = blocks
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == "Left")
            .expect("paragraph block")
            .entity
            .clone();
        (cell, paragraph)
    });
    focus_and_caret(vcx, &paragraph, 4);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "X");

    let hit = point_at_clean_offset(&cell, 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| assert_eq!(cell.read(cx).selection_clean_range(), 2..2));
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("| one | twXo |"),
            "table cell paste missed: {md}"
        );
        assert!(md.contains("Left"), "paragraph must stay untouched: {md}");
        assert!(md.contains("let target = 1;"));
    });
    dismiss_context_menu(vcx, &view);

    let code = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| matches!(visible.entity.read(cx).kind(), BlockKind::CodeBlock { .. }))
            .expect("code block")
            .entity
            .clone()
    });
    render_frames(vcx, &view, 1);
    let hit = point_at_clean_offset(&code, 4, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("let Xtarget = 1;"),
            "code paste must use the clicked offset: {md}"
        );
        assert!(md.contains("| one | twXo |"));
        assert!(md.contains("Left"));
    });
}

#[path = "context_menu_paste_hit/paste_targets.rs"]
mod paste_targets;
#[path = "context_menu_paste_hit/scroll_and_links.rs"]
mod scroll_and_links;
