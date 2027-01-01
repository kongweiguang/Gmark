// @author kongweiguang

//! Regression tests for `gmark-plugin-media`:
//! - Raster image status bar exposes real format name (`PNG`/`JPEG`/`WEBP`/`GIF`);
//! - Stage layout centers raster images vertically as well as horizontally when fitting viewport;
//! - `OPEN_FAILURE` `DocumentOpenRequest` preserves real failure reason & kind from `view_state`.

#[allow(dead_code)]
use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::FormatId;
use gmark_plugin_media::{
    MediaPluginFactory, compute_fit_stage_layout, image_decode::image_format_label_from_path,
};
use gmark_workbench::{DocumentOpenRequest, DocumentPluginFactory as _};
use gpui::{EmptyView, TestAppContext};
use tempfile::TempDir;

#[test]
fn raster_stage_layout_centers_vertically_when_image_fits_viewport() {
    let fitted = compute_fit_stage_layout(1000.0, 700.0, 400, 300, 0.0, true, 1.0);
    assert!(fitted.center_canvas);
    assert!(fitted.center_canvas_vertically);
    assert!((fitted.canvas_height - 300.0).abs() < 0.01);

    let tall_zoomed = compute_fit_stage_layout(1000.0, 400.0, 400, 300, 0.0, true, 3.0);
    assert!(
        !tall_zoomed.center_canvas_vertically,
        "vertically overflowing zoomed canvas must top-align for natural scrolling"
    );
}

#[test]
fn image_format_label_maps_supported_extensions() {
    assert_eq!(image_format_label_from_path("a.png".as_ref()), Some("PNG"));
    assert_eq!(image_format_label_from_path("a.jpg".as_ref()), Some("JPEG"));
    assert_eq!(
        image_format_label_from_path("a.JPEG".as_ref()),
        Some("JPEG")
    );
    assert_eq!(
        image_format_label_from_path("a.webp".as_ref()),
        Some("WEBP")
    );
    assert_eq!(image_format_label_from_path("a.gif".as_ref()), Some("GIF"));
    assert_eq!(image_format_label_from_path("a.bmp".as_ref()), Some("BMP"));
    assert_eq!(image_format_label_from_path("a.txt".as_ref()), None);
}

#[gpui::test]
fn image_status_bar_reports_format_and_open_failure_preserves_real_reason(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let png_path = dir.path().join("photo.png");
    common::write_opaque_png(&png_path);
    let bin_path = dir.path().join("archive.zip");

    let factory = MediaPluginFactory::new();
    let (_, visual_cx) = cx.add_window_view(|_, _| EmptyView);

    visual_cx.update(|window, cx| {
        let image_item = factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::IMAGE,
                    png_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("create image item");
        let status = image_item.status_bar_contribution(cx);
        assert_eq!(status.language_label.as_deref(), Some("PNG"));

        let mut failure_req = DocumentOpenRequest::for_path(
            FormatId::OPEN_FAILURE,
            bin_path.clone(),
            OpenEntryPoint::WorkspaceTree,
        );
        failure_req.view_state = Some(WorkspaceSessionPaneViewState {
            view_mode: Some("preview".to_owned()),
            table_layout: Some(serde_json::json!({
                "plugin": "gmark.media",
                "version": 1,
                "kind": "open_failure",
                "failure_kind": { "binary_unsupported": { "extension": "zip" } },
                "failure_message": "Unsupported binary file type '.zip'"
            })),
            ..WorkspaceSessionPaneViewState::default()
        });
        let failure_item = gmark_plugin_media::OpenFailurePluginFactory::new()
            .create_item(failure_req, window, cx)
            .expect("create failure item");
        let snapshot = failure_item.accessibility_snapshot(cx);
        assert_eq!(
            snapshot.error.as_deref(),
            Some("Unsupported binary file type '.zip'")
        );
        let failure_status = failure_item.status_bar_contribution(cx);
        assert_eq!(
            failure_status.custom_segments[0].tooltip.as_deref(),
            Some("Unsupported binary file type '.zip'")
        );
    });
}
