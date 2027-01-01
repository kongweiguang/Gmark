// @author kongweiguang

//! Regression tests for non-overlapping top safe-area media toolbars, Fit calculation,
//! and SVG capability declarations (shared-lease vs standalone vs read-only raster).

#[allow(dead_code)]
use crate::common;

use std::path::PathBuf;

use gmark_application::OpenEntryPoint;
use gmark_document_core::LoadingPolicy;
use gmark_plugin_media::{
    ImagePreviewView, MEDIA_PREVIEW_PADDING, MEDIA_TOOLBAR_SAFE_HEIGHT, MediaHostHooks,
    MediaPaneItemHandle, MediaPluginFactory, MediaRouteOpenResult, MediaZoomAction, SvgPreviewView,
    compute_fit_stage_layout, compute_stage_layout_in_safe_viewport, parse_save_as_path_command,
    should_fit_image_height,
};
use gmark_workbench::{PaneItemHandle, PaneItemId};
use gpui::{AppContext as _, TestAppContext, px, size};
use image::{ImageBuffer, Rgba};

#[test]
fn fit_layout_reserves_toolbar_safe_height_and_handles_tall_images() {
    // 1030x740 simulates a 1280x820 window with a 250px workspace sidebar open.
    // A 600x800 SVG must scale down to fit the remaining height after MEDIA_TOOLBAR_SAFE_HEIGHT
    // and top/bottom padding (740 - 52 - 48 = 640px -> 640/800 = 0.8).
    let svg_layout = compute_stage_layout_in_safe_viewport(1030.0, 740.0, 600, 800, true, 1.0);
    let expected_height_scale =
        (740.0 - MEDIA_TOOLBAR_SAFE_HEIGHT - MEDIA_PREVIEW_PADDING * 2.0) / 800.0;
    assert!((svg_layout.fit_scale - expected_height_scale).abs() < 1e-4);
    assert!((svg_layout.actual_scale - expected_height_scale).abs() < 1e-4);
    assert!(svg_layout.center_canvas);

    // Same calculation directly against the scroll viewport (which already sits below the toolbar).
    let scroll_layout = compute_fit_stage_layout(
        1030.0,
        740.0 - MEDIA_TOOLBAR_SAFE_HEIGHT,
        600,
        800,
        0.0,
        true,
        1.0,
    );
    assert!((scroll_layout.fit_scale - svg_layout.fit_scale).abs() < 1e-5);

    // Normal aspect images fit both width and safe height; ultra-tall strips fit width.
    assert!(should_fit_image_height(800, 600));
    assert!(should_fit_image_height(600, 1200));
    assert!(!should_fit_image_height(1537, 63_671));

    let strip_layout = compute_stage_layout_in_safe_viewport(
        1030.0,
        740.0,
        1537,
        63_671,
        should_fit_image_height(1537, 63_671),
        1.0,
    );
    let expected_width_scale = (1030.0 - MEDIA_PREVIEW_PADDING * 2.0) / 1537.0;
    assert!((strip_layout.fit_scale - expected_width_scale).abs() < 1e-4);

    // Save As path parser trims whitespace and rejects empty payloads.
    assert_eq!(
        parse_save_as_path_command("document:save_as_path: C:/tmp/copy.svg "),
        Some(PathBuf::from("C:/tmp/copy.svg"))
    );
    assert_eq!(
        parse_save_as_path_command("document:save_as_path:   "),
        None
    );
    assert_eq!(parse_save_as_path_command("other:cmd"), None);
}

#[gpui::test]
async fn svg_and_image_toolbars_never_overlap_canvas_in_fit_actual_size_or_zoomed_modes(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let sample_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="720" height="280" viewBox="0 0 720 280">
        <rect x="0" y="0" width="720" height="280" rx="16" fill="#1e3a8a"/>
    </svg>"##;

    // 1. SVG preview at 1030x740 (1280x820 window with 250px sidebar) and narrow 500x400 window.
    let (svg_view, svg_visual) = cx.add_window_view(move |_window, cx| {
        SvgPreviewView::from_bytes(
            PaneItemId::new(),
            Some(PathBuf::from("sample.svg")),
            sample_svg.as_slice(),
            1,
            None,
            MediaHostHooks::default(),
            cx,
        )
    });
    for (w, h) in [(1030.0, 740.0), (500.0, 400.0)] {
        svg_visual.simulate_resize(size(px(w), px(h)));
        svg_visual.update(|window, cx| window.draw(cx).clear(cx));

        for action in [
            MediaZoomAction::FitWidth,
            MediaZoomAction::ActualSize,
            MediaZoomAction::ZoomIn,
        ] {
            svg_view.update(svg_visual, |v, cx| {
                v.apply_zoom_action_with_last_fit(action, cx);
            });
            svg_visual.update(|window, cx| window.draw(cx).clear(cx));
            let toolbar = svg_visual
                .debug_bounds("svg-preview-zoom-toolbar")
                .expect("svg toolbar bounds");
            let content = svg_visual
                .debug_bounds("svg-preview-content")
                .expect("svg content bounds");
            assert!(
                content.top() >= toolbar.bottom(),
                "SVG toolbar (bottom={:?}) must never overlap SVG canvas (top={:?}) at {w}x{h} ({action:?})",
                toolbar.bottom(),
                content.top()
            );
        }
    }

    // 2. Raster image preview at 1030x740 in Fit and 100% modes.
    let dir = tempfile::tempdir().expect("tempdir");
    let png_path = dir.path().join("diagram.png");
    ImageBuffer::from_pixel(640, 360, Rgba([30u8, 64, 175, 255]))
        .save(&png_path)
        .expect("write png");

    let (img_view, img_visual) = cx.add_window_view({
        let path = png_path.clone();
        move |_window, cx| ImagePreviewView::new(path, None, cx)
    });
    img_visual.simulate_resize(size(px(1030.0), px(740.0)));
    img_visual.update(|window, cx| window.draw(cx).clear(cx));
    img_visual.run_until_parked();
    img_visual.update(|window, cx| window.draw(cx).clear(cx));

    for action in [MediaZoomAction::FitWidth, MediaZoomAction::ActualSize] {
        img_view.update(img_visual, |v, cx| {
            v.apply_zoom_action_with_last_fit(action, cx);
        });
        img_visual.update(|window, cx| window.draw(cx).clear(cx));
        let toolbar = img_visual
            .debug_bounds("image-preview-zoom-toolbar")
            .expect("image toolbar bounds");
        let content = img_visual
            .debug_bounds("image-preview-content")
            .expect("image content bounds");
        assert!(
            content.top() >= toolbar.bottom(),
            "image toolbar (bottom={:?}) must never overlap image canvas (top={:?}) ({action:?})",
            toolbar.bottom(),
            content.top()
        );
    }
}

#[gpui::test]
async fn svg_capabilities_match_shared_lease_vs_standalone_and_raster_read_only(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let svg_path = dir.path().join("editable.svg");
    let png_path = dir.path().join("photo.png");
    std::fs::write(&svg_path, common::transparent_svg_bytes()).expect("write svg");
    common::write_opaque_png(&png_path);

    let router = common::build_test_open_router(None);
    let policy = LoadingPolicy::default();
    let factory = MediaPluginFactory::new();

    let svg_outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &svg_path, policy);
    let png_outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &png_path, policy);

    cx.update(|cx| {
        // Shared-lease SVG opened via OpenRouter must advertise saveable & same-document split.
        let MediaRouteOpenResult::Opened(shared_svg) =
            factory.open_from_route(svg_outcome, None, None, cx)
        else {
            panic!("expected shared SVG handle");
        };
        let shared_caps = shared_svg.capabilities(cx);
        assert!(shared_caps.saveable, "shared-lease SVG must be saveable");
        assert!(
            shared_caps.can_split_same_document,
            "shared-lease SVG must allow same-document split"
        );
        assert!(shared_caps.supports_view_modes);
        assert!(
            !shared_caps.read_only_forced,
            "shared-lease SVG must not force read-only (blocks Save gate)"
        );
        assert!(!shared_caps.editable);
        assert!(!shared_svg.status_bar_contribution(cx).read_only);

        // Standalone byte-only SVG has no DocumentLease so it stays non-saveable & read-only.
        let standalone_view = cx.new(|cx| {
            SvgPreviewView::from_bytes(
                PaneItemId::new(),
                Some(svg_path.clone()),
                common::transparent_svg_bytes(),
                1,
                None,
                MediaHostHooks::default(),
                cx,
            )
        });
        let standalone_svg = MediaPaneItemHandle::svg(PaneItemId::new(), standalone_view);
        let standalone_caps = standalone_svg.capabilities(cx);
        assert!(!standalone_caps.saveable);
        assert!(standalone_caps.can_split_same_document);
        assert!(standalone_caps.supports_view_modes);
        assert!(standalone_caps.read_only_forced);
        assert!(standalone_svg.status_bar_contribution(cx).read_only);

        // Raster image remains strictly read-only & non-saveable.
        let MediaRouteOpenResult::Opened(image_handle) =
            factory.open_from_route(png_outcome, None, None, cx)
        else {
            panic!("expected image handle");
        };
        let image_caps = image_handle.capabilities(cx);
        assert!(!image_caps.saveable);
        assert!(!image_caps.can_split_same_document);
        assert!(image_caps.read_only_forced);
        assert!(image_handle.status_bar_contribution(cx).read_only);
    });
}
