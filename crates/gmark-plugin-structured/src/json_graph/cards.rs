// @author kongweiguang

//! Card, interleaved field/child-row, and right-click context-menu renderers for JSON Graph.
//!
//! Renders every card directly from [`GraphLayout::card_rows`] so rendered rows, card heights,
//! and bezier outgoing edge anchors always come from the same single geometry source of truth.
//! Consumes `find_match_bg` / `find_match_active_bg` via [`JsonGraphPalette`] and explicitly
//! applies `.text_color(...)` on every `svg()` element.

use std::collections::HashMap;

use crate::json_graph_model::{
    JsonGraphEdge, JsonGraphField, JsonGraphNode, JsonGraphProjection, JsonValueKind,
};
use gmark_ui::text::ResolvedGpuiFont;
use gpui::{
    AnyElement, App, Context, Div, MouseButton, Stateful, Styled, div, prelude::*, px, svg,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::camera::node_intersects_viewport;
pub use super::context_menu::{ContextMenuStyle, render_context_menu};
use super::layout::{CardRowKind, CardTypographyMetrics, GraphLayout, PositionedGraphNode};
use super::palette::JsonGraphPalette;
use super::state::JsonGraphState;

const ICON_CHEVRON_DOWN: &str = "icon/ui/chevron-down.svg";
const ICON_CHEVRON_RIGHT: &str = "icon/ui/chevron-right.svg";

/// Shared lookup tables built once per frame for rendering visible JSON Graph cards.
struct CardRenderContext<'a> {
    state: &'a JsonGraphState,
    projection: &'a JsonGraphProjection,
    layout: &'a GraphLayout,
    palette: JsonGraphPalette,
    font_spec: ResolvedGpuiFont,
    node_by_id: HashMap<&'a str, usize>,
    branch_by_index: HashMap<usize, Option<usize>>,
}

/// Renders all JSON Graph cards intersecting the active viewport.
pub fn render_visible_cards(
    state: &JsonGraphState,
    projection: &JsonGraphProjection,
    layout: &GraphLayout,
    palette: JsonGraphPalette,
    font_spec: ResolvedGpuiFont,
    viewport_size: (f32, f32),
    cx: &mut Context<StructuredSurfaceView>,
) -> Vec<Stateful<Div>> {
    let (viewport_w, viewport_h) = viewport_size;
    let node_by_id = projection
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    let branch_by_index = layout
        .nodes
        .iter()
        .map(|node| (node.index, node.branch))
        .collect();
    let render_ctx = CardRenderContext {
        state,
        projection,
        layout,
        palette,
        font_spec,
        node_by_id,
        branch_by_index,
    };

    layout
        .nodes
        .iter()
        .filter(|pos| {
            node_intersects_viewport(
                pos,
                state.camera_x,
                state.camera_y,
                state.zoom,
                viewport_w,
                viewport_h,
            )
        })
        .filter_map(|pos| {
            let node = projection.nodes.get(pos.index)?;
            Some(render_card(&render_ctx, pos, node, cx))
        })
        .collect()
}

fn render_card(
    render_ctx: &CardRenderContext<'_>,
    pos: &PositionedGraphNode,
    node: &JsonGraphNode,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let state = render_ctx.state;
    let palette = render_ctx.palette;
    let metrics = render_ctx.layout.metrics;
    let zoom = state.zoom;
    let left = state.camera_x + pos.x * zoom;
    let top = state.camera_y + pos.y * zoom;
    let width = pos.width * zoom;
    let height = pos.height * zoom;
    let is_selected = state.selected_item.as_ref() == Some(&node.id);
    let collapsed = state.collapsed.contains(node.id.as_str());
    let header_bg = match state.match_highlight(&node.id) {
        Some(true) => palette.find_match_active_bg,
        Some(false) => palette.find_match_bg,
        None => palette.card_header_bg,
    };
    let card_idx = pos.index;
    let node_id_click = node.id.clone();
    let node_id_edit = node.id.clone();
    let node_id_toggle = node.id.clone();
    let node_id_menu = node.id.clone();

    let body_rows: Vec<AnyElement> = render_ctx
        .layout
        .card_rows(pos.index)
        .iter()
        .copied()
        .enumerate()
        .filter_map(|(row_idx, row_kind)| match row_kind {
            CardRowKind::Field(field_index) => node.fields.get(field_index).map(|field| {
                render_field_row(state, metrics, palette, pos.index, row_idx, field, cx)
            }),
            CardRowKind::ChildEdge(edge_index) => render_ctx
                .projection
                .edges
                .get(edge_index)
                .map(|edge| render_child_edge_row(render_ctx, pos, edge_index, edge, cx)),
            CardRowKind::EmptyPlaceholder => {
                Some(render_empty_row(node.kind, metrics, zoom, palette, cx))
            }
            CardRowKind::Overflow { hidden_count } => Some(render_overflow_row(
                pos.index,
                &node.id,
                hidden_count,
                metrics,
                zoom,
                palette,
                cx,
            )),
        })
        .collect();

    div()
        .id(("json-node-card", pos.index))
        .debug_selector(move || format!("json-node-card-{card_idx}"))
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border_1()
        .border_color(if is_selected {
            palette.accent
        } else {
            palette.card_border
        })
        .bg(palette.card_bg)
        .when_some(render_ctx.font_spec.family.clone(), |el, family| {
            el.font_family(family)
        })
        .when_some(render_ctx.font_spec.fallbacks.clone(), |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_json_context_menu(
                    node_id_menu.clone(),
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    cx,
                );
            }),
        )
        .child(
            div()
                .id(("json-node-header", pos.index))
                // The outer card's `border_1()` occupies the top 1px; the title height deducts that 1px, ensuring subsequent rows align
                // precisely with the `geometry::card_row_center_y` anchor without accumulating drift from Taffy pixel alignment.
                .h(px((metrics.header_height * zoom - 1.0).max(1.0)))
                .flex_shrink_0()
                .px(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .bg(header_bg)
                .border_b_1()
                .border_color(palette.card_border)
                .cursor_pointer()
                .on_click(
                    cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        this.select_json_graph_item(node_id_click.clone(), cx);
                        if event.click_count() >= 2 {
                            this.begin_json_graph_edit_for(&node_id_edit, Some(window), cx);
                        }
                    }),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .text_size(px((metrics.header_font_size * zoom).clamp(9.5, 36.0)))
                        .text_color(palette.text_primary)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(node.label.as_ref().to_owned()),
                )
                .children((node.child_count > 0).then(|| {
                    div()
                        .id(("json-node-collapse", pos.index))
                        .px(px(4.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_json_graph_collapse(node_id_toggle.as_str(), cx);
                        }))
                        .child(
                            svg()
                                .path(if collapsed {
                                    ICON_CHEVRON_RIGHT
                                } else {
                                    ICON_CHEVRON_DOWN
                                })
                                .size(px(12.0))
                                .text_color(palette.text_secondary),
                        )
                })),
        )
        .children(body_rows)
}

fn render_field_row(
    state: &JsonGraphState,
    metrics: CardTypographyMetrics,
    palette: JsonGraphPalette,
    node_index: usize,
    row_idx: usize,
    field: &JsonGraphField,
    cx: &mut Context<StructuredSurfaceView>,
) -> AnyElement {
    let zoom = state.zoom;
    let field_id = field.id.clone();
    let field_id_edit = field.id.clone();
    let field_id_menu = field.id.clone();
    let is_selected = state.selected_item.as_ref() == Some(&field.id);
    let field_bg = match state.match_highlight(&field.id) {
        Some(true) => Some(palette.find_match_active_bg),
        Some(false) => Some(palette.find_match_bg),
        None if is_selected => Some(palette.accent.opacity(0.14)),
        None => None,
    };
    let mut row = div()
        .id(("json-field", node_index * 1024 + row_idx))
        .h(px(metrics.row_height * zoom))
        .flex_shrink_0()
        .px(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .text_size(px((metrics.row_font_size * zoom).clamp(9.0, 34.0)))
        .cursor_pointer()
        .hover(|s| s.bg(palette.accent.opacity(0.07)))
        .on_click(
            cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&this.focus_handle, cx);
                this.select_json_graph_item(field_id.clone(), cx);
                if event.click_count() >= 2 {
                    this.begin_json_graph_edit_for(&field_id_edit, Some(window), cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_json_context_menu(
                    field_id_menu.clone(),
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    cx,
                );
            }),
        )
        .child(
            div()
                .min_w(px(0.0))
                .text_color(palette.text_secondary)
                .overflow_hidden()
                .whitespace_nowrap()
                .child(field.label.as_ref().to_owned()),
        )
        .child(
            div()
                .min_w(px(0.0))
                .text_color(palette.value_color(field.kind))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(field.display_value.as_ref().to_owned()),
        );
    if let Some(bg) = field_bg {
        row = row.bg(bg);
    }
    row.into_any_element()
}

fn render_child_edge_row(
    render_ctx: &CardRenderContext<'_>,
    pos: &PositionedGraphNode,
    edge_index: usize,
    edge: &JsonGraphEdge,
    cx: &mut Context<StructuredSurfaceView>,
) -> AnyElement {
    let state = render_ctx.state;
    let palette = render_ctx.palette;
    let metrics = render_ctx.layout.metrics;
    let zoom = state.zoom;
    let target_index = render_ctx.node_by_id.get(edge.to.as_str()).copied();
    let target_node = target_index.and_then(|idx| render_ctx.projection.nodes.get(idx));
    let summary = target_node.map_or_else(
        || "→".to_owned(),
        |child| {
            let count = child.fields.len().saturating_add(child.child_count);
            match child.kind {
                JsonValueKind::Array => format!("[…] · {count}"),
                JsonValueKind::Object => format!("{{…}} · {count}"),
                _ => "→".to_owned(),
            }
        },
    );
    let branch = target_index
        .and_then(|idx| render_ctx.branch_by_index.get(&idx).copied().flatten())
        .or(pos.branch);
    let port_color = palette.branch_color(branch);
    let child_id = edge.to.clone();
    let child_id_edit = edge.to.clone();
    let child_id_menu = edge.to.clone();
    let row_bg = match state.match_highlight(&edge.to) {
        Some(true) => Some(palette.find_match_active_bg),
        Some(false) => Some(palette.find_match_bg),
        None if state.selected_item.as_ref() == Some(&edge.to) => {
            Some(palette.accent.opacity(0.12))
        }
        None => None,
    };

    let mut row = div()
        .id(("json-child-row", edge_index))
        .debug_selector(move || format!("json-child-row-{edge_index}"))
        .h(px(metrics.row_height * zoom))
        .flex_shrink_0()
        .pl(px(8.0))
        .pr(px(6.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .text_size(px((metrics.row_font_size * zoom).clamp(9.0, 34.0)))
        .cursor_pointer()
        .hover(|s| s.bg(palette.accent.opacity(0.07)))
        .on_click(
            cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&this.focus_handle, cx);
                this.select_json_graph_item(child_id.clone(), cx);
                if event.click_count() >= 2 {
                    this.begin_json_graph_edit_for(&child_id_edit, Some(window), cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_json_context_menu(
                    child_id_menu.clone(),
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    cx,
                );
            }),
        )
        .child(
            div()
                .min_w(px(0.0))
                .text_color(palette.text_secondary)
                .overflow_hidden()
                .whitespace_nowrap()
                .child(edge.label.as_ref().to_owned()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(
                    div()
                        .text_color(palette.container_color)
                        .whitespace_nowrap()
                        .child(summary),
                )
                .child(
                    div()
                        .size(px((6.0 * zoom).clamp(4.0, 8.0)))
                        .rounded_full()
                        .bg(port_color.opacity(0.8)),
                ),
        );
    if let Some(bg) = row_bg {
        row = row.bg(bg);
    }
    row.into_any_element()
}

fn render_empty_row(
    kind: JsonValueKind,
    metrics: CardTypographyMetrics,
    zoom: f32,
    palette: JsonGraphPalette,
    cx: &App,
) -> AnyElement {
    let label = match kind {
        JsonValueKind::Object => "{}",
        JsonValueKind::Array => "[]",
        _ => i18n::json_graph_empty_value(cx),
    };
    div()
        .h(px(metrics.row_height * zoom))
        .flex_shrink_0()
        .px(px(8.0))
        .flex()
        .items_center()
        .text_size(px((metrics.row_font_size * zoom).clamp(9.0, 32.0)))
        .text_color(palette.text_muted)
        .whitespace_nowrap()
        .child(label)
        .into_any_element()
}

fn render_overflow_row(
    node_index: usize,
    node_id: &crate::json_graph_model::JsonGraphItemId,
    hidden_count: usize,
    metrics: CardTypographyMetrics,
    zoom: f32,
    palette: JsonGraphPalette,
    cx: &mut Context<StructuredSurfaceView>,
) -> AnyElement {
    let node_id_more = node_id.clone();
    div()
        .id(("json-node-more", node_index))
        .h(px(metrics.row_height * zoom))
        .flex_shrink_0()
        .px(px(8.0))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px((metrics.row_font_size * zoom).clamp(9.0, 32.0)))
        .text_color(palette.accent)
        .whitespace_nowrap()
        .child(i18n::json_graph_more_rows(cx, hidden_count))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.expand_json_graph_rows(&node_id_more, cx);
        }))
        .into_any_element()
}
