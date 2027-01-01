// @author kongweiguang

//! Tests for `ImagePreviewView`, bounded raster decoding, transparency checkerboard detection,
//! floating zoom toolbar accessibility material degradation, and keyboard focus order.

#[allow(dead_code)]
use crate::common;

use gmark_config::{ResolvedVisualPreferences, VisualAccessibilityPreferences};
use gmark_plugin_media::{
    AnchoredZoomParams, IMAGE_PREVIEW_MAX_PIXELS, IMAGE_PREVIEW_MAX_TILED_PIXELS,
    IMAGE_PREVIEW_TILE_EDGE, ImagePreviewContent, ImagePreviewView, MEDIA_MAX_ZOOM, MEDIA_MIN_ZOOM,
    MediaZoomAction, bounded_tile_band_height, load_image_preview_asset,
    media_offset_after_anchored_zoom, media_zoom_after_pinch, media_zoom_after_pinch_with_fit,
    media_zoom_after_wheel, media_zoom_for_action, resolve_zoom_toolbar_material,
    validate_image_preview_dimensions, validate_image_preview_tiled_dimensions,
    visible_tile_row_window,
};
use gmark_ui::{theme::Theme, visual_preferences::VisualPreferencesManager};
use gpui::{
    Bounds, Modifiers, PinchEvent, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, point, px,
    size,
};
use image::{ImageBuffer, Rgba};

#[test]
fn supported_raster_formats_decode_and_detect_transparency_accurately() {
    let dir = tempfile::tempdir().expect("tempdir");
    let transparent_png = dir.path().join("transparent.png");
    let opaque_png = dir.path().join("opaque.png");
    let jpg = dir.path().join("photo.jpg");
    let bmp = dir.path().join("bitmap.bmp");
    let gif = dir.path().join("anim.gif");

    common::write_transparent_png(&transparent_png);
    common::write_opaque_png(&opaque_png);
    common::write_opaque_jpeg(&jpg);
    common::write_opaque_bmp(&bmp);
    common::write_gif(&gif);

    let transparent_asset =
        load_image_preview_asset(&transparent_png).expect("decode transparent png");
    assert!(transparent_asset.has_transparency);
    assert_eq!((transparent_asset.width, transparent_asset.height), (8, 8));

    let opaque_asset = load_image_preview_asset(&opaque_png).expect("decode opaque png");
    assert!(!opaque_asset.has_transparency);

    let jpg_asset = load_image_preview_asset(&jpg).expect("decode jpg");
    assert!(!jpg_asset.has_transparency);
    assert_eq!((jpg_asset.width, jpg_asset.height), (12, 8));

    let bmp_asset = load_image_preview_asset(&bmp).expect("decode bmp");
    assert!(!bmp_asset.has_transparency);
    assert_eq!((bmp_asset.width, bmp_asset.height), (10, 6));

    let gif_asset = load_image_preview_asset(&gif).expect("decode gif");
    assert_eq!((gif_asset.width, gif_asset.height), (8, 8));
}

#[test]
fn oversized_png_tiling_and_hostile_dimension_budgets_are_enforced() {
    assert!(validate_image_preview_dimensions(8_192, 4_096).is_ok());
    let err = validate_image_preview_dimensions(u32::MAX, u32::MAX)
        .expect_err("hostile dimensions must fail before allocation");
    assert!(err.to_string().contains("exceeding the preview limit"));
    assert_eq!(IMAGE_PREVIEW_MAX_PIXELS, 32 * 1024 * 1024);
    assert!(validate_image_preview_tiled_dimensions(1_537, 63_671).is_ok());
    assert_eq!(IMAGE_PREVIEW_MAX_TILED_PIXELS, 256 * 1024 * 1024);
    assert_eq!(
        bounded_tile_band_height(1_537, 63_671),
        IMAGE_PREVIEW_TILE_EDGE
    );
    assert_eq!(bounded_tile_band_height(u32::MAX, 4_096), 1);

    let dir = tempfile::tempdir().expect("tempdir");
    let tall = dir.path().join("tall.png");
    let width = 8;
    let height = IMAGE_PREVIEW_TILE_EDGE + 3;
    ImageBuffer::from_pixel(width, height, Rgba([12u8, 34, 56, 255]))
        .save(&tall)
        .expect("write tall png");

    let asset = load_image_preview_asset(&tall).expect("decode tall png");
    assert!(!asset.has_transparency);
    let ImagePreviewContent::Tiled(rows) = asset.content else {
        panic!("expected Tiled content for tall PNG");
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].height, IMAGE_PREVIEW_TILE_EDGE);
    assert_eq!(rows[1].height, 3);
    let (visible, top, bottom) = visible_tile_row_window(&rows, 1.0, 0.0, 600.0);
    assert_eq!(visible, 0..1);
    assert_eq!(top, 0.0);
    assert_eq!(bottom, 3.0);
}

#[test]
fn zoom_math_and_anchored_wheel_preserve_pointer_and_limits() {
    assert!(media_zoom_after_wheel(1.0, px(120.0)) > 1.0);
    assert!(media_zoom_after_wheel(1.0, px(-120.0)) < 1.0);
    let up = media_zoom_after_wheel(1.0, px(84.0));
    let roundtrip = media_zoom_after_wheel(up, px(-84.0));
    assert!((roundtrip - 1.0).abs() < 1e-5);
    assert_eq!(
        media_zoom_after_wheel(MEDIA_MAX_ZOOM, px(10_000.0)),
        MEDIA_MAX_ZOOM
    );
    assert_eq!(
        media_zoom_after_wheel(MEDIA_MIN_ZOOM, px(-10_000.0)),
        MEDIA_MIN_ZOOM
    );
    assert!((media_zoom_after_pinch(1.0, 0.25) - 1.25).abs() < 1e-5);
    assert!((media_zoom_after_pinch(1.0, -0.2) - 0.8).abs() < 1e-5);
    assert_eq!(media_zoom_after_pinch(1.0, f32::NAN), 1.0);
    assert_eq!(media_zoom_after_pinch(MEDIA_MAX_ZOOM, 10.0), MEDIA_MAX_ZOOM);
    assert_eq!(media_zoom_after_pinch(MEDIA_MIN_ZOOM, -0.9), MEDIA_MIN_ZOOM);
    assert!(media_zoom_after_pinch_with_fit(8.0, 0.5, 0.05) > 8.0);

    assert_eq!(
        media_zoom_for_action(1.0, 0.5, MediaZoomAction::FitWidth),
        1.0
    );
    assert_eq!(
        media_zoom_for_action(1.0, 0.5, MediaZoomAction::ActualSize),
        2.0
    );
    assert_eq!(
        media_zoom_for_action(1.0, 0.5, MediaZoomAction::ZoomIn),
        1.2
    );
    assert_eq!(
        media_zoom_for_action(1.0, 0.5, MediaZoomAction::ZoomOut),
        0.8
    );

    let viewport = Bounds::new(point(px(100.0), px(50.0)), size(px(1_000.0), px(800.0)));
    let next = media_offset_after_anchored_zoom(AnchoredZoomParams {
        current_offset: point(px(0.0), px(-100.0)),
        pointer: point(px(600.0), px(350.0)),
        viewport,
        image_size: size(1_000.0, 1_000.0),
        old_canvas_width: 900.0,
        old_scale: 0.9,
        new_canvas_width: 1_200.0,
        new_scale: 1.2,
    });
    assert!((f32::from(next.x) - -124.0).abs() < 0.01);
    assert!((f32::from(next.y) - -225.333_34).abs() < 0.01);
}

#[test]
fn zoom_toolbar_material_degrades_for_reduced_transparency_and_high_contrast() {
    for theme in [Theme::paper_light(), Theme::paper_dark()] {
        let wb = &theme.colors.workbench;

        let default_style =
            resolve_zoom_toolbar_material(&theme, ResolvedVisualPreferences::default());
        assert!(default_style.material.is_translucent);
        assert_eq!(default_style.material.background, wb.glass_surface);
        assert_eq!(default_style.material.border, wb.border_subtle);
        assert!(default_style.show_shadow);

        let reduced_style = resolve_zoom_toolbar_material(
            &theme,
            ResolvedVisualPreferences {
                reduced_motion: false,
                reduced_transparency: true,
                high_contrast: false,
            },
        );
        assert!(!reduced_style.material.is_translucent);
        assert_eq!(reduced_style.material.background, wb.elevated_surface);
        assert_eq!(reduced_style.material.border, wb.border_subtle);

        let high_contrast_style = resolve_zoom_toolbar_material(
            &theme,
            ResolvedVisualPreferences {
                reduced_motion: false,
                reduced_transparency: false,
                high_contrast: true,
            },
        );
        assert!(!high_contrast_style.material.is_translucent);
        assert_eq!(high_contrast_style.material.background, wb.elevated_surface);
        assert_eq!(high_contrast_style.material.border, wb.border_strong);
        assert!(!high_contrast_style.show_shadow);
    }
}

#[gpui::test]
async fn transparent_png_renders_checkerboard_while_opaque_png_has_none(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let transparent_path = dir.path().join("alpha.png");
    let opaque_path = dir.path().join("solid.png");
    common::write_transparent_png(&transparent_path);
    common::write_opaque_png(&opaque_path);

    let (transparent_view, transparent_visual) = cx.add_window_view({
        let path = transparent_path.clone();
        move |_window, cx| ImagePreviewView::new(path, None, cx)
    });
    transparent_visual.simulate_resize(size(px(800.0), px(600.0)));
    transparent_visual.update(|window, cx| window.draw(cx).clear(cx));
    transparent_visual.run_until_parked();
    transparent_visual.update(|window, cx| window.draw(cx).clear(cx));

    assert_eq!(
        transparent_view.read_with(transparent_visual, |v, _| v.has_transparency()),
        Some(true)
    );
    assert!(
        transparent_visual
            .debug_bounds("media-transparency-backdrop")
            .is_some(),
        "transparent PNG must render the checkerboard backdrop"
    );
    assert!(
        transparent_visual
            .debug_bounds("image-preview-zoom-toolbar")
            .is_some()
    );

    let (opaque_view, opaque_visual) = cx.add_window_view({
        let path = opaque_path.clone();
        move |_window, cx| ImagePreviewView::new(path, None, cx)
    });
    opaque_visual.simulate_resize(size(px(800.0), px(600.0)));
    opaque_visual.update(|window, cx| window.draw(cx).clear(cx));
    opaque_visual.run_until_parked();
    opaque_visual.update(|window, cx| window.draw(cx).clear(cx));

    assert_eq!(
        opaque_view.read_with(opaque_visual, |v, _| v.has_transparency()),
        Some(false)
    );
    assert!(
        opaque_visual
            .debug_bounds("media-transparency-backdrop")
            .is_none(),
        "opaque PNG must have zero checkerboard backdrop or extra border"
    );
}

#[gpui::test]
async fn zoom_toolbar_focus_order_and_accessibility_degradation_work_in_window(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("diagram.png");
    common::write_opaque_png(&path);

    let (view, visual) = cx.add_window_view({
        let path = path.clone();
        move |_window, cx| ImagePreviewView::new(path, None, cx)
    });
    visual.simulate_resize(size(px(900.0), px(640.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // Toggle reduced_transparency and high_contrast at runtime and redraw cleanly.
    visual.update(|_window, cx| {
        cx.global_mut::<VisualPreferencesManager>().set_preferences(
            VisualAccessibilityPreferences {
                reduced_motion: gmark_config::AccessibilityOverride::System,
                reduced_transparency: gmark_config::AccessibilityOverride::Enabled,
                high_contrast: gmark_config::AccessibilityOverride::Enabled,
            },
        );
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("image-preview-zoom-toolbar").is_some());

    // Verify stable focus order: [ZoomOut, ActualSize, ZoomIn, FitWidth].
    let handles = view.read_with(visual, |v, _| v.toolbar_focus_handles().clone());
    visual.update(|window, cx| {
        for (idx, handle) in handles.iter().enumerate() {
            window.focus(handle, cx);
            assert!(
                handle.is_focused(window),
                "toolbar focus handle {idx} must be focusable"
            );
        }
    });

    // Trigger zoom in via keyboard Enter on ZoomIn handle (index 2).
    let before_zoom = view.read_with(visual, |v, _| v.zoom());
    visual.update(|window, cx| window.focus(&handles[2], cx));
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    let after_zoom_in = view.read_with(visual, |v, _| v.zoom());
    assert!(after_zoom_in > before_zoom);

    // Trigger FitWidth via keyboard Space on FitWidth handle (index 3).
    visual.update(|window, cx| window.focus(&handles[3], cx));
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    let after_fit = view.read_with(visual, |v, _| v.zoom());
    assert!((after_fit - 1.0).abs() < 1e-4);

    // End-to-end GPUI PinchEvent and Ctrl+ScrollEvent zoom through the rendered image viewport.
    let viewport_bounds = visual
        .debug_bounds("image-preview-viewport")
        .expect("image-preview-viewport bounds");
    let center = point(
        viewport_bounds.left() + viewport_bounds.size.width * 0.5,
        viewport_bounds.top() + viewport_bounds.size.height * 0.5,
    );
    let before_pinch = view.read_with(visual, |v, _| v.zoom());
    visual.simulate_event(PinchEvent {
        position: center,
        delta: 0.25,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    visual.run_until_parked();
    let after_pinch = view.read_with(visual, |v, _| v.zoom());
    assert!(
        (after_pinch - before_pinch * 1.25).abs() < 1e-3,
        "rendered image preview must handle GPUI PinchEvent end-to-end"
    );

    visual.simulate_event(ScrollEvent {
        position: center,
        delta: ScrollDelta::Lines(point(0.0, 3.0)),
        modifiers: Modifiers {
            control: true,
            ..Modifiers::default()
        },
        ..ScrollEvent::default()
    });
    visual.run_until_parked();
    let after_ctrl_wheel_up = view.read_with(visual, |v, _| v.zoom());
    assert!(
        after_ctrl_wheel_up > after_pinch,
        "Ctrl+wheel up (positive GPUI delta.y) must zoom in consistently with other views"
    );
}

#[test]
fn normal_raster_images_use_direct_bgra_and_rotate_in_memory_without_png_roundtrip() {
    use gmark_plugin_media::rotate_preview_asset_clockwise;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("direct_2x3.png");
    let mut img = image::RgbaImage::new(2, 3);
    img.put_pixel(0, 0, Rgba([255, 0, 0, 255])); // red top-left
    img.put_pixel(1, 0, Rgba([0, 255, 0, 255])); // green top-right
    img.put_pixel(0, 2, Rgba([0, 0, 255, 128])); // semi-transparent blue bottom-left
    img.save(&path).expect("save png");

    let asset = load_image_preview_asset(&path).expect("decode direct png");
    assert_eq!((asset.width, asset.height), (2, 3));
    assert!(asset.has_transparency);
    assert_eq!(asset.format_label, Some("PNG"));
    assert!(matches!(asset.content, ImagePreviewContent::Direct(_)));
    assert!(asset.tile_source_ids().is_empty());

    let rotated = rotate_preview_asset_clockwise(&asset).expect("rotate in memory");
    assert_eq!((rotated.width, rotated.height), (3, 2));
    assert!(rotated.has_transparency);
    assert_eq!(rotated.format_label, Some("PNG"));
    let ImagePreviewContent::Direct(rot_img) = rotated.content else {
        panic!("expected Direct rotated image");
    };
    let raw = rot_img.as_bytes(0).expect("rotated BGRA bytes");
    // Original (0, 2) -> rotated (0, 0) in 90° CW; BGRA order for RGBA [0, 0, 255, 128] is [255, 0, 0, 128].
    assert_eq!(&raw[0..4], &[255, 0, 0, 128]);
    // Original (0, 0) -> rotated (2, 0); BGRA order for red [255, 0, 0, 255] is [0, 0, 255, 255].
    assert_eq!(&raw[8..12], &[0, 0, 255, 255]);
    // Original (1, 0) -> rotated (2, 1); BGRA order for green [0, 255, 0, 255] is [0, 255, 0, 255].
    assert_eq!(&raw[20..24], &[0, 255, 0, 255]);
}

/// Regression test for BUG-034: closing a tab mid-decode must not leak `IMAGE_ASSET_REFS` entries.
#[test]
fn image_asset_ref_guard_prevents_mid_decode_tab_close_leak() {
    use gmark_plugin_media::{
        ImageAssetKey, ImageAssetRefGuard, image_asset_entry_exists, image_asset_inflight_count,
        image_asset_ref_count, register_image_asset_tiles,
    };

    let key = ImageAssetKey {
        path: std::path::PathBuf::from("bug034-mid-decode.png"),
        modified_nanos: Some(123),
        file_len: Some(456),
        reload_gen: 7,
        rotation_quarters: 0,
    };

    let view_guard = ImageAssetRefGuard::acquire_view(key.clone());
    let inflight_guard = ImageAssetRefGuard::acquire_inflight(key.clone());
    assert_eq!(image_asset_ref_count(&key), 1);
    assert_eq!(image_asset_inflight_count(&key), 1);
    assert!(image_asset_entry_exists(&key));

    // Close tab mid-decode: view ref drops to 0 immediately while inflight guard stays tracked.
    drop(view_guard);
    assert_eq!(image_asset_ref_count(&key), 0);
    assert_eq!(image_asset_inflight_count(&key), 1);
    assert!(image_asset_entry_exists(&key));

    // Late tile registration after tab close must be ignored.
    register_image_asset_tiles(&key, &[101, 102]);

    // When the cancelled/finished decode future drops, the map entry is purged completely.
    drop(inflight_guard);
    assert_eq!(image_asset_ref_count(&key), 0);
    assert_eq!(image_asset_inflight_count(&key), 0);
    assert!(!image_asset_entry_exists(&key));
}
