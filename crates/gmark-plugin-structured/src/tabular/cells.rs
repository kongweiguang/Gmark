// @author kongweiguang

//! Header strip, resizable column header cells, and data cells for CSV/TSV virtualized tables.

use gmark_ui::text::{ResolvedGpuiFont, text_input_host};
use gmark_ui::theme::{MaterialStyle, ThemeColors};
use gpui::{
    ClickEvent, Context, Div, MouseButton, MouseDownEvent, Stateful, Styled, div, prelude::*, px,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::layout::HorizontalColumnSlice;
use super::model::{ColumnSort, SortDirection, TabularCellCoord};
use super::state::TabularState;

/// Shared typography and color metrics passed to tabular header and data cell renderers.
#[derive(Clone, Copy)]
pub(super) struct TabularCellStyle<'a> {
    pub row_height: f32,
    pub cell_font_size: f32,
    pub gutter_font_size: f32,
    pub colors: &'a ThemeColors,
    pub font_spec: &'a ResolvedGpuiFont,
}

/// Geometry and pin-edge metadata for a single rendered cell column slot.
#[derive(Clone, Copy)]
struct HeaderCellSpec {
    col: usize,
    width: f32,
    pinned_edge: bool,
}

/// Data row cell coordinate and display metadata bundled to keep renderer signatures compact.
pub(super) struct DataCellSpec {
    pub display_row: usize,
    pub coord: TabularCellCoord,
    pub width: f32,
    pub text: String,
    pub pinned_edge: bool,
}

/// Renders the sticky header strip using the exact same [`HorizontalColumnSlice`] as data rows.
pub(super) fn render_header_strip(
    state: &TabularState,
    slice: &HorizontalColumnSlice,
    headers: &[String],
    content_mat: MaterialStyle,
    style: TabularCellStyle<'_>,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let has_headers = state.model.has_headers;
    let sort = state.model.sort;
    let wb = &style.colors.workbench;
    let has_scrollable = slice.total_scrollable_width_px > 0.0;
    let pinned_cells: Vec<_> = (0..slice.pinned_count)
        .map(|col| {
            let spec = HeaderCellSpec {
                col,
                width: slice.pinned_widths[col],
                pinned_edge: col + 1 == slice.pinned_count && has_scrollable,
            };
            render_header_cell(state, spec, headers, has_headers, sort, style, cx)
        })
        .collect();
    let scroll_cells: Vec<_> = slice
        .visible_scrollable
        .clone()
        .enumerate()
        .map(|(offset, col)| {
            let spec = HeaderCellSpec {
                col,
                width: slice.visible_scrollable_widths[offset],
                pinned_edge: false,
            };
            render_header_cell(state, spec, headers, has_headers, sort, style, cx)
        })
        .collect();

    let mut header_inner = div()
        .id("structured-tabular-header")
        .debug_selector(|| "structured-tabular-header".to_owned())
        .w(px(slice.rendered_grid_width_px))
        .h(px(style.row_height))
        .flex_shrink_0()
        .flex()
        .items_center()
        .border_b_1()
        .border_color(style.colors.table_border)
        .bg(style.colors.table_header_bg)
        .child(
            div()
                .debug_selector(|| "tabular-header-rownum".to_owned())
                .w(px(slice.row_number_width_px))
                .h(px(style.row_height))
                .flex_shrink_0()
                .px(px(6.0))
                .flex()
                .items_center()
                .justify_end()
                .border_r_1()
                .border_color(style.colors.table_border)
                .text_size(px(style.gutter_font_size))
                .text_color(wb.text_tertiary)
                .child("#"),
        )
        .children(pinned_cells);

    if slice.scrollable_clip_width_px > 0.0 {
        header_inner = header_inner.child(
            div()
                .relative()
                .w(px(slice.scrollable_clip_width_px))
                .h(px(style.row_height))
                .flex_shrink_0()
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(slice.left_offset_px))
                        .h(px(style.row_height))
                        .flex()
                        .items_center()
                        .children(scroll_cells),
                ),
        );
    }

    div()
        .id("structured-tabular-header-strip")
        .w_full()
        .h(px(style.row_height))
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(content_mat.background)
        .child(header_inner)
}

fn render_header_cell(
    state: &TabularState,
    spec: HeaderCellSpec,
    headers: &[String],
    has_headers: bool,
    sort: Option<ColumnSort>,
    style: TabularCellStyle<'_>,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let HeaderCellSpec {
        col,
        width: col_width,
        pinned_edge,
    } = spec;
    let colors = style.colors;
    let row_height = style.row_height;
    let cell_font_size = style.cell_font_size;
    let font_spec = style.font_spec;
    let wb = &colors.workbench;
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
    let is_resizing = state.column_resize_drag.is_some_and(|d| d.column == col);

    let resize_handle = div()
        .id(("tabular-col-resize", col))
        .debug_selector(move || format!("tabular-col-resize-{col}"))
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(6.0))
        .cursor_col_resize()
        .when(is_resizing, |el| {
            el.border_r_2()
                .border_color(colors.table_cell_active_outline)
        })
        .when(!is_resizing, |el| {
            el.hover(|s| {
                s.border_r_2()
                    .border_color(colors.table_cell_active_outline)
            })
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                if event.click_count >= 2 {
                    this.tabular_auto_fit_column(col, cx);
                } else {
                    this.tabular_begin_column_resize(
                        col,
                        f32::from(event.position.x),
                        col_width,
                        cx,
                    );
                }
            }),
        )
        .on_click(cx.listener(|_, _, _, cx| {
            cx.stop_propagation();
        }));

    let mut cell = div()
        .id(("tabular-header", col))
        .debug_selector(move || format!("tabular-header-{col}"))
        .relative()
        .w(px(col_width))
        .h(px(row_height))
        .flex_shrink_0()
        .px(px(if is_editing { 4.0 } else { 8.0 }))
        .flex()
        .items_center()
        .when(pinned_edge, |el| {
            el.border_r_2().border_color(colors.table_border)
        })
        .when(!pinned_edge, |el| {
            el.border_r_1().border_color(colors.table_border)
        })
        .bg(colors.table_header_bg)
        .hover(|s| s.bg(wb.control_hover))
        .cursor_pointer()
        .when_some(font_spec.family.clone(), |el, family| {
            el.font_family(family)
        })
        .when_some(font_spec.fallbacks.clone(), |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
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
    cell.child(resize_handle)
}

/// Renders one virtualized data cell inside either the pinned or scrollable row segment.
pub(super) fn render_data_cell(
    tabular: &TabularState,
    spec: DataCellSpec,
    style: TabularCellStyle<'_>,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let DataCellSpec {
        display_row,
        coord,
        width: col_width,
        text,
        pinned_edge,
    } = spec;
    let colors = style.colors;
    let row_height = style.row_height;
    let cell_font_size = style.cell_font_size;
    let font_spec = style.font_spec;
    let col = coord.column;
    let wb = &colors.workbench;
    let is_selected = tabular.selected_cell == Some(coord);
    let is_editing = tabular.editing_cell == Some(coord);
    let cell_bg = match tabular.cell_match_highlight(coord) {
        Some(true) => colors.find_match_active_bg,
        Some(false) => colors.find_match_bg,
        None if is_selected => wb.selection,
        None => colors.table_cell_bg,
    };
    let mut cell = div()
        .id(("tabular-cell", display_row * 65536 + col))
        .debug_selector(move || format!("tabular-cell-{display_row}-{col}"))
        .w(px(col_width))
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
            el.border_1().border_color(colors.table_cell_active_outline)
        })
        .when(!is_selected && !is_editing && pinned_edge, |el| {
            el.border_r_2()
                .border_color(colors.table_border)
                .hover(|s| s.bg(wb.control_hover))
        })
        .when(!is_selected && !is_editing && !pinned_edge, |el| {
            el.border_r_1()
                .border_color(colors.table_border)
                .hover(|s| s.bg(wb.control_hover))
        })
        .bg(cell_bg)
        .when_some(font_spec.family.clone(), |el, family| {
            el.font_family(family)
        })
        .when_some(font_spec.fallbacks.clone(), |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
        .text_size(px(cell_font_size))
        .text_color(colors.text_default)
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
                this.open_tabular_context_menu(coord, event.position, window, cx);
            }),
        );
    if is_editing {
        cell = cell.child(text_input_host(&tabular.cell_input));
    } else {
        cell = cell.child(text);
    }
    cell
}
