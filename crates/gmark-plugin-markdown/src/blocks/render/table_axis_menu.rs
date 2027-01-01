// @author kongweiguang

//! Table row/column `⋯` Overlay advanced operations: insertion, alignment with checkboxes, copying, clearing, moving, deleting rows/columns, and deleting entire tables.

use gmark_ui::theme::workbench::SurfaceKind;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::prelude::FluentBuilder;
use uuid::Uuid;

use super::table_controls::TableUiOverlayStore;
use super::*;
use crate::blocks::TableAxisAction;
use crate::markdown::table::TableColumnAlignment;

const ALIGN_LEFT_ICON: &str = "icon/ui/align-left.svg";
const ALIGN_CENTER_ICON: &str = "icon/ui/align-center.svg";
const ALIGN_RIGHT_ICON: &str = "icon/ui/align-right.svg";
const ARROW_UP_ICON: &str = "icon/ui/arrow-up.svg";
const ARROW_DOWN_ICON: &str = "icon/ui/arrow-down.svg";
const ARROW_LEFT_ICON: &str = "icon/ui/arrow-left.svg";
const ARROW_RIGHT_ICON: &str = "icon/ui/arrow-right.svg";
const TRASH_ICON: &str = "icon/ui/trash.svg";
const CLEAR_ICON: &str = "icon/ui/refresh.svg";

pub(super) struct AxisPopoverArgs<'a> {
    pub(super) table_id: Uuid,
    pub(super) table_geometry_id: EntityId,
    pub(super) kind: TableAxisKind,
    pub(super) index: usize,
    pub(super) total_count: usize,
    pub(super) current_alignment: Option<TableColumnAlignment>,
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) weak_table: WeakEntity<Block>,
    pub(super) theme: &'a Theme,
}

pub(super) fn render_axis_popover(
    args: AxisPopoverArgs<'_>,
    cx: &mut Context<Block>,
) -> AnyElement {
    let AxisPopoverArgs {
        table_id,
        table_geometry_id,
        kind,
        index,
        total_count,
        current_alignment,
        left,
        top,
        weak_table,
        theme,
    } = args;
    let wb = &theme.colors.workbench;
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let material = wb.material(SurfaceKind::Elevated, visual_prefs);
    let zh = crate::i18n::is_chinese(cx);

    let make_row = |id: &'static str,
                    icon: &'static str,
                    label: &'static str,
                    checked: bool,
                    danger: bool,
                    disabled: bool,
                    action: TableAxisAction| {
        let block = weak_table.clone();
        let text_color = if danger { wb.danger } else { wb.text_primary };
        let icon_color = if danger {
            wb.danger
        } else if checked {
            wb.accent
        } else {
            wb.text_secondary
        };
        let hover_bg = if danger {
            wb.danger.opacity(0.12)
        } else {
            wb.control_hover
        };
        div()
            .id(SharedString::from(format!(
                "table-axis-menu-{id}-{table_id}"
            )))
            .debug_selector(move || format!("table-axis-menu-{id}"))
            .w_full()
            .h(px(28.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .rounded(px(5.0))
            .opacity(if disabled { 0.42 } else { 1.0 })
            .when(!disabled, |item| {
                item.cursor_pointer()
                    .hover(move |this| this.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .on_click(move |_e, _w, cx| {
                        cx.stop_propagation();
                        TableUiOverlayStore::close_menu_for_entity(table_geometry_id, cx);
                        let _ = block.update(cx, |_block, cx| {
                            cx.emit(BlockEvent::RequestTableAxisAction {
                                kind,
                                index,
                                action,
                            });
                            cx.notify();
                        });
                    })
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(svg().path(icon).size(px(13.0)).text_color(icon_color))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(text_color)
                            .child(label),
                    ),
            )
            .when(checked, |item| {
                item.child(svg().path(CHECK_ICON).size(px(12.0)).text_color(wb.accent))
            })
            .into_any_element()
    };

    let divider = || {
        div()
            .w_full()
            .h(px(1.0))
            .my(px(3.0))
            .bg(wb.border_subtle.opacity(0.75))
            .into_any_element()
    };

    let mut rows: Vec<AnyElement> = Vec::with_capacity(14);
    match kind {
        TableAxisKind::Row => {
            rows.push(make_row(
                "insert-above",
                PLUS_ICON,
                if zh {
                    "在上方插入行"
                } else {
                    "Insert Row Above"
                },
                false,
                false,
                false,
                TableAxisAction::InsertBefore,
            ));
            rows.push(make_row(
                "insert-below",
                PLUS_ICON,
                if zh {
                    "在下方插入行"
                } else {
                    "Insert Row Below"
                },
                false,
                false,
                false,
                TableAxisAction::InsertAfter,
            ));
            rows.push(divider());
            rows.push(make_row(
                "duplicate-row",
                COPY_ICON,
                if zh {
                    "复制当前行"
                } else {
                    "Duplicate Row"
                },
                false,
                false,
                false,
                TableAxisAction::Duplicate,
            ));
            rows.push(make_row(
                "clear-row",
                CLEAR_ICON,
                if zh { "清空当前行" } else { "Clear Row" },
                false,
                false,
                false,
                TableAxisAction::Clear,
            ));
            rows.push(make_row(
                "move-row-up",
                ARROW_UP_ICON,
                if zh { "上移行" } else { "Move Row Up" },
                false,
                false,
                index == 0,
                TableAxisAction::MoveBackward,
            ));
            rows.push(make_row(
                "move-row-down",
                ARROW_DOWN_ICON,
                if zh { "下移行" } else { "Move Row Down" },
                false,
                false,
                index + 1 >= total_count,
                TableAxisAction::MoveForward,
            ));
            rows.push(divider());
            rows.push(make_row(
                "delete-row",
                TRASH_ICON,
                if zh { "删除当前行" } else { "Delete Row" },
                false,
                true,
                total_count <= 1,
                TableAxisAction::DeleteAxis,
            ));
            rows.push(make_row(
                "delete-table",
                TRASH_ICON,
                if zh {
                    "删除整张表格"
                } else {
                    "Delete Table"
                },
                false,
                true,
                false,
                TableAxisAction::DeleteTable,
            ));
        }
        TableAxisKind::Column => {
            let align = current_alignment.unwrap_or(TableColumnAlignment::Default);
            rows.push(make_row(
                "insert-left",
                PLUS_ICON,
                if zh {
                    "在左侧插入列"
                } else {
                    "Insert Column Left"
                },
                false,
                false,
                false,
                TableAxisAction::InsertBefore,
            ));
            rows.push(make_row(
                "insert-right",
                PLUS_ICON,
                if zh {
                    "在右侧插入列"
                } else {
                    "Insert Column Right"
                },
                false,
                false,
                false,
                TableAxisAction::InsertAfter,
            ));
            rows.push(divider());
            rows.push(make_row(
                "align-left",
                ALIGN_LEFT_ICON,
                if zh { "左对齐" } else { "Align Left" },
                matches!(
                    align,
                    TableColumnAlignment::Left | TableColumnAlignment::Default
                ),
                false,
                false,
                TableAxisAction::Align(TableColumnAlignment::Left),
            ));
            rows.push(make_row(
                "align-center",
                ALIGN_CENTER_ICON,
                if zh { "居中对齐" } else { "Align Center" },
                align == TableColumnAlignment::Center,
                false,
                false,
                TableAxisAction::Align(TableColumnAlignment::Center),
            ));
            rows.push(make_row(
                "align-right",
                ALIGN_RIGHT_ICON,
                if zh { "右对齐" } else { "Align Right" },
                align == TableColumnAlignment::Right,
                false,
                false,
                TableAxisAction::Align(TableColumnAlignment::Right),
            ));
            rows.push(divider());
            rows.push(make_row(
                "duplicate-col",
                COPY_ICON,
                if zh {
                    "复制当前列"
                } else {
                    "Duplicate Column"
                },
                false,
                false,
                false,
                TableAxisAction::Duplicate,
            ));
            rows.push(make_row(
                "clear-col",
                CLEAR_ICON,
                if zh {
                    "清空当前列"
                } else {
                    "Clear Column"
                },
                false,
                false,
                false,
                TableAxisAction::Clear,
            ));
            rows.push(make_row(
                "move-col-left",
                ARROW_LEFT_ICON,
                if zh { "左移列" } else { "Move Column Left" },
                false,
                false,
                index == 0,
                TableAxisAction::MoveBackward,
            ));
            rows.push(make_row(
                "move-col-right",
                ARROW_RIGHT_ICON,
                if zh { "右移列" } else { "Move Column Right" },
                false,
                false,
                index + 1 >= total_count,
                TableAxisAction::MoveForward,
            ));
            rows.push(divider());
            rows.push(make_row(
                "delete-col",
                TRASH_ICON,
                if zh {
                    "删除当前列"
                } else {
                    "Delete Column"
                },
                false,
                true,
                total_count <= 1,
                TableAxisAction::DeleteAxis,
            ));
            rows.push(make_row(
                "delete-table",
                TRASH_ICON,
                if zh {
                    "删除整张表格"
                } else {
                    "Delete Table"
                },
                false,
                true,
                false,
                TableAxisAction::DeleteTable,
            ));
        }
    }

    deferred(
        div()
            .id(SharedString::from(format!(
                "table-axis-popover-{table_id}-{kind:?}-{index}"
            )))
            .debug_selector(|| "table-axis-popover".to_owned())
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(184.0))
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .occlude()
            .bg(material.background)
            .border(px(1.0))
            .border_color(material.border)
            .rounded(px(8.0))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
            .children(rows),
    )
    .with_priority(35)
    .into_any_element()
}
