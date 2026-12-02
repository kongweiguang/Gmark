// @author kongweiguang

//! JSON Graph subdomain: geometry model, layout engine, theme palette, state, editing, and rendering.

pub mod camera;
pub mod cards;
pub mod context_menu;
pub mod controls;
pub mod editing;
pub mod geometry;
pub mod layout;
pub mod palette;
pub mod render;
pub mod state;

pub use camera::{
    edge_intersects_viewport, fit_camera, node_intersects_viewport, zoom_camera_around_point,
};
pub use editing::{JsonGraphEditIssue, JsonGraphEditTarget, PreparedJsonGraphEdit};
pub use geometry::{
    CARD_HEADER_HEIGHT, CARD_MAX_WIDTH, CARD_MIN_WIDTH, CARD_ROW_HEIGHT, CardGeometryPlan,
    CardRowKind, CardTypographyMetrics, DEFAULT_ROW_LIMIT, ROW_LIMIT_STEP, card_header_center_y,
    card_height_for_rows, card_row_center_y, card_row_plan, row_limit, visible_row_count,
};
pub use layout::{
    CANVAS_PADDING, COLUMN_GAP, GraphLayout, GraphLayoutCache, GraphLayoutKey, MAX_ZOOM, MIN_ZOOM,
    PositionedGraphEdge, PositionedGraphNode, READABLE_MIN_ZOOM, ROW_GAP, SEARCH_REVEAL_ZOOM,
    graph_layout, graph_layout_with_metrics, initial_collapsed_items,
};
pub use palette::JsonGraphPalette;
pub use state::{JsonGraphContextMenu, JsonGraphMatch, JsonGraphState};
