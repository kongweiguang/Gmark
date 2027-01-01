// @author kongweiguang

//! Bounded VRAM-safe tile, thumbnail, and page-text cache for the native PDF reader.
//!
//! Converts PDFium BGRA buffers directly into GPUI `Arc<RenderImage>`, tracks up to 3
//! stale fallback zoom scales for flicker-free zooming, and queues every evicted GPU
//! texture in `pending_drops` so `canvas.rs` drops it from `sprite_atlas`.

use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::Arc;

use gpui::RenderImage;
use lru::LruCache;
use smallvec::smallvec;

use super::layout::{LayoutRect, PdfLayout};
use crate::engine::text::PageText;
use crate::engine::{
    PageSize, PdfBitmap, PdfWanted, TILE_EDGE, TileKey, WHOLE_PAGE_RENDER_MAX_PIXELS, page_pixels,
};

/// Strict hard VRAM ceiling for resident rendered PDF tiles (128 MiB).
///
/// Continuous 4K pinch-zoom can accumulate multiple stale fallback scales rapidly;
/// enforcing this ceiling across both active and stale scales prevents GPU OOM.
pub const HARD_TILE_CACHE_BYTES: usize = 128 * 1024 * 1024;
const MAX_STALE_SCALES: usize = 3;
const THUMBNAIL_CACHE_CAP: usize = 256;
const TEXT_CACHE_CAP: usize = 64;
const MIN_CACHE_SLACK_BYTES: usize = 8 * 1024 * 1024;
const MAX_CACHE_SLACK_BYTES: usize = 48 * 1024 * 1024;
const BYTES_PER_PIXEL: usize = 4;

/// Cached GPU-uploadable tile image alongside its physical pixel dimensions and byte weight.
#[derive(Clone)]
pub struct CachedTile {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

/// Converts a PDFium BGRA [`PdfBitmap`] into a GPUI [`RenderImage`] without copying pixels.
#[must_use]
pub fn bitmap_to_render_image(bitmap: PdfBitmap) -> Option<Arc<RenderImage>> {
    if bitmap.width == 0 || bitmap.height == 0 {
        return None;
    }
    let img = image::RgbaImage::from_raw(bitmap.width, bitmap.height, bitmap.bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(
        img
    )])))
}

/// Computes the physical pixel tile keys covering the visible portion of `page` at `scale`.
// reason: pure geometry helper receives explicit viewport coordinates without coupling to PdfViewerView; remove when: viewport rect struct is shared.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn visible_tile_keys_for_page(
    page: u32,
    size: PageSize,
    scale: u32,
    rect: LayoutRect,
    scroll_x: f32,
    scroll_y: f64,
    viewport_w: f32,
    viewport_h: f32,
    device_scale: f32,
) -> Vec<TileKey> {
    let (page_w, page_h) = page_pixels(size, scale);
    if page_w == 0 || page_h == 0 {
        return Vec::new();
    }
    if u64::from(page_w).saturating_mul(u64::from(page_h)) <= WHOLE_PAGE_RENDER_MAX_PIXELS {
        return vec![TileKey::new(page, scale, 0, 0)];
    }

    let dpr = if device_scale.is_finite() && device_scale > 0.25 {
        device_scale
    } else {
        1.0
    };
    let edge = TILE_EDGE.max(64);
    let vx0 = (scroll_x - rect.x).max(0.0);
    let vx1 = (scroll_x + viewport_w - rect.x).clamp(0.0, rect.width);
    let vy0 = ((scroll_y - rect.y).max(0.0)) as f32;
    let vy1 =
        ((scroll_y + f64::from(viewport_h) - rect.y).clamp(0.0, f64::from(rect.height))) as f32;
    if vx1 <= vx0 || vy1 <= vy0 {
        return Vec::new();
    }

    let col_start = (((vx0 * dpr).floor().max(0.0) as u32).min(page_w)) / edge;
    let col_end = (((vx1 * dpr).ceil().max(0.0) as u32).min(page_w)).saturating_sub(1) / edge;
    let row_start = (((vy0 * dpr).floor().max(0.0) as u32).min(page_h)) / edge;
    let row_end = (((vy1 * dpr).ceil().max(0.0) as u32).min(page_h)).saturating_sub(1) / edge;

    let mut keys = Vec::new();
    for row in row_start..=row_end {
        let y = row.saturating_mul(edge);
        if y >= page_h {
            break;
        }
        for col in col_start..=col_end {
            let x = col.saturating_mul(edge);
            if x >= page_w {
                break;
            }
            keys.push(TileKey::new(page, scale, x, y));
        }
    }
    keys
}

/// Returns all tile keys covering an entire page at `scale` (used for fallback scale painting).
#[must_use]
pub fn all_tile_keys_for_page(page: u32, size: PageSize, scale: u32) -> Vec<TileKey> {
    let (page_w, page_h) = page_pixels(size, scale);
    if page_w == 0 || page_h == 0 {
        return Vec::new();
    }
    if u64::from(page_w).saturating_mul(u64::from(page_h)) <= WHOLE_PAGE_RENDER_MAX_PIXELS {
        return vec![TileKey::new(page, scale, 0, 0)];
    }
    let edge = TILE_EDGE.max(64);
    let mut keys = Vec::new();
    let mut y = 0_u32;
    while y < page_h {
        let mut x = 0_u32;
        while x < page_w {
            keys.push(TileKey::new(page, scale, x, y));
            x = x.saturating_add(edge);
        }
        y = y.saturating_add(edge);
    }
    keys
}

/// Manages rendered PDF tiles, thumbnails, extracted page text, stale fallback scales,
/// and GPU texture drop queues.
pub struct PdfTileCache {
    tiles: LruCache<TileKey, CachedTile>,
    tile_bytes: usize,
    hard_cap_bytes: usize,
    thumbnails: LruCache<u32, Arc<RenderImage>>,
    texts: LruCache<u32, Arc<PageText>>,
    stale_scales: Vec<u32>,
    active_scale: u32,
    pending_drops: Vec<Arc<RenderImage>>,
    last_wanted: Option<PdfWanted>,
}

impl Default for PdfTileCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfTileCache {
    /// Creates an empty tile cache with bounded thumbnail/text caches and default hard VRAM cap.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hard_cap(HARD_TILE_CACHE_BYTES)
    }

    /// Creates an empty tile cache enforcing the given strict resident tile byte ceiling.
    #[must_use]
    pub fn with_hard_cap(hard_cap_bytes: usize) -> Self {
        Self {
            tiles: LruCache::unbounded(),
            tile_bytes: 0,
            hard_cap_bytes: hard_cap_bytes.max(1),
            thumbnails: LruCache::new(
                NonZeroUsize::new(THUMBNAIL_CACHE_CAP).unwrap_or(NonZeroUsize::MIN),
            ),
            texts: LruCache::new(NonZeroUsize::new(TEXT_CACHE_CAP).unwrap_or(NonZeroUsize::MIN)),
            stale_scales: Vec::new(),
            active_scale: 0,
            pending_drops: Vec::new(),
            last_wanted: None,
        }
    }

    /// Returns the strict hard resident byte ceiling for cached tiles.
    #[must_use]
    pub const fn hard_cap_bytes(&self) -> usize {
        self.hard_cap_bytes
    }

    /// Clears all cached textures and texts, queuing every GPU image into `pending_drops`.
    pub fn clear(&mut self) {
        while let Some((_, tile)) = self.tiles.pop_lru() {
            self.pending_drops.push(tile.image);
        }
        self.tile_bytes = 0;
        while let Some((_, thumb)) = self.thumbnails.pop_lru() {
            self.pending_drops.push(thumb);
        }
        self.texts.clear();
        self.stale_scales.clear();
        self.active_scale = 0;
        self.last_wanted = None;
    }

    /// Drains all evicted `Arc<RenderImage>` handles for `window.drop_image`.
    pub fn take_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_drops)
    }
    #[must_use]
    pub fn pending_drop_count(&self) -> usize {
        self.pending_drops.len()
    }
    #[must_use]
    pub const fn tile_bytes(&self) -> usize {
        self.tile_bytes
    }
    #[must_use]
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }
    #[must_use]
    pub fn stale_scales(&self) -> &[u32] {
        &self.stale_scales
    }
    #[must_use]
    pub const fn active_scale(&self) -> u32 {
        self.active_scale
    }
    #[must_use]
    pub fn peek_tile(&self, key: &TileKey) -> Option<&CachedTile> {
        self.tiles.peek(key)
    }
    pub fn get_tile(&mut self, key: &TileKey) -> Option<&CachedTile> {
        self.tiles.get(key)
    }
    #[must_use]
    pub fn peek_thumbnail(&self, page: u32) -> Option<&Arc<RenderImage>> {
        self.thumbnails.peek(&page)
    }
    #[must_use]
    pub fn peek_text(&self, page: u32) -> Option<&Arc<PageText>> {
        self.texts.peek(&page)
    }
    pub fn reset_wanted(&mut self) {
        self.last_wanted = None;
    }

    /// Switches active render scale, retaining up to 3 previous scales as flicker-free fallbacks.
    pub fn set_active_scale(&mut self, scale: u32) {
        if scale == 0 || scale == self.active_scale {
            return;
        }
        let previous = self.active_scale;
        self.active_scale = scale;
        self.stale_scales.retain(|&s| s != scale);
        if previous != 0 {
            self.stale_scales.retain(|&s| s != previous);
            self.stale_scales.insert(0, previous);
            while self.stale_scales.len() > MAX_STALE_SCALES {
                if let Some(dropped_scale) = self.stale_scales.pop() {
                    self.drop_scale_tiles(dropped_scale);
                }
            }
        }
    }

    /// Inserts a newly rendered tile bitmap into the LRU cache, queuing any replaced image for drop.
    pub fn insert_tile(&mut self, key: TileKey, bitmap: PdfBitmap) -> bool {
        let (width, height) = (bitmap.width, bitmap.height);
        let Some(image) = bitmap_to_render_image(bitmap) else {
            return false;
        };
        let bytes = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(BYTES_PER_PIXEL);
        if let Some(prev) = self.tiles.put(
            key,
            CachedTile {
                image,
                width,
                height,
                bytes,
            },
        ) {
            self.tile_bytes = self.tile_bytes.saturating_sub(prev.bytes);
            self.pending_drops.push(prev.image);
        }
        self.tile_bytes = self.tile_bytes.saturating_add(bytes);
        if self.tile_bytes > self.hard_cap_bytes {
            self.enforce_hard_cap(Some(key));
        }
        true
    }

    /// Inserts a page thumbnail bitmap, queuing any evicted thumbnail for GPU drop.
    pub fn insert_thumbnail(&mut self, page: u32, bitmap: PdfBitmap) -> bool {
        let Some(image) = bitmap_to_render_image(bitmap) else {
            return false;
        };
        if let Some((_, evicted)) = self.thumbnails.push(page, image) {
            self.pending_drops.push(evicted);
        }
        true
    }

    /// Inserts extracted page text into the bounded text LRU cache.
    pub fn insert_text(&mut self, page: u32, text: Arc<PageText>) {
        self.texts.put(page, text);
    }

    /// Returns `true` when every tile in `keys` is already cached.
    #[must_use]
    pub fn are_tiles_complete(&self, keys: &[TileKey]) -> bool {
        !keys.is_empty() && keys.iter().all(|key| self.tiles.contains(key))
    }

    /// Drops stale-scale tiles once every visible page at `active_scale` has completed rendering.
    pub fn clear_stale_scales_when_complete(&mut self, all_visible_complete: bool) {
        if !all_visible_complete || self.stale_scales.is_empty() {
            return;
        }
        for scale in std::mem::take(&mut self.stale_scales) {
            self.drop_scale_tiles(scale);
        }
    }

    /// Enforces dynamic byte budget clamped by `hard_cap_bytes`.
    ///
    /// Soft eviction drops unprotected non-stale tiles first to preserve flicker-free zoom;
    /// if resident bytes still exceed `hard_cap_bytes`, stale fallback scales are evicted
    /// oldest-first followed by remaining LRU tiles so continuous 4K pinch-zoom never OOMs.
    pub fn enforce_budget(&mut self, needed_bytes: usize, protected: &HashSet<TileKey>) {
        let fallback_bytes = self.stale_scales_bytes();
        let slack = (needed_bytes / 2).clamp(MIN_CACHE_SLACK_BYTES, MAX_CACHE_SLACK_BYTES);
        let budget = needed_bytes
            .saturating_add(fallback_bytes)
            .saturating_add(slack)
            .min(self.hard_cap_bytes);
        self.evict_over_budget(budget, protected);
        if self.tile_bytes > self.hard_cap_bytes {
            self.enforce_hard_cap_with_protected(protected, None);
        }
    }

    /// Evicts oldest non-protected tiles until `tile_bytes <= budget_bytes`.
    pub fn evict_over_budget(&mut self, budget_bytes: usize, protected: &HashSet<TileKey>) {
        if self.tile_bytes <= budget_bytes {
            return;
        }
        let mut to_evict = Vec::new();
        let mut projected = self.tile_bytes;
        for (key, tile) in self.tiles.iter().rev() {
            if projected <= budget_bytes {
                break;
            }
            if protected.contains(key) || self.stale_scales.contains(&key.scale) {
                continue;
            }
            projected = projected.saturating_sub(tile.bytes);
            to_evict.push(*key);
        }
        for key in to_evict {
            if let Some(tile) = self.tiles.pop(&key) {
                self.tile_bytes = self.tile_bytes.saturating_sub(tile.bytes);
                self.pending_drops.push(tile.image);
            }
        }
    }

    /// Builds a deduplicated [`PdfWanted`] prioritized by viewport center -> visible texts ->
    /// scroll-directional prefetch (1.0 screen ahead, 0.5 screen behind) -> thumbnails.
    pub fn build_wanted(
        &mut self,
        layout: &PdfLayout,
        scale: u32,
        device_scale: f32,
        scroll_dir_down: bool,
    ) -> Option<PdfWanted> {
        let (vw, vh) = layout.viewport_size();
        if layout.page_count() == 0 || vw <= 1.0 || vh <= 1.0 {
            return None;
        }
        self.set_active_scale(scale);
        let (sx, sy) = (layout.scroll_x(), layout.scroll_y());
        let visible = layout.visible_pages(sy, vh);
        let center_y = sy + f64::from(vh) * 0.5;

        let mut visible_pages: Vec<u32> = visible.clone().collect();
        visible_pages.sort_by(|&a, &b| {
            page_center_distance(layout, a, center_y)
                .total_cmp(&page_center_distance(layout, b, center_y))
        });

        let (mut wanted_tiles, mut wanted_texts, mut wanted_thumbnails) =
            (Vec::new(), Vec::new(), Vec::new());
        let (mut seen_tiles, mut protected) = (HashSet::new(), HashSet::new());
        let mut needed_bytes = 0_usize;
        let mut all_visible_complete = !visible_pages.is_empty();

        for &page in &visible_pages {
            let (Some(&size), Some(rect)) =
                (layout.pages().get(page as usize), layout.page_rect(page))
            else {
                continue;
            };
            let keys =
                visible_tile_keys_for_page(page, size, scale, rect, sx, sy, vw, vh, device_scale);
            if !self.are_tiles_complete(&keys) {
                all_visible_complete = false;
            }
            for key in keys {
                protected.insert(key);
                needed_bytes = needed_bytes.saturating_add(estimate_tile_bytes(size, scale, key));
                if !self.tiles.contains(&key) && seen_tiles.insert(key) {
                    wanted_tiles.push(key);
                } else {
                    let _ = self.tiles.get(&key);
                }
            }
            if !self.texts.contains(&page) {
                wanted_texts.push(page);
            }
            if !self.thumbnails.contains(&page) {
                wanted_thumbnails.push(page);
            }
        }
        self.clear_stale_scales_when_complete(all_visible_complete);

        let (ahead, behind) = (f64::from(vh), f64::from(vh) * 0.5);
        let (pref_top, pref_bottom) = if scroll_dir_down {
            ((sy - behind).max(0.0), sy + f64::from(vh) + ahead)
        } else {
            ((sy - ahead).max(0.0), sy + f64::from(vh) + behind)
        };
        let pref_h = (pref_bottom - pref_top).max(1.0) as f32;
        for page in layout.visible_pages(pref_top, pref_h) {
            if visible.contains(&page) {
                continue;
            }
            let (Some(&size), Some(rect)) =
                (layout.pages().get(page as usize), layout.page_rect(page))
            else {
                continue;
            };
            for key in visible_tile_keys_for_page(
                page,
                size,
                scale,
                rect,
                sx,
                pref_top,
                vw,
                pref_h,
                device_scale,
            ) {
                protected.insert(key);
                needed_bytes = needed_bytes.saturating_add(estimate_tile_bytes(size, scale, key));
                if !self.tiles.contains(&key) && seen_tiles.insert(key) {
                    wanted_tiles.push(key);
                }
            }
            if !self.thumbnails.contains(&page) {
                wanted_thumbnails.push(page);
            }
        }

        self.enforce_budget(needed_bytes, &protected);
        let wanted = PdfWanted {
            tiles: wanted_tiles,
            texts: wanted_texts,
            thumbnails: wanted_thumbnails,
        };
        if self.last_wanted.as_ref() == Some(&wanted) {
            return None;
        }
        self.last_wanted = Some(wanted.clone());
        Some(wanted)
    }

    fn stale_scales_bytes(&self) -> usize {
        if self.stale_scales.is_empty() {
            return 0;
        }
        self.tiles
            .iter()
            .filter(|(k, _)| self.stale_scales.contains(&k.scale))
            .map(|(_, t)| t.bytes)
            .sum()
    }

    fn drop_scale_tiles(&mut self, scale: u32) {
        let keys: Vec<TileKey> = self
            .tiles
            .iter()
            .filter(|(k, _)| k.scale == scale)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            if let Some(tile) = self.tiles.pop(&key) {
                self.tile_bytes = self.tile_bytes.saturating_sub(tile.bytes);
                self.pending_drops.push(tile.image);
            }
        }
    }

    /// Evicts oldest stale scales, then oldest LRU tiles until `tile_bytes <= hard_cap_bytes`.
    fn enforce_hard_cap(&mut self, keep_key: Option<TileKey>) {
        let empty = HashSet::new();
        self.enforce_hard_cap_with_protected(&empty, keep_key);
    }

    /// Strictly caps resident tile bytes by dropping oldest stale scales first,
    /// then unprotected LRU tiles, and finally protected LRU tiles except `keep_key`.
    fn enforce_hard_cap_with_protected(
        &mut self,
        protected: &HashSet<TileKey>,
        keep_key: Option<TileKey>,
    ) {
        // `stale_scales` stores most-recent at index 0 and oldest at the back.
        while self.tile_bytes > self.hard_cap_bytes {
            let Some(oldest_scale) = self.stale_scales.pop() else {
                break;
            };
            self.drop_scale_tiles(oldest_scale);
        }

        if self.tile_bytes > self.hard_cap_bytes {
            let mut to_evict = Vec::new();
            let mut projected = self.tile_bytes;
            for (key, tile) in self.tiles.iter().rev() {
                if projected <= self.hard_cap_bytes {
                    break;
                }
                if protected.contains(key) || keep_key == Some(*key) {
                    continue;
                }
                projected = projected.saturating_sub(tile.bytes);
                to_evict.push(*key);
            }
            for key in to_evict {
                if let Some(tile) = self.tiles.pop(&key) {
                    self.tile_bytes = self.tile_bytes.saturating_sub(tile.bytes);
                    self.pending_drops.push(tile.image);
                }
            }
        }

        if self.tile_bytes > self.hard_cap_bytes {
            let mut to_evict = Vec::new();
            let mut projected = self.tile_bytes;
            for (key, tile) in self.tiles.iter().rev() {
                if projected <= self.hard_cap_bytes {
                    break;
                }
                if keep_key == Some(*key) {
                    continue;
                }
                projected = projected.saturating_sub(tile.bytes);
                to_evict.push(*key);
            }
            for key in to_evict {
                if let Some(tile) = self.tiles.pop(&key) {
                    self.tile_bytes = self.tile_bytes.saturating_sub(tile.bytes);
                    self.pending_drops.push(tile.image);
                }
            }
        }
    }
}

fn page_center_distance(layout: &PdfLayout, page: u32, center_y: f64) -> f64 {
    layout.page_rect(page).map_or(f64::INFINITY, |r| {
        ((r.y + f64::from(r.height) * 0.5) - center_y).abs()
    })
}

fn estimate_tile_bytes(size: PageSize, scale: u32, key: TileKey) -> usize {
    let (pw, ph) = page_pixels(size, scale);
    let (tw, th) = if u64::from(pw).saturating_mul(u64::from(ph)) <= WHOLE_PAGE_RENDER_MAX_PIXELS {
        (pw, ph)
    } else {
        let edge = TILE_EDGE.max(64);
        (
            edge.min(pw.saturating_sub(key.x)),
            edge.min(ph.saturating_sub(key.y)),
        )
    };
    (tw as usize)
        .saturating_mul(th as usize)
        .saturating_mul(BYTES_PER_PIXEL)
}
