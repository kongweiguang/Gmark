// @author kongweiguang

//! 硬字节预算封顶的 LRU 分页纹理缓存（供 PDF 与 Typst 预览共享）。
//!
//! 针对 `BUG-008` 的根因设计：
//! - 严禁跳过陈旧缩放层级（`stale_scales`）导致预算失控；
//! - 超预算时优先按 LRU 顺序淘汰非当前缩放桶的陈旧纹理，仍超限再淘汰最久未使用的当前纹理；
//! - 对单帧超过全局硬上限的极端大图直接拒绝入库，确保 `resident_bytes <= budget_bytes` 恒成立。

use std::hash::Hash;

use crate::lru::BoundedLru;

/// 分页纹理缓存默认硬 VRAM 上限（128 MiB）。
pub const DEFAULT_MAX_PAGED_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// 分页纹理缓存键，携带 `scale_bucket` 供预算紧张时优先淘汰过期缩放层级。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PagedCacheKey<T> {
    pub page_index: usize,
    pub scale_bucket: u32,
    pub tile: T,
}

impl<T> PagedCacheKey<T> {
    /// 构造带页索引、缩放桶和切片标识的缓存键。
    #[must_use]
    pub fn new(page_index: usize, scale_bucket: u32, tile: T) -> Self {
        Self {
            page_index,
            scale_bucket,
            tile,
        }
    }
}

/// 缓存命中、淘汰与常驻字节统计快照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PagedCacheStats {
    pub entries: usize,
    pub resident_bytes: usize,
    pub budget_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub stale_evictions: u64,
    pub rejected_oversized: u64,
}

struct CachedEntry<V> {
    value: V,
    byte_size: usize,
}

/// 强制遵守 `resident_bytes <= budget_bytes` 的有界 LRU 分页纹理缓存。
pub struct PagedTextureCache<T, V> {
    lru: BoundedLru<PagedCacheKey<T>, CachedEntry<V>>,
    resident_bytes: usize,
    budget_bytes: usize,
    active_scale_bucket: Option<u32>,
    hits: u64,
    misses: u64,
    evictions: u64,
    stale_evictions: u64,
    rejected_oversized: u64,
}

impl<T: Eq + Hash + Clone, V> PagedTextureCache<T, V> {
    /// 创建硬字节预算为 `budget_bytes`、条目容量上限为 `max_entries` 的缓存。
    #[must_use]
    pub fn new(budget_bytes: usize, max_entries: usize) -> Self {
        Self {
            lru: BoundedLru::new(max_entries.max(1)),
            resident_bytes: 0,
            budget_bytes,
            active_scale_bucket: None,
            hits: 0,
            misses: 0,
            evictions: 0,
            stale_evictions: 0,
            rejected_oversized: 0,
        }
    }

    /// 返回当前常驻字节数（恒满足 `<= budget_bytes`）。
    #[must_use]
    pub const fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    /// 返回当前硬字节预算上限。
    #[must_use]
    pub const fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    /// 返回当前条目数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.lru.len()
    }

    /// 返回缓存是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    /// 更新当前视口的活动缩放桶；后续超预算淘汰会优先驱逐其他桶的陈旧纹理。
    pub fn set_active_scale_bucket(&mut self, scale_bucket: u32) {
        self.active_scale_bucket = Some(scale_bucket);
    }

    /// 动态调整硬字节预算，并立即收敛 `resident_bytes <= budget_bytes`。
    pub fn set_budget_bytes(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes;
        self.evict_to_budget(0);
    }

    /// 查找并提升纹理条目为最近使用，同时维护命中/未命中计数。
    pub fn get(&mut self, key: &PagedCacheKey<T>) -> Option<&V> {
        match self.lru.get(key) {
            Some(entry) => {
                self.hits = self.hits.saturating_add(1);
                Some(&entry.value)
            }
            None => {
                self.misses = self.misses.saturating_add(1);
                None
            }
        }
    }

    /// 只读查找但不更新 LRU 顺序或统计计数（适用于 stale scale 回退渲染）。
    #[must_use]
    pub fn peek(&self, key: &PagedCacheKey<T>) -> Option<&V> {
        self.lru.peek(key).map(|entry| &entry.value)
    }

    /// 在硬字节预算约束下插入纹理条目。
    ///
    /// 若单条目本身大于 `budget_bytes`，直接拒绝入库并返回 `false`，避免预算被单张超大贴图击穿。
    pub fn insert(&mut self, key: PagedCacheKey<T>, value: V, byte_size: usize) -> bool {
        if byte_size > self.budget_bytes {
            self.rejected_oversized = self.rejected_oversized.saturating_add(1);
            return false;
        }
        if let Some(previous) = self.lru.remove(&key) {
            self.resident_bytes = self.resident_bytes.saturating_sub(previous.byte_size);
        }

        // 先按条目数量腾出槽位，再按字节硬上限执行 stale-first 淘汰。
        if self.lru.len() >= self.lru.capacity() {
            self.evict_one();
        }
        self.evict_to_budget(byte_size);

        let (_, evicted) = self.lru.insert(key, CachedEntry { value, byte_size });
        self.resident_bytes = self.resident_bytes.saturating_add(byte_size);
        if let Some((_, dropped)) = evicted {
            self.resident_bytes = self.resident_bytes.saturating_sub(dropped.byte_size);
            self.evictions = self.evictions.saturating_add(1);
        }
        debug_assert!(self.resident_bytes <= self.budget_bytes);
        true
    }

    /// 移除指定键并释放计入预算的字节数。
    pub fn remove(&mut self, key: &PagedCacheKey<T>) -> Option<V> {
        let entry = self.lru.remove(key)?;
        self.resident_bytes = self.resident_bytes.saturating_sub(entry.byte_size);
        Some(entry.value)
    }

    /// 清空全部缓存并归零常驻字节数。
    pub fn clear(&mut self) {
        self.lru.clear();
        self.resident_bytes = 0;
    }

    /// 返回统计信息快照。
    #[must_use]
    pub fn stats(&self) -> PagedCacheStats {
        PagedCacheStats {
            entries: self.lru.len(),
            resident_bytes: self.resident_bytes,
            budget_bytes: self.budget_bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            stale_evictions: self.stale_evictions,
            rejected_oversized: self.rejected_oversized,
        }
    }

    fn evict_to_budget(&mut self, incoming_bytes: usize) {
        while self.resident_bytes.saturating_add(incoming_bytes) > self.budget_bytes {
            if !self.evict_one() {
                break;
            }
        }
    }

    fn evict_one(&mut self) -> bool {
        if let Some(active) = self.active_scale_bucket
            && let Some((_, stale)) = self
                .lru
                .pop_lru_matching(|key, _| key.scale_bucket != active)
        {
            self.resident_bytes = self.resident_bytes.saturating_sub(stale.byte_size);
            self.evictions = self.evictions.saturating_add(1);
            self.stale_evictions = self.stale_evictions.saturating_add(1);
            return true;
        }
        if let Some((_, oldest)) = self.lru.pop_lru() {
            self.resident_bytes = self.resident_bytes.saturating_sub(oldest.byte_size);
            self.evictions = self.evictions.saturating_add(1);
            return true;
        }
        false
    }
}

impl<T: Eq + Hash + Clone, V> Default for PagedTextureCache<T, V> {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_PAGED_CACHE_BYTES, 256)
    }
}
