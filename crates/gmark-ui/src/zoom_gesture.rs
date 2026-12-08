// @author kongweiguang

//! 全应用统一的缩放手势倍率换算（触摸板双指捏合与 `Ctrl`/`Cmd` + 滚轮/触摸板滚动）。
//!
//! 将离散滚轮、高精度像素滚动和原生 `PinchEvent` 的倍率换算收敛到单一实现，保证
//! JSON Graph、图片、SVG、PDF 与 Mermaid 大图弹窗具有一致的缩放方向、对称性与跟手度。

use gpui::{PinchEvent, Pixels, ScrollDelta, ScrollEvent, TouchPhase};

/// 离散鼠标滚轮每档缩放倍率（向上滚 `×1.12`，向下滚 `÷1.12`）。
pub const DISCRETE_WHEEL_ZOOM_FACTOR: f32 = 1.12;
const MIN_PINCH_DELTA: f32 = 1e-5;
const MIN_WHEEL_DELTA_PX: f32 = 0.01;
const PIXEL_SCROLL_DOUBLING_PX: f32 = 400.0;
const PIXEL_WHEEL_DOUBLING_PX: f32 = 500.0;

/// 将原始捏合增量 `delta`（`scale_delta - 1.0`）换算为单帧安全缩放倍率。
///
/// DirectManipulation 与 macOS `magnifyWithEvent` 均以相对比例增量上报手势，
/// 直接使用 `1.0 + delta` 可保持 1:1 跟手度；异常输入（非有限值或极端跳变）在此统一防护。
#[must_use]
pub fn pinch_zoom_factor_from_delta(delta: f32) -> Option<f32> {
    if !delta.is_finite() || delta.abs() < MIN_PINCH_DELTA {
        return None;
    }
    Some((1.0 + delta).clamp(0.25, 4.0))
}

/// 从 GPUI `PinchEvent` 提取本次手势帧的缩放倍率；非 `Moved` 阶段或零增量返回 `None`。
#[must_use]
pub fn pinch_zoom_factor(event: &PinchEvent) -> Option<f32> {
    if event.phase != TouchPhase::Moved {
        return None;
    }
    pinch_zoom_factor_from_delta(event.delta)
}

/// 将 `Ctrl`/`Cmd` 滚轮纵向像素位移换算为对称指数缩放倍率（`delta_y > 0` 放大，`< 0` 缩小）。
///
/// 采用 `2^(dy / 500)` 而非线性加减：向上/向下等量滚动互为精确倒数（不会反复缩放漂移），
/// 且在低倍率与高倍率下均保持一致的视觉步幅。
#[must_use]
pub fn wheel_zoom_factor_from_pixels(delta_y: Pixels) -> Option<f32> {
    let dy = f32::from(delta_y);
    if !dy.is_finite() || dy.abs() <= MIN_WHEEL_DELTA_PX {
        return None;
    }
    let exponent = (dy / PIXEL_WHEEL_DOUBLING_PX).clamp(-2.0, 2.0);
    Some(2.0_f32.powf(exponent))
}

/// 从 `ScrollEvent` 提取 `Ctrl`/`Cmd` 缩放倍率。
///
/// - 鼠标滚轮（`ScrollDelta::Lines`）按固定档位倍率 `1.12` / `1/1.12` 缩放；
/// - 精确触摸板 `Ctrl` + 双指滚动（`ScrollDelta::Pixels`）高频发送小像素增量，
///   按对称指数 `2^(dy / 400)` 连续缩放，避免瞬间撞到缩放边界或往返漂移。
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
mod tests {
    use gpui::{Modifiers, PinchEvent, ScrollDelta, ScrollEvent, TouchPhase, point, px};

    use super::{
        DISCRETE_WHEEL_ZOOM_FACTOR, pinch_zoom_factor, wheel_zoom_factor,
        wheel_zoom_factor_from_pixels,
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
}
