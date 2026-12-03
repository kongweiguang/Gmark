// @author kongweiguang

//! 零抖动表格外挂控件层（顶部列 `⋯`、左侧行 `⋯`、右侧与底部 `+` 细条）。

use std::collections::HashMap;

use uuid::Uuid;

use super::table_axis_menu::{AxisPopoverArgs, render_axis_popover};
use super::*;
use crate::markdown::table::TableColumnAlignment;

pub(super) const TABLE_SAFE_MARGIN_Y: f32 = 14.0;
pub(super) const TABLE_HOVER_BLEED_LEFT: f32 = 22.0;
pub(super) const TABLE_HOVER_BLEED_RIGHT: f32 = 20.0;
const MORE_HORIZONTAL_ICON: &str = "icon/ui/more-horizontal.svg";

#[derive(Clone, Default)]
pub(super) struct TableUiEntry {
    pub(super) hovered_cell: Option<(usize, usize)>,
    pub(super) zone_hovered: bool,
    pub(super) table_top_y: Option<f32>,
    pub(super) row_metrics: HashMap<usize, (f32, f32)>,
    pub(super) open_menu: Option<(TableAxisKind, usize)>,
}

#[derive(Default)]
pub struct TableUiOverlayStore {
    entries: HashMap<Uuid, TableUiEntry>,
}

impl Global for TableUiOverlayStore {}

impl TableUiOverlayStore {
    pub(super) fn entry(table_id: Uuid, cx: &App) -> TableUiEntry {
        cx.try_global::<Self>()
            .and_then(|store| store.entries.get(&table_id))
            .cloned()
            .unwrap_or_default()
    }

    pub fn open_menu_for(table_id: Uuid, cx: &App) -> Option<(TableAxisKind, usize)> {
        cx.try_global::<Self>()
            .and_then(|store| store.entries.get(&table_id))
            .and_then(|entry| entry.open_menu)
    }

    pub fn has_open_menu(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|store| {
            store
                .entries
                .values()
                .any(|entry| entry.open_menu.is_some())
        })
    }

    pub(super) fn set_hovered_cell(
        table_id: Uuid,
        cell: Option<(usize, usize)>,
        cx: &mut App,
    ) -> bool {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx.global_mut::<Self>().entries.entry(table_id).or_default();
        if entry.hovered_cell == cell {
            return false;
        }
        entry.hovered_cell = cell;
        true
    }

    pub(super) fn record_table_top(table_id: Uuid, top_y: f32, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
            .entries
            .entry(table_id)
            .or_default()
            .table_top_y = Some(top_y);
    }

    pub(super) fn record_row_bounds(
        table_id: Uuid,
        visual_row: usize,
        top_y: f32,
        height: f32,
        cx: &mut App,
    ) -> bool {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx.global_mut::<Self>().entries.entry(table_id).or_default();
        let rel_top = entry
            .table_top_y
            .map(|table_top| (top_y - table_top).max(0.0))
            .unwrap_or(0.0);
        let next = (rel_top, height.max(1.0));
        let changed = entry
            .row_metrics
            .get(&visual_row)
            .is_none_or(|prev| (prev.0 - next.0).abs() > 1.0 || (prev.1 - next.1).abs() > 1.0);
        entry.row_metrics.insert(visual_row, next);
        changed
    }

    pub fn toggle_menu(table_id: Uuid, kind: TableAxisKind, index: usize, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        let already_open = store
            .entries
            .get(&table_id)
            .is_some_and(|entry| entry.open_menu == Some((kind, index)));
        for entry in store.entries.values_mut() {
            entry.open_menu = None;
        }
        if !already_open {
            store.entries.entry(table_id).or_default().open_menu = Some((kind, index));
        }
    }

    pub(super) fn set_zone_hovered(table_id: Uuid, hovered: bool, cx: &mut App) -> bool {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx.global_mut::<Self>().entries.entry(table_id).or_default();
        if entry.zone_hovered == hovered {
            return false;
        }
        entry.zone_hovered = hovered;
        true
    }

    pub fn remove_block(table_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().entries.remove(&table_id);
        }
    }

    pub fn close_menu(table_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some()
            && let Some(entry) = cx.global_mut::<Self>().entries.get_mut(&table_id)
        {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
    }

    pub fn close_all(cx: &mut App) -> bool {
        if !Self::has_open_menu(cx) {
            return false;
        }
        for entry in cx.global_mut::<Self>().entries.values_mut() {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
        true
    }
}

/// 宽表横向滚动时外挂 `+` 条与列胶囊的可见右边界，绝不超出视口容器 `host_width`。
pub fn table_visible_right_edge(table_width: f32, host_width: f32) -> f32 {
    table_width.min(host_width).max(0.0)
}

/// 将列 `⋯` 胶囊 X 坐标约束在 `[0.0, (visible_right_edge - pill_width).max(0.0)]` 内。
pub fn clamped_table_column_pill_left(
    col_left: f32,
    col_width: f32,
    pill_width: f32,
    visible_right_edge: f32,
) -> f32 {
    let max_left = (visible_right_edge - pill_width).max(0.0);
    (col_left + (col_width - pill_width) / 2.0).clamp(0.0, max_left)
}

pub(super) struct TableExternalControlsArgs<'a> {
    pub(super) table_id: Uuid,
    pub(super) column_widths: &'a [f32],
    pub(super) total_rows: usize,
    pub(super) active_cell: Option<(usize, usize)>,
    pub(super) alignments: &'a [TableColumnAlignment],
    pub(super) table_width: f32,
    pub(super) host_width: f32,
    pub(super) weak_table: WeakEntity<Block>,
    pub(super) env: BlockRenderEnv<'a>,
}

/// 控件位于表面外层，列定位采用表面边框与内部列宽共同确定的坐标。
pub(super) fn render_table_external_controls(
    args: TableExternalControlsArgs<'_>,
    cx: &mut Context<Block>,
) -> Vec<AnyElement> {
    let TableExternalControlsArgs {
        table_id,
        column_widths,
        total_rows,
        active_cell,
        alignments,
        table_width,
        host_width,
        weak_table,
        env,
    } = args;
    let theme = env.theme;
    let strings = env.strings;
    let wb = &theme.colors.workbench;
    let ui_entry = TableUiOverlayStore::entry(table_id, cx);
    let open_menu = ui_entry.open_menu;
    let active_col = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Column).then_some(idx))
        .or_else(|| active_cell.map(|(_, col)| col));
    let active_row = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Row).then_some(idx))
        .or_else(|| active_cell.map(|(row, _)| row));

    let mut controls = Vec::with_capacity(6);
    let visible_right_edge = table_visible_right_edge(table_width, host_width);

    if let Some(col) = active_col
        && col < column_widths.len()
    {
        // 外挂控件相对表面定位，内容列起点需包含左侧表面边框。
        let col_left: f32 = theme.markdown_style.blocks.table_border_width
            + column_widths.iter().take(col).sum::<f32>();
        let pill_w = 26.0f32;
        let pill_h = 13.0f32;
        let pill_left = clamped_table_column_pill_left(
            col_left,
            column_widths[col],
            pill_w,
            visible_right_edge,
        );
        let is_open = open_menu == Some((TableAxisKind::Column, col));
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
                    super::CalloutVariantPickerStore::close(cx);
                    TableUiOverlayStore::toggle_menu(table_id, TableAxisKind::Column, col, cx);
                    cx.refresh_windows();
                    let _ = click_block.update(cx, |_block, cx| cx.notify());
                })
                .on_mouse_down(MouseButton::Right, move |event, _w, cx| {
                    cx.stop_propagation();
                    TableUiOverlayStore::close_menu(table_id, cx);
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

    if let Some(row) = active_row
        && row < total_rows
    {
        let (row_top, row_height) = ui_entry
            .row_metrics
            .get(&row)
            .copied()
            .unwrap_or((row as f32 * 36.0, 36.0));
        let pill_w = 14.0f32;
        let pill_h = 22.0f32;
        let pill_top = TABLE_SAFE_MARGIN_Y + row_top + ((row_height - pill_h) / 2.0).max(0.0);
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
                    super::CalloutVariantPickerStore::close(cx);
                    TableUiOverlayStore::toggle_menu(table_id, TableAxisKind::Row, row, cx);
                    cx.refresh_windows();
                    let _ = click_block.update(cx, |_block, cx| cx.notify());
                })
                .on_mouse_down(MouseButton::Right, move |event, _w, cx| {
                    cx.stop_propagation();
                    TableUiOverlayStore::close_menu(table_id, cx);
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

    // 静止态保持表格极简纯粹，仅在悬停、聚焦单元格或轴菜单打开时淡显右侧与底部 `+` 细条。
    if ui_entry.zone_hovered || active_cell.is_some() || open_menu.is_some() {
        let append_col_tooltip: SharedString = strings.table_append_column.clone().into();
        let append_col_block = weak_table.clone();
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

        let append_row_tooltip: SharedString = strings.table_append_row.clone().into();
        let append_row_block = weak_table;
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

    controls
}
