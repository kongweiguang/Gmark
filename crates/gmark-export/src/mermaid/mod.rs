// @author kongweiguang

//! The GPUI-free unified Mermaid rendering pipeline.
//!
//! As the single source of truth for the embedded editor preview (`gmark-plugin-markdown`) and document export (`gmark-export`),
//! it centrally handles syntax recognition, diagram-type detection, all-diagram config injection (Mindmap / GitGraph / Flowchart / Requirement / C4),
//! layout-level palette normalization, and lightweight SVG visual polishing.

mod flowchart;
mod palette;
mod polish;

use anyhow::anyhow;

use flowchart::{
    MERMAID_FLOWCHART_SPACING, first_mermaid_header_line, flowchart_direction,
    normalize_flowchart_decision_branches, smooth_forward_flowchart_edges,
};
pub use palette::{
    MERMAID_BASE_FONT_SIZE, MERMAID_FONT_FAMILY, MermaidPalette, blend_rgb, contrast_text_rgb,
    relative_luminance, rgb_to_hex,
};
use polish::{GanttTrimBounds, polish_rendered_svg, unify_layout_theme};

const SUPPORTED_MERMAID_PREFIXES: &[(&str, &str)] = &[
    ("sequencediagram", "sequence"),
    ("classdiagram", "class"),
    ("statediagram", "state"),
    ("erdiagram", "er"),
    ("pie", "pie"),
    ("mindmap", "mindmap"),
    ("journey", "journey"),
    ("timeline", "timeline"),
    ("gantt", "gantt"),
    ("requirementdiagram", "requirement"),
    ("gitgraph", "git"),
    ("c4", "c4"),
    ("sankey", "sankey"),
    ("quadrantchart", "quadrant"),
    ("zenuml", "zenuml"),
    ("block", "block"),
    ("packet", "packet"),
    ("kanban", "kanban"),
    ("architecture", "architecture"),
    ("radar", "radar"),
    ("treemap", "treemap"),
    ("xychart", "xychart"),
    ("flowchart", "flowchart"),
    ("graph", "flowchart"),
];

/// Skip leading YAML frontmatter and comment lines, then decide whether the source is a supported Mermaid diagram.
pub fn looks_like_supported_mermaid(source: &str) -> bool {
    detect_mermaid_diagram_label(source).is_some()
}

/// Return a canonical short diagram-type label (e.g. `"flowchart"`, `"sequence"`, `"mindmap"`),
/// for toolbar hints and diagnostic display.
pub fn detect_mermaid_diagram_label(source: &str) -> Option<&'static str> {
    let header = first_mermaid_header_line(source)?;
    let lower = header.to_ascii_lowercase();
    SUPPORTED_MERMAID_PREFIXES
        .iter()
        .find_map(|(prefix, label)| lower.starts_with(prefix).then_some(*label))
}

/// Build the unified `mermaid_rs_renderer::RenderOptions` covering every diagram type.
///
/// Key constraints:
/// - Mindmap must explicitly override `section_colors` / `section_line_colors` / `edge_depth_base_width`,
///   otherwise the renderer defaults to 100%-saturation neon yellow-green with 17px thick lines, a jarring style clash;
/// - State diagrams disable the non-cascading `flowchart.objective`, removing the root cause of `relax_edge_span_constraints`
///   pushing labeled upstream nodes down into unlabeled terminal states `[*]` and knocking them to the right via cross-axis collision;
/// - GitGraph reins in branch line width and node radius, fixing branch-capsule padding and commit spacing;
/// - Flowchart disables grid routing, eliminating short branches being squeezed into S-shaped folds.
pub fn build_mermaid_render_options(
    source: &str,
    palette: MermaidPalette,
) -> mermaid_rs_renderer::RenderOptions {
    let mut options = mermaid_rs_renderer::RenderOptions::modern();
    options.theme = palette.to_renderer_theme();
    let diagram_label = detect_mermaid_diagram_label(source);

    if flowchart_direction(source).is_some() {
        options = options
            .with_node_spacing(MERMAID_FLOWCHART_SPACING)
            .with_rank_spacing(MERMAID_FLOWCHART_SPACING);
    }
    options.layout.flowchart.routing.enable_grid_router = false;

    // State diagrams:
    // 1. Disable the non-cascading `flowchart.objective` so terminal states `[*]` are never pushed to the right;
    // 2. Disable `flowchart.auto_spacing` so `policy.rs` cannot compress rank_spacing to ~21px based on small node sizes
    //    while skipping `flowchart_label_spacing_floor`, which would let edge labels blanket entire connector arrows and collide;
    // 3. Compensate for the renderer's internal 0.85x font shrink so font sizes stay consistent across diagrams.
    if diagram_label == Some("state") {
        options.layout.flowchart.objective.enabled = false;
        options.layout.flowchart.auto_spacing.enabled = false;
        options.layout.rank_spacing = 78.0;
        options.layout.node_spacing = 72.0;
        options.theme.font_size = (MERMAID_BASE_FONT_SIZE / 0.88).clamp(13.5, 16.0);
    }

    // ER diagrams: `policy.rs` multiplies ER spacing by an extra 0.80 and triggers `auto_spacing` compression,
    // so `auto_spacing` is disabled and the base rank_spacing is raised (86 * 0.80 ~= 69px),
    // guaranteeing visible connectors and whitespace between relationship labels and the crow's-foot cardinality symbols (|| / o{) at both ends.
    if diagram_label == Some("er") {
        options.layout.flowchart.auto_spacing.enabled = false;
        options.layout.rank_spacing = 86.0;
        options.layout.node_spacing = 72.0;
    }

    // Class diagrams: likewise disable `auto_spacing` compression and give ample layer spacing so relationship labels do not hug class boxes and arrows.
    if diagram_label == Some("class") {
        options.layout.flowchart.auto_spacing.enabled = false;
        options.layout.rank_spacing = 70.0;
        options.layout.node_spacing = 60.0;
    }

    // Pie: leave breathing room between the title and the pie edge, and moderately spread the right-side legend rows.
    options.layout.pie.margin = 48.0;
    options.layout.pie.legend_rect_size = 13.0;
    options.layout.pie.legend_spacing = 6.0;

    // Mindmap: replace the default neon colors and thick stick lines with the current theme's soft card colors and refined thin branches.
    let root_fill_rgb = blend_rgb(
        palette.accent,
        palette.surface,
        if palette.is_dark { 0.74 } else { 0.86 },
    );
    let card_colors: Vec<String> = palette
        .soft_card_series_6()
        .into_iter()
        .map(rgb_to_hex)
        .collect();
    let line_colors: Vec<String> = palette
        .soft_accent_line_series_6()
        .into_iter()
        .map(rgb_to_hex)
        .collect();
    let text_hex = rgb_to_hex(palette.text);
    options.layout.mindmap.root_fill = Some(rgb_to_hex(root_fill_rgb));
    options.layout.mindmap.root_text = Some(rgb_to_hex(contrast_text_rgb(root_fill_rgb)));
    options.layout.mindmap.section_colors = card_colors;
    options.layout.mindmap.section_label_colors = vec![text_hex.clone(); 6];
    options.layout.mindmap.section_line_colors = line_colors;
    options.layout.mindmap.default_corner_radius = 8.0;
    options.layout.mindmap.edge_depth_base_width = 4.2;
    options.layout.mindmap.edge_depth_step = -0.9;
    options.layout.mindmap.divider_line_width = 1.5;

    // GitGraph: rein in line width and dot size, fix branch-capsule padding and commit spacing, and eliminate labels hugging edges or overlapping lines.
    options.layout.gitgraph.arrow_stroke_width = 3.2;
    options.layout.gitgraph.commit_step = 44.0;
    options.layout.gitgraph.commit_radius = 6.0;
    options.layout.gitgraph.merge_radius_outer = 6.5;
    options.layout.gitgraph.merge_radius_inner = 3.6;
    options.layout.gitgraph.branch_label_corner_radius = 6.0;
    options.layout.gitgraph.branch_label_font_size = 12.5;
    options.layout.gitgraph.branch_label_bg_pad_x = 22.0;
    options.layout.gitgraph.branch_label_text_offset_x = 8.0;
    options.layout.gitgraph.commit_label_font_size = 11.0;
    options.layout.gitgraph.commit_label_bg_opacity = 0.94;

    // Requirement: eliminate the default light-purple background and pure-black text so the diagram blends into the current theme.
    options.layout.requirement.fill = rgb_to_hex(palette.surface);
    options.layout.requirement.box_stroke = rgb_to_hex(palette.border_subtle);
    options.layout.requirement.stroke = rgb_to_hex(palette.border);
    options.layout.requirement.divider_color = rgb_to_hex(palette.border_subtle);
    options.layout.requirement.label_color = text_hex.clone();
    options.layout.requirement.edge_stroke = rgb_to_hex(palette.line);
    options.layout.requirement.edge_label_color = text_hex;
    options.layout.requirement.edge_label_background = rgb_to_hex(palette.background);

    // C4: let boundary line colors follow the theme.
    options.layout.c4.boundary_stroke = rgb_to_hex(palette.border_subtle);
    options.layout.c4.shape_corner_radius = 6.0;
    options.layout.c4.boundary_corner_radius = 8.0;

    options
}

/// Render Mermaid source into a canonical SVG with a full themed solid background and 1:1 intrinsic dimensions.
pub fn render_mermaid_svg(source: &str, palette: MermaidPalette) -> anyhow::Result<String> {
    if !looks_like_supported_mermaid(source) {
        return Err(anyhow!("unsupported Mermaid diagram"));
    }
    let options = build_mermaid_render_options(source, palette);
    let parsed =
        mermaid_rs_renderer::parse_mermaid_strict(source).map_err(|err| anyhow!("{err}"))?;
    let mut layout =
        mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
    if let Some(direction) = flowchart_direction(source) {
        normalize_flowchart_decision_branches(&mut layout, direction);
    }
    unify_layout_theme(&mut layout, palette, &options.theme, &options.layout);

    let gantt_trim_bounds = match &layout.diagram {
        mermaid_rs_renderer::layout::DiagramData::Gantt(g) => {
            let chart_right = g.chart_x + g.chart_width;
            let left_accent_w = if g.sections.is_empty() {
                0.0
            } else {
                (options.theme.font_size * 0.3).max(3.0)
            };
            Some(GanttTrimBounds {
                old_full_w: chart_right + g.label_x,
                chart_right,
                left_accent_w,
            })
        }
        _ => None,
    };

    let svg = mermaid_rs_renderer::render_svg(&layout, &options.theme, &options.layout);
    if svg.contains("class=\"error-text\"") || svg.contains("Syntax error in text") {
        return Err(anyhow!("Mermaid syntax error"));
    }

    let polished = polish_rendered_svg(&svg, layout.kind, palette, gantt_trim_bounds);
    Ok(smooth_forward_flowchart_edges(source, &polished))
}

#[cfg(test)]
#[path = "../../tests/unit/mermaid.rs"]
mod tests;
