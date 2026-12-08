// @author kongweiguang

//! GPUI-free 的统一 Mermaid 渲染管线。
//!
//! 作为编辑器内嵌预览（`gmark-plugin-markdown`）与文档导出（`gmark-export`）的唯一事实来源，
//! 统一负责语法识别、图表类别探测、全图表配置注入（Mindmap / GitGraph / Flowchart / Requirement / C4）、
//! 布局级调色板规整与轻量 SVG 视觉抛光。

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

/// 跳过前置 YAML frontmatter 与注释行，判断源码是否为受支持的 Mermaid 图表。
pub fn looks_like_supported_mermaid(source: &str) -> bool {
    detect_mermaid_diagram_label(source).is_some()
}

/// 返回规范化的简短图表类型标签（如 `"flowchart"`、`"sequence"`、`"mindmap"`），
/// 用于工具栏提示与诊断信息展示。
pub fn detect_mermaid_diagram_label(source: &str) -> Option<&'static str> {
    let header = first_mermaid_header_line(source)?;
    let lower = header.to_ascii_lowercase();
    SUPPORTED_MERMAID_PREFIXES
        .iter()
        .find_map(|(prefix, label)| lower.starts_with(prefix).then_some(*label))
}

/// 构造覆盖全图表类型的统一 `mermaid_rs_renderer::RenderOptions`。
///
/// 关键约束：
/// - Mindmap 必须显式覆写 `section_colors` / `section_line_colors` / `edge_depth_base_width`，
///   否则渲染器默认使用 100% 饱和度荧光黄绿与 17px 粗线条，造成强烈风格割裂；
/// - State 图关闭非级联的 `flowchart.objective`，从根因杜绝 `relax_edge_span_constraints`
///   把带标签上游节点下推撞到下游无标签终态 `[*]`、进而被交叉轴碰撞推挤踹到右侧的拓扑 Bug；
/// - GitGraph 收敛分支线宽与节点半径，修正分支胶囊留白与提交步距；
/// - Flowchart 关闭网格路由，消除短分支被挤压成 S 形回折的缺陷。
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

    // State 图：
    // 1. 关闭非级联 `flowchart.objective`，杜绝终态 `[*]` 被推到右侧；
    // 2. 关闭 `flowchart.auto_spacing`，防止 `policy.rs` 按小节点尺寸把 rank_spacing 压到 ~21px
    //    且跳过 `flowchart_label_spacing_floor`，导致边标签盖满整段连线箭头并撞在一起；
    // 3. 补偿渲染器内部 0.85x 缩字，保持跨图表字号一致。
    if diagram_label == Some("state") {
        options.layout.flowchart.objective.enabled = false;
        options.layout.flowchart.auto_spacing.enabled = false;
        options.layout.rank_spacing = 78.0;
        options.layout.node_spacing = 72.0;
        options.theme.font_size = (MERMAID_BASE_FONT_SIZE / 0.88).clamp(13.5, 16.0);
    }

    // ER 图：`policy.rs` 会把 ER 间距额外乘以 0.80 并触发 `auto_spacing` 压缩，
    // 关闭 `auto_spacing` 并抬高基础 rank_spacing（86 * 0.80 ≈ 69px），
    // 确保关系标签与两端鸦脚基数符号（|| / o{）之间都有清晰可见的连线与留白。
    if diagram_label == Some("er") {
        options.layout.flowchart.auto_spacing.enabled = false;
        options.layout.rank_spacing = 86.0;
        options.layout.node_spacing = 72.0;
    }

    // Class 图：同样关闭 `auto_spacing` 压缩并给出充足层距，避免关系标签贴紧类框与箭头。
    if diagram_label == Some("class") {
        options.layout.flowchart.auto_spacing.enabled = false;
        options.layout.rank_spacing = 70.0;
        options.layout.node_spacing = 60.0;
    }

    // Pie：给标题与饼图外缘留足呼吸间距，同时适度拉开右侧图例行距。
    options.layout.pie.margin = 48.0;
    options.layout.pie.legend_rect_size = 13.0;
    options.layout.pie.legend_spacing = 6.0;

    // Mindmap：用当前主题的柔和卡片色与精致细树枝取代默认荧光色与粗棒线条。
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

    // GitGraph：收敛线宽与圆点尺寸，修正分支胶囊留白与提交步距，消除标签贴边与压线。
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

    // Requirement：消除默认浅紫底与纯黑字，统一融入当前主题。
    options.layout.requirement.fill = rgb_to_hex(palette.surface);
    options.layout.requirement.box_stroke = rgb_to_hex(palette.border_subtle);
    options.layout.requirement.stroke = rgb_to_hex(palette.border);
    options.layout.requirement.divider_color = rgb_to_hex(palette.border_subtle);
    options.layout.requirement.label_color = text_hex.clone();
    options.layout.requirement.edge_stroke = rgb_to_hex(palette.line);
    options.layout.requirement.edge_label_color = text_hex;
    options.layout.requirement.edge_label_background = rgb_to_hex(palette.background);

    // C4：让边界线颜色跟随主题。
    options.layout.c4.boundary_stroke = rgb_to_hex(palette.border_subtle);
    options.layout.c4.shape_corner_radius = 6.0;
    options.layout.c4.boundary_corner_radius = 8.0;

    options
}

/// 将 Mermaid 源码渲染为带完整主题实色背景与 1:1 固有尺寸的规范 SVG。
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
