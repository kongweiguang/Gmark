// @author kongweiguang

//! 排版缓存键、局部失效、LRU 预算与视口优先刷新调度。
//!
//! 本节把“缓存什么/何时失效”收敛为与 GPUI 解耦的纯逻辑，便于真实渲染入口与
//! 行为测试共用同一套键与预算；任何内容、宽度、字体度量、字号、缩放、视图或
//! 资源尺寸变化都必须显式进入缓存键，避免用修订号或哈希替代稳定块身份。

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

/// 稳定块缓存身份。
///
/// 复用 `BlockRecord.id`（UUID 的 128 位表示）而不是 GPUI `EntityId` 或根序号：
/// 实体在投影更新时可能被复用或重建，稳定 UUID 才能让缓存与引用者映射跨帧成立。
pub type BlockLayoutId = u128;

/// 排版视图模式；同一块在 Live / Preview / Source / Split 下不可复用几何缓存。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutView {
    Live,
    Preview,
    Source,
    Split,
}

impl LayoutView {
    /// 无视图字段的独立元素/测试可用块只读/源码状态回退；真实窗格以
    /// `Block.layout_view` 覆盖，避免共享投影的多窗格误复用彼此视图布局。
    pub const fn from_block_state(read_only: bool, source_raw: bool) -> Self {
        if source_raw {
            Self::Source
        } else if read_only {
            Self::Preview
        } else {
            Self::Live
        }
    }
}

/// 单块排版缓存键。
///
/// 每个字段都对应一类独立失效来源：`content_version` 覆盖正文与行内结构，
/// `width_bits` 覆盖可用宽度，`font_metrics`/`font_size_bits`/`line_height_bits`
/// 覆盖字体度量与字号，`scale_bits` 覆盖 DPI 缩放，`view` 覆盖视图模式，
/// `resource_version` 覆盖图片/公式/图表等影响尺寸的资源状态。颜色不进入该键，
/// 纯配色变化只更新绘制装饰，不使几何缓存失效。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutKey {
    pub block_id: BlockLayoutId,
    pub content_version: u64,
    pub width_bits: u32,
    pub font_metrics: u64,
    pub font_size_bits: u32,
    pub line_height_bits: u32,
    pub scale_bits: u32,
    pub view: LayoutView,
    pub resource_version: u64,
}

impl LayoutKey {
    /// 显式按各维度构造键，禁止调用方遗漏宽度/字体/缩放/视图/资源维度。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        block_id: BlockLayoutId,
        content_version: u64,
        width: f32,
        font_metrics: u64,
        font_size: f32,
        line_height: f32,
        scale_factor: f32,
        view: LayoutView,
        resource_version: u64,
    ) -> Self {
        Self {
            block_id,
            content_version,
            width_bits: canonical_f32_bits(width),
            font_metrics,
            font_size_bits: canonical_f32_bits(font_size),
            line_height_bits: canonical_f32_bits(line_height),
            scale_bits: canonical_f32_bits(scale_factor),
            view,
            resource_version,
        }
    }
}

/// 把 `-0.0` 归一为 `0.0`，避免等价宽度/缩放生成两套无意义缓存键。
fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

/// 视图帧级几何输入；只要其中任一几何维度变化，就需要重新布局视口并分帧处理离屏块。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutFrameInputs {
    pub width: f32,
    pub font_metrics: u64,
    pub font_size: f32,
    pub scale_factor: f32,
    pub view: LayoutView,
    pub geometry_tokens: u64,
}

impl LayoutFrameInputs {
    /// 以调用方已解析的宽度/字体/字号/缩放/视图/布局令牌构造帧输入；
    /// 保持显式参数，避免把颜色主题混入几何失效判断。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        width: f32,
        font_metrics: u64,
        font_size: f32,
        scale_factor: f32,
        view: LayoutView,
        geometry_tokens: u64,
    ) -> Self {
        Self {
            width,
            font_metrics,
            font_size,
            scale_factor,
            view,
            geometry_tokens,
        }
    }

    /// 比较帧级几何输入时用规范化位模式，避免 NaN/-0 尾差造成无效全量重排。
    pub fn geometry_matches(&self, other: &Self) -> bool {
        canonical_f32_bits(self.width) == canonical_f32_bits(other.width)
            && self.font_metrics == other.font_metrics
            && canonical_f32_bits(self.font_size) == canonical_f32_bits(other.font_size)
            && canonical_f32_bits(self.scale_factor) == canonical_f32_bits(other.scale_factor)
            && self.view == other.view
            && self.geometry_tokens == other.geometry_tokens
    }
}

/// 有界缓存预算。条目数和字节数均为硬上限，超限时按最近最少使用淘汰。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutCacheBudget {
    pub max_entries: usize,
    pub max_bytes: usize,
}

pub const DEFAULT_LAYOUT_CACHE_ENTRIES: usize = 512;
pub const DEFAULT_LAYOUT_CACHE_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_DEFERRED_BLOCKS_PER_FRAME: usize = 4;

impl Default for LayoutCacheBudget {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_LAYOUT_CACHE_ENTRIES,
            max_bytes: DEFAULT_LAYOUT_CACHE_BYTES,
        }
    }
}

/// 缓存可观测计数，供回归断言实际重测次数与失效范围。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutCacheStats {
    pub layout_computations: u64,
    pub cache_hits: u64,
    pub misses: u64,
    pub paint_refreshes: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub mutation_invalidations: u64,
    pub resource_invalidations: u64,
    pub viewport_refreshes: u64,
    pub deferred_scheduled: u64,
    pub deferred_processed: u64,
}

/// 一次缓存查询的结果；`paint_changed` 为真表示几何可复用但需重建绘制装饰。
pub enum LayoutLookup<V> {
    Hit { value: Arc<V>, paint_changed: bool },
    Miss,
}

struct LayoutCacheEntry<V> {
    key: LayoutKey,
    paint_fingerprint: u64,
    value: Arc<V>,
    bytes: usize,
    last_used: u64,
    generation: u64,
}

/// 按稳定块与几何键索引的有界 LRU 排版缓存。
///
/// 同一块允许同时保留不同窗格/宽度/视图的条目，避免分屏两侧互相淘汰；预算仍按
/// 全局 LRU 硬上限执行。资源键反查表记录引用者，使图片/公式/图表更新只失效
/// 实际使用的块，而不是整篇重排。
pub struct LayoutCache<V> {
    budget: LayoutCacheBudget,
    entries: HashMap<LayoutKey, LayoutCacheEntry<V>>,
    keys_by_block: HashMap<BlockLayoutId, HashSet<LayoutKey>>,
    resource_refs: HashMap<u64, HashSet<BlockLayoutId>>,
    block_resources: HashMap<BlockLayoutId, Vec<u64>>,
    tick: u64,
    total_bytes: usize,
    stats: LayoutCacheStats,
    /// 全局几何代次：宽度/字体/缩放等整体变化时仅递增代次将旧键置旧，
    /// 视口立即失效、离屏旧键按批惰性清理，避免每次变化全树扫描。
    generation: u64,
}

impl<V> Default for LayoutCache<V> {
    fn default() -> Self {
        Self::new(LayoutCacheBudget::default())
    }
}

impl<V> LayoutCache<V> {
    /// 创建空缓存；预算在插入时执行，不预分配条目，避免小文档占满大表。
    pub fn new(budget: LayoutCacheBudget) -> Self {
        Self {
            budget,
            entries: HashMap::new(),
            keys_by_block: HashMap::new(),
            resource_refs: HashMap::new(),
            block_resources: HashMap::new(),
            tick: 0,
            total_bytes: 0,
            stats: LayoutCacheStats::default(),
            generation: 0,
        }
    }

    pub fn budget(&self) -> LayoutCacheBudget {
        self.budget
    }

    /// 调整预算时立即淘汰超限条目，保证运行期内存上限不会因配置变化滞后生效。
    /// 调整预算后立即收缩已超限条目，避免配置变更留下超额驻留内存。
    pub fn set_budget(&mut self, budget: LayoutCacheBudget) {
        self.budget = budget;
        self.evict_to_budget(0, 0);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn stats(&self) -> LayoutCacheStats {
        self.stats
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 整体几何变化时 O(1) 推进代次；返回当前缓存中需要后续分帧清理的块 ID，
    /// 旧代次条目查询直接视为未命中并在写入/预算淘汰时被替换。
    pub fn advance_generation(&mut self) -> Vec<BlockLayoutId> {
        self.generation = self.generation.wrapping_add(1);
        let mut blocks: Vec<BlockLayoutId> = self.keys_by_block.keys().copied().collect();
        blocks.sort_unstable();
        blocks
    }

    /// 分帧清理指定块的旧代次条目；不会删除新代次已重排的同块条目。
    pub fn prune_stale_blocks(
        &mut self,
        block_ids: impl IntoIterator<Item = BlockLayoutId>,
    ) -> usize {
        let mut processed = 0usize;
        for block_id in block_ids {
            let stale_keys: Vec<LayoutKey> = self
                .keys_by_block
                .get(&block_id)
                .into_iter()
                .flatten()
                .copied()
                .filter(|key| {
                    self.entries
                        .get(key)
                        .is_some_and(|entry| entry.generation != self.generation)
                })
                .collect();
            if stale_keys.is_empty() {
                continue;
            }
            processed = processed.saturating_add(1);
            for key in &stale_keys {
                if let Some(entry) = self.entries.remove(key) {
                    self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                    self.stats.invalidations = self.stats.invalidations.saturating_add(1);
                }
            }
            let remove_block = if let Some(keys) = self.keys_by_block.get_mut(&block_id) {
                for key in stale_keys {
                    keys.remove(&key);
                }
                keys.is_empty()
            } else {
                false
            };
            if remove_block {
                self.keys_by_block.remove(&block_id);
                self.unlink_block_resources(block_id);
            }
        }
        processed
    }

    /// 清零诊断计数但保留现有条目；用于单次场景前后对比实际重测次数。
    pub fn reset_stats(&mut self) {
        self.stats = LayoutCacheStats::default();
    }

    /// 查询几何缓存；命中即更新 LRU 时序，绘制指纹差异由调用方只重建装饰。
    pub fn lookup(&mut self, key: &LayoutKey, paint_fingerprint: u64) -> LayoutLookup<V> {
        self.tick = self.tick.saturating_add(1);
        if let Some(entry) = self.entries.get_mut(key)
            && entry.generation == self.generation
        {
            entry.last_used = self.tick;
            let paint_changed = entry.paint_fingerprint != paint_fingerprint;
            self.stats.cache_hits = self.stats.cache_hits.saturating_add(1);
            LayoutLookup::Hit {
                value: Arc::clone(&entry.value),
                paint_changed,
            }
        } else {
            self.stats.misses = self.stats.misses.saturating_add(1);
            LayoutLookup::Miss
        }
    }

    /// 记录一次真实布局/重测结果；同一块的不同视图/宽度键可并存，按预算淘汰最久未用条目。
    pub fn store_layout(
        &mut self,
        key: LayoutKey,
        paint_fingerprint: u64,
        value: Arc<V>,
        bytes: usize,
    ) {
        self.stats.layout_computations = self.stats.layout_computations.saturating_add(1);
        if self.budget.max_entries == 0 || bytes > self.budget.max_bytes {
            return;
        }
        if let Some(existing) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(existing.bytes);
        }
        self.tick = self.tick.saturating_add(1);
        self.evict_to_budget(1, bytes);
        if self.budget.max_entries == 0
            || self.total_bytes.saturating_add(bytes) > self.budget.max_bytes
        {
            let remove_block_keys = if let Some(keys) = self.keys_by_block.get_mut(&key.block_id) {
                keys.remove(&key);
                keys.is_empty()
            } else {
                false
            };
            if remove_block_keys {
                self.keys_by_block.remove(&key.block_id);
            }
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.keys_by_block
            .entry(key.block_id)
            .or_default()
            .insert(key);
        self.entries.insert(
            key,
            LayoutCacheEntry {
                key,
                paint_fingerprint,
                value,
                bytes,
                last_used: self.tick,
                generation: self.generation,
            },
        );
    }

    /// 纯配色/装饰变化：沿用同一几何键，只替换绘制数据并计一次 paint refresh。
    pub fn store_paint_refresh(
        &mut self,
        key: LayoutKey,
        paint_fingerprint: u64,
        value: Arc<V>,
        bytes: usize,
    ) {
        self.stats.paint_refreshes = self.stats.paint_refreshes.saturating_add(1);
        if let Some(existing) = self.entries.get_mut(&key)
            && existing.generation == self.generation
        {
            self.total_bytes = self.total_bytes.saturating_sub(existing.bytes);
            existing.paint_fingerprint = paint_fingerprint;
            existing.value = value;
            existing.bytes = bytes;
            existing.last_used = self.tick;
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.evict_to_budget(0, 0);
            return;
        }
        self.store_layout(key, paint_fingerprint, value, bytes);
    }

    /// 失效单个稳定块；返回是否实际移除了缓存条目。
    pub fn invalidate_block(&mut self, block_id: BlockLayoutId) -> bool {
        let removed = if let Some(keys) = self.keys_by_block.remove(&block_id) {
            let mut removed = false;
            for key in keys {
                if let Some(entry) = self.entries.remove(&key) {
                    self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                    removed = true;
                }
            }
            removed
        } else {
            false
        };
        self.unlink_block_resources(block_id);
        if removed {
            self.stats.invalidations = self.stats.invalidations.saturating_add(1);
        }
        removed
    }

    /// 批量失效稳定块；返回实际移除的条目数，供刷新计划与测试核对。
    pub fn invalidate_blocks(&mut self, ids: impl IntoIterator<Item = BlockLayoutId>) -> usize {
        let mut removed = 0usize;
        for block_id in ids {
            removed += usize::from(self.invalidate_block(block_id));
        }
        removed
    }

    /// 清空全部排版条目与资源反查表（文档关闭/重建时使用）。
    pub fn clear(&mut self) {
        let removed = self.entries.len();
        self.entries.clear();
        self.keys_by_block.clear();
        self.resource_refs.clear();
        self.block_resources.clear();
        self.total_bytes = 0;
        self.stats.invalidations = self.stats.invalidations.saturating_add(removed as u64);
    }

    /// 登记块当前引用的资源键（图片资产、公式/图表缓存键等），替换该块旧引用。
    pub fn register_resource_refs(
        &mut self,
        block_id: BlockLayoutId,
        resources: impl IntoIterator<Item = u64>,
    ) {
        self.unlink_block_resources(block_id);
        let resources: Vec<u64> = resources.into_iter().collect();
        if resources.is_empty() {
            return;
        }
        for resource in &resources {
            self.resource_refs
                .entry(*resource)
                .or_default()
                .insert(block_id);
        }
        self.block_resources.insert(block_id, resources);
    }

    /// 资源版本变化只失效引用该资源的块；无引用或无关资源不重测。
    pub fn invalidate_resource(&mut self, resource_id: u64) -> Vec<BlockLayoutId> {
        let Some(blocks) = self.resource_refs.get(&resource_id) else {
            return Vec::new();
        };
        let mut ids: Vec<BlockLayoutId> = blocks.iter().copied().collect();
        ids.sort_unstable();
        let mut invalidated = Vec::new();
        for block_id in ids {
            if self.invalidate_block(block_id) {
                self.stats.resource_invalidations =
                    self.stats.resource_invalidations.saturating_add(1);
                invalidated.push(block_id);
            }
        }
        invalidated
    }

    /// 按源码编辑范围与块源码范围求交集，仅失效受影响的稳定块。
    ///
    /// 插入点落在块边界时同时保守失效相邻块，避免把源码偏移归属判断错误当成
    /// “无关块未变化”而留下旧排版；未重叠的后续块即使偏移移动也无需失效。
    pub fn invalidate_for_mutation(
        &mut self,
        edits: &[SourceEditSpan],
        block_ranges: &[(BlockLayoutId, Range<u64>)],
    ) -> Vec<BlockLayoutId> {
        let mut affected = HashSet::new();
        for (block_id, block_range) in block_ranges {
            if edits
                .iter()
                .any(|edit| edit.overlaps_block_range(block_range))
            {
                affected.insert(*block_id);
            }
        }
        let mut affected: Vec<BlockLayoutId> = affected.into_iter().collect();
        affected.sort_unstable();
        let mut invalidated = Vec::new();
        for block_id in affected {
            if self.invalidate_block(block_id) {
                self.stats.mutation_invalidations =
                    self.stats.mutation_invalidations.saturating_add(1);
                invalidated.push(block_id);
            }
        }
        invalidated
    }

    /// 记录一次全量几何输入变化后的视口/离屏拆分统计。
    pub fn record_refresh_plan(&mut self, plan: &LayoutRefreshPlan) {
        self.stats.viewport_refreshes = self
            .stats
            .viewport_refreshes
            .saturating_add(plan.immediate.len() as u64);
        self.stats.deferred_scheduled = self
            .stats
            .deferred_scheduled
            .saturating_add(plan.deferred.len() as u64);
    }

    /// 记录 H 已分帧消费的离屏块数量，便于核对预算与滚动方向预取。
    pub fn record_deferred_processed(&mut self, count: usize) {
        self.stats.deferred_processed = self.stats.deferred_processed.saturating_add(count as u64);
    }

    /// 解除块的全部资源反查并顺带删除空资源集合，避免反复改图后留下无界空表。
    fn unlink_block_resources(&mut self, block_id: BlockLayoutId) {
        let Some(resources) = self.block_resources.remove(&block_id) else {
            return;
        };
        let mut empty_resources = Vec::new();
        for resource in resources {
            if let Some(blocks) = self.resource_refs.get_mut(&resource) {
                blocks.remove(&block_id);
                if blocks.is_empty() {
                    empty_resources.push(resource);
                }
            }
        }
        for resource in empty_resources {
            self.resource_refs.remove(&resource);
        }
    }

    /// 按最近最少使用顺序淘汰，直到为即将插入的条目腾出条目与字节空间。
    fn evict_to_budget(&mut self, reserve_entries: usize, reserve_bytes: usize) {
        while !self.entries.is_empty()
            && (self.entries.len().saturating_add(reserve_entries) > self.budget.max_entries
                || self.total_bytes.saturating_add(reserve_bytes) > self.budget.max_bytes)
        {
            let Some(victim_key) = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.generation != self.generation)
                .min_by_key(|(_, entry)| entry.last_used)
                .or_else(|| self.entries.iter().min_by_key(|(_, entry)| entry.last_used))
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&victim_key) {
                let block_id = entry.key.block_id;
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                let remove_block_keys = if let Some(keys) = self.keys_by_block.get_mut(&block_id) {
                    keys.remove(&victim_key);
                    keys.is_empty()
                } else {
                    false
                };
                if remove_block_keys {
                    self.keys_by_block.remove(&block_id);
                    self.unlink_block_resources(block_id);
                }
                self.stats.evictions = self.stats.evictions.saturating_add(1);
            }
        }
    }
}

/// 按硬换行切分文本 run 的字节片段，返回每行 `(run_index, byte_len)`。
///
/// GPUI `shape_text` 在每条硬行独立处理样式段并在行间跳过 `\n` 字节；缓存几何命中后
/// 需要按相同切分把新的颜色/下划线装饰映射到已排版 `WrappedLine`，否则纯配色刷新
/// 会错位到相邻行。这里只做字节切分，保持与 GPUI 相同的“runs 不覆盖时停止”语义。
pub fn slice_run_pieces_by_hard_line(
    text: &str,
    run_lengths: &[usize],
) -> Vec<Vec<(usize, usize)>> {
    let mut remaining: Vec<usize> = run_lengths.to_vec();
    let mut pieces_by_line = Vec::new();
    let lines: Vec<&str> = text.split('\n').collect();
    let line_count = lines.len();

    let mut run_index = 0usize;
    for (line_index, line) in lines.into_iter().enumerate() {
        let mut line_pieces: Vec<(usize, usize)> = Vec::new();
        let mut line_remaining = line.len();
        while line_remaining > 0 {
            while run_index < remaining.len() && remaining[run_index] == 0 {
                run_index += 1;
            }
            if run_index >= remaining.len() {
                break;
            }
            let take = line_remaining.min(remaining[run_index]);
            if take > 0 {
                if let Some(last) = line_pieces.last_mut()
                    && last.0 == run_index
                {
                    last.1 += take;
                } else {
                    line_pieces.push((run_index, take));
                }
                remaining[run_index] -= take;
                line_remaining -= take;
            }
            if remaining[run_index] == 0 {
                run_index += 1;
            }
        }
        pieces_by_line.push(line_pieces);

        if line_index + 1 < line_count {
            // 跳过文本中的 `\n` 字节：它可能属于当前 run，也可能因样式边界落在下一个 run 开头。
            let mut newline_bytes = 1usize;
            while newline_bytes > 0 {
                while run_index < remaining.len() && remaining[run_index] == 0 {
                    run_index += 1;
                }
                if run_index >= remaining.len() {
                    break;
                }
                let take = newline_bytes.min(remaining[run_index]);
                remaining[run_index] -= take;
                newline_bytes -= take;
                if remaining[run_index] == 0 {
                    run_index += 1;
                }
            }
        }
    }
    pieces_by_line
}

/// 一次源码编辑的纯数据表示（由 `DocumentMutationMap::edits()` 转换而来）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceEditSpan {
    pub range: Range<u64>,
    pub replacement_len: u64,
}

impl SourceEditSpan {
    /// 保存基线源码编辑范围与替换长度；不持有替换文本，避免复制正文。
    pub fn new(range: Range<u64>, replacement_len: u64) -> Self {
        Self {
            range,
            replacement_len,
        }
    }

    /// 判断编辑是否触及块范围；空范围按插入点保守处理相邻块。
    fn overlaps_block_range(&self, block_range: &Range<u64>) -> bool {
        if self.range.start == self.range.end {
            let point = self.range.start;
            if block_range.start == block_range.end {
                return point == block_range.start;
            }
            return block_range.start <= point && point <= block_range.end;
        }
        if block_range.start == block_range.end {
            return self.range.start <= block_range.start && block_range.start <= self.range.end;
        }
        self.range.start < block_range.end && self.range.end > block_range.start
    }
}

/// 全量几何刷新计划：视口/活动块立即布局，离屏块按距视口由近到远分批。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutRefreshPlan {
    pub generation: u64,
    pub immediate: Vec<BlockLayoutId>,
    pub deferred: Vec<BlockLayoutId>,
}

/// 依据文档顺序与视口集合生成视口优先计划；接近视口的离屏块排在队首。
pub fn plan_global_layout_refresh(
    generation: u64,
    ordered_blocks: &[BlockLayoutId],
    viewport_blocks: &[BlockLayoutId],
    active_block: Option<BlockLayoutId>,
) -> LayoutRefreshPlan {
    let viewport: HashSet<BlockLayoutId> = viewport_blocks.iter().copied().collect();
    let mut immediate = Vec::new();
    let mut immediate_set = HashSet::new();
    for block_id in ordered_blocks {
        if (viewport.contains(block_id) || active_block == Some(*block_id))
            && immediate_set.insert(*block_id)
        {
            immediate.push(*block_id);
        }
    }
    for block_id in viewport_blocks {
        if immediate_set.insert(*block_id) {
            immediate.push(*block_id);
        }
    }
    if let Some(active) = active_block
        && immediate_set.insert(active)
    {
        immediate.push(active);
    }

    let viewport_indices: Vec<usize> = ordered_blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block_id)| immediate_set.contains(block_id).then_some(index))
        .collect();
    let mut deferred: Vec<(usize, usize, BlockLayoutId)> = Vec::new();
    for (index, block_id) in ordered_blocks.iter().enumerate() {
        if immediate_set.contains(block_id) {
            continue;
        }
        let distance = viewport_indices
            .iter()
            .map(|viewport_index| viewport_index.abs_diff(index))
            .min()
            .unwrap_or(index);
        deferred.push((distance, index, *block_id));
    }
    deferred.sort_by_key(|(distance, index, _)| (*distance, *index));
    let deferred = deferred.into_iter().map(|(_, _, id)| id).collect();

    LayoutRefreshPlan {
        generation,
        immediate,
        deferred,
    }
}

/// 离屏刷新队列；新几何代次原子替换旧队列，旧代次待办不会在后续帧被误处理。
#[derive(Clone, Debug, Default)]
pub struct DeferredLayoutQueue {
    generation: u64,
    pending: VecDeque<BlockLayoutId>,
    pending_set: HashSet<BlockLayoutId>,
}

impl DeferredLayoutQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// 判断某稳定块是否仍在离屏待办；H 可据此避免重复物化同一行。
    pub fn contains(&self, block_id: BlockLayoutId) -> bool {
        self.pending_set.contains(&block_id)
    }

    /// 安装新计划并返回被丢弃的旧代次待办数量，便于诊断切换/缩放期间的清理。
    pub fn install(&mut self, plan: &LayoutRefreshPlan) -> usize {
        let dropped = self.pending.len();
        self.generation = plan.generation;
        self.pending.clear();
        self.pending_set.clear();
        for block_id in &plan.deferred {
            if self.pending_set.insert(*block_id) {
                self.pending.push_back(*block_id);
            }
        }
        dropped
    }

    /// 每帧最多取出 `max_blocks` 个离屏块，保证宽度/缩放变化不会在单帧重排全文。
    pub fn take_batch(&mut self, max_blocks: usize) -> Vec<BlockLayoutId> {
        let mut batch = Vec::new();
        while batch.len() < max_blocks {
            let Some(block_id) = self.pending.pop_front() else {
                break;
            };
            self.pending_set.remove(&block_id);
            batch.push(block_id);
        }
        batch
    }

    /// 清空离屏待办但保留代次；视图不可见或切换文档时调用。
    pub fn clear(&mut self) {
        self.pending.clear();
        self.pending_set.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    fn key(block_id: BlockLayoutId) -> LayoutKey {
        LayoutKey::new(
            block_id,
            11,
            640.0,
            0xabc,
            16.0,
            26.0,
            1.0,
            LayoutView::Live,
            7,
        )
    }

    fn hash_text(text: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn cache_key_covers_content_width_font_size_scale_view_and_resource() {
        let base = key(1);
        let variants = [
            LayoutKey {
                content_version: 12,
                ..base
            },
            LayoutKey {
                width_bits: 650.0_f32.to_bits(),
                ..base
            },
            LayoutKey {
                font_metrics: 0xdef,
                ..base
            },
            LayoutKey {
                font_size_bits: 18.0_f32.to_bits(),
                ..base
            },
            LayoutKey {
                line_height_bits: 30.0_f32.to_bits(),
                ..base
            },
            LayoutKey {
                scale_bits: 1.5_f32.to_bits(),
                ..base
            },
            LayoutKey {
                view: LayoutView::Preview,
                ..base
            },
            LayoutKey {
                resource_version: 8,
                ..base
            },
        ];
        for variant in variants {
            assert_ne!(variant, base, "每个排版维度都必须进入缓存键");
        }
    }

    #[test]
    fn geometry_generation_marks_stale_and_prunes_in_batches_without_deleting_new_entries() {
        let mut cache: LayoutCache<String> = LayoutCache::default();
        let a = key(1);
        let b = key(2);
        cache.store_layout(a, 1, Arc::new("a".into()), 10);
        cache.store_layout(b, 1, Arc::new("b".into()), 10);
        let stale = cache.advance_generation();
        assert_eq!(stale, vec![1, 2]);
        assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Miss));
        // 同块在新代次重排后，按批清理旧代次不得误删新条目。
        cache.store_layout(a, 2, Arc::new("a2".into()), 10);
        assert_eq!(cache.prune_stale_blocks(stale), 1);
        assert!(matches!(cache.lookup(&a, 2), LayoutLookup::Hit { .. }));
        assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Miss));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn text_change_relayouts_only_target_block() {
        let mut cache: LayoutCache<String> = LayoutCache::default();
        let a = key(1);
        let b = key(2);
        cache.store_layout(a, 1, Arc::new("a".into()), 10);
        cache.store_layout(b, 1, Arc::new("b".into()), 10);
        cache.reset_stats();

        let next_a = LayoutKey {
            content_version: 12,
            ..a
        };
        assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Hit { .. }));
        cache.invalidate_block(a.block_id);
        assert!(matches!(cache.lookup(&next_a, 1), LayoutLookup::Miss));
        let value = match cache.lookup(&b, 1) {
            LayoutLookup::Hit { value, .. } => value,
            LayoutLookup::Miss => panic!("无关块不应失效"),
        };
        cache.store_layout(next_a, 1, value, 10);
        let stats = cache.stats();
        assert_eq!(stats.layout_computations, 1);
        assert_eq!(stats.invalidations, 1);
        assert_eq!(stats.cache_hits, 2);
    }

    #[test]
    fn same_block_keeps_width_and_view_variants_until_invalidated_as_group() {
        let mut cache: LayoutCache<u32> = LayoutCache::default();
        let live = key(1);
        let preview = LayoutKey {
            view: LayoutView::Preview,
            ..live
        };
        let narrow = LayoutKey {
            width_bits: 480.0_f32.to_bits(),
            ..live
        };
        cache.store_layout(live, 1, Arc::new(1), 8);
        cache.store_layout(preview, 1, Arc::new(2), 8);
        cache.store_layout(narrow, 1, Arc::new(3), 8);
        assert!(matches!(cache.lookup(&live, 1), LayoutLookup::Hit { .. }));
        assert!(matches!(
            cache.lookup(&preview, 1),
            LayoutLookup::Hit { .. }
        ));
        assert!(matches!(cache.lookup(&narrow, 1), LayoutLookup::Hit { .. }));
        assert!(cache.invalidate_block(1));
        assert!(matches!(cache.lookup(&live, 1), LayoutLookup::Miss));
        assert!(matches!(cache.lookup(&preview, 1), LayoutLookup::Miss));
        assert!(matches!(cache.lookup(&narrow, 1), LayoutLookup::Miss));
    }

    #[test]
    fn paint_only_change_refreshes_without_relayout() {
        let mut cache: LayoutCache<String> = LayoutCache::default();
        let k = key(1);
        cache.store_layout(k, 10, Arc::new("geometry".into()), 32);
        cache.reset_stats();

        match cache.lookup(&k, 11) {
            LayoutLookup::Hit {
                value,
                paint_changed,
            } => {
                assert!(paint_changed, "纯配色变化应只触发绘制刷新");
                cache.store_paint_refresh(k, 11, value, 32);
            }
            LayoutLookup::Miss => panic!("颜色变化不应使几何键失效"),
        }
        assert!(matches!(
            cache.lookup(&k, 11),
            LayoutLookup::Hit {
                paint_changed: false,
                ..
            }
        ));
        let stats = cache.stats();
        assert_eq!(stats.layout_computations, 0);
        assert_eq!(stats.paint_refreshes, 1);
    }

    #[test]
    fn budget_evicts_least_recently_used_entries_and_bytes() {
        let mut cache: LayoutCache<u32> = LayoutCache::new(LayoutCacheBudget {
            max_entries: 2,
            max_bytes: 64,
        });
        let a = key(1);
        let b = key(2);
        let c = key(3);
        cache.store_layout(a, 1, Arc::new(1), 16);
        cache.store_layout(b, 1, Arc::new(2), 16);
        assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Hit { .. }));
        cache.store_layout(c, 1, Arc::new(3), 16);
        assert_eq!(cache.len(), 2);
        assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Hit { .. }));
        assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Miss));
        assert!(matches!(cache.lookup(&c, 1), LayoutLookup::Hit { .. }));
        assert!(cache.total_bytes() <= 64);
        assert_eq!(cache.stats().evictions, 1);

        let oversized = key(4);
        cache.store_layout(oversized, 1, Arc::new(4), 128);
        assert!(matches!(cache.lookup(&oversized, 1), LayoutLookup::Miss));
        assert!(cache.total_bytes() <= 64);
        cache.set_budget(LayoutCacheBudget {
            max_entries: 1,
            max_bytes: 64,
        });
        assert!(cache.len() <= 1);
    }

    #[test]
    fn mutation_invalidates_only_overlapping_source_ranges() {
        let mut cache: LayoutCache<u32> = LayoutCache::default();
        let a = key(1);
        let b = key(2);
        let c = key(3);
        cache.store_layout(a, 1, Arc::new(1), 8);
        cache.store_layout(b, 1, Arc::new(2), 8);
        cache.store_layout(c, 1, Arc::new(3), 8);
        let ranges = [(1, 0..10), (2, 12..22), (3, 24..34)];
        let edits = [SourceEditSpan::new(5..7, 1)];
        let invalidated = cache.invalidate_for_mutation(&edits, &ranges);
        assert_eq!(invalidated, vec![1]);
        assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Hit { .. }));
        assert!(matches!(cache.lookup(&c, 1), LayoutLookup::Hit { .. }));
        assert_eq!(cache.stats().mutation_invalidations, 1);

        let insertion = [SourceEditSpan::new(22..22, 1)];
        let invalidated = cache.invalidate_for_mutation(&insertion, &ranges);
        assert_eq!(invalidated, vec![2]);
    }

    #[test]
    fn resource_change_invalidates_only_referrers() {
        let mut cache: LayoutCache<u32> = LayoutCache::default();
        let a = key(1);
        let b = key(2);
        cache.store_layout(a, 1, Arc::new(1), 8);
        cache.store_layout(b, 1, Arc::new(2), 8);
        cache.register_resource_refs(1, [100]);
        cache.register_resource_refs(2, [200]);

        assert!(cache.invalidate_resource(999).is_empty());
        assert_eq!(cache.invalidate_resource(100), vec![1]);
        assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Hit { .. }));
        assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Miss));
        assert_eq!(cache.stats().resource_invalidations, 1);
    }

    #[test]
    fn width_change_plans_viewport_first_and_defers_offscreen_in_batches() {
        let ordered = [1, 2, 3, 4, 5, 6];
        let viewport = [2, 3];
        let plan = plan_global_layout_refresh(9, &ordered, &viewport, Some(5));
        assert_eq!(plan.generation, 9);
        assert_eq!(plan.immediate, vec![2, 3, 5]);
        assert_eq!(plan.deferred, vec![1, 4, 6]);

        let mut queue = DeferredLayoutQueue::new();
        assert_eq!(queue.install(&plan), 0);
        assert_eq!(queue.generation(), 9);
        assert_eq!(queue.take_batch(2), vec![1, 4]);
        assert_eq!(queue.take_batch(2), vec![6]);
        assert!(queue.take_batch(2).is_empty());

        let next = plan_global_layout_refresh(10, &ordered, &[1], None);
        queue.install(&next);
        assert!(queue.contains(2));
        assert!(!queue.contains(1));
        let dropped = queue.install(&LayoutRefreshPlan {
            generation: 11,
            immediate: vec![1],
            deferred: vec![],
        });
        assert_eq!(dropped, 5);
        assert!(queue.is_empty());
        assert_eq!(queue.generation(), 11);
    }

    #[test]
    fn hard_line_run_slices_match_shape_text_newline_handling() {
        let lines = slice_run_pieces_by_hard_line("ab\ncd\nef", &[3, 5]);
        assert_eq!(lines, vec![vec![(0, 2)], vec![(1, 2)], vec![(1, 2)]]);

        let crossing = slice_run_pieces_by_hard_line("ab\ncd", &[3, 2]);
        assert_eq!(crossing, vec![vec![(0, 2)], vec![(1, 2)]]);

        let split_inside_line = slice_run_pieces_by_hard_line("abcd", &[1, 2, 1]);
        assert_eq!(split_inside_line, vec![vec![(0, 1), (1, 2), (2, 1)]]);

        let empty = slice_run_pieces_by_hard_line("", &[]);
        assert_eq!(empty, vec![Vec::new()]);
    }

    #[test]
    fn frame_inputs_ignore_equivalent_zero_and_preserve_geometry_changes() {
        let base = LayoutFrameInputs::new(
            700.0,
            hash_text("Inter:16"),
            16.0,
            1.25,
            LayoutView::Live,
            3,
        );
        let same = LayoutFrameInputs {
            width: 700.0,
            ..base
        };
        assert!(base.geometry_matches(&same));
        let zero = LayoutFrameInputs::new(0.0, 0, 16.0, 1.0, LayoutView::Live, 0);
        let negative_zero = LayoutFrameInputs::new(-0.0, 0, 16.0, 1.0, LayoutView::Live, 0);
        assert!(zero.geometry_matches(&negative_zero));
        let mut color_only = base;
        color_only.geometry_tokens = 3;
        color_only.font_metrics = base.font_metrics;
        assert!(base.geometry_matches(&color_only));
        let width_scaled = LayoutFrameInputs {
            width: 701.0,
            ..base
        };
        assert!(!base.geometry_matches(&width_scaled));
        let view_changed = LayoutFrameInputs {
            view: LayoutView::Preview,
            ..base
        };
        assert!(!base.geometry_matches(&view_changed));
    }
}
