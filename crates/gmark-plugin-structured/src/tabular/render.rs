// @author kongweiguang

//! GPUI virtualized grid renderer for CSV/TSV tables.
//!
//! Uses `uniform_list` for O(visible rows) rendering, `text_input_host` for inline cell editing
//! and row filtering, `find_match_bg`/`find_match_active_bg` for match highlights, and explicit
//! `.text_color(...)` on every `svg()`.

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::{Context, Div, SharedString, Stateful, Styled, div, prelude::*, px, svg, uniform_list};

use crate::view::StructuredSurfaceView;

use super::model::{SortDirection, TabularCellCoord};
use super::state::TabularState;

const ROW_HEIGHT: f32 = 28.0;
const ROW_NUMBER_WIDTH: f32 = 52.0;
const CELL_WIDTH: f32 = 160.0;
const ICON_SEARCH: &str = "icon/ui/search.svg";

/// Renders the virtualized CSV/TSV table with toolbar, sticky header, and inline cell editor.
pub fn render_tabular_panel(
    state: &TabularState,
    colors: &ThemeColors,
    prefs: ResolvedVisualPreferences,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let wb = &colors.workbench;
    let content_mat = wb.material(SurfaceKind::Solid, prefs);
    let col_range = state.model.visible_column_range();
    let total_cols = state.model.column_count();
    let total_rows = state.model.total_record_count();
    let visible_rows = state.model.visible_row_count();
    let headers = state.model.headers();
    let sort = state.model.sort;
    let error = state.error.clone();

    let pager_label = SharedString::from(format!(
        "Cols {}-{} / {} · Rows {}/{}",
        if total_cols == 0 {
            0
        } else {
            col_range.start + 1
        },
        col_range.end,
        total_cols,
        visible_rows,
        total_rows
    ));

    let toolbar = div()
        .id("structured-tabular-toolbar")
        .h(px(34.0))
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
                .gap(px(6.0))
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(wb.border_subtle)
                .bg(wb.input_surface)
                .child(svg().path(ICON_SEARCH).size(px(13.0)).text_color(wb.icon))
                .child(text_input_host(&state.filter_input)),
        )
        .child(
            div()
                .id("tabular-col-prev")
                .px(px(7.0))
                .py(px(3.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .bg(wb.control_surface)
                .hover(|s| s.bg(wb.control_hover))
                .text_size(px(11.0))
                .text_color(wb.text_secondary)
                .child("◀ Cols")
                .on_click(cx.listener(|this, _, _, cx| this.tabular_shift_columns(false, cx))),
        )
        .child(
            div()
                .id("tabular-col-next")
                .px(px(7.0))
                .py(px(3.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .bg(wb.control_surface)
                .hover(|s| s.bg(wb.control_hover))
                .text_size(px(11.0))
                .text_color(wb.text_secondary)
                .child("Cols ▶")
                .on_click(cx.listener(|this, _, _, cx| this.tabular_shift_columns(true, cx))),
        )
        .child(
            div()
                .ml_auto()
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
                .unwrap_or_else(|| format!("Column {}", col + 1));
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
                .w(px(CELL_WIDTH))
                .h(px(ROW_HEIGHT))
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tabular_toggle_sort(col, cx);
                }));
            if is_editing {
                cell = cell.child(text_input_host(&state.cell_input));
            } else {
                cell = cell.child(title);
            }
            cell
        })
        .collect();

    let header_row = div()
        .id("structured-tabular-header")
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(colors.table_border)
        .bg(colors.table_header_bg)
        .child(
            div()
                .w(px(ROW_NUMBER_WIDTH))
                .h(px(ROW_HEIGHT))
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
        .children(header_cells);

    let list_colors = colors.clone();
    let list = uniform_list(
        "structured-tabular-rows",
        visible_rows,
        cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
            let Some(tabular) = view.tabular_state() else {
                return Vec::new();
            };
            let col_range = tabular.model.visible_column_range();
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
                                None => list_colors.table_cell_bg,
                            };
                            let mut cell = div()
                                .id(("tabular-cell", display_row * 256 + offset))
                                .w(px(CELL_WIDTH))
                                .h(px(ROW_HEIGHT))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .border_r_1()
                                .border_color(if is_selected {
                                    list_colors.table_cell_active_outline
                                } else {
                                    list_colors.table_border
                                })
                                .bg(cell_bg)
                                .text_size(px(12.0))
                                .text_color(list_colors.text_default)
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.tabular_select_or_edit_cell(coord, window, cx);
                                }));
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
                            .h(px(ROW_HEIGHT))
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(list_colors.table_border)
                            .child(
                                div()
                                    .w(px(ROW_NUMBER_WIDTH))
                                    .h(px(ROW_HEIGHT))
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
    .track_scroll(state.scroll_handle.clone())
    .size_full();

    div()
        .id("structured-tabular-panel")
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(content_mat.background)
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
        .child(div().flex_1().min_h(px(0.0)).child(list))
}
