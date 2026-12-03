// @author kongweiguang

//! GPUI `Render` implementation for `SourceSurfaceView` and its virtualized `SourceLine` list.
//!
//! Uses only `ThemeColors` semantic tokens (zero raw colors) and sets explicit `.text_color(...)`
//! on every `svg()` icon.

use gmark_ui::actions::{
    CancelFormatting, CollapseAllFolds, CollapseFold, Copy, Cut, DismissTransientUi,
    ExpandAllFolds, ExpandFold, FindInDocument, FindNext, FindPrevious, FormatDocument,
    FormatSelection, GoToLine, Paste, Redo, ReplaceInDocument, SaveDocument, SelectAll, Undo,
};
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, Context, Hsla, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Render, ScrollEvent, Styled, Window, div, prelude::*, px, svg, uniform_list,
};

use crate::window::{SOURCE_LIST_WINDOW_ROWS, rendered_line_ending, source_row_height_px};

use super::SourceSurfaceView;
use super::scroll_metrics::{SOURCE_GUTTER_LEFT_PAD, SOURCE_GUTTER_NUMBER_GAP};
use super::scrollbars::HORIZONTAL_SCROLLBAR_HEIGHT;

const SOURCE_FOLD_LANE_WIDTH: f32 = 18.0;
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";

#[derive(Clone, Copy)]
struct SourceListMetrics {
    list_len: usize,
    row_height: f32,
    gutter_width: f32,
    number_width: f32,
    fold_lane_width: f32,
    number_text_size: f32,
}

#[derive(Clone, Copy)]
struct GutterStyle {
    gutter_width: f32,
    number_width: f32,
    fold_lane_width: f32,
    separator_gap: f32,
    number_text_size: f32,
    text_color: Hsla,
    separator_color: Hsla,
    hover_color: Hsla,
}

/// 仅在原有数字或折叠槽的留白不足时增加宽度，保持行号列和滚动锚点一致。
fn source_gutter_extra_gap(separator_gap: f32, fold_lane_width: f32, number_width: f32) -> f32 {
    if number_width + fold_lane_width <= 0.0 {
        return 0.0;
    }
    // 16px 热区内的 11px 箭头左对齐，剩余空间不占用数字列。
    let available_gap = if fold_lane_width > 0.0 {
        (fold_lane_width - 16.0) / 2.0 + (16.0 - 11.0)
    } else {
        SOURCE_GUTTER_NUMBER_GAP
    };
    (separator_gap + 2.0 - available_gap).max(0.0)
}

impl Render for SourceSurfaceView {
    /// 行号槽和滚动计算共享同一字号与宽度，避免字号变化后正文坐标错位。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.flush_pending_pane_events(window, cx);
        self.maybe_schedule_fold_refresh(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let colors = &theme.colors;
        let wb = &colors.workbench;
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let editor_material = wb.material(SurfaceKind::Editor, visual_prefs);

        let line_count = self.line_count().max(1);
        self.fold_projection.set_real_line_count(line_count);
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let row_height = source_row_height_px(
            theme.typography.text_size,
            theme.typography.text_line_height,
        );
        self.source_row_height = row_height;
        self.rebalance_source_list_window(visible_total, row_height);
        self.source_list_origin = self
            .source_list_origin
            .min(visible_total.saturating_sub(SOURCE_LIST_WINDOW_ROWS));
        let list_len = visible_total
            .saturating_sub(self.source_list_origin)
            .clamp(1, SOURCE_LIST_WINDOW_ROWS);
        self.refresh_horizontal_content_width(
            window,
            theme.typography.text_size,
            colors.text_default,
        );
        let number_text_size = theme.typography.text_size * 0.85;
        let number_width = self.measured_gutter_number_width(
            window,
            line_count,
            number_text_size,
            colors.text_default,
        );
        let fold_lane_width = if self.folding_enabled && self.source_language.supports_folding() {
            SOURCE_FOLD_LANE_WIDTH
        } else {
            0.0
        };
        let separator_gap = f32::from(gmark_ui::text::source_line_separator_text_gap(px(theme
            .typography
            .text_size)));
        let base_gutter_width = number_width + fold_lane_width;
        let extra_gap = source_gutter_extra_gap(separator_gap, fold_lane_width, number_width);
        let gutter_width = base_gutter_width + extra_gap;
        self.scrollbars.last_gutter_width_px = gutter_width;
        let metrics = SourceListMetrics {
            list_len,
            row_height,
            gutter_width,
            number_width,
            fold_lane_width,
            number_text_size,
        };

        let banner = self.render_top_banner(cx);
        let find_panel = self.render_find_panel(cx);
        let go_to_panel = self.render_go_to_panel(cx);
        let h_scrollbar = self.render_horizontal_scrollbar(metrics.gutter_width, cx);
        let has_h_scrollbar = h_scrollbar.is_some();
        let v_scrollbar =
            self.render_vertical_scrollbar(row_height, visible_total, has_h_scrollbar, cx);
        let list = self.render_source_list(metrics, has_h_scrollbar, cx);
        let gutter_w_for_wheel = metrics.gutter_width;

        let root = div()
            .id(("gmark-source-surface", cx.entity().entity_id()))
            .key_context("BlockEditor")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(editor_material.background)
            .text_color(colors.text_default);

        Self::attach_selection_action_handlers(root, cx)
            .on_action(cx.listener(|this, _: &FindInDocument, window, cx| {
                this.open_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReplaceInDocument, window, cx| {
                this.open_replace(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindNext, _window, cx| {
                this.find_next(cx);
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, _window, cx| {
                this.find_previous(cx);
            }))
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.open_go_to_line(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SaveDocument, window, cx| {
                this.handle_save_command(window, cx)
            }))
            .on_action(cx.listener(|this, _: &Undo, _window, cx| {
                let _ = this.perform_undo(cx);
            }))
            .on_action(cx.listener(|this, _: &Redo, _window, cx| {
                let _ = this.perform_redo(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _window, cx| this.select_all_document(cx)))
            .on_action(cx.listener(|this, _: &Copy, _window, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &Cut, _window, cx| this.cut_selection(cx)))
            .on_action(cx.listener(|this, _: &Paste, _window, cx| this.paste_from_clipboard(cx)))
            .on_action(
                cx.listener(|this, _: &FormatDocument, _window, cx| {
                    this.start_formatting(false, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &FormatSelection, _window, cx| {
                    this.start_formatting(true, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &CancelFormatting, _window, cx| this.cancel_formatting(cx)),
            )
            .on_action(cx.listener(|this, _: &CollapseFold, _window, cx| {
                this.set_fold_at_line(this.active_line, true, cx)
            }))
            .on_action(cx.listener(|this, _: &ExpandFold, _window, cx| {
                this.set_fold_at_line(this.active_line, false, cx)
            }))
            .on_action(
                cx.listener(|this, _: &CollapseAllFolds, _window, cx| this.collapse_all_folds(cx)),
            )
            .on_action(
                cx.listener(|this, _: &ExpandAllFolds, _window, cx| this.expand_all_folds(cx)),
            )
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                if this.go_to_visible {
                    this.close_go_to_line(window, cx);
                } else if this.search_visible {
                    this.close_find(window, cx);
                } else if this.has_cross_line_selection()
                    || this.is_pointer_drag_active()
                    || !this.document.selection().range().is_empty()
                {
                    this.dismiss_active_selection(window, cx);
                }
            }))
            .children(banner)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .on_scroll(cx.listener(move |this, event: &ScrollEvent, _window, cx| {
                        this.handle_scroll_wheel(
                            event,
                            row_height,
                            gutter_w_for_wheel,
                            visible_total,
                            cx,
                        );
                    }))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.handle_vertical_scrollbar_drag(event, window, cx);
                        this.handle_horizontal_scrollbar_drag(event, cx);
                        this.handle_container_mouse_move(event, window, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, window, cx| {
                            this.end_all_pointer_drags(window, cx);
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, window, cx| {
                            this.end_all_pointer_drags(window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_context_menu_at(None, event.position, window, cx);
                        }),
                    )
                    .child(list)
                    .children(v_scrollbar)
                    .children(h_scrollbar)
                    .children(find_panel)
                    .children(go_to_panel),
            )
    }
}

impl SourceSurfaceView {
    fn render_source_list(
        &mut self,
        metrics: SourceListMetrics,
        has_h_scrollbar: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let colors = &theme.colors;
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let editor_material = colors.workbench.material(SurfaceKind::Editor, visual_prefs);
        let source_bg = editor_material.background;
        let active_line_bg = colors.active_line_bg;
        let text_color = colors.text_default;
        let line_number_color = colors.text_placeholder;
        let separator_color = editor_material.border.opacity(0.65);
        let fold_accent = colors.code_syntax_property;
        let fold_bg = fold_accent.opacity(0.14);
        let text_size = theme.typography.text_size;
        let gutter_style = GutterStyle {
            gutter_width: metrics.gutter_width,
            number_width: metrics.number_width,
            fold_lane_width: metrics.fold_lane_width,
            separator_gap: f32::from(gmark_ui::text::source_line_separator_text_gap(px(
                text_size,
            ))),
            number_text_size: metrics.number_text_size,
            text_color: line_number_color,
            separator_color,
            hover_color: active_line_bg,
        };

        uniform_list(
            ("gmark-source-lines", cx.entity().entity_id()),
            metrics.list_len,
            cx.processor(
                move |this, local_range: std::ops::Range<usize>, _window, cx| {
                    let origin = this.source_list_origin;
                    // Skip GPUI `uniform_list` `0..1` measurement probe on multi-line lists.
                    let is_measure_probe = local_range == (0..1) && metrics.list_len > 1;
                    let real_lines: Vec<usize> = local_range
                        .map(|idx| this.fold_projection.real_line_for_visible(origin + idx))
                        .collect();
                    if !is_measure_probe
                        && let (Some(&first), Some(&last)) = (real_lines.first(), real_lines.last())
                    {
                        let visible = first..last.saturating_add(1);
                        this.last_visible_lines = visible.clone();
                        this.schedule_highlight_for_visible(visible, cx);
                    }

                    let mut rows = Vec::with_capacity(real_lines.len());
                    for line in real_lines {
                        let row_win = this.ensure_row_window(line);
                        let line_entity = this.ensure_row_line(line, cx);
                        let is_active = this.active_line == line;
                        let fold_region = this.fold_projection.region_starting(line).cloned();
                        let fold_collapsed = fold_region
                            .as_ref()
                            .is_some_and(|r| this.fold_projection.is_collapsed(r.id));
                        let fold_badge = fold_region
                            .as_ref()
                            .filter(|_| fold_collapsed)
                            .map(|r| r.collapsed_placeholder());

                        let gutter = render_gutter(
                            line,
                            fold_region.is_some(),
                            fold_collapsed,
                            gutter_style,
                            cx,
                        );

                        let mut body = div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .pr(px(16.0))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap();
                        if let (Some(entity), Some(win_data)) = (line_entity, row_win) {
                            let ending_marker = (!win_data.trailing_truncated
                                && this.show_line_endings)
                                .then(|| rendered_line_ending(win_data.ending.as_ref()))
                                .filter(|m| !m.is_empty());
                            let h_scroll = if this.soft_wrap {
                                0.0
                            } else {
                                this.horizontal_scroll_px
                            };
                            let (viewport_text_w, _) =
                                this.horizontal_scroll_metrics(metrics.gutter_width);
                            let line_slot = if !this.soft_wrap && this.max_content_width_px > 0.0 {
                                let virtual_w =
                                    this.max_content_width_px.max(viewport_text_w).max(1.0);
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
                            } else {
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .h_full()
                                    .overflow_hidden()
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
                                        .text_color(line_number_color)
                                        .child(marker)
                                }))
                                .children(fold_badge.map(|label| {
                                    div()
                                        .flex_shrink_0()
                                        .ml(px(6.0))
                                        .px(px(5.0))
                                        .rounded(px(4.0))
                                        .bg(fold_bg)
                                        .text_color(fold_accent)
                                        .text_size(px(11.0))
                                        .child(label)
                                }));
                        }

                        rows.push(
                            div()
                                .id(("gmark-source-row", line))
                                .h(px(metrics.row_height))
                                .w_full()
                                .flex()
                                .items_center()
                                .text_size(px(text_size))
                                .line_height(px(metrics.row_height))
                                .text_color(text_color)
                                .bg(if is_active { active_line_bg } else { source_bg })
                                .child(gutter)
                                .child(body)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                        this.handle_row_trailing_mouse_down(
                                            line, event, window, cx,
                                        );
                                    }),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.open_context_menu_at(
                                            Some(line),
                                            event.position,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .into_any_element(),
                        );
                    }
                    this.apply_search_highlights_to_mounted_lines(cx);
                    this.sync_projected_selections(cx);
                    rows
                },
            ),
        )
        .track_scroll(&self.scroll_handle)
        .font_family(self.resolved_font_family())
        .size_full()
        .when(has_h_scrollbar, |el| el.pb(px(HORIZONTAL_SCROLLBAR_HEIGHT)))
        .bg(source_bg)
        .into_any_element()
    }
}

/// 同一字号下行号和折叠槽总宽稳定，分隔线与正文使用统一的槽位坐标。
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
            .hover(move |s| s.bg(style.hover_color))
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
        .items_center()
        .text_color(style.text_color)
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
                    .child((line + 1).to_string()),
            )
        })
        .when(style.fold_lane_width > 0.0, |row| {
            row.child(
                div()
                    .w(px(style.fold_lane_width))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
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

#[cfg(test)]
mod gutter_tests {
    use super::*;

    /// 无行号时不产生空槽，折叠箭头与大字号分隔线始终各自保有空间。
    #[test]
    fn source_gutter_expands_only_when_content_requires_it() {
        assert_eq!(source_gutter_extra_gap(20.0, 0.0, 0.0), 0.0);
        assert_eq!(source_gutter_extra_gap(4.0, 0.0, 25.0), 0.0);
        assert_eq!(source_gutter_extra_gap(10.0, 0.0, 25.0), 4.0);
        assert_eq!(
            source_gutter_extra_gap(10.0, SOURCE_FOLD_LANE_WIDTH, 25.0),
            6.0
        );
    }
}
