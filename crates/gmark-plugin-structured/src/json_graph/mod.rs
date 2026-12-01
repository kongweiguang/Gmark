// @author kongweiguang

//! JSON Graph subdomain: layout engine, theme palette, interactive state, value editing, and canvas rendering.

pub mod camera;
pub mod cards;
pub mod editing;
pub mod layout;
pub mod palette;
pub mod render;
pub mod state;

pub use camera::{edge_intersects_viewport, fit_camera, node_intersects_viewport};
pub use editing::{JsonGraphEditIssue, JsonGraphEditTarget};
pub use layout::{
    CANVAS_PADDING, CARD_HEADER_HEIGHT, CARD_MAX_WIDTH, CARD_MIN_WIDTH, CARD_ROW_HEIGHT,
    COLUMN_GAP, DEFAULT_ROW_LIMIT, GraphLayout, GraphLayoutCache, GraphLayoutKey, MAX_ZOOM,
    MIN_ZOOM, PositionedGraphEdge, PositionedGraphNode, READABLE_MIN_ZOOM, ROW_GAP, ROW_LIMIT_STEP,
    SEARCH_REVEAL_ZOOM, graph_layout, initial_collapsed_items, row_limit, visible_row_count,
};
pub use palette::JsonGraphPalette;
pub use state::{JsonGraphContextMenu, JsonGraphMatch, JsonGraphState};
