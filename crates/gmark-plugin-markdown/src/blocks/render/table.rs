// @author kongweiguang

use super::table_controls::{
    TABLE_HOVER_BLEED_LEFT, TABLE_HOVER_BLEED_RIGHT, TABLE_SAFE_MARGIN_Y,
    TableExternalControlsArgs, TableUiOverlayStore, claim_table_horizontal_scroll_event,
    render_table_external_controls,
};
use super::*;
use crate::markdown::table::TableData;
use gmark_ui::actions::{End, Home, MoveLeft, MoveRight};

impl Block {
    /// 渲染零抖动原生表格：外容器恒定 `py(14px)`，表格本体宽高在悬停/聚焦/开菜单时严格不变，
    /// 行列 `⋯` 胶囊与右侧/底部 `+` 细条均渲染于 `horizontal_scroll` 之外的非裁切外挂层。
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
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let ms = &theme.markdown_style;
        let t = &ms.typography;
        let ms_blocks = &ms.blocks;
        let Some(runtime) = self.shared_table_runtime() else {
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

        let table_slice_active = self
            .virtual_slice
            .as_ref()
            .is_some_and(|slice| matches!(slice, VirtualBlockSlice::Table { .. }));
        if table_slice_active
            || self.table_cells_toolbar_viewport_dirty
            || self.table_cells_toolbar_viewport != self.selection_toolbar_viewport
        {
            let viewport = self.selection_toolbar_viewport;
            let (slice_body_rows, include_header) = match self.virtual_slice.as_ref() {
                Some(VirtualBlockSlice::Table {
                    body_rows,
                    include_header,
                    ..
                }) => (body_rows.clone(), *include_header),
                _ => (0..runtime.rows.len(), true),
            };
            let body_start = slice_body_rows.start.min(runtime.rows.len());
            let body_end = slice_body_rows.end.min(runtime.rows.len()).max(body_start);
            let header_cells = runtime.header.iter().take(if include_header {
                runtime.header.len()
            } else {
                0
            });
            for cell in header_cells.chain(runtime.rows[body_start..body_end].iter().flatten()) {
                cell.update(cx, |block, _cx| {
                    block.set_selection_toolbar_viewport(viewport);
                });
            }
            self.table_cells_toolbar_viewport = viewport;
            self.table_cells_toolbar_viewport_dirty = false;
        }

        let (slice_body_rows, include_header, slice_edges, chunk_key, slice_suffix) =
            match self.virtual_slice.as_ref() {
                Some(VirtualBlockSlice::Table {
                    body_rows,
                    include_header,
                    edges,
                    ..
                }) => (
                    body_rows.clone(),
                    *include_header,
                    *edges,
                    body_rows.start,
                    format!("-slice-{}", body_rows.start),
                ),
                _ => (
                    0..runtime.rows.len(),
                    true,
                    SliceEdges::only(),
                    0,
                    String::new(),
                ),
            };
        let slice_body_rows = {
            let start = slice_body_rows.start.min(runtime.rows.len());
            let end = slice_body_rows.end.min(runtime.rows.len()).max(start);
            start..end
        };
        let focused_cell = focused_table_cell_position(
            runtime.as_ref(),
            &slice_body_rows,
            include_header,
            window,
            cx,
        );
        let window_width = f32::from(window.viewport_size().width.max(px(1.0)));
        let docked_workspace = fallback_docked_workspace_width(window_width);
        let column_count = runtime.header.len().max(1);
        let min_table_width = ((d.table_cell_padding_x * 2.0 + 48.0) * column_count as f32)
            .max((d.table_cell_padding_x * 2.0 + 80.0).max(120.0));
        let max_column_budget = max_table_column_budget(self, window_width, d).max(min_table_width);
        let host_width = self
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
        let measure_context = table_measure_context_key(window, theme);
        let (unbreakable_content, intrinsic_width) = match self
            .table_intrinsic_cache
            .filter(|(key, _, _)| *key == measure_context)
        {
            Some((_, unbreakable, intrinsic)) => (unbreakable, intrinsic),
            None => {
                let unbreakable = self
                    .record
                    .table
                    .as_ref()
                    .is_some_and(table_has_unbreakable_content);
                let intrinsic = if unbreakable {
                    self.table_full_measure_count = self.table_full_measure_count.saturating_add(1);
                    self.record
                        .table
                        .as_ref()
                        .map(|table| TableColumnLayout::intrinsic_width(table, window, theme))
                        .unwrap_or(120.0)
                } else {
                    0.0
                };
                self.table_intrinsic_cache = Some((measure_context, unbreakable, intrinsic));
                (unbreakable, intrinsic)
            }
        };
        let table_width = if unbreakable_content {
            host_width.max(intrinsic_width)
        } else {
            host_width
        };
        // 表面边框占用两侧宽度；行、列与拖拽都基于同一内部宽度，避免末格被裁切。
        let content_width = (table_width - 2.0 * ms_blocks.table_border_width).max(1.0);
        let column_count = runtime.header.len();
        let column_layout = self
            .table_column_layout
            .clone()
            .filter(|layout| layout.fractions().len() == column_count)
            .unwrap_or_else(|| {
                let width_key = content_width.to_bits();
                let cached = self.table_layout_measure_cache.as_ref().and_then(
                    |(cached_width, cached_columns, cached_context, layout)| {
                        (*cached_width == width_key
                            && *cached_columns == column_count
                            && *cached_context == measure_context)
                            .then(|| layout.clone())
                    },
                );
                if let Some(layout) = cached {
                    return layout;
                }
                let measured = if let Some(table) = self.record.table.as_ref() {
                    self.table_full_measure_count = self.table_full_measure_count.saturating_add(1);
                    TableColumnLayout::measure(table, content_width, window, theme)
                } else {
                    TableColumnLayout::equal(column_count)
                };
                self.table_layout_measure_cache =
                    Some((width_key, column_count, measure_context, measured.clone()));
                measured
            });
        if self.table_column_layout.is_none() {
            self.table_column_layout = Some(column_layout.clone());
        }
        let column_widths =
            table_rows::column_pixel_widths(&column_layout, column_count, content_width);
        let total_rows = 1 + runtime.rows.len();
        let weak_table_block = cx.entity().downgrade();
        let table_entity_id = self.record.id;
        let table_geometry_id = cx.entity_id();
        let divider_hover = wb.control_hover;
        let divider_focus = wb.focus_ring;

        let (header_row, body_rows) = self.render_table_header_and_body_rows(
            runtime.as_ref(),
            &column_widths,
            content_width,
            table_rows::TableRowsRenderSpec {
                weak_table_block: &weak_table_block,
                table_entity_id,
                chunk_key,
                body_rows: slice_body_rows.clone(),
                body_row_count: total_rows.saturating_sub(1),
                include_header,
                focused_cell,
            },
            theme,
            cx,
        );

        let mut rows = Vec::with_capacity(slice_body_rows.len() + usize::from(include_header));
        if let Some(header_row) = header_row {
            rows.push(header_row);
        }
        rows.extend(body_rows);

        let mut divider_offset_px = 0.0f32;
        let divider_count = column_count.saturating_sub(1);
        while self.table_column_resize_focus_handles.len() < divider_count {
            self.table_column_resize_focus_handles
                .push(cx.focus_handle());
        }
        self.table_column_resize_focus_handles
            .truncate(divider_count);
        let divider_focus_handles = self.table_column_resize_focus_handles.clone();
        let divider_block = weak_table_block.clone();
        let divider_slice_suffix = slice_suffix.clone();
        let dividers = column_widths
            .iter()
            .copied()
            .enumerate()
            .take(if self.is_read_only() || !slice_edges.first {
                0
            } else {
                divider_count
            })
            .map(move |(boundary, col_width)| {
                divider_offset_px += col_width;
                let offset_px = divider_offset_px;
                let focus_handle = divider_focus_handles[boundary].clone();
                let mouse_focus = focus_handle.clone();
                let block = divider_block.clone();
                let left_block = divider_block.clone();
                let right_block = divider_block.clone();
                let home_block = divider_block.clone();
                let end_block = divider_block.clone();
                let key_block = divider_block.clone();
                div()
                    .id(ElementId::Name(
                        format!(
                            "table-column-divider-{table_entity_id}-{boundary}{divider_slice_suffix}"
                        )
                        .into(),
                    ))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(offset_px - 3.0))
                    .w(px(6.0))
                    .cursor_col_resize()
                    .tab_index(0)
                    .track_focus(&focus_handle)
                    .hover(move |this| this.bg(divider_hover.opacity(0.5)))
                    .focus(move |this| this.bg(divider_focus.opacity(0.35)))
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        mouse_focus.focus(window, cx);
                        let _ = block.update(cx, |block, cx| {
                            if event.click_count >= 2 {
                                block.reset_table_column_layout(cx);
                            } else {
                                block.start_table_column_resize(
                                    boundary,
                                    event.position.x,
                                    content_width,
                                    cx,
                                );
                            }
                        });
                        cx.stop_propagation();
                    })
                    // 子节点消费导航动作，即使列宽触及下限也不能交给父编辑器移动光标。
                    .on_action(move |_: &MoveLeft, _, cx| {
                        cx.stop_propagation();
                        let _ = left_block.update(cx, |block, cx| {
                            block.resize_table_column_by_delta(boundary, content_width, -8.0, cx);
                        });
                    })
                    .on_action(move |_: &MoveRight, _, cx| {
                        cx.stop_propagation();
                        let _ = right_block.update(cx, |block, cx| {
                            block.resize_table_column_by_delta(boundary, content_width, 8.0, cx);
                        });
                    })
                    .on_action(move |_: &Home, _, cx| {
                        cx.stop_propagation();
                        let _ = home_block.update(cx, |block, cx| {
                            block.resize_table_column_by_delta(boundary, content_width, -32.0, cx);
                        });
                    })
                    .on_action(move |_: &End, _, cx| {
                        cx.stop_propagation();
                        let _ = end_block.update(cx, |block, cx| {
                            block.resize_table_column_by_delta(boundary, content_width, 32.0, cx);
                        });
                    })
                    // macOS 默认将 Home/End 动作绑定到 Cmd+Left/Right，同时保留物理 Home/End 键（及 Fn+左右）的大步幅列宽调整。
                    .on_key_down(move |event, _, cx| {
                        if event.keystroke.modifiers.modified() {
                            return;
                        }
                        let delta = match event.keystroke.key.as_str() {
                            "home" => -32.0,
                            "end" => 32.0,
                            _ => return,
                        };
                        cx.stop_propagation();
                        let _ = key_block.update(cx, |block, cx| {
                            block.resize_table_column_by_delta(boundary, content_width, delta, cx);
                        });
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let table_top_probe = canvas(
            move |bounds, _window, cx| {
                TableUiOverlayStore::record_chunk_top(
                    table_geometry_id,
                    chunk_key,
                    f32::from(bounds.top()),
                    cx,
                );
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        let table_surface = div()
            .debug_selector(|| "table-surface".to_owned())
            .w(px(table_width))
            .min_w(px(table_width))
            .flex_shrink_0()
            .relative()
            .flex()
            .flex_col()
            .when(slice_edges.first, |surface| {
                surface.rounded_t(px(ms_blocks.table_radius))
            })
            .when(slice_edges.last, |surface| {
                surface.rounded_b(px(ms_blocks.table_radius))
            })
            .border_l(px(ms_blocks.table_border_width))
            .border_r(px(ms_blocks.table_border_width))
            .when(slice_edges.first, |surface| {
                surface.border_t(px(ms_blocks.table_border_width))
            })
            .when(slice_edges.last, |surface| {
                surface.border_b(px(ms_blocks.table_border_width))
            })
            .border_color(c.table_border)
            .overflow_hidden()
            .gap(px(0.0))
            .child(table_top_probe)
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
            );

        let mut horizontal_scroll = div()
            .id(SharedString::from(format!(
                "table-horizontal-scroll-{table_entity_id}{slice_suffix}"
            )))
            .debug_selector(|| "table-horizontal-scroll".to_owned())
            .w_full()
            .min_w(px(0.0))
            .overflow_x_scroll()
            .child(table_surface);
        horizontal_scroll.style().restrict_scroll_to_axis = Some(true);
        let horizontal_scroll_handle =
            TableUiOverlayStore::horizontal_scroll_handle(table_entity_id, cx);
        horizontal_scroll = horizontal_scroll
            .track_scroll(&horizontal_scroll_handle)
            .on_scroll(claim_table_horizontal_scroll_event);

        let is_first_slice = slice_edges.first;
        let bounds_probe_block = weak_table_block.clone();
        let host_bounds_probe = canvas(
            move |bounds, window, cx| {
                if bounds.size.width <= px(1.0) {
                    return;
                }
                TableUiOverlayStore::record_chunk_viewport_horizontal(
                    table_geometry_id,
                    chunk_key,
                    f32::from(bounds.left()),
                    f32::from(bounds.right()),
                    cx,
                );
                let clamped_width = f32::from(bounds.size.width).min(max_column_budget);
                let mut clamped_bounds = bounds;
                clamped_bounds.size.width = px(clamped_width);
                let viewport = window.content_mask().bounds;
                let intersects_viewport =
                    bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom();
                let changed = bounds_probe_block
                    .update(cx, |block, _cx| {
                        let mut changed = false;
                        if is_first_slice {
                            let width_changed = block.last_bounds.is_none_or(|prev| {
                                (f32::from(prev.size.width) - clamped_width).abs() > 1.0
                            });
                            block.last_bounds = Some(clamped_bounds);
                            changed |= width_changed;
                        }
                        if intersects_viewport {
                            let keep_existing = block.virtual_slice_bounds.is_some_and(|old| {
                                old.bottom() > viewport.top() && old.top() < clamped_bounds.top()
                            });
                            if !keep_existing && block.virtual_slice_bounds != Some(clamped_bounds)
                            {
                                block.virtual_slice_bounds = Some(clamped_bounds);
                            }
                        }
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

        let ui_entry = TableUiOverlayStore::entry(table_entity_id, cx);
        let active_cell = ui_entry.hovered_cell.or(focused_cell);
        let alignments = self
            .record
            .table
            .as_ref()
            .map(|table| table.alignments.as_slice())
            .unwrap_or(&[]);
        let external_controls = if self.is_read_only() {
            Vec::new()
        } else {
            render_table_external_controls(
                TableExternalControlsArgs {
                    table_id: table_entity_id,
                    column_widths: &column_widths,
                    total_rows,
                    active_cell,
                    alignments,
                    table_width,
                    host_width,
                    weak_table: weak_table_block.clone(),
                    env,
                    rendered_visual_rows: if include_header {
                        0..(slice_body_rows.end + 1)
                    } else {
                        (slice_body_rows.start + 1)..(slice_body_rows.end + 1)
                    },
                    edges: slice_edges,
                },
                cx,
            )
        };

        let leave_block = weak_table_block;
        // 统一外扩绝对定位悬停热区，无缝覆盖左侧行 `⋯` 句柄（-18..-4px + 4px 桥接）与右侧 `+` 细条，
        // 零布局占位变动，避免鼠标左移至行句柄时触发离焦卸载或残留行高亮。
        let hover_zone = div()
            .id(SharedString::from(format!(
                "table-hover-zone-{table_entity_id}{slice_suffix}"
            )))
            .debug_selector(|| "table-hover-zone".to_owned())
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-TABLE_HOVER_BLEED_LEFT))
            .right(px(-TABLE_HOVER_BLEED_RIGHT))
            .on_hover(move |hovered, _window, cx| {
                let zone_changed =
                    TableUiOverlayStore::set_zone_hovered(table_entity_id, *hovered, cx);
                if !*hovered {
                    let entry = TableUiOverlayStore::entry(table_entity_id, cx);
                    if entry.open_menu.is_none() {
                        let cell_changed =
                            TableUiOverlayStore::set_hovered_cell(table_entity_id, None, cx);
                        let _ = leave_block.update(cx, |block, cx| {
                            let mut changed = zone_changed || cell_changed;
                            if let Some(preview) = block.table_axis_preview {
                                cx.emit(BlockEvent::RequestTableAxisPreview {
                                    kind: preview.kind,
                                    index: preview.index,
                                    hovered: false,
                                });
                                changed = true;
                            }
                            if changed {
                                cx.notify();
                            }
                        });
                        return;
                    }
                }
                if zone_changed {
                    let _ = leave_block.update(cx, |_block, cx| cx.notify());
                }
            });
        let host_wrapper = div()
            .id(SharedString::from(format!(
                "table-host-{table_entity_id}{slice_suffix}"
            )))
            .relative()
            .w_full()
            .min_w(px(0.0))
            .when(slice_edges.first, |host| host.pt(px(TABLE_SAFE_MARGIN_Y)))
            .when(slice_edges.last, |host| host.pb(px(TABLE_SAFE_MARGIN_Y)))
            .child(hover_zone)
            .child(host_bounds_probe)
            .child(horizontal_scroll)
            .children(external_controls);
        focused_base.child(host_wrapper).into_any_element()
    }
}

fn table_measure_context_key(window: &Window, theme: &Theme) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    window.scale_factor().to_bits().hash(&mut hasher);
    window.text_style().font().hash(&mut hasher);
    theme
        .markdown_style
        .typography
        .text_size
        .to_bits()
        .hash(&mut hasher);
    theme
        .dimensions
        .table_cell_padding_x
        .to_bits()
        .hash(&mut hasher);
    hasher.finish()
}

fn focused_table_cell_position(
    runtime: &crate::markdown::table::TableRuntime,
    body_rows: &std::ops::Range<usize>,
    include_header: bool,
    window: &Window,
    cx: &App,
) -> Option<(usize, usize)> {
    if include_header {
        for (col, cell) in runtime.header.iter().enumerate() {
            if cell.read(cx).focus_handle.is_focused(window) {
                return Some((0, col));
            }
        }
    }
    let start = body_rows.start.min(runtime.rows.len());
    let end = body_rows.end.min(runtime.rows.len()).max(start);
    for (row_idx, row) in runtime.rows.iter().enumerate().take(end).skip(start) {
        for (col, cell) in row.iter().enumerate() {
            if cell.read(cx).focus_handle.is_focused(window) {
                return Some((row_idx + 1, col));
            }
        }
    }
    None
}

fn table_has_unbreakable_content(table: &TableData) -> bool {
    table
        .header
        .iter()
        .chain(table.rows.iter().flat_map(|row| row.iter()))
        .map(|cell| cell.visible_text())
        .any(|text| text.split_whitespace().any(|token| token.len() > 32))
}

/// 计算当前表格在渲染正文列内允许占用的最大内容宽度；开启「铺满窗口」时按窗口可用宽度预算，
/// 避免 GPUI 局部重绘与全量重绘之间出现宽度振荡。
fn max_table_column_budget(block: &Block, window_width: f32, d: &ThemeDimensions) -> f32 {
    const RENDERED_COLUMN_HORIZONTAL_PADDING: f32 = 80.0;
    let available_width = (window_width - RENDERED_COLUMN_HORIZONTAL_PADDING).max(1.0);
    let column_outer = if d.content_width_unlimited {
        available_width
    } else {
        d.centered_max_width.max(360.0).min(available_width)
    };
    let quote_inset = d.quote_padding_left * visible_quote_guides(block) as f32;
    let callout_inset = if block.callout_depth > 0 {
        (d.callout_padding_x + 2.0) * 2.0 + 2.0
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
