// @author kongweiguang

//! Restricted SVG parsing, bounded rasterization, transparency detection, and `(path, revision)` caching.
//!
//! External `<image href="...">` filesystem/network loads and nested SVG data URIs are explicitly
//! rejected so rendering untrusted SVG files stays side-effect free and strictly bounded.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use anyhow::{Context as _, Result, bail};
use gpui::RenderImage;
use image::Frame;
use smallvec::smallvec;

/// Maximum resident SVG byte budget accepted by `SvgPreviewView` (16 MiB).
pub const MAX_SVG_SOURCE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum byte length for an inline `data:` raster image embedded inside an SVG.
pub const MAX_EMBEDDED_RASTER_BYTES: usize = 8 * 1024 * 1024;
/// Maximum width or height for an inline `data:` raster image embedded inside an SVG.
pub const MAX_EMBEDDED_RASTER_SIDE: u32 = 4_096;
/// Maximum total pixels for an inline `data:` raster image embedded inside an SVG.
pub const MAX_EMBEDDED_RASTER_PIXELS: u64 = 4 * 1024 * 1024;
/// Maximum raster edge for rendered SVG preview bitmaps.
pub const SVG_PREVIEW_MAX_EDGE: u32 = 8_192;
/// Maximum total pixels for rendered SVG preview bitmaps.
pub const SVG_PREVIEW_MAX_PIXELS: u64 = 32 * 1024 * 1024;
const SVG_PREVIEW_QUALITY_SCALE: f32 = 2.0;

const RESOURCE_VIOLATION_NONE: u8 = 0;
const RESOURCE_VIOLATION_EXTERNAL: u8 = 1;
const RESOURCE_VIOLATION_TOO_LARGE: u8 = 2;
const RESOURCE_VIOLATION_UNSUPPORTED: u8 = 3;
const RESOURCE_VIOLATION_INVALID_RASTER: u8 = 4;

/// Bounded output raster dimensions and uniform scale factor for an SVG tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgRasterSize {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

/// Rasterized SVG preview bitmap plus logical SVG dimensions and transparency flag.
///
/// `width`/`height` hold the crisp 2x HiDPI raster bitmap pixel size, while
/// `logical_width`/`logical_height` preserve the intrinsic SVG coordinate size
/// reported to layout fit calculations and the status bar.
#[derive(Clone)]
pub struct SvgPreviewAsset {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub has_transparency: bool,
}

/// Composite cache key tying a rasterized SVG preview strictly to `(path, revision)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SvgRasterCacheKey {
    pub path: Option<PathBuf>,
    pub revision: u64,
}

/// Bounded per-view LRU raster cache keyed by `(path, revision, quality_tier)` with hit/miss counters.
///
/// Evicting only the least-recently-used entry prevents retained GPU textures from
/// accumulating across repeated edits without full-flush cache thrashing.
#[derive(Default)]
pub struct SvgRasterCache {
    entries: HashMap<(SvgRasterCacheKey, u8), std::result::Result<Arc<SvgPreviewAsset>, String>>,
    access_order: VecDeque<(SvgRasterCacheKey, u8)>,
    rasterize_count: usize,
    hit_count: usize,
}

const MAX_SVG_CACHE_ENTRIES: usize = 8;

/// Chooses the discrete rasterization quality tier (`1x` / `2x` / `4x` / `8x`) for a rendered scale.
///
/// Actual pixel dimensions remain hard-capped by `SVG_PREVIEW_MAX_EDGE` and `SVG_PREVIEW_MAX_PIXELS`.
#[must_use]
pub fn svg_raster_quality_tier(actual_scale: f32) -> u8 {
    if !actual_scale.is_finite() || actual_scale <= 0.6 {
        1
    } else if actual_scale <= 2.0 {
        2
    } else if actual_scale <= 4.0 {
        4
    } else {
        8
    }
}

impl SvgRasterCache {
    /// Creates an empty `(path, revision)` SVG raster cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks up a previously rasterized result for `(key, tier)` without blocking or rasterizing.
    pub fn get_cached(
        &mut self,
        key: &SvgRasterCacheKey,
        tier: u8,
    ) -> Option<std::result::Result<Arc<SvgPreviewAsset>, String>> {
        let full_key = (key.clone(), tier);
        let entry = self.entries.get(&full_key).cloned()?;
        self.touch(&full_key);
        self.hit_count = self.hit_count.saturating_add(1);
        Some(entry)
    }

    /// Records a fast-path hit when the view already holds the active asset for `(key, tier)`.
    pub(crate) fn record_hit(&mut self) {
        self.hit_count = self.hit_count.saturating_add(1);
    }

    /// Stores an externally completed (async background) rasterization result for `(key, tier)`
    /// using exact LRU eviction instead of clearing all cached entries on overflow.
    pub fn insert_rasterized(
        &mut self,
        key: SvgRasterCacheKey,
        tier: u8,
        outcome: std::result::Result<Arc<SvgPreviewAsset>, String>,
    ) {
        let full_key = (key, tier);
        if self.entries.contains_key(&full_key) {
            self.entries.insert(full_key.clone(), outcome);
            self.touch(&full_key);
            self.rasterize_count = self.rasterize_count.saturating_add(1);
            return;
        }
        while self.entries.len() >= MAX_SVG_CACHE_ENTRIES {
            if let Some(evicted) = self.access_order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                self.entries.clear();
                break;
            }
        }
        self.rasterize_count = self.rasterize_count.saturating_add(1);
        self.entries.insert(full_key.clone(), outcome);
        self.access_order.push_back(full_key);
    }

    /// Moves an existing cache key to the MRU tail of `access_order`.
    fn touch(&mut self, key: &(SvgRasterCacheKey, u8)) {
        if let Some(pos) = self
            .access_order
            .iter()
            .position(|existing| existing == key)
            && let Some(entry) = self.access_order.remove(pos)
        {
            self.access_order.push_back(entry);
        }
    }

    /// Returns the cached rasterized asset for `key` at default 2x quality, rasterizing on a miss.
    pub fn get_or_rasterize(
        &mut self,
        key: SvgRasterCacheKey,
        source: &[u8],
    ) -> std::result::Result<Arc<SvgPreviewAsset>, String> {
        self.get_or_rasterize_at_tier(key, 2, source)
    }

    /// Returns the cached rasterized asset for `(key, tier)`, rasterizing `source` on a miss.
    pub fn get_or_rasterize_at_tier(
        &mut self,
        key: SvgRasterCacheKey,
        tier: u8,
        source: &[u8],
    ) -> std::result::Result<Arc<SvgPreviewAsset>, String> {
        if let Some(entry) = self.get_cached(&key, tier) {
            return entry;
        }
        let outcome = rasterize_svg_preview_at_scale(source, f64::from(tier.max(1)))
            .map(Arc::new)
            .map_err(|error| error.to_string());
        self.insert_rasterized(key, tier, outcome.clone());
        outcome
    }

    /// Clears all cached entries (used on explicit reload or view teardown).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.access_order.clear();
    }

    /// Returns the number of cached entries currently retained.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no rasterized entries are currently cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns how many times `resvg` rasterization actually executed (cache misses).
    #[must_use]
    pub const fn rasterize_count(&self) -> usize {
        self.rasterize_count
    }

    /// Returns how many lookups were served directly from cache.
    #[must_use]
    pub const fn hit_count(&self) -> usize {
        self.hit_count
    }

    /// Returns whether any quality tier for `key` is currently cached.
    #[must_use]
    pub fn contains(&self, key: &SvgRasterCacheKey) -> bool {
        self.entries.keys().any(|(cached, _)| cached == key)
    }
}

/// Reads an SVG file from disk with a strict `MAX_SVG_SOURCE_BYTES + 1` cap so oversized
/// files are rejected without unbounded memory allocation.
pub fn read_bounded_svg_bytes(path: &Path) -> Result<Vec<u8>> {
    let file =
        File::open(path).with_context(|| format!("failed to open SVG '{}'", path.display()))?;
    let mut bytes = Vec::new();
    let limit = (MAX_SVG_SOURCE_BYTES as u64).saturating_add(1);
    file.take(limit)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read SVG '{}'", path.display()))?;
    if bytes.len() > MAX_SVG_SOURCE_BYTES {
        bail!(
            "SVG source exceeds the {} byte resident preview limit",
            MAX_SVG_SOURCE_BYTES
        );
    }
    Ok(bytes)
}

/// Get the process-wide shared SVG system font database, reusing the same `fontdb::Database` scan result as `gmark-plugin-markdown`.
fn shared_svg_font_db() -> Arc<resvg::usvg::fontdb::Database> {
    gmark_ui::fonts::shared_font_database_or_init(|| {
        let mut database = resvg::usvg::fontdb::Database::new();
        database.load_system_fonts();
        database
    })
}

/// Initializes the shared SVG system font database (intended to be called from background threads).
pub fn warm_svg_font_db() {
    let _ = shared_svg_font_db();
}

/// Parses an SVG byte slice with filesystem/network image loading disabled and embedded
/// raster dimensions strictly bounded.
pub fn parse_restricted_svg(source: &[u8]) -> Result<resvg::usvg::Tree> {
    if source.len() > MAX_SVG_SOURCE_BYTES {
        bail!(
            "SVG source is {} bytes; the limit is {} bytes",
            source.len(),
            MAX_SVG_SOURCE_BYTES
        );
    }

    let violation = Arc::new(AtomicU8::new(RESOURCE_VIOLATION_NONE));
    let data_violation = Arc::clone(&violation);
    let string_violation = Arc::clone(&violation);
    let default_data_resolver = resvg::usvg::ImageHrefResolver::default_data_resolver();
    let image_href_resolver = resvg::usvg::ImageHrefResolver {
        resolve_data: Box::new(move |mime, data, options| {
            if data.len() > MAX_EMBEDDED_RASTER_BYTES {
                data_violation.fetch_max(RESOURCE_VIOLATION_TOO_LARGE, Ordering::Relaxed);
                return None;
            }
            if !matches!(
                mime,
                "image/jpg" | "image/jpeg" | "image/png" | "image/gif" | "image/webp"
            ) {
                data_violation.fetch_max(RESOURCE_VIOLATION_UNSUPPORTED, Ordering::Relaxed);
                return None;
            }
            if !embedded_raster_is_bounded(mime, &data) {
                data_violation.fetch_max(RESOURCE_VIOLATION_INVALID_RASTER, Ordering::Relaxed);
                return None;
            }
            default_data_resolver(mime, data, options)
        }),
        resolve_string: Box::new(move |_href, _options| {
            string_violation.fetch_max(RESOURCE_VIOLATION_EXTERNAL, Ordering::Relaxed);
            None
        }),
    };
    let options = resvg::usvg::Options {
        resources_dir: None,
        image_href_resolver,
        fontdb: shared_svg_font_db(),
        ..resvg::usvg::Options::default()
    };
    let parsed = resvg::usvg::Tree::from_data(source, &options);

    match violation.load(Ordering::Relaxed) {
        RESOURCE_VIOLATION_EXTERNAL => {
            bail!("SVG external image references are not allowed")
        }
        RESOURCE_VIOLATION_TOO_LARGE => bail!(
            "SVG embedded raster exceeds the {} byte limit",
            MAX_EMBEDDED_RASTER_BYTES
        ),
        RESOURCE_VIOLATION_UNSUPPORTED => {
            bail!("SVG embedded image type is not allowed")
        }
        RESOURCE_VIOLATION_INVALID_RASTER => bail!(
            "SVG embedded raster is invalid or exceeds the {} px / {} pixel budget",
            MAX_EMBEDDED_RASTER_SIDE,
            MAX_EMBEDDED_RASTER_PIXELS
        ),
        _ => parsed.context("failed to parse restricted SVG"),
    }
}

/// Parses and rasterizes an SVG document into an unpremultiplied BGRA GPUI `RenderImage` at
/// default 2x quality, accurately detecting whether any pixel has `alpha < 255`.
pub fn rasterize_svg_preview(source: &[u8]) -> Result<SvgPreviewAsset> {
    rasterize_svg_preview_at_scale(source, f64::from(SVG_PREVIEW_QUALITY_SCALE))
}

/// Parses and rasterizes an SVG document at `requested_scale` (bounded by edge and pixel budgets).
pub fn rasterize_svg_preview_at_scale(
    source: &[u8],
    requested_scale: f64,
) -> Result<SvgPreviewAsset> {
    let tree = parse_restricted_svg(source).context("failed to parse SVG preview")?;
    let size = tree.size();
    let logical_width = size.width().round().max(1.0) as u32;
    let logical_height = size.height().round().max(1.0) as u32;
    let raster_size = bounded_svg_raster_size(
        size.width(),
        size.height(),
        requested_scale,
        SVG_PREVIEW_MAX_EDGE,
        SVG_PREVIEW_MAX_PIXELS,
    )?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(raster_size.width, raster_size.height)
        .context("SVG preview dimensions exceed the renderer limit")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(raster_size.scale, raster_size.scale),
        &mut pixmap.as_mut(),
    );
    let mut buffer = image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.take())
        .context("SVG renderer returned an invalid pixel buffer")?;
    let has_transparency = unpremultiply_rgba_to_bgra(buffer.as_flat_samples_mut().samples);
    Ok(SvgPreviewAsset {
        width: raster_size.width,
        height: raster_size.height,
        logical_width,
        logical_height,
        has_transparency,
        image: Arc::new(RenderImage::new(smallvec![Frame::new(buffer)])),
    })
}

/// Converts tiny-skia premultiplied RGBA pixels into straight BGRA in place and reports transparency.
///
/// Skips floating-point unpremultiplication for fully opaque (`alpha == 255`) and fully transparent
/// (`alpha == 0`) pixels while preserving exact float unpremultiply math for semi-transparent pixels.
pub fn unpremultiply_rgba_to_bgra(samples: &mut [u8]) -> bool {
    let mut has_transparency = false;
    for pixel in samples.as_chunks_mut::<4>().0 {
        let a = pixel[3];
        if a == 255 {
            pixel.swap(0, 2);
            continue;
        }
        has_transparency = true;
        if a == 0 {
            pixel.fill(0);
            continue;
        }
        pixel.swap(0, 2);
        let alpha = f32::from(a) / 255.0;
        pixel[0] = (f32::from(pixel[0]) / alpha).min(255.0) as u8;
        pixel[1] = (f32::from(pixel[1]) / alpha).min(255.0) as u8;
        pixel[2] = (f32::from(pixel[2]) / alpha).min(255.0) as u8;
    }
    has_transparency
}

/// Computes the crisp 2x preview raster size constrained by edge and pixel hard budgets.
pub fn svg_preview_raster_size(width: f32, height: f32) -> Result<SvgRasterSize> {
    bounded_svg_raster_size(
        width,
        height,
        f64::from(SVG_PREVIEW_QUALITY_SCALE),
        SVG_PREVIEW_MAX_EDGE,
        SVG_PREVIEW_MAX_PIXELS,
    )
}

/// Scales SVG dimensions while strictly enforcing both edge and total pixel budgets.
pub fn bounded_svg_raster_size(
    width: f32,
    height: f32,
    requested_scale: f64,
    max_edge: u32,
    max_pixels: u64,
) -> Result<SvgRasterSize> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        bail!("SVG dimensions must be finite and non-zero");
    }
    if !requested_scale.is_finite() || requested_scale <= 0.0 || max_edge == 0 || max_pixels == 0 {
        bail!("SVG raster budget must be finite and non-zero");
    }

    let width = f64::from(width);
    let height = f64::from(height);
    let edge_scale = (f64::from(max_edge) / width).min(f64::from(max_edge) / height);
    let pixel_scale = (max_pixels as f64 / (width * height)).sqrt();
    let scale = requested_scale.min(edge_scale).min(pixel_scale);
    if !scale.is_finite() || scale <= 0.0 {
        bail!("SVG dimensions exceed the bounded raster budget");
    }

    let output_width = (width * scale).floor().max(1.0) as u32;
    let output_height = (height * scale).floor().max(1.0) as u32;
    let output_pixels = u64::from(output_width)
        .checked_mul(u64::from(output_height))
        .context("SVG raster dimensions overflow")?;
    if output_width > max_edge || output_height > max_edge || output_pixels > max_pixels {
        bail!("SVG raster dimensions exceed the bounded raster budget");
    }

    Ok(SvgRasterSize {
        width: output_width,
        height: output_height,
        scale: scale as f32,
    })
}

/// Fits an SVG proportionally inside `target_pixels` while enforcing both axis limits.
pub fn fit_svg_raster_size(
    width: f32,
    height: f32,
    target_pixels: (u32, u32),
    max_edge: u32,
    max_pixels: u64,
) -> Result<SvgRasterSize> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        bail!("SVG dimensions must be finite and non-zero");
    }
    let target_width = target_pixels.0.clamp(1, max_edge);
    let target_height = target_pixels.1.clamp(1, max_edge);
    let requested_scale = (f64::from(target_width) / f64::from(width))
        .min(f64::from(target_height) / f64::from(height));
    bounded_svg_raster_size(width, height, requested_scale, max_edge, max_pixels)
}

fn embedded_raster_is_bounded(mime: &str, data: &[u8]) -> bool {
    let expected_format = match mime {
        "image/jpg" | "image/jpeg" => image::ImageFormat::Jpeg,
        "image/png" => image::ImageFormat::Png,
        "image/gif" => image::ImageFormat::Gif,
        "image/webp" => image::ImageFormat::WebP,
        _ => return false,
    };
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()
    else {
        return false;
    };
    if reader.format() != Some(expected_format) {
        return false;
    }
    let Ok((width, height)) = reader.into_dimensions() else {
        return false;
    };
    width <= MAX_EMBEDDED_RASTER_SIDE
        && height <= MAX_EMBEDDED_RASTER_SIDE
        && u64::from(width)
            .checked_mul(u64::from(height))
            .is_some_and(|pixels| pixels <= MAX_EMBEDDED_RASTER_PIXELS)
}
