// @author kongweiguang

//! Tests for `SvgPreviewView`, restricted `resvg` security boundaries, transparency backdrop
//! detection, `(path, revision)` raster caching, zoom, and switch-to-source handoff.

#[allow(dead_code)]
use crate::common;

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
        "transparent SVG must render the checkerboard backdrop"
    );
    assert!(
        transparent_visual
            .debug_bounds("svg-preview-zoom-toolbar")
            .is_some()
    );

    // Re-rendering with a new zoom keeps the exact same (path, revision) raster cache hit.
    transparent_view.update(transparent_visual, |v, cx| v.set_zoom(1.6, cx));
    transparent_visual.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        transparent_view.read_with(transparent_visual, |v, _| v
            .raster_cache()
            .rasterize_count()),
        1
    );
    assert!(
        transparent_view.read_with(transparent_visual, |v, _| v.raster_cache().hit_count()) >= 1
    );

    // Updating revision switches to opaque SVG after the 120ms debounce, invalidating cache and removing backdrop.
    transparent_view.update(transparent_visual, |v, cx| {
        v.update_standalone_source(common::opaque_svg_bytes(), 2, cx);
    });
    transparent_visual.update(|window, cx| window.draw(cx).clear(cx));
    transparent_visual
        .background_executor
        .advance_clock(std::time::Duration::from_millis(150));
    transparent_visual.run_until_parked();
    transparent_visual.update(|window, cx| window.draw(cx).clear(cx));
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
    visual.update(|window, cx| window.draw(cx).clear(cx));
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
    visual.update(|window, cx| window.focus(&switch_focus, cx));
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(captured.lock().expect("lock captured").len(), 2);
}

#[gpui::test]
async fn svg_status_bar_matches_floating_actual_scale_and_reports_logical_dimensions(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let svg_720x280 = br##"<svg xmlns="http://www.w3.org/2000/svg" width="720" height="280" viewBox="0 0 720 280">
        <rect x="0" y="0" width="720" height="280" rx="16" fill="#2563eb"/>
    </svg>"##;

    let item_id = PaneItemId::new();
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SvgPreviewView::from_bytes(
            item_id,
            Some(PathBuf::from("sample.svg")),
            svg_720x280.as_slice(),
            1,
            None,
            MediaHostHooks::default(),
            cx,
        )
    });

    // Narrow viewport forces fit_scale < 1.0: inner width = 500 - 48 = 452 -> 452/720 ≈ 63%.
    visual.simulate_resize(size(px(500.0), px(400.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let handle = MediaPaneItemHandle::svg(item_id, view.clone());
    visual.update(|_window, cx| {
        let dimensions = view.read(cx).dimensions();
        assert_eq!(
            dimensions,
            Some((720, 280)),
            "SVG preview must expose logical SVG dimensions (720×280), not 2x raster dimensions"
        );

        let status = handle.status_bar_contribution(cx);
        let zoom_segment = status
            .custom_segments
            .iter()
            .find(|seg| seg.id.as_ref() == "media-zoom")
            .expect("media-zoom status bar segment");
        let dims_segment = status
            .custom_segments
            .iter()
            .find(|seg| seg.id.as_ref() == "media-dimensions")
            .expect("media-dimensions status bar segment");

        assert_eq!(dims_segment.label.as_ref(), "720×280");
        assert_ne!(
            zoom_segment.label.as_ref(),
            "100%",
            "status bar zoom must reflect actual fit×manual scale rather than raw 100% zoom multiplier"
        );
        let expected_pct = ((500.0_f32 - 48.0) / 720.0 * 100.0).round() as i32;
        assert_eq!(zoom_segment.label.as_ref(), format!("{expected_pct}%"));
    });

    // Adjusting manual zoom updates both actual scale and status bar percentage together.
    view.update(visual, |v, cx| v.set_zoom(1.5, cx));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.update(|_window, cx| {
        let status = handle.status_bar_contribution(cx);
        let zoom_segment = status
            .custom_segments
            .iter()
            .find(|seg| seg.id.as_ref() == "media-zoom")
            .expect("media-zoom status bar segment");
        let expected_pct = ((500.0_f32 - 48.0) / 720.0 * 1.5 * 100.0).round() as i32;
        assert_eq!(zoom_segment.label.as_ref(), format!("{expected_pct}%"));
    });
}

/// Regression test for BUG-034: `SvgRasterCache` must evict only the LRU entry on overflow
/// instead of flushing all cached entries.
#[test]
fn svg_raster_cache_evicts_lru_entry_instead_of_flushing_all() {
    let mut cache = SvgRasterCache::new();
    let make_key = |rev: u64| SvgRasterCacheKey {
        path: Some(PathBuf::from("lru.svg")),
        revision: rev,
    };

    for rev in 0..8_u64 {
        cache
            .get_or_rasterize(make_key(rev), common::opaque_svg_bytes())
            .expect("populate entry");
    }
    assert_eq!(cache.len(), 8);

    // Touch revision 0 so revision 1 becomes the least-recently-used entry.
    assert!(cache.get_cached(&make_key(0), 2).is_some());

    // Inserting revision 8 must evict only revision 1, keeping revision 0 and 2..=8.
    cache
        .get_or_rasterize(make_key(8), common::opaque_svg_bytes())
        .expect("insert 9th entry");
    assert_eq!(cache.len(), 8);
    assert!(cache.contains(&make_key(0)));
    assert!(!cache.contains(&make_key(1)));
    for rev in 2..=8_u64 {
        assert!(
            cache.contains(&make_key(rev)),
            "expected rev {rev} retained"
        );
    }
}

#[test]
fn unpremultiply_rgba_to_bgra_skips_opaque_and_unpremultiplies_semitransparent() {
    use gmark_plugin_media::unpremultiply_rgba_to_bgra;

    let mut opaque = vec![10_u8, 20, 30, 255];
    assert!(!unpremultiply_rgba_to_bgra(&mut opaque));
    assert_eq!(opaque, vec![30, 20, 10, 255]);

    let mut mixed = vec![
        10_u8, 20, 30, 255, // opaque
        99, 88, 77, 0, // fully transparent
        64, 32, 0, 128, // premultiplied semi-transparent
    ];
    assert!(unpremultiply_rgba_to_bgra(&mut mixed));
    assert_eq!(&mixed[0..4], &[30, 20, 10, 255]);
    assert_eq!(&mixed[4..8], &[0, 0, 0, 0]);
    let alpha = 128.0_f32 / 255.0;
    assert_eq!(mixed[8], 0);
    assert_eq!(mixed[9], (32.0_f32 / alpha).min(255.0) as u8);
    assert_eq!(mixed[10], (64.0_f32 / alpha).min(255.0) as u8);
    assert_eq!(mixed[11], 128);
}

#[test]
fn warm_svg_font_db_reuses_process_shared_font_database() {
    gmark_plugin_media::warm_svg_font_db();
    let first = gmark_ui::fonts::get_shared_font_database::<resvg::usvg::fontdb::Database>()
        .expect("shared fontdb must be initialized");
    gmark_plugin_media::warm_svg_font_db();
    let second = gmark_ui::fonts::get_shared_font_database::<resvg::usvg::fontdb::Database>()
        .expect("shared fontdb must remain cached");
    assert!(std::sync::Arc::ptr_eq(&first, &second));
}
