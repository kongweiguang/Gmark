// @author kongweiguang

use gmark_ui::text::source_layout::source_monospace_font_family;
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_code_font_stack};
use gmark_ui::theme::Theme;
use gpui::{Font, FontFallbacks, FontStyle, FontWeight, Pixels, SharedString, TextRun, Window, px};

use super::layout::TableLayoutMetrics;
use super::{InlineTextTree, TableData};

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

/// 按统一排版度量测量每一列在无软换行时的首选像素宽度（含单元格水平 chrome）。
pub fn measure_preferred_column_widths_with_metrics(
    table: &TableData,
    metrics: TableLayoutMetrics,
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

    for row in &table.rows {
        for (column, cell) in row.iter().enumerate().take(column_count) {
            preferred_widths[column] = preferred_widths[column].max(measure_cell_preferred_width(
                cell,
                false,
                metrics,
                &code_font_spec,
                window,
                theme,
            ));
        }
    }

    preferred_widths
}

/// 增量测量单个列的首选像素宽度（含单元格水平 chrome），用于单列内容编辑后的局部刷新。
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

    for row in &table.rows {
        if let Some(cell) = row.get(column) {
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
    let cache = cell.render_cache();
    let text = cache.visible_text();
    let chrome_width = metrics.cell_chrome_width();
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
