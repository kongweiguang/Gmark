// @author kongweiguang

//! Card, field-row, and right-click context-menu renderers for the JSON Graph canvas.
//!
//! Consumes `find_match_bg` / `find_match_active_bg` via [`JsonGraphPalette`] and explicitly
//! applies `.text_color(...)` on every `svg()` element.

use gmark_config::ResolvedVisualPreferences;
use gmark_json_graph::{JsonGraphNode, JsonGraphProjection};
use gmark_ui::theme::{MaterialStyle, ThemeColors};
use gpui::{
    AnyElement, Context, Div, MouseButton, Stateful, Styled, Window, anchored, deferred, div,
    point, prelude::*, px, svg,
};

use crate::view::StructuredSurfaceView;

use super::camera::node_intersects_viewport;
use super::layout::{
    CARD_HEADER_HEIGHT, CARD_ROW_HEIGHT, GraphLayout, PositionedGraphNode, row_limit,
};
use super::palette::JsonGraphPalette;
use super::state::{JsonGraphContextMenu, JsonGraphState};

const ICON_CHEVRON_DOWN: &str = "icon/ui/chevron-down.svg";
const ICON_CHEVRON_RIGHT: &str = "icon/ui/chevron-right.svg";

/// Renders all JSON Graph cards intersecting the active viewport.
pub fn render_visible_cards(
    state: &JsonGraphState,
    projection: &JsonGraphProjection,
    layout: &GraphLayout,
    palette: JsonGraphPalette,
    viewport_w: f32,
    viewport_h: f32,
    cx: &mut Context<StructuredSurfaceView>,
) -> Vec<Stateful<Div>> {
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
            Some(render_card(state, pos, node, palette, cx))
        })
        .collect()
}

fn render_card(
    state: &JsonGraphState,
    pos: &PositionedGraphNode,
    node: &JsonGraphNode,
    palette: JsonGraphPalette,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let zoom = state.zoom;
    let left = state.camera_x + pos.x * zoom;
    let top = state.camera_y + pos.y * zoom;
    let width = pos.width * zoom;
    let is_selected = state.selected_item.as_ref() == Some(&node.id);
    let collapsed = state.collapsed.contains(node.id.as_str());
    let limit = row_limit(&node.id, &state.row_limits);
    let header_bg = match state.match_highlight(&node.id) {
        Some(true) => palette.find_match_active_bg,
        Some(false) => palette.find_match_bg,
        None => palette.card_header_bg,
    };
    let node_id_click = node.id.clone();
    let node_id_toggle = node.id.clone();
    let node_id_menu = node.id.clone();
    let node_id_more = node.id.clone();
    let hidden_fields = node.fields.len().saturating_sub(limit);

    let field_rows: Vec<_> = node
        .fields
        .iter()
        .take(limit)
        .enumerate()
        .map(|(row_idx, field)| {
            let field_id = field.id.clone();
            let field_id_edit = field.id.clone();
            let field_bg = match state.match_highlight(&field.id) {
                Some(true) => Some(palette.find_match_active_bg),
                Some(false) => Some(palette.find_match_bg),
                None => None,
            };
            let mut row = div()
                .id(("json-field", pos.index * 1024 + row_idx))
                .h(px(CARD_ROW_HEIGHT * zoom))
                .px(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .text_size(px((11.5 * zoom).clamp(9.0, 14.0)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_json_graph_item(field_id.clone(), cx);
                    this.begin_json_graph_edit_for(&field_id_edit, Some(window), cx);
                }))
                .child(
                    div()
                        .text_color(palette.text_secondary)
                        .overflow_hidden()
                        .child(field.label.as_ref().to_owned()),
                )
                .child(
                    div()
                        .text_color(palette.value_color(field.kind))
                        .overflow_hidden()
                        .child(field.display_value.as_ref().to_owned()),
                );
            if let Some(bg) = field_bg {
                row = row.bg(bg);
            }
            row
        })
        .collect();

    div()
        .id(("json-node-card", pos.index))
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .rounded(px(8.0))
        .border_1()
        .border_color(if is_selected {
            palette.accent
        } else {
            palette.card_border
        })
        .bg(palette.card_bg)
        .overflow_hidden()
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
                .h(px(CARD_HEADER_HEIGHT * zoom))
                .px(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .bg(header_bg)
                .border_b_1()
                .border_color(palette.card_border)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_json_graph_item(node_id_click.clone(), cx);
                }))
                .child(
                    div()
                        .text_size(px((12.0 * zoom).clamp(9.5, 15.0)))
                        .text_color(palette.text_primary)
                        .overflow_hidden()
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
        .children(field_rows)
        .children((hidden_fields > 0).then(|| {
            div()
                .id(("json-node-more", pos.index))
                .h(px(CARD_ROW_HEIGHT * zoom))
                .px(px(8.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(palette.accent)
                .child(format!("+{hidden_fields} more…"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.expand_json_graph_rows(&node_id_more, cx);
                }))
        }))
}

/// Renders the right-click context menu via `deferred` + `anchored` in window coordinates so it
/// escapes any Split/pane `overflow_hidden` clip and stays snapped inside the viewport.
pub fn render_context_menu(
    menu: &JsonGraphContextMenu,
    colors: &ThemeColors,
    material: MaterialStyle,
    prefs: ResolvedVisualPreferences,
    window: &Window,
    cx: &mut Context<StructuredSurfaceView>,
) -> AnyElement {
    let wb = &colors.workbench;
    let viewport = window.viewport_size();
    let edit_id = menu.item_id.clone();
    let toggle_id = menu.item_id.clone();

    let mut panel = div()
        .id("structured-json-context-menu")
        .debug_selector(|| "structured-json-context-menu".to_owned())
        .w(px(180.0))
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(material.border)
        .bg(material.background)
        .occlude()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id("json-menu-edit")
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|s| s.bg(wb.control_hover))
                .text_size(px(12.0))
                .text_color(wb.text_primary)
                .child("Edit Value")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.begin_json_graph_edit_for(&edit_id, Some(window), cx);
                })),
        )
        .child(
            div()
                .id("json-menu-collapse")
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|s| s.bg(wb.control_hover))
                .text_size(px(12.0))
                .text_color(wb.text_primary)
                .child("Toggle Collapse")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_json_graph_collapse(toggle_id.as_str(), cx);
                    this.dismiss_json_context_menu(cx);
                })),
        );
    if !prefs.high_contrast {
        panel = panel.shadow_lg();
    }

    let backdrop = anchored().position(point(px(0.0), px(0.0))).child(
        div()
            .id("structured-json-context-backdrop")
            .w(viewport.width)
            .h(viewport.height)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.dismiss_json_context_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.dismiss_json_context_menu(cx)),
            )
            .child(
                anchored()
                    .position(point(px(menu.x), px(menu.y)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(panel),
            ),
    );
    deferred(backdrop).with_priority(10).into_any_element()
}
