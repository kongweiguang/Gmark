// @author kongweiguang

//! Shared logical-row rendering for uniform unwrapped and variable-height wrapped source lists.

use gmark_plugin_sdk::CommandDispatchResult;
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, Context, Hsla, IntoElement, MouseButton, MouseDownEvent, Styled, div, prelude::*,
    px, svg,
};

use crate::window::rendered_line_ending;

use super::SourceSurfaceView;
use super::scroll_metrics::{
    MIN_EXPLICIT_SOFT_WRAP_WIDTH, SOURCE_GUTTER_LEFT_PAD, SOURCE_GUTTER_NUMBER_GAP,
    SOURCE_ROW_RIGHT_PADDING,
};

const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";

#[derive(Clone, Copy)]
pub(super) struct SourceListMetrics {
    pub(super) list_len: usize,
    pub(super) row_height: f32,
    pub(super) gutter_width: f32,
    pub(super) number_width: f32,
    pub(super) fold_lane_width: f32,
    pub(super) number_text_size: f32,
    /// Viewport-derived width supplied to wrapped `SourceLineElement` layout, or zero if unknown.
    pub(super) wrap_text_w: f32,
}

#[derive(Clone, Copy)]
pub(super) struct GutterStyle {
    pub(super) gutter_width: f32,
    pub(super) number_width: f32,
    pub(super) fold_lane_width: f32,
    pub(super) separator_gap: f32,
    pub(super) number_text_size: f32,
    pub(super) row_height: f32,
    pub(super) align_start: bool,
    pub(super) text_color: Hsla,
    pub(super) separator_color: Hsla,
    pub(super) hover_color: Hsla,
}

#[derive(Clone, Copy)]
pub(super) struct SourceRowStyle {
    pub(super) gutter: GutterStyle,
    pub(super) source_bg: Hsla,
    pub(super) active_line_bg: Hsla,
    pub(super) jump_flash_bg: Hsla,
    pub(super) text_color: Hsla,
    pub(super) line_number_color: Hsla,
    pub(super) fold_accent: Hsla,
    pub(super) fold_bg: Hsla,
    pub(super) text_size: f32,
}

/// Computes shared row metrics while preserving the existing gutter's content-driven spacing.
#[must_use]
pub fn source_gutter_extra_gap(separator_gap: f32, fold_lane_width: f32, number_width: f32) -> f32 {
    if number_width + fold_lane_width <= 0.0 {
        return 0.0;
    }
    let available_gap = if fold_lane_width > 0.0 {
        (fold_lane_width - 16.0) / 2.0 + (16.0 - 11.0)
    } else {
        SOURCE_GUTTER_NUMBER_GAP
    };
    (separator_gap + 2.0 - available_gap).max(0.0)
}

/// Resolves all row colors exclusively from semantic editor/workbench tokens.
pub(super) fn source_row_style(
    metrics: SourceListMetrics,
    soft_wrap: bool,
    cx: &mut Context<SourceSurfaceView>,
) -> SourceRowStyle {
    let theme = cx.global::<ThemeManager>().current_arc();
    let colors = &theme.colors;
    let visual_prefs = cx
        .try_global::<VisualPreferencesManager>()
        .map(VisualPreferencesManager::current)
        .unwrap_or_default();
    let editor_material = colors.workbench.material(SurfaceKind::Editor, visual_prefs);
    let fold_accent = colors.code_syntax_property;
    SourceRowStyle {
        gutter: GutterStyle {
            gutter_width: metrics.gutter_width,
            number_width: metrics.number_width,
            fold_lane_width: metrics.fold_lane_width,
            separator_gap: f32::from(gmark_ui::text::source_line_separator_text_gap(px(theme
                .typography
                .text_size))),
            number_text_size: metrics.number_text_size,
            row_height: metrics.row_height,
            align_start: soft_wrap,
            text_color: colors.text_placeholder,
            separator_color: editor_material.border.opacity(0.65),
            hover_color: colors.active_line_bg,
        },
        source_bg: editor_material.background,
        active_line_bg: colors.active_line_bg,
        jump_flash_bg: colors.text_link.opacity(0.14),
        text_color: colors.text_default,
        line_number_color: colors.text_placeholder,
        fold_accent,
        fold_bg: fold_accent.opacity(0.14),
        text_size: theme.typography.text_size,
    }
}

impl SourceSurfaceView {
    /// Renders one logical row; wrapped mode lets `SourceLine` measure all continuation subrows.
    pub(super) fn render_source_row(
        &mut self,
        line: usize,
        metrics: SourceListMetrics,
        style: SourceRowStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_win = self.ensure_row_window(line);
        let line_entity = self.ensure_row_line(line, cx);
        let is_active = self.active_line == line;
        let is_jump_flash = self.jump_flash_line == Some(line);
        let fold_region = self.fold_projection.region_starting(line).cloned();
        let fold_collapsed = fold_region
            .as_ref()
            .is_some_and(|region| self.fold_projection.is_collapsed(region.id));
        let fold_badge = fold_region
            .as_ref()
            .filter(|_| fold_collapsed)
            .map(|region| region.collapsed_placeholder());
        let gutter = render_gutter(
            line,
            fold_region.is_some(),
            fold_collapsed,
            style.gutter,
            cx,
        );
        let soft_wrap = self.soft_wrap_enabled();

        let mut body = div()
            .flex_1()
            .min_w(px(0.0))
            .pr(px(SOURCE_ROW_RIGHT_PADDING))
            .flex()
            .overflow_hidden()
            .when(!soft_wrap, |body| {
                body.h_full().items_center().whitespace_nowrap()
            })
            .when(soft_wrap, |body| {
                body.min_h(px(metrics.row_height)).items_start()
            });
        if let (Some(entity), Some(win_data)) = (line_entity, row_win) {
            let ending_marker = (!win_data.trailing_truncated && self.show_line_endings)
                .then(|| rendered_line_ending(win_data.ending.as_ref()))
                .filter(|marker| !marker.is_empty());
            let h_scroll = if soft_wrap {
                0.0
            } else {
                self.horizontal_scroll_px
            };
            let (viewport_text_w, _) = self.horizontal_scroll_metrics(metrics.gutter_width);
            let line_slot = if !soft_wrap && self.max_content_width_px > 0.0 {
                let virtual_w = self.max_content_width_px.max(viewport_text_w).max(1.0);
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .relative()
                            .left(px(-h_scroll))
                            .w(px(virtual_w))
                            .flex_shrink_0()
                            .h_full()
                            .child(entity),
                    )
            } else if soft_wrap && metrics.wrap_text_w > MIN_EXPLICIT_SOFT_WRAP_WIDTH {
                // A definite slot width prevents GPUI's MaxContent fallback from using the full
                // window width; avoiding flex-grow keeps that exact width through row measurement.
                div()
                    .w(px(metrics.wrap_text_w))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(entity)
            } else {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .when(!soft_wrap, |slot| slot.h_full())
                    .child(entity)
            };
            body = body
                .children(win_data.leading_truncated.then_some("… "))
                .child(line_slot)
                .children(win_data.trailing_truncated.then_some(" …"))
                .children(ending_marker.map(|marker| {
                    div()
                        .flex_shrink_0()
                        .ml(px(4.0))
                        .text_color(style.line_number_color)
                        .child(marker)
                }))
                .children(fold_badge.map(|label| {
                    div()
                        .flex_shrink_0()
                        .ml(px(6.0))
                        .px(px(5.0))
                        .rounded(px(4.0))
                        .bg(style.fold_bg)
                        .text_color(style.fold_accent)
                        .text_size(px(11.0))
                        .child(label)
                }));
        }

        // Attach Ctrl/Cmd+Click capture only to the text body so gutter and fold chevron clicks
        // are never intercepted.
        body = body.capture_any_mouse_down(cx.listener(
            move |this, event: &MouseDownEvent, window, cx| {
                if event.button != MouseButton::Left {
                    return;
                }
                this.last_pointer_pressed = true;
                if event.modifiers.control || event.modifiers.platform {
                    if let Some(handler) = this.on_ctrl_click.clone() {
                        if this.move_caret_to_window_position(line, event.position, window, cx) {
                            this.focus_mounted_line_handle(line, window, cx);
                        }
                        let byte_offset = this.document.selection().head.byte_offset;
                        if handler(line, byte_offset, window, cx) {
                            // Capture-phase consumption prevents SourceLine from starting a drag.
                            cx.stop_propagation();
                        }
                    } else {
                        let result = this.handle_definition_click(line, event.position, window, cx);
                        if result == CommandDispatchResult::Handled {
                            // Capture-phase consumption prevents SourceLine from starting a drag.
                            cx.stop_propagation();
                        }
                    }
                }
            },
        ));

        div()
            .id(("gmark-source-row", line))
            .w_full()
            .flex()
            .text_size(px(style.text_size))
            .line_height(px(metrics.row_height))
            .text_color(style.text_color)
            .bg(if is_jump_flash {
                style.jump_flash_bg
            } else if is_active {
                style.active_line_bg
            } else {
                style.source_bg
            })
            .when(!soft_wrap, |row| {
                row.h(px(metrics.row_height)).items_center()
            })
            .when(soft_wrap, |row| {
                row.min_h(px(metrics.row_height)).items_start()
            })
            .child(gutter)
            .child(body)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.handle_row_trailing_mouse_down(line, event, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_context_menu_at(Some(line), event.position, window, cx);
                }),
            )
            .into_any_element()
    }
}

/// Renders the shared line-number/fold lane; continuation height remains blank below subrow zero.
fn render_gutter(
    line: usize,
    has_fold: bool,
    collapsed: bool,
    style: GutterStyle,
    cx: &mut Context<SourceSurfaceView>,
) -> AnyElement {
    let toggle = has_fold.then(|| {
        div()
            .id(("gmark-source-fold", line))
            .size(px(16.0))
            .flex()
            .items_center()
            .justify_start()
            .rounded(px(3.0))
            .cursor_pointer()
            .hover(move |hover| hover.bg(style.hover_color))
            .child(
                svg()
                    .path(if collapsed {
                        CHEVRON_RIGHT_ICON
                    } else {
                        CHEVRON_DOWN_ICON
                    })
                    .size(px(11.0))
                    .text_color(style.text_color),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_fold_at_line(line, cx);
            }))
    });

    div()
        .id(("gmark-source-gutter", line))
        .relative()
        .w(px(style.gutter_width))
        .flex_shrink_0()
        .h_full()
        .flex()
        .text_color(style.text_color)
        .when(!style.align_start, |row| row.items_center())
        .when(style.align_start, |row| row.items_start())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.handle_gutter_mouse_down(line, event, window, cx);
            }),
        )
        .when(style.number_width > 0.0, |row| {
            row.child(
                div()
                    .w(px(style.number_width))
                    .pl(px(SOURCE_GUTTER_LEFT_PAD))
                    .pr(px(SOURCE_GUTTER_NUMBER_GAP))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(style.number_text_size))
                    .text_align(gpui::TextAlign::Right)
                    .when(style.align_start, |number| {
                        number.h(px(style.row_height)).flex().items_center()
                    })
                    .child((line + 1).to_string()),
            )
        })
        .when(style.fold_lane_width > 0.0, |row| {
            row.child(
                div()
                    .w(px(style.fold_lane_width))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!style.align_start, |lane| lane.h_full())
                    .when(style.align_start, |lane| lane.h(px(style.row_height)))
                    .children(toggle),
            )
        })
        .children((style.gutter_width >= style.separator_gap + 2.0).then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(style.separator_gap))
                .w(px(1.0))
                .bg(style.separator_color)
        }))
        .into_any_element()
}
