// @author kongweiguang

//! Regression tests for the GPUI `List` vertical padding, bottom alignment, and wheel contracts.

use gpui::{ListAlignment, ListState, TestAppContext, px, size};

use super::RawListHost;

/// Low-level GPUI `List`: backfills preceding items when `padding.top > 0` and `offset_in_item < padding.top`,
/// and `bounds_for_item` strictly matches the real painted position (including `padding.top`).
#[gpui::test]
fn list_padding_top_fills_leading_item_and_bounds_for_item_matches_paint(cx: &mut TestAppContext) {
    let state = ListState::new(20, ListAlignment::Top, px(0.0));
    let rendered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let last_visible_range = std::rc::Rc::new(std::cell::RefCell::new(0..0));
    let range_for_handler = last_visible_range.clone();
    state.set_scroll_handler(move |event, _, _| {
        *range_for_handler.borrow_mut() = event.visible_range.clone();
    });
    let host_state = state.clone();
    let host_rendered = rendered.clone();
    let (_, vcx) = cx.add_window_view(|_, _| RawListHost {
        state: host_state,
        item_height: 40.0,
        pad_top: 24.0,
        pad_bottom: 24.0,
        rendered_indices: host_rendered,
    });
    vcx.simulate_resize(size(px(800.0), px(600.0)));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    state.scroll_to_end();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let top = state.logical_scroll_top();
    assert_eq!(top.item_ix, 6);
    assert_eq!(top.offset_in_item, px(8.0));
    assert!(
        rendered.borrow().contains(&5),
        "item 5 must be filled above item 6 when padding.top (24) > offset_in_item (8), got {:?}",
        *rendered.borrow()
    );
    assert_eq!(
        state.item_is_above_viewport(5),
        Some(false),
        "filled leading item 5 must not be reported as above viewport"
    );
    // `ListState::scroll_handler` only fires on the scroll-event path; dispatch one final zero-delta wheel event at the end to verify `visible_range`.
    vcx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(100.0), px(100.0)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-1.0))),
        ..Default::default()
    });
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        last_visible_range.borrow().contains(&5),
        "visible_range must include filled leading item 5, got {:?}",
        *last_visible_range.borrow()
    );
    let viewport = state.viewport_bounds();
    let b6 = state.bounds_for_item(6).expect("bounds for item 6");
    assert!(
        (f32::from(b6.top()) - (f32::from(viewport.top()) + 24.0 - 8.0)).abs() < 0.5,
        "bounds_for_item(6) must include padding.top: {b6:?}, viewport={viewport:?}"
    );
    let b19 = state.bounds_for_item(19).expect("bounds for item 19");
    assert!(
        (f32::from(b19.bottom()) - (f32::from(viewport.bottom()) - 24.0)).abs() < 0.5,
        "last item must finish cleanly above bottom padding: {b19:?}, viewport={viewport:?}"
    );
}

/// In a short window with typewriter mode on (`padding.top + padding.bottom >= height`), the list must not blank out.
#[gpui::test]
fn typewriter_mode_short_window_keeps_items_rendered(cx: &mut TestAppContext) {
    let state = ListState::new(30, ListAlignment::Top, px(0.0));
    let rendered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let host_state = state.clone();
    let host_rendered = rendered.clone();
    let (_, vcx) = cx.add_window_view(|_, _| RawListHost {
        state: host_state,
        item_height: 36.0,
        pad_top: 180.0,
        pad_bottom: 224.0,
        rendered_indices: host_rendered,
    });
    vcx.simulate_resize(size(px(800.0), px(400.0)));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        !rendered.borrow().is_empty(),
        "items must remain rendered even when padding.top + padding.bottom > viewport height"
    );
    // Short-window typewriter mode scrolled to the end: 30 * 36 + 180 + 224 - 400 = 1084px, and the last item is visible above the bottom padding.
    state.scroll_to_end();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let viewport = state.viewport_bounds();
    let offset_y = f32::from(state.scroll_px_offset_for_scrollbar().y);
    let expected_eof_offset = -(30.0 * 36.0 + 180.0 + 224.0 - 400.0);
    assert!(
        (offset_y - expected_eof_offset).abs() < 0.5,
        "short typewriter list must reach exact EOF offset: got={offset_y}, expected={expected_eof_offset}"
    );
    assert_eq!(
        state.is_scrolled_to_end(),
        Some(true),
        "short typewriter list must report is_scrolled_to_end() == Some(true)"
    );
    let last_bounds = state
        .bounds_for_item(29)
        .expect("last item must have bounds");
    assert!(
        (f32::from(last_bounds.bottom()) - (f32::from(viewport.bottom()) - 224.0)).abs() < 0.5
            && last_bounds.bottom() > viewport.top()
            && last_bounds.top() < viewport.bottom(),
        "last item must be visible cleanly above bottom padding: last_bounds={last_bounds:?}, viewport={viewport:?}"
    );
}

/// P1-R1 regression: in short-window typewriter mode at EOF, consecutive small upward wheel ticks (2px x 3) must leave EOF stably.
#[gpui::test]
fn typewriter_mode_short_window_small_upward_wheel_leaves_eof(cx: &mut TestAppContext) {
    let state = ListState::new(30, ListAlignment::Top, px(0.0));
    let rendered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let host_state = state.clone();
    let host_rendered = rendered.clone();
    let (_, vcx) = cx.add_window_view(|_, _| RawListHost {
        state: host_state,
        item_height: 36.0,
        pad_top: 180.0,
        pad_bottom: 224.0,
        rendered_indices: host_rendered,
    });
    vcx.simulate_resize(size(px(800.0), px(400.0)));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    state.scroll_to_end();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let eof_y = f32::from(state.scroll_px_offset_for_scrollbar().y);
    assert_eq!(
        state.is_scrolled_to_end(),
        Some(true),
        "short typewriter list must begin at EOF before upward wheel input"
    );

    for step in 1..=3 {
        vcx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(200.0), px(200.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(2.0))),
            ..Default::default()
        });
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let cur_y = f32::from(state.scroll_px_offset_for_scrollbar().y);
        assert!(
            cur_y > eof_y + (step as f32 * 2.0) - 0.75,
            "step {step} upward wheel (2px) must move up from EOF: eof_y={eof_y}, cur_y={cur_y}"
        );
    }

    let after_y = f32::from(state.scroll_px_offset_for_scrollbar().y);
    assert_eq!(
        state.is_scrolled_to_end(),
        Some(false),
        "after 3×2px upward wheel scrolls from EOF, is_scrolled_to_end must be false (after_y={after_y}, eof_y={eof_y})"
    );
}

/// P1-R2 regression: with `ListAlignment::Bottom` and `scroll_anchor == None` plus vertical padding,
/// `bounds_for_item` and `scroll_px_offset_for_scrollbar` must stay consistent.
#[gpui::test]
fn list_bottom_alignment_with_padding_agrees_between_bounds_and_scrollbar(cx: &mut TestAppContext) {
    let item_count = 20usize;
    let item_height = 40.0f32;
    let pad_top = 24.0f32;
    let pad_bottom = 24.0f32;
    let viewport_h = 300.0f32;
    let state = ListState::new(item_count, ListAlignment::Bottom, px(0.0));
    let rendered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let host_state = state.clone();
    let host_rendered = rendered.clone();
    let (_, vcx) = cx.add_window_view(|_, _| RawListHost {
        state: host_state,
        item_height,
        pad_top,
        pad_bottom,
        rendered_indices: host_rendered,
    });
    vcx.simulate_resize(size(px(800.0), px(viewport_h)));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let content_height = item_count as f32 * item_height + pad_top + pad_bottom;
    let expected_scroll_y = -(content_height - viewport_h);
    let actual_scroll_y = f32::from(state.scroll_px_offset_for_scrollbar().y);
    assert!(
        (actual_scroll_y - expected_scroll_y).abs() < 0.5,
        "bottom-aligned scrollbar offset mismatch: actual={actual_scroll_y}, expected={expected_scroll_y}"
    );
    assert_eq!(state.is_scrolled_to_end(), Some(true));

    let viewport = state.viewport_bounds();
    let last_bounds = state
        .bounds_for_item(item_count - 1)
        .expect("last item must be measured");
    let expected_last_top = f32::from(viewport.top())
        + pad_top
        + (item_count - 1) as f32 * item_height
        + actual_scroll_y;
    let expected_last_bottom = f32::from(viewport.bottom()) - pad_bottom;
    assert!(
        (f32::from(last_bounds.top()) - expected_last_top).abs() < 0.5,
        "bounds_for_item(last).top must agree with scrollbar offset: got={}, expected={expected_last_top}, scroll_y={actual_scroll_y}",
        f32::from(last_bounds.top())
    );
    assert!(
        (f32::from(last_bounds.bottom()) - expected_last_bottom).abs() < 0.5,
        "bounds_for_item(last).bottom must clear bottom padding: got={}, expected={expected_last_bottom}",
        f32::from(last_bounds.bottom())
    );
}

/// P1-R2 regression: when the wheel hits bottom in a bottom-aligned list, `ListScrollEvent::visible_range` must not be empty (e.g. `20..20`);
/// it must report the actually visible trailing item range (e.g. `13..20` / `16..20`).
#[gpui::test]
fn list_bottom_alignment_wheel_at_bottom_reports_non_empty_visible_range(cx: &mut TestAppContext) {
    let state = ListState::new(20, ListAlignment::Bottom, px(0.0));
    let rendered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let last_range = std::rc::Rc::new(std::cell::RefCell::new(0..0));
    let range_for_handler = last_range.clone();
    state.set_scroll_handler(move |event, _, _| {
        *range_for_handler.borrow_mut() = event.visible_range.clone();
    });
    let host_state = state.clone();
    let host_rendered = rendered.clone();
    let (_, vcx) = cx.add_window_view(|_, _| RawListHost {
        state: host_state,
        item_height: 40.0,
        pad_top: 0.0,
        pad_bottom: 0.0,
        rendered_indices: host_rendered,
    });
    vcx.simulate_resize(size(px(800.0), px(160.0)));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(state.is_scrolled_to_end(), Some(true));

    vcx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(100.0), px(80.0)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-40.0))),
        ..Default::default()
    });
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let reported = last_range.borrow().clone();
    assert_eq!(
        reported,
        16..20,
        "bottom-aligned list wheel event at EOF must report non-empty visible range 16..20, got {reported:?}"
    );
}
