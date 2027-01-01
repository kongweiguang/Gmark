// @author kongweiguang

//! Viewport culling and camera fitting helpers for JSON Graph layouts.

use crate::json_graph_model::JsonGraphProjection;
use gmark_document_core::DocumentSnapshot;
use gpui::SharedString;

use super::layout::{
    GraphLayout, MIN_ZOOM, PositionedGraphEdge, PositionedGraphNode, VIEWPORT_OVERSCAN,
};
use super::state::JsonGraphMatch;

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

/// Adjusts zoom around viewport-local anchor `(anchor_x, anchor_y)` while clamping to `[min_zoom, max_zoom]`.
#[must_use]
pub fn zoom_camera_around_point(
    camera_x: f32,
    camera_y: f32,
    zoom: f32,
    next_zoom: f32,
    anchor_x: f32,
    anchor_y: f32,
) -> (f32, f32, f32) {
    let safe_zoom = zoom.max(f32::EPSILON);
    let world_x = (anchor_x - camera_x) / safe_zoom;
    let world_y = (anchor_y - camera_y) / safe_zoom;
    let next_camera_x = anchor_x - world_x * next_zoom;
    let next_camera_y = anchor_y - world_y * next_zoom;
    (next_camera_x, next_camera_y, next_zoom)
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

/// Returns `true` when `document` is empty or contains only an optional UTF-8 BOM and ASCII whitespace.
#[must_use]
pub(crate) fn is_empty_json_document(document: &dyn DocumentSnapshot) -> bool {
    let len = document.len();
    if len == 0 {
        return true;
    }
    if len > 4096 {
        return false;
    }
    let Ok(bytes) = document.read_range(0..len) else {
        return false;
    };
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    slice.iter().all(u8::is_ascii_whitespace)
}

/// Collects case-insensitive node and field search matches for `query` across `projection`.
#[must_use]
pub(super) fn collect_graph_matches(
    projection: &JsonGraphProjection,
    query: &str,
) -> Vec<JsonGraphMatch> {
    let lowered = query.trim().to_lowercase();
    if lowered.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for (node_index, node) in projection.nodes.iter().enumerate() {
        if node.label.to_lowercase().contains(&lowered)
            || node.json_path.to_lowercase().contains(&lowered)
        {
            matches.push(JsonGraphMatch {
                item_id: node.id.clone(),
                node_index,
                label: SharedString::from(node.label.as_ref().to_owned()),
            });
        }
        for field in node.fields.iter() {
            if field.label.to_lowercase().contains(&lowered)
                || field.display_value.to_lowercase().contains(&lowered)
            {
                matches.push(JsonGraphMatch {
                    item_id: field.id.clone(),
                    node_index,
                    label: SharedString::from(format!("{}: {}", field.label, field.display_value)),
                });
            }
        }
    }
    matches
}
