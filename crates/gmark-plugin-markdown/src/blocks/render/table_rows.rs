// @author kongweiguang

//! 表格表头行与表体行的零抖动 GPUI 元素构建（无流式轴控行、无表头热区遮挡）。

use super::table_controls::{
    SharedTableFrameState, TableChunkSurfaceMetrics, TableUiOverlayStore,
    upsert_frame_table_surface,
};
use super::*;
use crate::markdown::table::{TableColumnLayout, TableRuntime};

/// 未物化表格表体行的临时占位高度（px），与 `view::virtual_list::estimate_virtual_row_height_px`
/// 的单行估算高度保持一致，避免空行塌缩为 ~2px 探针后把后续未物化切片批量拉入 `rendered_range()`。
pub(crate) const UNMATERIALIZED_TABLE_ROW_HEIGHT_PX: f32 = 30.0;

/// 表头行与表体行渲染参数。
pub(super) struct TableRowsRenderSpec<'a> {
    pub(super) weak_table_block: &'a WeakEntity<Block>,
    pub(super) table_entity_id: uuid::Uuid,
    /// 虚拟切片键：行探针把该段顶边写入控件存储，胶囊只在本段内相对定位。
    pub(super) chunk_key: usize,
    /// 当前段覆盖的表体行（0-based，不含表头）。
    pub(super) body_rows: std::ops::Range<usize>,
    /// 全表表体行数，用于网格线是否延续到下一段。
    pub(super) body_row_count: usize,
    /// 表头只随首段渲染，后续段只承载表体行。
    pub(super) include_header: bool,
    /// 当前视图焦点所在的表格视觉行/列；仅该格挂载轻量探针记录外边界，
    /// 供键盘导航后的横向揭示按真实列宽做最小滚动。
    pub(super) focused_cell: Option<(usize, usize)>,
    /// 本帧表头高度缓存的完整签名；与列宽、字体/主题及表头代次绑定。
    pub(super) header_signature: crate::markdown::table::layout::TableHeaderHeightSignature,
    /// 窗格本帧的表面快照，供 `row_probe(0)` 合并表头真实顶边与高度。
    pub(super) table_frame_state: Option<SharedTableFrameState>,
    /// 本切片的默认表面元数据（仅在需要记录表头高度时传入）。
    pub(super) header_surface_template: Option<TableChunkSurfaceMetrics>,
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
    /// 内部网格线由单元格包装覆盖绘制，表头下沿沿用整行网格边；外框由表面独占，避免改变行列和编辑命中尺寸。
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
                // 单一裁切边界放在单元格包装层，防止超长不可断内容撑破列宽或覆盖相邻单元格，
                // 同时避免与内层 cell_base 双重裁切焦点环。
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
                        // 水平线独占交点，避免两条半透明网格线重复混色。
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

        // 表头格内不再叠放顶部热区遮挡，首击表头即可直接进入文本编辑。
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
                // 与吸顶镜像共用整行底边；表头单元格不再各自叠一条 1px 底线。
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
