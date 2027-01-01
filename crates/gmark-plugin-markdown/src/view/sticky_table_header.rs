// @author kongweiguang

//! Markdown table sticky header and viewport-relative horizontal scroll indicator bar.
//!
//! Design highlights:
//! - The sticky header is a zero-latency `canvas` overlay mounted after `gpui::list`, directly consuming this frame's prepainted
//!   `SharedTableFrameState` and `list_state.viewport_bounds()`;
//! - Never re-mount real `Entity<Block>` header cells (`gpui::list` has 600px overdraw);
//!   render a read-only mirror based on `TableData.header` instead;
//! - Navigation, cursor reveal, and `boundary_row80` jump protection share the same [`TableHeaderOcclusion`] contract.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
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
    InlineTextStyle, ReadonlyInlineRenderContext, SharedTableFrameState, TableChunkSurfaceMetrics,
    TableHeaderHeightCache, TableUiOverlayStore, render_readonly_inline_tree_runs_with_context,
};
use crate::markdown::table::layout::{TableHeaderHeightSignature, TableLayoutMetrics};
use crate::markdown::table::{
    TableColumnAlignment, TableColumnLayout, TableData, is_sticky_header_eligible,
};

use super::focus_modes::focus_row_opacity;

/// Currently active or predicted sticky-header occlusion info, shared by navigation/reveal/click protection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableHeaderOcclusion {
    pub table_entity_id: EntityId,
    /// Height actually occupied at the viewport top this frame (visible portion after push-up clipping).
    pub visible_height: f32,
    /// Full sticky-header height when not pushed up, used for predictive avoidance on cold jumps to body rows.
    pub full_height: f32,
}

/// The current frame's active sticky overlay state held by `MarkdownView`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ActiveStickyTableState {
    pub occlusion: Option<TableHeaderOcclusion>,
    pub overlay_bounds: Option<Bounds<Pixels>>,
}

/// Sticky-header cell click callback: `(table_entity_id, column_index, focus_for_edit, window, cx)`.
pub(super) type StickyHeaderClickHandler = Rc<dyn Fn(EntityId, usize, bool, &mut Window, &mut App)>;

/// Input parameters needed to render the sticky header and horizontal scroll indicator overlay.
/// The row-entity mapping reuses render row keys directly; the canvas only clones the finally selected table entity.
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
    /// Sticky-header cell click callback: `(table_entity_id, column_index, focus_for_edit, window, cx)`.
    pub(super) on_header_click: StickyHeaderClickHandler,
}

/// Zero-latency sticky header and horizontal scroll indicator `canvas` overlay mounted after `gpui::list`.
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

            // Read the shared horizontal scroll offset once per table entity, avoiding repeated global-store access across slices.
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

const SHADOW_BLEED_PX: f32 = 10.0;
const HSCROLL_INDICATOR_HEIGHT_PX: f32 = 3.5;
const HSCROLL_INDICATOR_BOTTOM_INSET_PX: f32 = 5.0;
const HSCROLL_MIN_THUMB_WIDTH_PX: f32 = 24.0;

/// Sticky-header placement result computed within a single frame (pure pixel geometry, enabling GPUI-free unit tests).
#[derive(Debug, Clone, PartialEq)]
pub struct StickyHeaderPlacement {
    pub table_entity_id: EntityId,
    pub host_left: f32,
    pub host_width: f32,
    pub table_width: f32,
    pub content_width: f32,
    /// Natural sticky-header height (unclipped).
    pub header_height: f32,
    /// Sticky-header top-edge Y (smaller than `viewport_top` when pushed up).
    pub sticky_y: f32,
    /// Visible height occluding the viewport top (shrinks with remaining height during push-up).
    pub visible_height: f32,
    /// Clip rectangle `[host_left, host_right] × [viewport_top, viewport_top + visible_height]`.
    pub clip_top: f32,
    pub clip_bottom: f32,
}

/// Viewport-relative horizontal scroll indicator geometry (non-interactive, purely visual bar).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorizontalScrollIndicatorGeometry {
    pub table_entity_id: EntityId,
    pub track_left: f32,
    pub track_width: f32,
    pub track_bottom: f32,
    pub thumb_left: f32,
    pub thumb_width: f32,
}

/// Compute this frame's placement geometry for the table that should show a sticky header.
///
/// Kept a pure function to support GPUI-free boundary unit tests: covering ordinary scroll-past, first-row-still-visible, small-table ignore, tall-header suppression,
/// explicit suppression (e.g. column-width drag/menu open), cold-jump continuation slices, and tail-segment push-up.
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

/// Compute viewport-relative scroll indicator geometry for all horizontally overflowing tables in the current viewport, deduplicated by `entity_id`.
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

#[derive(Clone, Copy)]
struct StickyHeaderRenderConfig<'a> {
    show_table_headers: bool,
    is_read_only: bool,
    focus_mode: bool,
    active_entity_id: Option<EntityId>,
    suppressed_table: Option<EntityId>,
    theme: &'a Theme,
    on_header_click: &'a StickyHeaderClickHandler,
}

struct StickyHeaderPrepareInput<'a> {
    valid_chunks: &'a [TableChunkSurfaceMetrics],
    viewport_top: f32,
    viewport_bottom: f32,
    entities: &'a HashMap<u64, Entity<Block>>,
    offset_x_by_entity: &'a HashMap<EntityId, f32>,
    config: StickyHeaderRenderConfig<'a>,
}

/// Select the single candidate by viewport geometry first, then measure and prepaint it, avoiding discarded candidates leaving hit regions behind.
fn prepare_sticky_header(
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

/// Take entities only from the current candidate table's row-key mapping, compatible with both entity keys and virtual record keys.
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

/// Build the read-only sticky-header mirror element: the outer opaque background prevents translucent themes and focus mode from leaking body rows through.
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

/// Pixel-allocation algorithm kept exactly consistent with `blocks::render::table_rows::column_pixel_widths`.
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

#[cfg(test)]
#[path = "../../tests/unit/view/sticky_table_header_tests.rs"]
mod tests;
