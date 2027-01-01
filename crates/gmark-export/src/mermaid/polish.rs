// @author kongweiguang

//! Mermaid layout-level style normalization and lightweight SVG polishing.
//!
//! Prefer rewriting each diagram's colors and styles directly at the `mermaid_rs_renderer::Layout` structural layer (zero string fragility),
//! and post-process only the few properties hardcoded inside `render_svg` that `Theme`/`LayoutConfig` cannot override (hardcoded light-grey grid lines,
//! hardcoded bright quadrant/timeline backgrounds, blunt 3px corner radii, and the ER attributeless-entity header occluding the border defect) with precise post-processing.

#[path = "polish_graph.rs"]
mod graph;

use mermaid_rs_renderer::layout::DiagramData;
use mermaid_rs_renderer::{DiagramKind, Layout, LayoutConfig, Theme};

use self::graph::{
    fix_er_header_overpaint, normalize_er_entity_heights, normalize_gitgraph_commit_labels,
    normalize_graph_edge_labels, polish_edge_label_rects,
};
use super::palette::{MermaidPalette, blend_rgb, rgb_to_hex};

/// Dynamic geometry parameters for trimming Gantt grid lines, avoiding hardcoded coordinate offsets under any font size or group-less scenario.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GanttTrimBounds {
    pub(crate) old_full_w: f32,
    pub(crate) chart_right: f32,
    pub(crate) left_accent_w: f32,
}

/// Between `compute_layout` and `render_svg`, converge each diagram's layout colors and geometry anomalies into unified rules.
pub(crate) fn unify_layout_theme(
    layout: &mut Layout,
    palette: MermaidPalette,
    theme: &Theme,
    config: &LayoutConfig,
) {
    // ER entities: unify solid card base colors and fix the large bottom whitespace caused by `shape_size` disagreeing with `render_er_node` row-height estimation.
    if layout.kind == DiagramKind::Er {
        let surface_hex = rgb_to_hex(palette.surface);
        for node in layout.nodes.values_mut() {
            if node.style.fill.is_none() {
                node.style.fill = Some(surface_hex.clone());
            }
        }
        normalize_er_entity_heights(layout, theme, config);
    }

    // Graph-type diagrams (State / Class / ER / Flowchart): ensure the lanes and labels of outer folding edges (e.g. state fallback edges)
    // are never squeezed into trunk edge labels or node borders by left-canvas clamping, and the left/right canvas margins expand in sync without clipping.
    if matches!(
        layout.kind,
        DiagramKind::State | DiagramKind::Class | DiagramKind::Er | DiagramKind::Flowchart
    ) {
        normalize_graph_edge_labels(layout, theme, config);
    }

    let soft_series = palette.soft_series_8();
    let line_series = palette.soft_accent_line_series_6();
    let mut updated_layout_size: Option<(f32, f32)> = None;

    match &mut layout.diagram {
        DiagramData::Gantt(gantt) => {
            // Gantt groups use restrained zebra striping and theme-colored stripes, rejecting random 180-degree hue rotation and glaring white patches.
            let band_even = rgb_to_hex(palette.surface_subtle);
            let band_odd = rgb_to_hex(palette.surface);
            for (idx, section) in gantt.sections.iter_mut().enumerate() {
                section.color = rgb_to_hex(line_series[idx % line_series.len()]);
                section.band_color = if idx.is_multiple_of(2) {
                    band_even.clone()
                } else {
                    band_odd.clone()
                };
            }
            for task in &mut gantt.tasks {
                // Match group ranges by task-row center Y, avoiding mismatch when a first row's top edge coincides with the previous group's bottom edge.
                let task_mid_y = task.y + gantt.row_height * 0.5;
                let section_idx = gantt
                    .sections
                    .iter()
                    .position(|s| task_mid_y >= s.y && task_mid_y <= s.y + s.height)
                    .unwrap_or(0);
                task.color = rgb_to_hex(palette.gantt_task_rgb(task.status, section_idx));
            }
            if let Some(new_w) = normalize_gantt_layout(gantt, theme) {
                updated_layout_size = Some((new_w, layout.height));
            }
        }
        DiagramData::Journey(journey) => {
            for (idx, actor) in journey.actors.iter_mut().enumerate() {
                actor.color = rgb_to_hex(soft_series[idx % soft_series.len()]);
            }
            for (idx, section) in journey.sections.iter_mut().enumerate() {
                section.color = rgb_to_hex(soft_series[idx % soft_series.len()]);
            }
            for task in &mut journey.tasks {
                if let Some(score) = task.score {
                    // Map score ranges to theme semantic colors and control base luminance so `primary_text_color` score numbers stay clearly readable.
                    let semantic = if score >= 4.5 {
                        palette.series[1] // tip / positive
                    } else if score >= 3.0 {
                        palette.series[3] // warning / neutral
                    } else {
                        palette.series[4] // caution / friction
                    };
                    task.score_color = rgb_to_hex(palette.readable_badge_fill(semantic));
                } else {
                    task.score_color = rgb_to_hex(palette.surface_subtle);
                }
            }
            normalize_journey_layout(journey, theme);
            updated_layout_size = Some((journey.width, journey.height));
        }
        DiagramData::Pie(pie) => {
            let new_w = normalize_pie_width(pie, layout.width, theme);
            updated_layout_size = Some((new_w, layout.height));
        }
        DiagramData::GitGraph(gitgraph) => {
            normalize_gitgraph_commit_labels(gitgraph);
        }
        DiagramData::Quadrant(quad) => {
            for (idx, point) in quad.points.iter_mut().enumerate() {
                point.color = rgb_to_hex(soft_series[idx % soft_series.len()]);
            }
        }
        DiagramData::XYChart(xy) => {
            for (idx, bar) in xy.bars.iter_mut().enumerate() {
                bar.color = rgb_to_hex(soft_series[idx % soft_series.len()]);
            }
            for (idx, line) in xy.lines.iter_mut().enumerate() {
                line.color = rgb_to_hex(soft_series[(idx + 1) % soft_series.len()]);
            }
        }
        DiagramData::Sankey(sankey) => {
            for (idx, node) in sankey.nodes.iter_mut().enumerate() {
                node.color = rgb_to_hex(soft_series[idx % soft_series.len()]);
            }
            for link in &mut sankey.links {
                if let Some(src) = sankey.nodes.iter().find(|n| n.id == link.source) {
                    link.color_start = src.color.clone();
                }
                if let Some(dst) = sankey.nodes.iter().find(|n| n.id == link.target) {
                    link.color_end = dst.color.clone();
                }
            }
        }
        _ => {}
    }

    if let Some((new_w, new_h)) = updated_layout_size {
        layout.width = new_w.max(1.0);
        layout.height = new_h.max(1.0);
    }
}

/// Normalize Gantt timeline and left group-column width:
/// - If moderately widening the timeline (<= 1.65x with total width <= 640px) lets short task bars center their text fully inside the bar,
///   pull all task text inside bars and tighten the surplus empty task columns on the left to just fit group names, eliminating the disjointed look of empty rows up top and crowding at bottom-left;
/// - Always leave a safe right margin for the rightmost date tick (e.g. `2026-08-08`) so it neither hugs the edge nor gets clipped.
fn normalize_gantt_layout(
    gantt: &mut mermaid_rs_renderer::layout::GanttLayout,
    theme: &Theme,
) -> Option<f32> {
    if gantt.chart_width <= 1.0 || gantt.tasks.is_empty() {
        return None;
    }
    let old_chart_x = gantt.chart_x;
    let old_chart_w = gantt.chart_width;
    let label_font = theme.font_size * 0.85 * 0.95;
    let pad = (label_font * 0.6).max(6.0);

    // Estimate the minimum scale factor each non-milestone task needs to fit its text fully inside the progress bar.
    let mut required_scale = 1.0f32;
    let mut all_fit_reasonably = true;
    for task in &gantt.tasks {
        if matches!(
            task.status,
            Some(mermaid_rs_renderer::ir::GanttStatus::Milestone)
        ) {
            continue;
        }
        let text = task
            .label
            .lines
            .iter()
            .find(|l| !l.trim().is_empty())
            .map(String::as_str)
            .unwrap_or("");
        if text.is_empty() || task.width <= 1.0 {
            continue;
        }
        let est_text_w = estimate_text_width_px(text, label_font);
        let needed_bar_w = est_text_w + pad * 2.0 + 10.0;
        if needed_bar_w > task.width {
            let ratio = needed_bar_w / task.width;
            if ratio > 1.75 {
                all_fit_reasonably = false;
            } else {
                required_scale = required_scale.max(ratio);
            }
        }
    }

    let (new_chart_x, new_chart_w) = if all_fit_reasonably && old_chart_w * required_scale <= 640.0
    {
        let max_section_w = gantt
            .sections
            .iter()
            .map(|s| {
                let title = s
                    .label
                    .lines
                    .iter()
                    .find(|l| !l.trim().is_empty())
                    .map(String::as_str)
                    .unwrap_or("");
                estimate_text_width_px(title, theme.font_size * 0.9)
            })
            .fold(0.0f32, f32::max);
        let compact_left = if gantt.sections.is_empty() {
            24.0
        } else {
            (gantt.section_label_x + max_section_w + 26.0).min(old_chart_x)
        };
        (
            compact_left,
            (old_chart_w * required_scale).max(old_chart_w),
        )
    } else {
        (old_chart_x, old_chart_w)
    };

    let scale = new_chart_w / old_chart_w;
    gantt.chart_x = new_chart_x;
    gantt.chart_width = new_chart_w;
    for task in &mut gantt.tasks {
        task.x = new_chart_x + (task.x - old_chart_x) * scale;
        task.width *= scale;
    }
    for tick in &mut gantt.ticks {
        tick.x = new_chart_x + (tick.x - old_chart_x) * scale;
    }

    // Ensure ample right margin for the rightmost center-drawn date label (about half of its ~60px width plus slack).
    let right_tick_pad = (theme.font_size * 2.8).max(38.0);
    Some(gantt.chart_x + gantt.chart_width + right_tick_pad)
}

/// Flatten user journey diagrams into a standard single-row horizontal journey band:
/// - eliminate the large top-right/bottom-left whitespace holes caused by upstream stacking different `section`s into a diagonal staircase;
/// - align each `section` capsule strictly to the outer edges of its first and last task cards, keeping adjacent groups clearly separated;
/// - recompute the bottom timeline arrow to wrap exactly from the leftmost to the rightmost card/group, so no right-end capsule sticks out past the arrow.
fn normalize_journey_layout(
    journey: &mut mermaid_rs_renderer::layout::JourneyLayout,
    theme: &Theme,
) {
    if journey.tasks.is_empty() || journey.sections.is_empty() {
        return;
    }
    let top_y = journey
        .sections
        .iter()
        .map(|s| s.y)
        .fold(f32::MAX, f32::min);
    let header_h = journey
        .sections
        .first()
        .map(|s| s.height)
        .unwrap_or(theme.font_size * 1.6);
    if !top_y.is_finite() || top_y == f32::MAX {
        return;
    }

    let score_y = top_y + header_h + journey.score_radius + theme.font_size * 0.25;
    let card_y =
        top_y + header_h + journey.score_radius * 2.0 + journey.card_gap_y + theme.font_size * 0.25;
    let mut max_card_bottom = card_y;
    let mut min_task_x = f32::MAX;
    let mut max_task_right = f32::MIN;

    for task in &mut journey.tasks {
        task.y = card_y;
        task.score_y = score_y;
        if let Some(actor_y) = &mut task.actor_y {
            *actor_y = card_y + task.height + theme.font_size * 0.4 + journey.actor_radius;
            max_card_bottom = max_card_bottom.max(*actor_y + journey.actor_radius);
        } else {
            max_card_bottom = max_card_bottom.max(card_y + task.height);
        }
        min_task_x = min_task_x.min(task.x);
        max_task_right = max_task_right.max(task.x + task.width);
    }

    // All group header bars sit on the same horizontal band, aligned exactly to the outer edges of the group's first and last task cards.
    for (sec_idx, section) in journey.sections.iter_mut().enumerate() {
        section.y = top_y;
        let mut sec_min_x = f32::MAX;
        let mut sec_max_r = f32::MIN;
        for task in &journey.tasks {
            if task.section_idx == sec_idx {
                sec_min_x = sec_min_x.min(task.x);
                sec_max_r = sec_max_r.max(task.x + task.width);
            }
        }
        if sec_min_x < sec_max_r {
            section.x = sec_min_x;
            section.width = sec_max_r - sec_min_x;
        }
    }

    if min_task_x < max_task_right {
        let baseline_y = max_card_bottom + theme.font_size * 0.9;
        journey.baseline = Some((min_task_x, baseline_y, max_task_right));
        journey.width = (max_task_right + theme.font_size * 2.0).max(journey.width);
        journey.height = (baseline_y + theme.font_size * 1.4).max(1.0);
    }
}

/// Reserve a safe right margin for pie-chart legend text so long English/Chinese legends never hug the SVG's right edge.
fn normalize_pie_width(
    pie: &mermaid_rs_renderer::layout::PieData,
    current_width: f32,
    theme: &Theme,
) -> f32 {
    let mut max_right = current_width;
    for item in &pie.legend {
        let label_text = item.label.lines.join(" ");
        let text_w = estimate_text_width_px(&label_text, theme.pie_legend_text_size);
        let right = item.x + item.marker_size + 6.0 + text_w + 24.0;
        max_right = max_right.max(right);
    }
    max_right
}

/// Lightweight CJK/ASCII mixed-width estimation (full-width chars ~1.05em, half-width ~0.60em) as a safe lower bound for layout padding.
fn estimate_text_width_px(text: &str, font_size: f32) -> f32 {
    let units: f32 = text
        .chars()
        .map(|ch| if ch.is_ascii() { 0.60 } else { 1.05 })
        .sum();
    units * font_size
}

/// Lightweight SVG visual polishing: unify node corner radii, replace hardcoded bright auxiliary colors inside the renderer, trim Gantt right-edge grid burrs,
/// and fix the ER entity stroke occlusion issue.
pub(crate) fn polish_rendered_svg(
    svg: &str,
    kind: DiagramKind,
    palette: MermaidPalette,
    gantt_trim_bounds: Option<GanttTrimBounds>,
) -> String {
    let mut out = svg.to_string();

    // 1. Unify modern soft corner radii on node cards (3px -> 6px, Gantt bars 3px -> 4px),
    //    and polish edge-label backing boxes (softer 4px radius, high opacity so connectors cannot dirty them through, restrained stroke),
    //    giving flowchart, sequence, class, state, and ER diagrams one consistent Apple/Linear geometric feel.
    out = out.replace("rx=\"3\" ry=\"3\"", "rx=\"6\" ry=\"6\"");
    if kind == DiagramKind::Gantt {
        out = out.replace("rx=\"3\" fill=\"", "rx=\"4\" fill=\"");
    }
    if matches!(
        kind,
        DiagramKind::Flowchart | DiagramKind::State | DiagramKind::Class | DiagramKind::Er
    ) {
        out = polish_edge_label_rects(&out);
    }

    // 2. Replace bright auxiliary colors hardcoded in `mermaid-rs-renderer` that Theme cannot override.
    let grid_hex = rgb_to_hex(palette.border_subtle);
    let text_hex = rgb_to_hex(palette.text);
    let surface_hex = rgb_to_hex(palette.surface);
    let bg_hex = rgb_to_hex(palette.background);

    match kind {
        DiagramKind::Gantt => {
            // Fix the glaring white Gantt grid line `#E2E8F0` in dark mode at the root
            out = out.replace("stroke=\"#E2E8F0\"", &format!("stroke=\"{grid_hex}\""));
            // Trim horizontal grid-line right ends (eliminating the burr where `full_width = chart_right + label_x` extends past the timeline)
            // and offset starts by the actual group stripe width (keep 0.00 with no groups so no gap appears).
            if let Some(bounds) = gantt_trim_bounds {
                let old_x2 = format!("x2=\"{:.2}\"", bounds.old_full_w);
                let new_x2 = format!("x2=\"{:.2}\"", bounds.chart_right);
                out = out.replace(&old_x2, &new_x2);
                if bounds.left_accent_w > 0.0 {
                    out = out.replace(
                        "<line x1=\"0.00\" ",
                        &format!("<line x1=\"{:.2}\" ", bounds.left_accent_w),
                    );
                }
            }
            // Soften task-bar borders so high-contrast borders do not tangle with grid lines
            let primary_border = rgb_to_hex(palette.border);
            out = out.replace(
                &format!("stroke=\"{primary_border}\" stroke-width=\"1\"/>"),
                &format!("stroke=\"{bg_hex}\" stroke-width=\"1\" stroke-opacity=\"0.45\"/>"),
            );
        }
        DiagramKind::Er => {
            // Fix attributeless ER entities (e.g. WORKSPACE) having their outer border stroke covered by a same-size strokeless header rect.
            out = fix_er_header_overpaint(&out);
            // Converge the hardcoded PK/FK/UK badge colors into the current theme's soft semantic colors.
            let pk_hex = rgb_to_hex(blend_rgb(
                palette.series[0],
                palette.background,
                if palette.is_dark { 0.72 } else { 0.85 },
            ));
            let fk_hex = rgb_to_hex(blend_rgb(
                palette.series[1],
                palette.background,
                if palette.is_dark { 0.72 } else { 0.85 },
            ));
            let uk_hex = rgb_to_hex(blend_rgb(
                palette.series[2],
                palette.background,
                if palette.is_dark { 0.72 } else { 0.85 },
            ));
            out = out
                .replace("fill=\"#1D4ED8\"", &format!("fill=\"{pk_hex}\""))
                .replace("fill=\"#0F766E\"", &format!("fill=\"{fk_hex}\""))
                .replace("fill=\"#7C3AED\"", &format!("fill=\"{uk_hex}\""));
        }
        DiagramKind::Quadrant => {
            let q0 = rgb_to_hex(blend_rgb(
                palette.series[0],
                palette.background,
                if palette.is_dark { 0.14 } else { 0.10 },
            ));
            let q1 = rgb_to_hex(blend_rgb(
                palette.series[1],
                palette.background,
                if palette.is_dark { 0.12 } else { 0.08 },
            ));
            let q2 = rgb_to_hex(blend_rgb(
                palette.series[2],
                palette.background,
                if palette.is_dark { 0.12 } else { 0.08 },
            ));
            let q3 = rgb_to_hex(blend_rgb(
                palette.series[3],
                palette.background,
                if palette.is_dark { 0.10 } else { 0.06 },
            ));
            out = out
                .replace("fill=\"#ECECFF\"", &format!("fill=\"{q0}\""))
                .replace("fill=\"#f1f1ff\"", &format!("fill=\"{q1}\""))
                .replace("fill=\"#f6f6ff\"", &format!("fill=\"{q2}\""))
                .replace("fill=\"#fbfbff\"", &format!("fill=\"{q3}\""))
                .replace("stroke=\"#c7c7f1\"", &format!("stroke=\"{grid_hex}\""))
                .replace("fill=\"#131300\"", &format!("fill=\"{text_hex}\""));
        }
        DiagramKind::Timeline => {
            let cards = palette.soft_card_series_6().map(rgb_to_hex);
            for (legacy, themed) in [
                ("#ECECFF", &cards[0]),
                ("#FFE6CC", &cards[1]),
                ("#D5E8D4", &cards[2]),
                ("#F8CECC", &cards[3]),
                ("#FFF2CC", &cards[4]),
                ("#E1D5E7", &cards[5]),
            ] {
                out = out.replace(&format!("fill=\"{legacy}\""), &format!("fill=\"{themed}\""));
            }
        }
        DiagramKind::XYChart => {
            out = out
                .replace("stroke=\"#ccc\"", &format!("stroke=\"{grid_hex}\""))
                .replace("stroke=\"white\"", &format!("stroke=\"{surface_hex}\""));
        }
        DiagramKind::Radar => {
            let line_hex = rgb_to_hex(palette.line);
            out = out
                .replace("stroke=\"#DEDEDE\"", &format!("stroke=\"{grid_hex}\""))
                .replace("stroke=\"#333333\"", &format!("stroke=\"{line_hex}\""));
        }
        _ => {}
    }

    out
}
