// @author kongweiguang

use crate::blocks::render::TableChunkSurfaceMetrics;
use crate::markdown::table::is_sticky_header_eligible;
use gpui::EntityId;

pub(super) const SHADOW_BLEED_PX: f32 = 10.0;
pub(super) const HSCROLL_INDICATOR_HEIGHT_PX: f32 = 3.5;
pub(super) const HSCROLL_INDICATOR_BOTTOM_INSET_PX: f32 = 5.0;
pub(super) const HSCROLL_MIN_THUMB_WIDTH_PX: f32 = 24.0;

/// 单帧内计算出的吸顶表头摆放结果（纯像素几何，便于无 GPUI 单测）。
#[derive(Debug, Clone, PartialEq)]
pub struct StickyHeaderPlacement {
    pub table_entity_id: EntityId,
    pub host_left: f32,
    pub host_width: f32,
    pub table_width: f32,
    pub content_width: f32,
    /// 吸顶表头自然高度（未裁剪）。
    pub header_height: f32,
    /// 吸顶表头顶边 Y（推起时会小于 `viewport_top`）。
    pub sticky_y: f32,
    /// 视口顶部被遮挡的可见高度（推起时会随剩余高度收缩）。
    pub visible_height: f32,
    /// 裁剪矩形 `[host_left, host_right] × [viewport_top, viewport_top + visible_height]`。
    pub clip_top: f32,
    pub clip_bottom: f32,
}

/// 视口相对横向滚动指示条几何（非交互纯视觉条）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorizontalScrollIndicatorGeometry {
    pub table_entity_id: EntityId,
    pub track_left: f32,
    pub track_width: f32,
    pub track_bottom: f32,
    pub thumb_left: f32,
    pub thumb_width: f32,
}

/// 计算当前帧应显示吸顶表头的表格摆放几何。
///
/// 保持为纯函数以支持无 GPUI 的边界单测：覆盖常规滚过、首行仍可见、小表忽略、高表头抑制、
/// 显式抑制（如拖拽列宽/菜单打开）、冷跳转续段切片与末段 push-up 推起。
pub(crate) fn compute_sticky_table_placement(
    chunks: &[TableChunkSurfaceMetrics],
    viewport_top: f32,
    viewport_bottom: f32,
    header_height: f32,
    sticky_enabled: bool,
    suppressed_table: Option<EntityId>,
) -> Option<StickyHeaderPlacement> {
    let viewport_h = (viewport_bottom - viewport_top).max(0.0);
    if !sticky_enabled || viewport_h <= 1.0 {
        return None;
    }

    let groups = group_valid_chunks(chunks, |c| {
        c.body_row_count >= 2 && Some(c.entity_id) != suppressed_table
    });

    let mut best: Option<(f32, StickyHeaderPlacement)> = None;
    for (entity_id, group) in groups {
        let body_row_count = group.first().map_or(0, |chunk| chunk.body_row_count);
        if !is_sticky_header_eligible(sticky_enabled, body_row_count, header_height, viewport_h) {
            continue;
        }
        let first_chunk = group.iter().copied().find(|c| c.is_first);
        let has_last = group.iter().any(|c| c.is_last);
        let max_bottom = group
            .iter()
            .map(|c| c.surface_bottom)
            .fold(f32::NEG_INFINITY, f32::max);
        let min_top = group
            .iter()
            .map(|c| c.surface_top)
            .fold(f32::INFINITY, f32::min);

        let eligible = max_bottom > viewport_top + 0.5
            && if let Some(first) = first_chunk {
                first.header_top.unwrap_or(first.surface_top) < viewport_top - 0.5
            } else {
                min_top <= viewport_top + 0.5
            };
        if !eligible {
            continue;
        }

        let host = group
            .iter()
            .copied()
            .find(|c| c.surface_top <= viewport_top + 0.5 && c.surface_bottom > viewport_top + 0.5)
            .or_else(|| {
                group
                    .iter()
                    .copied()
                    .min_by(|a, b| a.surface_top.total_cmp(&b.surface_top))
            })?;

        let sticky_y = if has_last {
            viewport_top.min(max_bottom - header_height)
        } else {
            viewport_top
        };
        let visible_height = (sticky_y + header_height - viewport_top).clamp(0.0, header_height);
        if visible_height <= 0.5 {
            continue;
        }
        let host_width = (host.host_right - host.host_left).max(0.0);
        if host_width <= 1.0 {
            continue;
        }
        let clip_top = viewport_top;
        let clip_bottom = (viewport_top + visible_height).min(viewport_bottom);
        let candidate = StickyHeaderPlacement {
            table_entity_id: entity_id,
            host_left: host.host_left,
            host_width,
            table_width: host.table_width,
            content_width: host.content_width,
            header_height,
            sticky_y,
            visible_height,
            clip_top,
            clip_bottom,
        };
        if best
            .as_ref()
            .is_none_or(|(best_min_top, _)| min_top > *best_min_top)
        {
            best = Some((min_top, candidate));
        }
    }

    best.map(|(_, placement)| placement)
}

/// 计算当前视口内所有横向溢出表格的视口相对滚动指示条几何，按 `entity_id` 去重。
pub(crate) fn compute_horizontal_scroll_indicator(
    chunks: &[TableChunkSurfaceMetrics],
    viewport_top: f32,
    viewport_bottom: f32,
    offset_x_for: impl Fn(EntityId) -> f32,
) -> Vec<HorizontalScrollIndicatorGeometry> {
    if viewport_bottom - viewport_top <= 1.0 {
        return Vec::new();
    }

    let groups = group_valid_chunks(chunks, |_| true);
    let mut indicators = Vec::new();

    for (entity_id, group) in groups {
        let min_top = group
            .iter()
            .map(|c| c.surface_top)
            .fold(f32::INFINITY, f32::min);
        let max_bottom = group
            .iter()
            .map(|c| c.surface_bottom)
            .fold(f32::NEG_INFINITY, f32::max);
        if max_bottom <= viewport_top + 0.5 || min_top >= viewport_bottom - 0.5 {
            continue;
        }

        let Some(host) = group
            .iter()
            .copied()
            .filter(|c| c.surface_bottom > viewport_top && c.surface_top < viewport_bottom)
            .max_by(|a, b| {
                let overlap_a = (a.surface_bottom.min(viewport_bottom)
                    - a.surface_top.max(viewport_top))
                .max(0.0);
                let overlap_b = (b.surface_bottom.min(viewport_bottom)
                    - b.surface_top.max(viewport_top))
                .max(0.0);
                overlap_a.total_cmp(&overlap_b)
            })
        else {
            continue;
        };

        let host_width = host.host_right - host.host_left;
        let table_width = host.table_width;
        if table_width <= host_width + 1.0 {
            continue;
        }

        let track_bottom = max_bottom.min(viewport_bottom);
        let visible_height = track_bottom - min_top.max(viewport_top);
        if visible_height < 12.0 {
            continue;
        }
        let max_scroll_x = (table_width - host_width).max(1.0);
        let min_thumb = HSCROLL_MIN_THUMB_WIDTH_PX.min(host_width);
        let thumb_width = (host_width * host_width / table_width).clamp(min_thumb, host_width);
        let offset_x = offset_x_for(entity_id);
        let progress = (-offset_x / max_scroll_x).clamp(0.0, 1.0);
        let thumb_left = host.host_left + (host_width - thumb_width) * progress;

        indicators.push(HorizontalScrollIndicatorGeometry {
            table_entity_id: entity_id,
            track_left: host.host_left,
            track_width: host_width,
            track_bottom,
            thumb_left,
            thumb_width,
        });
    }

    indicators
}

pub(super) fn group_valid_chunks<'a>(
    chunks: &'a [TableChunkSurfaceMetrics],
    predicate: impl Fn(&TableChunkSurfaceMetrics) -> bool,
) -> Vec<(EntityId, Vec<&'a TableChunkSurfaceMetrics>)> {
    let mut groups: Vec<(EntityId, Vec<&'a TableChunkSurfaceMetrics>)> = Vec::new();
    for chunk in chunks {
        if chunk.surface_bottom <= chunk.surface_top
            || chunk.host_right <= chunk.host_left + 1.0
            || !predicate(chunk)
        {
            continue;
        }
        if let Some((_, list)) = groups.iter_mut().find(|(id, _)| *id == chunk.entity_id) {
            list.push(chunk);
        } else {
            groups.push((chunk.entity_id, vec![chunk]));
        }
    }
    groups
}
