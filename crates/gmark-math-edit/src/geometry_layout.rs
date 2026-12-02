// @author kongweiguang

//! AST-to-em-rectangle layout traversal and render-only placeholder serialization.

use super::{MathRect, MathSlotGeometry};
use crate::{MathAst, MathDocument, MathNode, MathPath, MathSlot};

pub(super) fn layout_metrics(source: &str) -> (f64, f64, f64) {
    let parsed = ratex_parser::parse(source).or_else(|_| ratex_parser::parse(r"\square"));
    let Ok(nodes) = parsed else {
        return (source.chars().count() as f64 * 0.5, 0.8, 0.2);
    };
    let root = ratex_layout::layout(&nodes, &ratex_layout::LayoutOptions::default());
    (root.width, root.height, root.depth)
}

pub(super) fn render_latex(node: &MathNode) -> String {
    match node {
        MathNode::Sequence(children) if children.is_empty() => r"\square".to_owned(),
        MathNode::Sequence(children) => children.iter().map(render_latex).collect(),
        MathNode::Text(text) | MathNode::Opaque(text) => text.clone(),
        MathNode::Command { name } => format!("\\{name}"),
        MathNode::Group(content) => format!("{{{}}}", render_latex(content)),
        MathNode::Fraction {
            numerator,
            denominator,
        } => format!(
            r"\frac{{{}}}{{{}}}",
            render_latex(numerator),
            render_latex(denominator)
        ),
        MathNode::SquareRoot { index, radicand } => {
            let index = index
                .as_deref()
                .map(render_latex)
                .map(|value| format!("[{value}]"))
                .unwrap_or_default();
            format!(r"\sqrt{index}{{{}}}", render_latex(radicand))
        }
        MathNode::Delimited { pair, body } => pair.wrap_body(&render_latex(body)),
        MathNode::Superscript(value) => format!("^{{{}}}", render_latex(value)),
        MathNode::Subscript(value) => format!("_{{{}}}", render_latex(value)),
        MathNode::TextMode(content) => format!(r"\text{{{}}}", render_latex(content)),
        MathNode::Symbol { name } | MathNode::BigOperator { name } => format!("\\{name}"),
        MathNode::Accent { name, value } => format!(r"\{name}{{{}}}", render_latex(value)),
        MathNode::Environment { raw, .. } => render_environment(raw),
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

pub(super) fn collect_geometry(
    ast: &MathAst,
    node: &MathNode,
    path: &MathPath,
    rect: MathRect,
    slots: &mut Vec<MathSlotGeometry>,
    slot_boundaries: &mut Vec<(MathSlot, Vec<usize>)>,
    structural_rects: &mut Vec<(MathPath, MathRect)>,
) {
    structural_rects.push((path.clone(), rect));
    let slot = MathSlot::node(path.clone());
    if matches!(node, MathNode::Sequence(_)) {
        slots.push(MathSlotGeometry {
            slot: slot.clone(),
            rect,
        });
        slot_boundaries.push((slot.clone(), char_boundaries(&node.to_latex())));
    }
    match node {
        MathNode::Sequence(children) => {
            if children.is_empty() {
                return;
            }
            let mut x = rect.x;
            for (index, child) in children.iter().enumerate() {
                let child_width = layout_metrics(&render_latex(child)).0.max(0.12);
                let child_rect = MathRect::new(x, rect.y, child_width, rect.h.max(0.25));
                collect_geometry(
                    ast,
                    child,
                    &path.child(index),
                    child_rect,
                    slots,
                    slot_boundaries,
                    structural_rects,
                );
                x += child_width;
            }
        }
        MathNode::Environment { .. } => {
            let environment_slots = ast.environment_slots(path);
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
                slots.push(MathSlotGeometry {
                    slot: cell.clone(),
                    rect: cell_rect,
                });
                slot_boundaries.push((cell.clone(), ast_cell_boundaries(ast, &cell)));
            }
        }
        _ => {
            for (index, child) in node.children().into_iter().enumerate() {
                let child_path = path.child(index);
                let child_rect = child_rect(node, index, rect);
                collect_geometry(
                    ast,
                    child,
                    &child_path,
                    child_rect,
                    slots,
                    slot_boundaries,
                    structural_rects,
                );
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

fn ast_cell_boundaries(ast: &MathAst, slot: &MathSlot) -> Vec<usize> {
    crate::slot_source(&MathDocument::parse(ast.to_latex()), slot)
        .map_or_else(|_| vec![0], |source| char_boundaries(&source))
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
