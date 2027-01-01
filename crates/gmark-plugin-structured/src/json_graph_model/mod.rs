// @author kongweiguang

//! Generates bounded JSON graph projections from immutable SourceBacked snapshots.
//!
//! This crate only describes JSON format capabilities; it knows nothing about file sizes, PieceTree, disk IO, or GPUI.
//! The host plugs into any storage engine through narrow snapshot and cancellation contracts.

mod model;
mod parser;
mod provider;

pub use gmark_document_core::{
    DocumentSnapshot, ProjectionCancellation as CancellationSignal, SnapshotError, SourceLocator,
};
pub use model::{
    DEFAULT_JSON_GRAPH_ITEM_LIMIT, JsonGraphEdge, JsonGraphEdgeKind, JsonGraphError,
    JsonGraphField, JsonGraphItemId, JsonGraphNode, JsonGraphProjection, JsonGraphRequest,
    JsonGraphRoot, JsonValueKind,
};
pub use provider::{JsonGraphProvider, JsonGraphSnapshot};
