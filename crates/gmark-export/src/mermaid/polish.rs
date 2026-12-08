// @author kongweiguang

//! Mermaid 布局级风格规整与轻量 SVG 抛光。
//!
//! 优先在 `mermaid_rs_renderer::Layout` 结构层直接改写各图表的配色与样式（零字符串脆弱性），
//! 仅对 `render_svg` 内部写死无法通过 `Theme`/`LayoutConfig` 覆盖的少量属性（如硬编码浅灰网格线、
//! 硬编码亮色象限/时间轴背景、生硬 3px 圆角、以及 ER 无属性实体的表头遮挡描边缺陷）做精准后处理。

#[path = "polish_graph.rs"]
mod graph;

use mermaid_rs_renderer::layout::DiagramData;
use mermaid_rs_renderer::{DiagramKind, Layout, LayoutConfig, Theme};

use self::graph::{
    fix_er_header_overpaint, normalize_er_entity_heights, normalize_gitgraph_commit_labels,
    normalize_graph_edge_labels, polish_edge_label_rects,
};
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
