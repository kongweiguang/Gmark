// @author kongweiguang

//! Viewport culling and camera fitting helpers for JSON Graph layouts.

use super::layout::{
    GraphLayout, MIN_ZOOM, PositionedGraphEdge, PositionedGraphNode, VIEWPORT_OVERSCAN,
};

/// Fits camera `(x, y, zoom)` to the viewport while anchoring oversized graphs at their root.
#[must_use]
pub fn fit_camera(
    layout: &GraphLayout,
    viewport_width: f32,
    viewport_height: f32,
    minimum_zoom: f32,
) -> (f32, f32, f32) {
    if layout.width <= 0.0 || layout.height <= 0.0 {
        return (0.0, 0.0, 1.0);
    }
    let natural_zoom = ((viewport_width - 48.0).max(1.0) / layout.width)
        .min((viewport_height - 48.0).max(1.0) / layout.height);
    let zoom = natural_zoom.clamp(minimum_zoom, 1.0);
    if natural_zoom < minimum_zoom
        && minimum_zoom > MIN_ZOOM
        && let Some(root) = layout.nodes.iter().find(|node| {
            layout
                .parent_by_node
                .get(node.index)
                .is_some_and(Option::is_none)
        })
    {
        let camera_x = 32.0 - root.x * zoom;
        let camera_y = viewport_height * 0.5 - (root.y + root.height * 0.5) * zoom;
        return (camera_x, camera_y, zoom);
    }
    let camera_x = (viewport_width - layout.width * zoom) * 0.5;
    let camera_y = (viewport_height - layout.height * zoom) * 0.5;
    (camera_x, camera_y, zoom)
}

/// Tests whether a laid-out card intersects the visible viewport (with overscan margin).
#[must_use]
pub fn node_intersects_viewport(
    node: &PositionedGraphNode,
    camera_x: f32,
    camera_y: f32,
    zoom: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> bool {
    let left = camera_x + node.x * zoom;
    let top = camera_y + node.y * zoom;
    let right = left + node.width * zoom;
    let bottom = top + node.height * zoom;
    right >= -VIEWPORT_OVERSCAN
        && bottom >= -VIEWPORT_OVERSCAN
        && left <= viewport_width + VIEWPORT_OVERSCAN
        && top <= viewport_height + VIEWPORT_OVERSCAN
}

/// Tests whether a laid-out edge bounding box intersects the visible viewport.
#[must_use]
pub fn edge_intersects_viewport(
    edge: &PositionedGraphEdge,
    camera_x: f32,
    camera_y: f32,
    zoom: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> bool {
    let left = camera_x + edge.from_x.min(edge.to_x) * zoom;
    let right = camera_x + edge.from_x.max(edge.to_x) * zoom;
    let top = camera_y + edge.from_y.min(edge.to_y) * zoom;
    let bottom = camera_y + edge.from_y.max(edge.to_y) * zoom;
    right >= -VIEWPORT_OVERSCAN
        && bottom >= -VIEWPORT_OVERSCAN
        && left <= viewport_width + VIEWPORT_OVERSCAN
        && top <= viewport_height + VIEWPORT_OVERSCAN
}
