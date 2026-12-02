// @author kongweiguang

//! GPUI virtualized grid renderer for CSV/TSV tables.
//!
//! Uses `uniform_list` for O(visible rows) rendering, `text_input_host` for inline cell editing
//! and row filtering (without double outer borders), unified `TABULAR_*` column geometry with
//! `.flex_shrink_0()` on header and data cells for pixel-exact alignment, and four-sided focus
//! outlines on selected cells.

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::{
    ClickEvent, Context, Div, MouseButton, MouseDownEvent, Stateful, Styled, canvas, div,
    prelude::*, px, uniform_list,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::layout::{
    TABULAR_CELL_WIDTH, TABULAR_ROW_HEIGHT, TABULAR_ROW_NUMBER_WIDTH, tabular_grid_width,
};
use super::model::{SortDirection, TabularCellCoord};
use super::state::TabularState;

/// Renders the virtualized CSV/TSV table with toolbar, sticky header, and inline cell editor.
pub fn render_tabular_panel(
    state: &mut TabularState,
    colors: &ThemeColors,
    prefs: ResolvedVisualPreferences,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    state.sync_viewport_column_window();
    let wb = &colors.workbench;
    let content_mat = wb.material(SurfaceKind::Solid, prefs);
    let col_range = state.model.visible_column_range();
    let total_cols = state.model.column_count();
    let total_rows = state.model.total_record_count();
    let visible_rows = state.model.visible_row_count();
    let can_prev = state.model.can_shift_columns_prev();
    let can_next = state.model.can_shift_columns_next();
    let headers = state.model.headers();
    let sort = state.model.sort;
    let error = state.error.clone();
    let table_width = tabular_grid_width(col_range.len());

    let pager_label = i18n::tabular_pager_summary(
        cx,
        if total_cols == 0 {
            0
        } else {
            col_range.start + 1
        },
        col_range.end,
        total_cols,
        visible_rows,
        total_rows,
    );

    let prev_btn = pager_button(
        "tabular-col-prev",
        i18n::tabular_prev_cols(cx),
        can_prev,
        wb,
        can_prev.then(|| {
            cx.listener(|this, _, _, cx| this.tabular_shift_columns(false, cx))
        }),
    );
    let next_btn = pager_button(
        "tabular-col-next",
        i18n::tabular_next_cols(cx),
        can_next,
        wb,
        can_next.then(|| {
            cx.listener(|this, _, _, cx| this.tabular_shift_columns(true, cx))
        }),
    );

    let toolbar = div()
        .id("structured-tabular-toolbar")
        .h(px(36.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .border_b_1()
        .border_color(content_mat.border)
        .bg(content_mat.background)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(120.0))
                .max_w(px(300.0))
                .items_center()
                .child(text_input_host(&state.filter_input)),
        )
        .child(prev_btn)
        .child(next_btn)
        .child(
            div()
                .ml_auto()
                .whitespace_nowrap()
                .text_size(px(11.0))
                .text_color(wb.text_tertiary)
                .child(pager_label),
        );

    let header_cells: Vec<_> = col_range
        .clone()
        .map(|col| {
            let label = headers
                .get(col)
                .cloned()
                .unwrap_or_else(|| i18n::tabular_column_fallback(cx, col + 1));
            let sort_marker = match sort {
                Some(s) if s.column == col && s.direction == SortDirection::Ascending => " ▲",
                Some(s) if s.column == col && s.direction == SortDirection::Descending => " ▼",
                _ => "",
            };
            let title = format!("{label}{sort_marker}");
            let is_editing = state.editing_cell
                == Some(TabularCellCoord {
                    record: None,
                    column: col,
                });
            let mut cell = div()
                .id(("tabular-header", col))
                .debug_selector(move || format!("tabular-header-{col}"))
                .w(px(TABULAR_CELL_WIDTH))
                .h(px(TABULAR_ROW_HEIGHT))
                .flex_shrink_0()
                .px(px(8.0))
                .flex()
                .items_center()
                .border_r_1()
                .border_color(colors.table_border)
                .bg(colors.table_header_bg)
                .cursor_pointer()
                .text_size(px(12.0))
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

    // Size the header grid to the exact visible column span so no stray border line extends
    // into empty space to the right of the final column.
    let header_row = div()
        .id("structured-tabular-header-strip")
        .w_full()
        .h(px(TABULAR_ROW_HEIGHT))
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(content_mat.background)
        .child(
            div()
                .id("structured-tabular-header")
                .debug_selector(|| "structured-tabular-header".to_owned())
                .w(px(table_width))
                .h(px(TABULAR_ROW_HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(colors.table_border)
                .bg(colors.table_header_bg)
                .child(
                    div()
                        .debug_selector(|| "tabular-header-rownum".to_owned())
                        .w(px(TABULAR_ROW_NUMBER_WIDTH))
                        .h(px(TABULAR_ROW_HEIGHT))
                        .flex_shrink_0()
                        .px(px(6.0))
                        .flex()
                        .items_center()
                        .justify_end()
                        .border_r_1()
                        .border_color(colors.table_border)
                        .text_size(px(11.0))
                        .text_color(wb.text_tertiary)
                        .child("#"),
                )
                .children(header_cells),
        );

    let list_colors = colors.clone();
    let list = uniform_list(
        "structured-tabular-rows",
        visible_rows,
        cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
            let Some(tabular) = view.tabular_state() else {
                return Vec::new();
            };
            let col_range = tabular.model.visible_column_range();
            let row_width = tabular_grid_width(col_range.len());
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
                                .w(px(TABULAR_CELL_WIDTH))
                                .h(px(TABULAR_ROW_HEIGHT))
                                .flex_shrink_0()
                                .px(px(if is_selected || is_editing { 7.0 } else { 8.0 }))
                                .flex()
                                .items_center()
                                .when(is_selected || is_editing, |el| {
                                    el.border_1()
                                        .border_color(list_colors.table_cell_active_outline)
                                })
                                .when(!is_selected && !is_editing, |el| {
                                    el.border_r_1().border_color(list_colors.table_border)
                                })
                                .bg(cell_bg)
                                .text_size(px(12.0))
                                .text_color(list_colors.text_default)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.tabular_select_or_edit_cell(coord, window, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.open_tabular_context_menu(
                                            coord,
                                            event.position,
                                            window,
                                            cx,
                                        );
                                    }),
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
                            .h(px(TABULAR_ROW_HEIGHT))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(list_colors.table_border)
                            .child(
                                div()
                                    .w(px(TABULAR_ROW_NUMBER_WIDTH))
                                    .h(px(TABULAR_ROW_HEIGHT))
                                    .flex_shrink_0()
                                    .px(px(6.0))
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .border_r_1()
                                    .border_color(list_colors.table_border)
                                    .bg(list_colors.table_header_bg)
                                    .text_size(px(11.0))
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
    .size_full();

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
        .children(error.map(|msg| {
            div()
                .px(px(10.0))
                .py(px(4.0))
                .text_size(px(11.0))
                .text_color(wb.danger)
                .child(msg)
        }))
        .child(header_row)
        .child(div().flex_1().min_h(px(0.0)).overflow_hidden().child(list))
}

fn pager_button(
    id: &'static str,
    label: gpui::SharedString,
    enabled: bool,
    wb: &gmark_ui::theme::WorkbenchThemeTokens,
    handler: Option<impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static>,
) -> Stateful<Div> {
    let mut btn = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .whitespace_nowrap()
        .text_size(px(11.0))
        .bg(if enabled {
            wb.control_surface
        } else {
            wb.control_surface.opacity(0.45)
        })
        .text_color(if enabled {
            wb.text_secondary
        } else {
            wb.text_tertiary.opacity(0.55)
        })
        .child(label);
    if enabled {
        btn = btn.cursor_pointer().hover(|s| s.bg(wb.control_hover));
        if let Some(cb) = handler {
            btn = btn.on_click(cb);
        }
    }
    btn
}
