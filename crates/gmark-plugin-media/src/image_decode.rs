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

use tiles::{TileBudget, load_generic_tiles, load_png_tiles};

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
    tile_ids: Vec<u64>,
}

static IMAGE_ASSET_REFS: LazyLock<Mutex<HashMap<ImageAssetKey, ImageAssetRefEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Increments the active view reference count for `key`.
pub fn acquire_image_asset_key(key: &ImageAssetKey) {
    if let Ok(mut guard) = IMAGE_ASSET_REFS.lock() {
        let entry = guard.entry(key.clone()).or_default();
        entry.ref_count = entry.ref_count.saturating_add(1);
    }
}

/// Records the tile cache IDs produced for `key` so they are evicted when the final reference drops.
pub fn register_image_asset_tiles(key: &ImageAssetKey, tile_ids: &[u64]) {
    if let Ok(mut guard) = IMAGE_ASSET_REFS.lock()
        && let Some(entry) = guard.get_mut(key)
        && entry.tile_ids.is_empty()
    {
        entry.tile_ids.extend_from_slice(tile_ids);
    }
}

/// Decrements the reference count for `key`, returning its owned tile IDs when the final holder drops.
#[must_use]
pub fn release_image_asset_key(key: &ImageAssetKey) -> Option<Vec<u64>> {
    let mut guard = IMAGE_ASSET_REFS.lock().ok()?;
    let entry = guard.get_mut(key)?;
    if entry.ref_count > 1 {
        entry.ref_count -= 1;
        return None;
    }
    guard.remove(key).map(|removed| removed.tile_ids)
}

/// Returns the current active reference count for `key` (used by lifecycle regression tests).
#[must_use]
pub fn image_asset_ref_count(key: &ImageAssetKey) -> usize {
    IMAGE_ASSET_REFS
        .lock()
        .ok()
        .and_then(|guard| guard.get(key).map(|entry| entry.ref_count))
        .unwrap_or(0)
}

impl ImagePreviewAsset {
    /// Returns every stable tile cache ID owned by this asset for explicit cache eviction.
    #[must_use]
    pub fn tile_source_ids(&self) -> Vec<u64> {
        match &self.content {
            ImagePreviewContent::Tiled(rows) => rows
                .iter()
                .flat_map(|row| row.tiles.iter())
                .map(|tile| tile.source.id)
                .collect(),
        }
    }
}

/// Backing storage for an [`ImagePreviewAsset`].
#[derive(Clone)]
pub enum ImagePreviewContent {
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

    // reason: GPUI 的 Asset trait 固定要求返回 impl Future；remove when: trait 接受 async fn 或该 lint 不再触发。
    #[allow(clippy::manual_async_fn)]
    fn load(
        source: Self::Source,
        _cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            load_image_preview_asset_with_rotation(&source.path, source.rotation_quarters)
                .map(Arc::new)
                .map_err(Arc::new)
        }
    }
}

impl Asset for ImagePreviewTileLoader {
    type Source = ImagePreviewTileSource;
    type Output = std::result::Result<Arc<RenderImage>, Arc<anyhow::Error>>;

    // reason: GPUI 的 Asset trait 固定要求返回 impl Future；remove when: trait 接受 async fn 或该 lint 不再触发。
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
    let mut tile_budget = TileBudget::default();
    let (rows, has_transparency, final_width, final_height) =
        if format == Some(ImageFormat::Png) && rotation_quarters == 0 {
            validate_image_preview_tiled_dimensions(width, height)?;
            let (rows, has_transparency) = load_png_tiles(path, width, height, &mut tile_budget)?;
            (rows, has_transparency, width, height)
        } else {
            validate_image_preview_dimensions(width, height)?;
            load_generic_tiles(path, width, height, rotation_quarters, &mut tile_budget)?
        };
    Ok(ImagePreviewAsset {
        width: final_width,
        height: final_height,
        has_transparency,
        format_label: format.and_then(image_format_label),
        content: ImagePreviewContent::Tiled(rows.into()),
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
