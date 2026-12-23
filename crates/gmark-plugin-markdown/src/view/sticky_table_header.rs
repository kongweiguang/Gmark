// @author kongweiguang

//! Markdown 表格吸顶表头（Sticky Table Header）与视口相对横向滚动指示条。
//!
//! 设计要点：
//! - 吸顶表头是挂载在 `gpui::list` 之后的零延迟 `canvas` 浮层，直接消费当前帧 prepaint 完成的
//!   `SharedTableFrameState` 与 `list_state.viewport_bounds()`；
//! - 绝不重复挂载真实 `Entity<Block>` 表头单元格（`gpui::list` 存在 600px overdraw），
//!   而是基于 `TableData.header` 渲染只读镜像；
//! - 导航、光标揭示与 `boundary_row80` 跳转保护共享同一个 [`TableHeaderOcclusion`] 契约。

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, Theme};
use gpui::{
    AnyElement, App, Bounds, BoxShadow, ContentMask, Corners, Entity, EntityId, ListState, Pixels,
    Styled, Window, canvas, fill, point, prelude::*, px, size,
};

use crate::blocks::Block;
use crate::blocks::render::{SharedTableFrameState, TableChunkSurfaceMetrics, TableUiOverlayStore};

mod geometry;
mod mirror;

#[cfg(test)]
use geometry::compute_sticky_table_placement;
use geometry::{HSCROLL_INDICATOR_BOTTOM_INSET_PX, HSCROLL_INDICATOR_HEIGHT_PX, SHADOW_BLEED_PX};
use geometry::{HorizontalScrollIndicatorGeometry, compute_horizontal_scroll_indicator};
use mirror::{StickyHeaderPrepareInput, StickyHeaderRenderConfig, prepare_sticky_header};

/// 当前活跃或预测的吸顶表头遮挡信息，供导航/揭示/点击保护共用。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableHeaderOcclusion {
    pub table_entity_id: EntityId,
    /// 当前帧在视口顶部实际占用的高度（含 push-up 裁剪后的可见部分）。
    pub visible_height: f32,
    /// 完整未推起时的吸顶表头高度，用于冷跳转至表体行时的预测避让。
    pub full_height: f32,
}

/// `MarkdownView` 持有的当前帧活跃吸顶浮层状态。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ActiveStickyTableState {
    pub occlusion: Option<TableHeaderOcclusion>,
    pub overlay_bounds: Option<Bounds<Pixels>>,
}

/// 点击吸顶表头单元格回调：`(table_entity_id, column_index, focus_for_edit, window, cx)`。
pub(super) type StickyHeaderClickHandler = Rc<dyn Fn(EntityId, usize, bool, &mut Window, &mut App)>;

/// 渲染吸顶表头与横向滚动指示条浮层所需的输入参数。
/// 行实体映射直接复用渲染行键，canvas 只克隆最终获选的表格实体。
pub(super) struct StickyTableOverlayArgs {
    pub(super) list_state: ListState,
    pub(super) table_frame_state: SharedTableFrameState,
    pub(super) entities: Rc<HashMap<u64, Entity<Block>>>,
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

/// 挂载在 `gpui::list` 之后的零延迟吸顶表头与横向滚动指示条 `canvas` 浮层。
pub(super) fn render_sticky_table_header_and_hscroll_overlay(
    args: StickyTableOverlayArgs,
) -> AnyElement {
    let list_state = args.list_state;
    let table_frame_state = args.table_frame_state;
    let entities = args.entities;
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
        shadow_opacity: f32,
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

            let painted_range = list_state.rendered_range();
            let valid_chunks: Vec<TableChunkSurfaceMetrics> = table_frame_state
                .borrow()
                .surfaces
                .iter()
                .filter(|chunk| {
                    chunk
                        .row_index
                        .is_some_and(|row_index| painted_range.contains(&row_index))
                        && chunk.surface_bottom > chunk.surface_top
                        && chunk.host_right > chunk.host_left + 1.0
                })
                .cloned()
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

            let prepared_header = if sticky_enabled {
                prepare_sticky_header(
                    StickyHeaderPrepareInput {
                        valid_chunks: &valid_chunks,
                        viewport_top,
                        viewport_bottom,
                        entities: &entities,
                        offset_x_by_entity: &offset_x_by_entity,
                        config: StickyHeaderRenderConfig {
                            show_table_headers,
                            is_read_only,
                            focus_mode,
                            active_entity_id,
                            suppressed_table,
                            theme: &theme,
                            on_header_click: &on_header_click,
                        },
                    },
                    window,
                    cx,
                )
            } else {
                None
            };
            let indicator_clearance =
                HSCROLL_INDICATOR_HEIGHT_PX + HSCROLL_INDICATOR_BOTTOM_INSET_PX + 8.0;
            let indicators = compute_horizontal_scroll_indicator(
                &valid_chunks,
                viewport_top,
                viewport_bottom,
                |entity_id| offset_x_by_entity.get(&entity_id).copied().unwrap_or(0.0),
            )
            .into_iter()
            .filter(|indicator| {
                let Some((placement, _, table_bottom)) =
                    prepared_header.as_ref().filter(|(placement, _, _)| {
                        placement.table_entity_id == indicator.table_entity_id
                    })
                else {
                    return true;
                };
                if *table_bottom > viewport_bottom || *table_bottom <= viewport_top {
                    return true;
                }
                let remaining_below_header =
                    (table_bottom.min(viewport_bottom) - placement.clip_bottom).max(0.0);
                remaining_below_header >= indicator_clearance
            })
            .collect();

            if let Some((placement, element, table_bottom)) = prepared_header {
                let header_mask = ContentMask {
                    bounds: Bounds::from_corners(
                        point(px(placement.host_left), px(placement.clip_top)),
                        point(
                            px(placement.host_left + placement.host_width),
                            px(placement.clip_bottom),
                        ),
                    ),
                };
                let shadow_bottom = (placement.clip_bottom + SHADOW_BLEED_PX)
                    .min(table_bottom)
                    .min(viewport_bottom);
                let shadow_mask = ContentMask {
                    bounds: Bounds::from_corners(
                        point(px(placement.host_left), px(placement.clip_top)),
                        point(
                            px(placement.host_left + placement.host_width),
                            px(shadow_bottom),
                        ),
                    ),
                };
                let remaining_push = (table_bottom - viewport_top).max(0.0);
                let shadow_opacity = if remaining_push <= 1.0 || placement.visible_height <= 1.0 {
                    0.0
                } else if remaining_push < placement.header_height {
                    (remaining_push / placement.header_height).clamp(0.0, 1.0)
                } else {
                    1.0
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
                        shadow_opacity,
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
                if !visual_prefs.high_contrast && sticky.shadow_opacity > 0.0 {
                    let editor_material = theme
                        .colors
                        .workbench
                        .material(SurfaceKind::Editor, visual_prefs);
                    let shadow = BoxShadow {
                        color: editor_material.shadow.opacity(sticky.shadow_opacity),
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

#[cfg(test)]
#[path = "../../tests/unit/view/sticky_table_header_tests.rs"]
mod tests;
