// @author kongweiguang

//! Regression tests for bottom scrolling in all four modes and GPUI `List` vertical padding.
//!
//! Covers:
//! - In Live / Preview mode, after focusing an early block and scrolling to the bottom, the off-screen focused block must not paint into the bottom padding and the last block must be fully visible;
//! - GPUI `List` backfills preceding items with no top gap when `padding.top > 0` and `offset_in_item < padding.top`,
//!   and `bounds_for_item` matches the real painted coordinates;
//! - The list does not blank out in a short window with typewriter mode on (`padding.top + padding.bottom >= height`);
//! - In a virtualized large document (>= 256 roots) the end of the document is reachable and unmaterialized placeholder rows do not collapse to 0px;
//! - In a small non-typewriter document, pressing Enter in the last block auto-reveals the new last line;
//! - In Split mode, scrolling either side to the bottom converges at the bottom without bounce ping-pong.

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::actions::Newline;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Entity, IntoElement, ListState, ParentElement as _, Styled, TestAppContext,
    VisualTestContext, Window, div, px, size,
};
use tempfile::TempDir;

#[path = "scroll_bottom_all_modes/gpui_list_contract.rs"]
mod gpui_list_contract;
#[path = "scroll_bottom_all_modes/split_and_virtual.rs"]
mod split_and_virtual;

/// Initializes the minimal global state required by the integration tests.
fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

struct Host(Entity<MarkdownView>);

impl gpui::Render for Host {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct RawListHost {
    state: ListState,
    item_height: f32,
    pad_top: f32,
    pad_bottom: f32,
    rendered_indices: std::rc::Rc<std::cell::RefCell<Vec<usize>>>,
}

impl gpui::Render for RawListHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let h = self.item_height;
        let log = self.rendered_indices.clone();
        self.rendered_indices.borrow_mut().clear();
        gpui::list(self.state.clone(), move |ix, _, _| {
            log.borrow_mut().push(ix);
            div().w_full().h(px(h)).into_any_element()
        })
        .size_full()
        .pt(px(self.pad_top))
        .pb(px(self.pad_bottom))
    }
}

/// Opens a temporary Markdown document and switches to the given view mode, shared by the regression submodules.
fn open_markdown<'a>(
    content: &str,
    mode: MarkdownViewMode,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("scroll_bottom.md");
    std::fs::write(&path, content).expect("write fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let view = cx.update(|cx| {
        let view = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
            .markdown_view()
            .clone();
        if mode != MarkdownViewMode::Live {
            view.update(cx, |v, cx| v.set_view_mode(mode, cx));
        }
        view
    });
    let host = view.clone();
    let (_, vcx) = cx.add_window_view(|_, _| Host(host));
    vcx.simulate_resize(size(px(1000.0), px(520.0)));
    vcx.run_until_parked();
    (dir, view, vcx)
}

/// Drives the given number of complete notify + draw + background-task convergence frames.
fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, frames: usize) {
    for _ in 0..frames {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

/// Precisely reproduces the Live-mode screenshot: after focusing an early block and scrolling to the bottom, the off-screen focused block must not intrude into the bottom padding and the last block must be fully visible.
#[gpui::test]
fn live_mode_offscreen_focused_block_does_not_paint_into_bottom_padding(cx: &mut TestAppContext) {
    let source = (0..40)
        .map(|i| format!("- Item {i}: JSON Schema NetworkNT 1.5.9 line content\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Live, cx);
    render_frames(vcx, &view, 3);

    let (focused_id, last_id) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        assert!(blocks.len() >= 40);
        (
            blocks[2].entity.entity_id(),
            blocks.last().unwrap().entity.entity_id(),
        )
    });

    vcx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |v, cx| v.set_active_block_id(Some(focused_id), cx));
        let blk = view.read(cx).tree().block_entity_by_id(focused_id).unwrap();
        let handle = blk.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 2);

    vcx.update(|_, cx| {
        view.read(cx).rendered_list_state().scroll_to_end();
    });
    render_frames(vcx, &view, 4);

    vcx.read(|cx| {
        let v = view.read(cx);
        let viewport = v.rendered_viewport_bounds();
        let (_, bottom_pad) = v.rendered_vertical_padding_px(f32::from(viewport.size.height), 24.0);
        let focused_blk = v.tree().block_entity_by_id(focused_id).unwrap().read(cx);
        let last_blk = v.tree().block_entity_by_id(last_id).unwrap().read(cx);
        let last_bounds = last_blk.last_bounds.expect("last block must be laid out");
        assert!(
            f32::from(last_bounds.bottom()) <= f32::from(viewport.bottom()) - bottom_pad + 1.0,
            "last block must sit above bottom padding: last_bottom={}, viewport_bottom={}, bottom_pad={bottom_pad}",
            f32::from(last_bounds.bottom()),
            f32::from(viewport.bottom()),
        );
        if let Some(focused_bounds) = focused_blk.last_bounds {
            assert!(
                f32::from(focused_bounds.bottom()) <= f32::from(viewport.top()) + 0.5,
                "off-screen focused block must stay above viewport top (not inside bottom padding): focused_bounds={focused_bounds:?}, viewport={viewport:?}",
            );
        }
    });
}

/// In Preview mode, after focusing a block and scrolling to the bottom, the last block is fully visible and the off-screen focused block does not occupy the bottom padding.
#[gpui::test]
fn preview_mode_focused_block_scrolled_to_bottom_shows_last_block_cleanly(cx: &mut TestAppContext) {
    let source = (0..40)
        .map(|i| format!("Paragraph {i} for preview scroll verification.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Preview, cx);
    render_frames(vcx, &view, 3);

    let (focused_id, last_id) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        (
            blocks[1].entity.entity_id(),
            blocks.last().unwrap().entity.entity_id(),
        )
    });

    vcx.update(|window, cx| {
        window.activate_window();
        let blk = view.read(cx).tree().block_entity_by_id(focused_id).unwrap();
        let handle = blk.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 2);

    vcx.update(|_, cx| {
        view.read(cx).rendered_list_state().scroll_to_end();
    });
    render_frames(vcx, &view, 4);

    vcx.read(|cx| {
        let v = view.read(cx);
        let viewport = v.rendered_viewport_bounds();
        let (_, bottom_pad) = v.rendered_vertical_padding_px(f32::from(viewport.size.height), 24.0);
        let last_bounds = v
            .tree()
            .block_entity_by_id(last_id)
            .unwrap()
            .read(cx)
            .last_bounds
            .expect("last block must be laid out");
        assert!(
            f32::from(last_bounds.bottom()) <= f32::from(viewport.bottom()) - bottom_pad + 1.0,
            "preview last block must clear bottom padding: last_bounds={last_bounds:?}, viewport={viewport:?}",
        );
        if let Some(focused_bounds) = v
            .tree()
            .block_entity_by_id(focused_id)
            .unwrap()
            .read(cx)
            .last_bounds
        {
            assert!(
                f32::from(focused_bounds.bottom()) <= f32::from(viewport.top()) + 0.5,
                "preview off-screen focused block must not paint inside bottom padding: {focused_bounds:?} vs {viewport:?}",
            );
        }
    });
}

/// In a virtualized large document (>= 256 roots) scrolled to the end, unmaterialized placeholder rows must not collapse to 0px and the last line is fully reachable.
#[gpui::test]
fn live_mode_virtualized_large_doc_tail_is_reachable(cx: &mut TestAppContext) {
    let source = (0..300)
        .map(|i| format!("Paragraph {i} keeps virtualized mode active.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Live, cx);
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        assert!(
            view.read(cx).tree().is_virtual(),
            "fixture must trigger virtual mode"
        );
        assert!(
            view.read(cx).rendered_max_scroll_offset_y() > 500.0,
            "initial max_scroll must reflect non-zero unmaterialized row heights"
        );
    });
    vcx.update(|_, cx| {
        view.read(cx).rendered_list_state().scroll_to_end();
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let v = view.read(cx);
        let row_count = v.rendered_virtual_row_count();
        let list_state = v.rendered_list_state();
        let last_row = row_count.saturating_sub(1);
        let viewport = v.rendered_viewport_bounds();
        let (_, bottom_pad) = v.rendered_vertical_padding_px(f32::from(viewport.size.height), 24.0);
        let max_r = v.rendered_max_scroll_offset_y();
        let off_r = -v.rendered_scroll_offset_y();
        assert!(
            max_r > 500.0 && off_r >= max_r - 2.5,
            "scroll_to_end must converge to max scroll of virtualized doc: off={off_r}, max={max_r}, row_count={row_count}"
        );
        assert_eq!(
            list_state.is_scrolled_to_end(),
            Some(true),
            "ListState must report scrolled to end for virtualized doc"
        );
        let last_bounds = list_state
            .bounds_for_item(last_row)
            .expect("tail row must have layout bounds after scroll_to_end");
        assert!(
            f32::from(last_bounds.bottom()) <= f32::from(viewport.bottom()) - bottom_pad + 1.0
                && f32::from(last_bounds.bottom()) > f32::from(viewport.top()),
            "tail row must be visibly positioned above bottom padding: last_bounds={last_bounds:?}, viewport={viewport:?}, bottom_pad={bottom_pad}"
        );
    });
}

/// In a small non-typewriter document, pressing Enter in the last block auto-reveals the new last line.
#[gpui::test]
fn live_mode_enter_at_bottom_reveals_new_block_without_typewriter(cx: &mut TestAppContext) {
    let source = (0..30)
        .map(|i| format!("Line {i} for enter reveal.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(900.0), px(360.0)));
    render_frames(vcx, &view, 3);

    let last_id = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .last()
            .unwrap()
            .entity
            .entity_id()
    });
    vcx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |v, cx| v.set_active_block_id(Some(last_id), cx));
        view.read(cx).rendered_list_state().scroll_to_end();
        let blk = view.read(cx).tree().block_entity_by_id(last_id).unwrap();
        blk.update(cx, |b, cx| {
            let end = b.display_text().len();
            b.move_to(end, cx);
        });
        let handle = blk.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 3);

    let before_count = vcx.read(|cx| view.read(cx).tree().visible_blocks().len());
    vcx.update(|window, cx| {
        window.dispatch_action(Box::new(Newline), cx);
    });
    render_frames(vcx, &view, 4);

    vcx.read(|cx| {
        let v = view.read(cx);
        let blocks = v.tree().visible_blocks();
        assert_eq!(blocks.len(), before_count + 1, "Enter must append a new last block");
        let viewport = v.rendered_viewport_bounds();
        let (_, bottom_pad) = v.rendered_vertical_padding_px(f32::from(viewport.size.height), 24.0);
        let new_last = blocks.last().unwrap().entity.read(cx);
        let bounds = new_last.last_bounds.expect("new last block must be laid out");
        assert!(
            f32::from(bounds.bottom()) <= f32::from(viewport.bottom()) - bottom_pad + 1.0,
            "newly inserted last block must be revealed above bottom padding: {bounds:?} vs {viewport:?}, bottom_pad={bottom_pad}"
        );
    });
}

/// P1-N1 regression: editing a 300-line fenced code block at line 200 and IME composition must not jump back to slice 0.
#[gpui::test]
fn live_mode_code_slice_edit_at_line_200_stays_on_later_slice(cx: &mut TestAppContext) {
    let mut source = String::from("```rust\n");
    for i in 0..300 {
        source.push_str(&format!("let v{i:03} = {i};\n"));
    }
    source.push_str("```\n");
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(900.0), px(400.0)));
    render_frames(vcx, &view, 3);

    let (code_entity, cursor_byte) = vcx.read(|cx| {
        let entity = view.read(cx).tree().visible_blocks()[0].entity.clone();
        let text = entity.read(cx).display_text().to_owned();
        let needle = "let v200 = 200;";
        let byte = text.find(needle).expect("line 200 marker") + needle.len();
        (entity, byte)
    });

    vcx.read(|cx| {
        assert!(
            view.read(cx).rendered_virtual_row_count() >= 3,
            "300-line code block must split into multiple CodeSlice rows"
        );
    });

    // Scroll to the slice containing line 200 (slice 1, covering 120..240) and focus the cursor on line 200.
    vcx.update(|window, cx| {
        window.activate_window();
        let slice_row = 1usize;
        view.read(cx)
            .rendered_list_state()
            .scroll_to(gpui::ListOffset {
                item_ix: slice_row,
                offset_in_item: px(400.0),
            });
        let entity_id = code_entity.entity_id();
        view.update(cx, |v, cx| v.set_active_block_id(Some(entity_id), cx));
        code_entity.update(cx, |b, cx| {
            b.move_to(cursor_byte, cx);
        });
        let handle = code_entity.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 4);

    let scroll_before = vcx.read(|cx| -view.read(cx).rendered_scroll_offset_y());
    assert!(
        scroll_before > 500.0,
        "test must start scrolled into slice 1 (past slice 0): scroll_before={scroll_before}"
    );

    // 1. Edit line 200 directly
    vcx.update(|_window, cx| {
        code_entity.update(cx, |b, cx| {
            let pos = b.cursor_offset();
            b.replace_text_in_visible_range(pos..pos, " /*edited*/", None, false, cx);
        });
    });
    render_frames(vcx, &view, 4);

    let (scroll_after_edit, caret_after_edit, viewport_after_edit) = vcx.read(|cx| {
        let v = view.read(cx);
        (
            -v.rendered_scroll_offset_y(),
            code_entity.read(cx).active_range_or_cursor_bounds(),
            v.rendered_viewport_bounds(),
        )
    });
    assert!(
        scroll_after_edit > 500.0,
        "editing line 200 must stay on the later CodeSlice instead of jumping to slice 0: before={scroll_before}, after={scroll_after_edit}"
    );
    let caret_after_edit =
        caret_after_edit.expect("line 200 caret must have laid-out bounds after edit");
    assert!(
        caret_after_edit.top() >= viewport_after_edit.top() - px(1.0)
            && caret_after_edit.bottom() <= viewport_after_edit.bottom() + px(1.0),
        "editing line 200 must reveal the actual caret inside viewport: caret={caret_after_edit:?}, viewport={viewport_after_edit:?}"
    );

    // 2. Perform IME composition updates and commit on line 200 (the cursor is already in the viewport and must not jump far or bounce back to the first slice)
    vcx.update(|window, cx| {
        code_entity.update(cx, |b, cx| {
            b.replace_and_mark_text_compat(None, "注释", Some(0..2), window, cx);
        });
    });
    render_frames(vcx, &view, 4);

    let (scroll_after_ime, caret_after_ime, viewport_after_ime) = vcx.read(|cx| {
        let v = view.read(cx);
        (
            -v.rendered_scroll_offset_y(),
            code_entity.read(cx).active_range_or_cursor_bounds(),
            v.rendered_viewport_bounds(),
        )
    });
    assert!(
        scroll_after_ime > 500.0 && (scroll_after_ime - scroll_after_edit).abs() < 400.0,
        "IME composition at line 200 must stay near the active line on the later CodeSlice: edit={scroll_after_edit}, ime={scroll_after_ime}"
    );
    let caret_after_ime = caret_after_ime.expect("line 200 caret must remain laid out after IME");
    assert!(
        caret_after_ime.top() >= viewport_after_ime.top() - px(1.0)
            && caret_after_ime.bottom() <= viewport_after_ime.bottom() + px(1.0),
        "IME composition at line 200 must keep caret visible inside viewport: caret={caret_after_ime:?}, viewport={viewport_after_ime:?}"
    );
}

/// P1-W3-02 regression: in Live mode (non-typewriter), after the wheel rests at `10..22` and paragraph 11 is focused,
/// dragging the scrollbar to logical top line 16 and typing must reveal paragraph 11 based on the authoritative `ListState::rendered_range()`.
#[gpui::test]
fn live_mode_scrollbar_drag_reveals_focused_paragraph_after_typing(cx: &mut TestAppContext) {
    let source = (0..40)
        .map(|i| format!("Paragraph {i:02}: testing non-stale viewport_row_range reveal.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(900.0), px(400.0)));
    render_frames(vcx, &view, 3);

    let viewport = vcx.read(|cx| view.read(cx).rendered_viewport_bounds());
    let wheel_pos = gpui::point(viewport.center().x, viewport.center().y);
    // Use the real wheel to scroll the viewport to around line 10, triggering `ListState::scroll_handler`.
    for _ in 0..40 {
        let top = vcx.read(|cx| {
            view.read(cx)
                .rendered_list_state()
                .logical_scroll_top()
                .item_ix
        });
        if top >= 10 {
            break;
        }
        vcx.simulate_event(gpui::ScrollEvent {
            position: wheel_pos,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-40.0))),
            ..Default::default()
        });
        render_frames(vcx, &view, 1);
    }
    let initial_range = vcx.read(|cx| view.read(cx).rendered_list_state().rendered_range());
    let focus_ix = (initial_range.start + 1).min(initial_range.end.saturating_sub(1));
    assert!(
        initial_range.start >= 8 && initial_range.contains(&focus_ix),
        "test must start wheel-scrolled with focus_ix inside rendered range: range={initial_range:?}, focus_ix={focus_ix}"
    );

    let focused_entity = vcx.read(|cx| {
        view.read(cx).tree().visible_blocks()[focus_ix]
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        window.activate_window();
        let id = focused_entity.entity_id();
        view.update(cx, |v, cx| v.set_active_block_id(Some(id), cx));
        let handle = focused_entity.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 2);

    // Push the logical top line past the originally focused line through the scrollbar API (which does not trigger the wheel `scroll_handler`).
    let target_top = focus_ix + 5;
    vcx.update(|_, cx| {
        let state = view.read(cx).rendered_list_state().clone();
        let cur_offset = f32::from(state.scroll_px_offset_for_scrollbar().y);
        let max_offset = f32::from(state.max_offset_for_scrollbar().y);
        let item_h = state
            .bounds_for_item(focus_ix)
            .map(|b| f32::from(b.size.height))
            .unwrap_or(40.0)
            .max(24.0);
        let target_offset = (cur_offset
            - (target_top.saturating_sub(initial_range.start) as f32) * item_h)
            .max(-max_offset)
            .min(0.0);
        state.set_offset_from_scrollbar(gpui::point(px(0.0), px(target_offset)));
    });
    render_frames(vcx, &view, 3);

    let range_after_drag = vcx.read(|cx| view.read(cx).rendered_list_state().rendered_range());
    assert!(
        range_after_drag.start > focus_ix,
        "scrollbar drag must move rendered range past focused paragraph: focus_ix={focus_ix}, range_after_drag={range_after_drag:?}"
    );

    // Typing in the off-screen focused paragraph must reveal it back into the viewport.
    vcx.update(|_, cx| {
        focused_entity.update(cx, |blk, cx| {
            let pos = blk.display_text().len();
            blk.replace_text_in_visible_range(pos..pos, "!", None, false, cx);
        });
    });
    render_frames(vcx, &view, 4);

    vcx.read(|cx| {
        let v = view.read(cx);
        let vp = v.rendered_viewport_bounds();
        let bounds = focused_entity
            .read(cx)
            .last_bounds
            .expect("focused paragraph must have layout bounds after reveal");
        assert!(
            bounds.bottom() > vp.top() + px(0.5) && bounds.top() < vp.bottom() - px(0.5),
            "typing in offscreen paragraph after scrollbar drag must reveal it inside viewport: bounds={bounds:?}, viewport={vp:?}"
        );
    });
}

/// P1-N1 regression: in a 300-line fenced code block (non-typewriter), after focusing line 250 and scrolling to the document start (line 0),
/// both typing and IME composition must reveal the real cursor bounds back inside the viewport.
#[gpui::test]
fn live_mode_code_slice_line_250_edit_and_ime_reveal_caret_from_top(cx: &mut TestAppContext) {
    let mut source = String::from("```rust\n");
    for i in 0..300 {
        source.push_str(&format!("let v{i:03} = {i};\n"));
    }
    source.push_str("```\n");
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(900.0), px(400.0)));
    render_frames(vcx, &view, 3);

    let (code_entity, cursor_byte) = vcx.read(|cx| {
        let entity = view.read(cx).tree().visible_blocks()[0].entity.clone();
        let text = entity.read(cx).display_text().to_owned();
        let needle = "let v250 = 250;";
        let byte = text.find(needle).expect("line 250 marker") + needle.len();
        (entity, byte)
    });

    vcx.update(|window, cx| {
        window.activate_window();
        let entity_id = code_entity.entity_id();
        view.update(cx, |v, cx| v.set_active_block_id(Some(entity_id), cx));
        code_entity.update(cx, |b, cx| {
            b.move_to(cursor_byte, cx);
        });
        let handle = code_entity.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 3);

    // 1. Scroll to the document start, then type text on line 250
    vcx.update(|_, cx| {
        view.read(cx)
            .rendered_list_state()
            .scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
    });
    render_frames(vcx, &view, 3);

    vcx.update(|_, cx| {
        code_entity.update(cx, |b, cx| {
            let pos = b.cursor_offset();
            b.replace_text_in_visible_range(pos..pos, " // edit", None, false, cx);
        });
    });
    render_frames(vcx, &view, 6);

    vcx.read(|cx| {
        let vp = view.read(cx).rendered_viewport_bounds();
        let caret = code_entity
            .read(cx)
            .active_range_or_cursor_bounds()
            .expect("caret bounds must exist after revealing line 250");
        assert!(
            caret.top() >= vp.top() - px(0.5) && caret.bottom() <= vp.bottom() + px(0.5),
            "typing at line 250 from top must reveal actual caret inside viewport: caret={caret:?}, viewport={vp:?}"
        );
    });

    // 2. Scroll back to the document start again and trigger IME composition on line 250
    vcx.update(|_, cx| {
        view.read(cx)
            .rendered_list_state()
            .scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
    });
    render_frames(vcx, &view, 3);

    vcx.update(|window, cx| {
        code_entity.update(cx, |b, cx| {
            b.replace_and_mark_text_compat(None, "注释", Some(0..2), window, cx);
        });
    });
    render_frames(vcx, &view, 6);

    vcx.read(|cx| {
        let vp = view.read(cx).rendered_viewport_bounds();
        let caret = code_entity
            .read(cx)
            .active_range_or_cursor_bounds()
            .expect("caret bounds must exist after IME reveal at line 250");
        assert!(
            caret.top() >= vp.top() - px(0.5) && caret.bottom() <= vp.bottom() + px(0.5),
            "IME composition at line 250 from top must reveal actual caret inside viewport: caret={caret:?}, viewport={vp:?}"
        );
    });
}
