// @author kongweiguang

//! Content-hash-keyed, VRAM-safe page texture cache for Typst preview.
//!
//! - Keys rendered pages by `(page_index, content_hash, scale_milli)` so unchanged pages skip
//!   re-rasterization completely across live edits.
//! - Retains at most 1 stale fallback zoom scale plus bounded visible-page cross-revision
//!   fallbacks, with every retained texture accounted for inside `total_bytes <= max_bytes`.
//! - Pushes every evicted or replaced `Arc<RenderImage>` immediately into `pending_drops` so
//!   `canvas::paint`, `TypstPreviewView::flush_pending_drops`, and `cx.on_release` release GPU
//!   textures deterministically via `window.drop_image` / `cx.drop_image`.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gmark_typst::{RenderedPageBgra, TypstPageMeta, TypstPreviewTone};
use gpui::RenderImage;
use lru::LruCache;
use smallvec::smallvec;

const MAX_STALE_SCALES: usize = 1;
const DEFAULT_MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const BYTES_PER_PIXEL: usize = 4;

/// Cache key uniquely identifying one rendered Typst page bitmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PageCacheKey {
    pub page_index: usize,
    pub content_hash: u64,
    pub scale_milli: u32,
    pub tone_code: u8,
}

impl PageCacheKey {
    /// Creates a cache key for the default `Paper` preview tone.
    #[must_use]
    pub const fn new(page_index: usize, content_hash: u64, scale_milli: u32) -> Self {
        Self::with_tone(
            page_index,
            content_hash,
            scale_milli,
            TypstPreviewTone::Paper,
        )
    }

    /// Creates a cache key isolating rendered textures by `(page, content_hash, scale, tone)`.
    #[must_use]
    pub const fn with_tone(
        page_index: usize,
        content_hash: u64,
        scale_milli: u32,
        tone: TypstPreviewTone,
    ) -> Self {
        Self {
            page_index,
            content_hash,
            scale_milli,
            tone_code: tone.as_u8(),
        }
    }
}

/// Cached GPU-uploadable page image alongside its physical dimensions and byte footprint.
#[derive(Clone)]
pub struct CachedPageImage {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub scale_milli: u32,
    pub content_hash: u64,
}

/// Converts a straight-BGRA [`RenderedPageBgra`] directly into a GPUI [`RenderImage`] without copying.
#[must_use]
pub fn bgra_to_render_image(bitmap: RenderedPageBgra) -> Option<Arc<RenderImage>> {
    if bitmap.width == 0 || bitmap.height == 0 {
        return None;
    }
    let img = image::RgbaImage::from_raw(bitmap.width, bitmap.height, bitmap.bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(
        img
    )])))
}

/// Bounded LRU page image cache with content-hash invalidation, stale-scale fallbacks,
/// and deterministic GPU texture drop queuing.
pub struct TypstPageCache {
    entries: LruCache<PageCacheKey, CachedPageImage>,
    fallback_by_page: HashMap<usize, CachedPageImage>,
    total_bytes: usize,
    max_bytes: usize,
    active_scale: u32,
    stale_scales: Vec<u32>,
    pending_drops: Vec<Arc<RenderImage>>,
}

impl Default for TypstPageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TypstPageCache {
    /// Creates an empty page cache with the default 64 MiB VRAM budget.
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_bytes(DEFAULT_MAX_CACHE_BYTES)
    }

    /// Creates an empty page cache with a custom byte budget (primarily for deterministic tests).
    #[must_use]
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            entries: LruCache::unbounded(),
            fallback_by_page: HashMap::new(),
            total_bytes: 0,
            max_bytes: max_bytes.max(1024),
            active_scale: 0,
            stale_scales: Vec::new(),
            pending_drops: Vec::new(),
        }
    }

    /// Clears all cached textures and fallbacks, queueing every GPU handle into `pending_drops`.
    pub fn clear(&mut self) {
        let mut seen = HashSet::new();
        while let Some((_, entry)) = self.entries.pop_lru() {
            push_unique_drop(&mut self.pending_drops, &mut seen, entry.image);
        }
        for (_, fallback) in self.fallback_by_page.drain() {
            push_unique_drop(&mut self.pending_drops, &mut seen, fallback.image);
        }
        self.total_bytes = 0;
        self.stale_scales.clear();
        self.active_scale = 0;
    }

    /// Drains all evicted `Arc<RenderImage>` handles for `window.drop_image` / `cx.drop_image`.
    pub fn take_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_drops)
    }

    #[must_use]
    pub fn pending_drop_count(&self) -> usize {
        self.pending_drops.len()
    }

    #[must_use]
    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of temporary cross-revision fallback textures currently retained.
    #[must_use]
    pub fn fallback_count(&self) -> usize {
        self.fallback_by_page.len()
    }

    #[must_use]
    pub const fn active_scale(&self) -> u32 {
        self.active_scale
    }

    #[must_use]
    pub fn stale_scales(&self) -> &[u32] {
        &self.stale_scales
    }

    /// Switches active render scale, retaining at most 1 previous scale as flicker-free fallback.
    pub fn set_active_scale(&mut self, scale_milli: u32) {
        if scale_milli == 0 || scale_milli == self.active_scale {
            return;
        }
        let previous = self.active_scale;
        self.active_scale = scale_milli;
        self.stale_scales.retain(|&s| s != scale_milli);
        if previous != 0 {
            self.stale_scales.retain(|&s| s != previous);
            self.stale_scales.insert(0, previous);
            while self.stale_scales.len() > MAX_STALE_SCALES {
                if let Some(dropped_scale) = self.stale_scales.pop() {
                    self.drop_scale_entries(dropped_scale);
                }
            }
        }
    }

    /// Prunes entries whose page index or content hash no longer matches `pages`,
    /// moving at most 1 obsolete entry per surviving page into `fallback_by_page`
    /// (still counted in `total_bytes`) to prevent blank flashes during live edits.
    pub fn sync_pages(&mut self, pages: &[TypstPageMeta]) {
        let valid_hashes: HashMap<usize, u64> =
            pages.iter().map(|p| (p.index, p.content_hash)).collect();

        let obsolete_fallbacks: Vec<usize> = self
            .fallback_by_page
            .keys()
            .copied()
            .filter(|idx| !valid_hashes.contains_key(idx))
            .collect();
        for idx in obsolete_fallbacks {
            if let Some(old) = self.fallback_by_page.remove(&idx) {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
                self.queue_drop_if_unused(old.image);
            }
        }

        let obsolete_keys: Vec<PageCacheKey> = self
            .entries
            .iter()
            .filter(|(k, _)| valid_hashes.get(&k.page_index) != Some(&k.content_hash))
            .map(|(k, _)| *k)
            .collect();

        for key in obsolete_keys {
            if let Some(entry) = self.entries.pop(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                if valid_hashes.contains_key(&key.page_index) {
                    let keep_as_fallback = match self.fallback_by_page.get(&key.page_index) {
                        None => true,
                        Some(existing) => {
                            self.active_scale != 0
                                && entry.scale_milli == self.active_scale
                                && existing.scale_milli != self.active_scale
                        }
                    };
                    if keep_as_fallback {
                        self.total_bytes = self.total_bytes.saturating_add(entry.bytes);
                        if let Some(old) = self.fallback_by_page.insert(key.page_index, entry) {
                            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
                            self.queue_drop_if_unused(old.image);
                        }
                    } else {
                        self.queue_drop_if_unused(entry.image);
                    }
                } else {
                    self.queue_drop_if_unused(entry.image);
                }
            }
        }
    }

    /// Inserts a newly rendered page bitmap into the LRU cache and immediately releases
    /// any temporary cross-revision fallback held for that page.
    pub fn insert_page(&mut self, key: PageCacheKey, bitmap: RenderedPageBgra) -> bool {
        let (width, height) = (bitmap.width, bitmap.height);
        let Some(image) = bgra_to_render_image(bitmap) else {
            return false;
        };
        let bytes = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(BYTES_PER_PIXEL);
        let cached = CachedPageImage {
            image,
            width,
            height,
            bytes,
            scale_milli: key.scale_milli,
            content_hash: key.content_hash,
        };
        if let Some(old_fb) = self.fallback_by_page.remove(&key.page_index) {
            self.total_bytes = self.total_bytes.saturating_sub(old_fb.bytes);
            self.queue_drop_if_unused(old_fb.image);
        }
        if let Some(prev) = self.entries.put(key, cached) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
            self.queue_drop_if_unused(prev.image);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        true
    }

    /// Releases any cross-revision fallback textures for pages that have scrolled out of the viewport.
    pub fn retain_visible_fallbacks(&mut self, visible_pages: Range<usize>) {
        let offscreen: Vec<usize> = self
            .fallback_by_page
            .keys()
            .copied()
            .filter(|idx| !visible_pages.contains(idx))
            .collect();
        for idx in offscreen {
            if let Some(old) = self.fallback_by_page.remove(&idx) {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
                self.queue_drop_if_unused(old.image);
            }
        }
    }

    /// Returns `true` if the exact `(page_index, content_hash, scale_milli)` is already cached.
    #[must_use]
    pub fn contains(&self, key: &PageCacheKey) -> bool {
        self.entries.contains(key)
    }

    /// Marks `key` as recently used if cached.
    pub fn touch(&mut self, key: &PageCacheKey) {
        let _ = self.entries.get(key);
    }

    /// Looks up the exact cached image without mutating LRU order.
    #[must_use]
    pub fn peek_exact(&self, key: &PageCacheKey) -> Option<&CachedPageImage> {
        self.entries.peek(key)
    }

    /// Finds the best available stale-scale or previous-revision fallback image for `page_index`
    /// using the default `Paper` preview tone.
    #[must_use]
    pub fn peek_fallback(&self, page_index: usize, content_hash: u64) -> Option<&CachedPageImage> {
        self.peek_fallback_with_tone(page_index, content_hash, TypstPreviewTone::Paper)
    }

    /// Finds the best available stale-scale or previous-revision fallback image matching `tone`.
    #[must_use]
    pub fn peek_fallback_with_tone(
        &self,
        page_index: usize,
        content_hash: u64,
        tone: TypstPreviewTone,
    ) -> Option<&CachedPageImage> {
        for &stale_scale in &self.stale_scales {
            let stale_key = PageCacheKey::with_tone(page_index, content_hash, stale_scale, tone);
            if let Some(entry) = self.entries.peek(&stale_key) {
                return Some(entry);
            }
        }
        self.fallback_by_page.get(&page_index)
    }

    /// Drops stale-scale entries once every visible page at `active_scale` has finished rendering.
    pub fn clear_stale_scales_if_complete(&mut self, all_visible_complete: bool) {
        if !all_visible_complete || self.stale_scales.is_empty() {
            return;
        }
        for scale in std::mem::take(&mut self.stale_scales) {
            self.drop_scale_entries(scale);
        }
    }

    /// Evicts oldest non-protected fallbacks and entries until `total_bytes <= max_bytes`.
    pub fn evict_over_budget(&mut self, protected: &HashSet<PageCacheKey>) {
        if self.total_bytes <= self.max_bytes {
            return;
        }

        let protected_pages: HashSet<usize> = protected.iter().map(|k| k.page_index).collect();
        let offscreen_fallbacks: Vec<usize> = self
            .fallback_by_page
            .keys()
            .copied()
            .filter(|idx| !protected_pages.contains(idx))
            .collect();
        for idx in offscreen_fallbacks {
            if self.total_bytes <= self.max_bytes {
                return;
            }
            if let Some(old) = self.fallback_by_page.remove(&idx) {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
                self.queue_drop_if_unused(old.image);
            }
        }

        self.evict_entries_pass(protected, true);
        if self.total_bytes > self.max_bytes {
            self.evict_entries_pass(protected, false);
        }
    }

    fn evict_entries_pass(&mut self, protected: &HashSet<PageCacheKey>, skip_stale_scales: bool) {
        let mut to_evict = Vec::new();
        let mut projected = self.total_bytes;
        for (key, entry) in self.entries.iter().rev() {
            if projected <= self.max_bytes {
                break;
            }
            if protected.contains(key) {
                continue;
            }
            if skip_stale_scales && self.stale_scales.contains(&key.scale_milli) {
                continue;
            }
            projected = projected.saturating_sub(entry.bytes);
            to_evict.push(*key);
        }
        for key in to_evict {
            if let Some(entry) = self.entries.pop(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                self.queue_drop_if_unused(entry.image);
            }
        }
    }

    fn drop_scale_entries(&mut self, scale_milli: u32) {
        let keys: Vec<PageCacheKey> = self
            .entries
            .iter()
            .filter(|(k, _)| k.scale_milli == scale_milli)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            if let Some(entry) = self.entries.pop(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                self.queue_drop_if_unused(entry.image);
            }
        }
    }

    fn queue_drop_if_unused(&mut self, image: Arc<RenderImage>) {
        let ptr = Arc::as_ptr(&image);
        let still_in_entries = self
            .entries
            .iter()
            .any(|(_, entry)| Arc::as_ptr(&entry.image) == ptr);
        let still_in_fallbacks = self
            .fallback_by_page
            .values()
            .any(|entry| Arc::as_ptr(&entry.image) == ptr);
        if !still_in_entries && !still_in_fallbacks {
            self.pending_drops.push(image);
        }
    }
}

fn push_unique_drop(
    drops: &mut Vec<Arc<RenderImage>>,
    seen: &mut HashSet<usize>,
    image: Arc<RenderImage>,
) {
    let addr = Arc::as_ptr(&image) as usize;
    if seen.insert(addr) {
        drops.push(image);
    }
}
