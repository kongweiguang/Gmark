// @author kongweiguang

use super::*;
use crate::markdown::table::TableData;

impl Block {
    /// 渲染原生表格及其行列交互，并仅在视口变化时同步浮层裁剪边界到 cell。
    pub(super) fn render_table_content(
        &mut self,
        focused_base: Stateful<Div>,
        focused: bool,
        is_placeholder: bool,
        env: BlockRenderEnv<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = env.theme;
        let strings = env.strings;
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let ms = &theme.markdown_style;
        let t = &ms.typography;
        let ms_blocks = &ms.blocks;
        let Some(runtime) = self.table_runtime.clone() else {
            return focused_base
                .text_size(px(t.text_size))
                .text_color(c.text_default)
                .line_height(rems(t.text_line_height))
                .child(self.render_text_or_mixed_inline_visuals(
                    theme,
                    focused,
                    is_placeholder,
                    None,
                    InlineTextStyle {
                        base_color: c.text_default,
                        font_size: t.text_size,
                        font_weight: FontWeight::NORMAL,
                    },
                    cx,
                ))
                .into_any_element();
        };

        if self.table_cells_toolbar_viewport_dirty
            || self.table_cells_toolbar_viewport != self.selection_toolbar_viewport
        {
            let viewport = self.selection_toolbar_viewport;
            for cell in runtime.header.iter().chain(runtime.rows.iter().flatten()) {
                cell.update(cx, |block, _cx| {
                    block.set_selection_toolbar_viewport(viewport);
                });
            }
            self.table_cells_toolbar_viewport = viewport;
            self.table_cells_toolbar_viewport_dirty = false;
        }

        // The window viewport also includes docked workspace/sidebar panels;
        // prefer the block's measured host content width (captured by the
        // non-scrolling wrapper canvas probe and clamped to the rendered
        // column budget) so Live, Split, Narrow, and Callout-nested tables
        // match their true column width without overflowing or oscillating.
        let window_width = f32::from(window.viewport_size().width.max(px(1.0)));
        let docked_workspace = fallback_docked_workspace_width(window_width);
        let column_count = runtime.header.len().max(1);
        let min_table_width = ((d.table_cell_padding_x * 2.0 + 48.0) * column_count as f32)
            .max((d.table_cell_padding_x * 2.0 + 80.0).max(120.0));
        let max_column_budget = max_table_column_budget(self, window_width, d).max(min_table_width);
        let base_table_width = self
            .last_bounds
            .filter(|bounds| f32::from(bounds.size.width) > 1.0)
            .map(|bounds| {
                f32::from(bounds.size.width)
                    .min(max_column_budget)
                    .max(min_table_width)
            })
            .unwrap_or_else(|| {
                effective_table_width(self, (window_width - docked_workspace).max(1.0), d)
                    .min(max_column_budget)
                    .max(min_table_width)
            });
        let table_width = self
            .record
            .table
            .as_ref()
            .filter(|table| table_has_unbreakable_content(table))
            .map(|table| {
                base_table_width.max(TableColumnLayout::intrinsic_width(table, window, theme))
            })
            .unwrap_or(base_table_width);
        let measured_layout = self
            .record
            .table
            .as_ref()
            .map(|table| TableColumnLayout::measure(table, table_width, window, theme))
            .unwrap_or_else(|| TableColumnLayout::equal(runtime.header.len()));
        let column_layout = self
            .table_column_layout
            .clone()
            .filter(|layout| layout.fractions().len() == runtime.header.len())
            .unwrap_or_else(|| measured_layout.clone());
        if self.table_column_layout.is_none() {
            self.table_column_layout = Some(measured_layout);
        }
        let column_widths =
            table_rows::column_pixel_widths(&column_layout, column_count, table_width);
        let preview_marker = self.table_axis_preview;
        let selected_marker = self.table_axis_selection;
        let body_row_count = runtime.rows.len();
        let append_extent = px(d.table_append_button_extent);
        let append_inset = px(d.table_append_button_inset);
        let activation_band = if self.is_read_only() {
            px(0.0)
        } else {
            px(d.table_append_activation_band)
        };
        let top_gutter = if column_axis_gutter_visible(preview_marker, selected_marker) {
            activation_band
        } else {
            px(0.0)
        };
        let column_append_top = top_gutter + activation_band;
        let column_control_visible = !self.is_read_only() && self.table_append_column_hovered;
        let row_control_visible = !self.is_read_only() && self.table_append_row_hovered;
        let right_gutter = if column_control_visible {
            append_extent + append_inset
        } else {
            px(0.0)
        };
        let bottom_gutter = if row_control_visible {
            append_extent + append_inset
        } else {
            px(0.0)
        };
        let weak_table_block = cx.entity().downgrade();
        let table_entity_id = self.record.id;
        let divider_hover = wb.control_hover;

        let (column_axis_row, header_row, body_rows) = self.render_table_header_and_body_rows(
            runtime,
            &column_widths,
            table_width,
            table_rows::TableRowsRenderSpec {
                preview_marker,
                selected_marker,
                top_gutter,
                activation_band,
                weak_table_block: &weak_table_block,
                table_entity_id,
            },
            theme,
        );
        {
            let mut rows = Vec::with_capacity(2 + body_row_count);
            if let Some(column_axis_row) = column_axis_row {
                rows.push(column_axis_row.into_any_element());
            }
            rows.push(header_row.into_any_element());
            rows.extend(body_rows);

            let column_edge_band = div()
                .id(ElementId::Name(
                    format!("table-append-column-edge-{}", self.record.id).into(),
                ))
                .absolute()
                .top(column_append_top)
                .bottom(bottom_gutter)
                .right(right_gutter)
                .w(activation_band)
                .on_hover(cx.listener(Self::on_table_append_column_edge_hover));

            let row_edge_band = div()
                .id(ElementId::Name(
                    format!("table-append-row-edge-{}", self.record.id).into(),
                ))
                .absolute()
                .left_0()
                .right(right_gutter)
                .bottom(bottom_gutter)
                .h(activation_band)
                .on_hover(cx.listener(Self::on_table_append_row_edge_hover));

            let column_control = {
                let append_column_tooltip: SharedString =
                    strings.table_append_column.clone().into();
                let base = div()
                    .id(ElementId::Name(
                        format!("table-append-column-zone-{}", self.record.id).into(),
                    ))
                    .absolute()
                    .top(column_append_top)
                    .bottom(bottom_gutter)
                    .right_0()
                    .w(right_gutter)
                    .on_hover(cx.listener(Self::on_table_append_column_zone_hover));

                if column_control_visible {
                    base.child(
                        div()
                            .id(ElementId::Name(
                                format!("table-append-column-button-{}", self.record.id).into(),
                            ))
                            .debug_selector(|| "table-append-column-button".to_owned())
                            .absolute()
                            .top(append_inset)
                            .bottom_0()
                            .right_0()
                            .w(append_extent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(999.0))
                            .bg(wb.control_surface)
                            .hover(|this| this.bg(wb.control_hover))
                            .cursor_pointer()
                            .tooltip(move |_window, cx| {
                                gmark_ui::ui_tooltip(append_column_tooltip.clone(), cx)
                            })
                            .text_size(px(t.text_size))
                            .text_color(wb.text_primary)
                            .block_mouse_except_scroll()
                            .on_hover(cx.listener(Self::on_table_append_column_button_hover))
                            .on_click(cx.listener(Self::on_append_table_column))
                            .child(
                                svg()
                                    .path(PLUS_ICON)
                                    .size(px(14.0))
                                    .text_color(wb.text_primary),
                            ),
                    )
                } else {
                    base
                }
            };

            let row_control = {
                let append_row_tooltip: SharedString = strings.table_append_row.clone().into();
                let base = div()
                    .id(ElementId::Name(
                        format!("table-append-row-zone-{}", self.record.id).into(),
                    ))
                    .absolute()
                    .left_0()
                    .right(right_gutter)
                    .bottom_0()
                    .h(bottom_gutter)
                    .on_hover(cx.listener(Self::on_table_append_row_zone_hover));

                if row_control_visible {
                    base.child(
                        div()
                            .id(ElementId::Name(
                                format!("table-append-row-button-{}", self.record.id).into(),
                            ))
                            .debug_selector(|| "table-append-row-button".to_owned())
                            .absolute()
                            .left(append_inset)
                            .right(append_inset)
                            .bottom_0()
                            .h(append_extent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(999.0))
                            .bg(wb.control_surface)
                            .hover(|this| this.bg(wb.control_hover))
                            .cursor_pointer()
                            .tooltip(move |_window, cx| {
                                gmark_ui::ui_tooltip(append_row_tooltip.clone(), cx)
                            })
                            .text_size(px(t.text_size))
                            .text_color(wb.text_primary)
                            .block_mouse_except_scroll()
                            .on_hover(cx.listener(Self::on_table_append_row_button_hover))
                            .on_click(cx.listener(Self::on_append_table_row))
                            .child(
                                svg()
                                    .path(PLUS_ICON)
                                    .size(px(14.0))
                                    .text_color(wb.text_primary),
                            ),
                    )
                } else {
                    base
                }
            };

            let mut divider_offset_px = 0.0f32;
            let divider_focus_handle = self.table_column_resize_focus_handle.clone();
            let divider_block = weak_table_block.clone();
            let dividers = column_widths
                .iter()
                .copied()
                .enumerate()
                .take(column_count.saturating_sub(1))
                .map(move |(boundary, col_width)| {
                    divider_offset_px += col_width;
                    let offset_px = divider_offset_px;
                    let focus_handle = divider_focus_handle.clone();
                    let block = divider_block.clone();
                    let key_block = divider_block.clone();
                    div()
                        .id(ElementId::Name(
                            format!("table-column-divider-{}-{}", table_entity_id, boundary).into(),
                        ))
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(offset_px))
                        .w(px(6.0))
                        .cursor_col_resize()
                        .tab_index(0)
                        .track_focus(&focus_handle)
                        .hover(move |this| this.bg(divider_hover.opacity(0.5)))
                        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            let _ = block.update(cx, |block, cx| {
                                if event.click_count >= 2 {
                                    block.reset_table_column_layout(cx);
                                } else {
                                    block.start_table_column_resize(
                                        boundary,
                                        event.position.x,
                                        table_width,
                                        window,
                                        cx,
                                    );
                                }
                            });
                            cx.stop_propagation();
                        })
                        .on_key_down(move |event, window, cx| {
                            let _ = key_block.update(cx, |block, cx| {
                                block.table_column_resize_boundary = Some(boundary);
                                block.on_table_column_resize_key(event, window, cx);
                            });
                        })
                        .into_any_element()
                })
                .collect::<Vec<_>>();

            let table_surface = div()
                .debug_selector(|| "table-surface".to_owned())
                // Use definite pixel width inside `overflow_x_scroll` so Taffy
                // never degrades cell columns to MinContent (1px) in Split or
                // expands them past the centered column in Live/Preview.
                .w(px(table_width))
                .min_w(px(table_width))
                .flex_shrink_0()
                .relative()
                .flex()
                .flex_col()
                .rounded(px(ms_blocks.table_radius))
                .border(px(ms_blocks.table_border_width))
                .border_color(c.table_border)
                .overflow_hidden()
                // Append controls are overlays inside the table surface. Keep
                // their gutters out of the CSS box so controls cannot extend
                // beyond the document column on narrow windows.
                .pr(px(0.0))
                .pb(px(0.0))
                .gap(px(0.0))
                .children(rows)
                .children(dividers)
                .on_mouse_move(cx.listener(Self::on_table_column_resize_mouse_move))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(Self::on_table_column_resize_mouse_up),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(Self::on_table_column_resize_mouse_up),
                )
                .child(column_edge_band)
                .child(row_edge_band)
                .child(column_control)
                .child(row_control);
            let mut horizontal_scroll = div()
                .id(SharedString::from(format!(
                    "table-horizontal-scroll-{}",
                    self.record.id
                )))
                .debug_selector(|| "table-horizontal-scroll".to_owned())
                .w_full()
                .min_w(px(0.0))
                .overflow_x_scroll()
                .child(table_surface);
            horizontal_scroll.style().restrict_scroll_to_axis = Some(true);
            let bounds_probe_block = weak_table_block.clone();
            let host_bounds_probe = canvas(
                move |bounds, window, cx| {
                    if bounds.size.width <= px(1.0) {
                        return;
                    }
                    let clamped_width = f32::from(bounds.size.width).min(max_column_budget);
                    let mut clamped_bounds = bounds;
                    clamped_bounds.size.width = px(clamped_width);
                    let changed = bounds_probe_block
                        .update(cx, |block, _cx| {
                            let changed = block.last_bounds.is_none_or(|prev| {
                                (f32::from(prev.size.width) - clamped_width).abs() > 1.0
                            });
                            block.last_bounds = Some(clamped_bounds);
                            changed
                        })
                        .unwrap_or(false);
                    if changed {
                        let notify_block = bounds_probe_block.clone();
                        window.defer(cx, move |_window, cx| {
                            let _ = notify_block.update(cx, |_block, cx| cx.notify());
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full();
            let host_wrapper = div()
                .relative()
                .w_full()
                .min_w(px(0.0))
                .child(host_bounds_probe)
                .child(horizontal_scroll);
            focused_base.child(host_wrapper).into_any_element()
        }
    }
}

fn table_has_unbreakable_content(table: &TableData) -> bool {
    table
        .header
        .iter()
        .chain(table.rows.iter().flat_map(|row| row.iter()))
        .map(|cell| cell.visible_text())
        .any(|text| text.split_whitespace().any(|token| token.len() > 32))
}

/// 计算当前表格在渲染正文居中列内允许占用的最大内容宽度，避免 GPUI 局部重绘与全量重绘之间出现宽度振荡。
fn max_table_column_budget(block: &Block, window_width: f32, d: &ThemeDimensions) -> f32 {
    const RENDERED_COLUMN_HORIZONTAL_PADDING: f32 = 80.0;
    let column_outer = d
        .centered_max_width
        .max(360.0)
        .min((window_width - RENDERED_COLUMN_HORIZONTAL_PADDING).max(1.0));
    let quote_inset = d.quote_padding_left * visible_quote_guides(block) as f32;
    let callout_inset = if block.callout_depth > 0 {
        d.callout_padding_x * 2.0 + d.callout_border_width
    } else {
        0.0
    };
    column_outer
        - rendered_content_inset(d) * 2.0
        - d.nested_block_indent * block.render_depth as f32
        - quote_inset
        - callout_inset
}

/// 仅当表格块尚未完成首帧测量时，用于估算窗口内被工作区侧栏占用的默认宽度。
fn fallback_docked_workspace_width(viewport_width: f32) -> f32 {
    const WORKSPACE_COMPACT_BREAKPOINT: f32 = 960.0;
    const WORKSPACE_PANEL_TARGET_RATIO: f32 = 0.22;
    const WORKSPACE_PANEL_AUTO_MIN_WIDTH: f32 = 220.0;
    const WORKSPACE_PANEL_MAX_WIDTH: f32 = 320.0;
    if viewport_width < WORKSPACE_COMPACT_BREAKPOINT {
        0.0
    } else {
        (viewport_width * WORKSPACE_PANEL_TARGET_RATIO)
            .clamp(WORKSPACE_PANEL_AUTO_MIN_WIDTH, WORKSPACE_PANEL_MAX_WIDTH)
    }
}
