// @author kongweiguang

//! Layout normalization and SVG post-processing helpers for Mermaid graph-type diagrams (ER / State / Class / Flowchart / GitGraph).

use std::collections::HashMap;

use mermaid_rs_renderer::layout::DiagramData;
use mermaid_rs_renderer::{DiagramKind, Layout, LayoutConfig, Theme};

/// Fix `mermaid-rs-renderer`'s `render_er_node` emitting two same-position, same-size `<rect>`s for attributeless entities,
/// the later one lacking `stroke` and covering the border: merge them into a single `<rect>` keeping the header fill and the full border stroke.
pub(super) fn fix_er_header_overpaint(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut cursor = 0;

    while let Some(rel_first) = svg[cursor..].find("<rect ") {
        let first_start = cursor + rel_first;
        out.push_str(&svg[cursor..first_start]);
        let Some(first_len) = svg[first_start..].find("/>").map(|i| i + 2) else {
            out.push_str(&svg[first_start..]);
            return out;
        };
        let first_end = first_start + first_len;
        let first_tag = &svg[first_start..first_end];

        if svg[first_end..].starts_with("<rect ")
            && let Some(second_len) = svg[first_end..].find("/>").map(|i| i + 2)
        {
            let second_end = first_end + second_len;
            let second_tag = &svg[first_end..second_end];
            if let Some(merged) = try_merge_identical_er_header_rects(first_tag, second_tag) {
                out.push_str(&merged);
                cursor = second_end;
                continue;
            }
        }

        out.push_str(first_tag);
        cursor = first_end;
    }
    out.push_str(&svg[cursor..]);
    out
}

/// Mirror `render_er_node`'s row-height model exactly, eliminating the large bottom whitespace caused by `shape_size` double-counting `---` separators and large `node_padding_y`,
/// while tightening downstream entities, connectors, and total canvas height per vertical level in sync.
pub(super) fn normalize_er_entity_heights(
    layout: &mut Layout,
    theme: &Theme,
    config: &LayoutConfig,
) {
    let font_size = theme.font_size;
    let line_height = font_size * config.label_line_height;
    let header_base = (line_height + font_size * 0.6).max(line_height + 6.0);

    #[derive(Clone, Copy)]
    struct OldRect {
        y: f32,
        height: f32,
        new_height: f32,
    }

    let mut old_rects: HashMap<String, OldRect> = HashMap::new();
    let mut visible_ids: Vec<String> = Vec::new();
    let mut old_max_bottom: f32 = 0.0;

    for (id, node) in &layout.nodes {
        if node.hidden {
            continue;
        }
        let attr_count = count_er_attributes(&node.label.lines);
        let ideal_height = if attr_count == 0 {
            (line_height + font_size * 1.45).max(38.0)
        } else {
            header_base + attr_count as f32 * line_height + 4.0
        };
        let new_height = node.height.min(ideal_height).max(28.0);
        old_max_bottom = old_max_bottom.max(node.y + node.height);
        old_rects.insert(
            id.clone(),
            OldRect {
                y: node.y,
                height: node.height,
                new_height,
            },
        );
        visible_ids.push(id.clone());
    }

    if visible_ids.is_empty() {
        return;
    }

    visible_ids.sort_by(|a, b| {
        let ya = old_rects.get(a).map(|r| r.y).unwrap_or(0.0);
        let yb = old_rects.get(b).map(|r| r.y).unwrap_or(0.0);
        ya.partial_cmp(&yb).unwrap_or(std::cmp::Ordering::Equal)
    });

    struct Band {
        ids: Vec<String>,
        old_bottom: f32,
        new_bottom_unshifted: f32,
        shift_above: f32,
    }

    let mut bands: Vec<Band> = Vec::new();
    for id in visible_ids {
        let Some(&rect) = old_rects.get(&id) else {
            continue;
        };
        let rect_bottom = rect.y + rect.height;
        let rect_new_bottom = rect.y + rect.new_height;
        if let Some(last) = bands.last_mut()
            && rect.y < last.old_bottom - 1.0
        {
            last.ids.push(id);
            last.old_bottom = last.old_bottom.max(rect_bottom);
            last.new_bottom_unshifted = last.new_bottom_unshifted.max(rect_new_bottom);
        } else {
            bands.push(Band {
                ids: vec![id],
                old_bottom: rect_bottom,
                new_bottom_unshifted: rect_new_bottom,
                shift_above: 0.0,
            });
        }
    }

    let mut cumulative_shift = 0.0f32;
    let mut node_shift: HashMap<String, f32> = HashMap::new();
    let mut band_boundaries: Vec<(f32, f32)> = Vec::new();
    for band in &mut bands {
        band.shift_above = cumulative_shift;
        for id in &band.ids {
            node_shift.insert(id.clone(), cumulative_shift);
        }
        let band_shrink = (band.old_bottom - band.new_bottom_unshifted).max(0.0);
        cumulative_shift += band_shrink;
        band_boundaries.push((band.old_bottom, cumulative_shift));
    }

    if cumulative_shift <= 0.5
        && old_rects
            .values()
            .all(|r| (r.height - r.new_height).abs() <= 0.5)
    {
        return;
    }

    let bottom_margin = (layout.height - old_max_bottom).max(12.0);

    let mut new_max_bottom = 0.0f32;
    for (id, node) in &mut layout.nodes {
        let Some(&old) = old_rects.get(id) else {
            continue;
        };
        let shift = node_shift.get(id).copied().unwrap_or(0.0);
        node.y = old.y - shift;
        node.height = old.new_height;
        new_max_bottom = new_max_bottom.max(node.y + node.height);
    }

    let shift_for_y = |y: f32| -> f32 {
        let mut total = 0.0f32;
        for &(boundary_y, cum) in &band_boundaries {
            if y >= boundary_y - 1.0 {
                total = cum;
            }
        }
        total
    };

    for edge in &mut layout.edges {
        let from_old = old_rects.get(&edge.from).copied();
        let to_old = old_rects.get(&edge.to).copied();
        let from_new = layout.nodes.get(&edge.from).map(|n| (n.y, n.y + n.height));
        let to_new = layout.nodes.get(&edge.to).map(|n| (n.y, n.y + n.height));
        let point_count = edge.points.len();

        for (idx, pt) in edge.points.iter_mut().enumerate() {
            if idx == 0
                && let (Some(old), Some((ny, nbottom))) = (from_old, from_new)
            {
                if (pt.1 - (old.y + old.height)).abs() <= 3.0 {
                    pt.1 = nbottom;
                    continue;
                } else if (pt.1 - old.y).abs() <= 3.0 {
                    pt.1 = ny;
                    continue;
                } else if old.height > 1.0 && pt.1 > old.y && pt.1 < old.y + old.height {
                    let rel = (pt.1 - old.y) / old.height;
                    pt.1 = ny + rel * (nbottom - ny);
                    continue;
                }
            }
            if idx + 1 == point_count
                && let (Some(old), Some((ny, nbottom))) = (to_old, to_new)
            {
                if (pt.1 - old.y).abs() <= 3.0 {
                    pt.1 = ny;
                    continue;
                } else if (pt.1 - (old.y + old.height)).abs() <= 3.0 {
                    pt.1 = nbottom;
                    continue;
                } else if old.height > 1.0 && pt.1 > old.y && pt.1 < old.y + old.height {
                    let rel = (pt.1 - old.y) / old.height;
                    pt.1 = ny + rel * (nbottom - ny);
                    continue;
                }
            }
            pt.1 -= shift_for_y(pt.1);
        }

        if let Some(anchor) = &mut edge.label_anchor {
            if edge.points.len() == 2 {
                let (p0, p1) = (edge.points[0], edge.points[1]);
                anchor.0 = (p0.0 + p1.0) * 0.5;
                anchor.1 = (p0.1 + p1.1) * 0.5;
            } else {
                anchor.1 -= shift_for_y(anchor.1);
            }
        }
        if let Some(anchor) = &mut edge.start_label_anchor {
            anchor.1 -= shift_for_y(anchor.1);
        }
        if let Some(anchor) = &mut edge.end_label_anchor {
            anchor.1 -= shift_for_y(anchor.1);
        }
    }

    layout.height = (new_max_bottom + bottom_margin).max(1.0);
}

/// Normalize edge paths and label anchors of graph-type diagrams.
pub(super) fn normalize_graph_edge_labels(
    layout: &mut Layout,
    theme: &Theme,
    config: &LayoutConfig,
) {
    straighten_coaxial_label_detours(layout);

    let state_font_size = (theme.font_size * 0.85).max(10.0);
    let label_scale = if layout.kind == DiagramKind::State {
        (state_font_size / theme.font_size).min(1.0)
    } else {
        1.0
    };
    let (pad_x, pad_y) = match layout.kind {
        DiagramKind::Requirement => (
            config.requirement.edge_label_padding_x,
            config.requirement.edge_label_padding_y,
        ),
        DiagramKind::State => (3.0, 1.6),
        DiagramKind::Flowchart => (4.5, 2.2),
        _ => (4.0, 2.0),
    };

    let edge_label_box = |edge: &mermaid_rs_renderer::layout::EdgeLayout| -> Option<(f32, f32)> {
        let label = edge.label.as_ref()?;
        let w = label.width * label_scale + pad_x * 2.0;
        let h = label.height * label_scale + pad_y * 2.0;
        (w > 0.5 && h > 0.5).then_some((w, h))
    };

    let initial_label_rects: Vec<Option<(f32, f32, f32, f32)>> = layout
        .edges
        .iter()
        .map(|edge| {
            let (w, h) = edge_label_box(edge)?;
            let (cx, cy) = edge.label_anchor?;
            Some((cx - w * 0.5, cy - h * 0.5, cx + w * 0.5, cy + h * 0.5))
        })
        .collect();

    const CLEARANCE_X: f32 = 14.0;
    const CANVAS_PAD_X: f32 = 16.0;
    let mut modified = false;

    for idx in 0..layout.edges.len() {
        let Some((box_w, box_h)) = edge_label_box(&layout.edges[idx]) else {
            continue;
        };
        let pts = &layout.edges[idx].points;
        if pts.len() < 4 {
            continue;
        }
        let first_mid_x = pts[1].0;
        let last_mid_idx = pts.len() - 2;
        if !pts[1..=last_mid_idx]
            .iter()
            .all(|p| (p.0 - first_mid_x).abs() <= 2.5)
        {
            continue;
        }
        let seg_top_y = pts[1].1.min(pts[last_mid_idx].1);
        let seg_bot_y = pts[1].1.max(pts[last_mid_idx].1);
        if seg_bot_y - seg_top_y < box_h * 0.75 {
            continue;
        }

        let (Some(from_node), Some(to_node)) = (
            layout.nodes.get(&layout.edges[idx].from),
            layout.nodes.get(&layout.edges[idx].to),
        ) else {
            continue;
        };
        let endpoints_min_x = from_node.x.min(to_node.x);
        let endpoints_max_r = (from_node.x + from_node.width).max(to_node.x + to_node.width);
        let is_left_detour = first_mid_x < endpoints_min_x - 2.0;
        let is_right_detour = first_mid_x > endpoints_max_r + 2.0;
        if !is_left_detour && !is_right_detour {
            continue;
        }

        let mid_y = (seg_top_y + seg_bot_y) * 0.5;
        let y_min = mid_y - box_h * 0.5 - 4.0;
        let y_max = mid_y + box_h * 0.5 + 4.0;
        let half_w = box_w * 0.5;

        if is_left_detour {
            let mut obstacle_left = endpoints_min_x;
            for node in layout.nodes.values() {
                if node.hidden {
                    continue;
                }
                if node.y <= y_max && node.y + node.height >= y_min {
                    obstacle_left = obstacle_left.min(node.x);
                }
            }
            for (other_idx, rect) in initial_label_rects.iter().enumerate() {
                if other_idx == idx {
                    continue;
                }
                if let Some((ox1, oy1, _, oy2)) = rect
                    && *oy1 <= y_max
                    && *oy2 >= y_min
                {
                    obstacle_left = obstacle_left.min(*ox1);
                }
            }
            let safe_lane_x = obstacle_left - CLEARANCE_X - half_w;
            let needs_widen = first_mid_x > safe_lane_x;
            let anchor_off_lane = layout.edges[idx]
                .label_anchor
                .map(|(ax, _)| (ax - first_mid_x).abs() > 2.0)
                .unwrap_or(true);
            if needs_widen || anchor_off_lane {
                let target_x = first_mid_x.min(safe_lane_x);
                let edge = &mut layout.edges[idx];
                let end_mid = edge.points.len() - 2;
                for pt in &mut edge.points[1..=end_mid] {
                    pt.0 = target_x;
                }
                edge.label_anchor = Some((target_x, mid_y));
                modified = true;
            }
        } else if is_right_detour {
            let mut obstacle_right = endpoints_max_r;
            for node in layout.nodes.values() {
                if node.hidden {
                    continue;
                }
                if node.y <= y_max && node.y + node.height >= y_min {
                    obstacle_right = obstacle_right.max(node.x + node.width);
                }
            }
            for (other_idx, rect) in initial_label_rects.iter().enumerate() {
                if other_idx == idx {
                    continue;
                }
                if let Some((_, oy1, ox2, oy2)) = rect
                    && *oy1 <= y_max
                    && *oy2 >= y_min
                {
                    obstacle_right = obstacle_right.max(*ox2);
                }
            }
            let safe_lane_x = obstacle_right + CLEARANCE_X + half_w;
            let needs_widen = first_mid_x < safe_lane_x;
            let anchor_off_lane = layout.edges[idx]
                .label_anchor
                .map(|(ax, _)| (ax - first_mid_x).abs() > 2.0)
                .unwrap_or(true);
            if needs_widen || anchor_off_lane {
                let target_x = first_mid_x.max(safe_lane_x);
                let edge = &mut layout.edges[idx];
                let end_mid = edge.points.len() - 2;
                for pt in &mut edge.points[1..=end_mid] {
                    pt.0 = target_x;
                }
                edge.label_anchor = Some((target_x, mid_y));
                modified = true;
            }
        }
    }

    if !modified {
        return;
    }

    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    for node in layout.nodes.values() {
        if node.hidden {
            continue;
        }
        min_x = min_x.min(node.x);
        max_x = max_x.max(node.x + node.width);
    }
    for sub in &layout.subgraphs {
        min_x = min_x.min(sub.x);
        max_x = max_x.max(sub.x + sub.width);
    }
    for edge in &layout.edges {
        for &(px, _) in &edge.points {
            min_x = min_x.min(px);
            max_x = max_x.max(px);
        }
        if let (Some((w, _)), Some((ax, _))) = (edge_label_box(edge), edge.label_anchor) {
            min_x = min_x.min(ax - w * 0.5);
            max_x = max_x.max(ax + w * 0.5);
        }
    }

    if min_x < CANVAS_PAD_X {
        let shift_x = CANVAS_PAD_X - min_x;
        for node in layout.nodes.values_mut() {
            node.x += shift_x;
        }
        for sub in &mut layout.subgraphs {
            sub.x += shift_x;
        }
        for edge in &mut layout.edges {
            for pt in &mut edge.points {
                pt.0 += shift_x;
            }
            if let Some(a) = &mut edge.label_anchor {
                a.0 += shift_x;
            }
            if let Some(a) = &mut edge.start_label_anchor {
                a.0 += shift_x;
            }
            if let Some(a) = &mut edge.end_label_anchor {
                a.0 += shift_x;
            }
        }
        if let DiagramData::Graph { state_notes } = &mut layout.diagram {
            for note in state_notes {
                note.x += shift_x;
            }
        }
        layout.width += shift_x;
        max_x += shift_x;
    }

    if max_x + CANVAS_PAD_X > layout.width {
        layout.width = max_x + CANVAS_PAD_X;
    }
}

fn straighten_coaxial_label_detours(layout: &mut Layout) {
    let mut directed_pair_counts: HashMap<(String, String), usize> = HashMap::new();
    for edge in &layout.edges {
        *directed_pair_counts
            .entry((edge.from.clone(), edge.to.clone()))
            .or_insert(0) += 1;
    }

    for edge in &mut layout.edges {
        if edge.from == edge.to || edge.points.len() < 4 {
            continue;
        }
        if directed_pair_counts
            .get(&(edge.from.clone(), edge.to.clone()))
            .copied()
            .unwrap_or(0)
            > 1
        {
            continue;
        }
        let (Some(from_node), Some(to_node)) =
            (layout.nodes.get(&edge.from), layout.nodes.get(&edge.to))
        else {
            continue;
        };
        let Some(&start) = edge.points.first() else {
            continue;
        };
        let Some(&end) = edge.points.last() else {
            continue;
        };

        let is_vertical_opposing = (start.0 - end.0).abs() <= 2.5
            && (start.1 - end.1).abs() >= 24.0
            && (((start.1 - (from_node.y + from_node.height)).abs() <= 2.5
                && (end.1 - to_node.y).abs() <= 2.5)
                || ((start.1 - from_node.y).abs() <= 2.5
                    && (end.1 - (to_node.y + to_node.height)).abs() <= 2.5));

        if is_vertical_opposing {
            let line_x = (start.0 + end.0) * 0.5;
            let min_y = start.1.min(end.1);
            let max_y = start.1.max(end.1);
            let blocked_by_node = layout.nodes.iter().any(|(id, n)| {
                !n.hidden
                    && id != &edge.from
                    && id != &edge.to
                    && n.x - 4.0 <= line_x
                    && n.x + n.width + 4.0 >= line_x
                    && n.y + n.height > min_y + 2.0
                    && n.y < max_y - 2.0
            });
            if !blocked_by_node {
                edge.points = vec![(line_x, start.1), (line_x, end.1)];
                if edge.label.is_some() {
                    edge.label_anchor = Some((line_x, (start.1 + end.1) * 0.5));
                }
                continue;
            }
        }

        let is_horizontal_opposing = (start.1 - end.1).abs() <= 2.5
            && (start.0 - end.0).abs() >= 24.0
            && (((start.0 - (from_node.x + from_node.width)).abs() <= 2.5
                && (end.0 - to_node.x).abs() <= 2.5)
                || ((start.0 - from_node.x).abs() <= 2.5
                    && (end.0 - (to_node.x + to_node.width)).abs() <= 2.5));

        if is_horizontal_opposing {
            let line_y = (start.1 + end.1) * 0.5;
            let min_x = start.0.min(end.0);
            let max_x = start.0.max(end.0);
            let blocked_by_node = layout.nodes.iter().any(|(id, n)| {
                !n.hidden
                    && id != &edge.from
                    && id != &edge.to
                    && n.y - 4.0 <= line_y
                    && n.y + n.height + 4.0 >= line_y
                    && n.x + n.width > min_x + 2.0
                    && n.x < max_x - 2.0
            });
            if !blocked_by_node {
                edge.points = vec![(start.0, line_y), (end.0, line_y)];
                if edge.label.is_some() {
                    edge.label_anchor = Some(((start.0 + end.0) * 0.5, line_y));
                }
            }
        }
    }
}

/// Fix the visual conflict in horizontal GitGraph where an angled commit label at a fork point (e.g. `init`) sits directly on the downward vertical branch line.
pub(super) fn normalize_gitgraph_commit_labels(
    gitgraph: &mut mermaid_rs_renderer::layout::GitGraphLayout,
) {
    if !matches!(
        gitgraph.direction,
        mermaid_rs_renderer::ir::Direction::LeftRight
            | mermaid_rs_renderer::ir::Direction::RightLeft
    ) {
        return;
    }

    let arrow_starts_downward_from = |cx: f32, cy: f32| -> bool {
        gitgraph.arrows.iter().any(|arrow| {
            let mut nums = arrow
                .path
                .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f32>().ok());
            let (Some(x0), Some(y0), Some(x1), Some(y1)) =
                (nums.next(), nums.next(), nums.next(), nums.next())
            else {
                return false;
            };
            (x0 - cx).abs() <= 1.5
                && (y0 - cy).abs() <= 1.5
                && (x1 - cx).abs() <= 1.5
                && y1 > cy + 8.0
        })
    };

    for commit in &mut gitgraph.commits {
        if !arrow_starts_downward_from(commit.x, commit.y) {
            continue;
        }
        if let Some(label) = &mut commit.label
            && let Some(tf) = &mut label.transform
            && tf.rotate_deg < -1.0
        {
            tf.translate_x -= 13.0;
            tf.translate_y += 2.0;
        }
    }
}

/// Polish edge-label backing boxes `<rect data-edge-id=...>`: unify 4px corner radius and raise backing opacity so connectors cannot dirty them through.
pub(super) fn polish_edge_label_rects(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut cursor = 0;
    while let Some(rel) = svg[cursor..].find("<rect data-edge-id=") {
        let start = cursor + rel;
        out.push_str(&svg[cursor..start]);
        let Some(end) = svg[start..].find("/>").map(|i| start + i + 2) else {
            out.push_str(&svg[start..]);
            return out;
        };
        let tag = &svg[start..end];
        let mut updated = tag.replace("rx=\"2\" ry=\"2\"", "rx=\"4\" ry=\"4\"");
        if !updated.contains("fill-opacity=\"0.00\"") {
            updated = updated
                .replace("fill-opacity=\"0.70\"", "fill-opacity=\"0.96\"")
                .replace("fill-opacity=\"0.85\"", "fill-opacity=\"0.96\"")
                .replace("fill-opacity=\"0.90\"", "fill-opacity=\"0.96\"")
                .replace("stroke-opacity=\"0.25\"", "stroke-opacity=\"0.22\"")
                .replace("stroke-opacity=\"0.35\"", "stroke-opacity=\"0.22\"")
                .replace("stroke-opacity=\"0.40\"", "stroke-opacity=\"0.22\"")
                .replace("stroke-opacity=\"0.45\"", "stroke-opacity=\"0.22\"");
        }
        out.push_str(&updated);
        cursor = end;
    }
    out.push_str(&svg[cursor..]);
    out
}

fn count_er_attributes(lines: &[String]) -> usize {
    if lines.len() <= 1 {
        return 0;
    }
    lines[1..]
        .iter()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && trimmed != "---"
        })
        .count()
}

fn try_merge_identical_er_header_rects(outer: &str, inner: &str) -> Option<String> {
    if !outer.contains("stroke=") || inner.contains("stroke=") {
        return None;
    }
    let outer_geom = extract_rect_geometry(outer)?;
    let inner_geom = extract_rect_geometry(inner)?;
    if outer_geom == inner_geom {
        let header_fill = extract_attr(inner, "fill")?;
        let fill_marker = "fill=\"";
        let fill_start = outer.find(fill_marker)? + fill_marker.len();
        let fill_len = outer[fill_start..].find('"')?;
        let fill_end = fill_start + fill_len;
        return Some(format!(
            "{}{}{}",
            &outer[..fill_start],
            header_fill,
            &outer[fill_end..]
        ));
    }

    if outer_geom.0 == inner_geom.0 && outer_geom.1 == inner_geom.1 && outer_geom.2 == inner_geom.2
    {
        let x: f32 = inner_geom.0.parse().ok()?;
        let y: f32 = inner_geom.1.parse().ok()?;
        let w: f32 = inner_geom.2.parse().ok()?;
        let h: f32 = inner_geom.3.parse().ok()?;
        let header_fill = extract_attr(inner, "fill")?;
        let inset = 0.75;
        let iw = (w - inset * 2.0).max(1.0);
        let ih = (h - inset).max(1.0);
        let inset_header = format!(
            "<rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" rx=\"5.2\" ry=\"5.2\" fill=\"{header_fill}\"/>",
            x + inset,
            y + inset,
            iw,
            ih
        );
        return Some(format!("{outer}{inset_header}"));
    }

    None
}

fn extract_rect_geometry(tag: &str) -> Option<(&str, &str, &str, &str)> {
    Some((
        extract_attr(tag, "x")?,
        extract_attr(tag, "y")?,
        extract_attr(tag, "width")?,
        extract_attr(tag, "height")?,
    ))
}

fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!(" {name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let len = tag[start..].find('"')?;
    Some(&tag[start..start + len])
}
