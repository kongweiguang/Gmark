// @author kongweiguang

//! GPUI virtualized renderer for JSON Lines structure & streaming validation view.
//!
//! Dynamically scales row height and typography (`10–40px` / `100–300%`) so inline `TextInput`
//! editing never clips vertically, provides empty states and hover feedback, and clips narrow
//! toolbars cleanly.

use gmark_config::ResolvedVisualPreferences;
use gmark_plugin_source::source_row_height_px;
use gmark_ui::text::{ResolvedGpuiFont, text_input_host};
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeTypography};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, Stateful, Styled, div, prelude::*, px, svg,
    uniform_list,
};

use crate::i18n;
use crate::projections::JsonLinesValueKind;
use crate::view::StructuredSurfaceView;

use super::model::JsonLinesState;

const INLINE_INPUT_MIN_ROW_HEIGHT: f32 = 34.0;
const ICON_PLUS: &str = "icon/ui/plus.svg";

/// Theme, typography, read-only, and visual preference bundle passed into [`render_json_lines_panel`].
pub struct JsonLinesRenderStyle<'a> {
    pub read_only: bool,
    pub colors: &'a ThemeColors,
    pub typography: &'a ThemeTypography,
    pub font_spec: ResolvedGpuiFont,
    pub prefs: ResolvedVisualPreferences,
}

/// Computes JSONL virtual-list row height from active theme typography (`10–40px` / `100–300%`).
#[must_use]
pub fn jsonl_row_height_px(text_size: f32, line_height_ratio: f32) -> f32 {
    let safe_size = if text_size.is_finite() {
        text_size.clamp(10.0, 40.0)
    } else {
        16.0
    };
    let safe_ratio = if line_height_ratio.is_finite() {
        line_height_ratio.clamp(1.0, 3.0)
    } else {
        1.5
    };
    (source_row_height_px(safe_size, safe_ratio) + 6.0).max(INLINE_INPUT_MIN_ROW_HEIGHT)
}

/// Renders the virtualized JSONL record list with streaming validation summary, add-record action, and filter bar.
pub fn render_json_lines_panel(
    state: &JsonLinesState,
    style: JsonLinesRenderStyle<'_>,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let JsonLinesRenderStyle {
        read_only,
        colors,
        typography,
        font_spec,
        prefs,
    } = style;
    let text_size = typography.text_size.clamp(10.0, 40.0);
    let row_height = jsonl_row_height_px(text_size, typography.text_line_height);
    let row_font_size = (text_size * 0.82).clamp(10.0, 40.0);
    let meta_font_size = (text_size * 0.72).clamp(10.0, 26.0);
    let badge_h = (meta_font_size + 9.0).clamp(20.0, row_height - 8.0);
    let line_col_w = (44.0 * (text_size / 16.0).max(1.0)).round();
    let badge_w = (38.0 * (text_size / 16.0).max(1.0)).round();

    let wb = &colors.workbench;
    let content_mat = wb.material(SurfaceKind::Solid, prefs);
    let (valid, invalid, total) = state.validation_counts();
    let visible = state.visible_count();
    let has_filter = !state.filter_query.trim().is_empty();
    let summary = i18n::jsonl_validation_summary(cx, total, valid, invalid);
    let error = state.error.clone();

    let add_enabled = !read_only;
    let add_color = if add_enabled {
        wb.text_secondary
    } else {
        wb.text_tertiary.opacity(0.55)
    };
    let mut add_record_btn = div()
        .id("jsonl-add-record")
        .debug_selector(|| "jsonl-add-record".to_owned())
        .flex_shrink_0()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .whitespace_nowrap()
        .text_size(px(11.0))
        .bg(if add_enabled {
            wb.control_surface
        } else {
            wb.control_surface.opacity(0.45)
        })
        .text_color(add_color)
        .child(svg().path(ICON_PLUS).size(px(11.0)).text_color(add_color))
        .child(i18n::jsonl_add_record(cx));
    if add_enabled {
        add_record_btn = add_record_btn
            .cursor_pointer()
            .hover(|s| s.bg(wb.control_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.jsonl_append_record(cx);
            }));
    }

    let toolbar = div()
        .id("structured-jsonl-toolbar")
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
                .min_w(px(100.0))
                .max_w(px(300.0))
                .items_center()
                .child(text_input_host(&state.filter_input)),
        )
        .child(add_record_btn)
        .child(
            div()
                .ml_auto()
                .min_w(px(0.0))
                .overflow_hidden()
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
    let list_font_spec = font_spec;
    let body_el = if visible == 0 {
        let mut empty = div()
            .id("structured-jsonl-empty")
            .debug_selector(|| "structured-jsonl-empty".to_owned())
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
                    .child(i18n::jsonl_empty_state(cx, has_filter)),
            );
        if !has_filter && !read_only {
            let btn_fg = wb.text_primary;
            empty = empty.child(
                div()
                    .id("structured-jsonl-empty-add")
                    .debug_selector(|| "structured-jsonl-empty-add".to_owned())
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
                    .child(svg().path(ICON_PLUS).size(px(12.0)).text_color(btn_fg))
                    .child(i18n::jsonl_add_record(cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.jsonl_append_record(cx);
                    })),
            );
        }
        empty.into_any_element()
    } else {
        uniform_list(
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
                                .h(px(row_height))
                                .px(px(10.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .border_b_1()
                                .border_color(list_colors.table_border)
                                .bg(row_bg)
                                .when(!is_selected && !is_editing, |el| {
                                    el.hover(|s| s.bg(wb.control_hover))
                                })
                                .when_some(list_font_spec.family.clone(), |el, family| {
                                    el.font_family(family)
                                })
                                .when_some(list_font_spec.fallbacks.clone(), |el, fallbacks| {
                                    el.font_fallbacks(fallbacks)
                                })
                                .text_size(px(row_font_size))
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
                                        .w(px(line_col_w))
                                        .flex_shrink_0()
                                        .text_size(px(meta_font_size))
                                        .text_color(wb.text_tertiary)
                                        .child(format!("L{}", record.line_number)),
                                )
                                .child(
                                    div()
                                        .debug_selector(move || {
                                            format!("jsonl-badge-{display_row}")
                                        })
                                        .w(px(badge_w))
                                        .h(px(badge_h))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .px(px(4.0))
                                        .rounded(px(4.0))
                                        .bg(wb.control_surface)
                                        .text_size(px((meta_font_size * 0.95).clamp(10.0, 22.0)))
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
        .size_full()
        .into_any_element()
    };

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
        .child(div().flex_1().min_h(px(0.0)).w_full().child(body_el))
}
