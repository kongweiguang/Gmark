// @author kongweiguang

//! Markdown 源码视图与 Split 左侧源码列渲染器（含长行横向滚动与可见横向滚动条）。
//!
//! 设计约束：
//! - 44px 行号槽位始终固定在左侧，横向滚动仅平移源码正文区；
//! - 同时支持触控板/鼠标横向滚轮、`Shift + 垂直滚轮` 与底部可见横向滚动条拖拽/点击；
//! - 所有轨道与滑块颜色消费 `WorkbenchThemeTokens`，零裸色值。

use std::sync::Arc;

use gmark_ui::theme::ThemeManager;
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta,
    ScrollEvent, SharedString, Styled, canvas, div, prelude::*, px, relative, uniform_list,
};

use super::MarkdownView;

const SOURCE_ROW_HEIGHT: f32 = 22.0;
const SOURCE_GUTTER_WIDTH: f32 = 44.0;
const SOURCE_ROW_HORIZONTAL_CHROME: f32 = 30.0;
const SOURCE_SCROLLBAR_HEIGHT: f32 = 12.0;
const SOURCE_SCROLL_WHEEL_STEP: f32 = 48.0;
const DEFAULT_SOURCE_VIEWPORT_WIDTH: f32 = 520.0;

/// 源码面板横向滚动布局几何快照（纯函数计算，便于单测验证）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceHorizontalMetrics {
    pub viewport_width: f32,
    pub content_width: f32,
    pub max_scroll: f32,
    pub scroll_x: f32,
    pub thumb_ratio: f32,
    pub thumb_offset_ratio: f32,
}

impl SourceHorizontalMetrics {
    /// 当源码最长行超过当前可视区宽度时返回 `true`。
    #[must_use]
    pub fn needs_scrollbar(self) -> bool {
        self.max_scroll > 1.0
    }
}

/// 估算单行等宽源码所需像素宽度，兼顾 ASCII、Tab 与 CJK 宽字符。
#[must_use]
pub fn estimate_source_line_width_px(line: &str) -> f32 {
    let mut width = 0.0_f32;
    for ch in line.chars() {
        width += if ch == '\t' {
            33.6
        } else if ch.is_ascii() {
            8.4
        } else {
            15.0
        };
    }
    width + 36.0
}

/// 按最长源码行宽与当前可视区宽度计算横向滚动范围与滑块比例。
#[must_use]
pub fn compute_source_horizontal_metrics(
    max_line_width_px: f32,
    viewport_width_px: f32,
    scroll_x: f32,
) -> SourceHorizontalMetrics {
    let viewport_width = viewport_width_px.max(120.0);
    let content_width = max_line_width_px.max(viewport_width);
    let max_scroll = (content_width - viewport_width).max(0.0);
    let clamped_scroll = if scroll_x.is_finite() {
        scroll_x.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let thumb_ratio = (viewport_width / content_width.max(1.0)).clamp(0.08, 1.0);
    let thumb_offset_ratio = if max_scroll > 0.0 {
        (clamped_scroll / max_scroll) * (1.0 - thumb_ratio)
    } else {
        0.0
    };
    SourceHorizontalMetrics {
        viewport_width,
        content_width,
        max_scroll,
        scroll_x: clamped_scroll,
        thumb_ratio,
        thumb_offset_ratio,
    }
}

impl MarkdownView {
    /// 返回当前源码面板横向滚动偏移（供测试与诊断核验）。
    #[must_use]
    pub const fn source_horizontal_scroll_px(&self) -> f32 {
        self.source_scroll_x
    }

    /// 返回 `width_probe` 最近一次测得的源码面板容器宽度（供测试核验模式切换重绘）。
    #[must_use]
    pub fn source_viewport_width_px(&self) -> f32 {
        self.source_viewport_width
            .lock()
            .ok()
            .map(|guard| *guard)
            .unwrap_or(0.0)
    }

    /// 设置源码面板横向滚动偏移并触发重绘。
    pub fn set_source_horizontal_scroll_px(&mut self, offset: f32, cx: &mut Context<Self>) {
        let clamped = if offset.is_finite() {
            offset.max(0.0)
        } else {
            0.0
        };
        if (self.source_scroll_x - clamped).abs() < 0.01 {
            return;
        }
        self.source_scroll_x = clamped;
        cx.notify();
    }

    /// 渲染带固定行号槽位与可见横向滚动条的 Markdown 源码列。
    pub(super) fn render_source_column(
        &mut self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let raw_text = self.document.text();
        let revision = self.document.revision();
        let lines: Vec<String> = raw_text.split('\n').map(ToOwned::to_owned).collect();
        let line_count = lines.len().max(1);
        let max_line_width = if self.source_measured_revision == Some(revision) {
            self.source_max_line_width
        } else {
            let measured = lines
                .iter()
                .map(|line| estimate_source_line_width_px(line))
                .fold(0.0_f32, f32::max);
            self.source_measured_revision = Some(revision);
            self.source_max_line_width = measured;
            measured
        };
        let measured_container_width = self
            .source_viewport_width
            .lock()
            .ok()
            .map(|guard| *guard)
            .filter(|width| *width > 0.0)
            .unwrap_or(DEFAULT_SOURCE_VIEWPORT_WIDTH);
        let text_viewport_width =
            (measured_container_width - SOURCE_GUTTER_WIDTH - SOURCE_ROW_HORIZONTAL_CHROME)
                .max(120.0);
        let metrics = compute_source_horizontal_metrics(
            max_line_width,
            text_viewport_width,
            self.source_scroll_x,
        );
        self.source_scroll_x = metrics.scroll_x;

        let gutter_color = wb.text_tertiary;
        let active_bg = wb.control_hover;
        let editor_bg = wb.editor_surface;
        let active_line = self.active_source_line;
        let focus_mode = self.focus_mode;
        let scroll_x = metrics.scroll_x;
        let content_width = metrics.content_width;

        let list = uniform_list(
            id,
            line_count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut rows = Vec::with_capacity(range.len());
                for line_idx in range {
                    let line_text = lines.get(line_idx).map(String::as_str).unwrap_or("");
                    let entity = this.ensure_source_line(line_idx, line_text, cx);
                    let row_bg = if line_idx == active_line {
                        active_bg
                    } else {
                        editor_bg
                    };
                    let row_opacity = super::focus_modes::focus_row_opacity(
                        focus_mode,
                        line_idx == active_line,
                        false,
                    );
                    let row = div()
                        .id(("md-src-row", line_idx))
                        .w_full()
                        .h(px(SOURCE_ROW_HEIGHT))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .opacity(row_opacity)
                        .bg(row_bg)
                        .child(
                            div()
                                .w(px(SOURCE_GUTTER_WIDTH))
                                .flex_shrink_0()
                                .text_right()
                                .text_size(px(12.0))
                                .text_color(gutter_color)
                                .child(SharedString::from(format!("{}", line_idx + 1))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .relative()
                                        .left(px(-scroll_x))
                                        .w(px(content_width))
                                        .flex_shrink_0()
                                        .child(entity),
                                ),
                        );
                    rows.push(row.into_any_element());
                }
                rows
            }),
        )
        .size_full()
        .track_scroll(&self.source_scroll_handle);

        let width_slot = Arc::clone(&self.source_viewport_width);
        let weak_view = cx.entity().downgrade();
        let width_probe = canvas(
            move |bounds, window, cx| {
                let next_w = f32::from(bounds.size.width).max(120.0);
                let mut changed = false;
                if let Ok(mut guard) = width_slot.lock()
                    && (*guard - next_w).abs() > 1.0
                {
                    *guard = next_w;
                    changed = true;
                }
                if changed {
                    let weak = weak_view.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        let scrollbar = metrics.needs_scrollbar().then(|| {
            self.render_source_horizontal_scrollbar(
                metrics,
                wb.elevated_surface,
                wb.border_subtle,
                wb.text_tertiary,
                wb.text_secondary,
                cx,
            )
        });

        let max_scroll = metrics.max_scroll;
        let source_id_key = self.item_id.as_uuid().as_u128() as u64;
        let editor_font = crate::settings::MarkdownEditorSettings::editor_font_family(cx);
        div()
            .id(("markdown-source-container", source_id_key))
            .debug_selector(move || id.to_owned())
            .relative()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .when_some(editor_font, |this, family| this.font_family(family))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_editor_context_menu(
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        window,
                        cx,
                    );
                }),
            )
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _window, cx| {
                if max_scroll <= 1.0 {
                    return;
                }
                let (dx, dy) = match event.delta {
                    ScrollDelta::Pixels(delta) => (-f32::from(delta.x), -f32::from(delta.y)),
                    ScrollDelta::Lines(delta) => (
                        -delta.x * SOURCE_SCROLL_WHEEL_STEP,
                        -delta.y * SOURCE_SCROLL_WHEEL_STEP,
                    ),
                };
                let horizontal_delta = if dx.abs() > 0.01 {
                    dx
                } else if event.modifiers.shift && dy.abs() > 0.01 {
                    dy
                } else {
                    0.0
                };
                if horizontal_delta.abs() > 0.01 {
                    this.source_scroll_x = (this.source_scroll_x + horizontal_delta)
                        .clamp(0.0, max_scroll);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(width_probe)
                    .child(list),
            )
            .children(scrollbar)
            .into_any_element()
    }

    fn render_source_horizontal_scrollbar(
        &self,
        metrics: SourceHorizontalMetrics,
        track_bg: gpui::Hsla,
        border_color: gpui::Hsla,
        thumb_color: gpui::Hsla,
        thumb_active_color: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_dragging = self.source_scrollbar_drag.is_some();
        let max_scroll = metrics.max_scroll;
        let thumb_ratio = metrics.thumb_ratio;
        let track_bounds = Arc::clone(&self.source_scrollbar_bounds);
        let track_probe = canvas(
            move |bounds, _, _| {
                if let Ok(mut guard) = track_bounds.lock() {
                    *guard = Some(bounds);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        div()
            .id("markdown-source-hscrollbar")
            .debug_selector(|| "markdown-source-hscrollbar".to_owned())
            .relative()
            .w_full()
            .h(px(SOURCE_SCROLLBAR_HEIGHT))
            .flex_shrink_0()
            .px(px(4.0))
            .py(px(2.0))
            .bg(track_bg)
            .border_t(px(1.0))
            .border_color(border_color)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    let click_x = f32::from(event.position.x);
                    if let Some(bounds) = this
                        .source_scrollbar_bounds
                        .lock()
                        .ok()
                        .and_then(|guard| *guard)
                    {
                        let track_w = f32::from(bounds.size.width).max(1.0);
                        let rel = ((click_x - f32::from(bounds.origin.x)) / track_w)
                            .clamp(0.0, 1.0);
                        let denom = (1.0 - thumb_ratio).max(0.01);
                        let centered = ((rel - thumb_ratio * 0.5) / denom).clamp(0.0, 1.0);
                        this.source_scroll_x = centered * max_scroll;
                    }
                    this.source_scrollbar_drag = Some((click_x, this.source_scroll_x));
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                let Some((start_x, start_scroll)) = this.source_scrollbar_drag else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.source_scrollbar_drag = None;
                    cx.notify();
                    return;
                }
                let track_w = this
                    .source_scrollbar_bounds
                    .lock()
                    .ok()
                    .and_then(|guard| *guard)
                    .map(|bounds| f32::from(bounds.size.width))
                    .unwrap_or(metrics.viewport_width)
                    .max(1.0);
                let usable_track = (track_w * (1.0 - thumb_ratio)).max(1.0);
                let delta_x = f32::from(event.position.x) - start_x;
                this.source_scroll_x =
                    (start_scroll + (delta_x / usable_track) * max_scroll).clamp(0.0, max_scroll);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.source_scrollbar_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.source_scrollbar_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(track_probe)
            .child(
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .id("markdown-source-hscrollbar-thumb")
                            .debug_selector(|| "markdown-source-hscrollbar-thumb".to_owned())
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(metrics.thumb_offset_ratio))
                            .w(relative(metrics.thumb_ratio))
                            .rounded(px(4.0))
                            .bg(if is_dragging {
                                thumb_active_color
                            } else {
                                thumb_color.opacity(0.65)
                            }),
                    ),
            )
            .into_any_element()
    }
}
