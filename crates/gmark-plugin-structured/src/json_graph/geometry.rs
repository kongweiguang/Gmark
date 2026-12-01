// @author kongweiguang

//! Single geometry source of truth shared by JSON Graph layout and card rendering.
//!
//! Both [`super::layout::graph_layout`] and [`super::cards`] consume [`CardGeometryPlan`] and
//! [`CardRowKind`] produced here so card height, rendered row order (interleaved scalar fields
//! and child container links), overflow slots, empty-container placeholders, and outgoing edge
//! anchor `from_y` coordinates can never drift apart.

use std::collections::HashMap;

use gmark_json_graph::{JsonGraphItemId, JsonGraphProjection};

pub const CARD_MIN_WIDTH: f32 = 224.0;
pub const CARD_MAX_WIDTH: f32 = 336.0;
pub const CARD_HEADER_HEIGHT: f32 = 32.0;
pub const CARD_ROW_HEIGHT: f32 = 26.0;
pub const DEFAULT_ROW_LIMIT: usize = 12;
pub const ROW_LIMIT_STEP: usize = 24;

/// One rendered body row slot inside a JSON Graph card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardRowKind {
    /// Scalar field at `projection.nodes[node_index].fields[field_index]`.
    Field(usize),
    /// Outgoing container link at `projection.edges[edge_index]`.
    ChildEdge(usize),
    /// Single muted placeholder row for empty containers (`{}` / `[]`) so rendered card height
    /// matches [`visible_row_count`].
    EmptyPlaceholder,
    /// Trailing expansion row rendered when total rows exceed the active row budget.
    Overflow { hidden_count: usize },
}

/// Complete single-source-of-truth row plan and card dimensions for one JSON Graph node.
#[derive(Clone, Debug, PartialEq)]
pub struct CardGeometryPlan {
    pub rows: Vec<CardRowKind>,
    pub width: f32,
    pub height: f32,
}

/// Resolves the active visible row budget for `node_id` (always at least `1`).
#[must_use]
pub fn row_limit(node_id: &JsonGraphItemId, row_limits: &HashMap<JsonGraphItemId, usize>) -> usize {
    row_limits
        .get(node_id)
        .copied()
        .unwrap_or(DEFAULT_ROW_LIMIT)
        .max(1)
}

/// Computes the rendered body row slot count including the optional `"+N more…"` expansion row
/// and guaranteeing at least one slot for empty containers (`{}` / `[]`).
#[must_use]
pub fn visible_row_count(total: usize, limit: usize) -> usize {
    total
        .min(limit)
        .saturating_add(usize::from(total > limit))
        .max(1)
}

/// Computes total card height from its exact rendered body row slot count.
#[must_use]
pub fn card_height_for_rows(row_count: usize) -> f32 {
    CARD_HEADER_HEIGHT + row_count as f32 * CARD_ROW_HEIGHT
}

/// Computes the vertical anchor coordinate for an outgoing edge attached to body row `row_index`.
#[must_use]
pub fn card_row_center_y(card_y: f32, row_index: usize) -> f32 {
    card_y + CARD_HEADER_HEIGHT + (row_index as f32 + 0.5) * CARD_ROW_HEIGHT
}

/// Computes the vertical anchor coordinate for an incoming edge attached to a child card's header.
#[must_use]
pub fn card_header_center_y(card_y: f32) -> f32 {
    card_y + CARD_HEADER_HEIGHT * 0.5
}

/// Groups outgoing edge indices by parent node index in projection order.
#[must_use]
pub fn outgoing_edge_indices(
    graph: &JsonGraphProjection,
    index_by_id: &HashMap<&str, usize>,
) -> Vec<Vec<usize>> {
    let mut outgoing = vec![Vec::new(); graph.nodes.len()];
    for (edge_index, edge) in graph.edges.iter().enumerate() {
        if let Some(parent) = index_by_id.get(edge.from.as_str()) {
            outgoing[*parent].push(edge_index);
        }
    }
    outgoing
}

/// Builds the canonical [`CardGeometryPlan`] for `graph.nodes[node_index]`.
///
/// Interleaves scalar `fields` and `outgoing_edges` in ascending source byte order so the layout
/// engine and GPUI card renderer agree on every row slot, card height, and outgoing edge port.
#[must_use]
pub fn card_row_plan(
    graph: &JsonGraphProjection,
    node_index: usize,
    outgoing_edges: &[usize],
    row_limits: &HashMap<JsonGraphItemId, usize>,
) -> CardGeometryPlan {
    let node = &graph.nodes[node_index];
    let limit = row_limit(&node.id, row_limits);
    let total = node.fields.len().saturating_add(outgoing_edges.len());

    let mut entries = Vec::with_capacity(total);
    for (field_index, field) in node.fields.iter().enumerate() {
        entries.push((field.source.range.start, CardRowKind::Field(field_index)));
    }
    for &edge_index in outgoing_edges {
        entries.push((
            graph.edges[edge_index].source.range.start,
            CardRowKind::ChildEdge(edge_index),
        ));
    }
    entries.sort_by_key(|(start, _)| *start);

    let mut rows = Vec::with_capacity(visible_row_count(total, limit));
    if entries.is_empty() {
        rows.push(CardRowKind::EmptyPlaceholder);
    } else {
        rows.extend(entries.iter().take(limit).map(|(_, kind)| *kind));
        if total > limit {
            rows.push(CardRowKind::Overflow {
                hidden_count: total - limit,
            });
        }
    }

    let mut widest = node.label.chars().count();
    for row in &rows {
        let chars = match *row {
            CardRowKind::Field(field_index) => {
                let field = &node.fields[field_index];
                field.label.chars().count() + field.display_value.chars().count() + 3
            }
            CardRowKind::ChildEdge(edge_index) => {
                graph.edges[edge_index].label.chars().count() + 10
            }
            CardRowKind::EmptyPlaceholder => 6,
            CardRowKind::Overflow { .. } => 12,
        };
        widest = widest.max(chars);
    }

    let width = (60.0 + widest.min(40) as f32 * 7.0).clamp(CARD_MIN_WIDTH, CARD_MAX_WIDTH);
    let height = card_height_for_rows(rows.len());
    CardGeometryPlan {
        rows,
        width,
        height,
    }
}
