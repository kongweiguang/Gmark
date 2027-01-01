// @author kongweiguang

//! Bounded raster image decoding, transparency detection, and GPUI `Asset` loaders for
//! `ImagePreviewView`.
//!
//! Dimension and byte budgets are checked before allocating pixel buffers so hostile or
//! huge images cannot trigger unbounded memory growth on the UI or background threads.

mod tiles;

use std::collections::HashMap;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use anyhow::{Context as _, Result, bail};
use gpui::{App, Asset, RenderImage};
use image::{Frame, ImageFormat, ImageReader};
use smallvec::smallvec;

use tiles::{TileBudget, load_direct_bgra_image, load_png_tiles};

/// Maximum edge length of a single decoded preview tile.
pub const IMAGE_PREVIEW_TILE_EDGE: u32 = 4_096;
/// Maximum pixel budget for single-pass generic image decoding (PNG/JPG/GIF/WEBP/BMP).
pub const IMAGE_PREVIEW_MAX_PIXELS: u64 = 32 * 1024 * 1024;
/// Maximum pixel budget for streaming tiled PNG decoding.
pub const IMAGE_PREVIEW_MAX_TILED_PIXELS: u64 = 256 * 1024 * 1024;
pub(super) const IMAGE_PREVIEW_MAX_DECODE_BYTES: u64 = IMAGE_PREVIEW_MAX_PIXELS * 4;
const IMAGE_PREVIEW_MAX_TILE_BAND_BYTES: u64 = 64 * 1024 * 1024;

/// Decoded, tiled raster image metadata ready for viewport-windowed GPUI rendering.
#[derive(Clone)]
pub struct ImagePreviewAsset {
    pub width: u32,
    pub height: u32,
    pub has_transparency: bool,
    pub format_label: Option<&'static str>,
    pub content: ImagePreviewContent,
}

/// Maps a decoded [`ImageFormat`] to its canonical uppercase display label (`PNG`/`JPEG`/`WEBP`/`GIF`/`BMP`/`ICO`).
#[must_use]
pub const fn image_format_label(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png => Some("PNG"),
        ImageFormat::Jpeg => Some("JPEG"),
        ImageFormat::WebP => Some("WEBP"),
        ImageFormat::Gif => Some("GIF"),
        ImageFormat::Bmp => Some("BMP"),
        ImageFormat::Ico => Some("ICO"),
        _ => None,
    }
}

/// Infers a fallback uppercase raster format label from `path` extension before async decode completes.
#[must_use]
pub fn image_format_label_from_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("PNG"),
        "jpg" | "jpeg" => Some("JPEG"),
        "webp" => Some("WEBP"),
        "gif" => Some("GIF"),
        "bmp" => Some("BMP"),
        "ico" => Some("ICO"),
        _ => None,
    }
}

/// Composite GPUI cache key binding a decoded image strictly to `(path, mtime, len, reload_gen, rotation)`.
///
/// Prevents stale cache hits after external file modifications and isolates rotated views cleanly.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageAssetKey {
    pub path: PathBuf,
    pub modified_nanos: Option<u128>,
    pub file_len: Option<u64>,
    pub reload_gen: u64,
    pub rotation_quarters: u8,
}

impl ImageAssetKey {
    /// Captures current disk `(mtime, len)` metadata for `path` alongside `reload_gen` and `rotation_quarters`.
    #[must_use]
    pub fn for_path(path: PathBuf, reload_gen: u64, rotation_quarters: u8) -> Self {
        let metadata = std::fs::metadata(&path).ok();
        let file_len = metadata.as_ref().map(std::fs::Metadata::len);
        let modified_nanos = metadata
            .as_ref()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos());
        Self {
            path,
            modified_nanos,
            file_len,
            reload_gen,
            rotation_quarters: rotation_quarters % 4,
        }
    }
}

#[derive(Default)]
struct ImageAssetRefEntry {
    ref_count: usize,
    inflight_count: usize,
    tile_ids: Vec<u64>,
}

static IMAGE_ASSET_REFS: LazyLock<Mutex<HashMap<ImageAssetKey, ImageAssetRefEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// RAII guard for active view or in-flight async decode references to an [`ImageAssetKey`].
///
/// Ensures closing a tab mid-decode, early returns, or panics always decrement the reference
/// count and purge empty map entries from `IMAGE_ASSET_REFS` without leaking memory.
#[derive(Debug)]
pub struct ImageAssetRefGuard {
    key: ImageAssetKey,
    inflight: bool,
    released: bool,
}

impl ImageAssetRefGuard {
    /// Acquires a view-owned reference guard for `key`.
    #[must_use]
    pub fn acquire_view(key: ImageAssetKey) -> Self {
        acquire_image_asset_key(&key);
        Self {
            key,
            inflight: false,
            released: false,
        }
    }

    /// Acquires an in-flight background decode guard for `key`.
    #[must_use]
    pub fn acquire_inflight(key: ImageAssetKey) -> Self {
        if let Ok(mut guard) = IMAGE_ASSET_REFS.lock() {
            let entry = guard.entry(key.clone()).or_default();
            entry.inflight_count = entry.inflight_count.saturating_add(1);
        }
        Self {
            key,
            inflight: true,
            released: false,
        }
    }

    /// Returns the guarded cache key.
    #[must_use]
    pub const fn key(&self) -> &ImageAssetKey {
        &self.key
    }

    /// Explicitly releases the guard once, returning owned tile IDs when the final view holder drops.
    pub fn release_now(&mut self) -> Option<Vec<u64>> {
        if self.released {
            return None;
        }
        self.released = true;
        if self.inflight {
            release_inflight_image_asset_key(&self.key);
            None
        } else {
            release_image_asset_key(&self.key)
        }
    }
}

impl Drop for ImageAssetRefGuard {
    fn drop(&mut self) {
        let _ = self.release_now();
    }
}

/// Increments the active view reference count for `key`.
pub fn acquire_image_asset_key(key: &ImageAssetKey) {
    if let Ok(mut guard) = IMAGE_ASSET_REFS.lock() {
        let entry = guard.entry(key.clone()).or_default();
        entry.ref_count = entry.ref_count.saturating_add(1);
    }
}

/// Records the tile cache IDs produced for `key` so they are evicted when the final view drops.
pub fn register_image_asset_tiles(key: &ImageAssetKey, tile_ids: &[u64]) {
    if tile_ids.is_empty() {
        return;
    }
    if let Ok(mut guard) = IMAGE_ASSET_REFS.lock()
        && let Some(entry) = guard.get_mut(key)
        && entry.ref_count > 0
        && entry.tile_ids.is_empty()
    {
        entry.tile_ids.extend_from_slice(tile_ids);
    }
}

/// Decrements the view reference count for `key`, returning its owned tile IDs when the final view drops.
///
/// If an async decode guard is still in flight, the map entry remains only until that guard drops
/// so concurrent teardown never leaks an entry or prematurely drops in-flight tracking.
#[must_use]
pub fn release_image_asset_key(key: &ImageAssetKey) -> Option<Vec<u64>> {
    let mut guard = IMAGE_ASSET_REFS.lock().ok()?;
    let entry = guard.get_mut(key)?;
    if entry.ref_count > 1 {
        entry.ref_count -= 1;
        return None;
    }
    entry.ref_count = 0;
    let tile_ids = std::mem::take(&mut entry.tile_ids);
    if entry.inflight_count == 0 {
        guard.remove(key);
    }
    Some(tile_ids)
}

fn release_inflight_image_asset_key(key: &ImageAssetKey) {
    if let Ok(mut guard) = IMAGE_ASSET_REFS.lock()
        && let Some(entry) = guard.get_mut(key)
    {
        entry.inflight_count = entry.inflight_count.saturating_sub(1);
        if entry.ref_count == 0 && entry.inflight_count == 0 {
            guard.remove(key);
        }
    }
}

/// Returns the current active view reference count for `key` (used by lifecycle regression tests).
#[must_use]
pub fn image_asset_ref_count(key: &ImageAssetKey) -> usize {
    IMAGE_ASSET_REFS
        .lock()
        .ok()
        .and_then(|guard| guard.get(key).map(|entry| entry.ref_count))
        .unwrap_or(0)
}

/// Returns the number of active in-flight decode guards holding `key`.
#[must_use]
pub fn image_asset_inflight_count(key: &ImageAssetKey) -> usize {
    IMAGE_ASSET_REFS
        .lock()
        .ok()
        .and_then(|guard| guard.get(key).map(|entry| entry.inflight_count))
        .unwrap_or(0)
}

/// Returns whether `IMAGE_ASSET_REFS` currently retains a tracking entry for `key`.
#[must_use]
pub fn image_asset_entry_exists(key: &ImageAssetKey) -> bool {
    IMAGE_ASSET_REFS
        .lock()
        .ok()
        .is_some_and(|guard| guard.contains_key(key))
}

impl ImagePreviewAsset {
    /// Returns every stable tile cache ID owned by this asset for explicit cache eviction.
    #[must_use]
    pub fn tile_source_ids(&self) -> Vec<u64> {
        match &self.content {
            ImagePreviewContent::Direct(_) => Vec::new(),
            ImagePreviewContent::Tiled(rows) => rows
                .iter()
                .flat_map(|row| row.tiles.iter())
                .map(|tile| tile.source.id)
                .collect(),
        }
    }

    /// Returns the direct BGRA [`RenderImage`] when this asset bypassed PNG tiling.
    #[must_use]
    pub fn direct_image(&self) -> Option<Arc<RenderImage>> {
        match &self.content {
            ImagePreviewContent::Direct(image) => Some(Arc::clone(image)),
            ImagePreviewContent::Tiled(_) => None,
        }
    }
}

/// Backing storage for an [`ImagePreviewAsset`].
#[derive(Clone)]
pub enum ImagePreviewContent {
    /// Direct BGRA `RenderImage` uploaded to GPUI without a redundant PNG encode/decode round-trip.
    Direct(Arc<RenderImage>),
    /// Lazily decoded PNG tile strips for oversized (> 32MP or > 4096px side) streaming PNGs.
    Tiled(Arc<[ImagePreviewTileRow]>),
}

/// One horizontal strip of preview tiles sharing a uniform height.
#[derive(Clone)]
pub struct ImagePreviewTileRow {
    pub height: u32,
    pub tiles: Arc<[ImagePreviewTile]>,
}

/// One compressed PNG preview tile decoded lazily by GPUI only when near the viewport.
#[derive(Clone)]
pub struct ImagePreviewTile {
    pub width: u32,
    pub source: ImagePreviewTileSource,
}

/// Hashable GPUI asset key carrying compressed tile bytes and a process-unique ID.
#[derive(Clone)]
pub struct ImagePreviewTileSource {
    pub id: u64,
    pub png: Arc<[u8]>,
}

impl Hash for ImagePreviewTileSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl ImagePreviewTileSource {
    /// Recreates only the cache identity for explicit GPUI asset removal.
    #[must_use]
    pub fn cache_key(id: u64) -> Self {
        Self {
            id,
            png: Arc::new([]),
        }
    }
}

/// GPUI background asset loader for top-level local image files.
pub enum ImagePreviewAssetLoader {}

/// GPUI background asset loader for individual tiled PNG strips.
pub enum ImagePreviewTileLoader {}

impl Asset for ImagePreviewAssetLoader {
    type Source = ImageAssetKey;
    type Output = std::result::Result<Arc<ImagePreviewAsset>, Arc<anyhow::Error>>;

    // reason: GPUI's Asset trait requires returning impl Future; remove when: the trait accepts async fn or this lint no longer fires.
    #[allow(clippy::manual_async_fn)]
    fn load(
        source: Self::Source,
        _cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let inflight_guard = ImageAssetRefGuard::acquire_inflight(source.clone());
        async move {
            let _guard = inflight_guard;
            load_image_preview_asset_with_rotation(&source.path, source.rotation_quarters)
                .map(Arc::new)
                .map_err(Arc::new)
        }
    }
}

impl Asset for ImagePreviewTileLoader {
    type Source = ImagePreviewTileSource;
    type Output = std::result::Result<Arc<RenderImage>, Arc<anyhow::Error>>;

    // reason: GPUI's Asset trait requires returning impl Future; remove when: the trait accepts async fn or this lint no longer fires.
    #[allow(clippy::manual_async_fn)]
    fn load(
        source: Self::Source,
        _cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let result = (|| -> Result<Arc<RenderImage>> {
                let mut image = image::load_from_memory_with_format(&source.png, ImageFormat::Png)
                    .context("failed to decode image preview tile")?
                    .into_rgba8();
                for pixel in image.as_flat_samples_mut().samples.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                Ok(Arc::new(RenderImage::new(smallvec![Frame::new(image)])))
            })();
            result.map_err(Arc::new)
        }
    }
}

/// Decodes a supported local raster image (PNG/JPG/JPEG/GIF/WEBP/BMP/ICO) within strict pixel
/// and memory budgets, applying EXIF orientation and recording whether any pixel has `alpha < 255`.
pub fn load_image_preview_asset(path: &Path) -> Result<ImagePreviewAsset> {
    load_image_preview_asset_with_rotation(path, 0)
}

/// Decodes a supported local raster image with EXIF orientation plus `rotation_quarters * 90°` CW rotation.
pub fn load_image_preview_asset_with_rotation(
    path: &Path,
    rotation_quarters: u8,
) -> Result<ImagePreviewAsset> {
    let reader = ImageReader::open(path)
        .with_context(|| format!("failed to open image '{}'", path.display()))?
        .with_guessed_format()
        .with_context(|| format!("failed to detect image format for '{}'", path.display()))?;
    let format = reader.format();
    if !matches!(
        format,
        Some(
            ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::Gif
                | ImageFormat::WebP
                | ImageFormat::Bmp
                | ImageFormat::Ico
        )
    ) {
        bail!("unsupported raster image format for '{}'", path.display());
    }
    let (width, height) = reader
        .into_dimensions()
        .with_context(|| format!("failed to read image dimensions for '{}'", path.display()))?;
    if width == 0 || height == 0 {
        bail!("image dimensions must be non-zero");
    }
    let rotation_quarters = rotation_quarters % 4;
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .context("image dimensions overflowed the preview limit")?;
    let use_streaming_tiles = format == Some(ImageFormat::Png)
        && rotation_quarters == 0
        && (pixels > IMAGE_PREVIEW_MAX_PIXELS
            || width > IMAGE_PREVIEW_TILE_EDGE
            || height > IMAGE_PREVIEW_TILE_EDGE);
    let (content, has_transparency, final_width, final_height) = if use_streaming_tiles {
        let mut tile_budget = TileBudget::default();
        validate_image_preview_tiled_dimensions(width, height)?;
        let (rows, has_transparency, final_width, final_height) =
            load_png_tiles(path, width, height, &mut tile_budget)?;
        (
            ImagePreviewContent::Tiled(rows.into()),
            has_transparency,
            final_width,
            final_height,
        )
    } else {
        validate_image_preview_dimensions(width, height)?;
        let (image, has_transparency, final_width, final_height) =
            load_direct_bgra_image(path, width, height, rotation_quarters)?;
        (
            ImagePreviewContent::Direct(image),
            has_transparency,
            final_width,
            final_height,
        )
    };
    Ok(ImagePreviewAsset {
        width: final_width,
        height: final_height,
        has_transparency,
        format_label: format.and_then(image_format_label),
        content,
    })
}

/// Rotates a BGRA GPUI [`RenderImage`] 90 degrees clockwise directly in memory.
///
/// Copies 4-byte pixels in cache-friendly blocks without re-reading disk or re-encoding PNG.
#[must_use]
pub fn rotate_bgra_image_90_cw(src: &RenderImage) -> Option<(Arc<RenderImage>, u32, u32)> {
    let raw = src.as_bytes(0)?;
    let size = src.size(0);
    let src_w = u32::try_from(size.width.0).ok()?;
    let src_h = u32::try_from(size.height.0).ok()?;
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let pixel_count = usize::try_from(u64::from(src_w).checked_mul(u64::from(src_h))?).ok()?;
    let byte_len = pixel_count.checked_mul(4)?;
    if raw.len() < byte_len {
        return None;
    }

    let (dst_w, dst_h) = (src_h, src_w);
    let (sw, sh, dw) = (src_w as usize, src_h as usize, dst_w as usize);
    let src_px = raw[..byte_len].as_chunks::<4>().0;
    let mut dst_bytes = vec![0_u8; byte_len];
    let dst_px = dst_bytes.as_chunks_mut::<4>().0;

    const BLOCK: usize = 32;
    let mut by = 0_usize;
    while by < sh {
        let y_end = (by + BLOCK).min(sh);
        let mut bx = 0_usize;
        while bx < sw {
            let x_end = (bx + BLOCK).min(sw);
            for y in by..y_end {
                let dst_x = sh - 1 - y;
                let src_row = y * sw;
                for x in bx..x_end {
                    dst_px[x * dw + dst_x] = src_px[src_row + x];
                }
            }
            bx += BLOCK;
        }
        by += BLOCK;
    }

    let image = image::RgbaImage::from_raw(dst_w, dst_h, dst_bytes)?;
    Some((
        Arc::new(RenderImage::new(smallvec![Frame::new(image)])),
        dst_w,
        dst_h,
    ))
}

/// Rotates a direct BGRA [`ImagePreviewAsset`] 90 degrees clockwise in memory.
#[must_use]
pub fn rotate_preview_asset_clockwise(asset: &ImagePreviewAsset) -> Option<ImagePreviewAsset> {
    let ImagePreviewContent::Direct(image) = &asset.content else {
        return None;
    };
    let (rotated, width, height) = rotate_bgra_image_90_cw(image)?;
    Some(ImagePreviewAsset {
        width,
        height,
        has_transparency: asset.has_transparency,
        format_label: asset.format_label,
        content: ImagePreviewContent::Direct(rotated),
    })
}

/// Validates dimensions against the generic single-pass decode budget.
pub fn validate_image_preview_dimensions(width: u32, height: u32) -> Result<()> {
    validate_image_pixel_count(width, height, IMAGE_PREVIEW_MAX_PIXELS)
}

/// Validates dimensions against the streaming tiled PNG decode budget.
pub fn validate_image_preview_tiled_dimensions(width: u32, height: u32) -> Result<()> {
    validate_image_pixel_count(width, height, IMAGE_PREVIEW_MAX_TILED_PIXELS)
}

fn validate_image_pixel_count(width: u32, height: u32, limit: u64) -> Result<()> {
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .context("image dimensions overflowed the preview limit")?;
    if pixels > limit {
        bail!("image contains {pixels} pixels, exceeding the preview limit of {limit}");
    }
    Ok(())
}

/// Computes a bounded streaming band height so wide PNG rows never blow the temporary buffer cap.
#[must_use]
pub fn bounded_tile_band_height(width: u32, height: u32) -> u32 {
    let bytes_per_row = u64::from(width).saturating_mul(4).max(1);
    let max_height = (IMAGE_PREVIEW_MAX_TILE_BAND_BYTES / bytes_per_row)
        .clamp(1, u64::from(IMAGE_PREVIEW_TILE_EDGE));
    height.min(max_height as u32)
}

/// Computes the visible tile-row range plus top/bottom spacer heights for viewport virtualization.
#[must_use]
pub fn visible_tile_row_window(
    rows: &[ImagePreviewTileRow],
    scale: f32,
    scroll_y: f32,
    viewport_height: f32,
) -> (Range<usize>, f32, f32) {
    let overdraw = viewport_height.max(1.0);
    let visible_start = (scroll_y - overdraw).max(0.0);
    let visible_end = scroll_y + viewport_height.max(1.0) + overdraw;
    let mut cursor = 0.0;
    let mut start = 0usize;
    while start < rows.len() {
        let next = cursor + rows[start].height as f32 * scale;
        if next >= visible_start {
            break;
        }
        cursor = next;
        start += 1;
    }
    let top_spacer = cursor;
    let mut end = start;
    while end < rows.len() && cursor <= visible_end {
        cursor += rows[end].height as f32 * scale;
        end += 1;
    }
    let total_height = rows
        .iter()
        .map(|row| row.height as f32 * scale)
        .sum::<f32>();
    (start..end, top_spacer, (total_height - cursor).max(0.0))
}
