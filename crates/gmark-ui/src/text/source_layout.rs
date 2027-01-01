// @author kongweiguang

//! Source-line layout caching, line-number gutter metrics, and zero-reshape syntax recoloring.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{
    DecorationRun, Font, Hsla, Pixels, SharedString, Size, UnderlineStyle, WrappedLine, px,
};

use crate::code_highlight::{CodeHighlightResult, code_highlight_color};
use crate::lru::BoundedLru;
use crate::theme::Theme;

/// The default capacity of the source code line decoration cache is such that it overwrites the lines visible on high-resolution large screens and retains buffering for scrolling up and down, thereby avoiding jitter in FIFO when there are more than 16 lines.
pub const DEFAULT_DECORATION_CACHE_CAPACITY: usize = 512;

/// Merge `scale_factor` and `rem_size` into a unified 32-bit cache key, ensuring that the dimensions of `request_layout` and `paint` are consistent (`BUG-046`).
#[must_use]
pub fn compute_scale_bits(scale_factor: f32, rem_size: Pixels) -> u32 {
    let mut hasher = DefaultHasher::new();
    scale_factor.to_bits().hash(&mut hasher);
    f32::from(rem_size).to_bits().hash(&mut hasher);
    let combined = hasher.finish();
    (combined as u32) ^ ((combined >> 32) as u32)
}

const SOURCE_LINE_NUMBER_MIN_DIGITS: usize = 2;
const SOURCE_LINE_NUMBER_GAP: f32 = 12.0;
const SOURCE_LINE_NUMBER_DIGIT_WIDTH_RATIO: f32 = 0.62;

/// Use half of the reserved space for numbers as padding for the text. This ensures that the spacing automatically increases as the size of the code characters changes.
#[must_use]
pub fn source_line_separator_text_gap(font_size: Pixels) -> Pixels {
    font_size * (SOURCE_LINE_NUMBER_DIGIT_WIDTH_RATIO / 2.0)
}

/// When the slot is compressed by a very narrow window, a separator line is not drawn to prevent lines from encroaching on the text or row numbers.
#[must_use]
pub fn source_line_separator_x(
    gutter_left: Pixels,
    text_left: Pixels,
    font_size: Pixels,
) -> Option<Pixels> {
    let separator = text_left - source_line_separator_text_gap(font_size) - px(1.0);
    (text_left - gutter_left >= source_line_number_gap(font_size)).then_some(separator)
}

/// Cancellation owner tied to a source view's lifetime; dropping stops in-flight syntax parses.
pub struct HighlightCancellation(pub Arc<AtomicUsize>);

impl HighlightCancellation {
    /// Creates a live cancellation handle backed by a fresh zeroed flag.
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(AtomicUsize::new(0)))
    }

    /// Returns a shared flag clone that background syntax tasks can poll.
    #[must_use]
    pub fn flag(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.0)
    }

    /// Signals cancellation immediately without waiting for `Drop`.
    pub fn cancel(&self) {
        self.0.store(1, Ordering::Relaxed);
    }
}

impl Default for HighlightCancellation {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for HighlightCancellation {
    /// Marks the cancellation flag when the owning surface is replaced or unmounted.
    fn drop(&mut self) {
        self.0.store(1, Ordering::Relaxed);
    }
}

/// Stable document-side layout identity for bounded or virtualized source rows.
///
/// Dynamic font, theme, scale, and wrap width are merged into [`SourceLayoutCacheKey`] at shape time;
/// keeping document invariants explicit prevents reusing stale rows across revision resets or horizontal shifts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLayoutIdentity {
    /// Monotonic document-open epoch distinguishing reopened files at the same path.
    pub document_epoch: u64,
    /// Shared document revision at which the row snapshot was read.
    pub document_revision: u64,
    /// Byte range inside the underlying document covered by this row slice.
    pub source_range: Range<u64>,
    /// Leading byte column offset for horizontally windowed long lines.
    pub column_window_start: u64,
    /// Whether explicit line-ending glyphs are rendered on this row.
    pub show_line_endings: bool,
}

/// Cache key for shaped source text that compares immutable text by pointer identity.
///
/// Holding a cloned [`SharedString`] keeps the allocation alive so pointer equality guarantees
/// identical text contents without O(N) string comparisons on large documents.
#[derive(Clone, Debug)]
pub struct SourceLayoutCacheKey {
    pub identity: Option<SourceLayoutIdentity>,
    pub text: SharedString,
    pub syntax_generation: u64,
    pub marked_range: Option<Range<usize>>,
    pub theme_identity: usize,
    pub text_color: Hsla,
    pub font: Font,
    pub font_size_bits: u32,
    pub line_height_bits: u32,
    pub scale_bits: u32,
    pub wrap_width_bits: Option<u32>,
    pub soft_wrap: bool,
}

impl PartialEq for SourceLayoutCacheKey {
    /// Compares pointer-backed text identity plus shaping style and wrap width.
    fn eq(&self, other: &Self) -> bool {
        self.same_text_style(other) && self.wrap_width_bits == other.wrap_width_bits
    }
}

impl SourceLayoutCacheKey {
    /// Returns `true` when both keys reference the exact same immutable text buffer and style parameters.
    #[must_use]
    pub fn same_text_style(&self, other: &Self) -> bool {
        std::ptr::eq(self.text.as_ref(), other.text.as_ref()) && self.same_style(other)
    }

    /// Returns `true` when shaping environment parameters match even if the text buffer changed.
    #[must_use]
    pub fn same_style(&self, other: &Self) -> bool {
        self.identity == other.identity
            && self.syntax_generation == other.syntax_generation
            && self.marked_range == other.marked_range
            && self.theme_identity == other.theme_identity
            && self.text_color == other.text_color
            && self.font == other.font
            && self.font_size_bits == other.font_size_bits
            && self.line_height_bits == other.line_height_bits
            && self.scale_bits == other.scale_bits
            && self.soft_wrap == other.soft_wrap
    }
}

/// Cached layout measurement pairing a [`SourceLayoutCacheKey`] with its shaped [`WrappedLine`] list.
#[derive(Clone)]
pub struct SourceLayoutMeasurement {
    pub key: SourceLayoutCacheKey,
    pub size: Size<Pixels>,
    pub lines: Arc<Vec<WrappedLine>>,
}

/// Key guarding cached syntax-decorated [`WrappedLine`] snapshots produced via `with_decoration_runs`.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceDecorationCacheKey {
    /// Text pointer identity ensuring decorated runs match the shaped base line.
    pub text: SharedString,
    /// Byte start of this hard line inside the owning buffer.
    pub byte_start: usize,
    /// Monotonic generation bumped whenever syntax highlights change.
    pub syntax_generation: u64,
    /// Active theme pointer identity.
    pub theme_identity: usize,
    /// Base foreground color for unhighlighted segments.
    pub base_color: Hsla,
    /// Active IME marked range, if any.
    pub marked_range: Option<Range<usize>>,
    /// Underline thickness bits in pixels.
    pub underline_thickness_bits: u32,
    /// Font family and fallback chain used to shape the cached base line.
    pub font: Font,
    /// Font size in pixel bits used to shape the cached base line.
    pub font_size_bits: u32,
    /// Display/rem scale bits matching `SourceLayoutCacheKey`.
    pub scale_bits: u32,
    /// Wrap width in pixel bits when soft-wrapping shaped the cached base line.
    pub wrap_width_bits: Option<u32>,
    /// Whether soft wrapping was enabled when shaping the cached base line.
    pub soft_wrap: bool,
}

/// For short texts, comparisons are performed directly based on the values involved. This avoids
/// the issue where changes in the stack address caused by __CODE3 cause __CODE4 to always miss
/// certain characters within the `SmolStr`-based `<= 23` string. For long texts, pointers are
/// retained, enabling O(1) zero-byte scanning comparisons.
const INLINE_DECORATION_TEXT_MAX_BYTES: usize = 64;

fn decoration_text_matches(left: &SharedString, right: &SharedString) -> bool {
    if left.len() != right.len() {
        return false;
    }
    if left.len() <= INLINE_DECORATION_TEXT_MAX_BYTES {
        left.as_ref() == right.as_ref()
    } else {
        std::ptr::eq(left.as_ref(), right.as_ref())
    }
}

impl SourceDecorationCacheKey {
    /// Compares decoration inputs by inline-safe text identity plus shaping font and wrap geometry
    /// so unchanged paints reuse runs without serving stale snapshots across font/width changes.
    #[must_use]
    pub fn matches(&self, other: &Self) -> bool {
        decoration_text_matches(&self.text, &other.text)
            && self.byte_start == other.byte_start
            && self.syntax_generation == other.syntax_generation
            && self.theme_identity == other.theme_identity
            && self.base_color == other.base_color
            && self.marked_range == other.marked_range
            && self.underline_thickness_bits == other.underline_thickness_bits
            && self.font == other.font
            && self.font_size_bits == other.font_size_bits
            && self.scale_bits == other.scale_bits
            && self.wrap_width_bits == other.wrap_width_bits
            && self.soft_wrap == other.soft_wrap
    }
}

/// Keys that participate in hash operations only based on value semantics and text pointers, for use in O(1) LRU cache retrieval.
///
/// Cache key: Short texts containing `SmolStr` and `<= 23B` inline lines are hashed based on their content, while long text files are hashed based on their pointers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DecorationTextKey {
    Content(SharedString),
    HeapPtr { ptr: usize, len: usize },
}

impl DecorationTextKey {
    fn from_shared(text: &SharedString) -> Self {
        if text.len() <= INLINE_DECORATION_TEXT_MAX_BYTES {
            Self::Content(text.clone())
        } else {
            Self::HeapPtr {
                ptr: text.as_ref().as_ptr() as usize,
                len: text.len(),
            }
        }
    }
}

/// The keys used for hash lookup, based solely on value semantics and document identity, are utilized for O(1) LRU cache retrieval.
///
/// In reality, the `SourceDecorationCacheKey` remains retained along with the cache value under the
/// `SharedString` strong reference. This ensures that the pointer is not reclaimed during the
/// period when the heap text entry is still in existence, thereby guaranteeing that equality of
/// pointers implies equality of content.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DecorationLookupKey {
    text: DecorationTextKey,
    byte_start: usize,
    syntax_generation: u64,
    theme_identity: usize,
    base_color_bits: [u32; 4],
    marked_range: Option<Range<usize>>,
    underline_thickness_bits: u32,
    font: Font,
    font_size_bits: u32,
    scale_bits: u32,
    wrap_width_bits: Option<u32>,
    soft_wrap: bool,
}

impl DecorationLookupKey {
    fn from_cache_key(key: &SourceDecorationCacheKey) -> Self {
        Self {
            text: DecorationTextKey::from_shared(&key.text),
            byte_start: key.byte_start,
            syntax_generation: key.syntax_generation,
            theme_identity: key.theme_identity,
            base_color_bits: [
                key.base_color.h.to_bits(),
                key.base_color.s.to_bits(),
                key.base_color.l.to_bits(),
                key.base_color.a.to_bits(),
            ],
            marked_range: key.marked_range.clone(),
            underline_thickness_bits: key.underline_thickness_bits,
            font: key.font.clone(),
            font_size_bits: key.font_size_bits,
            scale_bits: key.scale_bits,
            wrap_width_bits: key.wrap_width_bits,
            soft_wrap: key.soft_wrap,
        }
    }
}

/// Caches syntax-recolored [`WrappedLine`] copies in an O(1) bounded LRU (default 512 entries)
/// so paint passes reuse `with_decoration_runs` output without re-shaping or thrashing on >16 lines.
#[derive(Clone)]
pub struct SourceLineDecorationCache {
    entries: BoundedLru<DecorationLookupKey, (SourceDecorationCacheKey, WrappedLine)>,
    recolor_count: u64,
}

impl Default for SourceLineDecorationCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_DECORATION_CACHE_CAPACITY)
    }
}

impl SourceLineDecorationCache {
    /// Creates an empty decoration cache with [`DEFAULT_DECORATION_CACHE_CAPACITY`] entries.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty decoration cache with an explicit bounded entry capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: BoundedLru::new(capacity),
            recolor_count: 0,
        }
    }

    /// Returns the number of cached decorated lines.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the cache holds no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the maximum number of cached entries before LRU eviction triggers.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    /// Returns the number of times `WrappedLine::with_decoration_runs` had to be computed.
    #[must_use]
    pub fn recolor_count(&self) -> u64 {
        self.recolor_count
    }

    /// Clears all cached decorated lines (for example when syntax highlighting is removed).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns a cached decorated [`WrappedLine`] in O(1) when inputs match, otherwise recolors `line`
    /// via [`WrappedLine::with_decoration_runs`] without re-shaping.
    pub fn get_or_decorate(
        &mut self,
        key: SourceDecorationCacheKey,
        line: &WrappedLine,
        highlight: &CodeHighlightResult,
        map_range: impl Fn(Range<usize>) -> Range<usize>,
        theme: &Theme,
    ) -> Option<WrappedLine> {
        let lookup_key = DecorationLookupKey::from_cache_key(&key);
        if let Some((entry_key, cached)) = self.entries.get(&lookup_key)
            && entry_key.matches(&key)
        {
            return Some(cached.clone());
        }

        let decorated = decorate_source_line(
            line,
            key.byte_start,
            highlight,
            map_range,
            key.base_color,
            theme,
            key.marked_range.as_ref(),
        )?;
        self.recolor_count = self.recolor_count.saturating_add(1);
        let _ = self.entries.insert(lookup_key, (key, decorated.clone()));
        Some(decorated)
    }
}

/// Computes the digit-column width reserved for the maximum line number in a source document.
#[must_use]
pub fn source_line_number_digits_width(line_count: usize, font_size: Pixels) -> Pixels {
    let digits = (line_count.max(1).ilog10() as usize + 1).max(SOURCE_LINE_NUMBER_MIN_DIGITS);
    px(digits as f32 * f32::from(font_size) * SOURCE_LINE_NUMBER_DIGIT_WIDTH_RATIO)
}

/// Computes the full line-number gutter width including the gap between digits and source text.
#[must_use]
pub fn source_line_number_gutter_width(line_count: usize, font_size: Pixels) -> Pixels {
    source_line_number_digits_width(line_count, font_size) + source_line_number_gap(font_size)
}

/// Maintain the original spacing between line numbers. When using larger font sizes, increase the spacing to accommodate any necessary whitespace or separators between paragraphs.
#[must_use]
pub fn source_line_number_gap(font_size: Pixels) -> Pixels {
    px(SOURCE_LINE_NUMBER_GAP).max(source_line_separator_text_gap(font_size) + px(5.0))
}

/// Returns the platform-appropriate monospace font family shared by source views and monospace inputs.
#[must_use]
pub const fn source_monospace_font_family() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "monospace"
    }
}

/// Builds complete UTF-8 byte-ordered [`DecorationRun`]s covering `line_range` for syntax and IME underline.
#[must_use]
pub fn source_line_decorations(
    line_range: Range<usize>,
    spans: &[(Range<usize>, Hsla)],
    base: Hsla,
    marked_range: Option<&Range<usize>>,
    underline_thickness: Pixels,
) -> Vec<DecorationRun> {
    source_line_decorations_styled(
        line_range,
        spans,
        base,
        marked_range,
        underline_thickness,
        None,
    )
}

fn source_line_decorations_styled(
    line_range: Range<usize>,
    spans: &[(Range<usize>, Hsla)],
    base: Hsla,
    marked_range: Option<&Range<usize>>,
    underline_thickness: Pixels,
    preedit_accent: Option<Hsla>,
) -> Vec<DecorationRun> {
    let mut runs = Vec::with_capacity(spans.len().saturating_mul(2).saturating_add(2));
    let mut start = line_range.start;
    let mut push = |range: Range<usize>, color: Hsla| {
        let mut boundaries = [range.start, range.end, range.end, range.end];
        if let Some(marked) = marked_range {
            boundaries[1] = marked.start.clamp(range.start, range.end);
            boundaries[2] = marked.end.clamp(range.start, range.end);
            boundaries.sort_unstable();
        }
        for pair in boundaries.windows(2).filter(|pair| pair[0] < pair[1]) {
            let is_marked =
                marked_range.is_some_and(|marked| pair[0] < marked.end && marked.start < pair[1]);
            let underline_color = preedit_accent.unwrap_or(color);
            let marked_bg = preedit_accent.map(|accent| accent.opacity(0.10));
            runs.push(DecorationRun {
                len: (pair[1] - pair[0]) as u32,
                color,
                background_color: if is_marked { marked_bg } else { None },
                underline: is_marked.then_some(UnderlineStyle {
                    color: Some(underline_color),
                    thickness: if preedit_accent.is_some() {
                        px(1.5)
                    } else {
                        underline_thickness
                    },
                    wavy: false,
                }),
                strikethrough: None,
            });
        }
    };
    for (span, color) in spans {
        let span_start = start.max(span.start);
        let span_end = line_range.end.min(span.end);
        if span_end > span_start {
            push(start..span_start, base);
            push(span_start..span_end, *color);
            start = span_end;
        }
    }
    push(start..line_range.end, base);
    runs
}

/// Recolors an already-shaped [`WrappedLine`] via [`WrappedLine::with_decoration_runs`] without re-shaping.
///
/// `map_range` projects source highlight ranges through active IME preedit offsets so syntax colors
/// stay aligned while candidate text is staged.
#[must_use]
pub fn decorate_source_line(
    line: &WrappedLine,
    byte_start: usize,
    highlight: &CodeHighlightResult,
    map_range: impl Fn(Range<usize>) -> Range<usize>,
    base: Hsla,
    theme: &Theme,
    marked_range: Option<&Range<usize>>,
) -> Option<WrappedLine> {
    let end = byte_start + line.text.len();
    let first = highlight
        .spans
        .partition_point(|span| map_range(span.range.clone()).end <= byte_start);
    let mut spans = Vec::new();
    for span in &highlight.spans[first..] {
        let range = map_range(span.range.clone());
        if range.start >= end {
            break;
        }
        if range.end > byte_start && !range.is_empty() {
            spans.push((range, code_highlight_color(&theme.colors, span.class)));
        }
    }
    if spans.is_empty() && marked_range.is_none() {
        return None;
    }
    let runs = source_line_decorations_styled(
        byte_start..end,
        &spans,
        base,
        marked_range,
        px(theme.dimensions.underline_thickness),
        Some(theme.colors.workbench.accent),
    );
    Some(line.with_decoration_runs(runs))
}
