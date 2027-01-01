// @author kongweiguang

//! Bounded, generation-safe render asset state.
//!
//! GPUI image handles and filesystem/network adapters live at the call site;
//! this module owns the lifecycle invariants shared by images, diagrams and
//! other asynchronous render products.  It is intentionally deterministic so
//! cancellation, stale completions and cache eviction can be tested without a
//! window or a real clipboard/network.

use std::fmt;
use std::io::Cursor;
use std::sync::Arc;

use gpui::RenderImage;
use image::Frame;
use smallvec::smallvec;

pub(crate) const MAX_IMAGE_SIDE: u32 = 4096;
pub(crate) const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const DEFAULT_BUDGET_BYTES: usize = 256 * 1024 * 1024;

/// Resource identity used by the render cache.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AssetKey {
    /// Canonical path, URL or renderer-specific identity.
    pub identity: String,
    /// File mtime, ETag, source revision or other content version.
    pub version: String,
    /// Target pixel dimensions after layout and scale factor.
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl AssetKey {
    pub fn new(
        identity: impl Into<String>,
        version: impl Into<String>,
        pixel_width: u32,
        pixel_height: u32,
    ) -> Self {
        Self {
            identity: identity.into(),
            version: version.into(),
            pixel_width,
            pixel_height,
        }
    }
}

/// Decoded/ready payload tracked by the bounded cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetValue {
    /// Opaque bytes or serialized renderer output owned by the adapter.
    pub bytes: Arc<[u8]>,
    /// Estimated resident bytes used for eviction accounting.
    pub resident_bytes: usize,
    /// Decoded payload ready for GPUI upload. Keeping this beside the encoded
    /// bytes means a render pass never falls back to an unbounded native path
    /// decode after the manager has accepted a local image.
    pub render_image: Option<Arc<RenderImage>>,
    /// Decoded pixel dimensions used to fit transparency backdrops to `ObjectFit::Contain`.
    pub pixel_size: Option<(u32, u32)>,
    /// Intrinsic logical dimensions (original raster size or SVG viewBox size) used to
    /// size unscaled Markdown images to `min(intrinsic_width, column_width)` across HiDPI scales.
    pub intrinsic_logical_size: Option<(u32, u32)>,
    /// Whether any decoded pixel carries alpha < 255, so opaque photos skip checkerboard chrome.
    pub has_transparency: bool,
}

impl AssetValue {
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Result<Self, AssetError> {
        let bytes = bytes.into();
        let resident_bytes = bytes.len();
        if resident_bytes > MAX_IMAGE_BYTES {
            return Err(AssetError::TooLarge {
                bytes: resident_bytes,
                limit: MAX_IMAGE_BYTES,
            });
        }
        Ok(Self {
            bytes,
            resident_bytes,
            render_image: None,
            pixel_size: None,
            intrinsic_logical_size: None,
            has_transparency: false,
        })
    }

    /// Builds a cache value from a bounded PNG payload and prepares the
    /// channel-swizzled image representation expected by GPUI.
    pub fn from_png(bytes: impl Into<Arc<[u8]>>) -> Result<Self, AssetError> {
        let mut value = Self::new(bytes)?;
        let mut reader = image::ImageReader::new(Cursor::new(value.bytes.as_ref()))
            .with_guessed_format()
            .map_err(|error| AssetError::Decode(error.to_string()))?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_SIDE);
        limits.max_image_height = Some(MAX_IMAGE_SIDE);
        limits.max_alloc = Some(MAX_IMAGE_BYTES as u64);
        reader.limits(limits);
        let decoded = reader
            .decode()
            .map_err(|error| AssetError::Decode(error.to_string()))?
            .into_rgba8();
        let mut decoded = decoded;
        let decoded_bytes = usize::try_from(decoded.width())
            .ok()
            .and_then(|width| {
                usize::try_from(decoded.height())
                    .ok()
                    .map(|height| width.saturating_mul(height))
            })
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| AssetError::Decode("image dimensions overflow".to_owned()))?;
        if decoded_bytes > MAX_IMAGE_BYTES {
            return Err(AssetError::TooLarge {
                bytes: decoded_bytes,
                limit: MAX_IMAGE_BYTES,
            });
        }
        // Keep both the encoded fallback bytes and the decoded frame alive:
        // the former is needed for retry/diagnostics and the latter is what
        // GPUI renders. Account for both so the LRU budget is a hard resident
        // memory ceiling instead of only measuring the larger representation.
        value.resident_bytes = value.resident_bytes.saturating_add(decoded_bytes);
        let pixel_size = (decoded.width(), decoded.height());
        let mut has_transparency = false;
        for pixel in decoded.as_flat_samples_mut().samples.as_chunks_mut::<4>().0 {
            if pixel[3] < 255 {
                has_transparency = true;
            }
            // GPUI's RenderImage stores BGRA while image crate exposes RGBA.
            pixel.swap(0, 2);
        }
        value.pixel_size = Some(pixel_size);
        value.intrinsic_logical_size = Some(pixel_size);
        value.has_transparency = has_transparency;
        value.render_image = Some(Arc::new(RenderImage::new(smallvec![Frame::new(decoded)])));
        Ok(value)
    }

    pub fn render_image(&self) -> Option<Arc<RenderImage>> {
        self.render_image.clone()
    }

    pub fn pixel_size(&self) -> Option<(u32, u32)> {
        self.pixel_size
    }

    pub fn intrinsic_logical_size(&self) -> Option<(u32, u32)> {
        self.intrinsic_logical_size.or(self.pixel_size)
    }

    pub fn has_transparency(&self) -> bool {
        self.has_transparency
    }
}

/// State visible to renderers while an asset is being prepared.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum AssetState {
    /// No request has been scheduled.
    #[default]
    Idle,
    /// A background task owns this generation.
    Loading {
        generation: u64,
        last_good: Option<AssetValue>,
    },
    /// Last successful value.
    Ready(AssetValue),
    /// Request failed. A previous successful value may remain available.
    Failed {
        generation: u64,
        error: String,
        last_good: Option<AssetValue>,
    },
}

impl AssetState {
    /// Returns the payload that should remain visible while loading or after a
    /// failed refresh. This is the single presentation rule used by all image
    /// renderers; a failure never blanks a previously successful frame.
    pub fn last_good(&self) -> Option<&AssetValue> {
        match self {
            Self::Ready(value) => Some(value),
            Self::Loading { last_good, .. } | Self::Failed { last_good, .. } => last_good.as_ref(),
            Self::Idle => None,
        }
    }

    pub fn error_message(&self) -> Option<&str> {
        match self {
            Self::Failed { error, .. } => Some(error),
            _ => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }
}

/// One cache entry and its stable generation counter.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AssetEntry {
    pub state: AssetState,
    generation: u64,
}

/// Completion token returned when a load starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AssetLoadToken {
    pub generation: u64,
}

/// Why a render asset could not be accepted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssetError {
    /// Decoded payload exceeds the per-item resident limit.
    TooLarge { bytes: usize, limit: usize },
    /// Completion belongs to a previous generation.
    StaleGeneration { expected: u64, actual: u64 },
    /// Async callback belongs to a superseded `(editor_scope, document_epoch, revision)`.
    StaleScope {
        expected: AssetScopeGeneration,
        actual: AssetScopeGeneration,
    },
    /// The adapter returned an empty error message.
    EmptyFailure,
    /// The local file exists, but the current process does not have permission to read it. Do not use the cache or attempt to bypass system permissions through retries.
    PermissionDenied(String),
    /// Local image bytes could not be decoded or encoded safely.
    Decode(String),
}

impl fmt::Display for AssetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { bytes, limit } => {
                write!(
                    formatter,
                    "asset payload {bytes} bytes exceeds limit {limit}"
                )
            }
            Self::StaleGeneration { expected, actual } => {
                write!(
                    formatter,
                    "stale asset generation {actual}; expected {expected}"
                )
            }
            Self::StaleScope { expected, actual } => {
                write!(
                    formatter,
                    "stale asset scope ({}, {}, {}); expected ({}, {}, {})",
                    actual.editor_scope,
                    actual.document_epoch,
                    actual.revision,
                    expected.editor_scope,
                    expected.document_epoch,
                    expected.revision
                )
            }
            Self::EmptyFailure => formatter.write_str("asset provider returned an empty failure"),
            Self::PermissionDenied(error) => {
                write!(formatter, "asset permission denied: {error}")
            }
            Self::Decode(error) => write!(formatter, "image decode failed: {error}"),
        }
    }
}
impl std::error::Error for AssetError {}

pub mod decode;
pub mod manager;
pub mod resource_io;
pub mod scheduler;
pub mod svg_raster;

pub use decode::{decode_local_image, decode_local_svg};
pub use manager::{AssetScopeGeneration, RenderAssetManager, SharedRenderAssetManager};
pub use resource_io::{
    MaterializedResource, markdown_target, materialize_local_resource, resource_candidate_path,
    resource_markdown_for_path,
};
pub use scheduler::{
    DEFAULT_CACHE_BUDGET_BYTES, DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES, DEFAULT_TASK_TIMEOUT_MS,
    DemandOutcome, ResourceAccess, ResourceDemand, ResourceEvent, ResourceEventKind, ResourceKey,
    ResourceKind, ResourcePolicy, ResourceScheduler, ResourceSchedulerError, ResourceScope,
    ResourceTargetId, ResourceTaskToken, ResourceVisibleState, ScheduledTask,
};
/// Computes the bounded local-image decode dimensions.
pub fn target_pixel_size(logical_width: f32, logical_height: f32, scale_factor: f32) -> (u32, u32) {
    let width = (logical_width.max(1.0) * scale_factor.max(0.1)).ceil() as u32;
    let height = (logical_height.max(1.0) * scale_factor.max(0.1)).ceil() as u32;
    let scale = (MAX_IMAGE_SIDE as f32 / width.max(height) as f32).min(1.0);
    (
        ((width as f32 * scale).round() as u32).clamp(1, MAX_IMAGE_SIDE),
        ((height as f32 * scale).round() as u32).clamp(1, MAX_IMAGE_SIDE),
    )
}

/// Recommended worker count for local image decode.
pub fn recommended_decode_concurrency(available_parallelism: usize) -> usize {
    (available_parallelism.max(1) / 2).clamp(1, 4)
}
