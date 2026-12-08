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
use polish::{polish_rendered_svg, unify_layout_theme};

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

    // State 图：从根因消除非级联边距松弛导致的终态节点错位与连线回折，并补偿渲染器内部 0.85x 缩字。
    if diagram_label == Some("state") {
        options.layout.flowchart.objective.enabled = false;
        options.layout.rank_spacing = 60.0;
        options.layout.node_spacing = 60.0;
        options.theme.font_size = (MERMAID_BASE_FONT_SIZE / 0.88).clamp(13.5, 16.0);
    }

    // Pie：适度拉开图例行距，提升右侧图例可读性与呼吸感。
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
    options.layout.gitgraph.commit_label_bg_opacity = 0.75;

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
            Some((chart_right + g.label_x, chart_right))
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
mod tests {
    use super::*;
    use crate::{ExportColorScheme, ExportTheme};

    fn dark_palette() -> MermaidPalette {
        let theme = ExportTheme {
            color_scheme: ExportColorScheme::Dark,
            ..ExportTheme::default()
        };
        MermaidPalette::from_export_theme(&theme)
    }

    fn light_palette() -> MermaidPalette {
        let theme = ExportTheme {
            color_scheme: ExportColorScheme::Light,
            ..ExportTheme::default()
        };
        MermaidPalette::from_export_theme(&theme)
    }

    #[test]
    fn detects_diagram_labels_across_frontmatter_and_comments() {
        assert_eq!(
            detect_mermaid_diagram_label(
                "---\ntitle: Demo\n---\n%% comment\nflowchart LR\nA --> B"
            ),
            Some("flowchart")
        );
        assert_eq!(
            detect_mermaid_diagram_label("sequenceDiagram\nA->>B: hi"),
            Some("sequence")
        );
        assert_eq!(
            detect_mermaid_diagram_label("mindmap\n  root((Gmark))"),
            Some("mindmap")
        );
        assert_eq!(detect_mermaid_diagram_label("not mermaid"), None);
    }

    #[test]
    fn unifies_styling_across_all_showcase_diagram_types_without_legacy_hardcodes() {
        let samples = [
            "flowchart TD\nA[打开文档] --> B{解析成功?}\nB -->|是| C[渲染]\nB -->|否| D[源码]",
            "sequenceDiagram\nparticipant U as 用户\nparticipant E as 编辑器\nU->>E: 打开",
            "stateDiagram-v2\n[*] --> 草稿\n草稿 --> 编辑中: 开始\n编辑中 --> [*]",
            "classDiagram\nclass Document {\n  +String source\n  +parse()\n}\nDocument --> Block",
            "erDiagram\nWORKSPACE ||--o{ DOCUMENT : contains\nDOCUMENT {\n  string id\n}",
            "gantt\ntitle 计划\ndateFormat YYYY-MM-DD\nsection 内容\n任务A :done, a1, 2026-08-01, 2d\n任务B :active, a2, after a1, 3d",
            "pie title 分布\n\"Markdown\" : 35\n\"代码\" : 25",
            "gitGraph\ncommit id: \"init\"\nbranch feat\ncheckout feat\ncommit id: \"c1\"\ncheckout main\nmerge feat",
            "mindmap\n  root((Gmark))\n    文档\n      Markdown\n    导出\n      PNG",
            "journey\ntitle 体验\nsection 打开\n  选择文档: 5: 读者\n  切换视图: 3: 读者",
        ];

        for palette in [dark_palette(), light_palette()] {
            for sample in samples {
                let svg = render_mermaid_svg(sample, palette)
                    .unwrap_or_else(|err| panic!("failed to render `{sample}`: {err}"));
                assert!(svg.contains("<svg"), "missing svg root for `{sample}`");
                assert!(
                    !svg.contains("#E2E8F0"),
                    "hardcoded bright grid #E2E8F0 leaked into `{sample}`"
                );
                assert!(
                    !svg.contains("hsl(60, 100%"),
                    "legacy neon mindmap palette leaked into `{sample}`"
                );
                assert!(
                    !svg.contains("rx=\"3\" ry=\"3\""),
                    "legacy sharp 3px corner radius leaked into `{sample}`"
                );
            }
        }
    }

    #[test]
    fn gantt_tasks_in_same_section_share_consistent_default_color() {
        let source = "gantt\n    title 计划\n    dateFormat YYYY-MM-DD\n    section 内容\n    任务1 :done, a1, 2026-08-01, 2d\n    section 校验\n    源码检查 :check1, after a1, 1d\n    主题检查 :check2, after check1, 1d";
        let palette = dark_palette();
        let options = build_mermaid_render_options(source, palette);
        let parsed = mermaid_rs_renderer::parse_mermaid_strict(source).expect("gantt parses");
        let mut layout =
            mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
        unify_layout_theme(&mut layout, palette, &options.theme, &options.layout);
        let mermaid_rs_renderer::layout::DiagramData::Gantt(gantt) = layout.diagram else {
            panic!("expected gantt layout");
        };
        assert_eq!(gantt.tasks.len(), 3);
        assert_eq!(
            gantt.tasks[1].color, gantt.tasks[2].color,
            "tasks in the same gantt section must resolve to the same section color"
        );
    }

    #[test]
    fn journey_sections_share_single_horizontal_row_and_fit_within_baseline() {
        let source = "journey\n    title 第一次查看渲染示例\n    section 打开\n      选择 gmark-docs: 5: 读者\n      打开总览: 5: 读者\n    section 检查\n      切换 Preview: 4: 读者\n      查看代码和公式: 5: 读者\n      调整窗口宽度: 3: 读者";
        let palette = dark_palette();
        let options = build_mermaid_render_options(source, palette);
        let parsed = mermaid_rs_renderer::parse_mermaid_strict(source).expect("journey parses");
        let mut layout =
            mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
        unify_layout_theme(&mut layout, palette, &options.theme, &options.layout);
        let mermaid_rs_renderer::layout::DiagramData::Journey(journey) = layout.diagram else {
            panic!("expected journey layout");
        };
        assert_eq!(journey.sections.len(), 2);
        assert!(
            (journey.sections[0].y - journey.sections[1].y).abs() < 0.5,
            "journey sections must align on one horizontal row, got {} vs {}",
            journey.sections[0].y,
            journey.sections[1].y
        );
        let (base_x1, _, base_x2) = journey.baseline.expect("journey baseline");
        for section in &journey.sections {
            assert!(
                section.x >= base_x1 - 0.5 && section.x + section.width <= base_x2 + 0.5,
                "journey section [{}, {}] must not overhang baseline [{}, {}]",
                section.x,
                section.x + section.width,
                base_x1,
                base_x2
            );
        }
    }

    #[test]
    fn gantt_grid_lines_do_not_overhang_chart_right_edge() {
        let source = "gantt\n    title Gmark Demo 整理计划\n    dateFormat YYYY-MM-DD\n    section 内容\n    参考资料整理 :done, docs1, 2026-08-01, 2d\n    示例编写     :active, docs2, after docs1, 3d\n    section 校验\n    源码检查     :check1, after docs2, 1d\n    主题检查     :check2, after check1, 1d";
        let palette = dark_palette();
        let options = build_mermaid_render_options(source, palette);
        let parsed = mermaid_rs_renderer::parse_mermaid_strict(source).expect("gantt parses");
        let mut layout =
            mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
        unify_layout_theme(&mut layout, palette, &options.theme, &options.layout);
        let mermaid_rs_renderer::layout::DiagramData::Gantt(gantt) = &layout.diagram else {
            panic!("expected gantt layout");
        };
        let chart_right = gantt.chart_x + gantt.chart_width;
        let old_overhang = format!("x2=\"{:.2}\"", chart_right + gantt.label_x);
        let svg = render_mermaid_svg(source, palette).expect("gantt svg");
        assert!(
            !svg.contains(&old_overhang),
            "gantt horizontal grid lines must terminate cleanly at chart_right={chart_right:.2}, found overhang {old_overhang}"
        );
    }

    #[test]
    fn state_diagram_terminal_marker_sits_below_final_state_not_to_the_right() {
        let source = "stateDiagram-v2\n    [*] --> 草稿\n    草稿 --> 编辑中: 开始修改\n    编辑中 --> 已保存: 保存成功\n    编辑中 --> 草稿: 放弃修改\n    已保存 --> 已导出: 导出完成\n    已导出 --> [*]";
        let palette = dark_palette();
        let options = build_mermaid_render_options(source, palette);
        let parsed = mermaid_rs_renderer::parse_mermaid_strict(source).expect("state parses");
        let layout =
            mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
        let exported = layout
            .nodes
            .values()
            .find(|n| n.label.lines.iter().any(|l| l.contains("已导出")))
            .expect("已导出 state node");
        let end_node = layout
            .nodes
            .values()
            .find(|n| n.id.starts_with("__end_"))
            .expect("terminal [*] node");
        let exported_cx = exported.x + exported.width * 0.5;
        let end_cx = end_node.x + end_node.width * 0.5;
        assert!(
            end_node.y > exported.y + exported.height + 8.0,
            "terminal [*] marker must sit below final state, got exported bottom={} vs end y={}",
            exported.y + exported.height,
            end_node.y
        );
        assert!(
            (end_cx - exported_cx).abs() < 12.0,
            "terminal [*] marker must align horizontally with final state, got exported_cx={exported_cx} vs end_cx={end_cx}"
        );
    }

    #[test]
    fn er_entities_compact_bottom_whitespace_and_keep_edges_attached() {
        let source = "erDiagram\n    WORKSPACE ||--o{ DOCUMENT : contains\n    DOCUMENT ||--o{ ASSET : references\n    DOCUMENT {\n        string id\n        string path\n        string title\n    }\n    ASSET {\n        string id\n        string path\n        string kind\n    }";
        let palette = dark_palette();
        let options = build_mermaid_render_options(source, palette);
        let parsed = mermaid_rs_renderer::parse_mermaid_strict(source).expect("ER parses");
        let mut layout =
            mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
        unify_layout_theme(&mut layout, palette, &options.theme, &options.layout);

        let line_height = options.theme.font_size * options.layout.label_line_height;
        let header_height = (line_height + options.theme.font_size * 0.6).max(line_height + 6.0);
        let doc = layout.nodes.get("DOCUMENT").expect("DOCUMENT node");
        let asset = layout.nodes.get("ASSET").expect("ASSET node");
        let expected_content = header_height + 3.0 * line_height;
        assert!(
            doc.height <= expected_content + 8.0,
            "DOCUMENT entity must not leave excessive bottom whitespace: height={}, expected<={}",
            doc.height,
            expected_content + 8.0
        );
        assert!(
            asset.height <= expected_content + 8.0,
            "ASSET entity must not leave excessive bottom whitespace: height={}, expected<={}",
            asset.height,
            expected_content + 8.0
        );
        // 验证 DOCUMENT -> ASSET 连线端点仍然精准贴合各自的新边框。
        let rel = layout
            .edges
            .iter()
            .find(|e| e.from == "DOCUMENT" && e.to == "ASSET")
            .expect("DOCUMENT->ASSET edge");
        let start = rel.points.first().expect("edge start");
        let end = rel.points.last().expect("edge end");
        assert!((start.1 - (doc.y + doc.height)).abs() <= 2.0);
        assert!((end.1 - asset.y).abs() <= 2.0);
    }

    #[test]
    fn er_entity_without_attributes_keeps_complete_border_without_overpaint() {
        let source = "erDiagram\nWORKSPACE ||--o{ DOCUMENT : contains\nDOCUMENT {\n  string id\n}";
        let svg = render_mermaid_svg(source, dark_palette()).expect("ER diagram renders");
        // WORKSPACE 无属性实体不应再出现紧邻的两个完全相同尺寸且第二个无 stroke 的重叠 rect。
        assert!(
            !svg.contains("/><rect x=\"") || !has_duplicate_unstroked_rect(&svg),
            "ER header rect must not overpaint outer entity border"
        );
    }

    fn has_duplicate_unstroked_rect(svg: &str) -> bool {
        let mut cursor = 0;
        while let Some(rel) = svg[cursor..].find("<rect ") {
            let start = cursor + rel;
            let Some(end) = svg[start..].find("/>").map(|i| start + i + 2) else {
                break;
            };
            let first = &svg[start..end];
            if svg[end..].starts_with("<rect ")
                && let Some(end2) = svg[end..].find("/>").map(|i| end + i + 2)
            {
                let second = &svg[end..end2];
                if first.contains("stroke=") && !second.contains("stroke=") {
                    let g1 = (
                        attr(first, "x"),
                        attr(first, "y"),
                        attr(first, "width"),
                        attr(first, "height"),
                    );
                    let g2 = (
                        attr(second, "x"),
                        attr(second, "y"),
                        attr(second, "width"),
                        attr(second, "height"),
                    );
                    if g1.0.is_some() && g1 == g2 {
                        return true;
                    }
                }
            }
            cursor = end;
        }
        false
    }

    fn attr<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
        let needle = format!(" {key}=\"");
        let s = tag.find(&needle)? + needle.len();
        let len = tag[s..].find('"')?;
        Some(&tag[s..s + len])
    }
}
