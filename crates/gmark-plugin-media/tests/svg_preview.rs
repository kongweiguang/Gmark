// @author kongweiguang

//! Tests for `SvgPreviewView`, restricted `resvg` security boundaries, transparency backdrop
//! detection, `(path, revision)` raster caching, zoom, and switch-to-source handoff.

#[allow(dead_code)]
mod common;

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use gmark_plugin_media::{
    MAX_EMBEDDED_RASTER_SIDE, MediaHostHooks, MediaPaneItemHandle, SVG_PREVIEW_MAX_EDGE,
    SVG_PREVIEW_MAX_PIXELS, SvgPreviewView, SvgRasterCache, SvgRasterCacheKey,
    SvgSourceSwitchRequest, bounded_svg_raster_size, fit_svg_raster_size, parse_restricted_svg,
    svg_preview_raster_size,
};
use gmark_workbench::{CommandDispatchResult, DocumentCommand, PaneItemHandle, PaneItemId};
use gpui::{TestAppContext, px, size};

#[test]
fn restricted_svg_parser_enforces_security_and_raster_budgets() {
    let external = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">
        <image href="C:/private/oversized.png" width="8" height="8"/>
    </svg>"#;
    let err = parse_restricted_svg(external).expect_err("external image href must fail");
    assert!(err.to_string().contains("external image references"));

    let nested = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
        <image href="data:image/svg+xml;base64,PHN2Zy8+" width="1" height="1"/>
    </svg>"#;
    let err = parse_restricted_svg(nested).expect_err("nested svg data url must fail");
    assert!(err.to_string().contains("type is not allowed"));

    let valid_embedded = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
        <image href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=" width="1" height="1"/>
    </svg>"#;
    parse_restricted_svg(valid_embedded).expect("bounded embedded PNG remains allowed");

    let oversized_raster = image::RgbaImage::from_pixel(
        MAX_EMBEDDED_RASTER_SIDE + 1,
        1,
        image::Rgba([0, 128, 255, 255]),
    );
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(oversized_raster)
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("encode oversized PNG");
    let encoded = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    let hostile_svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\">\
         <image href=\"data:image/png;base64,{encoded}\" width=\"1\" height=\"1\"/>\
         </svg>"
    );
    let err = parse_restricted_svg(hostile_svg.as_bytes()).expect_err("oversized embedded raster");
    assert!(err.to_string().contains("embedded raster is invalid"));

    assert_eq!(
        svg_preview_raster_size(800.0, 400.0)
            .expect("2x scale")
            .scale,
        2.0
    );
    let bounded = bounded_svg_raster_size(
        100_000.0,
        50_000.0,
        2.0,
        SVG_PREVIEW_MAX_EDGE,
        SVG_PREVIEW_MAX_PIXELS,
    )
    .expect("bounded raster");
    assert!(bounded.width <= SVG_PREVIEW_MAX_EDGE);
    assert!(bounded.height <= SVG_PREVIEW_MAX_EDGE);
    assert!(u64::from(bounded.width) * u64::from(bounded.height) <= SVG_PREVIEW_MAX_PIXELS);
    let fitted = fit_svg_raster_size(100.0, 100.0, (320, 40), 4096, 16_777_216).expect("fit size");
    assert_eq!((fitted.width, fitted.height), (40, 40));
    assert!(svg_preview_raster_size(0.0, 100.0).is_err());
    assert!(svg_preview_raster_size(f32::NAN, 100.0).is_err());
}

#[test]
fn svg_raster_cache_hits_same_path_revision_and_invalidates_on_revision_change() {
    let mut cache = SvgRasterCache::new();
    let key_v1 = SvgRasterCacheKey {
        path: Some(PathBuf::from("icons/logo.svg")),
        revision: 1,
    };
    let key_v2 = SvgRasterCacheKey {
        path: Some(PathBuf::from("icons/logo.svg")),
        revision: 2,
    };

    let first = cache
        .get_or_rasterize(key_v1.clone(), common::transparent_svg_bytes())
        .expect("first rasterize");
    assert!(first.has_transparency);
    assert_eq!(cache.rasterize_count(), 1);
    assert_eq!(cache.hit_count(), 0);

    let second = cache
        .get_or_rasterize(key_v1.clone(), common::transparent_svg_bytes())
        .expect("cached hit");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(cache.rasterize_count(), 1);
    assert_eq!(cache.hit_count(), 1);

    let updated = cache
        .get_or_rasterize(key_v2, common::opaque_svg_bytes())
        .expect("revision 2 rasterize");
    assert!(!updated.has_transparency);
    assert_eq!(cache.rasterize_count(), 2);
}

#[gpui::test]
async fn transparent_svg_shows_checkerboard_and_opaque_svg_hides_it(cx: &mut TestAppContext) {
    common::init_test_app(cx);

    let (transparent_view, transparent_visual) = cx.add_window_view(|_window, cx| {
        SvgPreviewView::from_bytes(
            PaneItemId::new(),
            Some(PathBuf::from("transparent.svg")),
            common::transparent_svg_bytes(),
            1,
            None,
            MediaHostHooks::default(),
            cx,
        )
    });
    transparent_visual.simulate_resize(size(px(800.0), px(600.0)));
    transparent_visual.update(|window, cx| window.draw(cx).clear());

    assert_eq!(
        transparent_view.read_with(transparent_visual, |v, _| v.has_transparency()),
        Some(true)
    );
    assert!(
        transparent_visual
            .debug_bounds("media-transparency-backdrop")
            .is_some(),
        "transparent SVG must render the checkerboard backdrop"
    );
    assert!(
        transparent_visual
            .debug_bounds("svg-preview-zoom-toolbar")
            .is_some()
    );

    // Re-rendering with a new zoom keeps the exact same (path, revision) raster cache hit.
    transparent_view.update(transparent_visual, |v, cx| v.set_zoom(1.6, cx));
    transparent_visual.update(|window, cx| window.draw(cx).clear());
    assert_eq!(
        transparent_view.read_with(transparent_visual, |v, _| v
            .raster_cache()
            .rasterize_count()),
        1
    );
    assert!(
        transparent_view.read_with(transparent_visual, |v, _| v.raster_cache().hit_count()) >= 1
    );

    // Updating revision switches to opaque SVG, invalidating the cache and removing the backdrop.
    transparent_view.update(transparent_visual, |v, cx| {
        v.update_standalone_source(common::opaque_svg_bytes(), 2, cx);
    });
    transparent_visual.update(|window, cx| window.draw(cx).clear());
    assert_eq!(
        transparent_view.read_with(transparent_visual, |v, _| v.has_transparency()),
        Some(false)
    );
    assert_eq!(
        transparent_view.read_with(transparent_visual, |v, _| v
            .raster_cache()
            .rasterize_count()),
        2
    );
    assert!(
        transparent_visual
            .debug_bounds("media-transparency-backdrop")
            .is_none(),
        "opaque SVG must not render a checkerboard backdrop"
    );
}

#[gpui::test]
async fn svg_preview_exposes_switch_to_source_handoff_via_command_and_toolbar(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let captured: Arc<Mutex<Vec<SvgSourceSwitchRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_cb = Arc::clone(&captured);
    let hooks = MediaHostHooks {
        on_svg_switch_to_source: Some(Arc::new(move |request, _window, _cx| {
            if let Ok(mut guard) = captured_cb.lock() {
                guard.push(request);
            }
        })),
        ..MediaHostHooks::default()
    };

    let item_id = PaneItemId::new();
    let svg_path = PathBuf::from("diagrams/flow.svg");
    let (view, visual) = cx.add_window_view({
        let path = svg_path.clone();
        move |_window, cx| {
            SvgPreviewView::from_bytes(
                item_id,
                Some(path),
                common::transparent_svg_bytes(),
                1,
                None,
                hooks,
                cx,
            )
        }
    });
    visual.simulate_resize(size(px(900.0), px(640.0)));
    visual.update(|window, cx| window.draw(cx).clear());
    assert!(visual.debug_bounds("svg-preview-switch-source").is_some());

    let handle = MediaPaneItemHandle::svg(item_id, view.clone());
    visual.update(|window, cx| {
        view.update(cx, |v, cx| v.set_zoom(1.5, cx));
        let capabilities = handle.capabilities(cx);
        assert!(capabilities.read_only_forced);
        assert!(!capabilities.editable);
        assert!(capabilities.supports_view_modes);

        let result = handle.dispatch_command(
            DocumentCommand::SetViewMode("source".to_owned()),
            window,
            cx,
        );
        assert_eq!(result, CommandDispatchResult::Handled);
    });
    visual.run_until_parked();

    let requests = captured.lock().expect("lock captured").clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].item_id, item_id);
    assert_eq!(requests[0].path, Some(svg_path));
    assert_eq!(
        view.read_with(visual, |v, _| v.source_switch_requested_count()),
        1
    );

    // Also verify keyboard activation of the toolbar source-switch button.
    let switch_focus = view.read_with(visual, |v, _| v.source_switch_focus_handle().clone());
    visual.update(|window, _cx| window.focus(&switch_focus));
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(captured.lock().expect("lock captured").len(), 2);
}
