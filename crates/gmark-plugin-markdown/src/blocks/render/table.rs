// @author kongweiguang

use super::table_controls::{
    TABLE_HOVER_BLEED_LEFT, TABLE_HOVER_BLEED_RIGHT, TABLE_SAFE_MARGIN_Y,
    TableExternalControlsArgs, TableUiOverlayStore, claim_table_horizontal_scroll_event_for_entity,
    render_table_external_controls, request_frame_table_remeasure, upsert_frame_table_surface,
};
use super::*;
use crate::markdown::table::TableLayoutMetrics;
use crate::markdown::table::layout::{ResolvedTableLayout, TableHeaderHeightSignature};
use gmark_ui::actions::{End, Home, MoveLeft, MoveRight};
use std::sync::Arc;

impl Block {
    /// Render zero-jitter native tables: The outer container remains constant at `py(14px)`. The
    /// width and height of the table body remain unchanged when hovered over, focused, or a menu is
    /// opened. The rows and columns `⋯` are rendered on a non-cropped overlay layer outside of
    /// `horizontal_scroll` along with the thin strips on the right/ bottom `+`.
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
        let show_table_headers = crate::settings::MarkdownEditorSettings::show_table_headers(cx);
        let metrics = TableLayoutMetrics::from_theme(theme, show_table_headers);
        let column_count = runtime.header.len().max(1);
        let max_column_budget = match self.table_width_budget_hint.filter(|w| *w > 1.0) {
            Some(hint) => max_table_column_budget(self, hint, theme, false),
            None => max_table_column_budget(self, window_width, theme, true),
        };
        let measured_host_width = self.measured_table_host_width.filter(|w| *w > 1.0);
        let measured_host_budget_matches = self
            .measured_table_host_parent_budget
            .is_some_and(|budget| (budget - max_column_budget).abs() <= 0.5);
        // Changes in the budget can render the measurements from the previous frame ineffective. When the window width increases, use the current budget to eliminate the narrow-width lag immediately.
        let host_width = if let Some(measured_width) = measured_host_width {
            if measured_host_budget_matches {
                measured_width.min(max_column_budget)
            } else {
                max_column_budget
            }
        } else {
            self.table_width_budget_hint
                .filter(|w| *w > 1.0)
                .map(|w| w.min(max_column_budget))
                .unwrap_or_else(|| {
                    let docked_workspace = fallback_docked_workspace_width(window_width);
                    effective_table_width(self, (window_width - docked_workspace).max(1.0), d)
                        .min(max_column_budget)
                })
        }
        .max(1.0);
        let min_table_width = metrics.min_table_width(column_count);
        let table_width = host_width.max(min_table_width);
        // The surface border occupies the width on both sides; rows and columns are based on the same internal width, preventing any cells from being cut off.
        let content_width = (table_width - 2.0 * metrics.border_width).max(1.0);
        let context_key = crate::markdown::table::layout::measure_context_key(
            window,
            theme,
            metrics.show_table_headers,
        );
        let column_layout = if let Some(user_layout) = self
            .user_table_column_layout
            .as_ref()
            .filter(|layout| layout.fractions().len() == column_count)
        {
            let projected = user_layout.project_to_width(content_width, 48.0);
            self.table_column_layout = Some(projected.clone());
            projected
        } else {
            if self.table_preferred_widths_cache.needs_full_reset(
                context_key,
                column_count,
                self.table_semantic_generation,
            ) {
                let preferred = if let Some(table) = self.record.table.as_ref() {
                    self.table_full_measure_count = self.table_full_measure_count.saturating_add(1);
                    crate::markdown::table::layout::measure_preferred_column_widths_with_metrics(
                        table, metrics, window, theme,
                    )
                } else {
                    vec![metrics.min_column_width(); column_count]
                };
                self.table_preferred_widths_cache.context_key = context_key;
                self.table_preferred_widths_cache.semantic_generation =
                    self.table_semantic_generation;
                self.table_preferred_widths_cache.preferred_widths = preferred;
                self.table_preferred_widths_cache.dirty_columns.clear();
                self.table_preferred_widths_cache.has_full_measure = true;
            } else if !self.table_preferred_widths_cache.dirty_columns.is_empty() {
                let dirty: Vec<usize> = self
                    .table_preferred_widths_cache
                    .dirty_columns
                    .drain()
                    .collect();
                if let Some(table) = self.record.table.as_ref() {
                    for col in dirty {
                        if col < self.table_preferred_widths_cache.preferred_widths.len() {
                            let measured = crate::markdown::table::layout::measure_single_column_preferred_width(
                                table, col, metrics, window, theme,
                            );
                            self.table_preferred_widths_cache.preferred_widths[col] = measured;
                        }
                    }
                }
                self.table_preferred_widths_cache.semantic_generation =
                    self.table_semantic_generation;
            }
            // In automatic mode, only valid layouts are written, and manual adjustments of column widths by users are never affected.
            let auto_layout = TableColumnLayout::from_preferred_widths(
                &self.table_preferred_widths_cache.preferred_widths,
                content_width,
                metrics.min_column_width(),
            );
            self.table_column_layout = Some(auto_layout.clone());
            auto_layout
        };
        let column_widths =
            table_rows::column_pixel_widths(&column_layout, column_count, content_width);
        let total_rows = 1 + runtime.rows.len();
        let weak_table_block = cx.entity().downgrade();
        let table_entity_id = self.record.id;
        let table_geometry_id = cx.entity_id();
        let resolved_layout = Arc::new(ResolvedTableLayout::new(
            host_width,
            table_width,
            content_width,
            column_widths.clone(),
            column_layout.fractions(),
        ));
        let needs_remeasure =
            self.update_table_width_remeasure_key(resolved_layout.width_remeasure_key);
        if needs_remeasure && let Some(state) = self.table_frame_state.as_ref() {
            request_frame_table_remeasure(state, table_geometry_id);
        }
        let editor_font = crate::markdown::table::layout::effective_editor_font_spec(theme, cx);
        let header_font_hash =
            TableHeaderHeightSignature::compute_font_hash(&editor_font, theme, window);
        let header_signature = TableHeaderHeightSignature::from_inputs(
            &column_widths,
            self.table_header_generation,
            metrics,
            t.text_line_height,
            ms_blocks.table_cell_min_height,
            header_font_hash,
            window.scale_factor(),
        );
        let table_frame_state = self.table_frame_state.clone();
        let cached_header_height = self
            .table_header_height_cache
            .as_ref()
            .and_then(|cache| cache.get_if_matching(header_signature))
            .or_else(|| {
                TableUiOverlayStore::last_header_height(table_geometry_id, cx)
                    .and_then(|cache| cache.get_if_matching(header_signature))
            });
        let default_surface = TableChunkSurfaceMetrics {
            entity_id: table_geometry_id,
            record_id: table_entity_id,
            chunk_key,
            row_index: self.table_frame_row_index,
            surface_top: 0.0,
            surface_bottom: 0.0,
            header_top: None,
            header_height: cached_header_height,
            host_left: 0.0,
            host_right: 0.0,
            table_width,
            content_width,
            resolved_layout: Some(resolved_layout.clone()),
            is_first: slice_edges.first,
            is_last: slice_edges.last,
            body_row_count: runtime.rows.len(),
        };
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
                header_signature,
                table_frame_state: table_frame_state.clone(),
                header_surface_template: include_header.then(|| default_surface.clone()),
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
                    // The child node consumes the navigation action. Even if the column width reaches the minimum limit, it cannot be moved by the parent editor.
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
                    // In macOS, the Home/End key is defaulted to be associated with Cmd+Left/Right. However, the large-scale column width adjustment capabilities of the physical Home/End keys (as well as Fn+Left/Right) are still retained.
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

        let top_probe_state = table_frame_state.clone();
        let top_probe_surface = default_surface.clone();
        let table_top_probe = canvas(
            move |bounds, window, cx| {
                let viewport = window.content_mask().bounds;
                let viewport_non_empty =
                    viewport.size.width > px(0.0) && viewport.size.height > px(0.0);
                let intersects_viewport = viewport_non_empty
                    && bounds.bottom() > viewport.top()
                    && bounds.top() < viewport.bottom();
                if !intersects_viewport {
                    return;
                }
                let surface_top = f32::from(bounds.top());
                let surface_bottom = f32::from(bounds.bottom());
                TableUiOverlayStore::record_chunk_top(
                    table_geometry_id,
                    chunk_key,
                    surface_top,
                    cx,
                );
                if let Some(state) = top_probe_state.as_ref() {
                    upsert_frame_table_surface(state, top_probe_surface.clone(), |item| {
                        item.row_index = top_probe_surface.row_index;
                        item.surface_top = surface_top;
                        item.surface_bottom = surface_bottom;
                        item.table_width = top_probe_surface.table_width;
                        item.content_width = top_probe_surface.content_width;
                        item.resolved_layout = top_probe_surface.resolved_layout.clone();
                        item.is_first = top_probe_surface.is_first;
                        item.is_last = top_probe_surface.is_last;
                        item.body_row_count = top_probe_surface.body_row_count;
                    });
                }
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
            TableUiOverlayStore::horizontal_scroll_handle_for_entity(table_geometry_id, cx);
        horizontal_scroll = horizontal_scroll
            .track_scroll(&horizontal_scroll_handle)
            .on_scroll(move |event, window, cx| {
                claim_table_horizontal_scroll_event_for_entity(
                    Some(table_geometry_id),
                    event,
                    window,
                    cx,
                );
            });

        let is_first_slice = slice_edges.first;
        let bounds_probe_block = weak_table_block.clone();
        let host_probe_state = table_frame_state;
        let host_probe_surface = default_surface;
        let host_bounds_probe = canvas(
            move |bounds, window, cx| {
                if bounds.size.width <= px(1.0) {
                    return;
                }
                let viewport = window.content_mask().bounds;
                let viewport_non_empty =
                    viewport.size.width > px(0.0) && viewport.size.height > px(0.0);
                let intersects_viewport = viewport_non_empty
                    && bounds.bottom() > viewport.top()
                    && bounds.top() < viewport.bottom();
                if !intersects_viewport {
                    return;
                }
                let host_left = f32::from(bounds.left());
                let host_right = f32::from(bounds.right());
                TableUiOverlayStore::record_chunk_viewport_horizontal(
                    table_geometry_id,
                    chunk_key,
                    host_left,
                    host_right,
                    cx,
                );
                if let Some(state) = host_probe_state.as_ref() {
                    upsert_frame_table_surface(state, host_probe_surface.clone(), |item| {
                        item.row_index = host_probe_surface.row_index;
                        item.host_left = host_left;
                        item.host_right = host_right;
                        item.table_width = host_probe_surface.table_width;
                        item.content_width = host_probe_surface.content_width;
                        item.resolved_layout = host_probe_surface.resolved_layout.clone();
                        item.is_first = host_probe_surface.is_first;
                        item.is_last = host_probe_surface.is_last;
                        item.body_row_count = host_probe_surface.body_row_count;
                    });
                }
                let measured_width = f32::from(bounds.size.width).min(max_column_budget);
                let mut clamped_bounds = bounds;
                clamped_bounds.size.width = px(measured_width);
                let host_width_changed = bounds_probe_block
                    .update(cx, |block, _cx| {
                        // Any visible slice can update the width of the actual host, but the first-slice last_bounds must not be overwritten by any subsequent segments.
                        let width_changed = block
                            .measured_table_host_width
                            .is_none_or(|prev| (prev - measured_width).abs() > 1.0);
                        block.measured_table_host_width = Some(measured_width);
                        block.measured_table_host_parent_budget = Some(max_column_budget);
                        if is_first_slice {
                            block.last_bounds = Some(clamped_bounds);
                        }
                        let keep_existing = block.virtual_slice_bounds.is_some_and(|old| {
                            old.bottom() > viewport.top() && old.top() < clamped_bounds.top()
                        });
                        if !keep_existing && block.virtual_slice_bounds != Some(clamped_bounds) {
                            block.virtual_slice_bounds = Some(clamped_bounds);
                        }
                        width_changed
                    })
                    .unwrap_or(false);
                if host_width_changed {
                    if let Some(state) = host_probe_state.as_ref() {
                        request_frame_table_remeasure(state, table_geometry_id);
                    }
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

        let ui_entry = TableUiOverlayStore::entry_for_entity(table_geometry_id, cx);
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
                    table_geometry_id,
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
        // Unify the absolute positioning and hover hot zones for the placeholder, seamlessly
        // covering the left-hand handle `⋯` (-18..-4px + 4px bridging) with the right-hand thin
        // strip `+`. There are no changes to the layout placeholders, ensuring that moving the
        // mouse to the left-hand handle does not trigger unfocused unmounts or residual row
        // highlights.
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
                let zone_changed = TableUiOverlayStore::set_zone_hovered_for_entity(
                    table_geometry_id,
                    *hovered,
                    cx,
                );
                if !*hovered {
                    let entry = TableUiOverlayStore::entry_for_entity(table_geometry_id, cx);
                    if entry.open_menu.is_none() {
                        let cell_changed = TableUiOverlayStore::set_hovered_cell_for_entity(
                            table_geometry_id,
                            None,
                            cx,
                        );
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

/// Calculate the maximum content width that the current table can occupy within the rendered text
/// column. Subtract the horizontal whitespace required for actual nested containers (such as list
/// indentations, reference guides, Callouts, footnotes), to avoid width oscillations between
/// repaints and full repaints.
fn max_table_column_budget(
    block: &Block,
    pane_width: f32,
    theme: &Theme,
    subtract_list_padding: bool,
) -> f32 {
    const RENDERED_COLUMN_HORIZONTAL_PADDING: f32 = 80.0;
    let d = &theme.dimensions;
    let ms = &theme.markdown_style;
    let available_width = if subtract_list_padding {
        (pane_width - RENDERED_COLUMN_HORIZONTAL_PADDING).max(1.0)
    } else {
        pane_width.max(1.0)
    };
    let column_outer = if d.content_width_unlimited {
        available_width
    } else {
        ms.layout.content_max_width.max(360.0).min(available_width)
    };
    let nested_indent = if block.list_indent_chain.len() != block.render_depth {
        ms.layout.nested_block_indent * block.render_depth as f32
    } else {
        visual_list_content_indent(block, theme)
    };
    let quote_inset = ms.blocks.quote_padding_left.max(14.0) * visible_quote_guides(block) as f32;
    let callout_inset = if block.callout_depth > 0 {
        (ms.blocks.callout_padding_x + 2.0) * 2.0 + 2.0
    } else {
        0.0
    };
    let footnote_inset = if block.footnote_anchor.is_some() {
        d.footnote_padding_x * 2.0 + 2.0
    } else {
        0.0
    };
    (column_outer
        - rendered_content_inset(d) * 2.0
        - nested_indent
        - quote_inset
        - callout_inset
        - footnote_inset)
        .max(1.0)
}

/// It is used to estimate the default width of the area occupied by the workspace sidebar within the window, only when the table block has not yet completed the initial measurement.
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
