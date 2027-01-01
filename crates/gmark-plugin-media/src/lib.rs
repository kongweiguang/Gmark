// @author kongweiguang

//! GMark Media & SVG document plugin (Layer 4).
//!
//! Provides read-only raster image preview (`ImagePreviewView`), resident SVG preview
//! (`SvgPreviewView`), open-failure placeholder tabs (`OpenFailureView`), the
//! non-reentrant `PaneItemHandle` wrapper (`MediaPaneItemHandle`), and
//! `MediaPluginFactory` (`gmark.media`) covering `FormatId::IMAGE` and `FormatId::SVG`,
//! and `OpenFailurePluginFactory` (`gmark.open_failure`) covering `FormatId::OPEN_FAILURE`.

pub mod actions;
pub mod factory;
pub mod handle;
pub mod i18n;
pub mod image_decode;
pub mod image_toolbar;
pub mod image_view;
pub mod media_controls;
pub mod open_failure_view;
pub mod svg_document;
pub mod svg_raster;
pub mod svg_view;
pub mod view_state;
pub mod zoom;

pub use actions::{
    MediaHostHooks, MediaSystemActionPort, OpenFailureRetryCallback, StdSystemActionPort,
    SvgLeaseAcquireCallback, SvgSourceSwitchRequest, SvgSwitchToSourceCallback,
    format_windows_explorer_select_arg, normalize_windows_shell_path,
};
pub use factory::{
    MEDIA_FORMAT_IDS, MEDIA_PLUGIN_ID, MediaPluginFactory, MediaRouteOpenResult, MediaRouteRequest,
    OPEN_FAILURE_FORMAT_IDS, OPEN_FAILURE_PLUGIN_ID, OpenFailurePluginFactory, PluginDisabledInfo,
    media_plugin_descriptor, open_failure_plugin_descriptor, parse_plugin_disabled_payload,
};
pub use handle::{
    MediaPaneItemHandle, MediaPaneItemKind, SAVE_AS_PATH_COMMAND_PREFIX, parse_save_as_path_command,
};
pub use i18n::{MediaLocale, MediaStrings, current_locale, current_strings};
pub use image_decode::{
    IMAGE_PREVIEW_MAX_PIXELS, IMAGE_PREVIEW_MAX_TILED_PIXELS, IMAGE_PREVIEW_TILE_EDGE,
    ImageAssetKey, ImageAssetRefGuard, ImagePreviewAsset, ImagePreviewAssetLoader,
    ImagePreviewContent, ImagePreviewTile, ImagePreviewTileLoader, ImagePreviewTileRow,
    ImagePreviewTileSource, acquire_image_asset_key, bounded_tile_band_height,
    image_asset_entry_exists, image_asset_inflight_count, image_asset_ref_count,
    load_image_preview_asset, load_image_preview_asset_with_rotation, register_image_asset_tiles,
    release_image_asset_key, rotate_bgra_image_90_cw, rotate_preview_asset_clockwise,
    validate_image_preview_dimensions, validate_image_preview_tiled_dimensions,
    visible_tile_row_window,
};
pub use image_toolbar::{
    ZoomToolbarExtraAction, ZoomToolbarMaterialStyle, ZoomToolbarProps, render_zoom_toolbar,
    resolve_zoom_toolbar_material,
};
pub use image_view::ImagePreviewView;
pub use media_controls::{
    ImageRotation, MediaBackdropMode, MediaDragPanState, format_file_size, render_media_backdrop,
};
pub use open_failure_view::OpenFailureView;
pub use svg_document::{SvgDocumentView, SvgViewMode};
pub use svg_raster::{
    MAX_EMBEDDED_RASTER_BYTES, MAX_EMBEDDED_RASTER_PIXELS, MAX_EMBEDDED_RASTER_SIDE,
    MAX_SVG_SOURCE_BYTES, SVG_PREVIEW_MAX_EDGE, SVG_PREVIEW_MAX_PIXELS, SvgPreviewAsset,
    SvgRasterCache, SvgRasterCacheKey, SvgRasterSize, bounded_svg_raster_size, fit_svg_raster_size,
    parse_restricted_svg, rasterize_svg_preview, rasterize_svg_preview_at_scale,
    read_bounded_svg_bytes, svg_preview_raster_size, svg_raster_quality_tier,
    unpremultiply_rgba_to_bgra, warm_svg_font_db,
};
pub use svg_view::SvgPreviewView;
pub use view_state::{MediaViewKind, MediaViewState, OpenFailureKind, sanitize_zoom};
pub use zoom::{
    AnchoredZoomParams, MEDIA_MAX_ACTUAL_SCALE, MEDIA_MAX_ZOOM, MEDIA_MIN_ZOOM,
    MEDIA_PREVIEW_PADDING, MEDIA_TOOLBAR_SAFE_HEIGHT, MediaStageLayout, MediaZoomAction,
    compute_fit_stage_layout, compute_stage_layout, compute_stage_layout_in_safe_viewport,
    media_max_zoom_for_fit_scale, media_offset_after_anchored_zoom, media_zoom_after_pinch,
    media_zoom_after_pinch_with_fit, media_zoom_after_wheel, media_zoom_after_wheel_with_fit,
    media_zoom_for_action, media_zoom_for_key, media_zoom_for_key_with_fit,
    should_fit_image_height,
};
