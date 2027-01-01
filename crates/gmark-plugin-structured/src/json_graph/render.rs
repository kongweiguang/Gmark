// @author kongweiguang

//! GPUI canvas, bezier-edge, and floating-controls renderer for the JSON Graph subdomain.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::ResolvedGpuiFont;
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeTypography};
use gpui::{
    AnyElement, Bounds, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder,
    PinchEvent, Pixels, ScrollEvent, Stateful, Styled, WeakEntity, Window, canvas, div, point,
    prelude::*, px,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::camera::edge_intersects_viewport;
use super::cards::{ContextMenuStyle, render_context_menu, render_visible_cards};
use super::controls::render_json_graph_floating_controls;
use super::editing::render_edit_overlay;
use super::layout::{GraphLayout, MIN_ZOOM, READABLE_MIN_ZOOM};
use super::palette::JsonGraphPalette;
use super::state::JsonGraphState;

const NARROW_VIEWPORT_FIT_THRESHOLD: f32 = 760.0;

/// Theme, typography, and visual preference bundle passed into [`render_json_graph_panel`].
pub struct JsonGraphRenderStyle<'a> {
    pub read_only: bool,
    pub colors: &'a ThemeColors,
    pub typography: &'a ThemeTypography,
    pub font_spec: ResolvedGpuiFont,
    pub prefs: ResolvedVisualPreferences,
}

/// Renders the full-bleed JSON Graph canvas with floating search/zoom controls, context menu, and edit modal.
pub fn render_json_graph_panel(
    state: &mut JsonGraphState,
    style: JsonGraphRenderStyle<'_>,
    window: &Window,
    cx: &mut Context<StructuredSurfaceView>,
) -> Stateful<Div> {
    let JsonGraphRenderStyle {
        read_only,
        colors,
        typography,
        font_spec,
        prefs,
    } = style;
    state.set_typography(typography.text_size, typography.text_line_height);
    let palette = JsonGraphPalette::from_theme(colors, prefs);
    let wb = &colors.workbench;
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
    let parse_error = state
        .parse_error_detail
        .as_ref()
        .map(|(offset, msg)| i18n::json_graph_parse_error(cx, *offset, msg.as_ref()))
        .or_else(|| state.parse_error.clone());
    let floating = render_json_graph_floating_controls(state, colors, prefs, cx);
    let (viewport_w, viewport_h) = measured.unwrap_or((960.0, 600.0));

    let canvas_layer = if let Some(error) = parse_error {
        div()
            .id("structured-json-canvas")
            .debug_selector(|| "structured-json-canvas".to_owned())
            .size_full()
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
            font_spec,
            (viewport_w, viewport_h),
            cx,
        );
        div()
            .id("structured-json-canvas")
            .debug_selector(|| "structured-json-canvas".to_owned())
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(palette.canvas_bg)
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.dismiss_json_context_menu(cx);
                    this.json_graph_begin_pan_drag(event.position, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.json_graph_update_pan_drag(event.position, event.pressed_button, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.json_graph_end_pan_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.json_graph_end_pan_drag(cx)),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                if this.json_graph_handle_scroll_wheel(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                if this.json_graph_handle_pinch(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(edges_el)
            .children(cards)
            .into_any_element()
    } else {
        div()
            .id("structured-json-canvas")
            .debug_selector(|| "structured-json-canvas".to_owned())
            .size_full()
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
        let can_collapse = state
            .nodes()
            .iter()
            .find(|node| node.id == menu.item_id)
            .is_some_and(|node| node.child_count > 0);
        render_context_menu(
            &menu,
            collapsed,
            can_collapse,
            read_only,
            ContextMenuStyle {
                colors,
                material: menu_mat,
                prefs,
            },
            window,
            cx,
        )
    });
    let edit_overlay = render_edit_overlay(state, colors, prefs, window, cx);

    div()
        .id("structured-json-panel")
        .debug_selector(|| "structured-json-panel".to_owned())
        .relative()
        .size_full()
        .overflow_hidden()
        .bg(palette.canvas_bg)
        .child(canvas_layer)
        .child(floating.search_toolbar)
        .child(floating.zoom_toolbar)
        .children(context_menu)
        .children(edit_overlay)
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
            // Bucket 0 is the default edge color; buckets 1..=4 correspond to JsonGraphPalette::branch_accents[0..4],
            // building PathBuilders batched by color bucket, avoiding one GPU draw call per visible edge.
            let bucket = match branch {
                Some(index) => 1 + (index % palette.branch_accents.len()),
                None => 0,
            };
            (from, to, bucket)
        })
        .collect();
    let edge_colors = [
        palette.edge.opacity(0.65),
        palette.branch_accents[0].opacity(0.65),
        palette.branch_accents[1].opacity(0.65),
        palette.branch_accents[2].opacity(0.65),
        palette.branch_accents[3].opacity(0.65),
    ];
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
            if width > 0.0 && height > 0.0 {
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
            }
            let mut builders: [Option<PathBuilder>; 5] = [None, None, None, None, None];
            for (from, to, bucket) in &edges {
                let from = point(bounds.origin.x + from.x, bounds.origin.y + from.y);
                let to = point(bounds.origin.x + to.x, bounds.origin.y + to.y);
                let control = (f32::from(to.x - from.x) * 0.5).max(24.0);
                let builder = builders[*bucket].get_or_insert_with(|| PathBuilder::stroke(px(1.2)));
                builder.move_to(from);
                builder.cubic_bezier_to(
                    to,
                    point(from.x + px(control), from.y),
                    point(to.x - px(control), to.y),
                );
            }
            for (bucket, builder) in builders.into_iter().enumerate() {
                if let Some(builder) = builder
                    && let Ok(path) = builder.build()
                {
                    window.paint_path(path, edge_colors[bucket]);
                }
            }
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}
