// @author kongweiguang

//! GMark Structured Data document plugin (`Layer 4`).
//!
//! Covers `FormatId::JSON`, `FormatId::JSON_LINES`, `FormatId::CSV`, and `FormatId::TSV` with:
//! - Real `DerivedProjectionProvider` + `DerivedProjectionSnapshot` implementations for JSON
//!   Graph, JSONL, and CSV/TSV Delimited Tables (BUG-10 fix);
//! - Clean, independent subdomains (`json_graph/`, `tabular/`, `json_lines/`, `projections/`);
//! - Unidirectional composition over `gmark_plugin_source::SourceSurfaceView` enabling lossless
//!   in-tab `Source` / `Structure` / `Split` switching with a draggable 7px divider over a single
//!   `SharedSourceDocument` (`DocumentController` + `DocumentLease`);
//! - `StructuredPluginFactory` (`DocumentPluginFactory`) & non-reentrant
//!   `StructuredPaneItemHandle` (`PaneItemHandle`).

#![forbid(unsafe_code)]

pub mod i18n;
pub mod json_graph;
pub mod json_graph_model;
pub mod json_lines;
mod menu;
pub mod plugin;
pub mod projections;
pub mod tabular;
pub mod view;

pub use json_graph::{
    GraphLayout, GraphLayoutCache, GraphLayoutKey, JsonGraphEditIssue, JsonGraphEditTarget,
    JsonGraphPalette, JsonGraphState, PositionedGraphEdge, PositionedGraphNode, fit_camera,
    graph_layout, initial_collapsed_items,
};
pub use json_lines::JsonLinesState;
pub use plugin::{
    StructuredOpenOptions, StructuredPaneItemHandle, StructuredPluginFactory,
    builtin_structured_descriptor,
};
pub use projections::{
    DEFAULT_JSON_LINES_ITEM_LIMIT, DelimitedTableProjectionProvider,
    DelimitedTableProjectionSnapshot, JsonFocusedRoots, JsonGraphProjectionProvider,
    JsonLinesProjectionProvider, JsonLinesProjectionSnapshot, JsonLinesRecordProjection,
    JsonLinesValueKind, register_structured_projections,
};
pub use tabular::{
    ColumnSort, DEFAULT_COLUMN_WINDOW, SortDirection, TABULAR_CELL_WIDTH, TABULAR_ROW_HEIGHT,
    TABULAR_ROW_NUMBER_WIDTH, TabularCellCoord, TabularModel, TabularState, tabular_grid_width,
    tabular_visible_column_capacity,
};
pub use view::{
    DEFAULT_SPLIT_RATIO, MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, SPLIT_DIVIDER_WIDTH, StructuredDomain,
    StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode,
};
