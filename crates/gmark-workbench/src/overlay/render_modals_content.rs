// @author kongweiguang

//! Content editing and interactive modal renderers for large image previews: table insertion, table fragment merging, resource title input, and Mermaid/SVG large image pop-ups.

use std::path::PathBuf;

use gmark_ui::{
    controls::{ButtonVariant, Dialog, DialogFooter, DialogHeader},
    i18n::I18nStrings,
    text::text_input_host,
    theme::Theme,
    zoom_gesture::{pinch_zoom_factor, wheel_zoom_factor},
};
use gpui::{prelude::FluentBuilder, *};

use super::modal_focus::{ModalFocusControl, modal_button};
use super::render::{
    DIAGRAM_MODAL_WIDTH, DiagramZoomAction, OverlayRenderCallbacks, resolve_diagram_viewport_size,
};
use super::render_modals::ModalActionCallback;

const MIN_TABLE_DIM: usize = 1;
const MAX_TABLE_DIM: usize = 20;

/// Render table insertion modal window (row/column stepping regulator, range 1..=20).
pub(super) fn render_table_insert_modal(
    data: &super::TableInsertModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let rows = data.rows.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM);
    let cols = data.columns.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM);
    let on_adjust = callbacks
        .on_table_insert_adjust
        .take()
        .map(std::rc::Rc::new);

    let stepper_row = |id_prefix: &'static str,
                       label: String,
                       value: usize,
                       row_delta: isize,
                       col_delta: isize| {
        let (dec_id, inc_id, dec_control, inc_control) = if id_prefix == "wb-table-rows" {
            (
                "wb-table-rows-dec",
                "wb-table-rows-inc",
                ModalFocusControl::TableRowsDecrease,
                ModalFocusControl::TableRowsIncrease,
            )
        } else {
            (
                "wb-table-cols-dec",
                "wb-table-cols-inc",
                ModalFocusControl::TableColsDecrease,
                ModalFocusControl::TableColsIncrease,
            )
        };
        let dec = on_adjust.clone();
        let inc = on_adjust.clone();
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(body_size))
                    .text_color(wb.text_primary)
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(modal_button(
                        dec_id,
                        "−",
                        ButtonVariant::Secondary,
                        value <= MIN_TABLE_DIM,
                        dec_control,
                        focus.as_ref(),
                        move |window, cx| {
                            if let Some(handler) = dec.as_ref() {
                                handler(-row_delta, -col_delta, window, cx);
                            }
                        },
                    ))
                    .child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-value")))
                            .w(px(36.0))
                            .text_center()
                            .text_size(px(body_size))
                            .text_color(wb.text_primary)
                            .child(value.to_string()),
                    )
                    .child(modal_button(
                        inc_id,
                        "+",
                        ButtonVariant::Secondary,
                        value >= MAX_TABLE_DIM,
                        inc_control,
                        focus.as_ref(),
                        move |window, cx| {
                            if let Some(handler) = inc.as_ref() {
                                handler(row_delta, col_delta, window, cx);
                            }
                        },
                    )),
            )
            .into_any_element()
    };
    let rows_row = stepper_row(
        "wb-table-rows",
        strings.table_insert_body_rows.clone(),
        rows,
        1,
        0,
    );
    let cols_row = stepper_row(
        "wb-table-cols",
        strings.table_insert_columns.clone(),
        cols,
        0,
        1,
    );

    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-table-cancel",
            strings.table_insert_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        ));
    }
    if let Some(on_confirm) = callbacks.on_table_insert_confirm.take() {
        footer = footer.child(modal_button(
            "wb-modal-table-confirm",
            strings.table_insert_confirm.clone(),
            ButtonVariant::Primary,
            false,
            ModalFocusControl::Confirm,
            focus.as_ref(),
            move |window, cx| on_confirm(window, cx),
        ));
    }

    Dialog::new("wb-modal-table-insert")
        .width(400.0)
        .child(DialogHeader::new(strings.table_insert_title.clone()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .text_size(px(body_size * 0.92))
                        .text_color(wb.text_secondary)
                        .child(strings.table_insert_description.clone()),
                )
                .child(rows_row)
                .child(cols_row),
        )
        .child(footer)
        .into_any_element()
}

/// Modal window for confirming the merging of rendered table fragments.
pub(super) fn render_table_merge_modal(
    data: &super::TableFragmentMergeModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let summary = if data.summary.trim().is_empty() {
        strings.shell.table_fragment_merge_summary.clone().into()
    } else {
        data.summary.clone()
    };
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-table-merge-cancel",
            strings.preferences_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        ));
    }
    if let Some(on_confirm) = callbacks.on_table_fragment_merge_confirm.take() {
        footer = footer.child(modal_button(
            "wb-modal-table-merge-confirm",
            strings.shell.table_fragment_merge_confirm.clone(),
            ButtonVariant::Primary,
            false,
            ModalFocusControl::Confirm,
            focus.as_ref(),
            move |window, cx| on_confirm(window, cx),
        ));
    }
    Dialog::new("wb-modal-table-merge")
        .child(DialogHeader::new(
            strings.shell.table_fragment_merge_title.clone(),
        ))
        .child(
            div()
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(summary),
        )
        .child(footer)
        .into_any_element()
}

/// Render resource heading input modal window (embedded single-line `TextInput`).
pub(super) fn render_resource_title_modal(
    data: &super::ResourceTitleModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let input_area = match callbacks.resource_title_input.take() {
        Some(input) => {
            if let Some(focus) = focus.as_ref() {
                focus.register(ModalFocusControl::ResourceInput, true);
            }
            div()
                .id("wb-modal-resource-input")
                .debug_selector(|| "wb-modal-resource-input".to_owned())
                .w_full()
                .flex()
                .items_center()
                .child(text_input_host(&input))
                .into_any_element()
        }
        None => div()
            .text_size(px(body_size))
            .text_color(wb.text_primary)
            .child(data.default_title.clone())
            .into_any_element(),
    };
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-resource-cancel",
            strings.preferences_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        ));
    }
    if let Some(on_confirm) = callbacks.on_resource_title_confirm.take() {
        footer = footer.child(modal_button(
            "wb-modal-resource-confirm",
            strings.shell.resource_title_insert.clone(),
            ButtonVariant::Primary,
            false,
            ModalFocusControl::Confirm,
            focus.as_ref(),
            move |window, cx| on_confirm(window, cx),
        ));
    }
    Dialog::new("wb-modal-resource-title")
        .width(440.0)
        .child(DialogHeader::new(
            strings.shell.resource_title_modal_title.clone(),
        ))
        .child(div().flex().flex_col().gap(px(8.0)).child(input_area).when(
            !data.source_path.as_os_str().is_empty(),
            |this| {
                this.child(
                    div()
                        .text_size(px(body_size * 0.85))
                        .text_color(wb.text_tertiary)
                        .truncate()
                        .child(data.source_path.display().to_string()),
                )
            },
        ))
        .child(footer)
        .into_any_element()
}

/// Render Mermaid/SVG large image preview modal window (real GPUI `img()` + zoom control + save SVG).
pub(super) fn render_diagram_modal(
    title: SharedString,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let zoom = callbacks.diagram_zoom.clamp(0.25, 4.0);
    let zoom_pct = format!("{}%", (zoom * 100.0).round() as u32);
    let svg_path: Option<PathBuf> = callbacks.diagram_svg_path.take();
    let intrinsic_size = callbacks.diagram_intrinsic_size;
    let on_zoom = callbacks.on_diagram_zoom.take().map(std::rc::Rc::new);
    let on_zoom_factor = callbacks
        .on_diagram_zoom_factor
        .take()
        .map(std::rc::Rc::new);
    let on_save = callbacks.on_diagram_save_svg.take();
    let heading = if title.trim().is_empty() {
        strings.shell.diagram_overlay_title.clone().into()
    } else {
        title
    };

    let zoom_out = on_zoom.clone();
    let zoom_reset = on_zoom.clone();
    let zoom_in = on_zoom.clone();
    let zoom_fit = on_zoom;
    let (_viewport_w, viewport_h) = resolve_diagram_viewport_size(callbacks.window_viewport_size);
    let header_bar = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(DialogHeader::new(heading)),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(modal_button(
                    "wb-diagram-zoom-out",
                    "−",
                    ButtonVariant::Secondary,
                    false,
                    ModalFocusControl::DiagramZoomOut,
                    focus.as_ref(),
                    move |window, cx| {
                        if let Some(cb) = zoom_out.as_ref() {
                            cb(DiagramZoomAction::ZoomOut, window, cx);
                        }
                    },
                ))
                .child(modal_button(
                    "wb-diagram-zoom-reset",
                    zoom_pct,
                    ButtonVariant::Secondary,
                    false,
                    ModalFocusControl::DiagramZoomReset,
                    focus.as_ref(),
                    move |window, cx| {
                        if let Some(cb) = zoom_reset.as_ref() {
                            cb(DiagramZoomAction::Reset, window, cx);
                        }
                    },
                ))
                .child(modal_button(
                    "wb-diagram-zoom-in",
                    "+",
                    ButtonVariant::Secondary,
                    false,
                    ModalFocusControl::DiagramZoomIn,
                    focus.as_ref(),
                    move |window, cx| {
                        if let Some(cb) = zoom_in.as_ref() {
                            cb(DiagramZoomAction::ZoomIn, window, cx);
                        }
                    },
                ))
                .child(modal_button(
                    "wb-diagram-zoom-fit",
                    strings.shell.diagram_overlay_fit.clone(),
                    ButtonVariant::Secondary,
                    false,
                    ModalFocusControl::DiagramZoomFit,
                    focus.as_ref(),
                    move |window, cx| {
                        if let Some(cb) = zoom_fit.as_ref() {
                            cb(DiagramZoomAction::Fit, window, cx);
                        }
                    },
                )),
        );

    let canvas_area: AnyElement = if let Some(path) = svg_path {
        let (base_w, base_h) = intrinsic_size
            .map(|(w, h)| ((w * zoom).max(1.0), (h * zoom).max(1.0)))
            .unwrap_or(((720.0 * zoom).max(1.0), (420.0 * zoom).max(1.0)));
        let pinch_cb = on_zoom_factor.clone();
        let wheel_cb = on_zoom_factor;
        // The outer layer is responsible for scrolling and gesture zooming, while the inner layer
        // uses `min_w_full().min_h_full()` for centering: when the image is small, it aligns with
        // the center of the viewport. When the image is enlarged beyond the viewport, it naturally
        // expands from the upper left corner, completely avoiding the issue of content being cut
        // off on the left/top side due to flex-centered positioning.
        div()
            .id("wb-diagram-viewport")
            .debug_selector(|| "wb-diagram-viewport".to_owned())
            .w_full()
            .h(px(viewport_h))
            .overflow_scroll()
            .rounded(px(8.0))
            .border(px(1.0))
            .border_color(wb.border_subtle)
            .bg(wb.solid_surface)
            .on_pinch(move |event: &PinchEvent, window, cx| {
                if let Some(factor) = pinch_zoom_factor(event)
                    && let Some(cb) = pinch_cb.as_ref()
                {
                    cb(factor, window, cx);
                }
                cx.stop_propagation();
            })
            .child(
                // `on_scroll` is located within the inner content container. During the GPUI bubbling phase, it intercepts `overflow_scroll` and also blocks `Ctrl/Cmd` along with the scroll wheel.
                div()
                    .min_w_full()
                    .min_h_full()
                    .w(px(base_w + 32.0))
                    .h(px(base_h + 32.0))
                    .p(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_scroll(move |event: &ScrollEvent, window, cx| {
                        if !(event.modifiers.control || event.modifiers.platform) {
                            return;
                        }
                        if let Some(factor) = wheel_zoom_factor(event, px(28.0))
                            && let Some(cb) = wheel_cb.as_ref()
                        {
                            cb(factor, window, cx);
                        }
                        cx.stop_propagation();
                    })
                    .child(
                        img(path)
                            .w(px(base_w))
                            .h(px(base_h))
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .into_any_element()
    } else {
        div()
            .id("wb-diagram-empty")
            .w_full()
            .h(px(220.0))
            .rounded(px(8.0))
            .border(px(1.0))
            .border_color(wb.border_subtle)
            .bg(wb.solid_surface)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(body_size))
            .text_color(wb.text_tertiary)
            .child(strings.shell.diagram_overlay_unavailable.clone())
            .into_any_element()
    };

    let mut footer = DialogFooter::new();
    if let Some(save_cb) = on_save {
        footer = footer.child(modal_button(
            "wb-diagram-save-svg",
            strings.mermaid_export_svg.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::DiagramSaveSvg,
            focus.as_ref(),
            move |window, cx| save_cb(window, cx),
        ));
    }
    if let Some(on_close) = dismiss {
        footer = footer.child(modal_button(
            "wb-diagram-close",
            strings.ui_close.clone(),
            ButtonVariant::Primary,
            false,
            ModalFocusControl::Close,
            focus.as_ref(),
            move |window, cx| on_close(window, cx),
        ));
    }

    Dialog::new("wb-modal-diagram-overlay")
        .width(DIAGRAM_MODAL_WIDTH)
        .child(header_bar)
        .child(canvas_area)
        .child(footer)
        .into_any_element()
}
