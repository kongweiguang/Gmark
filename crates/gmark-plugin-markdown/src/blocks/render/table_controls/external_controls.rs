// @author kongweiguang

use super::*;

/// 控件位于表面外层，列定位采用表面边框与内部列宽共同确定的坐标。
pub(in super::super) fn render_table_external_controls(
    args: TableExternalControlsArgs<'_>,
    cx: &mut Context<Block>,
) -> Vec<AnyElement> {
    let TableExternalControlsArgs {
        table_id,
        table_geometry_id,
        column_widths,
        total_rows,
        active_cell,
        alignments,
        table_width,
        host_width,
        weak_table,
        env,
        rendered_visual_rows,
        edges,
    } = args;
    let theme = env.theme;
    let strings = env.strings;
    let wb = &theme.colors.workbench;
    let geometry_id = table_geometry_id;
    let ui_entry = TableUiOverlayStore::entry_for_entity(geometry_id, cx);
    let open_menu = ui_entry.open_menu;
    let active_col = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Column).then_some(idx))
        .or_else(|| active_cell.map(|(_, col)| col));
    let active_row = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Row).then_some(idx))
        .or_else(|| active_cell.map(|(row, _)| row));

    let mut controls = Vec::with_capacity(6);
    let visible_right_edge = table_visible_right_edge(table_width, host_width);
    let pill_w = 26.0f32;
    let column_pill = active_col
        .filter(|col| *col < column_widths.len())
        .map(|col| {
            let scroll_offset_x = f32::from(
                TableUiOverlayStore::horizontal_scroll_handle_for_entity(geometry_id, cx)
                    .offset()
                    .x,
            );
            let col_start = theme.markdown_style.blocks.table_border_width
                + column_widths.iter().take(col).sum::<f32>()
                + scroll_offset_x;
            let col_end = col_start + column_widths[col];
            let is_open = open_menu == Some((TableAxisKind::Column, col));
            (col, col_start, col_end, is_open)
        });

    // 已关闭菜单只显示在当前可见列上，避免把横向滚出视口的胶囊钳到 host 边缘。
    if edges.first
        && let Some((col, col_start, col_end, is_open)) = column_pill
        && (is_open
            || !(col_end <= 0.0 || col_start >= visible_right_edge || visible_right_edge < pill_w))
    {
        let pill_h = 13.0f32;
        let pill_left = clamped_table_column_pill_left(
            col_start,
            column_widths[col],
            pill_w,
            visible_right_edge,
        )
        .max(0.0);
        let hover_block = weak_table.clone();
        let click_block = weak_table.clone();
        let right_block = weak_table.clone();
        controls.push(
            div()
                .id(ElementId::Name(
                    format!("table-col-capsule-{table_id}-{col}").into(),
                ))
                .debug_selector(|| "table-column-axis-capsule".to_owned())
                .absolute()
                .top(px(0.0))
                .left(px(pill_left))
                .w(px(pill_w))
                .h(px(pill_h))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border(px(1.0))
                .border_color(if is_open {
                    wb.accent.opacity(0.65)
                } else {
                    wb.border_subtle
                })
                .bg(if is_open {
                    wb.accent_soft
                } else {
                    wb.elevated_surface
                })
                .hover(|this| {
                    this.bg(wb.control_hover)
                        .border_color(wb.accent.opacity(0.5))
                })
                .cursor_pointer()
                .on_hover(move |hovered, _w, cx| {
                    let _ = hover_block.update(cx, |_block, cx| {
                        cx.emit(BlockEvent::RequestTableAxisPreview {
                            kind: TableAxisKind::Column,
                            index: col,
                            hovered: *hovered,
                        });
                    });
                })
                .on_mouse_down(MouseButton::Left, move |_e, _w, cx| {
                    cx.stop_propagation();
                    crate::blocks::slash_command::BlockActionMenuStore::close_menu(cx);
                    super::super::CalloutVariantPickerStore::close(cx);
                    TableUiOverlayStore::toggle_menu_for_entity(
                        geometry_id,
                        TableAxisKind::Column,
                        col,
                        cx,
                    );
                    cx.refresh_windows();
                    let _ = click_block.update(cx, |_block, cx| cx.notify());
                })
                .on_mouse_down(MouseButton::Right, move |event, _w, cx| {
                    cx.stop_propagation();
                    TableUiOverlayStore::close_menu_for_entity(geometry_id, cx);
                    let _ = right_block.update(cx, |_block, cx| {
                        cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                            kind: TableAxisKind::Column,
                            index: col,
                            position: event.position,
                        });
                    });
                })
                .child(
                    svg()
                        .path(MORE_HORIZONTAL_ICON)
                        .size(px(12.0))
                        .text_color(if is_open {
                            wb.accent
                        } else {
                            wb.text_secondary
                        }),
                )
                .into_any_element(),
        );

        if is_open {
            let align = alignments
                .get(col)
                .copied()
                .unwrap_or(TableColumnAlignment::Default);
            let popover_left = pill_left.min((visible_right_edge - 184.0).max(0.0));
            controls.push(render_axis_popover(
                AxisPopoverArgs {
                    table_id,
                    table_geometry_id: geometry_id,
                    kind: TableAxisKind::Column,
                    index: col,
                    total_count: column_widths.len(),
                    current_alignment: Some(align),
                    left: popover_left,
                    top: pill_h + 4.0,
                    weak_table: weak_table.clone(),
                    theme,
                },
                cx,
            ));
        }
    }

    if rendered_visual_rows.contains(&active_row.unwrap_or(usize::MAX))
        && let Some(row) = active_row
        && row < total_rows
        && let Some((row_top, row_height)) = TableUiOverlayStore::row_metric(geometry_id, row, cx)
    {
        let pill_w = 14.0f32;
        let pill_h = 22.0f32;
        // 续段切片无顶部安全留白，仅首段叠加 `TABLE_SAFE_MARGIN_Y`，防止行 `⋯` 胶囊整体下偏。
        let top_margin = if edges.first {
            TABLE_SAFE_MARGIN_Y
        } else {
            0.0
        };
        let pill_top = top_margin + row_top + ((row_height - pill_h) / 2.0).max(0.0);
        let is_open = open_menu == Some((TableAxisKind::Row, row));
        let hover_block = weak_table.clone();
        let click_block = weak_table.clone();
        let right_block = weak_table.clone();
        controls.push(
            div()
                .id(ElementId::Name(
                    format!("table-row-capsule-{table_id}-{row}").into(),
                ))
                .debug_selector(|| "table-row-axis-capsule".to_owned())
                .absolute()
                .top(px(pill_top))
                .left(px(-18.0))
                .w(px(pill_w))
                .h(px(pill_h))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border(px(1.0))
                .border_color(if is_open {
                    wb.accent.opacity(0.65)
                } else {
                    wb.border_subtle
                })
                .bg(if is_open {
                    wb.accent_soft
                } else {
                    wb.elevated_surface
                })
                .hover(|this| {
                    this.bg(wb.control_hover)
                        .border_color(wb.accent.opacity(0.5))
                })
                .cursor_pointer()
                .on_hover(move |hovered, _w, cx| {
                    let _ = hover_block.update(cx, |_block, cx| {
                        cx.emit(BlockEvent::RequestTableAxisPreview {
                            kind: TableAxisKind::Row,
                            index: row,
                            hovered: *hovered,
                        });
                    });
                })
                .on_mouse_down(MouseButton::Left, move |_e, _w, cx| {
                    cx.stop_propagation();
                    crate::blocks::slash_command::BlockActionMenuStore::close_menu(cx);
                    super::super::CalloutVariantPickerStore::close(cx);
                    TableUiOverlayStore::toggle_menu_for_entity(
                        geometry_id,
                        TableAxisKind::Row,
                        row,
                        cx,
                    );
                    cx.refresh_windows();
                    let _ = click_block.update(cx, |_block, cx| cx.notify());
                })
                .on_mouse_down(MouseButton::Right, move |event, _w, cx| {
                    cx.stop_propagation();
                    TableUiOverlayStore::close_menu_for_entity(geometry_id, cx);
                    let _ = right_block.update(cx, |_block, cx| {
                        cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                            kind: TableAxisKind::Row,
                            index: row,
                            position: event.position,
                        });
                    });
                })
                .child(
                    svg()
                        .path(MORE_HORIZONTAL_ICON)
                        .size(px(11.0))
                        .text_color(if is_open {
                            wb.accent
                        } else {
                            wb.text_secondary
                        }),
                )
                .into_any_element(),
        );

        if is_open {
            controls.push(render_axis_popover(
                AxisPopoverArgs {
                    table_id,
                    table_geometry_id: geometry_id,
                    kind: TableAxisKind::Row,
                    index: row,
                    total_count: total_rows,
                    current_alignment: None,
                    left: 0.0,
                    top: pill_top,
                    weak_table: weak_table.clone(),
                    theme,
                },
                cx,
            ));
        }
    }

    // 分块表格只在首段渲染列控件、末段渲染底部追加行，避免同一元素 ID 在相邻行重复。
    if (ui_entry.zone_hovered || active_cell.is_some() || open_menu.is_some())
        && (edges.first || edges.last)
    {
        let append_col_tooltip: SharedString = strings.table_append_column.clone().into();
        let append_col_block = weak_table.clone();
        if edges.first {
            controls.push(
                div()
                    .id(ElementId::Name(
                        format!("table-append-column-button-{table_id}").into(),
                    ))
                    .debug_selector(|| "table-append-column-button".to_owned())
                    .absolute()
                    .top(px(TABLE_SAFE_MARGIN_Y))
                    .bottom(px(TABLE_SAFE_MARGIN_Y))
                    .left(px(visible_right_edge + 3.0))
                    .w(px(13.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .bg(wb.control_surface.opacity(0.45))
                    .hover(|this| this.bg(wb.control_hover))
                    .cursor_pointer()
                    .tooltip(move |_w, cx| gmark_ui::ui_tooltip(append_col_tooltip.clone(), cx))
                    .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .on_click(move |_e, _w, cx| {
                        cx.stop_propagation();
                        let _ = append_col_block.update(cx, |block, cx| {
                            if !block.is_read_only() && block.kind() == BlockKind::Table {
                                cx.emit(BlockEvent::RequestAppendTableColumn);
                            }
                        });
                    })
                    .child(
                        svg()
                            .path(PLUS_ICON)
                            .size(px(10.0))
                            .text_color(wb.text_tertiary),
                    )
                    .into_any_element(),
            );
        }

        let append_row_tooltip: SharedString = strings.table_append_row.clone().into();
        let append_row_block = weak_table;
        if edges.last {
            controls.push(
                div()
                    .id(ElementId::Name(
                        format!("table-append-row-button-{table_id}").into(),
                    ))
                    .debug_selector(|| "table-append-row-button".to_owned())
                    .absolute()
                    .left_0()
                    .w(px(visible_right_edge))
                    .bottom(px(0.0))
                    .h(px(11.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .bg(wb.control_surface.opacity(0.45))
                    .hover(|this| this.bg(wb.control_hover))
                    .cursor_pointer()
                    .tooltip(move |_w, cx| gmark_ui::ui_tooltip(append_row_tooltip.clone(), cx))
                    .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .on_click(move |_e, _w, cx| {
                        cx.stop_propagation();
                        let _ = append_row_block.update(cx, |block, cx| {
                            if !block.is_read_only() && block.kind() == BlockKind::Table {
                                cx.emit(BlockEvent::RequestAppendTableRow);
                            }
                        });
                    })
                    .child(
                        svg()
                            .path(PLUS_ICON)
                            .size(px(10.0))
                            .text_color(wb.text_tertiary),
                    )
                    .into_any_element(),
            );
        }
    }

    controls
}
