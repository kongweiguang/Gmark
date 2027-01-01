// @author kongweiguang

//! Layout cache key, local invalidation, LRU budget, and viewport-based refresh scheduling.
//!
//! This section consolidates the information on "what to cache and when it becomes invalid" into a
//! pure logic that is decoupled from GPUI. This makes it easier for the real-time rendering process
//! to share the same keys and budgets with behavior testing. Any changes in content, width, font
//! size, scaling, view settings, or resource dimensions must be explicitly entered into the cache
//! keys. This prevents using revision numbers or hashes to replace the stable block identity.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

/// Stable block cache identity.
///
/// Reuse `BlockRecord.id` (the 128-bit representation of the UUID) instead of GPUI `EntityId` or
/// the root serial number. An entity may be reused or recreated during projection updates. A stable
/// UUID ensures that the mapping between the cache and the reference across frames is established.
pub type BlockLayoutId = u128;

/// Layout view mode; the same block cannot be reused for geometric caching in Live/Preview/Source/Split.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutView {
    Live,
    Preview,
    Source,
    Split,
}

impl LayoutView {
    /// Independent elements of the viewless fields/tested available blocks are read-only/overwrite
    /// the source state; real panes are overwritten by `Block.layout_view` to prevent accidental
    /// reuse of views from multiple panes with shared projections.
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

/// Single layout cache key.
///
/// Each field corresponds to a specific type of invalidation source: `content_version` overwrites
/// the text and inline structure, `width_bits` overrides the available width,
/// `font_metrics`/`font_size_bits`/`line_height_bits` override font metrics and font sizes,
/// `scale_bits` overrides DPI scaling, `view` overrides the view mode, and `resource_version`
/// overrides the status of resources that affect dimensions, such as images, formulas, and charts.
/// Colors are not included in this category; changes to colors only update the rendering
/// decorations, without causing any changes to the geometric cache.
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
    /// Keys are explicitly constructed based on various dimensions. It is ensured that the caller does not overlook any of the dimensions such as width, font type, scaling, view orientation, or resources involved.
    // Reason: The dimension of a key must be explicitly provided by the caller. This rule does not apply when the dimension is categorized as a stable input type.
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

/// Normalize `-0.0` to `0.0` to avoid generating two meaningless cache keys due to equivalent width/scaling.
fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

/// View frame-level geometric input; whenever any of the geometric dimensions change, it is necessary to re-layout the viewport and process the off-screen blocks separately for each frame.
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
    /// Construct the frame input using the width/font-size/scaling/view/layout tokens that have
    /// been parsed by the caller. Keep the explicit parameters to avoid mixing color themes with
    /// geometric invalidations.
    // Reason: These values come from different layout contexts. This exception is only applicable when the unified input type becomes stable.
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

    /// When comparing frame-level geometric inputs, use a canonical bit pattern to avoid invalid full-reflow caused by NaN/-0 tail differences.
    pub fn geometry_matches(&self, other: &Self) -> bool {
        canonical_f32_bits(self.width) == canonical_f32_bits(other.width)
            && self.font_metrics == other.font_metrics
            && canonical_f32_bits(self.font_size) == canonical_f32_bits(other.font_size)
            && canonical_f32_bits(self.scale_factor) == canonical_f32_bits(other.scale_factor)
            && self.view == other.view
            && self.geometry_tokens == other.geometry_tokens
    }
}

/// There is a bounded cache budget. Both the number of entries and the amount of bytes are strictly limited. If the limit is exceeded, the least recently used items will be evicted.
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

/// The cache observable count is used to determine the actual number of re-tests and the failure range for the regression assertion.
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

/// The result of a cache query; `paint_changed` being true indicates that the geometry can be reused, but the rendering decorations need to be recreated.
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

/// A bounded LRU caching mechanism, organized by stable blocks and geometric keys.
///
/// The same entry can retain different panes/windows/viewings at the same time, preventing the
/// split pane sides from eliminating each other. The budget is still enforced according to the
/// global LRU hard limit. The resource key references the record of its referenceer, ensuring that
/// updates to images/formulas/charts only affect the actual blocks used, rather than the entire
/// reflow.
pub struct LayoutCache<V> {
    budget: LayoutCacheBudget,
    entries: HashMap<LayoutKey, LayoutCacheEntry<V>>,
    keys_by_block: HashMap<BlockLayoutId, HashSet<LayoutKey>>,
    resource_refs: HashMap<u64, HashSet<BlockLayoutId>>,
    block_resources: HashMap<BlockLayoutId, Vec<u64>>,
    tick: u64,
    total_bytes: usize,
    stats: LayoutCacheStats,
    /// Global generation: When there are overall changes such as width, font size, or scaling, only
    /// the generation is incremented. The old keys are set back to their original state, and the
    /// viewport becomes invalid immediately. The old keys that are not on the screen are cleaned up
    /// in batches, avoiding the need to scan the entire tree every time there is a change.
    generation: u64,
}

impl<V> Default for LayoutCache<V> {
    fn default() -> Self {
        Self::new(LayoutCacheBudget::default())
    }
}

impl<V> LayoutCache<V> {
    /// Create an empty cache. The budget is executed during insertion, and no entries are pre-allocated to avoid small documents filling up the large table.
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

    /// When adjusting the budget, any items that exceed the specified limit should be removed
    /// immediately. This ensures that any changes in memory allocation do not cause excessive
    /// memory usage during operation. Items that have already exceeded the limit should be reduced
    /// in size as soon as the budget adjustment is completed, thereby preventing any leftover
    /// excess memory from being used.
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

    /// During overall geometric changes, it advances to the next generation with O(1) complexity.
    /// It returns the block IDs in the current cache that need to be cleaned up later. Queries for
    /// entries from older generations are considered misses and will be replaced during write
    /// operations or budget expiration.
    pub fn advance_generation(&mut self) -> Vec<BlockLayoutId> {
        self.generation = self.generation.wrapping_add(1);
        let mut blocks: Vec<BlockLayoutId> = self.keys_by_block.keys().copied().collect();
        blocks.sort_unstable();
        blocks
    }

    /// Reflows the old generation entries of the specified block for cleaning; entries from the same block that have been reflowed in the new generation will not be deleted.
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

    /// Reset the diagnostic count, but keep all existing entries intact. This is useful for comparing the number of re-tests before and after a single scenario.
    pub fn reset_stats(&mut self) {
        self.stats = LayoutCacheStats::default();
    }

    /// Query the geometric cache; upon hit, update the LRU timing. The drawing of fingerprint differences is only recreated by the caller for decoration purposes.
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

    /// Record the actual layout/re-test results once; different views of the same block or width keys can coexist. Entries that have not been used for the longest time will be eliminated based on budget constraints.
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

    /// Pure color scheme/decoration variations: The same geometric shapes are used, but the drawing data is replaced, and the process is counted as one "paint refresh" operation.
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

    /// Invalid a single stable block; returns whether the cache entry has actually been removed.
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

    /// Batch invalidation of stability blocks; returns the number of entries that were actually removed, for verification with the refresh plan and testing processes.
    pub fn invalidate_blocks(&mut self, ids: impl IntoIterator<Item = BlockLayoutId>) -> usize {
        let mut removed = 0usize;
        for block_id in ids {
            removed += usize::from(self.invalidate_block(block_id));
        }
        removed
    }

    /// Clear all layout entries and retrieve relevant resources (used during document closure/reconstruction).
    pub fn clear(&mut self) {
        let removed = self.entries.len();
        self.entries.clear();
        self.keys_by_block.clear();
        self.resource_refs.clear();
        self.block_resources.clear();
        self.total_bytes = 0;
        self.stats.invalidations = self.stats.invalidations.saturating_add(removed as u64);
    }

    /// The resource key currently referenced by the registration block (such as image assets, formula/chart cache keys, etc.) will be replaced with the old reference of that block.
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

    /// Changes in resource versions only affect the blocks that reference that resource. Resources without references or unrelated resources are not rechecked.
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

    /// Find the intersection between the editing range of the source code and the block range of the source code. Only the stable blocks that are affected will be invalidated.
    ///
    /// When the insertion point falls on the boundary of a block, it is necessary to preserve the
    /// adjacent blocks from becoming invalid. This prevents misjudging an offset in the source code
    /// as a "unchanged unrelated block," thereby avoiding leaving behind old layouts. Subsequent
    /// blocks that do not overlap do not need to be invalidated even if they are moved by an
    /// offset.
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

    /// Record the statistics of viewport splitting after a full geometric input change.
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

    /// Records the number of off-screen blocks that have been consumed by frame splitting. This information is useful for verifying the budget allocation and determining the appropriate points at which to perform prefetching.
    pub fn record_deferred_processed(&mut self, count: usize) {
        self.stats.deferred_processed = self.stats.deferred_processed.saturating_add(count as u64);
    }

    /// All resources associated with the block are rechecked, and any empty resource collections are deleted. This helps prevent the creation of infinite empty tables after repeated modifications to the image.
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

    /// Eliminate entries in the order of least usage, until enough space is available for the new entries to be stored.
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

/// Split the bytes of the text into line wrap segments, and return each line as `(run_index, byte_len)`.
///
/// GPUI `shape_text` processes each style segment independently and skips `\n` bytes between lines.
/// After a cache geometry hit, the new color/underline decorations must be mapped to the already
/// formatted `WrappedLine` using the same segmentation method. Otherwise, the pure color updates
/// will be misplaced in adjacent lines. This operation only involves byte segmentation, maintaining
/// the same semantics as GPUI: "Stop when runs do not overwrite each other."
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
            // Skip the `\n` bytes in the text: They may belong to the current run, or they may be located at the beginning of the next run due to style boundaries.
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

/// A pure data representation of a single source code edit (converted by `DocumentMutationMap::edits()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceEditSpan {
    pub range: Range<u64>,
    pub replacement_len: u64,
}

impl SourceEditSpan {
    /// Save the source code editing range and replacement length; do not hold any replacement text, to avoid copying the main content.
    pub fn new(range: Range<u64>, replacement_len: u64) -> Self {
        Self {
            range,
            replacement_len,
        }
    }

    /// Determine whether the editing operations affect the block boundaries. For empty ranges, neighboring blocks are treated as if they were inserted at the insertion point.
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

/// Full geometry refresh plan: Viewports/active blocks are laid out immediately, while off-screen blocks are processed in batches, with the ones closest to the viewport being processed first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutRefreshPlan {
    pub generation: u64,
    pub immediate: Vec<BlockLayoutId>,
    pub deferred: Vec<BlockLayoutId>,
}

/// A viewport priority plan is generated based on the order of the documents and the collection of viewports. Blocks that are close to the viewports are placed at the beginning of the queue.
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

/// Refresh the queue away from the screen; new generations of atoms replace the old queues. The tasks from the old generations will not be misprocessed in subsequent frames.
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

    /// Determine whether a stable block is still pending on the screen; H can thus avoid duplicating the same row during the materialization process.
    pub fn contains(&self, block_id: BlockLayoutId) -> bool {
        self.pending_set.contains(&block_id)
    }

    /// Install the new plan and return the number of old generation tasks that were discarded, to facilitate troubleshooting during switching/scaling operations.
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

    /// Each frame can extract up to `max_blocks` off-screen blocks, ensuring that changes in width or scaling do not cause the entire text to be reflowed in a single frame.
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

    /// Clear the pending tasks away from the screen, but keep the generation information intact. This function is called when the view becomes invisible or when the document is switched between.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.pending_set.clear();
    }
}

#[cfg(test)]
#[path = "../../tests/unit/render/layout_cache.rs"]
mod tests;
