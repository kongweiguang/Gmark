// @author kongweiguang

//! GPUI virtualized grid renderer for CSV/TSV tables.
//!
//! Uses `uniform_list` for O(visible rows) rendering, `text_input_host` for inline cell editing
//! and row filtering, typography-scaled row height & column widths (zero `TextInput` clipping
//! across 10–40px / 100–300%), first-row header toggle, empty states, and row hover feedback.

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeTypography};
use gpui::{
    ClickEvent, Context, Div, MouseButton, MouseDownEvent, SharedString, Stateful, Styled, canvas,
    div, prelude::*, px, uniform_list,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::layout::{
    tabular_cell_width_px, tabular_grid_width_for_font, tabular_row_height_px,
    tabular_row_number_width_px,
};
use super::model::{SortDirection, TabularCellCoord};
use super::state::TabularState;
use super::toolbar::render_tabular_toolbar;

/// Renders the virtualized CSV/TSV table with toolbar, sticky header, and inline cell editor.
pub fn render_tabular_panel(
    state: &mut TabularState,
    colors: &ThemeColors,
    typography: &ThemeTypography,
    font_family: SharedString,
    prefs: ResolvedVisualPreferences,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let text_size = typography.text_size.clamp(10.0, 40.0);
    let row_height = tabular_row_height_px(text_size, typography.text_line_height);
    let cell_width = tabular_cell_width_px(text_size);
    let row_num_width = tabular_row_number_width_px(text_size);
    let cell_font_size = (text_size * 0.82).clamp(10.0, 40.0);
    let gutter_font_size = (text_size * 0.72).clamp(10.0, 28.0);

    state.sync_viewport_column_window_for_font(text_size);
    let wb = &colors.workbench;
    let content_mat = wb.material(SurfaceKind::Solid, prefs);
    let col_range = state.model.visible_column_range();
    let total_cols = state.model.column_count();
    let visible_rows = state.model.visible_row_count();
    let has_headers = state.model.has_headers;
    let has_filter = !state.model.filter_query.trim().is_empty();
    let headers = state.model.headers();
    let sort = state.model.sort;
    let error = state.error.clone();
    let truncated = state.truncated;
    let table_width = tabular_grid_width_for_font(col_range.len(), text_size);

    let toolbar = render_tabular_toolbar(state, wb, content_mat, cx);

    let header_cells: Vec<_> = col_range
        .clone()
        .map(|col| {
            let label = if !has_headers {
                i18n::tabular_column_fallback(cx, col + 1)
            } else {
                headers
                    .get(col)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| i18n::tabular_column_fallback(cx, col + 1))
            };
            let sort_marker = match sort {
                Some(s) if s.column == col && s.direction == SortDirection::Ascending => " ▲",
                Some(s) if s.column == col && s.direction == SortDirection::Descending => " ▼",
                _ => "",
            };
            let title = format!("{label}{sort_marker}");
            let is_editing = has_headers
                && state.editing_cell
                    == Some(TabularCellCoord {
                        record: None,
                        column: col,
                    });
            let mut cell = div()
                .id(("tabular-header", col))
                .debug_selector(move || format!("tabular-header-{col}"))
                .w(px(cell_width))
                .h(px(row_height))
                .flex_shrink_0()
                .px(px(if is_editing { 4.0 } else { 8.0 }))
                .flex()
                .items_center()
                .border_r_1()
                .border_color(colors.table_border)
                .bg(colors.table_header_bg)
                .hover(|s| s.bg(wb.control_hover))
                .cursor_pointer()
                .font_family(font_family.clone())
                .text_size(px(cell_font_size))
                .text_color(wb.text_primary)
                .overflow_hidden()
                .whitespace_nowrap()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.tabular_handle_header_click(col, event.click_count(), window, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_tabular_context_menu(
                            TabularCellCoord {
                                record: None,
                                column: col,
                            },
                            event.position,
                            window,
                            cx,
                        );
                    }),
                );
            if is_editing {
                cell = cell.child(text_input_host(&state.cell_input));
            } else {
                cell = cell.child(title);
            }
            cell
        })
        .collect();

    let header_row = (total_cols > 0).then(|| {
        div()
            .id("structured-tabular-header-strip")
            .w_full()
            .h(px(row_height))
            .flex()
            .items_center()
            .overflow_hidden()
            .bg(content_mat.background)
            .child(
                div()
                    .id("structured-tabular-header")
                    .debug_selector(|| "structured-tabular-header".to_owned())
                    .w(px(table_width))
                    .h(px(row_height))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(colors.table_border)
                    .bg(colors.table_header_bg)
                    .child(
                        div()
                            .debug_selector(|| "tabular-header-rownum".to_owned())
                            .w(px(row_num_width))
                            .h(px(row_height))
                            .flex_shrink_0()
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .border_r_1()
                            .border_color(colors.table_border)
                            .text_size(px(gutter_font_size))
                            .text_color(wb.text_tertiary)
                            .child("#"),
                    )
                    .children(header_cells),
            )
    });

    let list_colors = colors.clone();
    let list_font_family = font_family;
    let body_el = if visible_rows == 0 {
        div()
            .id("structured-tabular-empty")
            .debug_selector(|| "structured-tabular-empty".to_owned())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(px(12.5))
            .text_color(wb.text_tertiary)
            .child(i18n::tabular_empty_state(cx, has_filter))
            .into_any_element()
    } else {
        uniform_list(
            "structured-tabular-rows",
            visible_rows,
            cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
                let Some(tabular) = view.tabular_state() else {
                    return Vec::new();
                };
                let col_range = tabular.model.visible_column_range();
                let row_width = tabular_grid_width_for_font(col_range.len(), text_size);
                let wb = &list_colors.workbench;
                range
                    .filter_map(|display_row| {
                        let record_idx = tabular.model.record_at_display_row(display_row)?;
                        let values = tabular.model.read_visible_row_cells(record_idx);
                        let cells: Vec<_> = col_range
                            .clone()
                            .enumerate()
                            .map(|(offset, col)| {
                                let coord = TabularCellCoord {
                                    record: Some(record_idx),
                                    column: col,
                                };
                                let text = values.get(offset).cloned().unwrap_or_default();
                                let is_selected = tabular.selected_cell == Some(coord);
                                let is_editing = tabular.editing_cell == Some(coord);
                                let cell_bg = match tabular.cell_match_highlight(coord) {
                                    Some(true) => list_colors.find_match_active_bg,
                                    Some(false) => list_colors.find_match_bg,
                                    None if is_selected => wb.selection,
                                    None => list_colors.table_cell_bg,
                                };
                                let mut cell = div()
                                    .id(("tabular-cell", display_row * 256 + offset))
                                    .debug_selector(move || {
                                        format!("tabular-cell-{display_row}-{col}")
                                    })
                                    .w(px(cell_width))
                                    .h(px(row_height))
                                    .flex_shrink_0()
                                    .px(px(if is_editing {
                                        3.0
                                    } else if is_selected {
                                        7.0
                                    } else {
                                        8.0
                                    }))
                                    .flex()
                                    .items_center()
                                    .when(is_selected || is_editing, |el| {
                                        el.border_1()
                                            .border_color(list_colors.table_cell_active_outline)
                                    })
                                    .when(!is_selected && !is_editing, |el| {
                                        el.border_r_1()
                                            .border_color(list_colors.table_border)
                                            .hover(|s| s.bg(wb.control_hover))
                                    })
                                    .bg(cell_bg)
                                    .font_family(list_font_family.clone())
                                    .text_size(px(cell_font_size))
                                    .text_color(list_colors.text_default)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.tabular_select_or_edit_cell(coord, window, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                this.open_tabular_context_menu(
                                                    coord,
                                                    event.position,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ),
                                    );
                                if is_editing {
                                    cell = cell.child(text_input_host(&tabular.cell_input));
                                } else {
                                    cell = cell.child(text);
                                }
                                cell
                            })
                            .collect();

                        Some(
                            div()
                                .id(("tabular-row", display_row))
                                .w(px(row_width))
                                .h(px(row_height))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .border_b_1()
                                .border_color(list_colors.table_border)
                                .child(
                                    div()
                                        .w(px(row_num_width))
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
                                .children(cells),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&state.scroll_handle)
        .size_full()
        .into_any_element()
    };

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
}
