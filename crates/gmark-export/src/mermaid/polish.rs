// @author kongweiguang

//! Mermaid 布局级风格规整与轻量 SVG 抛光。
//!
//! 优先在 `mermaid_rs_renderer::Layout` 结构层直接改写各图表的配色与样式（零字符串脆弱性），
//! 仅对 `render_svg` 内部写死无法通过 `Theme`/`LayoutConfig` 覆盖的少量属性（如硬编码浅灰网格线、
//! 硬编码亮色象限/时间轴背景、生硬 3px 圆角、以及 ER 无属性实体的表头遮挡描边缺陷）做精准后处理。

use std::collections::HashMap;

use mermaid_rs_renderer::layout::DiagramData;
use mermaid_rs_renderer::{DiagramKind, Layout, LayoutConfig, Theme};

use super::palette::{MermaidPalette, blend_rgb, rgb_to_hex};

/// 甘特图网格线裁齐所需的动态几何参数，避免任何字号或无分组场景下的硬编码坐标偏移。
#[derive(Clone, Copy, Debug)]
pub(crate) struct GanttTrimBounds {
    pub(crate) old_full_w: f32,
    pub(crate) chart_right: f32,
    pub(crate) left_accent_w: f32,
}

/// 在 `compute_layout` 之后、`render_svg` 之前，把各图表的布局颜色与几何异常收口到统一规范。
pub(crate) fn unify_layout_theme(
    layout: &mut Layout,
    palette: MermaidPalette,
    theme: &Theme,
    config: &LayoutConfig,
) {
    // ER 实体：统一实色卡片底色，并修正 `shape_size` 与 `render_er_node` 行高估算不一致导致的底部大空白。
    if layout.kind == DiagramKind::Er {
        let surface_hex = rgb_to_hex(palette.surface);
        for node in layout.nodes.values_mut() {
            if node.style.fill.is_none() {
                node.style.fill = Some(surface_hex.clone());
            }
        }
        normalize_er_entity_heights(layout, theme, config);
    }

    // 图论类图表（State / Class / ER / Flowchart）：确保外侧回折边（如状态回退边）的通道与标签
    // 不因画布左边界钳制而压进主干边标签或节点边框，且画布左右留白同步扩展不裁切。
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
            // 甘特图分组采用克制斑马纹与主题色条，摒弃随机 180° 色相旋转与亮白膏药。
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
                // 使用任务行中心 Y 匹配分组区间，避免首行上边界与上一分组下边界重合导致错配。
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
                    // 按分值区间映射主题语义色，并控制底色明度使 `primary_text_color` 分值数字始终清晰可读。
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

/// 规整甘特图时间轴与左侧分组列宽度：
/// - 若适度放宽时间轴（≤ 1.65x 且总宽 ≤ 640px）即可让短任务条把文字完整居中放进进度条内，
///   则统一把任务文字收入条内，并把左侧多余的空任务列收紧到仅贴合分组名称，彻底消除“上面空两行、下面挤最左”的割裂感；
/// - 始终给最右侧日期刻度（如 `2026-08-08`）留足安全右边距，避免贴边或裁切。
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

    // 估算每个非里程碑任务要想把文字完整放进进度条内所需的最小缩放比例。
    let mut required_scale = 1.0f32;
    let mut all_fit_reasonably = true;
    for task in &gantt.tasks {
        if matches!(task.status, Some(mermaid_rs_renderer::ir::GanttStatus::Milestone)) {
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
        (compact_left, (old_chart_w * required_scale).max(old_chart_w))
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

    // 为最右侧居中绘制的日期标签（约 60px 宽的一半 + 余量）确保充足右边距。
    let right_tick_pad = (theme.font_size * 2.8).max(38.0);
    Some(gantt.chart_x + gantt.chart_width + right_tick_pad)
}

/// 将用户旅程图拉平为标准的单行水平旅程带：
/// - 消除上游把不同 `section` 堆成对角线楼梯造成的右上/左下大面积空白黑洞；
/// - 让每个 `section` 胶囊严格对齐所属首尾任务卡片，相邻分组保持清晰间隔；
/// - 重算底部时间轴箭头严丝合缝包裹最左到最右卡片/分组，杜绝右端胶囊伸出箭头之外。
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
    let card_y = top_y + header_h + journey.score_radius * 2.0 + journey.card_gap_y + theme.font_size * 0.25;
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

    // 所有分组标题条置于同一水平带，且左右严格对齐该分组内首尾任务卡片的外缘。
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

/// 为饼图右侧图例文字预留安全右边距，避免长英文/中文图例贴近 SVG 右边缘。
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

/// 轻量 CJK/ASCII 混合宽度估算（全角字符 ~1.05em，半角字符 ~0.60em），用于布局留白安全下界。
fn estimate_text_width_px(text: &str, font_size: f32) -> f32 {
    let units: f32 = text
        .chars()
        .map(|ch| if ch.is_ascii() { 0.60 } else { 1.05 })
        .sum();
    units * font_size
}

/// 轻量 SVG 视觉抛光：统一节点圆角、替换渲染器内写死的亮色辅助色、裁齐甘特图右边缘网格毛刺、
/// 并修复 ER 实体描边遮挡问题。
pub(crate) fn polish_rendered_svg(
    svg: &str,
    kind: DiagramKind,
    palette: MermaidPalette,
    gantt_trim_bounds: Option<GanttTrimBounds>,
) -> String {
    let mut out = svg.to_string();

    // 1. 统一节点卡片的现代柔和圆角（3px -> 6px，Gantt 条 3px -> 4px），
    //    并抛光边标签底框（更柔和的 4px 圆角、高不透明度防止连线透底发脏、克制描边），
    //    让流程图、时序图、类图、状态图与 ER 图具备同一套 Apple/Linear 几何质感。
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

    // 2. 替换 `mermaid-rs-renderer` 中硬编码且无法通过 Theme 覆盖的亮色辅助色。
    let grid_hex = rgb_to_hex(palette.border_subtle);
    let text_hex = rgb_to_hex(palette.text);
    let surface_hex = rgb_to_hex(palette.surface);
    let bg_hex = rgb_to_hex(palette.background);

    match kind {
        DiagramKind::Gantt => {
            // 根治深色模式下甘特图刺眼白网格线 `#E2E8F0`
            out = out.replace("stroke=\"#E2E8F0\"", &format!("stroke=\"{grid_hex}\""));
            // 裁齐水平网格线右端（消除 `full_width = chart_right + label_x` 伸出时间轴外的毛刺）
            // 且起点按实际分组竖条宽度避让（无分组时保持 0.00 不留缺口）。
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
            // 柔和化任务条边框，避免高对比边框与网格线缠绕
            let primary_border = rgb_to_hex(palette.border);
            out = out.replace(
                &format!("stroke=\"{primary_border}\" stroke-width=\"1\"/>"),
                &format!("stroke=\"{bg_hex}\" stroke-width=\"1\" stroke-opacity=\"0.45\"/>"),
            );
        }
        DiagramKind::Er => {
            // 修复无属性 ER 实体（如 WORKSPACE）被同尺寸无描边表头矩形盖住外框描边的缺陷。
            out = fix_er_header_overpaint(&out);
            // 将 PK/FK/UK 硬编码徽章色收口为当前主题柔和语义色。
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

/// 修复 `mermaid-rs-renderer` 的 `render_er_node` 在实体无属性时输出两个同坐标、同尺寸 `<rect>`
/// 且后一个无 `stroke` 盖住外框描边的缺陷：合并为单个保留表头底色与完整外框描边的 `<rect>`。
fn fix_er_header_overpaint(svg: &str) -> String {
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

/// 精确对齐 `render_er_node` 的行高模型，消除 `shape_size` 把 `---` 分隔符和大 `node_padding_y`
/// 重复计入 ER 实体高度造成的底部大片空白，同时按垂直层级同步收紧下游实体、连线与画布总高度。
fn normalize_er_entity_heights(layout: &mut Layout, theme: &Theme, config: &LayoutConfig) {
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

    // 按原始 Y 坐标将 ER 实体划分为水平层（同一层内 Y 区间重叠的节点共享层基线），
    // 这样既支持纵向串行 ER 图，也能正确处理多列并排实体。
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

    // 1. 应用每个实体的新高度与层级上移量。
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

    // 2. 同步重对齐所有关系连线端点与标签锚点，保持鸦脚符号严丝合缝贴合实体边框。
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
                    // 横向 ER 图（direction LR）端点附着在实体左右侧，按比例映射到新高度避免偏移。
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

/// 规整图论类图表的边路径与标签锚点：
/// 1. 消除上游路由把同轴直连边绕行自身预留标签障碍形成的 `└─┐ / ┌─┘` 歪折毛刺，恢复笔直同轴连线与居中标签；
/// 2. 拓宽外侧回折边（如状态回退边 `编辑中 --> 草稿`）通道并将标签居中落位，避免被画布左边界钳制而撞上主干边标签。
fn normalize_graph_edge_labels(layout: &mut Layout, theme: &Theme, config: &LayoutConfig) {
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

    // 先收集所有边的初始标签盒，便于识别冲突。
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
        // 识别外侧竖直回折段：`points[1..len-1]` 近似同 X 且位于起止节点同一外侧。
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

        // 计算该回折通道在 Y 区间内需要避让的所有障碍（可见节点 + 其它边标签）。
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

    // 检查所有点、节点与标签盒的左右极值，若越过左/右安全边距则统一平移并扩展画布宽。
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

/// 拉直被上游“预留标签障碍（`edge-label-reserved`）”逼弯成 `└─┐ / ┌─┘` 歪折的同轴直连边：
/// 仅当起止端口真正处于上下对向（bottom→top / top→bottom）或左右对向（right→left / left→right）、
/// 同一有序节点对没有平行重边、且直连走廊内无任何其它可见节点阻挡时才恢复为 2 点直线并将标签严丝合缝居中，
/// 从而绝不误伤侧边回折边（如 `left→left` 的回退边）或真实绕障边。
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

        // 情形 A：纵向同轴对向端口（bottom -> top 或 top -> bottom）。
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

        // 情形 B：横向同轴对向端口（right -> left 或 left -> right）。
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

/// 修正横向 GitGraph 中分叉点（如 `init`）斜置提交标签直接压在向下垂直分支线上的视觉冲突：
/// 识别从该提交点垂直向下引出子分支的箭头，仅将该提交的斜置标签向左微移让出通道。
fn normalize_gitgraph_commit_labels(gitgraph: &mut mermaid_rs_renderer::layout::GitGraphLayout) {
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

/// 抛光边标签底框 `<rect data-edge-id=...>`：统一 4px 圆角、提升可见底框不透明度避免连线透底发脏，
/// 并保持不可见底框（`0.00`）原样透明。
fn polish_edge_label_rects(svg: &str) -> String {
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

/// 统计 ER 实体中的有效属性行数（与 `mermaid_rs_renderer::render::parse_er_attributes` 一致：
/// 第 0 行为实体名，跳过 `---` 分隔行与空白行）。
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

    // 有属性实体的表头矩形与外框同宽同顶边但高度更小：将其微缩嵌在外框描边内侧，
    // 防止无描边表头盖住外框上半圈边框导致上下边框粗细不一。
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

fn extract_rect_geometry<'a>(tag: &'a str) -> Option<(&'a str, &'a str, &'a str, &'a str)> {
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
