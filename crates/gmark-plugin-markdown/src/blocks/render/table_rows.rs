// @author kongweiguang

//! The construction of zero-jitter GPUI elements in the table header row and table body row (without streaming axis control rows, and without table header hot zone occlusion).

use super::table_controls::{
    SharedTableFrameState, TableChunkSurfaceMetrics, TableUiOverlayStore,
    upsert_frame_table_surface,
};
use super::*;
use crate::markdown::table::{TableColumnLayout, TableRuntime};

/// The temporary placeholder height of the table body row that has not been materialized is
/// consistent with the estimated single-line height of
/// `view::virtual_list::estimate_virtual_row_height_px`. This ensures that empty lines do not
/// collapse to ~2px~, allowing subsequent unmaterialized slices to be batch-loaded into
/// `rendered_range()` without any issues.
pub(crate) const UNMATERIALIZED_TABLE_ROW_HEIGHT_PX: f32 = 30.0;

/// Render parameters for table header rows and table body rows.
pub(super) struct TableRowsRenderSpec<'a> {
    pub(super) weak_table_block: &'a WeakEntity<Block>,
    pub(super) table_entity_id: uuid::Uuid,
    /// Virtual slice key: The row probe writes the top edge of this segment into the control storage. The capsule is only positioned relative to this segment.
    pub(super) chunk_key: usize,
    /// The table body row overwritten by the current segment (0-based, excluding the table header).
    pub(super) body_rows: std::ops::Range<usize>,
    /// Number of rows in the entire table. This determines whether the grid lines continue to the next section.
    pub(super) body_row_count: usize,
    /// The table header is rendered only at the beginning of each segment, while subsequent segments only contain the data rows.
    pub(super) include_header: bool,
    /// The visual row/column where the focus of the current view is located; only this cell mounts
    /// lightweight probe records. The boundary serves as a reference for horizontal revelation
    /// after keyboard navigation, with the minimum scroll being performed according to the actual
    /// column width.
    pub(super) focused_cell: Option<(usize, usize)>,
    /// The complete signature of the cache for this table header generation; it is bound to the column width, font/theme, and table header generation.
    pub(super) header_signature: crate::markdown::table::layout::TableHeaderHeightSignature,
    /// The snapshot of the surface of this pane is used by `row_probe(0)` to merge the actual top edge and height of the table header.
    pub(super) table_frame_state: Option<SharedTableFrameState>,
    /// Default surface metadata of this slice (only required when recording the table header height).
    pub(super) header_surface_template: Option<TableChunkSurfaceMetrics>,
}

/// Calculate the stable pixel width for each column based on the normalized column width ratio and
/// the total pixel width. This prevents the percentage width within `overflow_x_scroll` from
/// deteriorating to `MinContent (1px)` or exceeding the boundary, thereby avoiding overflow in the
/// main text columns.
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
    /// The internal grid lines are drawn using table cell wrappings and overwriting. The bottom edge of the table header follows the entire row grid line. The outer frame is exclusive to the surface, avoiding changes to rows and columns and ensuring consistent editing dimensions.
    pub(super) fn render_table_header_and_body_rows(
        &self,
        runtime: &TableRuntime,
        column_widths: &[f32],
        table_width: f32,
        spec: TableRowsRenderSpec<'_>,
        theme: &Theme,
        cx: &mut App,
    ) -> (Option<AnyElement>, Vec<AnyElement>) {
        let TableRowsRenderSpec {
            weak_table_block,
            table_entity_id,
            chunk_key,
            body_rows,
            body_row_count,
            include_header,
            focused_cell,
            header_signature,
            table_frame_state,
            header_surface_template,
        } = spec;
        let column_count = runtime.header.len();
        let table_geometry_id = weak_table_block.entity_id();
        let row_count = body_row_count + 1;
        let body_start = body_rows.start.min(runtime.rows.len());
        let body_end = body_rows.end.min(runtime.rows.len()).max(body_start);
        let header = runtime.header.as_slice();
        let rows = runtime.rows.as_slice();
        let fallback_col_width = table_width / column_count.max(1) as f32;
        let border_width = theme.markdown_style.blocks.table_border_width;
        let border_width_px = px(border_width);
        let padding_x = theme.markdown_style.blocks.table_cell_padding_x.max(12.0);
        let col_width = |column: usize| -> f32 {
            column_widths
                .get(column)
                .copied()
                .unwrap_or(fallback_col_width)
                .max(1.0)
        };
        let row_probe = |visual_row: usize| {
            let notify_block = weak_table_block.clone();
            let chunk_first = if include_header {
                visual_row == 0
            } else {
                visual_row == body_start + 1
            };
            let header_collector = (visual_row == 0)
                .then(|| table_frame_state.clone())
                .flatten();
            let header_template = (visual_row == 0)
                .then(|| header_surface_template.clone())
                .flatten();
            canvas(
                move |bounds, window, cx| {
                    let viewport = window.content_mask().bounds;
                    let viewport_non_empty =
                        viewport.size.width > px(0.0) && viewport.size.height > px(0.0);
                    let intersects_viewport = viewport_non_empty
                        && bounds.bottom() > viewport.top()
                        && bounds.top() < viewport.bottom();
                    if chunk_first && intersects_viewport {
                        TableUiOverlayStore::record_chunk_top(
                            table_geometry_id,
                            chunk_key,
                            f32::from(bounds.top()),
                            cx,
                        );
                    }
                    if visual_row == 0 && intersects_viewport && bounds.size.height > px(0.0) {
                        let height_px = f32::from(bounds.size.height);
                        let top_px = f32::from(bounds.top());
                        TableUiOverlayStore::record_header_height(
                            table_geometry_id,
                            header_signature,
                            height_px,
                            cx,
                        );
                        if let (Some(state), Some(template)) =
                            (header_collector.as_ref(), header_template.as_ref())
                        {
                            upsert_frame_table_surface(state, template.clone(), |item| {
                                item.header_top = Some(top_px);
                                item.header_height = Some(height_px);
                            });
                        }
                    }
                    let changed = TableUiOverlayStore::record_row_bounds(
                        table_geometry_id,
                        chunk_key,
                        visual_row,
                        f32::from(bounds.top()),
                        f32::from(bounds.size.height),
                        cx,
                    );
                    if changed {
                        let block = notify_block.clone();
                        window.defer(cx, move |_window, cx| {
                            let _ = block.update(cx, |_b, cx| cx.notify());
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };

        let mut wrap_cell = |visual_row: usize, column: usize, cell: Entity<Block>| {
            let col_width = col_width(column);
            let cell_content_w = (col_width - 2.0 * padding_x - border_width).max(1.0);
            cell.update(cx, |cell_block, _cx| {
                let prev = cell_block.table_cell_content_width;
                if prev.is_none_or(|p| (p - cell_content_w).abs() > 0.5) {
                    cell_block.table_cell_content_width = Some(cell_content_w);
                }
            });
            let hover_block = weak_table_block.clone();
            let grid_color = match cell.read(cx).table_axis_highlight {
                TableAxisHighlight::None => theme.colors.table_border.opacity(0.85),
                TableAxisHighlight::Preview => theme.colors.table_axis_preview_bg,
                TableAxisHighlight::Selected => theme.colors.table_axis_selected_bg,
            };
            let focused_probe = (focused_cell == Some((visual_row, column))).then(|| {
                canvas(
                    move |bounds, _window, cx| {
                        TableUiOverlayStore::record_focused_cell_horizontal(
                            table_geometry_id,
                            visual_row,
                            column,
                            f32::from(bounds.left()),
                            f32::from(bounds.right()),
                            cx,
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
                .into_any_element()
            });
            div()
                .id(ElementId::Name(
                    format!("table-cell-wrap-{table_entity_id}-{visual_row}-{column}").into(),
                ))
                .flex_none()
                .relative()
                .w(px(col_width))
                .h_full()
                .min_w(px(0.0))
                // The single cutting boundary is placed within the table cell packaging layer,
                // preventing overly long and indivisible content from exceeding the column width or
                // overwriting adjacent cells. At the same time, it avoids double cutting of the
                // focus ring with the inner cell_base.
                .overflow_hidden()
                .on_hover(move |hovered, _window, cx| {
                    if *hovered
                        && TableUiOverlayStore::set_hovered_cell_for_entity(
                            table_geometry_id,
                            Some((visual_row, column)),
                            cx,
                        )
                    {
                        let _ = hover_block.update(cx, |_b, cx| cx.notify());
                    }
                })
                .children(focused_probe)
                .child(cell)
                .children((column + 1 < column_count).then(|| {
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        // The horizontal line occupies the entire intersection point, preventing any overlapping of colors between the two semi-transparent grid lines.
                        .bottom(if visual_row + 1 < row_count {
                            border_width_px
                        } else {
                            px(0.0)
                        })
                        .w(border_width_px)
                        .bg(grid_color)
                }))
                .children((visual_row > 0 && visual_row + 1 < row_count).then(|| {
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(border_width_px)
                        .bg(grid_color)
                }))
        };

        // In the table header cells, there is no longer an overlap with the top hot zone. You can directly enter the text editing area by clicking on the table header.
        let header_row = include_header.then(|| {
            div()
                .relative()
                .w(px(table_width))
                .flex()
                .gap(px(0.0))
                .child(row_probe(0))
                .children(
                    header
                        .iter()
                        .cloned()
                        .enumerate()
                        .map(|(column, cell)| wrap_cell(0, column, cell)),
                )
                // The table header and the table cell share the same bottom border; there is no longer a separate 1px border between the table header cell and other table cells.
                .when(row_count > 1, |row| {
                    row.border_b(px(border_width.max(1.0)))
                        .border_color(theme.colors.table_border)
                })
                .into_any_element()
        });

        let body_rows = rows
            .iter()
            .enumerate()
            .skip(body_start)
            .take(body_end.saturating_sub(body_start))
            .map(|(body_row_index, row)| {
                let visual_row = body_row_index + 1;
                div()
                    .relative()
                    .w(px(table_width))
                    .flex()
                    .gap(px(0.0))
                    .when(row.is_empty(), |el| {
                        el.min_h(px(UNMATERIALIZED_TABLE_ROW_HEIGHT_PX))
                    })
                    .child(row_probe(visual_row))
                    .children(
                        row.iter()
                            .cloned()
                            .enumerate()
                            .map(|(column, cell)| wrap_cell(visual_row, column, cell)),
                    )
                    .into_any_element()
            })
            .collect();

        (header_row, body_rows)
    }
}
