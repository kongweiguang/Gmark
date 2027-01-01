// @author kongweiguang

//! Soft-wrap reflow, drag autoscroll, and vertical-only wheel/scrollbar regressions.

use gpui::{Modifiers, MouseButton, TestAppContext, point, px, size};

use super::{draw_frames, open_source};

/// P1-W3-01 & P1-R3: `user_scroll_generation` must ignore horizontal-only wheel/scrollbar
/// interactions and no-op visible clicks/navigation, bumping only on real vertical user scrolls.
#[gpui::test]
fn user_scroll_generation_is_vertical_only(cx: &mut TestAppContext) {
    let long_line = "abcdef0123456789".repeat(20);
    let content = (0..80)
        .map(|i| format!("line-{i:02} {long_line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "vgen.txt", false, cx);
    vcx.simulate_resize(size(px(400.0), px(300.0)));
    draw_frames(vcx, 3);

    let g0 = vcx.read(|cx| view.read(cx).user_scroll_generation());

    // Horizontal-only wheel scroll must NOT bump user_scroll_generation.
    vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(-80.0), px(0.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    draw_frames(vcx, 2);
    assert_eq!(
        vcx.read(|cx| view.read(cx).user_scroll_generation()),
        g0,
        "horizontal-only wheel must not bump user_scroll_generation"
    );

    // Shift + vertical wheel scrolls horizontally in unwrapped mode and must NOT bump generation.
    vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        modifiers: Modifiers::shift(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    draw_frames(vcx, 2);
    assert_eq!(
        vcx.read(|cx| view.read(cx).user_scroll_generation()),
        g0,
        "Shift+wheel horizontal scroll must not bump user_scroll_generation"
    );

    // Horizontal scrollbar click/drag must NOT bump generation.
    let h_track = vcx
        .debug_bounds("source-horizontal-scrollbar")
        .expect("horizontal scrollbar must exist");
    vcx.simulate_mouse_down(
        point(h_track.left() + px(120.0), h_track.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(h_track.left() + px(120.0), h_track.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw_frames(vcx, 2);
    assert_eq!(
        vcx.read(|cx| view.read(cx).user_scroll_generation()),
        g0,
        "horizontal scrollbar click must not bump user_scroll_generation"
    );

    // No-op focus on an already visible line must NOT bump generation.
    view.update_in(vcx, |v, window, cx| {
        v.focus_line_at(2, 0, window, cx);
    });
    draw_frames(vcx, 1);
    assert_eq!(
        vcx.read(|cx| view.read(cx).user_scroll_generation()),
        g0,
        "focusing an already visible line must not bump user_scroll_generation"
    );

    // Real vertical wheel scroll MUST bump generation.
    vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    draw_frames(vcx, 2);
    let g1 = vcx.read(|cx| view.read(cx).user_scroll_generation());
    assert!(
        g1 > g0,
        "vertical wheel must bump user_scroll_generation ({g0} -> {g1})"
    );

    // Vertical scrollbar click MUST bump generation.
    let v_track = vcx
        .debug_bounds("source-vertical-scrollbar")
        .expect("vertical scrollbar must exist");
    vcx.simulate_mouse_down(
        point(v_track.center().x, v_track.bottom() - px(20.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(v_track.center().x, v_track.bottom() - px(20.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw_frames(vcx, 2);
    let g2 = vcx.read(|cx| view.read(cx).user_scroll_generation());
    assert!(
        g2 > g1,
        "vertical scrollbar click must bump user_scroll_generation ({g1} -> {g2})"
    );
}

/// P1-N5: width-changing soft-wrap reflows preserve intra-paragraph fraction and EOF pinning.
#[gpui::test]
fn soft_wrap_reflow_preserves_intra_paragraph_offset_and_eof(cx: &mut TestAppContext) {
    let content = (0..30)
        .map(|i| format!("paragraph-{i:02} {}", "reflowword ".repeat(60)))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "reflow.txt", true, cx);
    vcx.simulate_resize(size(px(360.0), px(260.0)));
    draw_frames(vcx, 5);

    // Scroll halfway into paragraph 5 and resize narrower; intra-paragraph offset must stay > 0.
    view.update_in(vcx, |v, _w, cx| {
        v.sync_to_real_line(5, -100.0, None, cx);
    });
    draw_frames(vcx, 3);
    let (line_before, off_before) = vcx.read(|cx| view.read(cx).wrapped_top_line_and_offset());
    assert_eq!(line_before, 5);
    assert!(
        off_before < -20.0,
        "precondition: scrolled inside paragraph 5, got {off_before}"
    );

    vcx.simulate_resize(size(px(280.0), px(260.0)));
    draw_frames(vcx, 6);
    let (line_after, off_after) = vcx.read(|cx| view.read(cx).wrapped_top_line_and_offset());
    assert_eq!(line_after, 5, "reflow must keep the same anchor paragraph");
    assert!(
        off_after < -20.0,
        "reflow must preserve proportional intra-paragraph offset instead of snapping to 0: before={off_before}, after={off_after}"
    );

    // scroll_to_end() followed by width-changing resize must keep EOF pinned.
    view.update_in(vcx, |v, _w, cx| {
        v.scroll_to_end(cx);
    });
    vcx.simulate_resize(size(px(240.0), px(260.0)));
    draw_frames(vcx, 6);
    vcx.read(|cx| {
        let v = view.read(cx);
        assert!(
            v.is_scrolled_to_end(),
            "soft-wrap EOF must survive width-changing resize after scroll_to_end"
        );
    });
}

/// Unwrapped drag autoscroll defers hit-testing to post-paint `Some(window)` layout so interior
/// character selection stays mid-line instead of snapping to `row_text.len()`.
#[gpui::test]
fn unwrapped_drag_autoscroll_selects_mid_line_byte_offset(cx: &mut TestAppContext) {
    let content = (0..60)
        .map(|i| {
            format!("row-{i:02} abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "unwrap_drag.txt", false, cx);
    vcx.simulate_resize(size(px(720.0), px(260.0)));
    draw_frames(vcx, 4);

    let (scroll_before, gen_before) = vcx.read(|cx| {
        (
            view.read(cx).global_scroll_offset_y(),
            view.read(cx).user_scroll_generation(),
        )
    });
    view.update_in(vcx, |view, window, cx| {
        view.handle_line_pointer_drag(
            0,
            gmark_ui::text::SourceLinePointerDrag::Start {
                position: point(px(120.0), px(12.0)),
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
                position: point(px(160.0), px(250.0)),
                granularity: gmark_ui::text_editing::SelectionGranularity::Character,
            },
            window,
            cx,
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(80));
    draw_frames(vcx, 4);

    let (scroll_after, gen_after, end_line, end_col, line_len) =
        view.update_in(vcx, |view, _window, cx| {
            let scroll = view.global_scroll_offset_y();
            let user_gen = view.user_scroll_generation();
            let sel = view.document().selection().range();
            let end_line = view.document().line_for_offset(sel.end).unwrap_or(0);
            let lr = view
                .document()
                .line_range(end_line)
                .expect("target line range");
            let end_col = sel.end.saturating_sub(lr.start);
            let line_len = lr.end.saturating_sub(lr.start);
            view.finish_pointer_drag(cx);
            (scroll, user_gen, end_line, end_col, line_len)
        });

    assert!(
        scroll_after > scroll_before,
        "unwrapped drag autoscroll must scroll downward: before={scroll_before}, after={scroll_after}"
    );
    assert!(
        gen_after > gen_before,
        "unwrapped drag autoscroll must bump user_scroll_generation: before={gen_before}, after={gen_after}"
    );
    assert!(
        end_col > 0 && end_col < line_len,
        "unwrapped autoscroll hit-test must land mid-line instead of row_text.len(): line={end_line}, end_col={end_col}, line_len={line_len}"
    );
}

/// P1-F01: unwrapped horizontal-only and Shift+vertical wheel scrolls must never leak into
/// vertical Y or `user_scroll_generation`, with or without horizontal overflow.
#[gpui::test]
fn unwrapped_horizontal_and_shift_wheel_never_mutate_vertical_scroll(cx: &mut TestAppContext) {
    // Case A: WITH horizontal overflow, positioned mid-document.
    let long_line = "abcdef0123456789".repeat(20);
    let overflow_content = (0..80)
        .map(|i| format!("line-{i:02} {long_line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&overflow_content, "hguard_overflow.txt", false, cx);
    vcx.simulate_resize(size(px(400.0), px(300.0)));
    draw_frames(vcx, 3);

    view.update_in(vcx, |v, _w, cx| {
        v.sync_to_real_line(30, 0.0, None, cx);
    });
    draw_frames(vcx, 2);

    let (y0, gen0, h0) = vcx.read(|cx| {
        let v = view.read(cx);
        (
            v.global_scroll_offset_y(),
            v.user_scroll_generation(),
            v.horizontal_scroll_px(),
        )
    });
    assert!(
        y0 > 100.0,
        "precondition: positioned mid-document, got y0={y0}"
    );

    vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(-90.0), px(0.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    draw_frames(vcx, 2);
    let (y1, gen1, h1) = vcx.read(|cx| {
        let v = view.read(cx);
        (
            v.global_scroll_offset_y(),
            v.user_scroll_generation(),
            v.horizontal_scroll_px(),
        )
    });
    assert_eq!(
        gen1, gen0,
        "horizontal-only wheel must not bump user_scroll_generation"
    );
    assert!(
        (y1 - y0).abs() < 0.01,
        "horizontal-only wheel must not mutate vertical Y: before={y0}, after={y1}"
    );
    assert!(
        h1 > h0,
        "horizontal-only wheel with overflow must advance horizontal_scroll_px: {h0} -> {h1}"
    );

    vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-75.0))),
        modifiers: Modifiers::shift(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    draw_frames(vcx, 2);
    let (y2, gen2, h2) = vcx.read(|cx| {
        let v = view.read(cx);
        (
            v.global_scroll_offset_y(),
            v.user_scroll_generation(),
            v.horizontal_scroll_px(),
        )
    });
    assert_eq!(
        gen2, gen0,
        "Shift+wheel must not bump user_scroll_generation"
    );
    assert!(
        (y2 - y0).abs() < 0.01,
        "Shift+wheel must not mutate vertical Y: before={y0}, after={y2}"
    );
    assert!(
        h2 > h1,
        "Shift+wheel with overflow must advance horizontal_scroll_px: {h1} -> {h2}"
    );

    // Genuine vertical wheel MUST still scroll Y and bump generation.
    vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    draw_frames(vcx, 2);
    let (y3, gen3) = vcx.read(|cx| {
        let v = view.read(cx);
        (v.global_scroll_offset_y(), v.user_scroll_generation())
    });
    assert!(
        y3 > y0 + 20.0,
        "vertical wheel must still scroll Y: {y0} -> {y3}"
    );
    assert!(
        gen3 > gen0,
        "vertical wheel must bump user_scroll_generation"
    );

    // Case B: WITHOUT horizontal overflow (`max_scroll == 0`), positioned mid-document.
    let short_content = (0..80)
        .map(|i| format!("short-{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir2, view2, vcx2) = open_source(&short_content, "hguard_no_overflow.txt", false, cx);
    vcx2.simulate_resize(size(px(640.0), px(300.0)));
    draw_frames(vcx2, 3);

    view2.update_in(vcx2, |v, _w, cx| {
        v.sync_to_real_line(30, 0.0, None, cx);
    });
    draw_frames(vcx2, 2);

    let (sy0, sgen0) = vcx2.read(|cx| {
        let v = view2.read(cx);
        (v.global_scroll_offset_y(), v.user_scroll_generation())
    });
    assert!(
        sy0 > 100.0,
        "precondition: positioned mid-document, got sy0={sy0}"
    );

    vcx2.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(-90.0), px(0.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    vcx2.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(120.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-75.0))),
        modifiers: Modifiers::shift(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    draw_frames(vcx2, 2);
    let (sy1, sgen1, sh1) = vcx2.read(|cx| {
        let v = view2.read(cx);
        (
            v.global_scroll_offset_y(),
            v.user_scroll_generation(),
            v.horizontal_scroll_px(),
        )
    });
    assert_eq!(
        sgen1, sgen0,
        "horizontal/Shift+wheel with no overflow must not bump user_scroll_generation"
    );
    assert!(
        (sy1 - sy0).abs() < 0.01,
        "horizontal/Shift+wheel with no overflow must not mutate vertical Y: before={sy0}, after={sy1}"
    );
    assert!(
        sh1.abs() < 0.01,
        "no overflow keeps horizontal_scroll_px at 0, got {sh1}"
    );
}

/// P1-F03: explicit navigation after `scroll_to_end()` in wrapped mode must clear stale EOF
/// stickiness so a subsequent width-changing resize keeps the jumped line instead of snapping to EOF.
#[gpui::test]
fn soft_wrap_navigate_after_scroll_to_end_does_not_snap_back_on_resize(cx: &mut TestAppContext) {
    let content = (0..40)
        .map(|i| format!("paragraph-{i:02} {}", "reflowword ".repeat(40)))
        .collect::<Vec<_>>()
        .join("\n");
    let (_dir, view, vcx) = open_source(&content, "eof_jump_resize.txt", true, cx);
    vcx.simulate_resize(size(px(360.0), px(260.0)));
    draw_frames(vcx, 5);

    // Trigger scroll_to_end() then immediately navigate away before any layout frame consumes EOF.
    view.update_in(vcx, |v, _w, cx| {
        v.scroll_to_end(cx);
        v.navigate_to_line_and_column(6, 0, cx);
    });
    vcx.simulate_resize(size(px(280.0), px(260.0)));
    draw_frames(vcx, 6);

    vcx.read(|cx| {
        let v = view.read(cx);
        let top = v.visible_top_line();
        assert!(
            !v.is_scrolled_to_end(),
            "resize after navigating away from EOF must not snap back to EOF (top={top})"
        );
        assert!(
            top <= 10,
            "viewport should remain near jumped line 6 after resize, got top={top}"
        );
    });

    // Repeat with an intervening layout frame after `scroll_to_end()`.
    view.update_in(vcx, |v, _w, cx| {
        v.scroll_to_end(cx);
    });
    draw_frames(vcx, 3);
    view.update_in(vcx, |v, _w, cx| {
        v.navigate_to_line_and_column(4, 0, cx);
    });
    vcx.simulate_resize(size(px(420.0), px(260.0)));
    draw_frames(vcx, 6);

    vcx.read(|cx| {
        let v = view.read(cx);
        let top = v.visible_top_line();
        assert!(
            !v.is_scrolled_to_end(),
            "resize after settled EOF + navigation must not snap back to EOF (top={top})"
        );
        assert!(
            top <= 8,
            "viewport should remain near jumped line 4 after resize, got top={top}"
        );
    });
}
