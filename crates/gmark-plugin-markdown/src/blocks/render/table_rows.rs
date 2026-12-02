// @author kongweiguang

//! 表格列轴控条、表头行与表体行的 GPUI 元素构建。

use super::*;
use crate::markdown::table::{TableAxisMarker, TableColumnLayout, TableRuntime};

/// 表格轴控条、表头行与表体行渲染参数。
pub(super) struct TableRowsRenderSpec<'a> {
    pub(super) preview_marker: Option<TableAxisMarker>,
    pub(super) selected_marker: Option<TableAxisMarker>,
    pub(super) top_gutter: Pixels,
    pub(super) activation_band: Pixels,
    pub(super) weak_table_block: &'a WeakEntity<Block>,
    pub(super) table_entity_id: uuid::Uuid,
}

/// 按归一化列宽比例与确定像素总宽计算每列的稳定像素宽度，避免 `overflow_x_scroll` 内
/// 百分比宽度在 Taffy 中退化为 `MinContent (1px)` 或越界溢出居中正文列。
pub(super) fn column_pixel_widths(
    column_layout: &TableColumnLayout,
    column_count: usize,
    table_width: f32,
) -> Vec<f32> {
    let count = column_count.max(1);
    let safe_total = table_width.max(count as f32);
    let mut widths = Vec::with_capacity(count);
    let mut used = 0.0f32;
    for column in 0..count {
        let width = if column + 1 == count {
            (safe_total - used).max(1.0)
        } else {
            let width = (safe_total * column_layout.fraction(column)).max(1.0);
            used += width;
            width
        };
        widths.push(width);
    }
    widths
}

impl Block {
    pub(super) fn render_table_header_and_body_rows(
        &self,
        runtime: TableRuntime,
        column_widths: &[f32],
        table_width: f32,
        spec: TableRowsRenderSpec<'_>,
        theme: &Theme,
    ) -> (Option<AnyElement>, AnyElement, Vec<AnyElement>) {
        let TableRowsRenderSpec {
            preview_marker,
            selected_marker,
            top_gutter,
            activation_band,
            weak_table_block,
            table_entity_id: _table_entity_id,
        } = spec;
        let c = &theme.colors;
        let wb = &c.workbench;
        let _d = &theme.dimensions;
        let _column_count = runtime.header.len();
        let _divider_hover = wb.control_hover;
        let fallback_col_width = table_width / runtime.header.len().max(1) as f32;
        let col_width = |column: usize| -> f32 {
            column_widths
                .get(column)
                .copied()
                .unwrap_or(fallback_col_width)
                .max(1.0)
        };
        let header_cells = runtime.header;
        let column_axis_row = (top_gutter > px(0.0)).then(|| {
            div()
                .w(px(table_width))
                .h(top_gutter)
                .flex()
                .gap(px(0.0))
                .children(header_cells.iter().enumerate().map(|(column, _cell)| {
                    let hover_block = weak_table_block.clone();
                    let select_block = weak_table_block.clone();
                    let menu_block = weak_table_block.clone();
                    let marker = crate::markdown::table::TableAxisMarker {
                        kind: TableAxisKind::Column,
                        index: column,
                    };
                    let band_bg = if selected_marker == Some(marker) {
                        c.table_axis_selected_bg
                    } else if preview_marker == Some(marker) {
                        c.table_axis_preview_bg
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    };
                    div()
                        .relative()
                        .flex_none()
                        .w(px(col_width(column)))
                        .h_full()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .id(ElementId::Name(
                                    format!("table-column-axis-band-{}-{}", self.record.id, column)
                                        .into(),
                                ))
                                .w_full()
                                .h_full()
                                .rounded(px(6.0))
                                .bg(band_bg)
                                .cursor_pointer()
                                .on_hover(move |hovered, _window, cx| {
                                    let _ = hover_block.update(cx, |_block, cx| {
                                        cx.emit(BlockEvent::RequestTableAxisPreview {
                                            kind: TableAxisKind::Column,
                                            index: column,
                                            hovered: *hovered,
                                        });
                                    });
                                })
                                .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                                    let _ = select_block.update(cx, |_block, cx| {
                                        cx.stop_propagation();
                                        cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                            kind: TableAxisKind::Column,
                                            index: column,
                                            position: event.position,
                                        });
                                    });
                                })
                                .on_mouse_down(MouseButton::Right, move |event, _window, cx| {
                                    let _ = menu_block.update(cx, |_block, cx| {
                                        cx.stop_propagation();
                                        cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                            kind: TableAxisKind::Column,
                                            index: column,
                                            position: event.position,
                                        });
                                    });
                                })
                                .block_mouse_except_scroll(),
                        )
                }))
        });

        let header_hover_block = weak_table_block.clone();
        let header_select_block = weak_table_block.clone();
        let header_menu_block = weak_table_block.clone();
        // The header is visual row 0; its handle uses a more opaque
        // version of the body-row color to signal its distinct role.
        let header_marker = crate::markdown::table::TableAxisMarker {
            kind: TableAxisKind::Row,
            index: 0,
        };
        let header_band_bg = if selected_marker == Some(header_marker) {
            header_axis_emphasis(c.table_axis_selected_bg)
        } else if preview_marker == Some(header_marker) {
            header_axis_emphasis(c.table_axis_preview_bg)
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let header_row = div()
            .relative()
            .w(px(table_width))
            .flex()
            .gap(px(0.0))
            .child(
                // Left-edge band mirrors the body rows so the header row
                // can be hovered, selected, and right-clicked just like
                // them, with the Header Row toggle added to its menu.
                div()
                    .id(ElementId::Name(
                        format!("table-header-axis-band-{}", self.record.id).into(),
                    ))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(-activation_band)
                    .w(activation_band)
                    .rounded(px(6.0))
                    .bg(header_band_bg)
                    .cursor_pointer()
                    .on_hover(move |hovered, _window, cx| {
                        let _ = header_hover_block.update(cx, |_block, cx| {
                            cx.emit(BlockEvent::RequestTableAxisPreview {
                                kind: TableAxisKind::Row,
                                index: 0,
                                hovered: *hovered,
                            });
                        });
                    })
                    .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                        let _ = header_select_block.update(cx, |_block, cx| {
                            cx.stop_propagation();
                            cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                kind: TableAxisKind::Row,
                                index: 0,
                                position: event.position,
                            });
                        });
                    })
                    .on_mouse_down(MouseButton::Right, move |event, _window, cx| {
                        let _ = header_menu_block.update(cx, |_block, cx| {
                            cx.stop_propagation();
                            cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                kind: TableAxisKind::Row,
                                index: 0,
                                position: event.position,
                            });
                        });
                    })
                    .block_mouse_except_scroll(),
            )
            .children(header_cells.into_iter().enumerate().map(|(column, cell)| {
                let hover_block = weak_table_block.clone();
                let select_block = weak_table_block.clone();
                let menu_block = weak_table_block.clone();
                div()
                    .relative()
                    .flex_none()
                    .w(px(col_width(column)))
                    .h_full()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!(
                                    "table-column-axis-activation-{}-{}",
                                    self.record.id, column
                                )
                                .into(),
                            ))
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(activation_band)
                            .cursor_pointer()
                            .on_hover(move |hovered, _window, cx| {
                                let _ = hover_block.update(cx, |_block, cx| {
                                    cx.emit(BlockEvent::RequestTableAxisPreview {
                                        kind: TableAxisKind::Column,
                                        index: column,
                                        hovered: *hovered,
                                    });
                                });
                            })
                            .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                                let _ = select_block.update(cx, |_block, cx| {
                                    cx.stop_propagation();
                                    cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                        kind: TableAxisKind::Column,
                                        index: column,
                                        position: event.position,
                                    });
                                });
                            })
                            .on_mouse_down(MouseButton::Right, move |event, _window, cx| {
                                let _ = menu_block.update(cx, |_block, cx| {
                                    cx.stop_propagation();
                                    cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                        kind: TableAxisKind::Column,
                                        index: column,
                                        position: event.position,
                                    });
                                });
                            })
                            .block_mouse_except_scroll(),
                    )
                    .child(cell)
            }));

        let body_rows = runtime
            .rows
            .into_iter()
            .enumerate()
            .map(|(body_row_index, row)| {
                let hover_block = weak_table_block.clone();
                let select_block = weak_table_block.clone();
                let menu_block = weak_table_block.clone();
                // Row selections are addressed by visual index, where
                // the header is `0` and body rows follow at `1..`.
                let visual_row = body_row_index + 1;
                let marker = crate::markdown::table::TableAxisMarker {
                    kind: TableAxisKind::Row,
                    index: visual_row,
                };
                let band_bg = if selected_marker == Some(marker) {
                    c.table_axis_selected_bg
                } else if preview_marker == Some(marker) {
                    c.table_axis_preview_bg
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                };
                div()
                    .relative()
                    .w(px(table_width))
                    .flex()
                    .gap(px(0.0))
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!(
                                    "table-row-axis-band-{}-{}",
                                    self.record.id, body_row_index
                                )
                                .into(),
                            ))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(-activation_band)
                            .w(activation_band)
                            .rounded(px(6.0))
                            .bg(band_bg)
                            .cursor_pointer()
                            .on_hover(move |hovered, _window, cx| {
                                let _ = hover_block.update(cx, |_block, cx| {
                                    cx.emit(BlockEvent::RequestTableAxisPreview {
                                        kind: TableAxisKind::Row,
                                        index: visual_row,
                                        hovered: *hovered,
                                    });
                                });
                            })
                            .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                                let _ = select_block.update(cx, |_block, cx| {
                                    cx.stop_propagation();
                                    cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                        kind: TableAxisKind::Row,
                                        index: visual_row,
                                        position: event.position,
                                    });
                                });
                            })
                            .on_mouse_down(MouseButton::Right, move |event, _window, cx| {
                                let _ = menu_block.update(cx, |_block, cx| {
                                    cx.stop_propagation();
                                    cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                                        kind: TableAxisKind::Row,
                                        index: visual_row,
                                        position: event.position,
                                    });
                                });
                            })
                            .block_mouse_except_scroll(),
                    )
                    .children(row.into_iter().enumerate().map(|(column, cell)| {
                        div()
                            .flex_none()
                            .w(px(col_width(column)))
                            .h_full()
                            .min_w(px(0.0))
                            .child(cell)
                    }))
            });
        let column_axis_row = column_axis_row.map(|row| row.into_any_element());
        let header_row = header_row.into_any_element();
        let body_rows = body_rows.map(|row| row.into_any_element()).collect();
        (column_axis_row, header_row, body_rows)
    }
}
