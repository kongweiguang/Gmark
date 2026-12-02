// @author kongweiguang

//! Toolbar and column-pager buttons for the CSV/TSV virtualized table view.

use gmark_ui::theme::{MaterialStyle, WorkbenchThemeTokens};
use gpui::{Context, Div, Stateful, Styled, div, prelude::*, px};
use gmark_ui::text::text_input_host;

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::state::TabularState;

/// Renders the CSV/TSV filter, first-row header toggle, column pager, and row summary toolbar.
pub(super) fn render_tabular_toolbar(
    state: &TabularState,
    wb: &WorkbenchThemeTokens,
    content_mat: MaterialStyle,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let col_range = state.model.visible_column_range();
    let total_cols = state.model.column_count();
    let total_rows = state.model.total_record_count();
    let visible_rows = state.model.visible_row_count();
    let has_headers = state.model.has_headers;
    let can_prev = state.model.can_shift_columns_prev();
    let can_next = state.model.can_shift_columns_next();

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

    let header_toggle_btn = div()
        .id("tabular-toggle-headers")
        .debug_selector(|| "tabular-toggle-headers".to_owned())
        .flex_shrink_0()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .whitespace_nowrap()
        .cursor_pointer()
        .text_size(px(11.0))
        .bg(if has_headers {
            wb.accent.opacity(0.16)
        } else {
            wb.control_surface
        })
        .text_color(if has_headers {
            wb.accent
        } else {
            wb.text_secondary
        })
        .hover(|s| s.bg(wb.control_hover))
        .child(i18n::tabular_first_row_header(cx))
        .on_click(cx.listener(|this, _, _, cx| this.tabular_toggle_has_headers(cx)));

    let prev_btn = pager_button(
        "tabular-col-prev",
        i18n::tabular_prev_cols(cx),
        can_prev,
        wb,
        can_prev.then(|| cx.listener(|this, _, _, cx| this.tabular_shift_columns(false, cx))),
    );
    let next_btn = pager_button(
        "tabular-col-next",
        i18n::tabular_next_cols(cx),
        can_next,
        wb,
        can_next.then(|| cx.listener(|this, _, _, cx| this.tabular_shift_columns(true, cx))),
    );

    div()
        .id("structured-tabular-toolbar")
        .h(px(38.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .overflow_hidden()
        .border_b_1()
        .border_color(content_mat.border)
        .bg(content_mat.background)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(80.0))
                .max_w(px(280.0))
                .items_center()
                .child(text_input_host(&state.filter_input)),
        )
        .child(header_toggle_btn)
        .child(prev_btn)
        .child(next_btn)
        .child(
            div()
                .ml_auto()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(11.0))
                .text_color(wb.text_tertiary)
                .child(pager_label),
        )
}

fn pager_button(
    id: &'static str,
    label: gpui::SharedString,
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
