// @author kongweiguang

use gpui::{Modifiers, PinchEvent, ScrollDelta, ScrollEvent, TouchPhase, point, px};

use super::{
    DISCRETE_WHEEL_ZOOM_FACTOR, pinch_zoom_factor, wheel_zoom_factor, wheel_zoom_factor_from_pixels,
};

#[test]
fn pinch_factor_matches_native_scale_and_ignores_non_moved_or_invalid() {
    assert_eq!(
        pinch_zoom_factor(&PinchEvent {
            delta: 0.2,
            phase: TouchPhase::Started,
            ..PinchEvent::default()
        }),
        None
    );
    assert_eq!(
        pinch_zoom_factor(&PinchEvent {
            delta: f32::NAN,
            phase: TouchPhase::Moved,
            ..PinchEvent::default()
        }),
        None
    );
    let zoom_in = pinch_zoom_factor(&PinchEvent {
        delta: 0.15,
        phase: TouchPhase::Moved,
        ..PinchEvent::default()
    })
    .expect("pinch zoom in");
    assert!((zoom_in - 1.15).abs() < 1e-6);

    let clamped_low = pinch_zoom_factor(&PinchEvent {
        delta: -5.0,
        phase: TouchPhase::Moved,
        ..PinchEvent::default()
    })
    .expect("clamped pinch out");
    assert_eq!(clamped_low, 0.25);
}

#[test]
fn wheel_factor_is_positive_up_and_symmetric_for_lines_and_pixels() {
    let ctrl = Modifiers {
        control: true,
        ..Modifiers::default()
    };

    let line_up = wheel_zoom_factor(
        &ScrollEvent {
            delta: ScrollDelta::Lines(point(0.0, 3.0)),
            modifiers: ctrl,
            ..ScrollEvent::default()
        },
        px(28.0),
    )
    .expect("line up");
    let line_down = wheel_zoom_factor(
        &ScrollEvent {
            delta: ScrollDelta::Lines(point(0.0, -3.0)),
            modifiers: ctrl,
            ..ScrollEvent::default()
        },
        px(28.0),
    )
    .expect("line down");
    assert_eq!(line_up, DISCRETE_WHEEL_ZOOM_FACTOR);
    assert!((line_up * line_down - 1.0).abs() < 1e-5);

    let px_up = wheel_zoom_factor(
        &ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(0.0), px(36.0))),
            modifiers: ctrl,
            ..ScrollEvent::default()
        },
        px(28.0),
    )
    .expect("pixel up");
    let px_down = wheel_zoom_factor(
        &ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(0.0), px(-36.0))),
            modifiers: ctrl,
            ..ScrollEvent::default()
        },
        px(28.0),
    )
    .expect("pixel down");
    assert!(px_up > 1.0);
    assert!(px_down < 1.0);
    assert!((px_up * px_down - 1.0).abs() < 1e-5);

    let media_up = wheel_zoom_factor_from_pixels(px(84.0)).expect("media up");
    let media_down = wheel_zoom_factor_from_pixels(px(-84.0)).expect("media down");
    assert!(media_up > 1.0);
    assert!(media_down < 1.0);
    assert!((media_up * media_down - 1.0).abs() < 1e-5);
}
