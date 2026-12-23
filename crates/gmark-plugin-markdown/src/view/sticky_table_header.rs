// @author kongweiguang

//! Markdown 表格吸顶表头（Sticky Table Header）与视口相对横向滚动指示条。
//!
//! 设计要点：
//! - 吸顶表头是挂载在 `gpui::list` 之后的零延迟 `canvas` 浮层，直接消费当前帧 prepaint 完成的
//!   `FrameTableSurfaceCollector` 与 `list_state.viewport_bounds()`；
//! - 绝不重复挂载真实 `Entity<Block>` 表头单元格（`gpui::list` 存在 600px overdraw），
//!   而是基于 `TableData.header` 渲染只读镜像；
//! - 导航、光标揭示与 `boundary_row80` 跳转保护共享同一个 [`TableHeaderOcclusion`] 契约。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, Theme};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, BoxShadow, ContentMask, Corners, Entity, EntityId,
    FontWeight, ListState, MouseButton, Pixels, Styled, Window, canvas, div, fill, point,
    prelude::*, px, size,
};

use crate::blocks::Block;
use crate::blocks::render::{
    FrameTableSurfaceCollector, InlineTextStyle, TableChunkSurfaceMetrics, TableHeaderHeightCache,
    TableUiOverlayStore, render_readonly_inline_tree_runs,
};
use crate::markdown::table::{TableColumnAlignment, TableColumnLayout, TableData};

use super::focus_modes::focus_row_opacity;

const TALL_HEADER_VIEWPORT_RATIO: f32 = 0.40;
const SHADOW_BLEED_PX: f32 = 10.0;
const HSCROLL_INDICATOR_HEIGHT_PX: f32 = 3.5;
const HSCROLL_INDICATOR_BOTTOM_INSET_PX: f32 = 5.0;
const HSCROLL_MIN_THUMB_WIDTH_PX: f32 = 24.0;
const HEADER_HEIGHT_CACHE_CAP: usize = 64;

thread_local! {
    /// 进程本地吸顶表头自然高度缓存（仅在列宽/内容代次/字体缩放签名变化时失效）。
    static HEADER_HEIGHT_CACHE: RefCell<HashMap<EntityId, TableHeaderHeightCache>> =
        RefCell::new(HashMap::new());
}

/// 当前活跃或预测的吸顶表头遮挡信息，供导航/揭示/点击保护共用。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableHeaderOcclusion {
    pub table_entity_id: EntityId,
    /// 当前帧在视口顶部实际占用的高度（含 push-up 裁剪后的可见部分）。
    pub visible_height: f32,
    /// 完整未推起时的吸顶表头高度，用于冷跳转至表体行时的预测避让。
    pub full_height: f32,
}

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

/// `MarkdownView` 持有的当前帧活跃吸顶浮层状态。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ActiveStickyTableState {
    pub occlusion: Option<TableHeaderOcclusion>,
    pub overlay_bounds: Option<Bounds<Pixels>>,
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

/// 点击吸顶表头单元格回调：`(table_entity_id, column_index, focus_for_edit, window, cx)`。
pub(super) type StickyHeaderClickHandler = Rc<dyn Fn(EntityId, usize, bool, &mut Window, &mut App)>;

/// 渲染吸顶表头与视口相对横向滚动指示条浮层所需的输入参数。
pub(super) struct StickyTableOverlayArgs<'a> {
    pub(super) list_state: ListState,
    pub(super) frame_surfaces: FrameTableSurfaceCollector,
    pub(super) entities: &'a HashMap<EntityId, Entity<Block>>,
    pub(super) sticky_enabled: bool,
    pub(super) show_table_headers: bool,
    pub(super) is_read_only: bool,
    pub(super) focus_mode: bool,
    pub(super) active_entity_id: Option<EntityId>,
    pub(super) suppressed_table: Option<EntityId>,
    pub(super) active_sticky_state: Rc<Cell<ActiveStickyTableState>>,
    pub(super) theme: Arc<Theme>,
    pub(super) visual_prefs: ResolvedVisualPreferences,
    /// 点击吸顶表头单元格回调：`(table_entity_id, column_index, focus_for_edit, window, cx)`。
    pub(super) on_header_click: StickyHeaderClickHandler,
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
    if !sticky_enabled || !header_height.is_finite() || header_height <= 0.0 {
        return None;
    }
    let viewport_h = (viewport_bottom - viewport_top).max(0.0);
    if viewport_h <= 1.0 || header_height > viewport_h * TALL_HEADER_VIEWPORT_RATIO {
        return None;
    }

    let groups = group_valid_chunks(chunks, |c| {
        c.body_row_count >= 2 && Some(c.entity_id) != suppressed_table
    });

    let mut best: Option<(f32, StickyHeaderPlacement)> = None;
    for (entity_id, group) in groups {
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

/// 挂载在 `gpui::list` 之后的零延迟吸顶表头与横向滚动指示条 `canvas` 浮层。
pub(super) fn render_sticky_table_header_and_hscroll_overlay(
    args: StickyTableOverlayArgs<'_>,
) -> AnyElement {
    let list_state = args.list_state;
    let frame_surfaces = args.frame_surfaces;
    let entities = args.entities.clone();
    let sticky_enabled = args.sticky_enabled;
    let show_table_headers = args.show_table_headers;
    let is_read_only = args.is_read_only;
    let focus_mode = args.focus_mode;
    let active_entity_id = args.active_entity_id;
    let suppressed_table = args.suppressed_table;
    let active_sticky_state = args.active_sticky_state;
    let theme = args.theme;
    let visual_prefs = args.visual_prefs;
    let on_header_click = args.on_header_click;

    struct PaintState {
        header: Option<PrepaintedStickyHeader>,
        indicators: Vec<HorizontalScrollIndicatorGeometry>,
        viewport_mask: ContentMask<Pixels>,
        theme: Arc<Theme>,
        visual_prefs: ResolvedVisualPreferences,
    }

    struct PrepaintedStickyHeader {
        element: AnyElement,
        header_mask: ContentMask<Pixels>,
        shadow_mask: ContentMask<Pixels>,
    }

    canvas(
        move |_bounds, window, cx| {
            let viewport = list_state.viewport_bounds();
            let viewport_top = f32::from(viewport.top());
            let viewport_bottom = f32::from(viewport.bottom());
            let viewport_mask = ContentMask { bounds: viewport };

            if viewport.size.height <= px(1.0) || viewport.size.width <= px(1.0) {
                active_sticky_state.set(ActiveStickyTableState::default());
                return PaintState {
                    header: None,
                    indicators: Vec::new(),
                    viewport_mask,
                    theme: Arc::clone(&theme),
                    visual_prefs,
                };
            }

            let raw_chunks = frame_surfaces.borrow().clone();
            let valid_chunks: Vec<TableChunkSurfaceMetrics> = raw_chunks
                .into_iter()
                .filter(|c| {
                    entities.contains_key(&c.entity_id)
                        && c.surface_bottom > c.surface_top
                        && c.host_right > c.host_left + 1.0
                })
                .collect();

            if valid_chunks.is_empty() {
                active_sticky_state.set(ActiveStickyTableState::default());
                return PaintState {
                    header: None,
                    indicators: Vec::new(),
                    viewport_mask,
                    theme: Arc::clone(&theme),
                    visual_prefs,
                };
            }

            // 按表实体读取一次共享水平滚动偏移，避免多切片重复访问全局存储。
            let mut offset_x_by_entity: HashMap<EntityId, f32> = HashMap::new();
            for chunk in &valid_chunks {
                offset_x_by_entity
                    .entry(chunk.entity_id)
                    .or_insert_with(|| {
                        f32::from(
                            TableUiOverlayStore::horizontal_scroll_handle_for_entity(
                                chunk.entity_id,
                                cx,
                            )
                            .offset()
                            .x,
                        )
                    });
            }

            let indicators = compute_horizontal_scroll_indicator(
                &valid_chunks,
                viewport_top,
                viewport_bottom,
                |entity_id| offset_x_by_entity.get(&entity_id).copied().unwrap_or(0.0),
            );

            let prepainted_header = if sticky_enabled {
                prepare_sticky_header(
                    &valid_chunks,
                    viewport_top,
                    viewport_bottom,
                    &entities,
                    &offset_x_by_entity,
                    StickyHeaderRenderConfig {
                        show_table_headers,
                        is_read_only,
                        focus_mode,
                        active_entity_id,
                        suppressed_table,
                        theme: &theme,
                        on_header_click: &on_header_click,
                    },
                    window,
                    cx,
                )
            } else {
                None
            };

            if let Some((placement, element)) = prepainted_header {
                let header_mask = ContentMask {
                    bounds: Bounds::from_corners(
                        point(px(placement.host_left), px(placement.clip_top)),
                        point(
                            px(placement.host_left + placement.host_width),
                            px(placement.clip_bottom),
                        ),
                    ),
                };
                let shadow_mask = ContentMask {
                    bounds: Bounds::from_corners(
                        point(px(placement.host_left), px(placement.clip_top)),
                        point(
                            px(placement.host_left + placement.host_width),
                            px((placement.clip_bottom + SHADOW_BLEED_PX).min(viewport_bottom)),
                        ),
                    ),
                };
                active_sticky_state.set(ActiveStickyTableState {
                    occlusion: Some(TableHeaderOcclusion {
                        table_entity_id: placement.table_entity_id,
                        visible_height: placement.visible_height,
                        full_height: placement.header_height,
                    }),
                    overlay_bounds: Some(header_mask.bounds),
                });
                PaintState {
                    header: Some(PrepaintedStickyHeader {
                        element,
                        header_mask,
                        shadow_mask,
                    }),
                    indicators,
                    viewport_mask,
                    theme: Arc::clone(&theme),
                    visual_prefs,
                }
            } else {
                active_sticky_state.set(ActiveStickyTableState::default());
                PaintState {
                    header: None,
                    indicators,
                    viewport_mask,
                    theme: Arc::clone(&theme),
                    visual_prefs,
                }
            }
        },
        move |_bounds, state: PaintState, window, cx| {
            let PaintState {
                header,
                indicators,
                viewport_mask,
                theme,
                visual_prefs,
            } = state;

            if let Some(mut sticky) = header {
                if !visual_prefs.high_contrast {
                    let editor_material = theme
                        .colors
                        .workbench
                        .material(SurfaceKind::Editor, visual_prefs);
                    let shadow = BoxShadow {
                        color: editor_material.shadow,
                        offset: point(px(0.0), px(3.0)),
                        blur_radius: px(8.0),
                        spread_radius: px(-2.0),
                        inset: false,
                    };
                    window.with_content_mask(Some(sticky.shadow_mask), |window| {
                        window.paint_drop_shadows(
                            sticky.header_mask.bounds,
                            Corners::default(),
                            &[shadow],
                        );
                    });
                }
                window.with_content_mask(Some(sticky.header_mask), |window| {
                    sticky.element.paint(window, cx);
                });
            }

            if !indicators.is_empty() {
                let thumb_color = theme.colors.scrollbar_thumb;
                let track_color = theme.colors.table_border.opacity(0.26);
                let radius = px(HSCROLL_INDICATOR_HEIGHT_PX / 2.0);
                window.with_content_mask(Some(viewport_mask), |window| {
                    for indicator in indicators {
                        let y = indicator.track_bottom - HSCROLL_INDICATOR_BOTTOM_INSET_PX;
                        let track_bounds = Bounds::new(
                            point(px(indicator.track_left), px(y)),
                            size(px(indicator.track_width), px(HSCROLL_INDICATOR_HEIGHT_PX)),
                        );
                        let thumb_bounds = Bounds::new(
                            point(px(indicator.thumb_left), px(y)),
                            size(px(indicator.thumb_width), px(HSCROLL_INDICATOR_HEIGHT_PX)),
                        );
                        window.paint_quad(fill(track_bounds, track_color).corner_radii(radius));
                        window.paint_quad(fill(thumb_bounds, thumb_color).corner_radii(radius));
                    }
                });
            }
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

struct StickyHeaderRenderConfig<'a> {
    show_table_headers: bool,
    is_read_only: bool,
    focus_mode: bool,
    active_entity_id: Option<EntityId>,
    suppressed_table: Option<EntityId>,
    theme: &'a Theme,
    on_header_click: &'a StickyHeaderClickHandler,
}

/// 选出当前帧应吸顶的表格并完成镜像元素布局与 `prepaint_at`。
#[allow(clippy::too_many_arguments)]
fn prepare_sticky_header(
    valid_chunks: &[TableChunkSurfaceMetrics],
    viewport_top: f32,
    viewport_bottom: f32,
    entities: &HashMap<EntityId, Entity<Block>>,
    offset_x_by_entity: &HashMap<EntityId, f32>,
    config: StickyHeaderRenderConfig<'_>,
    window: &mut gpui::Window,
    cx: &mut App,
) -> Option<(StickyHeaderPlacement, AnyElement)> {
    let groups = group_valid_chunks(valid_chunks, |c| {
        c.body_row_count >= 2 && Some(c.entity_id) != config.suppressed_table
    });

    let ms_typo = &config.theme.markdown_style.typography;
    let header_weight = if config.show_table_headers {
        ms_typo.table_header_weight.to_font_weight()
    } else {
        FontWeight::NORMAL
    };
    let scale_factor = window.scale_factor();

    let mut chosen: Option<(f32, StickyHeaderPlacement, AnyElement)> = None;

    for (entity_id, group) in groups {
        let first_chunk = group.iter().copied().find(|c| c.is_first);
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
        if chosen
            .as_ref()
            .is_some_and(|(best_min_top, _, _)| min_top <= *best_min_top)
        {
            continue;
        }

        let Some(host) = group
            .iter()
            .copied()
            .find(|c| c.surface_top <= viewport_top + 0.5 && c.surface_bottom > viewport_top + 0.5)
            .or_else(|| {
                group
                    .iter()
                    .copied()
                    .min_by(|a, b| a.surface_top.total_cmp(&b.surface_top))
            })
        else {
            continue;
        };

        let Some(table_entity) = entities.get(&entity_id) else {
            continue;
        };
        let (table_data, column_layout, semantic_generation) = {
            let block = table_entity.read(cx);
            let Some(table) = block.record.table.clone() else {
                continue;
            };
            (
                table,
                block.table_column_layout.clone(),
                block.table_semantic_generation,
            )
        };
        if table_data.header.is_empty() {
            continue;
        }

        let host_width = (host.host_right - host.host_left).max(0.0);
        if host_width <= 1.0 {
            continue;
        }
        let column_widths = resolved_column_pixel_widths(
            column_layout.as_ref(),
            table_data.header.len(),
            host.content_width,
        );
        let signature = header_layout_signature(
            &column_widths,
            semantic_generation,
            config.show_table_headers,
            ms_typo.text_size,
            header_weight,
            scale_factor,
        );

        let raw_offset_x = offset_x_by_entity.get(&entity_id).copied().unwrap_or(0.0);
        let max_scroll_x = (host.table_width - host_width).max(0.0);
        let clamped_offset_x = raw_offset_x.clamp(-max_scroll_x, 0.0);

        let cached_height = first_chunk
            .and_then(|c| c.header_height)
            .filter(|h| h.is_finite() && *h > 0.0)
            .or_else(|| cached_header_height(entity_id, signature));

        // 若首段已被虚拟列表裁出或签名变更，则立即构建镜像并做一次 Root 测量以获得精确高度。
        let mut built_header: Option<AnyElement> = None;
        let mut header_height = match cached_height {
            Some(h) => {
                store_header_height(entity_id, signature, h);
                h
            }
            None => {
                let mut el = build_sticky_header_mirror(
                    entity_id,
                    &table_data,
                    &column_widths,
                    host_width,
                    host.table_width,
                    clamped_offset_x,
                    None,
                    &config,
                    cx,
                );
                let measured = el.layout_as_root(
                    size(
                        AvailableSpace::Definite(px(host_width)),
                        AvailableSpace::MinContent,
                    ),
                    window,
                    cx,
                );
                let h = f32::from(measured.height);
                if !h.is_finite() || h <= 0.0 {
                    continue;
                }
                store_header_height(entity_id, signature, h);
                built_header = Some(el);
                h
            }
        };

        let Some(mut placement) = compute_sticky_table_placement(
            &group.iter().copied().cloned().collect::<Vec<_>>(),
            viewport_top,
            viewport_bottom,
            header_height,
            true,
            config.suppressed_table,
        ) else {
            continue;
        };

        let mut header_el = match built_header {
            Some(el) => el,
            None => {
                let mut el = build_sticky_header_mirror(
                    entity_id,
                    &table_data,
                    &column_widths,
                    host_width,
                    host.table_width,
                    clamped_offset_x,
                    Some(header_height),
                    &config,
                    cx,
                );
                let measured = el.layout_as_root(
                    size(
                        AvailableSpace::Definite(px(host_width)),
                        AvailableSpace::MinContent,
                    ),
                    window,
                    cx,
                );
                let measured_h = f32::from(measured.height);
                if measured_h.is_finite()
                    && measured_h > 0.0
                    && (measured_h - header_height).abs() > 0.5
                {
                    header_height = measured_h;
                    store_header_height(entity_id, signature, header_height);
                    let Some(recomputed) = compute_sticky_table_placement(
                        &group.iter().copied().cloned().collect::<Vec<_>>(),
                        viewport_top,
                        viewport_bottom,
                        header_height,
                        true,
                        config.suppressed_table,
                    ) else {
                        continue;
                    };
                    placement = recomputed;
                }
                el
            }
        };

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

        chosen = Some((min_top, placement, header_el));
    }

    chosen.map(|(_, placement, element)| (placement, element))
}

/// 构建只读吸顶表头镜像元素：外层不透明底色防止半透明主题与专注模式透出表体行。
#[allow(clippy::too_many_arguments)]
fn build_sticky_header_mirror(
    table_entity_id: EntityId,
    table_data: &TableData,
    column_widths: &[f32],
    host_width: f32,
    table_width: f32,
    scroll_x: f32,
    fixed_height: Option<f32>,
    config: &StickyHeaderRenderConfig<'_>,
    cx: &App,
) -> AnyElement {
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

        let mut text_runs = div()
            .w_full()
            .min_w(px(0.0))
            .child(render_readonly_inline_tree_runs(
                cell_tree,
                align,
                inline_style,
                theme,
                cx,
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
        .border_b(px(border_w.max(1.0)))
        .border_color(c.table_border)
        .bg(cell_bg_opaque)
        .children(cells);

    let mut outer = div()
        .id(gpui::ElementId::Name(
            format!("sticky-table-header-{}", table_entity_id.as_u64()).into(),
        ))
        .debug_selector(|| "sticky-table-header".to_owned())
        .relative()
        .w(px(host_width))
        .overflow_hidden()
        .bg(wb.editor_surface)
        .block_mouse_except_scroll();
    if let Some(height) = fixed_height {
        outer = outer.h(px(height));
    }
    outer.child(inner_row).into_any_element()
}

fn group_valid_chunks<'a>(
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

/// 与 `blocks::render::table_rows::column_pixel_widths` 保持完全一致的像素分配算法。
fn resolved_column_pixel_widths(
    column_layout: Option<&TableColumnLayout>,
    column_count: usize,
    content_width: f32,
) -> Vec<f32> {
    let count = column_count.max(1);
    let safe_total = content_width.max(count as f32);
    let fallback_fraction = 1.0 / count as f32;
    let mut widths = Vec::with_capacity(count);
    let mut used = 0.0_f32;
    for col in 0..count {
        let width = if col + 1 == count {
            (safe_total - used).max(1.0)
        } else {
            let fraction = column_layout
                .filter(|layout| layout.fractions().len() == count)
                .map_or(fallback_fraction, |layout| layout.fraction(col));
            let w = (safe_total * fraction).max(1.0);
            used += w;
            w
        };
        widths.push(width);
    }
    widths
}

fn header_layout_signature(
    column_widths: &[f32],
    content_epoch: u64,
    show_table_headers: bool,
    text_size: f32,
    header_weight: FontWeight,
    scale_factor: f32,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    for w in column_widths {
        w.to_bits().hash(&mut hasher);
    }
    content_epoch.hash(&mut hasher);
    show_table_headers.hash(&mut hasher);
    text_size.to_bits().hash(&mut hasher);
    header_weight.0.to_bits().hash(&mut hasher);
    scale_factor.to_bits().hash(&mut hasher);
    hasher.finish()
}

fn cached_header_height(entity_id: EntityId, signature: u64) -> Option<f32> {
    HEADER_HEIGHT_CACHE.with(|cache| {
        cache
            .borrow()
            .get(&entity_id)
            .filter(|entry| entry.layout_signature == signature)
            .map(|entry| entry.height_px)
    })
}

fn store_header_height(entity_id: EntityId, signature: u64, height_px: f32) {
    HEADER_HEIGHT_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if map.len() >= HEADER_HEIGHT_CACHE_CAP && !map.contains_key(&entity_id) {
            map.clear();
        }
        map.insert(
            entity_id,
            TableHeaderHeightCache {
                layout_signature: signature,
                height_px,
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn test_entity_id(id: u64) -> EntityId {
        EntityId::from(id)
    }

    fn make_chunk(
        entity_id: u64,
        top: f32,
        bottom: f32,
        is_first: bool,
        is_last: bool,
        body_row_count: usize,
    ) -> TableChunkSurfaceMetrics {
        TableChunkSurfaceMetrics {
            entity_id: test_entity_id(entity_id),
            record_id: Uuid::from_u128(entity_id as u128),
            chunk_key: if is_first { 0 } else { 32 },
            row_index: Some(0),
            surface_top: top,
            surface_bottom: bottom,
            header_top: is_first.then_some(top + 14.0),
            header_height: is_first.then_some(40.0),
            host_left: 100.0,
            host_right: 600.0,
            table_width: 500.0,
            content_width: 498.0,
            is_first,
            is_last,
            body_row_count,
        }
    }

    #[test]
    fn sticky_header_shows_at_viewport_top_when_scrolled() {
        let chunks = [make_chunk(1, 0.0, 500.0, true, true, 10)];
        let placement =
            compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).unwrap();
        assert_eq!(placement.table_entity_id, test_entity_id(1));
        assert!((placement.sticky_y - 120.0).abs() < 1e-3);
        assert!((placement.visible_height - 40.0).abs() < 1e-3);
        assert!((placement.clip_top - 120.0).abs() < 1e-3);
        assert!((placement.clip_bottom - 160.0).abs() < 1e-3);
        assert!((placement.host_left - 100.0).abs() < 1e-3);
        assert!((placement.host_width - 500.0).abs() < 1e-3);
    }

    #[test]
    fn sticky_header_hidden_when_real_header_still_visible() {
        let chunks = [make_chunk(1, 150.0, 650.0, true, true, 10)];
        assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).is_none());
    }

    #[test]
    fn sticky_header_hidden_for_small_table() {
        let chunks = [make_chunk(1, 0.0, 500.0, true, true, 1)];
        assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).is_none());
    }

    #[test]
    fn sticky_header_hidden_when_disabled() {
        let chunks = [make_chunk(1, 0.0, 500.0, true, true, 10)];
        assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, false, None).is_none());
    }

    #[test]
    fn sticky_header_suppressed_when_taller_than_40_percent_viewport() {
        let chunks = [make_chunk(1, 0.0, 900.0, true, true, 10)];
        // viewport height = 200, 40% = 80 -> 81px header must suppress
        assert!(compute_sticky_table_placement(&chunks, 100.0, 300.0, 81.0, true, None).is_none());
        // exact 40% is still permitted
        assert!(compute_sticky_table_placement(&chunks, 100.0, 300.0, 80.0, true, None).is_some());
    }

    #[test]
    fn sticky_header_hidden_when_table_is_explicitly_suppressed() {
        let chunks = [make_chunk(7, 0.0, 500.0, true, true, 10)];
        assert!(
            compute_sticky_table_placement(
                &chunks,
                120.0,
                720.0,
                40.0,
                true,
                Some(test_entity_id(7))
            )
            .is_none()
        );
    }

    #[test]
    fn sticky_header_activates_on_cold_continuation_slice() {
        let chunks = [make_chunk(2, 80.0, 620.0, false, false, 120)];
        let placement =
            compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).unwrap();
        assert_eq!(placement.table_entity_id, test_entity_id(2));
        assert!((placement.sticky_y - 120.0).abs() < 1e-3);
        assert!((placement.visible_height - 40.0).abs() < 1e-3);
    }

    #[test]
    fn sticky_header_pushes_up_at_last_slice_bottom() {
        let chunks = [make_chunk(3, 0.0, 145.0, false, true, 120)];
        let placement =
            compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).unwrap();
        assert!((placement.sticky_y - 105.0).abs() < 1e-3);
        assert!((placement.visible_height - 25.0).abs() < 1e-3);
        assert!((placement.clip_top - 120.0).abs() < 1e-3);
        assert!((placement.clip_bottom - 145.0).abs() < 1e-3);
    }

    #[test]
    fn sticky_header_hidden_when_table_scrolled_completely_above_viewport() {
        let chunks = [make_chunk(4, -500.0, 120.0, true, true, 10)];
        assert!(compute_sticky_table_placement(&chunks, 120.0, 720.0, 40.0, true, None).is_none());
    }

    #[test]
    fn sticky_header_picks_table_straddling_viewport_among_consecutive_tables() {
        let chunks = [
            make_chunk(10, -400.0, 100.0, true, true, 10),
            make_chunk(11, 105.0, 500.0, true, true, 10),
            make_chunk(12, 520.0, 900.0, true, true, 10),
        ];
        let placement =
            compute_sticky_table_placement(&chunks, 150.0, 750.0, 40.0, true, None).unwrap();
        assert_eq!(placement.table_entity_id, test_entity_id(11));
        assert!((placement.sticky_y - 150.0).abs() < 1e-3);
    }

    #[test]
    fn horizontal_scroll_indicator_omits_non_overflowing_table() {
        let chunks = [make_chunk(1, 0.0, 400.0, true, true, 10)];
        let indicators = compute_horizontal_scroll_indicator(&chunks, 0.0, 600.0, |_| 0.0);
        assert!(indicators.is_empty());
    }

    #[test]
    fn horizontal_scroll_indicator_tracks_start_mid_end_and_deduplicates_slices() {
        let mut c1 = make_chunk(5, 0.0, 300.0, true, false, 100);
        c1.table_width = 1000.0;
        let mut c2 = make_chunk(5, 300.0, 700.0, false, true, 100);
        c2.table_width = 1000.0;
        let chunks = [c1, c2];

        // host_width = 500, table_width = 1000 -> thumb_width = 250, max_scroll_x = 500
        let at_start = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| 0.0);
        assert_eq!(at_start.len(), 1);
        assert!((at_start[0].track_left - 100.0).abs() < 1e-3);
        assert!((at_start[0].track_width - 500.0).abs() < 1e-3);
        assert!((at_start[0].track_bottom - 600.0).abs() < 1e-3);
        assert!((at_start[0].thumb_width - 250.0).abs() < 1e-3);
        assert!((at_start[0].thumb_left - 100.0).abs() < 1e-3);

        let at_mid = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| -250.0);
        assert_eq!(at_mid.len(), 1);
        assert!((at_mid[0].thumb_left - 225.0).abs() < 1e-3);

        let at_end = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| -500.0);
        assert_eq!(at_end.len(), 1);
        assert!((at_end[0].thumb_left - 350.0).abs() < 1e-3);

        // clamped beyond bounds
        let overscrolled = compute_horizontal_scroll_indicator(&chunks, 100.0, 600.0, |_| -999.0);
        assert_eq!(overscrolled.len(), 1);
        assert!((overscrolled[0].thumb_left - 350.0).abs() < 1e-3);
    }
}
