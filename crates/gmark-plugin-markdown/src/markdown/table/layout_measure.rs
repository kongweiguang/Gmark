// @author kongweiguang

use std::ops::Range;

use gmark_ui::text::source_layout::source_monospace_font_family;
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_code_font_stack};
use gmark_ui::theme::Theme;
use gpui::{Font, FontFallbacks, FontStyle, FontWeight, Pixels, SharedString, TextRun, Window, px};

use super::layout::TableLayoutMetrics;
use super::{InlineTextTree, TableData};

/// 小表全量精确测量阈值；行数不超过该值时每个单元格均执行真实字体整形，保持像素级一致。
const EXACT_FULL_TABLE_MAX_ROWS: usize = 24;
/// 大表默认精确测量的前部行数（通常覆盖初始视口可见区）。
const EXACT_HEAD_ROWS: usize = 12;
/// 大表每列额外精确测量的启发式最宽候选行数。
const EXACT_TOP_WIDE_CANDIDATES: usize = 6;
/// 大表每列额外精确测量的等距采样行数，用于捕获混合字体或特殊字形的宽度偏差。
const EXACT_STRIDE_SAMPLES: usize = 6;
/// 视口感知测量时最多额外精确测量的当前可见行数。
const EXACT_VIEWPORT_MAX_ROWS: usize = 24;

/// 解析行内代码测量字体族与回退链，优先使用主题配置并回退到平台等宽字体。
pub(super) fn resolve_code_font_spec(theme: &Theme) -> ResolvedGpuiFont {
    resolve_gpui_code_font_stack(
        theme.markdown_style.typography.code_font_family.as_deref(),
        "",
    )
}

/// 合并代码样式包自身的回退链与基准字体的主字体及回退链（去重且排除代码主字体）。
fn merge_code_font_fallbacks(
    code_fallbacks: Option<&FontFallbacks>,
    base_font: &Font,
    primary: &str,
) -> Option<FontFallbacks> {
    let mut merged = Vec::new();
    let mut push_unique = |candidate: &str| {
        if candidate.is_empty() || candidate.eq_ignore_ascii_case(primary) {
            return;
        }
        if !merged
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(candidate))
        {
            merged.push(candidate.to_owned());
        }
    };
    if let Some(list) = code_fallbacks {
        for font in list.fallback_list() {
            push_unique(font);
        }
    }
    // 单字体编辑器栈的回退字体位于 family 而非 fallbacks，需一并纳入以匹配实际渲染。
    push_unique(base_font.family.as_ref());
    if let Some(list) = base_font.fallbacks.as_ref() {
        for font in list.fallback_list() {
            push_unique(font);
        }
    }
    (!merged.is_empty()).then(|| FontFallbacks::from_fonts(merged))
}

/// 按零分配字符宽度启发式估算单个单元格无软换行时的首选像素宽度（含水平 chrome）。
///
/// 用于大表（>24 行）单遍快速筛选每列最宽候选行，避免对数万单元格同步调用 DirectWrite `shape_text`。
pub(super) fn estimate_cell_preferred_width(
    cell: &InlineTextTree,
    is_header: bool,
    metrics: TableLayoutMetrics,
) -> f32 {
    let em = metrics.text_size.max(1.0);
    let chrome_width = metrics.cell_chrome_width();
    let mut current_line = 0.0_f32;
    let mut max_line = 0.0_f32;

    for fragment in &cell.fragments {
        if fragment.text.is_empty() {
            continue;
        }
        let is_code = fragment.style.code;
        let is_bold = fragment.style.bold || (is_header && metrics.show_table_headers);
        let style_scale = if is_bold { 1.07 } else { 1.0 };
        for ch in fragment.text.chars() {
            if ch == '\n' {
                max_line = max_line.max(current_line);
                current_line = 0.0;
                continue;
            }
            if ch == '\r' {
                continue;
            }
            let factor = estimated_char_width_em(ch, is_code);
            current_line += factor * em * style_scale;
        }
    }

    max_line.max(current_line) + chrome_width
}

fn estimated_char_width_em(ch: char, is_code: bool) -> f32 {
    let code_point = ch as u32;
    if matches!(code_point, 0x0300..=0x036F | 0x200B..=0x200F | 0xFEFF) {
        return 0.0;
    }
    if ch == '\t' {
        return if is_code { 2.4 } else { 2.0 };
    }
    if ch.is_ascii() {
        if is_code {
            return 0.61;
        }
        return match ch {
            'i' | 'l' | 'I' | 'j' | 'f' | 't' | 'r' | '.' | ',' | ':' | ';' | '!' | '|' | '\''
            | '`' | ' ' | '(' | ')' | '[' | ']' | '{' | '}' => 0.34,
            'W' | 'M' | 'm' | 'w' | '@' | '%' | '#' | '&' => 0.84,
            'A'..='Z' => 0.66,
            _ => 0.55,
        };
    }
    match code_point {
        0x1100..=0x11FF
        | 0x2E80..=0x9FFF
        | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x20000..=0x2FFFF => 1.02,
        0x2600..=0x27BF | 0x1F000..=0x1FAFF => 1.15,
        _ => 0.62,
    }
}

/// 维护固定容量 Top-K 最宽候选行 `(row_index, estimated_width)`，按宽度降序排列。
fn insert_top_wide_candidate(
    candidates: &mut Vec<(usize, f32)>,
    row_index: usize,
    width: f32,
    limit: usize,
) {
    if limit == 0 || !width.is_finite() {
        return;
    }
    if candidates.len() >= limit
        && candidates
            .last()
            .is_some_and(|&(_, min_width)| width <= min_width)
    {
        return;
    }
    let pos = candidates
        .iter()
        .position(|&(_, existing)| width > existing)
        .unwrap_or(candidates.len());
    candidates.insert(pos, (row_index, width));
    if candidates.len() > limit {
        candidates.pop();
    }
}

/// 将前部行、可选视口行、启发式最宽候选行与等距采样行合并为有界去重索引列表。
fn finalize_sample_indices(
    row_count: usize,
    viewport_rows: Option<&Range<usize>>,
    top_wide: &[(usize, f32)],
) -> Vec<usize> {
    if row_count <= EXACT_FULL_TABLE_MAX_ROWS {
        return (0..row_count).collect();
    }
    let mut indices = Vec::with_capacity(
        EXACT_HEAD_ROWS
            + EXACT_TOP_WIDE_CANDIDATES
            + EXACT_STRIDE_SAMPLES
            + EXACT_VIEWPORT_MAX_ROWS,
    );
    indices.extend(0..EXACT_HEAD_ROWS.min(row_count));
    if let Some(viewport) = viewport_rows {
        let start = viewport.start.min(row_count);
        let end = viewport
            .end
            .min(row_count)
            .min(start.saturating_add(EXACT_VIEWPORT_MAX_ROWS));
        indices.extend(start..end);
    }
    indices.extend(top_wide.iter().map(|&(row_index, _)| row_index));
    let tail_len = row_count.saturating_sub(EXACT_HEAD_ROWS);
    if tail_len > 0 {
        let step = (tail_len / EXACT_STRIDE_SAMPLES.max(1)).max(1);
        let mut cursor = EXACT_HEAD_ROWS;
        let mut added = 0usize;
        while cursor < row_count && added < EXACT_STRIDE_SAMPLES {
            indices.push(cursor);
            cursor = cursor.saturating_add(step);
            added += 1;
        }
    }
    indices.sort_unstable();
    indices.dedup();
    indices
}

/// 计算全部列的大表代表性采样行索引（单遍扫描，缓存友好）。
pub(super) fn select_table_sample_row_indices(
    table: &TableData,
    column_count: usize,
    metrics: TableLayoutMetrics,
    viewport_rows: Option<&Range<usize>>,
) -> Vec<Vec<usize>> {
    let row_count = table.rows.len();
    if row_count <= EXACT_FULL_TABLE_MAX_ROWS {
        let all_rows = (0..row_count).collect::<Vec<_>>();
        return vec![all_rows; column_count];
    }

    let mut top_wide = vec![Vec::with_capacity(EXACT_TOP_WIDE_CANDIDATES); column_count];
    for (row_index, row) in table.rows.iter().enumerate().skip(EXACT_HEAD_ROWS) {
        for (column, cell) in row.iter().enumerate().take(column_count) {
            let est = estimate_cell_preferred_width(cell, false, metrics);
            insert_top_wide_candidate(
                &mut top_wide[column],
                row_index,
                est,
                EXACT_TOP_WIDE_CANDIDATES,
            );
        }
    }

    top_wide
        .iter()
        .map(|candidates| finalize_sample_indices(row_count, viewport_rows, candidates))
        .collect()
}

/// 计算单个列的大表代表性采样行索引。
pub(super) fn select_column_sample_row_indices(
    table: &TableData,
    column: usize,
    metrics: TableLayoutMetrics,
    viewport_rows: Option<&Range<usize>>,
) -> Vec<usize> {
    let row_count = table.rows.len();
    if row_count <= EXACT_FULL_TABLE_MAX_ROWS {
        return (0..row_count).collect();
    }

    let mut top_wide = Vec::with_capacity(EXACT_TOP_WIDE_CANDIDATES);
    for (row_index, row) in table.rows.iter().enumerate().skip(EXACT_HEAD_ROWS) {
        if let Some(cell) = row.get(column) {
            let est = estimate_cell_preferred_width(cell, false, metrics);
            insert_top_wide_candidate(&mut top_wide, row_index, est, EXACT_TOP_WIDE_CANDIDATES);
        }
    }

    finalize_sample_indices(row_count, viewport_rows, &top_wide)
}

/// 按统一排版度量测量每一列在无软换行时的首选像素宽度（含单元格水平 chrome）。
///
/// 小表（<=24 行）全量精确整形；大表采用“表头精确测量 + 单遍字符宽度启发式筛选 + 有界代表性样本精确整形”，
/// 将 5000x8 表格的同步 DirectWrite `shape_text` 调用从 ~40,000 次降至 <=200 次。
pub fn measure_preferred_column_widths_with_metrics(
    table: &TableData,
    metrics: TableLayoutMetrics,
    window: &mut Window,
    theme: &Theme,
) -> Vec<f32> {
    measure_preferred_column_widths_inner(table, metrics, None, window, theme)
}

/// 视口感知列宽测量入口：除表头、前部行、启发式最宽候选行与等距样本外，
/// 额外精确测量当前可见行范围，确保大表深滚后当前屏幕内容列宽精准。
#[allow(dead_code)]
pub fn measure_preferred_column_widths_with_viewport(
    table: &TableData,
    visible_rows: Range<usize>,
    metrics: TableLayoutMetrics,
    window: &mut Window,
    theme: &Theme,
) -> Vec<f32> {
    measure_preferred_column_widths_inner(table, metrics, Some(&visible_rows), window, theme)
}

fn measure_preferred_column_widths_inner(
    table: &TableData,
    metrics: TableLayoutMetrics,
    viewport_rows: Option<&Range<usize>>,
    window: &mut Window,
    theme: &Theme,
) -> Vec<f32> {
    let column_count = table.header.len().max(1);
    let code_font_spec = resolve_code_font_spec(theme);
    let mut preferred_widths = vec![metrics.cell_chrome_width(); column_count];

    for (column, cell) in table.header.iter().enumerate() {
        preferred_widths[column] = preferred_widths[column].max(measure_cell_preferred_width(
            cell,
            true,
            metrics,
            &code_font_spec,
            window,
            theme,
        ));
    }

    let sampled_by_column =
        select_table_sample_row_indices(table, column_count, metrics, viewport_rows);
    for (column, sample_rows) in sampled_by_column.into_iter().enumerate() {
        for row_index in sample_rows {
            if let Some(cell) = table.rows.get(row_index).and_then(|row| row.get(column)) {
                preferred_widths[column] =
                    preferred_widths[column].max(measure_cell_preferred_width(
                        cell,
                        false,
                        metrics,
                        &code_font_spec,
                        window,
                        theme,
                    ));
            }
        }
    }

    preferred_widths
}

/// 增量测量单个列的首选像素宽度（含单元格水平 chrome），用于单列内容编辑后的局部刷新。
///
/// 复用有界启发式采样策略，避免大表编辑单格时对整列数千行同步调用 `shape_text`。
pub fn measure_single_column_preferred_width(
    table: &TableData,
    column: usize,
    metrics: TableLayoutMetrics,
    window: &mut Window,
    theme: &Theme,
) -> f32 {
    let code_font_spec = resolve_code_font_spec(theme);
    let mut preferred = metrics.cell_chrome_width();

    if let Some(cell) = table.header.get(column) {
        preferred = preferred.max(measure_cell_preferred_width(
            cell,
            true,
            metrics,
            &code_font_spec,
            window,
            theme,
        ));
    }

    let sample_rows = select_column_sample_row_indices(table, column, metrics, None);
    for row_index in sample_rows {
        if let Some(cell) = table.rows.get(row_index).and_then(|row| row.get(column)) {
            preferred = preferred.max(measure_cell_preferred_width(
                cell,
                false,
                metrics,
                &code_font_spec,
                window,
                theme,
            ));
        }
    }

    preferred
}

fn measure_cell_preferred_width(
    cell: &InlineTextTree,
    is_header: bool,
    metrics: TableLayoutMetrics,
    code_font_spec: &ResolvedGpuiFont,
    window: &mut Window,
    theme: &Theme,
) -> f32 {
    let chrome_width = metrics.cell_chrome_width();
    if cell.visible_len() == 0 {
        return chrome_width;
    }

    let cache = cell.render_cache();
    let text = cache.visible_text();
    if text.is_empty() {
        return chrome_width;
    }

    let display_text = SharedString::from(text.to_string());
    let mut font = window.text_style().font();
    if is_header && metrics.show_table_headers {
        font.weight = metrics.header_weight;
    }
    let base_run = TextRun {
        len: display_text.len(),
        font,
        color: theme.colors.text_default,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs = measurement_runs(&cache, &base_run, code_font_spec);
    let font_size = px(metrics.text_size);

    let text_width = window
        .text_system()
        .shape_text(display_text, font_size, &runs, None, None)
        .ok()
        .map(|lines| {
            lines
                .iter()
                .map(|line| line.width())
                .max()
                .unwrap_or(Pixels::ZERO)
        })
        .unwrap_or(Pixels::ZERO);

    f32::from(text_width) + chrome_width
}

fn measurement_runs(
    cache: &crate::markdown::inline::InlineRenderCache,
    base_run: &TextRun,
    code_font_spec: &ResolvedGpuiFont,
) -> Vec<TextRun> {
    let mut boundaries = vec![0, cache.visible_text().len()];
    for span in cache.spans() {
        boundaries.push(span.range.start);
        boundaries.push(span.range.end);
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut runs = Vec::new();
    for boundary_pair in boundaries.windows(2) {
        let start = boundary_pair[0];
        let end = boundary_pair[1];
        if start >= end {
            continue;
        }

        let inline_style = cache.style_at(start);
        let mut font = base_run.font.clone();
        if inline_style.bold && font.weight < FontWeight::BOLD {
            font.weight = FontWeight::BOLD;
        }
        if inline_style.italic {
            font.style = FontStyle::Italic;
        }
        if inline_style.code {
            let primary = code_font_spec
                .family
                .clone()
                .unwrap_or_else(|| SharedString::from(source_monospace_font_family()));
            font.fallbacks = merge_code_font_fallbacks(
                code_font_spec.fallbacks.as_ref(),
                &base_run.font,
                primary.as_ref(),
            );
            font.family = primary;
        }

        runs.push(TextRun {
            len: end - start,
            font,
            color: base_run.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }

    if runs.is_empty() {
        vec![base_run.clone()]
    } else {
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_metrics() -> TableLayoutMetrics {
        TableLayoutMetrics {
            padding_x: 12.0,
            padding_y: 8.0,
            border_width: 1.0,
            text_size: 16.0,
            header_weight: FontWeight::SEMIBOLD,
            show_table_headers: true,
        }
    }

    #[test]
    fn small_table_shapes_every_row_exactly() {
        let metrics = test_metrics();
        let rows = (0..10)
            .map(|i| vec![InlineTextTree::plain(format!("row {i}"))])
            .collect::<Vec<_>>();
        let table = TableData {
            header: vec![InlineTextTree::plain("Col")],
            alignments: vec![Default::default()],
            rows,
        };
        let sampled = select_table_sample_row_indices(&table, 1, metrics, None);
        assert_eq!(sampled[0], (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn large_table_bounds_samples_and_captures_widest_tail_row() {
        let metrics = test_metrics();
        let mut rows = (0..5000)
            .map(|i| {
                vec![
                    InlineTextTree::plain(format!("r{i}")),
                    InlineTextTree::plain("短文本"),
                ]
            })
            .collect::<Vec<_>>();
        rows[4999][0] = InlineTextTree::plain("extremely wide trailing ascii cell ".repeat(6));
        rows[3333][1] =
            InlineTextTree::plain("超级宽的中文表格单元格内容用于验证启发式候选捕获".repeat(3));

        let table = TableData {
            header: vec![InlineTextTree::plain("A"), InlineTextTree::plain("B")],
            alignments: vec![Default::default(), Default::default()],
            rows,
        };
        let sampled = select_table_sample_row_indices(&table, 2, metrics, None);
        assert_eq!(sampled.len(), 2);
        assert!(
            sampled[0].len() <= EXACT_FULL_TABLE_MAX_ROWS,
            "col 0 sampled {} rows > bound {EXACT_FULL_TABLE_MAX_ROWS}",
            sampled[0].len()
        );
        assert!(sampled[0].contains(&0));
        assert!(sampled[0].contains(&4999));
        assert!(sampled[1].contains(&3333));

        // 单列采样同样有界且命中编辑后的最宽行。
        let single = select_column_sample_row_indices(&table, 1, metrics, None);
        assert!(single.len() <= EXACT_FULL_TABLE_MAX_ROWS);
        assert!(single.contains(&3333));
    }

    #[test]
    fn heuristic_distinguishes_cjk_narrow_and_multiline_cells() {
        let metrics = test_metrics();
        let empty = estimate_cell_preferred_width(&InlineTextTree::plain(""), false, metrics);
        let narrow =
            estimate_cell_preferred_width(&InlineTextTree::plain("iiiiiiiiii"), false, metrics);
        let cjk = estimate_cell_preferred_width(
            &InlineTextTree::plain("中文宽度测试文本"),
            false,
            metrics,
        );
        let multiline = estimate_cell_preferred_width(
            &InlineTextTree::plain("short\nshort\nvery long line content"),
            false,
            metrics,
        );
        assert!((empty - metrics.cell_chrome_width()).abs() <= 1e-4);
        assert!(cjk > narrow);
        assert!(
            multiline
                > estimate_cell_preferred_width(&InlineTextTree::plain("short"), false, metrics)
        );
    }
}
