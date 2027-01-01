// @author kongweiguang

//! 2.2 Virtual row element construction: create GPUI elements only for currently rendered rows; grouped/table/code slices share the same stable `Block` entity.
//!
//! Design constraints:
//! - This module neither reads the whole tree nor computes spacing; all spacing, group slicing, and stable identities come from the `virtual_rows` plan;
//! - Giant Callouts / footnotes apply rounded corners, vertical padding, and outer borders only to first/last segments per `GroupPart`, with seamless joints;
//! - Table/code slices reuse the original entity via `Block::render_virtual_slice` — selection, IME, focus, table cells, and resource state are never rebuilt;
//! - Content-column width and heading gutter keep the original `max_width` / `rendered_content_inset` constraints; virtualization never changes the body alignment anchor.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gmark_ui::theme::{Theme, ThemeDimensions};
use gpui::{AnyElement, App, Bounds, Entity, IntoElement, Styled, Window, div, prelude::*, px};

use crate::blocks::render::{SharedTableFrameState, SliceEdges, VirtualBlockSlice};
use crate::blocks::{Block, BlockKind, CalloutVariant};

use super::focus_modes::focus_row_opacity;
use super::virtual_rows::{
    GroupPart, RowBlockEntry, RowBlockSlice, RowBody, RowCalloutItem, VirtualRow,
};

/// Estimated placeholder height (px) for unmaterialized rows, consistent with the uniform row-height hint of `RenderedVirtualState::new`.
pub(super) const VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX: f32 = 32.0;

/// Single-frame virtual-row rendering context; all immutable snapshots, safely reusable per row by the list closure.
pub(super) struct VirtualRowRenderContext {
    pub(super) theme: Arc<Theme>,
    pub(super) max_width: Option<f32>,
    pub(super) focus_mode: bool,
    pub(super) active_entity_id: Option<u64>,
    pub(super) toolbar_viewport: Option<Bounds<gpui::Pixels>>,
    /// The current pane's real view; used as the block typesetting cache key, preventing wrong geometry reuse across panes/mode switches.
    pub(super) layout_view: crate::render::layout_cache::LayoutView,
    pub(super) entities: Rc<HashMap<u64, Entity<Block>>>,
    /// Registry of table fragments rendered this frame (isolated per block-entity identity); used to clean stale row-probe geometry at frame start.
    pub(super) active_table_chunks: Rc<RefCell<HashMap<gpui::EntityId, HashSet<usize>>>>,
    /// Viewport width hint (px) before this frame's `List`, letting tables resolve width budgets without lag on first-frame/zoom frames.
    pub(super) pane_width_hint: Rc<std::cell::Cell<Option<f32>>>,
    /// The current pane's table frame state; surface geometry and remeasure requests must never be shared across panes.
    pub(super) table_frame_state: SharedTableFrameState,
}

impl VirtualRowRenderContext {
    /// Register the table fragments actually rendered this frame; frame start uses this to clean offscreen stale row geometry.
    fn register_table_chunk(&self, entity_id: gpui::EntityId, chunk_key: usize) {
        self.active_table_chunks
            .borrow_mut()
            .entry(entity_id)
            .or_default()
            .insert(chunk_key);
    }

    /// Inject the current outer content-column width and pane frame state into tables; nested indentation is uniformly deducted from block list/quote/group metadata.
    /// The list's `.px(px(40.0))` horizontal padding is already deducted in the budget, avoiding a second deduction in `table.rs`.
    fn attach_table_frame_context(&self, entity: &Entity<Block>, row_index: usize, cx: &mut App) {
        let content_budget = self.pane_width_hint.get().map(|pane_w| {
            let inner = (pane_w - 80.0).max(1.0);
            match self.max_width {
                Some(max_w) => inner.min(max_w),
                None => inner,
            }
        });
        let table_frame_state = Rc::clone(&self.table_frame_state);
        entity.update(cx, |block, _cx| {
            block.table_width_budget_hint = content_budget;
            block.table_frame_state = Some(table_frame_state);
            block.table_frame_row_index = Some(row_index);
        });
    }
}

/// Convert one lightweight row plan into a real GPUI element; entities are resolved and subtrees built only for rows the list actually renders.
pub(super) fn render_virtual_row(
    row_index: usize,
    row: &VirtualRow,
    context: &VirtualRowRenderContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = &context.theme;
    let dimensions = &theme.dimensions;
    let max_width = context.max_width;
    match &row.body {
        RowBody::Block { id, is_heading } => {
            let Some(entity) = context.entities.get(&id.entity_id).cloned() else {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            };
            if entity.read(cx).kind() == BlockKind::Table {
                context.register_table_chunk(entity.entity_id(), 0);
                context.attach_table_frame_context(&entity, row_index, cx);
            }
            ensure_toolbar_viewport(&entity, context, cx);
            let active = context.active_entity_id == Some(id.entity_id);
            let opacity = focus_row_opacity(context.focus_mode, active, *is_heading);
            wrap_content_column(entity.into_any_element(), max_width, opacity, row.top_gap)
        }
        RowBody::Callout {
            anchor: _,
            variant,
            part,
            items,
        } => {
            let (accent, background) =
                markdown_callout_colors(callout_variant_from_tag(*variant), theme);
            let mut children = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    RowCalloutItem::Block(entry) => {
                        if let Some(child) = render_entry(row_index, entry, context, window, cx) {
                            children.push(child);
                        }
                    }
                    RowCalloutItem::Footnote {
                        part,
                        top_gap,
                        blocks,
                        ..
                    } => {
                        let child_items: Vec<AnyElement> = blocks
                            .iter()
                            .filter_map(|entry| render_entry(row_index, entry, context, window, cx))
                            .collect();
                        if child_items.is_empty() {
                            continue;
                        }
                        children.push(
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .mt(px(*top_gap))
                                .child(footnote_surface(
                                    child_items,
                                    *part,
                                    theme,
                                    dimensions,
                                    false,
                                ))
                                .into_any_element(),
                        );
                    }
                }
            }
            if children.is_empty() {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            }
            let blocks = &theme.markdown_style.blocks;
            let padding_x = blocks.callout_padding_x + 2.0;
            let padding_y = blocks.callout_padding_y + 2.0;
            let radius = blocks.callout_radius.min(8.0);
            let surface = div()
                .debug_selector(|| "callout-surface".to_owned())
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(0.0))
                .px(px(padding_x))
                .when(part.is_first(), |surface| surface.pt(px(padding_y)))
                .when(part.is_last(), |surface| surface.pb(px(padding_y)))
                .border_l(px(1.0))
                .border_r(px(1.0))
                .when(part.is_first(), |surface| surface.border_t(px(1.0)))
                .when(part.is_last(), |surface| surface.border_b(px(1.0)))
                .border_color(accent.opacity(0.28))
                .when(part.is_first(), |surface| surface.rounded_t(px(radius)))
                .when(part.is_last(), |surface| surface.rounded_b(px(radius)))
                .bg(background)
                .children(children);
            let group_active = row.body.contains_entity(context.active_entity_id);
            let opacity = focus_row_opacity(context.focus_mode, group_active, false);
            wrap_content_column(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .px(px(crate::blocks::rendered_content_inset(dimensions)))
                    .child(surface)
                    .into_any_element(),
                max_width,
                opacity,
                row.top_gap,
            )
            .into_any_element()
        }
        RowBody::Footnote { part, items, .. } => {
            let children: Vec<AnyElement> = items
                .iter()
                .filter_map(|entry| render_entry(row_index, entry, context, window, cx))
                .collect();
            if children.is_empty() {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            }
            let group_active = row.body.contains_entity(context.active_entity_id);
            let opacity = focus_row_opacity(context.focus_mode, group_active, false);
            wrap_content_column(
                footnote_surface(children, *part, theme, dimensions, true),
                max_width,
                opacity,
                row.top_gap,
            )
        }
        RowBody::TableSlice {
            id,
            body_rows,
            body_row_count,
            part,
        } => {
            let Some(entity) = context.entities.get(&id.entity_id).cloned() else {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            };
            context.register_table_chunk(entity.entity_id(), body_rows.start);
            context.attach_table_frame_context(&entity, row_index, cx);
            ensure_toolbar_viewport(&entity, context, cx);
            let slice = VirtualBlockSlice::Table {
                body_rows: body_rows.clone(),
                body_row_count: *body_row_count,
                include_header: part.is_first(),
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            let element = entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            });
            let active = context.active_entity_id == Some(id.entity_id);
            wrap_content_column(
                element,
                max_width,
                focus_row_opacity(context.focus_mode, active, false),
                row.top_gap,
            )
        }
        RowBody::CodeSlice {
            id,
            lines,
            line_count,
            part,
        } => {
            let Some(entity) = context.entities.get(&id.entity_id).cloned() else {
                return div()
                    .w_full()
                    .h(px(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX))
                    .into_any_element();
            };
            ensure_toolbar_viewport(&entity, context, cx);
            let slice = VirtualBlockSlice::Code {
                lines: lines.clone(),
                line_count: *line_count,
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            let element = entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            });
            let active = context.active_entity_id == Some(id.entity_id);
            wrap_content_column(
                element,
                max_width,
                focus_row_opacity(context.focus_mode, active, false),
                row.top_gap,
            )
        }
    }
}

fn to_slice_edges(part: GroupPart) -> SliceEdges {
    SliceEdges {
        first: part.is_first(),
        last: part.is_last(),
    }
}

/// Row plans store only compact tags mapped back to semantic variants at render time; unknown tags fall back to Note, preventing stale sessions/abnormal projections from breaking the whole row.
fn callout_variant_from_tag(tag: u8) -> CalloutVariant {
    match tag {
        1 => CalloutVariant::Tip,
        2 => CalloutVariant::Important,
        3 => CalloutVariant::Warning,
        4 => CalloutVariant::Caution,
        _ => CalloutVariant::Note,
    }
}

/// Each single-block entry resolves its entity only once; the render entry already provides the entity mapping in folding order — no tree/body scanning.
fn render_entry(
    row_index: usize,
    entry: &RowBlockEntry,
    context: &VirtualRowRenderContext,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let entity = context.entities.get(&entry.id.entity_id)?.clone();
    ensure_toolbar_viewport(&entity, context, cx);
    let inner = match &entry.slice {
        Some(RowBlockSlice::Table {
            body_rows,
            body_row_count,
            part,
        }) => {
            context.register_table_chunk(entity.entity_id(), body_rows.start);
            context.attach_table_frame_context(&entity, row_index, cx);
            let slice = VirtualBlockSlice::Table {
                body_rows: body_rows.clone(),
                body_row_count: *body_row_count,
                include_header: part.is_first(),
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            })
        }
        Some(RowBlockSlice::Code {
            lines,
            line_count,
            part,
        }) => {
            let slice = VirtualBlockSlice::Code {
                lines: lines.clone(),
                line_count: *line_count,
                edges: to_slice_edges(*part),
            };
            entity.update(cx, |block, _cx| {
                block.virtual_slice_bounds = None;
                block.virtual_text_slice = None;
                block.virtual_visible_text_slices.clear();
            });
            entity.update(cx, |block, cx| {
                block.render_virtual_slice(slice, window, cx)
            })
        }
        None => {
            if entity.read(cx).kind() == BlockKind::Table {
                context.register_table_chunk(entity.entity_id(), 0);
                context.attach_table_frame_context(&entity, row_index, cx);
            }
            entity.into_any_element()
        }
    };
    Some(wrap_any_gap(inner, entry.top_gap))
}

fn ensure_toolbar_viewport(
    entity: &Entity<Block>,
    context: &VirtualRowRenderContext,
    cx: &mut App,
) {
    let block = entity.read(cx);
    if block.selection_toolbar_viewport == context.toolbar_viewport
        && block.layout_view == context.layout_view
    {
        return;
    }
    entity.update(cx, |block, _cx| {
        block.set_selection_toolbar_viewport(context.toolbar_viewport);
        block.layout_view = context.layout_view;
    });
}

fn wrap_any_gap(inner: AnyElement, top_gap: f32) -> AnyElement {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex_shrink_0()
        .mt(px(top_gap))
        .child(inner)
        .into_any_element()
}

/// Row framing keeps the original content-column alignment: the outer layer fills the list width and centers, the inner layer carries `max_width` and focus-mode opacity.
fn wrap_content_column(
    inner: AnyElement,
    max_width: Option<f32>,
    opacity: f32,
    top_gap: f32,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .when_some(max_width, |this, width| this.max_w(px(width)))
                .flex_shrink_0()
                .opacity(opacity)
                .pt(px(top_gap))
                .child(inner),
        )
        .into_any_element()
}

/// Produce the footnote surface; when nested inside a Callout, the outer content inset is already provided by the Callout.
fn footnote_surface(
    children: Vec<AnyElement>,
    part: GroupPart,
    theme: &Theme,
    dimensions: &ThemeDimensions,
    apply_outer_inset: bool,
) -> AnyElement {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex_shrink_0()
        .when(apply_outer_inset, |surface| {
            surface.px(px(crate::blocks::rendered_content_inset(dimensions)))
        })
        .child(
            div()
                .debug_selector(|| "footnote-surface".to_owned())
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(0.0))
                .px(px(dimensions.footnote_padding_x))
                .when(part.is_first(), |surface| {
                    surface.pt(px(dimensions.footnote_padding_y))
                })
                .when(part.is_last(), |surface| {
                    surface.pb(px(dimensions.footnote_padding_y))
                })
                .when(part.is_first(), |surface| {
                    surface.rounded_t(px(dimensions.footnote_radius))
                })
                .when(part.is_last(), |surface| {
                    surface.rounded_b(px(dimensions.footnote_radius))
                })
                .border_l(px(2.0))
                .border_color(theme.colors.footnote_border)
                .bg(theme.colors.footnote_bg)
                .children(children),
        )
        .into_any_element()
}

/// Uniformly consume `ThemeColors` for the 5 Callout semantic accent/background colors, never borrowing `workbench.accent` across domains.
pub(super) fn markdown_callout_colors(
    variant: crate::blocks::CalloutVariant,
    theme: &gmark_ui::theme::Theme,
) -> (gpui::Hsla, gpui::Hsla) {
    let c = &theme.colors;
    match variant {
        crate::blocks::CalloutVariant::Note => (c.callout_note_border, c.callout_note_bg),
        crate::blocks::CalloutVariant::Tip => (c.callout_tip_border, c.callout_tip_bg),
        crate::blocks::CalloutVariant::Important => {
            (c.callout_important_border, c.callout_important_bg)
        }
        crate::blocks::CalloutVariant::Warning => (c.callout_warning_border, c.callout_warning_bg),
        crate::blocks::CalloutVariant::Caution => (c.callout_caution_border, c.callout_caution_bg),
    }
}
