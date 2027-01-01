// @author kongweiguang

//! Regression tests for `SplitViewHost` drag interactions, narrow-container adaptation, click reset sequences, and cross-window Escape isolation.

use std::sync::{Arc, Mutex};

use gmark_config::VisualAccessibilityPreferences;
use gmark_plugin_sdk::{
    SPLIT_VIEW_DEFAULT_RATIO, SPLIT_VIEW_DIVIDER_WIDTH, SPLIT_VIEW_MAX_RATIO, SPLIT_VIEW_MIN_RATIO,
    SplitViewHost,
};
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gpui::{
    AppContext as _, Bounds, Context, EmptyView, Entity, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};

/// Constrain SplitViewHost inside an 800px container, verifying the fullscreen capture layer indeed receives events outside the container.
struct ConstrainedSplitHost {
    host: Entity<SplitViewHost>,
}

impl Render for ConstrainedSplitHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(div().w(px(800.0)).h_full().child(self.host.clone()))
    }
}

/// Draw continuously and drain tasks so first measurement, width refresh, and drag overlays all converge to a stable frame.
fn draw_split_frames(visual_cx: &mut VisualTestContext) {
    for _ in 0..3 {
        visual_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual_cx.run_until_parked();
    }
}

/// Construct a left-button press event with the given click count.
fn mouse_down_event(position: Point<Pixels>, click_count: usize) -> MouseDownEvent {
    MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
        first_mouse: false,
    }
}

/// Construct a left-button drag or hover move event.
fn mouse_move_event(position: Point<Pixels>, dragging: bool) -> MouseMoveEvent {
    MouseMoveEvent {
        position,
        pressed_button: dragging.then_some(MouseButton::Left),
        modifiers: Modifiers::none(),
    }
}

/// Construct a left-button release event with the given click count.
fn mouse_up_event(position: Point<Pixels>, click_count: usize) -> MouseUpEvent {
    MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
    }
}

/// Assert both panels in a narrow container are balanced and fully within the content bounds.
fn assert_balanced_without_overflow(
    container: Bounds<Pixels>,
    left: Bounds<Pixels>,
    right: Bounds<Pixels>,
) {
    let left_w = f32::from(left.size.width);
    let right_w = f32::from(right.size.width);
    assert!(left_w > 0.0 && right_w > 0.0);
    assert!(
        (left_w - right_w).abs() < 1.0,
        "narrow host should balance panes at 0.5, got left={left_w}, right={right_w}"
    );
    assert!(f32::from(left.origin.x) >= f32::from(container.origin.x));
    assert!(
        f32::from(right.origin.x) + right_w
            <= f32::from(container.origin.x) + f32::from(container.size.width) + 0.5,
        "narrow panes must stay inside container without horizontal overflow"
    );
}

#[gpui::test]
fn split_view_host_supports_divider_width_and_ratio_persistence_callback(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);

    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("test-split", left, right, 0.5)
            .with_divider_width(9.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });

    visual_cx.update(|_window, cx| {
        assert_eq!(host.read(cx).divider_width(), 9.0);
        host.update(cx, |h, cx| {
            h.set_ratio(0.68, cx);
            h.set_ratio(0.99, cx);
        });
        assert!((host.read(cx).ratio() - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);
    });

    let recorded = persisted.lock().expect("lock persisted");
    assert_eq!(recorded.len(), 2);
    assert!((recorded[0] - 0.68).abs() < 0.001);
    assert!((recorded[1] - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);
}

#[gpui::test]
fn split_view_host_click_sequence_resets_once_and_never_rearms_on_triple_click(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("reset-split", left, right, 0.5)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);
    visual_cx.update(|_window, cx| {
        host.update(cx, |host, cx| host.set_ratio(0.72, cx));
    });
    draw_split_frames(visual_cx);
    persisted.lock().expect("lock persisted").clear();

    // Click 1 arms and then releases without movement, which must not persist anything.
    let divider = visual_cx
        .debug_bounds("reset-split-divider")
        .expect("divider bounds");
    let click_position = divider.center();
    visual_cx.simulate_event(mouse_down_event(click_position, 1));
    assert!(host.read_with(visual_cx, |host, _| host.is_dragging()));
    visual_cx.simulate_event(mouse_up_event(click_position, 1));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!(persisted.lock().expect("lock persisted").is_empty());
    draw_split_frames(visual_cx);

    // Click 2 cancels any session and resets the durable preference exactly once.
    let divider = visual_cx
        .debug_bounds("reset-split-divider")
        .expect("divider bounds before double click");
    let click_position = divider.center();
    visual_cx.simulate_event(mouse_down_event(click_position, 2));
    visual_cx.simulate_event(mouse_up_event(click_position, 2));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!(
        (host.read_with(visual_cx, |host, _| host.ratio()) - SPLIT_VIEW_DEFAULT_RATIO).abs()
            < 0.001
    );
    let recorded = persisted.lock().expect("lock persisted").clone();
    assert_eq!(recorded.len(), 1);
    assert!((recorded[0] - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    draw_split_frames(visual_cx);

    // Click 3 neither rearms dragging nor emits another reset callback.
    let divider = visual_cx
        .debug_bounds("reset-split-divider")
        .expect("divider bounds before triple click");
    let click_position = divider.center();
    visual_cx.simulate_event(mouse_down_event(click_position, 3));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    visual_cx.simulate_event(mouse_up_event(click_position, 3));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert_eq!(persisted.lock().expect("lock persisted").len(), 1);
}

#[gpui::test]
fn split_view_host_first_and_resized_narrow_render_preserve_preference(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("narrow-split", left, right, 0.85).with_divider_width(7.0)
    });

    // The very first measured frame is already narrow and starts from a non-balanced preference.
    visual_cx.simulate_resize(size(px(280.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    assert_balanced_without_overflow(
        visual_cx
            .debug_bounds("narrow-split-container")
            .expect("narrow container bounds"),
        visual_cx
            .debug_bounds("narrow-split-left")
            .expect("narrow left pane bounds"),
        visual_cx
            .debug_bounds("narrow-split-right")
            .expect("narrow right pane bounds"),
    );

    // Widening restores the durable preference without any programmatic ratio write.
    visual_cx.simulate_resize(size(px(1200.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - 0.85).abs() < 0.001);

    // A subsequent 1200 -> 280 resize also refreshes stale measured geometry and min_w.
    visual_cx.simulate_resize(size(px(280.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    assert_balanced_without_overflow(
        visual_cx
            .debug_bounds("narrow-split-container")
            .expect("resized narrow container bounds"),
        visual_cx
            .debug_bounds("narrow-split-left")
            .expect("resized narrow left pane bounds"),
        visual_cx
            .debug_bounds("narrow-split-right")
            .expect("resized narrow right pane bounds"),
    );
}

#[gpui::test]
fn split_view_host_locked_narrow_drag_preserves_ratio_without_callback(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("locked-split", left, right, 0.85)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(280.0), px(300.0)));
    draw_split_frames(visual_cx);

    let divider = visual_cx
        .debug_bounds("locked-split-divider")
        .expect("locked divider bounds");
    let start = divider.center();
    visual_cx.simulate_event(mouse_down_event(start, 1));
    assert!(host.read_with(visual_cx, |host, _| host.is_dragging()));
    draw_split_frames(visual_cx);
    assert!(
        visual_cx
            .debug_bounds("locked-split-drag-backdrop")
            .is_some()
    );

    // Movement while effective_ratio_bounds(280) is None is a complete no-op.
    let moved = point(px(250.0), start.y);
    visual_cx.simulate_event(mouse_move_event(moved, true));
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());
    visual_cx.simulate_event(mouse_up_event(moved, 1));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.85).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // Widening restores 0.85, and neither the locked drag nor resize ever persisted.
    draw_split_frames(visual_cx);
    visual_cx.simulate_resize(size(px(1200.0), px(300.0)));
    draw_split_frames(visual_cx);
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.85).abs() < 0.001);
    assert!((effective - 0.85).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());
}

#[gpui::test]
fn split_view_host_fullscreen_backdrop_previews_outside_and_commits_once(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let mut host_slot: Option<Entity<SplitViewHost>> = None;
    let (_root, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        let host = cx.new(|_| {
            SplitViewHost::new("capture-split", left, right, 0.5)
                .with_divider_width(7.0)
                .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                    persisted_clone.lock().expect("lock persisted").push(ratio);
                }))
        });
        host_slot = Some(host.clone());
        ConstrainedSplitHost { host }
    });
    let host = host_slot.expect("constrained split host entity");
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);

    let container = visual_cx
        .debug_bounds("capture-split-container")
        .expect("capture container bounds");
    assert!((f32::from(container.size.width) - 800.0).abs() < 1.0);
    let divider = visual_cx
        .debug_bounds("capture-split-divider")
        .expect("capture divider bounds");
    // Grab one pixel from the divider's left edge rather than its center.
    let grab = point(divider.origin.x + px(1.0), divider.center().y);
    let start_ratio = host.read_with(visual_cx, |host, _| host.split_state().effective_ratio());
    visual_cx.simulate_event(mouse_down_event(grab, 1));
    draw_split_frames(visual_cx);

    let backdrop = visual_cx
        .debug_bounds("capture-split-drag-backdrop")
        .expect("fullscreen drag backdrop bounds");
    assert!(f32::from(backdrop.size.width) >= 1199.0);
    assert!(f32::from(backdrop.size.width) > f32::from(container.size.width));

    // A zero-delta first move proves the grab offset does not make the divider jump.
    visual_cx.simulate_event(mouse_move_event(grab, true));
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio()) - start_ratio)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.5).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // An ordinary dragging move updates only preview geometry and the rendered left pane.
    let available = 800.0 - SPLIT_VIEW_DIVIDER_WIDTH;
    let inside = point(grab.x + px(80.0), grab.y);
    visual_cx.simulate_event(mouse_move_event(inside, true));
    let expected_inside = start_ratio + 80.0 / available;
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio())
            - expected_inside)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.5).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());
    draw_split_frames(visual_cx);
    let left = visual_cx
        .debug_bounds("capture-split-left")
        .expect("preview left pane bounds");
    assert!((f32::from(left.size.width) - expected_inside * available).abs() < 1.0);

    // This point is outside the 800px container but inside the 1200px capture backdrop.
    let outside = point(px(1000.0), grab.y);
    assert!(f32::from(outside.x) > f32::from(container.origin.x) + 800.0);
    visual_cx.simulate_event(mouse_move_event(outside, true));
    let lower = (160.0 / available).max(SPLIT_VIEW_MIN_RATIO);
    let upper = (1.0 - 160.0 / available).min(SPLIT_VIEW_MAX_RATIO);
    let raw_outside = start_ratio + (f32::from(outside.x) - f32::from(grab.x)) / available;
    let expected_outside = raw_outside.clamp(lower, upper);
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio())
            - expected_outside)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.5).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // Release outside commits once; a duplicate release cannot emit a second callback.
    visual_cx.simulate_event(mouse_up_event(outside, 1));
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - expected_outside).abs() < 0.001);
    let recorded = persisted.lock().expect("lock persisted").clone();
    assert_eq!(recorded.len(), 1);
    assert!((recorded[0] - expected_outside).abs() < 0.001);
    visual_cx.simulate_event(mouse_up_event(outside, 1));
    assert_eq!(persisted.lock().expect("lock persisted").len(), 1);
    draw_split_frames(visual_cx);
    assert!(
        visual_cx
            .debug_bounds("capture-split-drag-backdrop")
            .is_none()
    );
}

#[gpui::test]
fn split_view_host_escape_cancels_preview_without_callback(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("escape-split", left, right, 0.65)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);

    let divider = visual_cx
        .debug_bounds("escape-split-divider")
        .expect("escape divider bounds");
    let start = divider.center();
    visual_cx.simulate_event(mouse_down_event(start, 1));
    draw_split_frames(visual_cx);
    let moved = point(start.x - px(120.0), start.y);
    visual_cx.simulate_event(mouse_move_event(moved, true));
    let expected_preview = 0.65 - 120.0 / (1200.0 - SPLIT_VIEW_DIVIDER_WIDTH);
    assert!(
        (host.read_with(visual_cx, |host, _| host.split_state().effective_ratio())
            - expected_preview)
            .abs()
            < 0.001
    );
    assert!((host.read_with(visual_cx, |host, _| host.ratio()) - 0.65).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    visual_cx.simulate_keystrokes("escape");
    assert!(!host.read_with(visual_cx, |host, _| host.is_dragging()));
    let (preferred, effective) = host.read_with(visual_cx, |host, _| {
        (host.ratio(), host.split_state().effective_ratio())
    });
    assert!((preferred - 0.65).abs() < 0.001);
    assert!((effective - 0.65).abs() < 0.001);
    assert!(persisted.lock().expect("lock persisted").is_empty());

    // A later physical release after cancellation is also unable to commit the discarded preview.
    visual_cx.simulate_event(mouse_up_event(moved, 1));
    assert!(persisted.lock().expect("lock persisted").is_empty());
    draw_split_frames(visual_cx);
    assert!(
        visual_cx
            .debug_bounds("escape-split-drag-backdrop")
            .is_none()
    );
}

/// P0-6B regression: the boundary probe must schedule corrective redraws through `request_animation_frame()`,
/// rather than `Window::refresh()`, which is ignored during the paint phase.
#[gpui::test]
fn split_view_host_bounds_probe_schedules_next_frame_redraw(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("raf-split", left, right, 0.5).with_divider_width(7.0)
    });

    // The first paint triggers the `None -> Some` measurement; the probe should schedule a next-frame callback.
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // `request_animation_frame()` pushes callbacks into `next_frame_callbacks`;
    // `simulate_next_frame` simulates the platform frame loop delivering these callbacks.
    let callbacks_run = visual_cx.update(|window, cx| window.simulate_next_frame(cx));
    assert!(
        callbacks_run > 0,
        "bounds probe must schedule a next-frame callback via request_animation_frame()"
    );
    visual_cx.run_until_parked();

    // After delivery and repainting, the measurement slot should be updated and the layout stable.
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual_cx.run_until_parked();
    let measured = host.read_with(visual_cx, |host, _| host.split_state().bounds());
    assert!(
        measured.is_some(),
        "bounds slot must be populated after probe"
    );

    // When width changes by more than 0.5px triggering again, another next frame should be scheduled.
    visual_cx.simulate_resize(size(px(800.0), px(600.0)));
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let callbacks_run = visual_cx.update(|window, cx| window.simulate_next_frame(cx));
    assert!(
        callbacks_run > 0,
        "width change must schedule another next-frame callback"
    );
    visual_cx.run_until_parked();

    // No repeat scheduling should occur without real size changes (guard condition limits at most once per size change).
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let callbacks_run = visual_cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(
        callbacks_run, 0,
        "no size change means no additional next-frame callback"
    );
}

/// P1 regression: the Escape interceptor must be scoped by the `WindowId` that initiated the drag.
/// Pressing Escape in window 2 must not cancel window 1's drag; only pressing Escape in window 1 cleanly cancels.
#[gpui::test]
fn split_view_host_escape_interceptor_is_scoped_to_originating_window(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    // Window 1: hosts the SplitViewHost and initiates the drag.
    let window1 = cx.add_window(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("scoped-escape-split", left, right, 0.6).with_divider_width(7.0)
    });
    let host = window1.root(cx).expect("window 1 root view");
    let mut visual_cx1 = VisualTestContext::from_window(window1.into(), cx);
    visual_cx1.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(&mut visual_cx1);

    // Window 2: unrelated window, used to verify cross-window Escape does not wrongly cancel.
    let window2 = cx.add_window(|_window, _cx| EmptyView);
    let mut visual_cx2 = VisualTestContext::from_window(window2.into(), cx);
    visual_cx2.simulate_resize(size(px(800.0), px(600.0)));
    visual_cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual_cx2.run_until_parked();

    // Start dragging in window 1.
    let divider = visual_cx1
        .debug_bounds("scoped-escape-split-divider")
        .expect("scoped divider bounds");
    let start = divider.center();
    visual_cx1.simulate_event(mouse_down_event(start, 1));
    assert!(
        host.read_with(&visual_cx1, |host, _| host.is_dragging()),
        "drag must be active in window 1"
    );
    draw_split_frames(&mut visual_cx1);

    // Press Escape in window 2: window 1's drag must stay active.
    visual_cx2.simulate_keystrokes("escape");
    assert!(
        host.read_with(&visual_cx1, |host, _| host.is_dragging()),
        "Escape in window 2 must NOT cancel window 1 drag (WindowId-scoped interceptor)"
    );

    // Press Escape in window 1: the drag must cleanly cancel without persisting.
    visual_cx1.simulate_keystrokes("escape");
    assert!(
        !host.read_with(&visual_cx1, |host, _| host.is_dragging()),
        "Escape in window 1 must cancel the drag"
    );
    assert!(
        (host.read_with(&visual_cx1, |host, _| host.ratio()) - 0.6).abs() < 0.001,
        "cancelled drag must not mutate the durable ratio"
    );
    draw_split_frames(&mut visual_cx1);
    assert!(
        visual_cx1
            .debug_bounds("scoped-escape-split-drag-backdrop")
            .is_none(),
        "drag backdrop must be gone after cancellation"
    );
}

/// Receiving a keyless move event (`dragging: false`) during dragging must cancel the active drag rather than ignore or wrongly commit it.
#[gpui::test]
fn split_view_host_buttonless_mouse_move_cancels_active_drag(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("buttonless-split", left, right, 0.5)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);

    let divider = visual_cx
        .debug_bounds("buttonless-split-divider")
        .expect("divider bounds");
    let start = divider.center();
    visual_cx.simulate_event(mouse_down_event(start, 1));
    draw_split_frames(visual_cx);
    let moved = point(start.x + px(120.0), start.y);
    visual_cx.simulate_event(mouse_move_event(moved, true));
    assert!(host.read_with(visual_cx, |h, _| h.is_dragging()));

    // Simulates the keyless move produced when releasing the button outside the window and then re-entering it.
    visual_cx.simulate_event(mouse_move_event(moved, false));
    assert!(
        !host.read_with(visual_cx, |h, _| h.is_dragging()),
        "buttonless mouse move must cancel active SplitViewHost drag"
    );
    assert!(
        (host.read_with(visual_cx, |h, _| h.ratio()) - 0.5).abs() < 0.001,
        "cancelled drag must keep durable ratio unchanged"
    );
    assert!(
        (host.read_with(visual_cx, |h, _| h.split_state().effective_ratio()) - 0.5).abs() < 0.001,
        "cancelled drag must revert preview ratio"
    );
    assert!(persisted.lock().expect("lock persisted").is_empty());
}

/// When a fast drag directly receives `mouse_up` (skipping intermediate `mouse_move`s), the release point coordinates should still be fed in and committed once.
#[gpui::test]
fn split_view_host_mouse_up_applies_final_position_before_commit(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let persisted: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let persisted_clone = Arc::clone(&persisted);
    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("final-up-split", left, right, 0.5)
            .with_divider_width(7.0)
            .with_on_ratio_changed(Arc::new(move |ratio, _cx| {
                persisted_clone.lock().expect("lock persisted").push(ratio);
            }))
    });
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);

    let divider = visual_cx
        .debug_bounds("final-up-split-divider")
        .expect("divider bounds");
    let start = divider.center();
    let release = point(start.x + px(150.0), start.y);
    visual_cx.simulate_event(mouse_down_event(start, 1));
    visual_cx.simulate_event(mouse_up_event(release, 1));

    let expected = 0.5 + 150.0 / (1200.0 - SPLIT_VIEW_DIVIDER_WIDTH);
    assert!(
        (host.read_with(visual_cx, |h, _| h.ratio()) - expected).abs() < 0.002,
        "mouse_up must apply final coordinate before commit"
    );
    assert_eq!(persisted.lock().expect("lock persisted").len(), 1);
}

/// When a new resize owner in the same window takes over `ResizeDragCoordinator`, the old `SplitViewHost` drag must be cancelled.
#[gpui::test]
fn split_view_host_yields_single_owner_via_coordinator(cx: &mut TestAppContext) {
    use gmark_ui::resize_drag::ResizeDragCoordinator;

    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let (host, visual_cx) = cx.add_window_view(|_window, cx| {
        let left = cx.new(|_| EmptyView).into();
        let right = cx.new(|_| EmptyView).into();
        SplitViewHost::new("coord-split", left, right, 0.5).with_divider_width(7.0)
    });
    visual_cx.simulate_resize(size(px(1200.0), px(600.0)));
    draw_split_frames(visual_cx);

    let divider = visual_cx
        .debug_bounds("coord-split-divider")
        .expect("divider bounds");
    visual_cx.simulate_event(mouse_down_event(divider.center(), 1));
    assert!(host.read_with(visual_cx, |h, _| h.is_dragging()));

    visual_cx.update(|window, cx| {
        let window_id = window.window_handle().window_id();
        let token = ResizeDragCoordinator::begin(window, cx, |_| {});
        assert!(!host.read(cx).is_dragging());
        assert!(ResizeDragCoordinator::end(window_id, token, cx));
    });
}
