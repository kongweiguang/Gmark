// @author kongweiguang

//! Calm, single-row 38px toolbar for the CSV/TSV virtualized table view:
//! row filter input, first-row header toggle, compact Freeze Col 1 toggle, compact `+ Row` action,
//! and right-aligned column/row summary.

use gmark_ui::text::text_input_host;
use gmark_ui::theme::{MaterialStyle, WorkbenchThemeTokens};
use gpui::{Context, Div, Stateful, Styled, div, prelude::*, px, svg};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::layout::HorizontalColumnSlice;
use super::state::TabularState;

const ICON_PLUS: &str = "icon/ui/plus.svg";

/// Renders the CSV/TSV filter, header toggle, Freeze Col 1 toggle, `+ Row` button, and summary.
pub(super) fn render_tabular_toolbar(
    state: &TabularState,
    slice: &HorizontalColumnSlice,
    read_only: bool,
    wb: &WorkbenchThemeTokens,
    content_mat: MaterialStyle,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let total_cols = state.model.column_count();
    let total_rows = state.model.total_record_count();
    let visible_rows = state.model.visible_row_count();
    let has_headers = state.model.has_headers;
    let is_pinned = state.model.effective_pinned_columns() > 0;
    let (col_start, col_end) = slice.visible_column_display_bounds(total_cols);

    let summary_label =
        i18n::tabular_pager_summary(cx, col_start, col_end, total_cols, visible_rows, total_rows);

    let header_toggle_btn = toggle_pill(
        "tabular-toggle-headers",
        i18n::tabular_first_row_header(cx),
        has_headers,
        true,
        wb,
        Some(cx.listener(|this, _, _, cx| this.tabular_toggle_has_headers(cx))),
    );

    let can_pin = total_cols > 0;
    let pin_toggle_btn = toggle_pill(
        "tabular-toggle-pin",
        i18n::tabular_freeze_col_one(cx, is_pinned),
        is_pinned,
        can_pin,
        wb,
        can_pin.then(|| cx.listener(|this, _, _, cx| this.tabular_toggle_pin_first_column(cx))),
    );

    let add_row_enabled = !read_only;
    let add_row_color = if add_row_enabled {
        wb.text_secondary
    } else {
        wb.text_tertiary.opacity(0.55)
    };
    let mut add_row_btn = div()
        .id("tabular-add-row")
        .debug_selector(|| "tabular-add-row".to_owned())
        .flex_shrink_0()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .whitespace_nowrap()
        .text_size(px(11.0))
        .bg(if add_row_enabled {
            wb.control_surface
        } else {
            wb.control_surface.opacity(0.45)
        })
        .text_color(add_row_color)
        .child(
            svg()
                .path(ICON_PLUS)
                .size(px(11.0))
                .text_color(add_row_color),
        )
        .child(i18n::tabular_add_row(cx));
    if add_row_enabled {
        add_row_btn = add_row_btn
            .cursor_pointer()
            .hover(|s| s.bg(wb.control_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.tabular_insert_row(None, false, cx);
            }));
    }

    div()
        .id("structured-tabular-toolbar")
        .h(px(38.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .overflow_hidden()
        .border_b_1()
        .border_color(content_mat.border)
        .bg(content_mat.background)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(80.0))
                .max_w(px(240.0))
                .items_center()
                .child(text_input_host(&state.filter_input)),
        )
        .child(header_toggle_btn)
        .child(pin_toggle_btn)
        .child(add_row_btn)
        .child(
            div()
                .ml_auto()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(11.0))
                .text_color(wb.text_tertiary)
                .child(summary_label),
        )
}

fn toggle_pill(
    id: &'static str,
    label: gpui::SharedString,
    active: bool,
    enabled: bool,
    wb: &WorkbenchThemeTokens,
    handler: Option<impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static>,
) -> Stateful<Div> {
    let mut btn = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex_shrink_0()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .whitespace_nowrap()
        .text_size(px(11.0))
        .bg(if !enabled {
            wb.control_surface.opacity(0.45)
        } else if active {
            wb.accent.opacity(0.16)
        } else {
            wb.control_surface
        })
        .text_color(if !enabled {
            wb.text_tertiary.opacity(0.55)
        } else if active {
            wb.accent
        } else {
            wb.text_secondary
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
