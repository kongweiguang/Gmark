// @author kongweiguang

//! A layout that adapts the column width based on measurement and drag scaling.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_font_stack};
use gmark_ui::theme::Theme;
use gpui::{App, FontWeight, Window};

use super::TableData;
use super::layout_measure::resolve_code_font_spec;
pub use super::layout_measure::{
    measure_preferred_column_widths_with_metrics, measure_single_column_preferred_width,
};

/// The table header that occupies the largest proportion of the viewport will be displayed at the top of the viewport. Higher table headers will compress the readable area of the table body.
pub const STICKY_HEADER_MAX_VIEWPORT_RATIO: f32 = 0.40;
/// The top-dragging feature is only enabled when there are at least two rows in the table body, to prevent short tables from occupying the top of the viewport repeatedly.
pub const STICKY_HEADER_MIN_BODY_ROWS: usize = 2;

/// A unified table layout metric and automatic minimum column width contract ensure that rendering, measurement cache, and table header sharing use the same pixel rules.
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
    /// Analyze effective metrics from the current theme and table headers.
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

    /// The minimum readable column width during automatic layout (in pixels). Manual drag/drag
    /// operations or adjustments via the keyboard still retain a separate 48px interaction
    /// threshold to avoid disrupting existing zoom contracts.
    pub fn min_column_width(&self) -> f32 {
        2.0 * self.padding_x + self.border_width + (3.0 * self.text_size).max(48.0)
    }

    /// The minimum pixel width of the table content area, excluding the left and right borders, when the number of columns is specified.
    pub fn min_content_width(&self, column_count: usize) -> f32 {
        self.min_column_width() * column_count.max(1) as f32
    }

    /// The minimum pixel width of the table surface, including both the left and right borders, when the number of columns is specified.
    pub fn min_table_width(&self, column_count: usize) -> f32 {
        self.min_content_width(column_count) + 2.0 * self.border_width
    }

    /// Single table cell horizontal Chrome width (left and right padding + line width).
    pub fn cell_chrome_width(&self) -> f32 {
        2.0 * self.padding_x + self.border_width
    }
}

/// The geometric width of the table after single-frame parsing is defined in the contract. This width is used for slicing the table body, as well as for consumption by external controls and table headers.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTableLayout {
    pub host_width: f32,
    pub table_width: f32,
    pub content_width: f32,
    pub column_widths: Vec<f32>,
    pub fractions: Vec<f32>,
    /// Content width and column width change key, used to trigger re-testing when the width changes.
    pub width_remeasure_key: u64,
}

impl ResolvedTableLayout {
    /// Create a shared layout snapshot and generate stable re-test keys based on the content areas and column widths.
    pub fn new(
        host_width: f32,
        table_width: f32,
        content_width: f32,
        column_widths: Vec<f32>,
        fractions: Vec<f32>,
    ) -> Self {
        let width_remeasure_key = Self::compute_width_remeasure_key(content_width, &column_widths);
        Self {
            host_width,
            table_width,
            content_width,
            column_widths,
            fractions,
            width_remeasure_key,
        }
    }

    /// Quantize the width to one-tenth of a pixel, ignore sub-pixel jitter, and unify non-finite values.
    pub fn compute_width_remeasure_key(content_width: f32, column_widths: &[f32]) -> u64 {
        let mut hasher = DefaultHasher::new();
        quantized_width(content_width).hash(&mut hasher);
        hash_quantized_column_widths(column_widths, &mut hasher);
        hasher.finish()
    }
}

/// The complete signature of the cache for the natural height of the table header; it overwrites
/// the column width, the generation of the table header content, and the layout metrics and scaling
/// factors. This ensures that any changes in factors that affect line wrapping will be ineffective,
/// and it is not affected by table body editing or viewport scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TableHeaderHeightSignature {
    pub column_widths_hash: u64,
    pub header_generation: u64,
    pub show_table_headers: bool,
    pub font_hash: u64,
    pub text_size_bits: u32,
    pub text_line_height_bits: u32,
    pub header_weight_bits: u32,
    pub padding_y_bits: u32,
    pub cell_min_height_bits: u32,
    pub border_width_bits: u32,
    pub scale_factor_bits: u32,
}

impl TableHeaderHeightSignature {
    /// The summary table header line wrap and natural height input are considered, with the column width quantified to one-tenth of a pixel.
    pub fn from_inputs(
        column_widths: &[f32],
        header_generation: u64,
        metrics: TableLayoutMetrics,
        text_line_height: f32,
        cell_min_height: f32,
        font_hash: u64,
        scale_factor: f32,
    ) -> Self {
        Self {
            column_widths_hash: hash_quantized_column_widths_value(column_widths),
            header_generation,
            show_table_headers: metrics.show_table_headers,
            font_hash,
            text_size_bits: f32_canonical_bits(metrics.text_size),
            text_line_height_bits: f32_canonical_bits(text_line_height),
            header_weight_bits: f32_canonical_bits(metrics.header_weight.0),
            padding_y_bits: f32_canonical_bits(metrics.padding_y),
            cell_min_height_bits: f32_canonical_bits(cell_min_height),
            border_width_bits: f32_canonical_bits(metrics.border_width),
            scale_factor_bits: f32_canonical_bits(scale_factor),
        }
    }

    /// Compress the complete signature into a hash key that is compatible with older storage structures.
    pub fn to_u64(self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }

    /// Summarize the effective editor font stack, theme code fonts, root font sizes, and scaling
    /// factors. Overwrite changes to the table header and inline code fonts, and avoid relying on
    /// window environment fonts.
    pub fn compute_font_hash(
        editor_font: &ResolvedGpuiFont,
        theme: &Theme,
        window: &Window,
    ) -> u64 {
        let mut hasher = DefaultHasher::new();
        editor_font.hash(&mut hasher);
        resolve_code_font_spec(theme).hash(&mut hasher);
        hash_f32(&mut hasher, f32::from(window.rem_size()));
        hash_f32(&mut hasher, window.scale_factor());
        hasher.finish()
    }
}

/// Parse the currently effective editor font family and fallback chain (user settings take
/// precedence, followed by the theme body text font). This ensures that the same font source is
/// used for signature headers and table rendering.
pub(crate) fn effective_editor_font_spec(theme: &Theme, cx: &App) -> ResolvedGpuiFont {
    let raw = crate::settings::MarkdownEditorSettings::raw_editor_font_family(cx);
    if !raw.trim().is_empty() {
        let spec = resolve_gpui_font_stack(&raw);
        if spec.family.is_some() {
            return spec;
        }
    }
    resolve_gpui_font_stack(
        theme
            .markdown_style
            .typography
            .body_font_family
            .as_deref()
            .unwrap_or(""),
    )
}

/// Table header natural height is cached (retained on the screen when it crosses chunk 0, and becomes invalid with the complete signature).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableHeaderHeightCache {
    pub signature: TableHeaderHeightSignature,
    pub height_px: f32,
}

impl TableHeaderHeightCache {
    /// Only returns the natural height when the cached signature still matches.
    pub fn get_if_matching(&self, signature: TableHeaderHeightSignature) -> Option<f32> {
        (self.signature == signature).then_some(self.height_px)
    }
}

/// Determine whether the table qualifies for having table headers at the top in the current
/// viewport and under the set conditions. Constraint: `show_table_headers` only controls the visual
/// emphasis of table headers and font weight (the table header rows still exist), without disabling
/// the ability to have table headers at the top.
pub fn is_sticky_header_eligible(
    sticky_enabled: bool,
    body_row_count: usize,
    header_height: f32,
    viewport_height: f32,
) -> bool {
    sticky_enabled
        && body_row_count >= STICKY_HEADER_MIN_BODY_ROWS
        && header_height.is_finite()
        && header_height > 0.0
        && viewport_height.is_finite()
        && viewport_height > 0.0
        && header_height <= viewport_height * STICKY_HEADER_MAX_VIEWPORT_RATIO
}

/// Estimate the natural height of a single table header, following the current row height, interline spacing, border style, and minimum height rules of the table.
pub fn estimate_single_line_header_height(theme: &Theme) -> f32 {
    let typography = &theme.markdown_style.typography;
    let blocks = &theme.markdown_style.blocks;
    let line_h = typography.text_size * typography.text_line_height;
    let padding_y = blocks.table_cell_padding_y.max(8.0);
    (line_h + padding_y * 2.0 + blocks.table_border_width).max(blocks.table_cell_min_height)
}

/// Quantize the finite width to one-tenth of a pixel; non-finite inputs are uniformly mapped to zero.
fn quantized_width(value: f32) -> i64 {
    let scaled = value * 10.0;
    if scaled.is_finite() {
        scaled.round() as i64
    } else {
        0
    }
}

/// Write the number of columns and the quantized column widths into the hash in sequence, for sharing with the table header signature during layout preparation.
fn hash_quantized_column_widths(column_widths: &[f32], hasher: &mut DefaultHasher) {
    column_widths.len().hash(hasher);
    for &width in column_widths {
        quantized_width(width).hash(hasher);
    }
}

/// Calculate the hash of the column width without the content width, which serves as part of the table header height signature.
fn hash_quantized_column_widths_value(column_widths: &[f32]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_quantized_column_widths(column_widths, &mut hasher);
    hasher.finish()
}

/// Unify the `-0.0` and `+0.0` bit patterns for `f32`, to avoid false invalidations in the cache.
fn f32_canonical_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

/// Semantic-level column width measurement cache: It only invalidates based on the content of the
/// table cells, the number of columns, or the font/metric signatures. It is not affected by
/// `host_width`, scrolling, focus, hover, or lazy materialization slicing.
#[derive(Debug, Clone, Default)]
pub struct TablePreferredWidthsCache {
    pub context_key: u64,
    pub semantic_generation: u64,
    pub preferred_widths: Vec<f32>,
    pub dirty_columns: HashSet<usize>,
    pub has_full_measure: bool,
}

impl TablePreferredWidthsCache {
    /// The generation is reset when the context or number of columns changes. Any semantic changes
    /// in the target dirty column are also considered as a full table replacement. When there is a
    /// target dirty column, other columns are retained so that single-column editing only requires
    /// re-testing the corresponding column.
    pub fn needs_full_reset(
        &self,
        context_key: u64,
        column_count: usize,
        semantic_generation: u64,
    ) -> bool {
        !self.has_full_measure
            || self.context_key != context_key
            || self.preferred_widths.len() != column_count
            || (self.dirty_columns.is_empty() && self.semantic_generation != semantic_generation)
    }

    /// Marking a single column requires recalculation of its measurements. The semantic measurement results of the other columns should be retained.
    pub fn mark_column_dirty(&mut self, column: usize) {
        if self.has_full_measure && column < self.preferred_widths.len() {
            self.dirty_columns.insert(column);
        }
    }

    /// Mark the entire table as invalid for measurement purposes (Called only when there are changes in semantic structure, font, or style).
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

    /// Use explicit layout metrics to measure the entire table and calculate the proportion of continuous adaptive column widths.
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

    /// Compatible entry: Measures are performed according to the default theme, with table headers bolded for easy identification.
    pub fn measure(
        table: &TableData,
        table_width: f32,
        window: &mut Window,
        theme: &Theme,
    ) -> Self {
        let metrics = TableLayoutMetrics::from_theme(theme, true);
        Self::measure_with_metrics(table, table_width, metrics, window, theme)
    }

    /// Map the preferred column width to the target table width using a linear time continuous formula.
    ///
    /// First, use the equalization line `q = safe_w / n` to divide the requirements into two parts:
    /// a minimum requirement `b_i = min(p_i, q)`, and an excess amount `d_i = max(p_i - q, 0)`.
    /// When space is limited, only the excess amount `lambda` is compressed proportionally. When
    /// there is more space available, the remaining space is distributed evenly among all columns,
    /// ensuring that shorter columns aren't squeezed by longer ones, and avoiding sudden changes in
    /// column widths.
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

        // Cumulative storage in f64 helps prevent sum overflow or precision loss caused by extreme inputs such as f32::MAX.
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

    /// Project the saved user column width ratios onto the feasible ratio copies under the constraints of current table width and minimum column width.
    ///
    /// Adopt an iterative water-fill method to set the lower limit of constraints: The column that
    /// is constrained will be fixed at `m`, while the other columns will maintain their original
    /// relative proportions. A new copy will be returned without modifying `self`, so that the
    /// user's original drag intentions can still be restored when the window becomes wider.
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

/// Unify the `-0.0` and `+0.0` bit patterns for `f32`, to avoid false negatives.
fn hash_f32(hasher: &mut DefaultHasher, value: f32) {
    if value == 0.0 {
        0_f32.to_bits().hash(hasher);
    } else {
        value.to_bits().hash(hasher);
    }
}

/// The context signature for calculating the semantic column width measurement.
///
/// It only includes scale, font, font weight, and measurement fields that affect the width of
/// characters or the spacing between table cells. It does not include host width, scrolling, or
/// color settings. This allows for the safe reuse of measurement caches when adjusting the zoom
/// level or theme colors.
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

#[cfg(test)]
#[path = "../../../tests/unit/markdown/table_layout_tests.rs"]
mod tests;
