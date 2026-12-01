// @author kongweiguang

//! GPUI canvas, bezier-edge, and toolbar renderer for the JSON Graph subdomain.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors, WorkbenchThemeTokens};
use gpui::{
    AnyElement, Bounds, Context, Div, MouseButton, PathBuilder, Pixels, SharedString, Stateful,
    Styled, WeakEntity, Window, canvas, div, point, prelude::*, px,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::camera::edge_intersects_viewport;
use super::cards::{render_context_menu, render_visible_cards};
use super::editing::render_edit_overlay;
use super::layout::{GraphLayout, MIN_ZOOM, READABLE_MIN_ZOOM};
use super::palette::JsonGraphPalette;
use super::state::JsonGraphState;

const NARROW_VIEWPORT_FIT_THRESHOLD: f32 = 760.0;

/// Renders the complete JSON Graph panel: filter/zoom bar, interactive canvas, context menu, and edit modal.
pub fn render_json_graph_panel(
    state: &mut JsonGraphState,
    colors: &ThemeColors,
    prefs: ResolvedVisualPreferences,
    window: &Window,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let palette = JsonGraphPalette::from_theme(colors, prefs);
    let wb = &colors.workbench;
    let toolbar_mat = wb.material(SurfaceKind::Solid, prefs);
    let menu_mat = wb.material(SurfaceKind::GlassStrong, prefs);

    let measured = state
        .canvas_bounds
        .lock()
        .ok()
        .and_then(|b| *b)
        .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
        .filter(|(w, h)| *w > 1.0 && *h > 1.0);

    if let Some((vw, vh)) = measured {
        if state.should_auto_fit_for_viewport(vw, vh) {
            let min_zoom = if state.pending_auto_fit {
                state.auto_fit_min_zoom
            } else if vw < NARROW_VIEWPORT_FIT_THRESHOLD {
                MIN_ZOOM
            } else {
                READABLE_MIN_ZOOM
            };
            state.fit_to_viewport(min_zoom);
        }
    } else if !state.camera_fitted && state.snapshot.is_some() {
        let min_zoom = if state.pending_auto_fit {
            state.auto_fit_min_zoom
        } else {
            READABLE_MIN_ZOOM
        };
        state.fit_to_viewport(min_zoom);
    }

    let layout = state.ensure_layout();
    let parse_error = state.parse_error.clone();
    let match_summary = if state.filter_query.trim().is_empty() {
        SharedString::from("")
    } else if state.matches.is_empty() {
        i18n::json_graph_zero_matches(cx)
    } else {
        SharedString::from(format!(
            "{}/{}",
            state.active_match.saturating_add(1),
            state.matches.len()
        ))
    };
    let zoom_label = SharedString::from(format!("{}%", (state.zoom * 100.0).round() as i32));
    let node_count = state.nodes().len();

    let toolbar = div()
        .id("structured-json-toolbar")
        .h(px(36.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .border_b_1()
        .border_color(toolbar_mat.border)
        .bg(toolbar_mat.background)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(120.0))
                .max_w(px(320.0))
                .items_center()
                .child(text_input_host(&state.filter_input)),
        )
        .children((!match_summary.is_empty()).then(|| {
            div()
                .whitespace_nowrap()
                .text_size(px(11.0))
                .text_color(wb.text_secondary)
                .child(match_summary)
        }))
        .child(toolbar_btn(
            "json-find-prev",
            i18n::json_graph_prev_match(cx),
            wb,
            cx.listener(|this, _, _, cx| this.json_graph_find_previous(cx)),
        ))
        .child(toolbar_btn(
            "json-find-next",
            i18n::json_graph_next_match(cx),
            wb,
            cx.listener(|this, _, _, cx| this.json_graph_find_next(cx)),
        ))
        .child(toolbar_btn(
            "json-fit",
            i18n::json_graph_fit(cx),
            wb,
            cx.listener(|this, _, _, cx| this.json_graph_fit(MIN_ZOOM, cx)),
        ))
        .child(
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap(px(8.0))
                .whitespace_nowrap()
                .text_size(px(11.0))
                .text_color(wb.text_tertiary)
                .child(i18n::json_graph_nodes_count(cx, node_count))
                .child(zoom_label),
        );

    let (viewport_w, viewport_h) = measured.unwrap_or((960.0, 600.0));

    let canvas_layer = if let Some(error) = parse_error {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(px(13.0))
            .text_color(wb.danger)
            .child(error)
            .into_any_element()
    } else if let (Some(snapshot), Some(layout)) = (state.snapshot.clone(), layout) {
        let viewport = CanvasViewport {
            camera_x: state.camera_x,
            camera_y: state.camera_y,
            zoom: state.zoom,
            width: viewport_w,
            height: viewport_h,
        };
        let edges_el = render_edges_canvas(
            &layout,
            palette,
            viewport,
            Arc::clone(&state.canvas_bounds),
            cx.weak_entity(),
        );
        let cards = render_visible_cards(
            state,
            snapshot.projection(),
            &layout,
            palette,
            viewport_w,
            viewport_h,
            cx,
        );
        div()
            .id("structured-json-canvas")
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(palette.canvas_bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.dismiss_json_context_menu(cx)),
            )
            .child(edges_el)
            .children(cards)
            .into_any_element()
    } else {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .text_color(wb.text_tertiary)
            .child(i18n::json_graph_empty_doc(cx))
            .into_any_element()
    };

    let context_menu = state.context_menu.clone().map(|menu| {
        let collapsed = state.collapsed.contains(menu.item_id.as_str());
        render_context_menu(&menu, collapsed, colors, menu_mat, prefs, window, cx)
    });
    let edit_overlay = render_edit_overlay(state, colors, prefs, window, cx);

    div()
        .id("structured-json-panel")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(palette.canvas_bg)
        .child(toolbar)
        .child(canvas_layer)
        .children(context_menu)
        .children(edit_overlay)
}

fn toolbar_btn(
    id: &'static str,
    label: SharedString,
    wb: &WorkbenchThemeTokens,
    handler: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .whitespace_nowrap()
        .cursor_pointer()
        .bg(wb.control_surface)
        .hover(|s| s.bg(wb.control_hover))
        .text_size(px(11.0))
        .text_color(wb.text_secondary)
        .child(label)
        .on_click(handler)
}

#[derive(Clone, Copy)]
struct CanvasViewport {
    camera_x: f32,
    camera_y: f32,
    zoom: f32,
    width: f32,
    height: f32,
}

fn render_edges_canvas(
    layout: &GraphLayout,
    palette: JsonGraphPalette,
    viewport: CanvasViewport,
    canvas_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    weak_view: WeakEntity<StructuredSurfaceView>,
) -> AnyElement {
    let CanvasViewport {
        camera_x,
        camera_y,
        zoom,
        width: viewport_w,
        height: viewport_h,
    } = viewport;
    let branch_by_index: HashMap<usize, Option<usize>> = layout
        .nodes
        .iter()
        .map(|node| (node.index, node.branch))
        .collect();
    let edges: Vec<_> = layout
        .edges
        .iter()
        .filter(|edge| {
            edge_intersects_viewport(edge, camera_x, camera_y, zoom, viewport_w, viewport_h)
        })
        .map(|edge| {
            let from = point(
                px(camera_x + edge.from_x * zoom),
                px(camera_y + edge.from_y * zoom),
            );
            let to = point(
                px(camera_x + edge.to_x * zoom),
                px(camera_y + edge.to_y * zoom),
            );
            let branch = branch_by_index.get(&edge.to_index).copied().flatten();
            (from, to, palette.branch_color(branch).opacity(0.65))
        })
        .collect();
    let bounds_slot = Arc::clone(&canvas_bounds);
    canvas(
        move |bounds, window, cx| {
            let changed = if let Ok(mut guard) = bounds_slot.lock() {
                let prev_w = guard.map(|b| f32::from(b.size.width)).unwrap_or(0.0);
                let next_w = f32::from(bounds.size.width);
                *guard = Some(bounds);
                (next_w - prev_w).abs() > 1.0
            } else {
                false
            };
            if changed {
                let weak = weak_view.clone();
                window.defer(cx, move |_, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.maybe_auto_fit_json_graph(cx);
                    });
                });
            }
        },
        move |bounds, _, window, _| {
            let spacing = (32.0 * zoom).clamp(18.0, 56.0);
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            let mut grid = PathBuilder::stroke(px(1.0));
            let mut x = camera_x.rem_euclid(spacing);
            while x <= width {
                let mut y = camera_y.rem_euclid(spacing);
                while y <= height {
                    let c = point(bounds.origin.x + px(x), bounds.origin.y + px(y));
                    grid.move_to(point(c.x - px(1.5), c.y));
                    grid.line_to(point(c.x + px(1.5), c.y));
                    grid.move_to(point(c.x, c.y - px(1.5)));
                    grid.line_to(point(c.x, c.y + px(1.5)));
                    y += spacing;
                }
                x += spacing;
            }
            if let Ok(path) = grid.build() {
                window.paint_path(path, palette.grid);
            }
            for (from, to, color) in &edges {
                let from = point(bounds.origin.x + from.x, bounds.origin.y + from.y);
                let to = point(bounds.origin.x + to.x, bounds.origin.y + to.y);
                let control = (f32::from(to.x - from.x) * 0.5).max(24.0);
                let mut builder = PathBuilder::stroke(px(1.2));
                builder.move_to(from);
                builder.cubic_bezier_to(
                    to,
                    point(from.x + px(control), from.y),
                    point(to.x - px(control), to.y),
                );
                if let Ok(path) = builder.build() {
                    window.paint_path(path, *color);
                }
            }
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}
