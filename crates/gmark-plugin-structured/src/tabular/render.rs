// @author kongweiguang

//! GPUI virtualized grid renderer for CSV/TSV tables.
//!
//! Shares a single [`HorizontalColumnSlice`] between the sticky header and every `uniform_list`
//! data row for 0px header/body drift and O(visible columns) rendering, with pinned first column,
//! 6px right-edge column resize handles, double-click auto-fit, horizontal trackpad / `Shift+Wheel`
//! scrolling, and a minimal bottom horizontal scrollbar.

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::ResolvedGpuiFont;
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeTypography};
use gpui::{
    Context, Div, ScrollEvent, Stateful, Styled, Window, canvas, div, prelude::*, px, svg,
    uniform_list,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::cells::{DataCellSpec, TabularCellStyle, render_data_cell, render_header_strip};
use super::layout::{compute_horizontal_slice, tabular_row_height_px};
use super::model::TabularCellCoord;
use super::scrollbar::{render_horizontal_scrollbar, render_tabular_drag_backdrop};
use super::state::TabularState;
use super::toolbar::render_tabular_toolbar;

/// Theme and typography bundle passed into [`render_tabular_panel`].
pub struct TabularRenderStyle<'a> {
    pub read_only: bool,
    pub colors: &'a ThemeColors,
    pub typography: &'a ThemeTypography,
    pub font_spec: ResolvedGpuiFont,
    pub prefs: ResolvedVisualPreferences,
}

/// Renders the virtualized CSV/TSV table with toolbar, sticky header, pinned column,
/// resizable column handles, inline cell editor, and bottom horizontal scrollbar.
pub fn render_tabular_panel(
    state: &mut TabularState,
    style: TabularRenderStyle<'_>,
    window: &Window,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let TabularRenderStyle {
        read_only,
        colors,
        typography,
        font_spec,
        prefs,
    } = style;
    let text_size = typography.text_size.clamp(10.0, 40.0);
    let row_height = tabular_row_height_px(text_size, typography.text_line_height);
    let cell_font_size = (text_size * 0.82).clamp(10.0, 40.0);
    let gutter_font_size = (text_size * 0.72).clamp(10.0, 28.0);

    state.sync_viewport_column_window_for_font(text_size);
    let viewport_width = state.measured_viewport_width();
    let slice = compute_horizontal_slice(&state.model, viewport_width, text_size);

    let wb = &colors.workbench;
    let content_mat = wb.material(SurfaceKind::Solid, prefs);
    let total_cols = state.model.column_count();
    let visible_rows = state.model.visible_row_count();
    let has_filter = !state.model.filter_query.trim().is_empty();
    let headers = state.model.headers();
    let error = state.error.clone();
    let truncated = state.truncated;

    let toolbar = render_tabular_toolbar(state, &slice, read_only, wb, content_mat, cx);
    let header_style = TabularCellStyle {
        row_height,
        cell_font_size,
        gutter_font_size,
        colors,
        font_spec: &font_spec,
    };
    let header_row = (total_cols > 0)
        .then(|| render_header_strip(state, &slice, &headers, content_mat, header_style, cx));

    let list_colors = colors.clone();
    let list_font_spec = font_spec;
    let body_el = if visible_rows == 0 {
        let mut empty = div()
            .id("structured-tabular-empty")
            .debug_selector(|| "structured-tabular-empty".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .p(px(24.0))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(wb.text_tertiary)
                    .child(i18n::tabular_empty_state(cx, has_filter)),
            );
        if !has_filter && !read_only {
            let btn_fg = wb.text_primary;
            empty = empty.child(
                div()
                    .id("structured-tabular-empty-add")
                    .debug_selector(|| "structured-tabular-empty-add".to_owned())
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(content_mat.border)
                    .bg(wb.control_surface)
                    .hover(|s| s.bg(wb.control_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(btn_fg)
                    .child(
                        svg()
                            .path("icon/ui/plus.svg")
                            .size(px(12.0))
                            .text_color(btn_fg),
                    )
                    .child(i18n::tabular_add_row(cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tabular_insert_row(None, false, cx);
                    })),
            );
        }
        empty.into_any_element()
    } else {
        uniform_list(
            "structured-tabular-rows",
            visible_rows,
            cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
                let Some(tabular) = view.tabular_state() else {
                    return Vec::new();
                };
                let row_slice = compute_horizontal_slice(
                    &tabular.model,
                    tabular.measured_viewport_width(),
                    text_size,
                );
                let has_scrollable = row_slice.total_scrollable_width_px > 0.0;
                let cell_style = TabularCellStyle {
                    row_height,
                    cell_font_size,
                    gutter_font_size,
                    colors: &list_colors,
                    font_spec: &list_font_spec,
                };
                range
                    .filter_map(|display_row| {
                        let record_idx = tabular.model.record_at_display_row(display_row)?;
                        let (pinned_vals, scroll_vals) = tabular
                            .model
                            .read_row_cells_for_slice(record_idx, &row_slice);
                        let pinned_cells: Vec<_> = (0..row_slice.pinned_count)
                            .map(|col| {
                                let w = row_slice.pinned_widths[col];
                                let val = pinned_vals.get(col).cloned().unwrap_or_default();
                                let pinned_edge =
                                    col + 1 == row_slice.pinned_count && has_scrollable;
                                render_data_cell(
                                    tabular,
                                    DataCellSpec {
                                        display_row,
                                        coord: TabularCellCoord {
                                            record: Some(record_idx),
                                            column: col,
                                        },
                                        width: w,
                                        text: val,
                                        pinned_edge,
                                    },
                                    cell_style,
                                    cx,
                                )
                            })
                            .collect();
                        let scroll_cells: Vec<_> = row_slice
                            .visible_scrollable
                            .clone()
                            .enumerate()
                            .map(|(offset, col)| {
                                let w = row_slice.visible_scrollable_widths[offset];
                                let val = scroll_vals.get(offset).cloned().unwrap_or_default();
                                render_data_cell(
                                    tabular,
                                    DataCellSpec {
                                        display_row,
                                        coord: TabularCellCoord {
                                            record: Some(record_idx),
                                            column: col,
                                        },
                                        width: w,
                                        text: val,
                                        pinned_edge: false,
                                    },
                                    cell_style,
                                    cx,
                                )
                            })
                            .collect();
                        let wb = &list_colors.workbench;
                        let mut row_el = div()
                            .id(("tabular-row", display_row))
                            .w(px(row_slice.rendered_grid_width_px))
                            .h(px(row_height))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(list_colors.table_border)
                            .child(
                                div()
                                    .w(px(row_slice.row_number_width_px))
                                    .h(px(row_height))
                                    .flex_shrink_0()
                                    .px(px(6.0))
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .border_r_1()
                                    .border_color(list_colors.table_border)
                                    .bg(list_colors.table_header_bg)
                                    .text_size(px(gutter_font_size))
                                    .text_color(wb.text_tertiary)
                                    .child((record_idx + 1).to_string()),
                            )
                            .children(pinned_cells);
                        if row_slice.scrollable_clip_width_px > 0.0 {
                            row_el = row_el.child(
                                div()
                                    .relative()
                                    .w(px(row_slice.scrollable_clip_width_px))
                                    .h(px(row_height))
                                    .flex_shrink_0()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left(px(row_slice.left_offset_px))
                                            .h(px(row_height))
                                            .flex()
                                            .items_center()
                                            .children(scroll_cells),
                                    ),
                            );
                        }
                        Some(row_el)
                    })
                    .collect()
            }),
        )
        .track_scroll(&state.scroll_handle)
        .size_full()
        .into_any_element()
    };

    let hscrollbar = render_horizontal_scrollbar(state, &slice, colors, content_mat, cx);
    let drag_backdrop = render_tabular_drag_backdrop(state, window, cx);

    let bounds_slot = Arc::clone(&state.viewport_bounds);
    let weak_view = cx.weak_entity();
    let bounds_probe = canvas(
        move |bounds, window, cx| {
            let changed = if let Ok(mut guard) = bounds_slot.lock() {
                let prev_w = guard.map(|b| f32::from(b.size.width)).unwrap_or(0.0);
                let next_w = f32::from(bounds.size.width);
                *guard = Some(bounds);
                (next_w - prev_w).abs() > 1.0
            } else {
                false
            };
            if changed {
                let weak = weak_view.clone();
                window.defer(cx, move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.sync_tabular_viewport_columns(cx);
                    });
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full();

    div()
        .id("structured-tabular-panel")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(content_mat.background)
        .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
            if this.tabular_handle_scroll_wheel(event, cx) {
                cx.stop_propagation();
            }
        }))
        .child(bounds_probe)
        .child(toolbar)
        .children(truncated.then(|| {
            div()
                .px(px(10.0))
                .py(px(3.0))
                .text_size(px(11.0))
                .text_color(wb.warning)
                .child(i18n::tabular_truncated_notice(cx))
        }))
        .children(error.map(|msg| {
            div()
                .px(px(10.0))
                .py(px(4.0))
                .text_size(px(11.0))
                .text_color(wb.danger)
                .child(msg)
        }))
        .children(header_row)
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(body_el),
        )
        .children(hscrollbar)
        .children(drag_backdrop)
}
