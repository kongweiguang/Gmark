// @author kongweiguang

//! `BlockTextElement` 的排版缓存接入：按稳定块身份与几何键复用 `WrappedLine`，
//! 纯配色变化只重映射装饰，不重新调用文字排版。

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

/// 缓存代码块行号 `ShapedLine`，避免每帧重复对可见行号调用文字排版。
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

/// 为 `SelectablePlainTextElement` 与 `HtmlTextFlowElement` 提供有界排版缓存，
/// 在文本、样式、字号、行高与宽度未变化时直接复用 `Arc<Vec<WrappedLine>>`。
// 原因：排版缓存键覆盖文本、样式、字号、行高、宽度与窗口借用，后续收敛为 SharedTextShapeRequest 后移除。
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

/// 全局文字排版缓存；所有窗格共享预算，但键内包含视图/宽度/字体/缩放/资源尺寸，
/// 因而不同窗格只在几何完全一致时复用同一份排版结果。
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
    /// 仅在首次接入时创建全局缓存，避免初始空帧登记额外全局状态。
    fn ensure(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }

    /// 一帧一次登记全部块的资源引用，避免逐块 `global_mut` 产生重复通知。
    pub(crate) fn register_frame_blocks(
        entries: impl IntoIterator<Item = (BlockLayoutId, Vec<u64>)>,
        cx: &mut App,
    ) {
        let store = Self::ensure(cx);
        for (block_id, resources) in entries {
            store.cache.register_resource_refs(block_id, resources);
        }
    }

    /// 块实体释放时清理其排版条目与资源反查，避免反复打开关闭后缓存残留。
    pub(crate) fn remove_block(block_id: BlockLayoutId, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().cache.invalidate_block(block_id);
        }
    }

    /// 视图级宽度/字体/缩放变化时批量移除旧几何键，避免旧键继续占预算。
    pub(crate) fn invalidate_blocks(ids: &[BlockLayoutId], cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            return;
        }
        let store = cx.global_mut::<Self>();
        store.cache.invalidate_blocks(ids.iter().copied());
    }

    /// 整体几何变化：仅推进缓存代次并将旧键置旧，返回需要分帧清理的稳定块 ID。
    pub(crate) fn advance_layout_generation(cx: &mut App) -> Vec<BlockLayoutId> {
        if cx.try_global::<Self>().is_none() {
            return Vec::new();
        }
        cx.global_mut::<Self>().cache.advance_generation()
    }

    /// 分帧清理指定块的旧代次条目；不会误删同块新代次结果。
    pub(crate) fn prune_stale_layout_blocks(ids: &[BlockLayoutId], cx: &mut App) -> usize {
        if cx.try_global::<Self>().is_none() {
            return 0;
        }
        cx.global_mut::<Self>()
            .cache
            .prune_stale_blocks(ids.iter().copied())
    }

    /// 按资源键只失效引用者；返回实际移除条目的稳定块 ID。
    pub(crate) fn invalidate_resource(resource_id: u64, cx: &mut App) -> Vec<BlockLayoutId> {
        if cx.try_global::<Self>().is_none() {
            return Vec::new();
        }
        cx.global_mut::<Self>()
            .cache
            .invalidate_resource(resource_id)
    }

    /// 读取全局排版缓存计数；无缓存时返回零值，便于首次渲染诊断。
    pub(crate) fn stats(cx: &App) -> LayoutCacheStats {
        cx.try_global::<Self>()
            .map(|store| store.cache.stats())
            .unwrap_or_default()
    }

    /// 读取当前硬预算；视图诊断/测试可据此核对缓存不再无界增长。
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

/// 几何键中的内容版本：普通帧使用块维护的 O(1) 内容指纹与 run 字节边界；
/// 只有 IME 组合/占位文本可能改变尚未提交的显示文本时才哈希当前显示文本。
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

/// 字体度量指纹覆盖基础字体、各 run 的字体与 rem 基准；字号/行高/缩放单独进键。
fn font_metrics_fingerprint(base_font: &Font, runs: &[TextRun], rem_size: Pixels) -> u64 {
    let mut hasher = DefaultHasher::new();
    base_font.hash(&mut hasher);
    for run in runs {
        run.font.hash(&mut hasher);
    }
    f32::from(rem_size).to_bits().hash(&mut hasher);
    hasher.finish()
}

/// 颜色只进入绘制指纹，不进入几何键。
fn hash_hsla(hasher: &mut DefaultHasher, color: Hsla) {
    color.h.to_bits().hash(hasher);
    color.s.to_bits().hash(hasher);
    color.l.to_bits().hash(hasher);
    color.a.to_bits().hash(hasher);
}

/// 下划线颜色/线宽/波浪属于装饰绘制，不应使文字重排。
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

/// 删除线同样只影响绘制装饰；保留完整字段以区分状态色。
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

/// 绘制指纹只覆盖颜色、下划线/删除线与背景，供几何命中后判断是否需要重映射装饰。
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

/// 保守估算驻留字节（结构体 + 文本 + 字形索引），供硬预算淘汰。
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

/// 按 GPUI 的硬行切分把新 run 装饰映射到已排版行；长度溢出时拒绝复用。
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

/// 仅替换 `WrappedLine` 的装饰，保留内部字形布局与断行结果。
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

/// 调用 GPUI 文字系统完成一次真实排版；错误保持为空布局与旧行为一致。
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

/// 真正的文字排版入口：几何命中复用 `WrappedLine`；仅装饰变化时沿用内部字形布局
/// 重新映射颜色/下划线；未命中才调用 GPUI 文字系统并写入有界缓存。
// 原因：缓存身份、字体与排版上下文来自不同调用边界；当这些输入有稳定的共同类型时移除此例外。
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

/// 供视图接线查询实际排版次数/绘制刷新次数，验证光标/选区/配色变化不重排。
pub(crate) fn text_layout_cache_stats(cx: &App) -> LayoutCacheStats {
    TextLayoutCacheStore::stats(cx)
}

/// 供视图接线读取当前预算。
pub(crate) fn text_layout_cache_budget(cx: &App) -> LayoutCacheBudget {
    TextLayoutCacheStore::budget(cx)
}

/// 供视图接线调整预算；降低预算立即淘汰最久未用条目。
pub(crate) fn set_text_layout_cache_budget(budget: LayoutCacheBudget, cx: &mut App) {
    TextLayoutCacheStore::set_budget(budget, cx);
}

/// 视图层登记整体几何刷新计划；转发到全局缓存，保持无缓存时零副作用。
pub(crate) fn record_layout_refresh_plan(
    plan: &crate::render::layout_cache::LayoutRefreshPlan,
    cx: &mut App,
) {
    TextLayoutCacheStore::record_refresh_plan(plan, cx);
}

/// 推进全局缓存代次并返回需要分帧清理旧条目的稳定块 ID；
/// 仅在缓存已创建时推进，避免首次空帧注册额外全局状态。
pub(crate) fn advance_layout_generation(cx: &mut App) -> Vec<BlockLayoutId> {
    TextLayoutCacheStore::advance_layout_generation(cx)
}

/// 按批清理旧代次块条目，保留同块在新代次产生的缓存结果。
pub(crate) fn prune_stale_layout_blocks(ids: &[BlockLayoutId], cx: &mut App) -> usize {
    TextLayoutCacheStore::prune_stale_layout_blocks(ids, cx)
}

/// 记录本帧实际处理的离屏刷新数量，供预算与诊断核对分帧进度。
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
