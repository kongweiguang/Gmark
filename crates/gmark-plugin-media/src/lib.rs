// @author kongweiguang

//! GMark Media & SVG document plugin (Layer 4).
//!
//! Provides read-only raster image preview (`ImagePreviewView`), resident SVG preview
//! (`SvgPreviewView`), open-failure placeholder tabs (`OpenFailureView`), the
//! non-reentrant `PaneItemHandle` wrapper (`MediaPaneItemHandle`), and
//! `MediaPluginFactory` covering `FormatId::IMAGE`, `FormatId::SVG`, and
//! `FormatId::OPEN_FAILURE`.

pub mod actions;
pub mod factory;
pub mod handle;
pub mod i18n;
pub mod image_decode;
pub mod image_toolbar;
pub mod image_view;
pub mod open_failure_view;
pub mod svg_document;
pub mod svg_raster;
pub mod svg_view;
pub mod view_state;
pub mod zoom;

pub use actions::{
    MediaHostHooks, MediaSystemActionPort, OpenFailureRetryCallback, StdSystemActionPort,
    SvgLeaseAcquireCallback, SvgSourceSwitchRequest, SvgSwitchToSourceCallback,
};
pub use factory::{
    MEDIA_FORMAT_IDS, MEDIA_PLUGIN_ID, MediaPluginFactory, MediaRouteOpenResult, MediaRouteRequest,
    media_plugin_descriptor,
};
pub use handle::{
    MediaPaneItemHandle, MediaPaneItemKind, SAVE_AS_PATH_COMMAND_PREFIX, parse_save_as_path_command,
};
pub use i18n::{MediaLocale, MediaStrings, current_locale, current_strings};
pub use image_decode::{
    IMAGE_PREVIEW_MAX_PIXELS, IMAGE_PREVIEW_MAX_TILED_PIXELS, IMAGE_PREVIEW_TILE_EDGE,
    ImagePreviewAsset, ImagePreviewAssetLoader, ImagePreviewContent, ImagePreviewTile,
    ImagePreviewTileLoader, ImagePreviewTileRow, ImagePreviewTileSource, bounded_tile_band_height,
    load_image_preview_asset, validate_image_preview_dimensions,
    validate_image_preview_tiled_dimensions, visible_tile_row_window,
};
pub use image_toolbar::{
    ZoomToolbarExtraAction, ZoomToolbarMaterialStyle, ZoomToolbarProps, render_zoom_toolbar,
    resolve_zoom_toolbar_material,
};
pub use image_view::ImagePreviewView;
pub use open_failure_view::OpenFailureView;
pub use svg_raster::{
    MAX_EMBEDDED_RASTER_BYTES, MAX_EMBEDDED_RASTER_PIXELS, MAX_EMBEDDED_RASTER_SIDE,
    MAX_SVG_SOURCE_BYTES, SVG_PREVIEW_MAX_EDGE, SVG_PREVIEW_MAX_PIXELS, SvgPreviewAsset,
    SvgRasterCache, SvgRasterCacheKey, SvgRasterSize, bounded_svg_raster_size, fit_svg_raster_size,
    parse_restricted_svg, rasterize_svg_preview, read_bounded_svg_bytes, svg_preview_raster_size,
};
pub use svg_document::{SvgDocumentView, SvgViewMode};
pub use svg_view::SvgPreviewView;
pub use view_state::{MediaViewKind, MediaViewState, OpenFailureKind, sanitize_zoom};
pub use zoom::{
    AnchoredZoomParams, MEDIA_MAX_ZOOM, MEDIA_MIN_ZOOM, MEDIA_PREVIEW_PADDING,
    MEDIA_TOOLBAR_SAFE_HEIGHT, MediaStageLayout, MediaZoomAction, compute_fit_stage_layout,
    compute_stage_layout, compute_stage_layout_in_safe_viewport, media_offset_after_anchored_zoom,
    media_zoom_after_wheel, media_zoom_for_action, media_zoom_for_key, should_fit_image_height,
};
