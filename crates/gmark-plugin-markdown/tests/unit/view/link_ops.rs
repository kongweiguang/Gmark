// @author kongweiguang

use super::*;
use gpui::{point, px, size};

/// The anchor preferentially hugs the cursor rather than the block bottom; when bottom space is insufficient, flip above the cursor.
#[test]
fn completion_overlay_anchor_tracks_caret_and_flips_up_near_viewport_bottom() {
    let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
    let lower = Bounds::new(point(px(120.0), px(540.0)), size(px(1.0), px(20.0)));
    let (x, y) = completion_overlay_anchor(Some(lower), None, Some(viewport), 6);
    assert_eq!(x, 120.0);
    assert!(y < 540.0, "menu should expand above caret, got y={y}");

    let upper = Bounds::new(point(px(120.0), px(80.0)), size(px(1.0), px(20.0)));
    let (_, y) = completion_overlay_anchor(Some(upper), None, Some(viewport), 6);
    assert!(y > 100.0, "menu should open below caret, got y={y}");
}

/// Falls back to block bounds when cursor geometry is missing, and avoids out-of-range computation while keeping an observable default anchor when the viewport is missing.
#[test]
fn completion_overlay_anchor_falls_back_without_cursor_or_viewport() {
    assert_eq!(
        completion_overlay_anchor(None, None, None, 1),
        (120.0, 200.0)
    );
    let block = Bounds::new(point(px(40.0), px(300.0)), size(px(200.0), px(24.0)));
    let (x, y) = completion_overlay_anchor(None, Some(block), None, 2);
    assert_eq!(x, 40.0);
    assert_eq!(y, 328.0);
}
