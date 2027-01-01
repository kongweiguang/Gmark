// @author kongweiguang

//! Perform regression testing at the bottom of the source mode (non-line wrap, line wrap, >50k sliding window, horizontal scroll bar).

use crate::common;
#[path = "scroll_bottom_regression/reflow_and_wheel.rs"]
mod reflow_and_wheel;

use common::init_test_app;
use gmark_document_core::FormatId;
use gmark_plugin_source::{SourceSurfaceConfig, SourceSurfaceView};
use gpui::{Modifiers, MouseButton, TestAppContext, point, px, size};
use tempfile::TempDir;

fn open_source<'a>(
    content: &str,
    file_name: &str,
    soft_wrap: bool,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    gpui::Entity<SourceSurfaceView>,
    &'a mut gpui::VisualTestContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(file_name);
    std::fs::write(&path, content).expect("write fixture");
    let (view, vcx) = cx.add_window_view(|_, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig {
                soft_wrap: Some(soft_wrap),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("open source")
    });
    (dir, view, vcx)
}

fn draw_frames(vcx: &mut gpui::VisualTestContext, count: usize) {
    for _ in 0..count {
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

/// When the viewport height is not an integer multiple of the row height and the number of rows
/// exactly equals `ceil(h / row_height)`, a vertical scroll bar must be displayed. Dragging the
/// scroll bar to the bottom should allow reaching an exact `max_scroll_y` without cutting off the
/// last row.
#[gpui::test]
fn unwrapped_non_integer_viewport_shows_scrollbar_and_reveals_last_line(cx: &mut TestAppContext) {
    let content = (1..=21)
        .map(|i| format!("line-{i:02} content"))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "exact21.txt", false, cx);
    vcx.simulate_resize(size(px(720.0), px(400.0)));
    draw_frames(vcx, 2);

    let row_height = vcx.read(|cx| {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        gmark_plugin_source::window::source_row_height_px(
            theme.typography.text_size,
            theme.typography.text_line_height,
        )
    });
    // 20 lines + 1px: The old `ceil(h / row_height) = 21` would incorrectly identify line 21 as a line that does not require a scroll bar, thereby truncating that line.
    vcx.simulate_resize(size(px(720.0), px(20.0 * row_height + 1.0)));
    draw_frames(vcx, 3);

    let track = vcx
        .debug_bounds("source-vertical-scrollbar")
        .expect("vertical scrollbar must be visible when content overflows by less than one row");
    let thumb = vcx
        .debug_bounds("source-vertical-scrollbar-thumb")
        .expect("vertical scrollbar thumb must exist");

    vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(track.center().x, track.bottom() - px(1.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(track.center().x, track.bottom() - px(1.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw_frames(vcx, 3);

    vcx.read(|cx| {
        assert!(
            view.read(cx).is_scrolled_to_end(),
            "dragging unwrapped vertical scrollbar to bottom must reach true pixel end"
        );
    });
}

/// In soft line wrap mode, dragging the scroll bar to the end must trigger `scroll_to_end()` to eliminate the estimated error of untested long lines.
#[gpui::test]
fn soft_wrap_scrollbar_drag_to_bottom_reaches_end(cx: &mut TestAppContext) {
    let content = (1..=80)
        .map(|i| format!("wrapped-line-{i:03} {}", "abcdefg ".repeat(24)))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "wrapped.txt", true, cx);
    vcx.simulate_resize(size(px(360.0), px(320.0)));
    draw_frames(vcx, 4);

    let track = vcx
        .debug_bounds("source-vertical-scrollbar")
        .expect("wrapped vertical scrollbar must appear");
    let thumb = vcx
        .debug_bounds("source-vertical-scrollbar-thumb")
        .expect("wrapped vertical scrollbar thumb must appear");

    vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(track.center().x, track.bottom() - px(1.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(track.center().x, track.bottom() - px(1.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw_frames(vcx, 5);

    vcx.read(|cx| {
        let v = view.read(cx);
        assert!(
            v.is_scrolled_to_end(),
            "dragging wrapped scrollbar to bottom must reach end, top_line={}",
            v.visible_top_line()
        );
    });
}

/// After processing large files exceeding 50,000 rows, after scrolling to the bottom and after several frames of `rebalance_source_list_window` processing, the starting point of the window cannot be restored.
#[gpui::test]
fn large_file_over_50k_lines_stays_at_bottom_after_rebalance(cx: &mut TestAppContext) {
    let mut content = String::with_capacity(60_000 * 12);
    for i in 1..=60_000 {
        content.push_str(&format!("row-{i:05}\n"));
    }
    let (_dir, view, vcx) = open_source(&content, "big60k.txt", false, cx);
    vcx.simulate_resize(size(px(720.0), px(400.0)));
    draw_frames(vcx, 3);

    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_end(cx);
        });
    });
    draw_frames(vcx, 5);

    vcx.read(|cx| {
        let v = view.read(cx);
        assert!(
            v.source_list_origin() >= 9_000,
            "60k-line file must keep sliding window at tail, got origin={}",
            v.source_list_origin()
        );
        assert!(
            v.is_scrolled_to_end(),
            "60k-line file must stay scrolled to the very bottom"
        );
    });
}

/// When the horizontal scroll bar is visible, `max_scroll_y` must be included in the total height of the horizontal scroll bar, along with the space reserved at the bottom, to ensure that the last row is not obscured.
#[gpui::test]
fn horizontal_scrollbar_reserves_bottom_clearance(cx: &mut TestAppContext) {
    let long_line = format!("very-long-{}", "x".repeat(260));
    let content = (1..=40)
        .map(|i| {
            if i == 40 {
                format!("LAST-{long_line}")
            } else {
                format!("line-{i:02} {long_line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "hscroll.txt", false, cx);
    vcx.simulate_resize(size(px(480.0), px(360.0)));
    draw_frames(vcx, 3);

    assert!(
        vcx.debug_bounds("source-horizontal-scrollbar").is_some(),
        "horizontal scrollbar must appear for long unwrapped lines"
    );

    let row_height = vcx.read(|cx| {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        gmark_plugin_source::window::source_row_height_px(
            theme.typography.text_size,
            theme.typography.text_line_height,
        )
    });
    let max_scroll = vcx.read(|cx| view.read(cx).max_scroll_y());
    let content_without_pad = 40.0 * row_height - 360.0;
    assert!(
        max_scroll >= content_without_pad + 27.0,
        "max_scroll_y ({max_scroll}) must include horizontal scrollbar (12px) + breathing room (16px) above {content_without_pad}"
    );
}

/// In soft line wrap mode, single-character input below a long line wrap row does not trigger the reset of the entire table height. The measured line wrap height and reading anchor are retained.
#[gpui::test]
fn soft_wrap_typing_below_tall_rows_preserves_measured_heights_and_anchor(cx: &mut TestAppContext) {
    let mut lines = Vec::new();
    for i in 0..8 {
        lines.push(format!("TALL-{i} {}", "longword ".repeat(48)));
    }
    for i in 8..40 {
        lines.push(format!("short-line-{i:02}"));
    }
    let content = lines.join("\n");
    let (_dir, view, vcx) = open_source(&content, "tall_wrap.txt", true, cx);
    vcx.simulate_resize(size(px(360.0), px(320.0)));
    draw_frames(vcx, 5);

    let (max_before, topo_before, scroll_before) = vcx.read(|cx| {
        let v = view.read(cx);
        (
            v.max_scroll_y(),
            v.fold_projection().topology_generation(),
            v.global_scroll_offset_y(),
        )
    });
    assert!(
        max_before > 100.0,
        "tall wrapped rows must overflow viewport"
    );

    // Edit one short line below the tall wrapped rows via typing transaction.
    let edit_offset = content.find("short-line-12").expect("target short line") as u64;
    view.update_in(vcx, |v, _window, cx| {
        assert!(v.replace_document_range_typing(edit_offset..edit_offset, "Z", cx));
    });
    draw_frames(vcx, 3);

    vcx.read(|cx| {
        let v = view.read(cx);
        assert_eq!(
            v.fold_projection().topology_generation(),
            topo_before,
            "ordinary typing must not bump fold topology_generation"
        );
        assert!(
            (v.max_scroll_y() - max_before).abs() < 2.0,
            "typing below tall wrapped rows must preserve measured heights: before={max_before}, after={}",
            v.max_scroll_y()
        );
        assert!(
            (v.global_scroll_offset_y() - scroll_before).abs() < 1.0,
            "reading anchor must remain stable across local typing"
        );
    });
}

/// In soft line wrap mode, the target line for `sync_to_real_line` must be placed below the top of the viewport.
#[gpui::test]
fn soft_wrap_sync_to_real_line_positive_offset_places_line_below_viewport_top(
    cx: &mut TestAppContext,
) {
    let content = (0..80)
        .map(|i| format!("wrapped-sync-{i:02} {}", "token ".repeat(10)))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "sync_wrap.txt", true, cx);
    vcx.simulate_resize(size(px(480.0), px(360.0)));
    draw_frames(vcx, 4);

    let (offset_zero_y, offset_pos_y, end_y, max_scroll) = view.update_in(vcx, |v, _w, cx| {
        let y0 = v.sync_to_real_line(30, 0.0, None, cx);
        let y40 = v.sync_to_real_line(30, 40.0, None, cx);
        let y_end = v.scroll_to_end(cx);
        let max_s = v.max_scroll_y();
        (y0, y40, y_end, max_s)
    });

    assert!(
        offset_pos_y > offset_zero_y + 20.0 && offset_pos_y < offset_zero_y + 60.0,
        "positive viewport_offset (+40px) must scroll less far (less negative y) so line sits below top: y0={offset_zero_y}, y40={offset_pos_y}"
    );
    assert!(
        (end_y + max_scroll).abs() < 1.0,
        "scroll_to_end must return -max_scroll_y in soft-wrap mode: end_y={end_y}, max_scroll={max_scroll}"
    );
}

/// P1-N2: soft-wrap drag autoscroll must defer hit-testing to post-paint `window` layout so
/// dragging across a long wrapped paragraph selects an exact mid-line byte offset rather than
/// jumping to `row_text.len()`.
#[gpui::test]
fn soft_wrap_drag_autoscroll_selects_mid_line_byte_offset(cx: &mut TestAppContext) {
    let content = (0..40)
        .map(|i| format!("para-{i:02} {}", "abcdefghij ".repeat(28)))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "wrap_drag.txt", true, cx);
    vcx.simulate_resize(size(px(360.0), px(260.0)));
    draw_frames(vcx, 5);

    let scroll_before = vcx.read(|cx| view.read(cx).global_scroll_offset_y());
    view.update_in(vcx, |view, window, cx| {
        view.handle_line_pointer_drag(
            0,
            gmark_ui::text::SourceLinePointerDrag::Start {
                position: point(px(120.0), px(20.0)),
                offset: 0,
                anchor_unit: 0..0,
                granularity: gmark_ui::text_editing::SelectionGranularity::Character,
                shift: false,
            },
            window,
            cx,
        );
        view.handle_line_pointer_drag(
            0,
            gmark_ui::text::SourceLinePointerDrag::Move {
                position: point(px(140.0), px(250.0)),
                granularity: gmark_ui::text_editing::SelectionGranularity::Character,
            },
            window,
            cx,
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(80));
    draw_frames(vcx, 4);

    let (scroll_after, end_line, end_col, line_len) = view.update_in(vcx, |view, _window, cx| {
        let scroll = view.global_scroll_offset_y();
        let sel = view.document().selection().range();
        let end_line = view.document().line_for_offset(sel.end).unwrap_or(0);
        let lr = view
            .document()
            .line_range(end_line)
            .expect("target line range");
        let end_col = sel.end.saturating_sub(lr.start);
        let line_len = lr.end.saturating_sub(lr.start);
        view.finish_pointer_drag(cx);
        (scroll, end_line, end_col, line_len)
    });

    assert!(
        scroll_after > scroll_before,
        "soft-wrap drag autoscroll must scroll downward: before={scroll_before}, after={scroll_after}"
    );
    assert!(
        end_col > 0 && end_col < line_len,
        "soft-wrap autoscroll hit-test must land mid-line instead of row_text.len(): line={end_line}, end_col={end_col}, line_len={line_len}"
    );
}

/// Locked cross-subagent API check: `wrapped_top_line_and_offset` preserves negative intra-item
/// offsets and `user_scroll_generation` ignores programmatic `sync_to_real_line` / `scroll_to_end`.
#[gpui::test]
fn wrapped_top_line_and_user_scroll_generation_contract(cx: &mut TestAppContext) {
    let content = (0..50)
        .map(|i| format!("item-{i:02} {}", "segment ".repeat(30)))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "contract_wrap.txt", true, cx);
    vcx.simulate_resize(size(px(360.0), px(260.0)));
    draw_frames(vcx, 4);

    let (gen0, gen1, gen2, top_line, top_offset) = view.update_in(vcx, |v, _w, cx| {
        let g0 = v.user_scroll_generation();
        v.sync_to_real_line(10, -24.0, None, cx);
        let g1 = v.user_scroll_generation();
        let (line, off) = v.wrapped_top_line_and_offset();
        v.scroll_to_end(cx);
        let g2 = v.user_scroll_generation();
        (g0, g1, g2, line, off)
    });

    assert_eq!(
        gen0, gen1,
        "sync_to_real_line must not bump user_scroll_generation"
    );
    assert_eq!(
        gen1, gen2,
        "scroll_to_end must not bump user_scroll_generation"
    );
    assert_eq!(
        top_line, 10,
        "wrapped_top_line_and_offset must report real line 10"
    );
    assert!(
        top_offset < -20.0 && top_offset > -28.0,
        "wrapped_top_line_and_offset must preserve negative intra-item offset, got {top_offset}"
    );
}
