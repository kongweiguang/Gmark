// @author kongweiguang

//! AST-to-em-rectangle layout traversal and render-only placeholder serialization.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{MathRect, MathSlotGeometry};
use crate::{MathAst, MathNode, MathPath, MathSlot};

const LAYOUT_METRICS_MAX_ENTRIES: usize = 512;

#[derive(Default)]
struct MetricsCache {
    entries: HashMap<String, ((f64, f64, f64), u64)>,
    clock: u64,
}

impl MetricsCache {
    fn get(&mut self, source: &str) -> Option<(f64, f64, f64)> {
        let next_clock = self.clock.wrapping_add(1).max(1);
        let (metrics, stamp) = self.entries.get_mut(source)?;
        self.clock = next_clock;
        *stamp = next_clock;
        Some(*metrics)
    }

    fn insert(&mut self, source: String, metrics: (f64, f64, f64)) {
        let next_clock = self.clock.wrapping_add(1).max(1);
        self.clock = next_clock;
        self.entries.insert(source, (metrics, next_clock));
        if self.entries.len() > LAYOUT_METRICS_MAX_ENTRIES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
    }
}

static LAYOUT_METRICS_CACHE: LazyLock<Mutex<MetricsCache>> =
    LazyLock::new(|| Mutex::new(MetricsCache::default()));

#[cfg(test)]
static RATE_LAYOUT_CALLS: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(super) fn rate_layout_call_count() -> usize {
    RATE_LAYOUT_CALLS.load(Ordering::Relaxed)
}

fn lock_metrics_cache() -> std::sync::MutexGuard<'static, MetricsCache> {
    match LAYOUT_METRICS_CACHE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(super) fn layout_metrics(source: &str) -> (f64, f64, f64) {
    if let Some(cached) = lock_metrics_cache().get(source) {
        return cached;
    }
    #[cfg(test)]
    RATE_LAYOUT_CALLS.fetch_add(1, Ordering::Relaxed);
    let parsed = ratex_parser::parse(source).or_else(|_| ratex_parser::parse(r"\square"));
    let metrics = match parsed {
        Ok(nodes) => {
            let root = ratex_layout::layout(&nodes, &ratex_layout::LayoutOptions::default());
            (root.width, root.height, root.depth)
        }
        Err(_) => (source.chars().count() as f64 * 0.5, 0.8, 0.2),
    };
    lock_metrics_cache().insert(source.to_owned(), metrics);
    metrics
}

/// Bottom-up snapshot of one AST subtree built in a single O(N) pass so
/// `collect_geometry` never re-serializes or re-measures nested children.
pub(super) struct RenderedSubtree {
    pub(super) render_latex: String,
    pub(super) canonical_latex: String,
    pub(super) metrics: Option<(f64, f64, f64)>,
    pub(super) children: Vec<RenderedSubtree>,
}

pub(super) fn build_rendered_subtree(node: &MathNode, measure: bool) -> RenderedSubtree {
    let (render_latex, canonical_latex, children) = match node {
        MathNode::Sequence(items) => {
            let mut children = Vec::with_capacity(items.len());
            let mut render = String::new();
            let mut canonical = String::new();
            for item in items {
                // Only direct children of a Sequence need individual horizontal width
                // measurements; compound nodes distribute space with fixed ratios.
                let sub = build_rendered_subtree(item, true);
                render.push_str(&sub.render_latex);
                canonical.push_str(&sub.canonical_latex);
                children.push(sub);
            }
            if items.is_empty() {
                render.push_str(r"\square");
            }
            (render, canonical, children)
        }
        MathNode::Text(text) | MathNode::Opaque(text) => (text.clone(), text.clone(), Vec::new()),
        MathNode::Command { name } | MathNode::Symbol { name } | MathNode::BigOperator { name } => {
            let formatted = format!("\\{name}");
            (formatted.clone(), formatted, Vec::new())
        }
        MathNode::Group(content) => {
            let sub = build_rendered_subtree(content, false);
            let render = format!("{{{}}}", sub.render_latex);
            let canonical = format!("{{{}}}", sub.canonical_latex);
            (render, canonical, vec![sub])
        }
        MathNode::Fraction {
            numerator,
            denominator,
        } => {
            let num = build_rendered_subtree(numerator, false);
            let den = build_rendered_subtree(denominator, false);
            let render = format!(r"\frac{{{}}}{{{}}}", num.render_latex, den.render_latex);
            let canonical = format!(
                r"\frac{{{}}}{{{}}}",
                num.canonical_latex, den.canonical_latex
            );
            (render, canonical, vec![num, den])
        }
        MathNode::SquareRoot { index, radicand } => {
            let mut children = Vec::with_capacity(usize::from(index.is_some()) + 1);
            let (render_index, canonical_index) = if let Some(root_index) = index.as_deref() {
                let idx = build_rendered_subtree(root_index, false);
                let ri = format!("[{}]", idx.render_latex);
                let ci = format!("[{}]", idx.canonical_latex);
                children.push(idx);
                (ri, ci)
            } else {
                (String::new(), String::new())
            };
            let rad = build_rendered_subtree(radicand, false);
            let render = format!(r"\sqrt{render_index}{{{}}}", rad.render_latex);
            let canonical = format!(r"\sqrt{canonical_index}{{{}}}", rad.canonical_latex);
            children.push(rad);
            (render, canonical, children)
        }
        MathNode::Delimited { pair, body } => {
            let sub = build_rendered_subtree(body, false);
            let render = pair.wrap_body(&sub.render_latex);
            let canonical = pair.wrap_body(&sub.canonical_latex);
            (render, canonical, vec![sub])
        }
        MathNode::Superscript(value) => {
            let sub = build_rendered_subtree(value, false);
            let render = format!("^{{{}}}", sub.render_latex);
            let canonical = match value.as_ref() {
                MathNode::Group(_) => format!("^{{{}}}", sub.canonical_latex),
                _ => format!("^{}", sub.canonical_latex),
            };
            (render, canonical, vec![sub])
        }
        MathNode::Subscript(value) => {
            let sub = build_rendered_subtree(value, false);
            let render = format!("_{{{}}}", sub.render_latex);
            let canonical = match value.as_ref() {
                MathNode::Group(_) => format!("_{{{}}}", sub.canonical_latex),
                _ => format!("_{}", sub.canonical_latex),
            };
            (render, canonical, vec![sub])
        }
        MathNode::TextMode(content) => {
            let sub = build_rendered_subtree(content, false);
            let render = format!(r"\text{{{}}}", sub.render_latex);
            let canonical = format!(r"\text{{{}}}", sub.canonical_latex);
            (render, canonical, vec![sub])
        }
        MathNode::Accent { name, value } => {
            let sub = build_rendered_subtree(value, false);
            let render = format!(r"\{name}{{{}}}", sub.render_latex);
            let canonical = format!(r"\{name}{{{}}}", sub.canonical_latex);
            (render, canonical, vec![sub])
        }
        MathNode::Environment { raw, .. } => (render_environment(raw), raw.clone(), Vec::new()),
    };
    let metrics = measure.then(|| layout_metrics(&render_latex));
    RenderedSubtree {
        render_latex,
        canonical_latex,
        metrics,
        children,
    }
}

fn render_environment(raw: &str) -> String {
    let Some(grid) = crate::environment_grid(raw) else {
        return raw.to_owned();
    };
    let mut rendered = raw.to_owned();
    for cell in grid.cells.iter().rev() {
        let Some(value) = raw.get(cell.start..cell.end) else {
            continue;
        };
        if value.trim().is_empty() {
            rendered.replace_range(cell.start..cell.end, r"\square");
        }
    }
    rendered
}

pub(super) struct GeometryCollector<'a> {
    pub(super) ast: &'a MathAst,
    pub(super) canonical_source: &'a str,
    pub(super) slots: Vec<MathSlotGeometry>,
    pub(super) slot_boundaries: Vec<(MathSlot, Vec<usize>)>,
    pub(super) structural_rects: Vec<(MathPath, MathRect)>,
}

impl GeometryCollector<'_> {
    pub(super) fn collect(
        &mut self,
        node: &MathNode,
        rendered: &RenderedSubtree,
        path: &MathPath,
        rect: MathRect,
    ) {
        self.structural_rects.push((path.clone(), rect));
        let slot = MathSlot::node(path.clone());
        if matches!(node, MathNode::Sequence(_)) {
            self.slots.push(MathSlotGeometry {
                slot: slot.clone(),
                rect,
            });
            self.slot_boundaries
                .push((slot, char_boundaries(&rendered.canonical_latex)));
        }
        match node {
            MathNode::Sequence(children) => {
                if children.is_empty() {
                    return;
                }
                let mut x = rect.x;
                for (index, (child, child_rendered)) in
                    children.iter().zip(&rendered.children).enumerate()
                {
                    let child_width = child_rendered
                        .metrics
                        .unwrap_or_else(|| layout_metrics(&child_rendered.render_latex))
                        .0
                        .max(0.12);
                    let child_rect = MathRect::new(x, rect.y, child_width, rect.h.max(0.25));
                    self.collect(child, child_rendered, &path.child(index), child_rect);
                    x += child_width;
                }
            }
            MathNode::Environment { .. } => {
                let environment_slots = self.ast.environment_slots(path);
                let max_column = environment_slots
                    .iter()
                    .filter_map(MathSlot::column)
                    .max()
                    .unwrap_or(0)
                    + 1;
                let max_row = environment_slots
                    .iter()
                    .filter_map(MathSlot::row)
                    .max()
                    .unwrap_or(0)
                    + 1;
                for cell in environment_slots {
                    let column = cell.column().unwrap_or(0);
                    let row = cell.row().unwrap_or(0);
                    let cell_rect = MathRect::new(
                        rect.x + rect.w * column as f64 / max_column as f64,
                        rect.y + rect.h * row as f64 / max_row as f64,
                        rect.w / max_column as f64,
                        rect.h / max_row as f64,
                    );
                    self.slots.push(MathSlotGeometry {
                        slot: cell.clone(),
                        rect: cell_rect,
                    });
                    let boundaries = cell_boundaries(self.canonical_source, &cell);
                    self.slot_boundaries.push((cell, boundaries));
                }
            }
            _ => {
                for (index, (child, child_rendered)) in node
                    .children()
                    .into_iter()
                    .zip(&rendered.children)
                    .enumerate()
                {
                    let child_path = path.child(index);
                    let child_rect = child_rect(node, index, rect);
                    self.collect(child, child_rendered, &child_path, child_rect);
                }
            }
        }
    }
}

fn child_rect(node: &MathNode, index: usize, rect: MathRect) -> MathRect {
    match node {
        MathNode::Fraction { .. } => {
            let half = rect.h * 0.48;
            MathRect::new(
                rect.x + rect.w * 0.12,
                rect.y + if index == 0 { 0.0 } else { half },
                rect.w * 0.76,
                half,
            )
        }
        MathNode::SquareRoot { index: Some(_), .. } if index == 0 => {
            MathRect::new(rect.x, rect.y, rect.w * 0.35, rect.h * 0.45)
        }
        MathNode::SquareRoot { index: Some(_), .. } => MathRect::new(
            rect.x + rect.w * 0.25,
            rect.y + rect.h * 0.2,
            rect.w * 0.7,
            rect.h * 0.8,
        ),
        MathNode::SquareRoot { index: None, .. } => {
            MathRect::new(rect.x + rect.w * 0.2, rect.y, rect.w * 0.8, rect.h)
        }
        MathNode::Delimited { .. } => {
            MathRect::new(rect.x + rect.w * 0.12, rect.y, rect.w * 0.76, rect.h)
        }
        MathNode::Superscript(_) => {
            MathRect::new(rect.x + rect.w * 0.2, rect.y, rect.w * 0.8, rect.h * 0.55)
        }
        MathNode::Subscript(_) => MathRect::new(
            rect.x + rect.w * 0.2,
            rect.y + rect.h * 0.45,
            rect.w * 0.8,
            rect.h * 0.55,
        ),
        _ => rect,
    }
}

fn cell_boundaries(canonical_source: &str, slot: &MathSlot) -> Vec<usize> {
    crate::environment_cell_range(canonical_source, slot)
        .ok()
        .and_then(|range| canonical_source.get(range))
        .map_or_else(|| vec![0], char_boundaries)
}

pub(super) fn char_boundaries(source: &str) -> Vec<usize> {
    let mut boundaries = source
        .char_indices()
        .map(|(offset, _)| offset)
        .collect::<Vec<_>>();
    boundaries.push(source.len());
    boundaries
}

pub(super) fn nearest_char_boundary(boundaries: &[usize], desired: usize) -> usize {
    boundaries
        .iter()
        .min_by_key(|boundary| boundary.abs_diff(desired))
        .copied()
        .unwrap_or(0)
}
