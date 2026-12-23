// @author kongweiguang

//! 表格列宽自适应测量与拖拽缩放布局。

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gmark_ui::text::source_layout::source_monospace_font_family;
use gmark_ui::theme::Theme;
use gpui::{FontStyle, FontWeight, Pixels, SharedString, TextRun, Window, px};

use super::{InlineTextTree, TableData};

/// 统一的表格排版度量与自动最小列宽契约，保证渲染、测量缓存和吸顶表头共享同一套像素规则。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableLayoutMetrics {
    pub padding_x: f32,
    pub padding_y: f32,
    pub border_width: f32,
    pub text_size: f32,
    pub header_weight: FontWeight,
    pub show_table_headers: bool,
}

impl TableLayoutMetrics {
    /// 从当前主题与表头强调开关解析表格有效度量。
    pub fn from_theme(theme: &Theme, show_table_headers: bool) -> Self {
        let ms = &theme.markdown_style;
        let padding_x = ms.blocks.table_cell_padding_x.max(12.0);
        let padding_y = ms.blocks.table_cell_padding_y.max(8.0);
        let border_width = ms.blocks.table_border_width.max(0.0);
        let text_size = ms.typography.text_size.max(1.0);
        let header_weight = ms.typography.table_header_weight.to_font_weight();
        Self {
            padding_x,
            padding_y,
            border_width,
            text_size,
            header_weight,
            show_table_headers,
        }
    }

    /// 自动布局时的可读最小列宽（像素）。
    /// 手动拖拽/键盘调整列宽仍保留独立的 48px 交互下限，避免破坏既有缩放契约。
    pub fn min_column_width(&self) -> f32 {
        2.0 * self.padding_x + self.border_width + (3.0 * self.text_size).max(48.0)
    }

    /// 给定列数时表格内容区（不含外框左右边框）的最小像素宽度。
    pub fn min_content_width(&self, column_count: usize) -> f32 {
        self.min_column_width() * column_count.max(1) as f32
    }

    /// 给定列数时表格表面（含外框左右边框）的最小像素宽度。
    pub fn min_table_width(&self, column_count: usize) -> f32 {
        self.min_content_width(column_count) + 2.0 * self.border_width
    }

    /// 单单元格水平 chrome 宽度（左右内距 + 内部分隔线宽）。
    pub fn cell_chrome_width(&self) -> f32 {
        2.0 * self.padding_x + self.border_width
    }
}

/// 单帧解析后的表格几何宽度契约，供表体切片、外挂控件与吸顶表头共同消费。
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTableLayout {
    pub host_width: f32,
    pub table_width: f32,
    pub content_width: f32,
    pub column_widths: Vec<f32>,
    pub fractions: Vec<f32>,
}

/// 语义级列宽测量缓存：只随单元格内容、列数或字体/度量签名失效，
/// 不受 `host_width`、滚动、焦点、悬停或懒物化切片影响。
#[derive(Debug, Clone, Default)]
pub struct TablePreferredWidthsCache {
    pub context_key: u64,
    pub semantic_generation: u64,
    pub preferred_widths: Vec<f32>,
    pub dirty_columns: HashSet<usize>,
    pub has_full_measure: bool,
}

impl TablePreferredWidthsCache {
    /// 判断缓存是否需要完全重置（上下文或列数变化时）。
    pub fn needs_full_reset(&self, context_key: u64, column_count: usize) -> bool {
        !self.has_full_measure
            || self.context_key != context_key
            || self.preferred_widths.len() != column_count
    }

    /// 标记单个列需要重新测量，保留其他列的语义测量结果。
    pub fn mark_column_dirty(&mut self, column: usize) {
        if self.has_full_measure && column < self.preferred_widths.len() {
            self.dirty_columns.insert(column);
        }
    }

    /// 标记整表测量失效（仅在语义结构/字体/样式变化时调用）。
    pub fn clear(&mut self) {
        self.has_full_measure = false;
        self.preferred_widths.clear();
        self.dirty_columns.clear();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableColumnLayout {
    fractions: Vec<f32>,
}

impl TableColumnLayout {
    /// Restores a normalized, process-local view snapshot.
    /// can never make a table unrenderable.
    pub fn from_fractions(fractions: &[f32]) -> Option<Self> {
        if fractions.is_empty() || fractions.iter().any(|fraction| !fraction.is_finite()) {
            return None;
        }
        let sum = fractions
            .iter()
            .map(|fraction| fraction.max(0.0))
            .sum::<f32>();
        if sum <= f32::EPSILON {
            return None;
        }
        Some(Self {
            fractions: fractions
                .iter()
                .map(|fraction| fraction.max(0.0) / sum)
                .collect(),
        })
    }

    pub fn equal(column_count: usize) -> Self {
        let column_count = column_count.max(1);
        let fraction = 1.0 / column_count as f32;
        Self {
            fractions: vec![fraction; column_count],
        }
    }

    pub fn fraction(&self, column: usize) -> f32 {
        self.fractions
            .get(column)
            .copied()
            .unwrap_or_else(|| 1.0 / self.fractions.len().max(1) as f32)
    }

    pub fn fractions(&self) -> Vec<f32> {
        self.fractions.clone()
    }

    pub fn resize_boundary(
        &mut self,
        boundary: usize,
        delta_pixels: f32,
        table_width: f32,
        minimum_pixels: f32,
    ) -> bool {
        if boundary + 1 >= self.fractions.len() || table_width <= 0.0 {
            return false;
        }
        let left = self.fractions[boundary] * table_width;
        let right = self.fractions[boundary + 1] * table_width;
        let total = left + right;
        let min = minimum_pixels.max(1.0).min(total / 2.0);
        let next_left = (left + delta_pixels).clamp(min, total - min);
        let next_right = total - next_left;
        if (next_left - left).abs() <= f32::EPSILON {
            return false;
        }
        self.fractions[boundary] = next_left / table_width;
        self.fractions[boundary + 1] = next_right / table_width;
        true
    }

    /// 使用显式排版度量测量整表并计算连续自适应列宽比例。
    pub fn measure_with_metrics(
        table: &TableData,
        table_width: f32,
        metrics: TableLayoutMetrics,
        window: &mut Window,
        theme: &Theme,
    ) -> Self {
        let preferred_widths =
            measure_preferred_column_widths_with_metrics(table, metrics, window, theme);
        Self::from_preferred_widths(&preferred_widths, table_width, metrics.min_column_width())
    }

    /// 兼容入口：按主题默认且显示表头加粗的度量执行测量。
    pub fn measure(
        table: &TableData,
        table_width: f32,
        window: &mut Window,
        theme: &Theme,
    ) -> Self {
        let metrics = TableLayoutMetrics::from_theme(theme, true);
        Self::measure_with_metrics(table, table_width, metrics, window, theme)
    }

    /// 按线性时间连续公式将首选列宽映射到目标表宽。
    ///
    /// 先以均分线 `q = safe_w / n` 将需求拆成保底部分 `b_i = min(p_i, q)` 与超出部分
    /// `d_i = max(p_i - q, 0)`；宽度紧张时仅按比例压缩超出部分 `lambda`，宽裕时将
    /// 剩余空间均分到各列，避免短列被长列挤压或出现阶跃跳变。
    pub fn from_preferred_widths(
        preferred_widths: &[f32],
        table_width: f32,
        min_column_width: f32,
    ) -> Self {
        if preferred_widths.is_empty() {
            return Self::equal(1);
        }

        let column_count = preferred_widths.len();
        if !table_width.is_finite() || table_width <= 0.0 {
            return Self::equal(column_count);
        }

        let n = column_count as f64;
        let safe_w = (table_width as f64).max(1.0);
        let q = safe_w / n;
        let sanitized_min = if min_column_width.is_finite() {
            (min_column_width as f64).max(0.0)
        } else {
            0.0
        };
        let m = sanitized_min.min(q);

        // 在 f64 中累积以避免极端输入（如 f32::MAX）引发求和溢出或精度损失。
        let mut clamped_preferred = Vec::with_capacity(column_count);
        let mut b_sum = 0.0_f64;
        let mut d_sum = 0.0_f64;
        let mut p_sum = 0.0_f64;
        for &raw in preferred_widths {
            let sanitized = if raw.is_finite() && raw >= 0.0 {
                raw as f64
            } else {
                0.0
            };
            let p_i = sanitized.max(m);
            let b_i = p_i.min(q);
            let d_i = (p_i - q).max(0.0);
            b_sum += b_i;
            d_sum += d_i;
            p_sum += p_i;
            clamped_preferred.push((b_i, d_i));
        }

        let lambda = if d_sum > f32::EPSILON as f64 {
            ((safe_w - b_sum) / d_sum).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let surplus_each = (safe_w - p_sum).max(0.0) / n;

        let mut widths = Vec::with_capacity(column_count);
        let mut w_sum = 0.0_f64;
        for (b_i, d_i) in clamped_preferred {
            let w_i = b_i + lambda * d_i + surplus_each;
            w_sum += w_i;
            widths.push(w_i);
        }

        if !w_sum.is_finite() || w_sum <= f32::EPSILON as f64 {
            return Self::equal(column_count);
        }

        let fractions = widths
            .into_iter()
            .map(|w_i| (w_i / w_sum) as f32)
            .collect::<Vec<_>>();
        if fractions.iter().any(|fraction| !fraction.is_finite()) {
            return Self::equal(column_count);
        }

        Self { fractions }
    }

    /// 将已保存的用户列宽比例投影到当前表宽与最小列宽约束下的可行比例副本。
    ///
    /// 采用迭代水位线（water-fill）钳制下限：被钳制列固定在 `m`，其余列保持原有相对比例。
    /// 返回新副本而不改写 `self`，以便窗口变宽后仍可恢复用户原始拖拽意图。
    pub fn project_to_width(&self, table_width: f32, min_column_width: f32) -> Self {
        if self.fractions.is_empty() {
            return Self::equal(1);
        }
        let n = self.fractions.len();
        if !table_width.is_finite() || table_width <= 0.0 {
            return Self::from_fractions(&self.fractions).unwrap_or_else(|| Self::equal(n));
        }

        let safe_w = table_width.max(1.0);
        let q = safe_w / n as f32;
        let sanitized_min = if min_column_width.is_finite() {
            min_column_width.max(0.0)
        } else {
            0.0
        };
        let m = sanitized_min.min(q);

        let weights = self
            .fractions
            .iter()
            .map(|&value| {
                if value.is_finite() && value > 0.0 {
                    value
                } else {
                    0.0
                }
            })
            .collect::<Vec<_>>();

        if m <= f32::EPSILON {
            let sum: f32 = weights.iter().sum();
            if !sum.is_finite() || sum <= f32::EPSILON {
                return Self::equal(n);
            }
            return Self {
                fractions: weights.into_iter().map(|w| w / sum).collect(),
            };
        }

        let mut fixed = vec![false; n];
        let mut widths = vec![0.0_f32; n];
        let mut remaining_width = safe_w;
        let mut newly_floored = Vec::new();

        loop {
            let unfixed_count = fixed.iter().filter(|&&is_fixed| !is_fixed).count();
            if unfixed_count == 0 {
                break;
            }

            let weight_sum = weights
                .iter()
                .enumerate()
                .filter(|(index, _)| !fixed[*index])
                .map(|(_, &weight)| weight)
                .sum::<f32>();
            if !weight_sum.is_finite() || weight_sum <= f32::EPSILON {
                let share = remaining_width.max(0.0) / unfixed_count as f32;
                for (index, is_fixed) in fixed.iter().enumerate() {
                    if !is_fixed {
                        widths[index] = share;
                    }
                }
                break;
            }

            newly_floored.clear();
            for (index, &is_fixed) in fixed.iter().enumerate() {
                if is_fixed {
                    continue;
                }
                let width = remaining_width * (weights[index] / weight_sum);
                if width < m - f32::EPSILON {
                    newly_floored.push(index);
                } else {
                    widths[index] = width;
                }
            }

            if newly_floored.is_empty() {
                break;
            }
            if newly_floored.len() == unfixed_count {
                let share = remaining_width.max(0.0) / unfixed_count as f32;
                for (index, is_fixed) in fixed.iter().enumerate() {
                    if !is_fixed {
                        widths[index] = share;
                    }
                }
                break;
            }

            for &index in &newly_floored {
                fixed[index] = true;
                widths[index] = m;
                remaining_width -= m;
            }
        }

        let total: f32 = widths.iter().sum();
        if !total.is_finite() || total <= f32::EPSILON {
            return Self::equal(n);
        }
        let fractions = widths.into_iter().map(|w| w / total).collect::<Vec<_>>();
        if fractions.iter().any(|fraction| !fraction.is_finite()) {
            return Self::equal(n);
        }
        Self { fractions }
    }
}

/// 统一 `f32` 的 `-0.0` 与 `+0.0` 位模式，避免伪失效。
fn hash_f32(hasher: &mut DefaultHasher, value: f32) {
    if value == 0.0 {
        0_f32.to_bits().hash(hasher);
    } else {
        value.to_bits().hash(hasher);
    }
}

/// 计算语义列宽测量的上下文签名。
///
/// 仅包含会影响字形宽度或单元格内距的缩放、字体、字重与度量字段，不包含宿主宽度、滚动或配色，
/// 使缩放窗口与切主题颜色时能安全复用测量缓存。
pub fn measure_context_key(window: &Window, theme: &Theme, show_table_headers: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    let ms = &theme.markdown_style;
    let metrics = TableLayoutMetrics::from_theme(theme, show_table_headers);

    hash_f32(&mut hasher, window.scale_factor());
    window.text_style().font().hash(&mut hasher);
    hash_f32(&mut hasher, ms.typography.text_size);
    hash_f32(
        &mut hasher,
        ms.typography.table_header_weight.to_font_weight().0,
    );
    show_table_headers.hash(&mut hasher);
    ms.typography.code_font_family.hash(&mut hasher);
    hash_f32(&mut hasher, metrics.padding_x);
    hash_f32(&mut hasher, metrics.border_width);
    hasher.finish()
}

/// 解析行内代码测量字体，优先使用主题配置，否则回退到源码等宽字体。
fn resolve_code_font_family(theme: &Theme) -> SharedString {
    theme
        .markdown_style
        .typography
        .code_font_family
        .as_deref()
        .map(str::trim)
        .filter(|family| !family.is_empty())
        .map(|family| SharedString::from(family.to_owned()))
        .unwrap_or_else(|| SharedString::from(source_monospace_font_family()))
}

/// 按统一排版度量测量每一列在无软换行时的首选像素宽度（含单元格水平 chrome）。
pub fn measure_preferred_column_widths_with_metrics(
    table: &TableData,
    metrics: TableLayoutMetrics,
    window: &mut Window,
    theme: &Theme,
) -> Vec<f32> {
    let column_count = table.header.len().max(1);
    let code_font_family = resolve_code_font_family(theme);
    let mut preferred_widths = vec![metrics.cell_chrome_width(); column_count];

    for (column, cell) in table.header.iter().enumerate() {
        preferred_widths[column] = preferred_widths[column].max(measure_cell_preferred_width(
            cell,
            true,
            metrics,
            &code_font_family,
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
                &code_font_family,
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
    let code_font_family = resolve_code_font_family(theme);
    let mut preferred = metrics.cell_chrome_width();

    if let Some(cell) = table.header.get(column) {
        preferred = preferred.max(measure_cell_preferred_width(
            cell,
            true,
            metrics,
            &code_font_family,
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
                &code_font_family,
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
    code_font_family: &SharedString,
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
    let runs = measurement_runs(&cache, &base_run, code_font_family);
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
    code_font_family: &SharedString,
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
            font.family = code_font_family.clone();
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

    fn allocated_widths(preferred: &[f32], table_width: f32, min_col: f32) -> Vec<f32> {
        let layout = TableColumnLayout::from_preferred_widths(preferred, table_width, min_col);
        layout
            .fractions()
            .into_iter()
            .map(|f| f * table_width)
            .collect()
    }

    fn assert_close(actual: f32, expected: f32, eps: f32) {
        assert!(
            (actual - expected).abs() <= eps,
            "expected {expected}, got {actual} (diff {})",
            (actual - expected).abs()
        );
    }

    #[test]
    fn equal_short_columns_share_space_equally() {
        let widths = allocated_widths(&[80.0, 80.0, 80.0], 600.0, 73.0);
        assert_eq!(widths.len(), 3);
        for w in widths {
            assert_close(w, 200.0, 1e-3);
        }
    }

    #[test]
    fn short_plus_long_avoids_over_allocating_short_column() {
        let widths = allocated_widths(&[80.0, 1200.0], 800.0, 73.0);
        assert_close(widths[0], 80.0, 1e-3);
        assert_close(widths[1], 720.0, 1e-3);
    }

    #[test]
    fn one_short_two_long_columns_split_remaining_width() {
        let widths = allocated_widths(&[80.0, 1200.0, 1200.0], 900.0, 73.0);
        assert_close(widths[0], 80.0, 1e-3);
        assert_close(widths[1], 410.0, 1e-3);
        assert_close(widths[2], 410.0, 1e-3);
    }

    #[test]
    fn surplus_width_is_shared_equally_across_columns() {
        let widths = allocated_widths(&[80.0, 150.0, 200.0], 600.0, 73.0);
        assert_close(widths[0], 136.66667, 1e-2);
        assert_close(widths[1], 206.66667, 1e-2);
        assert_close(widths[2], 256.66667, 1e-2);
    }

    #[test]
    fn twelve_columns_respect_minimum_width_budget() {
        let preferred = vec![40.0; 12];
        let widths = allocated_widths(&preferred, 876.0, 73.0);
        assert_eq!(widths.len(), 12);
        for w in widths {
            assert!(w >= 73.0 - 0.01, "column width {w} fell below minimum 73.0");
        }
    }

    #[test]
    fn project_to_width_clamps_zero_column_and_keeps_original_layout() {
        let saved = TableColumnLayout::from_fractions(&[0.0, 1.0]).expect("valid fractions");
        let projected = saved.project_to_width(400.0, 48.0);
        assert_close(projected.fraction(0) * 400.0, 48.0, 1e-3);
        assert_close(projected.fraction(1) * 400.0, 352.0, 1e-3);
        // 原始比例不可被投影改写，以便表宽增大后仍保留用户意图。
        assert_close(saved.fraction(0), 0.0, 1e-6);
        assert_close(saved.fraction(1), 1.0, 1e-6);
    }

    #[test]
    fn invalid_inputs_never_panic_or_produce_nan() {
        let empty = TableColumnLayout::from_preferred_widths(&[], 600.0, 73.0);
        assert_eq!(empty.fractions(), vec![1.0]);

        let zero_w = TableColumnLayout::from_preferred_widths(&[80.0, 120.0], 0.0, 73.0);
        assert_eq!(zero_w.fractions(), vec![0.5, 0.5]);

        let neg_w = TableColumnLayout::from_preferred_widths(&[80.0, 120.0], -100.0, 73.0);
        assert_eq!(neg_w.fractions(), vec![0.5, 0.5]);

        let nan_w = TableColumnLayout::from_preferred_widths(&[80.0, 120.0], f32::NAN, 73.0);
        assert_eq!(nan_w.fractions(), vec![0.5, 0.5]);

        let messy = TableColumnLayout::from_preferred_widths(
            &[f32::NAN, f32::NEG_INFINITY, -50.0, f32::INFINITY],
            500.0,
            f32::NAN,
        );
        let sum: f32 = messy.fractions().iter().sum();
        assert!(messy.fractions().iter().all(|f| f.is_finite() && *f >= 0.0));
        assert_close(sum, 1.0, 1e-5);

        let huge = TableColumnLayout::from_preferred_widths(&[f32::MAX, f32::MAX], 800.0, 73.0);
        assert!(huge.fractions().iter().all(|f| f.is_finite()));
        assert_close(huge.fractions().iter().sum(), 1.0, 1e-5);

        let projected_bad = messy.project_to_width(f32::NAN, f32::INFINITY);
        assert!(projected_bad.fractions().iter().all(|f| f.is_finite()));
    }

    #[test]
    fn widths_change_continuously_and_monotonically_with_table_width() {
        let preferred = [80.0, 320.0, 700.0];
        let mut prev = allocated_widths(&preferred, 300.0, 73.0);
        for step in 301..=1200 {
            let width = step as f32;
            let curr = allocated_widths(&preferred, width, 73.0);
            for col in 0..preferred.len() {
                let delta = curr[col] - prev[col];
                assert!(
                    delta >= -1e-3,
                    "col {col} shrank from {} to {} at width {width}",
                    prev[col],
                    curr[col]
                );
                assert!(
                    delta <= 1.0 + 1e-2,
                    "col {col} jumped by {delta} at width {width}"
                );
            }
            prev = curr;
        }
    }

    #[test]
    fn table_layout_metrics_min_column_width_matches_contract() {
        let metrics = TableLayoutMetrics {
            padding_x: 12.0,
            padding_y: 8.0,
            border_width: 1.0,
            text_size: 16.0,
            header_weight: FontWeight::SEMIBOLD,
            show_table_headers: true,
        };
        assert_close(metrics.min_column_width(), 73.0, 1e-5);
        assert_close(metrics.cell_chrome_width(), 25.0, 1e-5);
    }
}
