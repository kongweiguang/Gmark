// @author kongweiguang

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Entity, EntityId, FontWeight,
    MouseButton, Styled, div, point, prelude::*, px, size,
};

use gmark_ui::theme::Theme;

use crate::blocks::Block;
use crate::blocks::render::{
    InlineTextStyle, ReadonlyInlineRenderContext, TableChunkSurfaceMetrics, TableHeaderHeightCache,
    TableUiOverlayStore, render_readonly_inline_tree_runs_with_context,
};
use crate::markdown::table::layout::{TableHeaderHeightSignature, TableLayoutMetrics};
use crate::markdown::table::{
    TableColumnAlignment, TableColumnLayout, TableData, is_sticky_header_eligible,
};

use super::super::focus_modes::focus_row_opacity;
use super::StickyHeaderClickHandler;
use super::geometry::{StickyHeaderPlacement, compute_sticky_table_placement, group_valid_chunks};

#[derive(Clone, Copy)]
pub(super) struct StickyHeaderRenderConfig<'a> {
    pub(super) show_table_headers: bool,
    pub(super) is_read_only: bool,
    pub(super) focus_mode: bool,
    pub(super) active_entity_id: Option<EntityId>,
    pub(super) suppressed_table: Option<EntityId>,
    pub(super) theme: &'a Theme,
    pub(super) on_header_click: &'a StickyHeaderClickHandler,
}

pub(super) struct StickyHeaderPrepareInput<'a> {
    pub(super) valid_chunks: &'a [TableChunkSurfaceMetrics],
    pub(super) viewport_top: f32,
    pub(super) viewport_bottom: f32,
    pub(super) entities: &'a HashMap<u64, Entity<Block>>,
    pub(super) offset_x_by_entity: &'a HashMap<EntityId, f32>,
    pub(super) config: StickyHeaderRenderConfig<'a>,
}

/// 先按视口几何选出唯一候选，再测量并预绘制它，避免废弃候选留下命中区域。
pub(super) fn prepare_sticky_header(
    input: StickyHeaderPrepareInput<'_>,
    window: &mut gpui::Window,
    cx: &mut App,
) -> Option<(StickyHeaderPlacement, AnyElement, f32)> {
    let StickyHeaderPrepareInput {
        valid_chunks,
        viewport_top,
        viewport_bottom,
        entities,
        offset_x_by_entity,
        config,
    } = input;
    let groups = group_valid_chunks(valid_chunks, |chunk| {
        chunk.body_row_count >= 2 && Some(chunk.entity_id) != config.suppressed_table
    });
    let mut candidate: Option<(f32, EntityId, Vec<&TableChunkSurfaceMetrics>, f32)> = None;

    for (entity_id, group) in groups {
        let first_chunk = group.iter().copied().find(|chunk| chunk.is_first);
        let max_bottom = group
            .iter()
            .map(|chunk| chunk.surface_bottom)
            .fold(f32::NEG_INFINITY, f32::max);
        let min_top = group
            .iter()
            .map(|chunk| chunk.surface_top)
            .fold(f32::INFINITY, f32::min);
        let geometry_eligible = max_bottom > viewport_top + 0.5
            && if let Some(first) = first_chunk {
                first.header_top.unwrap_or(first.surface_top) < viewport_top - 0.5
            } else {
                min_top <= viewport_top + 0.5
            };
        if !geometry_eligible
            || candidate
                .as_ref()
                .is_some_and(|(best_min_top, _, _, _)| min_top <= *best_min_top)
        {
            continue;
        }
        candidate = Some((min_top, entity_id, group, max_bottom));
    }

    let (_, entity_id, group, table_bottom) = candidate?;
    let host = group
        .iter()
        .copied()
        .find(|chunk| {
            chunk.surface_top <= viewport_top + 0.5 && chunk.surface_bottom > viewport_top + 0.5
        })
        .or_else(|| {
            group
                .iter()
                .copied()
                .min_by(|left, right| left.surface_top.total_cmp(&right.surface_top))
        })?;
    let table_entity = resolve_table_entity(host, entities)?;
    let host_width = (host.host_right - host.host_left).max(0.0);
    if host_width <= 1.0 {
        return None;
    }

    let (signature, header_height, mut header_el, should_record) = {
        let block = table_entity.read(cx);
        let table_data = block.record.table.as_ref()?;
        let header_cells = block
            .table_runtime
            .as_ref()
            .map(|runtime| runtime.header.as_slice());
        if table_data.header.is_empty() {
            return None;
        }

        let column_count = table_data.header.len();
        let column_widths = match host
            .resolved_layout
            .as_ref()
            .filter(|layout| layout.column_widths.len() == column_count)
        {
            Some(layout) => Cow::Borrowed(layout.column_widths.as_slice()),
            None => Cow::Owned(resolved_column_pixel_widths(
                block.table_column_layout.as_ref(),
                column_count,
                host.content_width,
            )),
        };
        let ms_typo = &config.theme.markdown_style.typography;
        let ms_blocks = &config.theme.markdown_style.blocks;
        let metrics = TableLayoutMetrics::from_theme(config.theme, config.show_table_headers);
        let editor_font =
            crate::markdown::table::layout::effective_editor_font_spec(config.theme, cx);
        let signature = TableHeaderHeightSignature::from_inputs(
            column_widths.as_ref(),
            block.table_header_generation,
            metrics,
            ms_typo.text_line_height,
            ms_blocks.table_cell_min_height,
            TableHeaderHeightSignature::compute_font_hash(&editor_font, config.theme, window),
            window.scale_factor(),
        );
        let cached_height = block
            .table_header_height_cache
            .as_ref()
            .and_then(|cache| cache.get_if_matching(signature))
            .or_else(|| {
                TableUiOverlayStore::last_header_height(entity_id, cx)
                    .and_then(|cache| cache.get_if_matching(signature))
            });
        let raw_offset_x = offset_x_by_entity.get(&entity_id).copied().unwrap_or(0.0);
        let max_scroll_x = (host.table_width - host_width).max(0.0);
        let clamped_offset_x = raw_offset_x.clamp(-max_scroll_x, 0.0);
        let mut header_el = build_sticky_header_mirror(
            StickyHeaderMirrorArgs {
                table_entity_id: entity_id,
                table_data,
                header_cells,
                column_widths: column_widths.as_ref(),
                host_width,
                table_width: host.table_width,
                scroll_x: clamped_offset_x,
                config,
            },
            cx,
        );
        let measured = header_el.layout_as_root(
            size(
                AvailableSpace::Definite(px(host_width)),
                AvailableSpace::MinContent,
            ),
            window,
            cx,
        );
        let measured_height = f32::from(measured.height);
        if !measured_height.is_finite() || measured_height <= 0.0 {
            return None;
        }
        let should_record =
            cached_height.is_none_or(|previous| (previous - measured_height).abs() > 0.5);
        (signature, measured_height, header_el, should_record)
    };

    if should_record {
        let cache = TableHeaderHeightCache {
            signature,
            height_px: header_height,
        };
        table_entity.update(cx, |block, _cx| {
            block.table_header_height_cache = Some(cache);
        });
        TableUiOverlayStore::record_header_height(entity_id, signature, header_height, cx);
    }

    let body_row_count = group.first().map_or(0, |chunk| chunk.body_row_count);
    let viewport_height = (viewport_bottom - viewport_top).max(0.0);
    if !is_sticky_header_eligible(true, body_row_count, header_height, viewport_height) {
        return None;
    }
    let placement_chunks: Vec<TableChunkSurfaceMetrics> = group.iter().copied().cloned().collect();
    let placement = compute_sticky_table_placement(
        &placement_chunks,
        viewport_top,
        viewport_bottom,
        header_height,
        true,
        config.suppressed_table,
    )?;
    let header_mask = ContentMask {
        bounds: Bounds::from_corners(
            point(px(placement.host_left), px(placement.clip_top)),
            point(
                px(placement.host_left + placement.host_width),
                px(placement.clip_bottom),
            ),
        ),
    };
    let _ = window.with_content_mask(Some(header_mask), |window| {
        header_el.prepaint_at(
            point(px(placement.host_left), px(placement.sticky_y)),
            window,
            cx,
        )
    });

    Some((placement, header_el, table_bottom))
}

/// 仅从当前候选表格的行键映射中取实体，兼容实体键与虚拟记录键。
fn resolve_table_entity(
    surface: &TableChunkSurfaceMetrics,
    entities: &HashMap<u64, Entity<Block>>,
) -> Option<Entity<Block>> {
    entities
        .get(&surface.entity_id.as_u64())
        .filter(|entity| entity.entity_id() == surface.entity_id)
        .or_else(|| {
            entities
                .get(&crate::tree::virtual_row_key(surface.record_id.as_u128()))
                .filter(|entity| entity.entity_id() == surface.entity_id)
        })
        .cloned()
}

struct StickyHeaderMirrorArgs<'a> {
    table_entity_id: EntityId,
    table_data: &'a TableData,
    header_cells: Option<&'a [Entity<Block>]>,
    column_widths: &'a [f32],
    host_width: f32,
    table_width: f32,
    scroll_x: f32,
    config: StickyHeaderRenderConfig<'a>,
}

/// 构建只读吸顶表头镜像元素：外层不透明底色防止半透明主题与专注模式透出表体行。
fn build_sticky_header_mirror(args: StickyHeaderMirrorArgs<'_>, cx: &App) -> AnyElement {
    let StickyHeaderMirrorArgs {
        table_entity_id,
        table_data,
        header_cells,
        column_widths,
        host_width,
        table_width,
        scroll_x,
        config,
    } = args;
    let theme = config.theme;
    let c = &theme.colors;
    let wb = &c.workbench;
    let ms_typo = &theme.markdown_style.typography;
    let ms_blocks = &theme.markdown_style.blocks;

    let border_w = ms_blocks.table_border_width.max(0.0);
    let padding_x = ms_blocks.table_cell_padding_x.max(12.0);
    let padding_y = ms_blocks.table_cell_padding_y.max(8.0);
    let header_weight = if config.show_table_headers {
        ms_typo.table_header_weight.to_font_weight()
    } else {
        FontWeight::NORMAL
    };
    let raw_cell_bg = if config.show_table_headers {
        c.table_header_bg
    } else {
        c.table_cell_bg
    };
    let cell_bg_opaque = wb.editor_surface.blend(raw_cell_bg);
    let grid_color = c.table_border.opacity(0.85);
    let content_opacity = focus_row_opacity(
        config.focus_mode,
        config.active_entity_id == Some(table_entity_id),
        false,
    );
    let inline_style = InlineTextStyle {
        base_color: c.text_default,
        font_size: ms_typo.text_size,
        font_weight: header_weight,
    };

    let column_count = table_data.header.len();
    let mut cells = Vec::with_capacity(column_count);
    for (col, cell_tree) in table_data.header.iter().enumerate() {
        let col_width = column_widths.get(col).copied().unwrap_or(1.0).max(1.0);
        let align = table_data
            .alignments
            .get(col)
            .copied()
            .unwrap_or(TableColumnAlignment::Default);
        let on_click = Rc::clone(config.on_header_click);
        let focus_for_edit = !config.is_read_only;

        let source_cell = header_cells
            .and_then(|header_cells| header_cells.get(col))
            .map(|header_cell| header_cell.read(cx));
        let cell_content_w = (col_width - 2.0 * padding_x - border_w).max(1.0);
        let text_align = match align {
            TableColumnAlignment::Center => gpui::TextAlign::Center,
            TableColumnAlignment::Right => gpui::TextAlign::Right,
            TableColumnAlignment::Default | TableColumnAlignment::Left => gpui::TextAlign::Left,
        };
        let mut text_runs =
            div()
                .w_full()
                .min_w(px(0.0))
                .child(render_readonly_inline_tree_runs_with_context(
                    cell_tree,
                    theme,
                    cx,
                    inline_style,
                    text_align,
                    ReadonlyInlineRenderContext {
                        max_content_width: Some(cell_content_w),
                        source_cell,
                    },
                ));
        if content_opacity < 0.999 {
            text_runs = text_runs.opacity(content_opacity);
        }

        let mut cell = div()
            .id(gpui::ElementId::Name(
                format!(
                    "sticky-table-header-cell-{}-{col}",
                    table_entity_id.as_u64()
                )
                .into(),
            ))
            .flex_none()
            .relative()
            .w(px(col_width))
            .min_w(px(0.0))
            .min_h(px(ms_blocks.table_cell_min_height))
            .px(px(padding_x))
            .py(px(padding_y))
            .pr(px(padding_x + border_w))
            .pb(px(padding_y + border_w))
            .overflow_hidden()
            .bg(cell_bg_opaque)
            .text_size(px(ms_typo.text_size))
            .text_color(c.text_default)
            .line_height(gpui::rems(ms_typo.text_line_height))
            .font_weight(header_weight)
            .debug_selector(move || format!("sticky-table-header-cell-{col}"))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_event, window, cx| {
                cx.stop_propagation();
                on_click(table_entity_id, col, focus_for_edit, window, cx);
            })
            .on_mouse_down(MouseButton::Right, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .child(text_runs);

        if col + 1 < column_count && border_w > 0.0 {
            cell = cell.child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom(px(border_w))
                    .w(px(border_w))
                    .bg(grid_color),
            );
        }
        cells.push(cell);
    }

    let inner_row = div()
        .relative()
        .left(px(scroll_x))
        .w(px(table_width))
        .min_w(px(table_width))
        .flex()
        .flex_row()
        .flex_shrink_0()
        .border_l(px(border_w))
        .border_r(px(border_w))
        .border_color(c.table_border)
        .bg(cell_bg_opaque)
        .children(cells)
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(border_w.max(1.0)))
                .bg(c.table_border),
        );

    div()
        .id(gpui::ElementId::Name(
            format!("sticky-table-header-{}", table_entity_id.as_u64()).into(),
        ))
        .debug_selector(|| "sticky-table-header".to_owned())
        .relative()
        .w(px(host_width))
        .overflow_hidden()
        .bg(wb.editor_surface)
        .block_mouse_except_scroll()
        .child(inner_row)
        .into_any_element()
}

/// 与 `blocks::render::table_rows::column_pixel_widths` 保持完全一致的像素分配算法。
fn resolved_column_pixel_widths(
    column_layout: Option<&TableColumnLayout>,
    column_count: usize,
    content_width: f32,
) -> Vec<f32> {
    let count = column_count.max(1);
    let safe_total = content_width.max(count as f32);
    let fraction_count = column_layout.map_or(0, |layout| layout.fractions().len());
    let fallback_fraction = 1.0 / count as f32;
    let mut widths = Vec::with_capacity(count);
    let mut used = 0.0_f32;
    for col in 0..count {
        let width = if col + 1 == count {
            (safe_total - used).max(1.0)
        } else {
            let fraction = column_layout
                .filter(|_| fraction_count == count)
                .map_or(fallback_fraction, |layout| layout.fraction(col));
            let w = (safe_total * fraction).max(1.0);
            used += w;
            w
        };
        widths.push(width);
    }
    widths
}
