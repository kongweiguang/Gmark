// @author kongweiguang

//! Single geometry source of truth shared by JSON Graph layout and card rendering.
//!
//! Both [`super::layout::graph_layout_with_metrics`] and [`super::cards`] consume
//! [`CardGeometryPlan`], [`CardTypographyMetrics`], and [`CardRowKind`] produced here so card
//! height, rendered row order, overflow slots, empty-container placeholders, and outgoing edge
//! anchor `from_y` coordinates can never drift apart even across 10–40px / 100–300% typography.

use std::collections::HashMap;

use crate::json_graph_model::{JsonGraphItemId, JsonGraphProjection};
use gmark_plugin_source::source_row_height_px;

pub const CARD_MIN_WIDTH: f32 = 224.0;
pub const CARD_MAX_WIDTH: f32 = 336.0;
pub const CARD_HEADER_HEIGHT: f32 = 32.0;
pub const CARD_ROW_HEIGHT: f32 = 26.0;
pub const DEFAULT_ROW_LIMIT: usize = 12;
pub const ROW_LIMIT_STEP: usize = 24;

/// Dynamic typography-derived card geometry metrics for JSON Graph layout and rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardTypographyMetrics {
    pub header_height: f32,
    pub row_height: f32,
    pub header_font_size: f32,
    pub row_font_size: f32,
    pub min_width: f32,
    pub max_width: f32,
    pub char_width: f32,
}

impl Default for CardTypographyMetrics {
    fn default() -> Self {
        Self {
            header_height: CARD_HEADER_HEIGHT,
            row_height: CARD_ROW_HEIGHT,
            header_font_size: 12.0,
            row_font_size: 11.5,
            min_width: CARD_MIN_WIDTH,
            max_width: CARD_MAX_WIDTH,
            char_width: 7.0,
        }
    }
}

impl CardTypographyMetrics {
    /// Derives card geometry metrics from theme typography (`text_size` 10–40px, `line_height` 1.0–3.0).
    ///
    /// At the default theme typography (`16.0px`, `1.625`), produces exact baseline dimensions
    /// (`32.0` header height, `26.0` row height, `224.0..=336.0` card width).
    #[must_use]
    pub fn from_typography(text_size: f32, line_height_ratio: f32) -> Self {
        let safe_size = if text_size.is_finite() {
            text_size.clamp(10.0, 40.0)
        } else {
            16.0
        };
        let safe_ratio = if line_height_ratio.is_finite() {
            line_height_ratio.clamp(1.0, 3.0)
        } else {
            1.625
        };
        let row_height = source_row_height_px(safe_size, safe_ratio).max(20.0);
        let header_height = row_height + 6.0;
        let scale = (safe_size / 16.0).clamp(0.85, 2.5);
        Self {
            header_height,
            row_height,
            header_font_size: (safe_size * 0.75).clamp(10.0, 32.0),
            row_font_size: (safe_size * 0.71875).clamp(10.0, 30.0),
            min_width: (CARD_MIN_WIDTH * scale).round(),
            max_width: (CARD_MAX_WIDTH * scale).round(),
            char_width: 7.0 * scale,
        }
    }

    /// Stable quantized cache tuple for [`super::layout::GraphLayoutKey`].
    #[must_use]
    pub fn cache_key(&self) -> (u32, u32, u32) {
        (
            (self.header_height * 10.0).round() as u32,
            (self.row_height * 10.0).round() as u32,
            (self.min_width * 10.0).round() as u32,
        )
    }
}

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

/// Computes total card height from its exact rendered body row slot count using default metrics.
#[must_use]
pub fn card_height_for_rows(row_count: usize) -> f32 {
    card_height_for_rows_with_metrics(row_count, CardTypographyMetrics::default())
}

/// Computes total card height from `row_count` and explicit `metrics`.
#[must_use]
pub fn card_height_for_rows_with_metrics(row_count: usize, metrics: CardTypographyMetrics) -> f32 {
    metrics.header_height + row_count as f32 * metrics.row_height
}

/// Computes the vertical anchor coordinate for an outgoing edge attached to body row `row_index`.
#[must_use]
pub fn card_row_center_y(card_y: f32, row_index: usize) -> f32 {
    card_row_center_y_with_metrics(card_y, row_index, CardTypographyMetrics::default())
}

/// Computes the vertical anchor coordinate for an outgoing edge using explicit `metrics`.
#[must_use]
pub fn card_row_center_y_with_metrics(
    card_y: f32,
    row_index: usize,
    metrics: CardTypographyMetrics,
) -> f32 {
    card_y + metrics.header_height + (row_index as f32 + 0.5) * metrics.row_height
}

/// Computes the vertical anchor coordinate for an incoming edge attached to a child card's header.
#[must_use]
pub fn card_header_center_y(card_y: f32) -> f32 {
    card_header_center_y_with_metrics(card_y, CardTypographyMetrics::default())
}

/// Computes the vertical anchor coordinate for an incoming edge using explicit `metrics`.
#[must_use]
pub fn card_header_center_y_with_metrics(card_y: f32, metrics: CardTypographyMetrics) -> f32 {
    card_y + metrics.header_height * 0.5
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

/// Builds the canonical [`CardGeometryPlan`] using default metrics.
#[must_use]
pub fn card_row_plan(
    graph: &JsonGraphProjection,
    node_index: usize,
    outgoing_edges: &[usize],
    row_limits: &HashMap<JsonGraphItemId, usize>,
) -> CardGeometryPlan {
    card_row_plan_with_metrics(
        graph,
        node_index,
        outgoing_edges,
        row_limits,
        CardTypographyMetrics::default(),
    )
}

/// Builds the canonical [`CardGeometryPlan`] for `graph.nodes[node_index]` under `metrics`.
#[must_use]
pub fn card_row_plan_with_metrics(
    graph: &JsonGraphProjection,
    node_index: usize,
    outgoing_edges: &[usize],
    row_limits: &HashMap<JsonGraphItemId, usize>,
    metrics: CardTypographyMetrics,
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

    let width = (60.0 + widest.min(40) as f32 * metrics.char_width)
        .clamp(metrics.min_width, metrics.max_width);
    let height = card_height_for_rows_with_metrics(rows.len(), metrics);
    CardGeometryPlan {
        rows,
        width,
        height,
    }
}
