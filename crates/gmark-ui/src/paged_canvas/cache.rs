// @author kongweiguang

//! Cache with a hard byte budget limit for LRU paging textures (shared for PDF and Typst preview purposes).
//!
//! Designed for the root cause of `BUG-008`:
//! - It is strictly prohibited to skip outdated scaling levels (`stale_scales`), as this can lead to uncontrolled budget fluctuations.
//! - When the budget is exceeded, priority will be given to removing outdated textures that are not currently in use, in accordance with the LRU order. If the budget still remains exceeded, then the oldest unused textures will be removed first.
//! - For extremely large images that exceed the global hard limit in terms of size, they will be directly rejected from being stored in the database. This ensures that `resident_bytes <= budget_bytes` always holds true.

use std::hash::Hash;

use crate::lru::BoundedLru;

/// The default hard VRAM limit for the paging texture cache is 128 MiB.
pub const DEFAULT_MAX_PAGED_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// The paging texture cache key carries `scale_bucket`, which is used to prioritize the elimination of expired scaling levels when budget is limited.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PagedCacheKey<T> {
    pub page_index: usize,
    pub scale_bucket: u32,
    pub tile: T,
}

impl<T> PagedCacheKey<T> {
    /// Construct a cache key that includes the page index, zoom bucket, and slice identifiers.
    #[must_use]
    pub fn new(page_index: usize, scale_bucket: u32, tile: T) -> Self {
        Self {
            page_index,
            scale_bucket,
            tile,
        }
    }
}

/// Statistics of cache hit, eviction, and resident bytes.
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

/// Forced to adhere to the bounded LRU paging texture cache defined by `resident_bytes <= budget_bytes`.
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
    /// Create a cache with a hard byte budget of `budget_bytes` and an upper limit on entry capacity of `max_entries`.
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

    /// Returns the current number of resident bytes (always satisfies `<= budget_bytes`).
    #[must_use]
    pub const fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    /// Returns the current upper limit of the hard byte budget.
    #[must_use]
    pub const fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    /// Returns the number of entries currently available.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lru.len()
    }

    /// Check whether the cache is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    /// Update the active scaling buckets in the current viewport. Subsequent overspending will prioritize the removal of outdated textures from other buckets.
    pub fn set_active_scale_bucket(&mut self, scale_bucket: u32) {
        self.active_scale_bucket = Some(scale_bucket);
    }

    /// The hard byte budget is adjusted dynamically, and the deviation becomes smaller immediately `resident_bytes <= budget_bytes`.
    pub fn set_budget_bytes(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes;
        self.evict_to_budget(0);
    }

    /// Find and prioritize those texture entries that have been used most recently. Also, keep track of the number of hits/misses in each case.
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

    /// Fallback to render without updating the LRU order or statistics (applicable for stale scale fallback rendering).
    #[must_use]
    pub fn peek(&self, key: &PagedCacheKey<T>) -> Option<&V> {
        self.lru.peek(key).map(|entry| &entry.value)
    }

    /// Insert texture entries within the constraints of the hard byte budget.
    ///
    /// If the size of a single entry exceeds `budget_bytes`, it will be directly rejected from being stored, and `false` will be returned as an error message. This prevents the budget from being exceeded due to too large files.
    pub fn insert(&mut self, key: PagedCacheKey<T>, value: V, byte_size: usize) -> bool {
        if byte_size > self.budget_bytes {
            self.rejected_oversized = self.rejected_oversized.saturating_add(1);
            return false;
        }
        if let Some(previous) = self.lru.remove(&key) {
            self.resident_bytes = self.resident_bytes.saturating_sub(previous.byte_size);
        }

        // First, allocate slots based on the number of entries. Then, perform stale-first elimination based on the maximum byte limit.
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

    /// Removes the specified key and releases the allocated budgeted bytes.
    pub fn remove(&mut self, key: &PagedCacheKey<T>) -> Option<V> {
        let entry = self.lru.remove(key)?;
        self.resident_bytes = self.resident_bytes.saturating_sub(entry.byte_size);
        Some(entry.value)
    }

    /// Clear all caches and reset the number of resident bytes.
    pub fn clear(&mut self) {
        self.lru.clear();
        self.resident_bytes = 0;
    }

    /// Return the statistical information snapshot.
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
