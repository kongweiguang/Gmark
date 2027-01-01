// @author kongweiguang

//! Pure, backend-agnostic hierarchical layout engine for JSON Graph projections.
//!
//! Exposed publicly so both the interactive GPUI canvas and `benches/json_graph_layout.rs`
//! exercise the exact same layout computation without duplicating source paths.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::json_graph_model::{JsonGraphItemId, JsonGraphProjection};

pub use super::camera::{
    edge_intersects_viewport, fit_camera, node_intersects_viewport, zoom_camera_around_point,
};
pub use super::geometry::{
    CARD_HEADER_HEIGHT, CARD_MAX_WIDTH, CARD_MIN_WIDTH, CARD_ROW_HEIGHT, CardGeometryPlan,
    CardRowKind, CardTypographyMetrics, DEFAULT_ROW_LIMIT, ROW_LIMIT_STEP, card_header_center_y,
    card_header_center_y_with_metrics, card_height_for_rows, card_height_for_rows_with_metrics,
    card_row_center_y, card_row_center_y_with_metrics, card_row_plan, card_row_plan_with_metrics,
    row_limit, visible_row_count,
};

use super::geometry::outgoing_edge_indices;

pub const COLUMN_GAP: f32 = 112.0;
pub const ROW_GAP: f32 = 20.0;
pub const CANVAS_PADDING: f32 = 64.0;
pub const MIN_ZOOM: f32 = 0.35;
pub const READABLE_MIN_ZOOM: f32 = 0.78;
pub const SEARCH_REVEAL_ZOOM: f32 = 0.9;
pub const MAX_ZOOM: f32 = 2.0;
pub const SMALL_GRAPH_NODE_LIMIT: usize = 80;
pub const INITIAL_VISIBLE_NODE_BUDGET: usize = 120;
pub const INITIAL_DEPTH_LIMIT: usize = 6;
pub const VIEWPORT_OVERSCAN: f32 = 200.0;

/// Positioned card geometry for one visible JSON Graph node.
#[derive(Clone, Debug, PartialEq)]
pub struct PositionedGraphNode {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub branch: Option<usize>,
}

/// Positioned cubic-bezier endpoint geometry for one visible JSON Graph edge.
#[derive(Clone, Debug, PartialEq)]
pub struct PositionedGraphEdge {
    pub edge_index: usize,
    pub from_index: usize,
    pub to_index: usize,
    pub from_x: f32,
    pub from_y: f32,
    pub to_x: f32,
    pub to_y: f32,
}

/// Complete laid-out graph geometry, parent/child topology, and per-node card row plans.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphLayout {
    pub nodes: Vec<PositionedGraphNode>,
    pub edges: Vec<PositionedGraphEdge>,
    pub width: f32,
    pub height: f32,
    pub metrics: CardTypographyMetrics,
    pub parent_by_node: Vec<Option<usize>>,
    pub children_by_node: Vec<Vec<usize>>,
    pub visible_order: Vec<usize>,
    pub card_rows_by_node: Vec<Vec<CardRowKind>>,
}

impl GraphLayout {
    /// Returns the single-source-of-truth body row plan used to size `node_index` and anchor its
    /// outgoing edges.
    #[must_use]
    pub fn card_rows(&self, node_index: usize) -> &[CardRowKind] {
        self.card_rows_by_node
            .get(node_index)
            .map_or(&[], Vec::as_slice)
    }
}

/// Memoization key capturing all inputs that affect [`graph_layout_with_metrics`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphLayoutKey {
    document_epoch: u64,
    revision: u64,
    generation: u64,
    metrics_key: (u32, u32, u32),
    collapsed: Vec<String>,
    row_limits: Vec<(String, usize)>,
}

impl GraphLayoutKey {
    /// Constructs a canonical layout cache key from revision metadata and fold/row state.
    #[must_use]
    pub fn new(
        document_epoch: u64,
        revision: u64,
        generation: u64,
        collapsed: &HashSet<Arc<str>>,
        row_limits: &HashMap<JsonGraphItemId, usize>,
    ) -> Self {
        Self::with_metrics(
            document_epoch,
            revision,
            generation,
            CardTypographyMetrics::default(),
            collapsed,
            row_limits,
        )
    }

    /// Constructs a canonical layout cache key including active typography metrics.
    #[must_use]
    pub fn with_metrics(
        document_epoch: u64,
        revision: u64,
        generation: u64,
        metrics: CardTypographyMetrics,
        collapsed: &HashSet<Arc<str>>,
        row_limits: &HashMap<JsonGraphItemId, usize>,
    ) -> Self {
        let mut collapsed = collapsed
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        collapsed.sort_unstable();
        let mut row_limits = row_limits
            .iter()
            .map(|(id, limit)| (id.as_str().to_owned(), *limit))
            .collect::<Vec<_>>();
        row_limits.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        Self {
            document_epoch,
            revision,
            generation,
            metrics_key: metrics.cache_key(),
            collapsed,
            row_limits,
        }
    }
}

/// Cached [`GraphLayout`] paired with its [`GraphLayoutKey`].
#[derive(Clone, Debug)]
pub struct GraphLayoutCache {
    pub key: GraphLayoutKey,
    pub layout: Arc<GraphLayout>,
}

/// Computes an initial collapsed-node set so large graphs open within the readable node budget.
#[must_use]
pub fn initial_collapsed_items(
    graph: &JsonGraphProjection,
    row_limits: &HashMap<JsonGraphItemId, usize>,
) -> Vec<Arc<str>> {
    if graph.nodes.len() <= SMALL_GRAPH_NODE_LIMIT {
        return Vec::new();
    }
    let index_by_id = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect::<HashMap<_, _>>();
    let outgoing = outgoing_edge_indices(graph, &index_by_id);
    let mut parent = vec![None; graph.nodes.len()];
    for edge in graph.edges.iter() {
        if let (Some(from), Some(to)) = (
            index_by_id.get(edge.from.as_str()),
            index_by_id.get(edge.to.as_str()),
        ) {
            parent[*to] = Some(*from);
        }
    }
    let roots = parent
        .iter()
        .enumerate()
        .filter_map(|(index, parent)| parent.is_none().then_some(index))
        .collect::<Vec<_>>();
    let mut visible_count = roots.len();
    let mut collapsed = Vec::new();
    let mut queue = roots
        .into_iter()
        .map(|root| (root, 0usize))
        .collect::<VecDeque<_>>();
    while let Some((index, depth)) = queue.pop_front() {
        let plan = card_row_plan(graph, index, &outgoing[index], row_limits);
        let children = plan
            .rows
            .into_iter()
            .filter_map(|row| match row {
                CardRowKind::ChildEdge(edge_index) => index_by_id
                    .get(graph.edges[edge_index].to.as_str())
                    .copied(),
                CardRowKind::Field(_)
                | CardRowKind::EmptyPlaceholder
                | CardRowKind::Overflow { .. } => None,
            })
            .collect::<Vec<_>>();
        if children.is_empty() {
            continue;
        }
        if depth >= INITIAL_DEPTH_LIMIT
            || visible_count.saturating_add(children.len()) > INITIAL_VISIBLE_NODE_BUDGET
        {
            collapsed.push(Arc::from(graph.nodes[index].id.as_str()));
            continue;
        }
        visible_count += children.len();
        queue.extend(children.into_iter().map(|child| (child, depth + 1)));
    }
    collapsed
}

/// Computes left-to-right hierarchical node and edge coordinates using default metrics.
#[must_use]
pub fn graph_layout(
    graph: &JsonGraphProjection,
    collapsed: &HashSet<Arc<str>>,
    row_limits: &HashMap<JsonGraphItemId, usize>,
) -> GraphLayout {
    graph_layout_with_metrics(
        graph,
        collapsed,
        row_limits,
        CardTypographyMetrics::default(),
    )
}

/// Computes left-to-right hierarchical node and edge coordinates under explicit [`CardTypographyMetrics`].
#[must_use]
pub fn graph_layout_with_metrics(
    graph: &JsonGraphProjection,
    collapsed: &HashSet<Arc<str>>,
    row_limits: &HashMap<JsonGraphItemId, usize>,
    metrics: CardTypographyMetrics,
) -> GraphLayout {
    if graph.nodes.is_empty() {
        return GraphLayout {
            metrics,
            ..GraphLayout::default()
        };
    }
    let index_by_id = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect::<HashMap<_, _>>();
    let outgoing = outgoing_edge_indices(graph, &index_by_id);

    // Record every edge's parent up front so children hidden behind "+N more…" stay hidden instead
    // of detaching into orphan root cards in column 0.
    let mut parent = vec![None; graph.nodes.len()];
    for edge in graph.edges.iter() {
        if let (Some(&from), Some(&to)) = (
            index_by_id.get(edge.from.as_str()),
            index_by_id.get(edge.to.as_str()),
        ) {
            parent[to] = Some(from);
        }
    }

    let mut children = vec![Vec::new(); graph.nodes.len()];
    let mut sizes = Vec::with_capacity(graph.nodes.len());
    let mut card_rows_by_node = Vec::with_capacity(graph.nodes.len());
    let mut row_by_edge = HashMap::new();

    for (node_index, node_children) in children.iter_mut().enumerate() {
        let plan = card_row_plan_with_metrics(
            graph,
            node_index,
            &outgoing[node_index],
            row_limits,
            metrics,
        );
        for (row_index, row) in plan.rows.iter().copied().enumerate() {
            let CardRowKind::ChildEdge(edge_index) = row else {
                continue;
            };
            let Some(&child) = index_by_id.get(graph.edges[edge_index].to.as_str()) else {
                continue;
            };
            node_children.push(child);
            row_by_edge.insert(edge_index, row_index);
        }
        sizes.push((plan.width, plan.height));
        card_rows_by_node.push(plan.rows);
    }

    let roots = parent
        .iter()
        .enumerate()
        .filter_map(|(index, parent)| parent.is_none().then_some(index))
        .collect::<Vec<_>>();
    let mut visible = vec![false; graph.nodes.len()];
    let mut depth = vec![0usize; graph.nodes.len()];
    let mut branch = vec![None; graph.nodes.len()];
    let mut stack = roots
        .iter()
        .rev()
        .map(|root| (*root, false))
        .collect::<Vec<_>>();
    let mut postorder = Vec::new();
    while let Some((index, visited)) = stack.pop() {
        if visited {
            postorder.push(index);
            continue;
        }
        visible[index] = true;
        stack.push((index, true));
        if collapsed.contains(graph.nodes[index].id.as_str()) {
            continue;
        }
        for (ordinal, child) in children[index].iter().copied().enumerate().rev() {
            depth[child] = depth[index].saturating_add(1);
            branch[child] = branch[index].or(Some(ordinal));
            stack.push((child, false));
        }
    }

    let mut subtree_height = vec![0.0f32; graph.nodes.len()];
    for index in postorder.iter().copied() {
        let visible_children = children[index]
            .iter()
            .copied()
            .filter(|child| visible[*child])
            .collect::<Vec<_>>();
        let children_height = visible_children
            .iter()
            .map(|child| subtree_height[*child])
            .sum::<f32>()
            + ROW_GAP * visible_children.len().saturating_sub(1) as f32;
        subtree_height[index] = sizes[index].1.max(children_height);
    }
    let mut max_width_by_depth = Vec::<f32>::new();
    for (index, node_depth) in depth.iter().copied().enumerate() {
        if !visible[index] {
            continue;
        }
        if max_width_by_depth.len() <= node_depth {
            max_width_by_depth.resize(node_depth + 1, 0.0);
        }
        max_width_by_depth[node_depth] = max_width_by_depth[node_depth].max(sizes[index].0);
    }
    let mut x_by_depth = Vec::with_capacity(max_width_by_depth.len());
    let mut x = CANVAS_PADDING;
    for width in max_width_by_depth {
        x_by_depth.push(x);
        x += width + COLUMN_GAP;
    }
    let mut positions = vec![None; graph.nodes.len()];
    let mut root_top = CANVAS_PADDING;
    let mut queue = roots
        .iter()
        .map(|root| {
            let top = root_top;
            root_top += subtree_height[*root] + ROW_GAP;
            (*root, top)
        })
        .collect::<VecDeque<_>>();
    while let Some((index, subtree_top)) = queue.pop_front() {
        if !visible[index] {
            continue;
        }
        let (width, height) = sizes[index];
        let y = subtree_top + (subtree_height[index] - height) * 0.5;
        positions[index] = Some(PositionedGraphNode {
            index,
            x: x_by_depth[depth[index]],
            y,
            width,
            height,
            branch: branch[index],
        });
        let mut child_top = subtree_top;
        for child in children[index]
            .iter()
            .copied()
            .filter(|child| visible[*child])
        {
            queue.push_back((child, child_top));
            child_top += subtree_height[child] + ROW_GAP;
        }
    }

    let nodes = positions.iter().flatten().cloned().collect::<Vec<_>>();
    let mut edges = Vec::new();
    for (edge_index, edge) in graph.edges.iter().enumerate() {
        let (Some(from_index), Some(to_index), Some(row_index)) = (
            index_by_id.get(edge.from.as_str()).copied(),
            index_by_id.get(edge.to.as_str()).copied(),
            row_by_edge.get(&edge_index).copied(),
        ) else {
            continue;
        };
        let (Some(from), Some(to)) = (&positions[from_index], &positions[to_index]) else {
            continue;
        };
        edges.push(PositionedGraphEdge {
            edge_index,
            from_index,
            to_index,
            from_x: from.x + from.width,
            from_y: card_row_center_y_with_metrics(from.y, row_index, metrics),
            to_x: to.x,
            to_y: card_header_center_y_with_metrics(to.y, metrics),
        });
    }
    let width = nodes
        .iter()
        .map(|node| node.x + node.width)
        .fold(0.0, f32::max)
        + CANVAS_PADDING;
    let height = nodes
        .iter()
        .map(|node| node.y + node.height)
        .fold(0.0, f32::max)
        + CANVAS_PADDING;
    let visible_order = nodes.iter().map(|node| node.index).collect::<Vec<_>>();
    GraphLayout {
        nodes,
        edges,
        width,
        height,
        metrics,
        parent_by_node: parent,
        children_by_node: children,
        visible_order,
        card_rows_by_node,
    }
}
