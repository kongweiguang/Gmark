// @author kongweiguang

use std::ops::Range;

use gmark_ui::text::source_layout::source_monospace_font_family;
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_code_font_stack};
use gmark_ui::theme::Theme;
use gpui::{Font, FontFallbacks, FontStyle, FontWeight, Pixels, SharedString, TextRun, Window, px};

use super::layout::TableLayoutMetrics;
use super::{InlineTextTree, TableData};

/// The full-precision measurement threshold for small tables; when the number of rows does not exceed this value, each table cell will be adjusted to the correct font size, maintaining pixel-level consistency.
const EXACT_FULL_TABLE_MAX_ROWS: usize = 24;
/// The number of rows at the front of the large table that are measured precisely by default (usually covering the initial viewport visible area).
const EXACT_HEAD_ROWS: usize = 12;
/// The heuristic method for determining the maximum number of rows per column in the large table that require additional precision measurements.
const EXACT_TOP_WIDE_CANDIDATES: usize = 6;
/// For each column in the large table, the number of evenly spaced samples is increased to capture deviations in the width of mixed fonts or special characters.
const EXACT_STRIDE_SAMPLES: usize = 6;
/// The maximum number of visible rows that can be accurately measured when using viewport perception for measurement.
const EXACT_VIEWPORT_MAX_ROWS: usize = 24;

/// Parse the inline code to determine the font family and fallback chain. Prioritize using theme settings and fall back to platform-based even-width fonts.
pub(super) fn resolve_code_font_spec(theme: &Theme) -> ResolvedGpuiFont {
    resolve_gpui_code_font_stack(
        theme.markdown_style.typography.code_font_family.as_deref(),
        "",
    )
}

/// Merge the fallback chain of the code style package with the main font and its fallback chain of the reference font (deduplicate and exclude the main font of the code).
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
    // The fallback font in the single font editor stack is located in the family, not in the fallbacks. It needs to be included together to match the actual renderings.
    push_unique(base_font.family.as_ref());
    if let Some(list) = base_font.fallbacks.as_ref() {
        for font in list.fallback_list() {
            push_unique(font);
        }
    }
    (!merged.is_empty()).then(|| FontFallbacks::from_fonts(merged))
}

/// Heuristic estimation of the preferred pixel width for a single table cell without soft line wrap, considering the character width allocated to zero (including horizontal chrome).
///
/// Used for quick filtering of the widest candidate rows in each column for large tables (>24 rows), avoiding synchronous invocation of DirectWrite `shape_text` for tens of thousands of table cells.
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

/// Maintain the top K rows with fixed capacities. These rows are sorted in descending order based on their widths. `(row_index, estimated_width)`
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

/// Combine the front row, optional viewport row, heuristic widest candidate row, and equidistant sampling row into a bounded deduplicate index list.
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

/// Calculate the index of representative sampled rows for all columns in large tables (single-pass scanning, friendly to cache).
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

/// Calculate the index of representative sample rows in a large table for a single column.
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

/// Measure the preferred pixel width of each column without line wrap, considering the horizontal size of the table cells.
///
/// For small tables (<=24 rows), full precision formatting is required. For large tables, a
/// combination of "table header precise measurement", "single-pass character width heuristic
/// filtering", and "bounded representative sample precise formatting" is used. This approach
/// reduces the number of synchronous DirectWrite `shape_text` calls for a 5000x8-sized table from
/// approximately 40,000 to <=200 calls.
pub fn measure_preferred_column_widths_with_metrics(
    table: &TableData,
    metrics: TableLayoutMetrics,
    window: &mut Window,
    theme: &Theme,
) -> Vec<f32> {
    measure_preferred_column_widths_inner(table, metrics, None, window, theme)
}

/// Viewport-aware column width measurement entry: In addition to table headers, front rows,
/// heuristic widest candidate rows, and equidistant samples, it precisely measures the range of
/// currently visible rows, ensuring accurate column widths for the screen content after scrolling
/// through large tables.
// Reason: Reserved for use by giant tables when scrolling in the viewport, to adjust the column width according to the visible rows. Removed after integrating with blocks/render/table.rs.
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

/// Incremental measurement of the preferred pixel width of a single column (including the horizontal chrome of the table cell), used for local refreshing after editing content in a single column.
///
/// By using a bounded heuristic sampling strategy, it is possible to avoid synchronizing thousands of rows for individual edits to large tables. `shape_text`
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
#[path = "../../../tests/unit/markdown/table/layout_measure.rs"]
mod tests;
