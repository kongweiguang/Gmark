// @author kongweiguang

use super::*;

fn dark_palette() -> MermaidPalette {
    MermaidPalette::from_anchors(
        true,
        0x1e1e24,
        0x2a2a33,
        0x24242c,
        0xe4e6eb,
        0x9ca3af,
        0x4b5563,
        0x3f4754,
        0x60a5fa,
        [0x60a5fa, 0x34d399, 0xa78bfa, 0xfbbf24, 0xf87171, 0x38bdf8],
    )
}

fn light_palette() -> MermaidPalette {
    MermaidPalette::from_anchors(
        false,
        0xffffff,
        0xf7f8fa,
        0xf3f4f6,
        0x1f2328,
        0x656d76,
        0xd0d7de,
        0xe5e7eb,
        0x0969da,
        [0x0969da, 0x1a7f37, 0x8250df, 0x9a6700, 0xcf222e, 0x0550ae],
    )
}

#[test]
fn detects_diagram_labels_across_frontmatter_and_comments() {
    assert_eq!(
        detect_mermaid_diagram_label("---\ntitle: Demo\n---\n%% comment\nflowchart LR\nA --> B"),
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
fn edge_cases_sectionless_journey_sectionless_gantt_and_lr_er_render_safely() {
    let cases = [
        "journey\n  title 无分组旅程\n  第一步: 5: 用户\n  第二步: 2: 用户",
        "gantt\n  title 无分组甘特\n  dateFormat YYYY-MM-DD\n  单任务 :active, t1, 2026-08-01, 2d",
        "erDiagram\n  direction LR\n  USER ||--o{ ORDER : places\n  USER {\n    string id\n    string name\n  }\n  ORDER {\n    string id\n    string total\n  }",
    ];
    for palette in [dark_palette(), light_palette()] {
        for src in cases {
            let svg = render_mermaid_svg(src, palette)
                .unwrap_or_else(|err| panic!("edge case failed `{src}`: {err}"));
            assert!(svg.contains("<svg"));
            assert!(!svg.contains("NaN"), "NaN coordinate leaked in `{src}`");
            assert!(!svg.contains("inf"), "Inf coordinate leaked in `{src}`");
        }
    }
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
fn state_diagram_edge_labels_never_bury_arrows_or_collide_with_each_other() {
    let source = "stateDiagram-v2\n    [*] --> 草稿\n    草稿 --> 编辑中: 开始修改\n    编辑中 --> 已保存: 保存成功\n    编辑中 --> 草稿: 放弃修改\n    已保存 --> 已导出: 导出完成\n    已导出 --> [*]";
    let palette = light_palette();
    let options = build_mermaid_render_options(source, palette);
    let parsed = mermaid_rs_renderer::parse_mermaid_strict(source).expect("state parses");
    let mut layout =
        mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
    unify_layout_theme(&mut layout, palette, &options.theme, &options.layout);

    // 1. Adjacent states on the trunk must keep enough vertical connector lane (>= 56px) so edge labels never blanket whole arrows.
    let node_by_text = |text: &str| {
        layout
            .nodes
            .values()
            .find(|n| n.label.lines.iter().any(|l| l.contains(text)))
            .unwrap_or_else(|| panic!("missing state node `{text}`"))
    };
    for (upper, lower) in [
        ("草稿", "编辑中"),
        ("编辑中", "已保存"),
        ("已保存", "已导出"),
    ] {
        let u = node_by_text(upper);
        let l = node_by_text(lower);
        let gap = l.y - (u.y + u.height);
        assert!(
            gap >= 56.0,
            "state vertical gap {upper}->{lower} too small ({gap:.1}px < 56px), label would bury arrow"
        );
        // Coaxial forward edges must stay straight (no `└─┐` skewed detour around their own label) with labels exactly centered on the connector.
        let edge = layout
            .edges
            .iter()
            .find(|e| e.from == u.id && e.to == l.id)
            .unwrap_or_else(|| panic!("missing edge {upper}->{lower}"));
        assert_eq!(
            edge.points.len(),
            2,
            "coaxial state edge {upper}->{lower} must be a straight 2-point segment, got {:?}",
            edge.points
        );
        assert!(
            (edge.points[0].0 - edge.points[1].0).abs() <= 0.5,
            "coaxial state edge {upper}->{lower} must stay vertical, got {:?}",
            edge.points
        );
        let anchor = edge.label_anchor.expect("edge label anchor");
        assert!(
            (anchor.0 - edge.points[0].0).abs() <= 0.5,
            "coaxial state edge label {upper}->{lower} must be centered on line x={}, got {}",
            edge.points[0].0,
            anchor.0
        );
    }

    // 2. Extract all edge-label rectangles from the rendered SVG; verify pairwise zero overlap, fully inside the canvas, and no overlap with nodes.
    let svg = render_mermaid_svg(source, palette).expect("state svg renders");
    let label_rects = extract_edge_label_rects(&svg);
    assert_eq!(label_rects.len(), 4, "expected 4 state transition labels");

    for (i, r1) in label_rects.iter().enumerate() {
        assert!(
            r1.0 >= 1.0 && r1.0 + r1.2 <= layout.width + 2.0,
            "edge label rect {r1:?} clipped outside canvas width {}",
            layout.width
        );
        for r2 in &label_rects[i + 1..] {
            let separated = r1.0 + r1.2 + 6.0 <= r2.0
                || r2.0 + r2.2 + 6.0 <= r1.0
                || r1.1 + r1.3 + 6.0 <= r2.1
                || r2.1 + r2.3 + 6.0 <= r1.1;
            assert!(
                separated,
                "state edge label rects collided/too close: {r1:?} vs {r2:?}"
            );
        }
        for node in layout.nodes.values().filter(|n| !n.hidden) {
            let overlaps_node = r1.0 < node.x + node.width
                && r1.0 + r1.2 > node.x
                && r1.1 < node.y + node.height
                && r1.1 + r1.3 > node.y;
            assert!(
                !overlaps_node,
                "state edge label rect {r1:?} overlapped node `{}` ({}, {}, {}, {})",
                node.id, node.x, node.y, node.width, node.height
            );
        }
    }
}

#[test]
fn er_and_class_edges_keep_visible_shaft_clearance_around_labels() {
    let er_source = "erDiagram\n    WORKSPACE ||--o{ DOCUMENT : contains\n    DOCUMENT ||--o{ ASSET : references\n    DOCUMENT {\n        string id\n        string path\n    }\n    ASSET {\n        string id\n        string kind\n    }";
    let palette = dark_palette();
    let er_opts = build_mermaid_render_options(er_source, palette);
    let er_parsed = mermaid_rs_renderer::parse_mermaid_strict(er_source).expect("er parses");
    let mut er_layout =
        mermaid_rs_renderer::compute_layout(&er_parsed.graph, &er_opts.theme, &er_opts.layout);
    unify_layout_theme(&mut er_layout, palette, &er_opts.theme, &er_opts.layout);
    let ws = er_layout.nodes.get("WORKSPACE").expect("WORKSPACE");
    let doc = er_layout.nodes.get("DOCUMENT").expect("DOCUMENT");
    let asset = er_layout.nodes.get("ASSET").expect("ASSET");
    assert!(
        doc.y - (ws.y + ws.height) >= 54.0,
        "ER WORKSPACE->DOCUMENT gap too tight: {:.1}px",
        doc.y - (ws.y + ws.height)
    );
    assert!(
        asset.y - (doc.y + doc.height) >= 54.0,
        "ER DOCUMENT->ASSET gap too tight: {:.1}px",
        asset.y - (doc.y + doc.height)
    );

    let class_source = "classDiagram\n    class Document {\n        +String source\n    }\n    class Block {\n        +String kind\n    }\n    class Renderer {\n        +render()\n    }\n    Document --> Block : contains\n    Renderer --> Document : reads";
    let cls_opts = build_mermaid_render_options(class_source, palette);
    let cls_parsed = mermaid_rs_renderer::parse_mermaid_strict(class_source).expect("class parses");
    let mut cls_layout =
        mermaid_rs_renderer::compute_layout(&cls_parsed.graph, &cls_opts.theme, &cls_opts.layout);
    unify_layout_theme(&mut cls_layout, palette, &cls_opts.theme, &cls_opts.layout);
    let ren = cls_layout.nodes.get("Renderer").expect("Renderer");
    let cdoc = cls_layout.nodes.get("Document").expect("Document");
    let blk = cls_layout.nodes.get("Block").expect("Block");
    assert!(
        cdoc.y - (ren.y + ren.height) >= 54.0,
        "Class Renderer->Document gap too tight: {:.1}px",
        cdoc.y - (ren.y + ren.height)
    );
    assert!(
        blk.y - (cdoc.y + cdoc.height) >= 54.0,
        "Class Document->Block gap too tight: {:.1}px",
        blk.y - (cdoc.y + cdoc.height)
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
    // Verify DOCUMENT -> ASSET connector endpoints still snap precisely to their new borders.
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
    // The attributeless WORKSPACE entity must no longer show two adjacent identical-size overlapping rects where the second lacks a stroke.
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

fn extract_edge_label_rects(svg: &str) -> Vec<(f32, f32, f32, f32)> {
    let mut rects = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = svg[cursor..].find("<rect data-edge-id=") {
        let start = cursor + rel;
        let Some(end) = svg[start..].find("/>").map(|i| start + i + 2) else {
            break;
        };
        let tag = &svg[start..end];
        if let (Some(x), Some(y), Some(w), Some(h)) = (
            attr(tag, "x").and_then(|v| v.parse::<f32>().ok()),
            attr(tag, "y").and_then(|v| v.parse::<f32>().ok()),
            attr(tag, "width").and_then(|v| v.parse::<f32>().ok()),
            attr(tag, "height").and_then(|v| v.parse::<f32>().ok()),
        ) {
            rects.push((x, y, w, h));
        }
        cursor = end;
    }
    rects
}

fn attr<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!(" {key}=\"");
    let s = tag.find(&needle)? + needle.len();
    let len = tag[s..].find('"')?;
    Some(&tag[s..s + len])
}
