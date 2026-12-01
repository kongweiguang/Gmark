// @author kongweiguang

//! GPUI virtualized renderer for JSON Lines structure & streaming validation view.

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, Stateful, Styled, div, prelude::*, px, uniform_list,
};

use crate::i18n;
use crate::projections::JsonLinesValueKind;
use crate::view::StructuredSurfaceView;

use super::model::JsonLinesState;

const ROW_HEIGHT: f32 = 30.0;

/// Renders the virtualized JSONL record list with streaming validation summary and filter bar.
pub fn render_json_lines_panel(
    state: &JsonLinesState,
    colors: &ThemeColors,
    prefs: ResolvedVisualPreferences,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let wb = &colors.workbench;
    let content_mat = wb.material(SurfaceKind::Solid, prefs);
    let (valid, invalid, total) = state.validation_counts();
    let visible = state.visible_count();
    let summary = i18n::jsonl_validation_summary(cx, total, valid, invalid);
    let error = state.error.clone();

    let toolbar = div()
        .id("structured-jsonl-toolbar")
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
        .child(
            div()
                .ml_auto()
                .whitespace_nowrap()
                .text_size(px(11.0))
                .text_color(if invalid > 0 {
                    wb.warning
                } else {
                    wb.text_tertiary
                })
                .child(summary),
        );

    let list_colors = colors.clone();
    let list = uniform_list(
        "structured-jsonl-rows",
        visible,
        cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
            let Some(jsonl) = view.json_lines_state() else {
                return Vec::new();
            };
            let wb = &list_colors.workbench;
            range
                .filter_map(|display_row| {
                    let record_idx = jsonl.record_index_at_display(display_row)?;
                    let record = jsonl.records().get(record_idx)?;
                    let is_selected = jsonl.selected_record == Some(record_idx);
                    let is_editing = jsonl.editing_record == Some(record_idx);
                    let row_bg = match jsonl.record_match_highlight(record_idx) {
                        Some(true) => list_colors.find_match_active_bg,
                        Some(false) => list_colors.find_match_bg,
                        None if is_selected => wb.selection,
                        None => list_colors.table_cell_bg,
                    };
                    let badge_color = match record.kind {
                        JsonLinesValueKind::Invalid => wb.danger,
                        JsonLinesValueKind::Object | JsonLinesValueKind::Array => {
                            list_colors.code_syntax_type
                        }
                        JsonLinesValueKind::String => list_colors.code_syntax_string,
                        JsonLinesValueKind::Number => list_colors.code_syntax_number,
                        JsonLinesValueKind::Boolean => list_colors.code_syntax_keyword,
                        JsonLinesValueKind::Null => wb.text_tertiary,
                    };
                    let body = if is_editing {
                        text_input_host(&jsonl.edit_input).into_any_element()
                    } else if let Some(err) = &record.validation_error {
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .items_center()
                            .gap(px(8.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(wb.danger)
                                    .child(i18n::jsonl_row_error(cx, err)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_color(wb.text_tertiary)
                                    .child(record.summary.as_ref().to_owned()),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(list_colors.text_default)
                            .child(record.summary.as_ref().to_owned())
                            .into_any_element()
                    };

                    Some(
                        div()
                            .id(("jsonl-row", display_row))
                            .debug_selector(move || format!("jsonl-row-{display_row}"))
                            .w_full()
                            .h(px(ROW_HEIGHT))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .border_b_1()
                            .border_color(list_colors.table_border)
                            .bg(row_bg)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.jsonl_select_or_edit_record(record_idx, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.open_jsonl_context_menu(
                                        record_idx,
                                        event.position,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                div()
                                    .w(px(44.0))
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(wb.text_tertiary)
                                    .child(format!("L{}", record.line_number)),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("jsonl-badge-{display_row}"))
                                    .w(px(36.0))
                                    .h(px(20.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px(px(4.0))
                                    .rounded(px(4.0))
                                    .bg(wb.control_surface)
                                    .text_size(px(10.5))
                                    .text_color(badge_color)
                                    .child(record.kind.badge()),
                            )
                            .child(body),
                    )
                })
                .collect()
        }),
    )
    .track_scroll(&state.scroll_handle)
    .size_full();

    div()
        .id("structured-jsonl-panel")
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
        .child(div().flex_1().min_h(px(0.0)).w_full().child(list))
}
