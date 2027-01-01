// @author kongweiguang

//! The caching of `BlockTextElement` layout is integrated: The identity and geometric keys of
//! stable blocks are reused with `WrappedLine`. Only changes in color scheme are reflected through
//! mapping decorations, without reverting the text layout.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui::{
    App, DecorationRun, Font, Global, Hsla, Pixels, ShapedLine, SharedString, StrikethroughStyle,
    TextRun, UnderlineStyle, Window, WrappedLine,
};

const LINE_NUMBER_CACHE_MAX_ENTRIES: usize = 2048;
const SHARED_TEXT_CACHE_MAX_ENTRIES: usize = 512;
const SHARED_TEXT_CACHE_MAX_BYTES: usize = 64 * 1024;

#[derive(Clone, Eq, PartialEq, Hash)]
struct LineNumberCacheKey {
    line_number: usize,
    font_size_bits: u32,
    color_bits: [u32; 4],
    font: Font,
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct SharedTextCacheKey {
    text: SharedString,
    runs_sig: u64,
    paint_sig: u64,
    wrap_width_bits: u32,
    font_size_bits: u32,
    line_height_bits: u32,
    scale_bits: u32,
    font_metrics_sig: u64,
}

thread_local! {
    static LINE_NUMBER_SHAPE_CACHE: RefCell<HashMap<LineNumberCacheKey, ShapedLine>> =
        RefCell::new(HashMap::new());
    static SHARED_TEXT_SHAPE_CACHE: RefCell<HashMap<SharedTextCacheKey, Arc<Vec<WrappedLine>>>> =
        RefCell::new(HashMap::new());
}

fn hsla_bits(color: Hsla) -> [u32; 4] {
    [
        color.h.to_bits(),
        color.s.to_bits(),
        color.l.to_bits(),
        color.a.to_bits(),
    ]
}

/// Cache the line number of the code block `ShapedLine`, to avoid repeating the call of the text layout for the visible line numbers at each frame.
pub(crate) fn shape_line_number_cached(
    line_number: usize,
    font: Font,
    font_size: Pixels,
    color: Hsla,
    window: &mut Window,
) -> ShapedLine {
    let key = LineNumberCacheKey {
        line_number,
        font_size_bits: f32::from(font_size).to_bits(),
        color_bits: hsla_bits(color),
        font: font.clone(),
    };
    if let Some(cached) = LINE_NUMBER_SHAPE_CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return cached;
    }
    let label = line_number.to_string();
    let shaped = window.text_system().shape_line(
        SharedString::from(label.clone()),
        font_size,
        &[TextRun {
            len: label.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    LINE_NUMBER_SHAPE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= LINE_NUMBER_CACHE_MAX_ENTRIES {
            cache.clear();
        }
        cache.insert(key, shaped.clone());
    });
    shaped
}

/// Provide bounded layout caching for `SelectablePlainTextElement` and `HtmlTextFlowElement`. When
/// text, styles, font sizes, row heights, and widths remain unchanged, `Arc<Vec<WrappedLine>>` can
/// be reused directly.
// Reason: The layout cache key overwrites the text, style, font size, row height, width, and window borrowing. This will be resolved in the future when it is merged into SharedTextShapeRequest, and then removed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_shared_text_cached(
    text: &SharedString,
    runs: &[TextRun],
    base_font: &Font,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    window: &mut Window,
) -> Arc<Vec<WrappedLine>> {
    if text.is_empty() {
        return Arc::new(Vec::new());
    }
    if text.len() > SHARED_TEXT_CACHE_MAX_BYTES {
        return Arc::new(shape_wrapped_lines(
            window, text, font_size, runs, wrap_width,
        ));
    }
    let mut runs_hasher = DefaultHasher::new();
    for run in runs {
        run.len.hash(&mut runs_hasher);
    }
    let key = SharedTextCacheKey {
        text: text.clone(),
        runs_sig: runs_hasher.finish(),
        paint_sig: paint_fingerprint(runs),
        wrap_width_bits: wrap_width.map(f32::from).unwrap_or(f32::INFINITY).to_bits(),
        font_size_bits: f32::from(font_size).to_bits(),
        line_height_bits: f32::from(line_height).to_bits(),
        scale_bits: window.scale_factor().to_bits(),
        font_metrics_sig: font_metrics_fingerprint(base_font, runs, window.rem_size()),
    };
    if let Some(cached) = SHARED_TEXT_SHAPE_CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return cached;
    }
    let shaped = Arc::new(shape_wrapped_lines(
        window, text, font_size, runs, wrap_width,
    ));
    SHARED_TEXT_SHAPE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= SHARED_TEXT_CACHE_MAX_ENTRIES {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&shaped));
    });
    shaped
}

use crate::render::layout_cache::{
    BlockLayoutId, DEFAULT_LAYOUT_CACHE_BYTES, DEFAULT_LAYOUT_CACHE_ENTRIES, LayoutCache,
    LayoutCacheBudget, LayoutCacheStats, LayoutKey, LayoutLookup, LayoutView,
    slice_run_pieces_by_hard_line,
};

/// Global text layout cache; all panes share the same budget, but the keys include
/// view/width/font/scaling/resource size. Therefore, different panes reuse the same layout only
/// when their geometries are exactly the same.
pub(crate) struct TextLayoutCacheStore {
    cache: LayoutCache<Vec<WrappedLine>>,
}

impl Default for TextLayoutCacheStore {
    fn default() -> Self {
        Self {
            cache: LayoutCache::new(LayoutCacheBudget {
                max_entries: DEFAULT_LAYOUT_CACHE_ENTRIES,
                max_bytes: DEFAULT_LAYOUT_CACHE_BYTES,
            }),
        }
    }
}

impl Global for TextLayoutCacheStore {}

impl TextLayoutCacheStore {
    /// The global cache is only created during the first access to avoid additional global state for initial empty frame registration.
    fn ensure(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }

    /// Reference all blocks' resource references in one frame, avoiding repeated notifications for each block.
    pub(crate) fn register_frame_blocks(
        entries: impl IntoIterator<Item = (BlockLayoutId, Vec<u64>)>,
        cx: &mut App,
    ) {
        let store = Self::ensure(cx);
        for (block_id, resources) in entries {
            store.cache.register_resource_refs(block_id, resources);
        }
    }

    /// When a block entity is released, its formatting entries and resources are cleared to prevent cache residue after repeated opening and closing.
    pub(crate) fn remove_block(block_id: BlockLayoutId, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().cache.invalidate_block(block_id);
        }
    }

    /// When the width, font size, or zoom level changes at the view level, old geometry objects are removed in batches to prevent them from continuing to consume resources.
    pub(crate) fn invalidate_blocks(ids: &[BlockLayoutId], cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            return;
        }
        let store = cx.global_mut::<Self>();
        store.cache.invalidate_blocks(ids.iter().copied());
    }

    /// Overall geometric changes: Only advance the cache generation and replace old keys with new ones. Return the stable block IDs that need to be cleaned up in frames.
    pub(crate) fn advance_layout_generation(cx: &mut App) -> Vec<BlockLayoutId> {
        if cx.try_global::<Self>().is_none() {
            return Vec::new();
        }
        cx.global_mut::<Self>().cache.advance_generation()
    }

    /// Clean up the old generation entries of the specified block in frames; ensure that new generation results of the same block are not accidentally deleted.
    pub(crate) fn prune_stale_layout_blocks(ids: &[BlockLayoutId], cx: &mut App) -> usize {
        if cx.try_global::<Self>().is_none() {
            return 0;
        }
        cx.global_mut::<Self>()
            .cache
            .prune_stale_blocks(ids.iter().copied())
    }

    /// The reference to the resource key is only invalidated for the referenceer; the stable block ID of the actually removed entry is returned.
    pub(crate) fn invalidate_resource(resource_id: u64, cx: &mut App) -> Vec<BlockLayoutId> {
        if cx.try_global::<Self>().is_none() {
            return Vec::new();
        }
        cx.global_mut::<Self>()
            .cache
            .invalidate_resource(resource_id)
    }

    /// Read the global layout cache count; return zero if there is no cache, which facilitates initial rendering diagnostics.
    pub(crate) fn stats(cx: &App) -> LayoutCacheStats {
        cx.try_global::<Self>()
            .map(|store| store.cache.stats())
            .unwrap_or_default()
    }

    /// Read the current hard budget; view diagnostics/tests can be used to verify that the cache is no longer growing uncontrollably.
    pub(crate) fn budget(cx: &App) -> LayoutCacheBudget {
        cx.try_global::<Self>()
            .map(|store| store.cache.budget())
            .unwrap_or_else(|| LayoutCacheBudget {
                max_entries: DEFAULT_LAYOUT_CACHE_ENTRIES,
                max_bytes: DEFAULT_LAYOUT_CACHE_BYTES,
            })
    }

    pub(crate) fn set_budget(budget: LayoutCacheBudget, cx: &mut App) {
        Self::ensure(cx).cache.set_budget(budget);
    }

    pub(crate) fn record_refresh_plan(
        plan: &crate::render::layout_cache::LayoutRefreshPlan,
        cx: &mut App,
    ) {
        Self::ensure(cx).cache.record_refresh_plan(plan);
    }

    pub(crate) fn record_deferred_processed(count: usize, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>()
                .cache
                .record_deferred_processed(count);
        }
    }

    pub(crate) fn invalidate_for_mutation(
        edits: &[crate::render::layout_cache::SourceEditSpan],
        block_ranges: &[(BlockLayoutId, std::ops::Range<u64>)],
        cx: &mut App,
    ) -> Vec<BlockLayoutId> {
        if cx.try_global::<Self>().is_none() {
            return Vec::new();
        }
        cx.global_mut::<Self>()
            .cache
            .invalidate_for_mutation(edits, block_ranges)
    }
}

pub(crate) fn remove_block_layout_cache(block_id: BlockLayoutId, cx: &mut App) {
    TextLayoutCacheStore::remove_block(block_id, cx);
}

/// The content version in the geometric key: In normal frames, O(1) content fingerprints and run
/// byte boundaries are maintained using blocks. Only when the IME combination/placeholder text
/// changes the unsubmitted display text, the current displayed text is hashed.
pub(crate) fn content_version(
    content_fingerprint: u64,
    ime_or_placeholder: bool,
    display_text: &str,
    runs: &[TextRun],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    content_fingerprint.hash(&mut hasher);
    ime_or_placeholder.hash(&mut hasher);
    if ime_or_placeholder {
        display_text.hash(&mut hasher);
    }
    for run in runs {
        run.len.hash(&mut hasher);
    }
    hasher.finish()
}

/// The font metric fingerprint overwrites the base font, the fonts of each row, and the rem baseline; font size/row height/scaling are adjusted separately.
fn font_metrics_fingerprint(base_font: &Font, runs: &[TextRun], rem_size: Pixels) -> u64 {
    let mut hasher = DefaultHasher::new();
    base_font.hash(&mut hasher);
    for run in runs {
        run.font.hash(&mut hasher);
    }
    f32::from(rem_size).to_bits().hash(&mut hasher);
    hasher.finish()
}

/// The color is only used for drawing the fingerprint, and does not affect the geometric shapes.
fn hash_hsla(hasher: &mut DefaultHasher, color: Hsla) {
    color.h.to_bits().hash(hasher);
    color.s.to_bits().hash(hasher);
    color.l.to_bits().hash(hasher);
    color.a.to_bits().hash(hasher);
}

/// Underlined color/line width/waves are decorative elements and should not cause the text to reflow.
fn hash_underline(hasher: &mut DefaultHasher, underline: &Option<UnderlineStyle>) {
    match underline {
        Some(style) => {
            1u8.hash(hasher);
            f32::from(style.thickness).to_bits().hash(hasher);
            style.wavy.hash(hasher);
            match style.color {
                Some(color) => {
                    1u8.hash(hasher);
                    hash_hsla(hasher, color);
                }
                None => 0u8.hash(hasher),
            }
        }
        None => 0u8.hash(hasher),
    }
}

/// The deletion lines only affect the rendering of decorations. It's important to keep all fields intact in order to distinguish between different status colors.
fn hash_strikethrough(hasher: &mut DefaultHasher, strikethrough: &Option<StrikethroughStyle>) {
    match strikethrough {
        Some(style) => {
            1u8.hash(hasher);
            f32::from(style.thickness).to_bits().hash(hasher);
            match style.color {
                Some(color) => {
                    1u8.hash(hasher);
                    hash_hsla(hasher, color);
                }
                None => 0u8.hash(hasher),
            }
        }
        None => 0u8.hash(hasher),
    }
}

/// The drawing of fingerprints only overwrites the color, underline/deletion lines, and background. This is used to determine whether re-mapping of decorations is necessary after geometric matching occurs.
fn paint_fingerprint(runs: &[TextRun]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for run in runs {
        run.len.hash(&mut hasher);
        hash_hsla(&mut hasher, run.color);
        match run.background_color {
            Some(color) => {
                1u8.hash(&mut hasher);
                hash_hsla(&mut hasher, color);
            }
            None => 0u8.hash(&mut hasher),
        }
        hash_underline(&mut hasher, &run.underline);
        hash_strikethrough(&mut hasher, &run.strikethrough);
    }
    hasher.finish()
}

/// A conservative estimate of the number of bytes occupied (including structures, text, and glyph indexes), for hard budget elimination purposes.
fn estimated_wrapped_lines_bytes(lines: &[WrappedLine]) -> usize {
    lines
        .iter()
        .map(|line| {
            std::mem::size_of::<WrappedLine>()
                .saturating_add(line.text.len())
                .saturating_add(line.len().saturating_mul(32))
        })
        .sum::<usize>()
        .max(64)
}

/// According to the strict segmentation of GPUI, the decoration for the new run is mapped to the already typeset lines; reuse is rejected when the length exceeds the limit.
fn decoration_runs_for_line(
    runs: &[TextRun],
    line_pieces: &[(usize, usize)],
) -> Option<Vec<DecorationRun>> {
    let mut decorations: Vec<DecorationRun> = Vec::with_capacity(line_pieces.len());
    for (run_index, len) in line_pieces {
        let run = runs.get(*run_index)?;
        let len = u32::try_from(*len).ok()?;
        let next = DecorationRun {
            len,
            color: run.color,
            background_color: run.background_color,
            underline: run.underline,
            strikethrough: run.strikethrough,
        };
        if let Some(last) = decorations.last_mut()
            && last.color == next.color
            && last.background_color == next.background_color
            && last.underline == next.underline
            && last.strikethrough == next.strikethrough
        {
            last.len = last.len.saturating_add(next.len);
        } else {
            decorations.push(next);
        }
    }
    Some(decorations)
}

/// Only the decoration of `WrappedLine` is replaced, while the internal character layout and line breaks remain unchanged.
fn recolor_wrapped_lines(
    cached: &[WrappedLine],
    display_text: &str,
    runs: &[TextRun],
) -> Option<Vec<WrappedLine>> {
    let run_lengths: Vec<usize> = runs.iter().map(|run| run.len).collect();
    let pieces = slice_run_pieces_by_hard_line(display_text, &run_lengths);
    if pieces.len() != cached.len() {
        return None;
    }
    let mut lines = Vec::with_capacity(cached.len());
    for (line, line_pieces) in cached.iter().zip(pieces.iter()) {
        let decorations = decoration_runs_for_line(runs, line_pieces)?;
        lines.push(line.with_decoration_runs(decorations));
    }
    Some(lines)
}

/// Call the GPUI text system to perform a real-time layout; any errors will remain as empty layouts, consistent with the old behavior.
fn shape_wrapped_lines(
    window: &mut Window,
    display_text: &SharedString,
    font_size: Pixels,
    runs: &[TextRun],
    wrap_width: Option<Pixels>,
) -> Vec<WrappedLine> {
    window
        .text_system()
        .shape_text(display_text.clone(), font_size, runs, wrap_width, None)
        .map(|lines| lines.into_vec())
        .unwrap_or_default()
}

/// The real text layout entry: geometric hit is reused `WrappedLine`; only when the decoration
/// changes, the internal font layout is used to remap colors/styluses. Only when there is no hit,
/// the GPUI text system is called and the data is written into the bounded cache.
// Reason: The cache of identities, fonts, and layout contexts comes from different call boundaries. This exception applies when these inputs have a stable common type.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_block_text_cached(
    block_id: BlockLayoutId,
    content_fingerprint: u64,
    display_text: &SharedString,
    runs: &[TextRun],
    base_font: &Font,
    view: LayoutView,
    resource_version: u64,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Arc<Vec<WrappedLine>> {
    let width = wrap_width.map(f32::from).unwrap_or(f32::INFINITY);
    let key = LayoutKey::new(
        block_id,
        content_fingerprint,
        width,
        font_metrics_fingerprint(base_font, runs, window.rem_size()),
        f32::from(font_size),
        f32::from(line_height),
        window.scale_factor(),
        view,
        resource_version,
    );
    let paint = paint_fingerprint(runs);
    let store = TextLayoutCacheStore::ensure(cx);
    match store.cache.lookup(&key, paint) {
        LayoutLookup::Hit {
            value,
            paint_changed: false,
        } => value,
        LayoutLookup::Hit {
            value,
            paint_changed: true,
        } => {
            if let Some(recolored) = recolor_wrapped_lines(&value, display_text.as_ref(), runs) {
                let bytes = estimated_wrapped_lines_bytes(&recolored);
                let recolored = Arc::new(recolored);
                store
                    .cache
                    .store_paint_refresh(key, paint, Arc::clone(&recolored), bytes);
                recolored
            } else {
                let shaped = shape_wrapped_lines(window, display_text, font_size, runs, wrap_width);
                let bytes = estimated_wrapped_lines_bytes(&shaped);
                let shaped = Arc::new(shaped);
                store
                    .cache
                    .store_layout(key, paint, Arc::clone(&shaped), bytes);
                shaped
            }
        }
        LayoutLookup::Miss => {
            let shaped = shape_wrapped_lines(window, display_text, font_size, runs, wrap_width);
            let bytes = estimated_wrapped_lines_bytes(&shaped);
            let shaped = Arc::new(shaped);
            store
                .cache
                .store_layout(key, paint, Arc::clone(&shaped), bytes);
            shaped
        }
    }
}

/// To query the actual number of layout adjustments/card drawing refreshes, and to verify that changes in the caret/selection/color scheme do not result in reflow.
pub(crate) fn text_layout_cache_stats(cx: &App) -> LayoutCacheStats {
    TextLayoutCacheStore::stats(cx)
}

/// Provide a view for reading the current budget.
pub(crate) fn text_layout_cache_budget(cx: &App) -> LayoutCacheBudget {
    TextLayoutCacheStore::budget(cx)
}

/// Provide a budget for adjustments to the layout of the views; eliminate those items that have not been used for a long time from the budget.
pub(crate) fn set_text_layout_cache_budget(budget: LayoutCacheBudget, cx: &mut App) {
    TextLayoutCacheStore::set_budget(budget, cx);
}

/// The view layer registers the overall geometric refresh plan; it is forwarded to the global cache to ensure no side effects when there is no cache.
pub(crate) fn record_layout_refresh_plan(
    plan: &crate::render::layout_cache::LayoutRefreshPlan,
    cx: &mut App,
) {
    TextLayoutCacheStore::record_refresh_plan(plan, cx);
}

/// Advance the global cache generation and return the stable block ID that requires cleaning of old
/// entries in frames. This operation is only performed when the cache has been created, to avoid
/// additional global state during the initial frame registration.
pub(crate) fn advance_layout_generation(cx: &mut App) -> Vec<BlockLayoutId> {
    TextLayoutCacheStore::advance_layout_generation(cx)
}

/// Clear the entries of old generations in batches, while retaining the cache results generated in the same block in the new generation.
pub(crate) fn prune_stale_layout_blocks(ids: &[BlockLayoutId], cx: &mut App) -> usize {
    TextLayoutCacheStore::prune_stale_layout_blocks(ids, cx)
}

/// Records the actual number of off-screen refreshes per frame, which is useful for comparing progress with budgets and diagnostic reports.
pub(crate) fn record_layout_deferred_processed(count: usize, cx: &mut App) {
    TextLayoutCacheStore::record_deferred_processed(count, cx);
}

pub(crate) fn invalidate_layout_cache_for_mutation(
    edits: &[crate::render::layout_cache::SourceEditSpan],
    block_ranges: &[(BlockLayoutId, std::ops::Range<u64>)],
    cx: &mut App,
) -> Vec<BlockLayoutId> {
    TextLayoutCacheStore::invalidate_for_mutation(edits, block_ranges, cx)
}

#[cfg(test)]
#[path = "../../../tests/unit/blocks/element/text_layout_cache.rs"]
mod tests;
