// @author kongweiguang

//! A unified gesture scaling mechanism for the entire application (both two-finger pinch gestures, and `Ctrl`/`Cmd` + scroll wheel/touchpad operations).
//!
//! Combining discrete scrolling, high-precision pixel-based scrolling mechanisms, and the native
//! `PinchEvent` scaling functionality into a single solution. This ensures that JSON graphs,
//! images, SVG files, PDFs, and large Mermaid diagrams all maintain consistent scaling directions,
//! symmetry, and responsiveness.

use gpui::{PinchEvent, Pixels, ScrollDelta, ScrollEvent, TouchPhase};

/// Discrete mouse wheel zoom levels: scroll up `×1.12` times, scroll down `÷1.12` times.
pub const DISCRETE_WHEEL_ZOOM_FACTOR: f32 = 1.12;
const MIN_PINCH_DELTA: f32 = 1e-5;
const MIN_WHEEL_DELTA_PX: f32 = 0.01;
const PIXEL_SCROLL_DOUBLING_PX: f32 = 400.0;
const PIXEL_WHEEL_DOUBLING_PX: f32 = 500.0;

/// Convert the original mixing incremental value `delta` (`scale_delta - 1.0`) to a single-frame safe scaling factor.
///
/// Both DirectManipulation and macOS `magnifyWithEvent` report gestures in an incremental manner
/// based on relative proportions. Using `1.0 + delta` directly can maintain a 1:1 ratio between
/// hand movements. Abnormal inputs (non-finite values or extreme jumps) are protected from being
/// processed here.
#[must_use]
pub fn pinch_zoom_factor_from_delta(delta: f32) -> Option<f32> {
    if !delta.is_finite() || delta.abs() < MIN_PINCH_DELTA {
        return None;
    }
    Some((1.0 + delta).clamp(0.25, 4.0))
}

/// Extract the scaling factor of this gesture frame from GPUI `PinchEvent`; return `None` for non `Moved` stages or zero increments.
#[must_use]
pub fn pinch_zoom_factor(event: &PinchEvent) -> Option<f32> {
    if event.phase != TouchPhase::Moved {
        return None;
    }
    pinch_zoom_factor_from_delta(event.delta)
}

/// Convert the vertical pixel displacement of the `Ctrl`/`Cmd` scroll bars into a symmetric scaling factor. (`delta_y > 0` means magnification, while `< 0` means reduction.)
///
/// Using `2^(dy / 500)` instead of linear scaling: Up/down scrolling operates in a precise
/// counterbalance manner (without any repeated scaling or drifting). This approach ensures
/// consistent visual step size regardless of the zoom level.
#[must_use]
pub fn wheel_zoom_factor_from_pixels(delta_y: Pixels) -> Option<f32> {
    let dy = f32::from(delta_y);
    if !dy.is_finite() || dy.abs() <= MIN_WHEEL_DELTA_PX {
        return None;
    }
    let exponent = (dy / PIXEL_WHEEL_DOUBLING_PX).clamp(-2.0, 2.0);
    Some(2.0_f32.powf(exponent))
}

/// Extract the scaling factor of `Ctrl`/`Cmd` from `ScrollEvent`.
///
/// - Use the mouse wheel to zoom in or out at a fixed ratio of `1.12` / `1/1.12`.
/// - Precise touchpad `Ctrl` + double-finger scrolling (`ScrollDelta::Pixels`). Send small pixel
///   increments at high frequencies. Continuously scale up or down according to the symmetric
///   exponent `2^(dy / 400)`, to avoid hitting the scaling boundary or experiencing erratic movement.
#[must_use]
pub fn wheel_zoom_factor(event: &ScrollEvent, line_height: Pixels) -> Option<f32> {
    if !(event.modifiers.control || event.modifiers.platform) {
        return None;
    }
    let dy = f32::from(event.delta.pixel_delta(line_height).y);
    if !dy.is_finite() || dy.abs() <= MIN_WHEEL_DELTA_PX {
        return None;
    }
    let factor = match event.delta {
        ScrollDelta::Lines(_) => {
            if dy > 0.0 {
                DISCRETE_WHEEL_ZOOM_FACTOR
            } else {
                1.0 / DISCRETE_WHEEL_ZOOM_FACTOR
            }
        }
        ScrollDelta::Pixels(_) => 2.0_f32.powf((dy / PIXEL_SCROLL_DOUBLING_PX).clamp(-2.0, 2.0)),
    };
    Some(factor)
}

#[cfg(test)]
#[path = "../tests/unit/zoom_gesture.rs"]
mod tests;
