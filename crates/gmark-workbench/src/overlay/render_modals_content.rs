// @author kongweiguang

//! 内容编辑与大图预览类交互模态渲染器：表格插入、表格碎片合并、资源标题输入与 Mermaid/SVG 大图弹窗。

use std::path::PathBuf;

use gmark_ui::{
    controls::{Button, ButtonVariant, Dialog, DialogFooter, DialogHeader},
    i18n::I18nStrings,
    text::text_input_host,
    theme::Theme,
    zoom_gesture::{pinch_zoom_factor, wheel_zoom_factor},
};
use gpui::{prelude::FluentBuilder, *};

use super::render::{
    DIAGRAM_MODAL_WIDTH, DiagramZoomAction, OverlayRenderCallbacks, resolve_diagram_viewport_size,
};
use super::render_modals::ModalActionCallback;

const MIN_TABLE_DIM: usize = 1;
const MAX_TABLE_DIM: usize = 20;

/// 渲染表格插入模态弹窗（行/列步进调节器，范围 1..=20）。
pub(super) fn render_table_insert_modal(
    data: &super::TableInsertModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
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
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-dec")))
                            .debug_selector(format!("{id_prefix}-dec"))
                            .label("−")
                            .variant(ButtonVariant::Secondary)
                            .disabled(value <= MIN_TABLE_DIM)
                            .on_click(move |_, window, cx| {
                                if let Some(handler) = dec.as_ref() {
                                    handler(-row_delta, -col_delta, window, cx);
                                }
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-value")))
                            .w(px(36.0))
                            .text_center()
                            .text_size(px(body_size))
                            .text_color(wb.text_primary)
                            .child(value.to_string()),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-inc")))
                            .debug_selector(format!("{id_prefix}-inc"))
                            .label("+")
                            .variant(ButtonVariant::Secondary)
                            .disabled(value >= MAX_TABLE_DIM)
                            .on_click(move |_, window, cx| {
                                if let Some(handler) = inc.as_ref() {
                                    handler(row_delta, col_delta, window, cx);
                                }
                            }),
                    ),
            )
    };

    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(
            Button::new("wb-modal-table-cancel")
                .debug_selector("wb-modal-table-cancel")
                .label(strings.table_insert_cancel.clone())
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| on_cancel(window, cx)),
        );
    }
    if let Some(on_confirm) = callbacks.on_table_insert_confirm.take() {
        footer = footer.child(
            Button::new("wb-modal-table-confirm")
                .debug_selector("wb-modal-table-confirm")
                .label(strings.table_insert_confirm.clone())
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| on_confirm(window, cx)),
        );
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
                .child(stepper_row(
                    "wb-table-rows",
                    strings.table_insert_body_rows.clone(),
                    rows,
                    1,
                    0,
                ))
                .child(stepper_row(
                    "wb-table-cols",
                    strings.table_insert_columns.clone(),
                    cols,
                    0,
                    1,
                )),
        )
        .child(footer)
        .into_any_element()
}

/// 渲染表格碎片合并确认模态弹窗。
pub(super) fn render_table_merge_modal(
    data: &super::TableFragmentMergeModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let summary = if data.summary.trim().is_empty() {
        strings.shell.table_fragment_merge_summary.clone().into()
    } else {
        data.summary.clone()
    };
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(
            Button::new("wb-modal-table-merge-cancel")
                .debug_selector("wb-modal-table-merge-cancel")
                .label(strings.preferences_cancel.clone())
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| on_cancel(window, cx)),
        );
    }
    if let Some(on_confirm) = callbacks.on_table_fragment_merge_confirm.take() {
        footer = footer.child(
            Button::new("wb-modal-table-merge-confirm")
                .debug_selector("wb-modal-table-merge-confirm")
                .label(strings.shell.table_fragment_merge_confirm.clone())
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| on_confirm(window, cx)),
        );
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

/// 渲染资源标题输入模态弹窗（嵌入单行 `TextInput`）。
pub(super) fn render_resource_title_modal(
    data: &super::ResourceTitleModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(
            Button::new("wb-modal-resource-cancel")
                .debug_selector("wb-modal-resource-cancel")
                .label(strings.preferences_cancel.clone())
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| on_cancel(window, cx)),
        );
    }
    if let Some(on_confirm) = callbacks.on_resource_title_confirm.take() {
        footer = footer.child(
            Button::new("wb-modal-resource-confirm")
                .debug_selector("wb-modal-resource-confirm")
                .label(strings.shell.resource_title_insert.clone())
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| on_confirm(window, cx)),
        );
    }
    let input_area = match callbacks.resource_title_input.take() {
        Some(input) => div()
            .id("wb-modal-resource-input")
            .debug_selector(|| "wb-modal-resource-input".to_owned())
            .w_full()
            .flex()
            .items_center()
            .child(text_input_host(&input))
            .into_any_element(),
        None => div()
            .text_size(px(body_size))
            .text_color(wb.text_primary)
            .child(data.default_title.clone())
            .into_any_element(),
    };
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

/// 渲染 Mermaid/SVG 大图预览模态弹窗（真实 GPUI `img()` + 缩放控制 + 保存 SVG）。
pub(super) fn render_diagram_modal(
    title: SharedString,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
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
                .child(
                    Button::new("wb-diagram-zoom-out")
                        .debug_selector("wb-diagram-zoom-out")
                        .label("−")
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = zoom_out.as_ref() {
                                cb(DiagramZoomAction::ZoomOut, window, cx);
                            }
                        }),
                )
                .child(
                    Button::new("wb-diagram-zoom-reset")
                        .debug_selector("wb-diagram-zoom-reset")
                        .label(zoom_pct)
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = zoom_reset.as_ref() {
                                cb(DiagramZoomAction::Reset, window, cx);
                            }
                        }),
                )
                .child(
                    Button::new("wb-diagram-zoom-in")
                        .debug_selector("wb-diagram-zoom-in")
                        .label("+")
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = zoom_in.as_ref() {
                                cb(DiagramZoomAction::ZoomIn, window, cx);
                            }
                        }),
                )
                .child(
                    Button::new("wb-diagram-zoom-fit")
                        .debug_selector("wb-diagram-zoom-fit")
                        .label(strings.shell.diagram_overlay_fit.clone())
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = zoom_fit.as_ref() {
                                cb(DiagramZoomAction::Fit, window, cx);
                            }
                        }),
                ),
        );

    let canvas_area: AnyElement = if let Some(path) = svg_path {
        let (base_w, base_h) = intrinsic_size
            .map(|(w, h)| ((w * zoom).max(1.0), (h * zoom).max(1.0)))
            .unwrap_or(((720.0 * zoom).max(1.0), (420.0 * zoom).max(1.0)));
        let pinch_cb = on_zoom_factor.clone();
        let wheel_cb = on_zoom_factor;
        // 外层负责滚动与手势缩放，内层采用 `min_w_full().min_h_full()` 居中包裹：
        // 图小时在视口中央对齐，图放大超出视口时从左上角自然展开，彻底避免 flex 居中裁切左/顶部内容。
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
                // `on_scroll` 挂在内层内容容器，在 GPUI 冒泡阶段早于外层 `overflow_scroll` 拦截 `Ctrl/Cmd`+滚轮。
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
        footer = footer.child(
            Button::new("wb-diagram-save-svg")
                .debug_selector("wb-diagram-save-svg")
                .label(strings.mermaid_export_svg.clone())
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| save_cb(window, cx)),
        );
    }
    if let Some(on_close) = dismiss {
        footer = footer.child(
            Button::new("wb-diagram-close")
                .debug_selector("wb-diagram-close")
                .label(strings.ui_close.clone())
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| on_close(window, cx)),
        );
    }

    Dialog::new("wb-modal-diagram-overlay")
        .width(DIAGRAM_MODAL_WIDTH)
        .child(header_bar)
        .child(canvas_area)
        .child(footer)
        .into_any_element()
}
