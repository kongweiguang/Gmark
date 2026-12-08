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
#[path = "../tests/unit/zoom_gesture.rs"]
mod tests;
