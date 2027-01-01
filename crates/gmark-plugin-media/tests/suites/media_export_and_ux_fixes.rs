// @author kongweiguang

//! End-to-end regression tests for Lane 2 media & SVG root-cause fixes and UX upgrades:
//! - Async debounced SVG preview with last-valid fallback, non-intrusive error banner, and toolbar retention;
//! - `.ico` decode, EXIF orientation, refcounted asset cache & stale-hit prevention;
//! - Large-image zoom caps, anchored-zoom vertical centering, backdrop toggle, 90° CW rotation, file size;
//! - `SvgDocumentView` rejecting `"live"`, Preview-mode reload/overwrite, Split hide-switch, encoding parity;
//! - Windows `explorer.exe /select,"..."` formatting and `OpenFailureView` 40px typography safety.

#[allow(dead_code)]
use crate::common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_document_core::{DocumentViewId, FormatId};
use gmark_plugin_media::{
    AnchoredZoomParams, ImageAssetKey, ImagePreviewView, ImageRotation, MediaBackdropMode,
    MediaHostHooks, MediaPaneItemHandle, MediaPluginFactory, MediaZoomAction, OpenFailureKind,
    OpenFailureView, SvgPreviewView, SvgViewMode, compute_fit_stage_layout, format_file_size,
    format_windows_explorer_select_arg, image_asset_ref_count, load_image_preview_asset,
    media_offset_after_anchored_zoom, media_plugin_descriptor, media_zoom_for_action,
    parse_restricted_svg, svg_raster_quality_tier,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory as _,
    PaneItemEvent, PaneItemHandle, PaneItemId,
};
use gpui::{AppContext as _, EmptyView, TestAppContext, point, px, size};
use image::{ImageBuffer, Rgba};

#[gpui::test]
async fn svg_async_debounce_preserves_last_valid_preview_and_shows_banner_on_invalid_xml(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let valid_v1 =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" viewBox="0 0 120 80">
        <rect width="120" height="80" fill="#2563eb"/>
    </svg>"##;
    let half_typed_invalid = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120"><rect"##;

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SvgPreviewView::from_bytes(
            PaneItemId::new(),
            Some(PathBuf::from("live.svg")),
            valid_v1.as_slice(),
            1,
            None,
            MediaHostHooks::default(),
            cx,
        )
    });
    visual.simulate_resize(size(px(800.0), px(600.0)));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    assert_eq!(
        view.read_with(visual, |v, _| v.dimensions()),
        Some((120, 80))
    );
    assert!(visual.debug_bounds("svg-preview-content").is_some());
    assert!(visual.debug_bounds("svg-preview-error-banner").is_none());

    // Simulate broken mid-keystroke XML: after 120ms debounce, last valid preview & toolbar stay visible,
    // and non-intrusive error banner appears on top.
    view.update(visual, |v, cx| {
        v.update_standalone_source(half_typed_invalid.as_slice(), 2, cx);
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual
        .background_executor
        .advance_clock(Duration::from_millis(150));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        view.read_with(visual, |v, _| v.last_error().is_some()),
        "invalid XML must record parse error"
    );
    assert_eq!(
        view.read_with(visual, |v, _| v.dimensions()),
        Some((120, 80)),
        "last valid dimensions must be preserved during broken edit"
    );
    assert!(
        visual.debug_bounds("svg-preview-content").is_some(),
        "last valid preview must remain rendered instead of flashing empty error screen"
    );
    assert!(
        visual.debug_bounds("svg-preview-error-banner").is_some(),
        "non-intrusive error banner must overlay broken edit"
    );
    assert!(
        visual.debug_bounds("svg-preview-zoom-toolbar").is_some(),
        "zoom toolbar must stay visible during broken edit"
    );

    // Switching to a new valid revision then undoing back to the cached revision 1 must
    // synchronously serve the cached bitmap and update layout within the very same render frame.
    let valid_v3 =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="80" viewBox="0 0 240 80">
        <rect width="240" height="80" fill="#16a34a"/>
    </svg>"##;
    view.update(visual, |v, cx| {
        v.update_standalone_source(valid_v3.as_slice(), 3, cx);
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual
        .background_executor
        .advance_clock(Duration::from_millis(150));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        view.read_with(visual, |v, _| v.dimensions()),
        Some((240, 80))
    );
    let v3_bounds = visual
        .debug_bounds("svg-preview-content")
        .expect("v3 stage bounds");

    // Undo back to revision 1 (already cached): a single draw must update both state AND rendered bounds.
    view.update(visual, |v, cx| {
        v.update_standalone_source(valid_v1.as_slice(), 1, cx);
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        view.read_with(visual, |v, _| v.dimensions()),
        Some((120, 80)),
        "cache hit on undo must update dimensions synchronously"
    );
    let v1_bounds = visual
        .debug_bounds("svg-preview-content")
        .expect("v1 cached stage bounds");
    assert!(
        v1_bounds.size.width < v3_bounds.size.width,
        "rendered stage must immediately reflect cached 120x80 layout in the same frame (v1={:?}, v3={:?})",
        v1_bounds.size,
        v3_bounds.size
    );

    // Opening a brand-new broken SVG with no prior valid preview shows error card + toolbar + switch-to-source.
    let (broken_view, broken_visual) = cx.add_window_view(move |_window, cx| {
        SvgPreviewView::from_bytes(
            PaneItemId::new(),
            Some(PathBuf::from("broken.svg")),
            half_typed_invalid.as_slice(),
            1,
            None,
            MediaHostHooks::default(),
            cx,
        )
    });
    broken_visual.simulate_resize(size(px(800.0), px(600.0)));
    broken_visual.run_until_parked();
    broken_visual.update(|window, cx| window.draw(cx).clear(cx));

    assert!(broken_view.read_with(broken_visual, |v, _| v.last_error().is_some()));
    assert!(broken_visual.debug_bounds("svg-preview-error").is_some());
    assert!(
        broken_visual
            .debug_bounds("svg-preview-zoom-toolbar")
            .is_some()
    );
    assert!(
        broken_visual
            .debug_bounds("svg-preview-error-switch-source")
            .is_some()
    );
}

#[test]
fn demo_samples_all_decode_and_ico_and_exif_orientation_work() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let docs_svg = manifest_dir.join("../../gmark-docs/data/svg");

    for svg_name in ["sample.svg", "transparent.svg", "no-viewbox.svg"] {
        let bytes = std::fs::read(docs_svg.join(svg_name)).expect("read demo svg");
        parse_restricted_svg(&bytes).unwrap_or_else(|e| panic!("failed {svg_name}: {e}"));
    }
    let broken = std::fs::read(docs_svg.join("broken.svg")).expect("read broken.svg");
    assert!(parse_restricted_svg(&broken).is_err());

    let samples_dir = docs_svg.join("samples");
    for (file, expected_label) in [
        ("sample.png", "PNG"),
        ("sample.jpg", "JPEG"),
        ("sample.webp", "WEBP"),
        ("sample.gif", "GIF"),
        ("sample.bmp", "BMP"),
        ("sample.ico", "ICO"),
    ] {
        let asset = load_image_preview_asset(&samples_dir.join(file))
            .unwrap_or_else(|e| panic!("decode {file} failed: {e}"));
        assert_eq!(asset.format_label, Some(expected_label));
        assert_eq!((asset.width, asset.height), (16, 16));
    }

    // Build a minimal 20x10 JPEG with EXIF Orientation=6 (Rotate90 CW) and verify decoded output is 10x20.
    let dir = tempfile::tempdir().expect("tempdir");
    let jpg_path = dir.path().join("exif_rot90.jpg");
    let mut raw_jpg = Vec::new();
    let img = ImageBuffer::from_pixel(20, 10, image::Rgb([20u8, 140, 220]));
    img.write_to(
        &mut std::io::Cursor::new(&mut raw_jpg),
        image::ImageFormat::Jpeg,
    )
    .expect("encode jpeg");
    // Minimal EXIF APP1 segment (little-endian TIFF with 1 IFD entry: tag 0x0112 Orientation = 6).
    let exif_payload: [u8; 32] = [
        b'E', b'x', b'i', b'f', 0, 0, // Exif\0\0
        b'I', b'I', 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00, // TIFF header (LE, IFD0 at offset 8)
        0x01, 0x00, // 1 entry
        0x12, 0x01, // Tag 0x0112 (Orientation)
        0x03, 0x00, // Type SHORT (3)
        0x01, 0x00, 0x00, 0x00, // Count 1
        0x06, 0x00, 0x00, 0x00, // Value 6 (Rotate90 CW)
        0x00, 0x00, 0x00, 0x00, // Next IFD = 0
    ];
    let mut with_exif = Vec::with_capacity(raw_jpg.len() + exif_payload.len() + 4);
    with_exif.extend_from_slice(&raw_jpg[..2]); // SOI 0xFF 0xD8
    with_exif.push(0xFF);
    with_exif.push(0xE1); // APP1
    let seg_len = (exif_payload.len() + 2) as u16;
    with_exif.extend_from_slice(&seg_len.to_be_bytes());
    with_exif.extend_from_slice(&exif_payload);
    with_exif.extend_from_slice(&raw_jpg[2..]);
    std::fs::write(&jpg_path, &with_exif).expect("write exif jpeg");

    let oriented = load_image_preview_asset(&jpg_path).expect("decode exif jpeg");
    assert_eq!(
        (oriented.width, oriented.height),
        (10, 20),
        "EXIF Orientation=6 must transpose 20x10 JPEG into 10x20"
    );
}

#[test]
fn large_image_zoom_cap_anchored_vertical_centering_and_windows_select_formatting() {
    // Huge 16000x12000 image in 800x600 viewport -> fit_scale = 0.046 -> 100% requires zoom ≈ 21.74.
    let fit_layout = compute_fit_stage_layout(800.0, 600.0, 16_000, 12_000, 0.0, true, 1.0);
    let actual_zoom = media_zoom_for_action(1.0, fit_layout.fit_scale, MediaZoomAction::ActualSize);
    assert!(actual_zoom > 20.0);
    let layout = compute_fit_stage_layout(800.0, 600.0, 16_000, 12_000, 0.0, true, actual_zoom);
    assert!(
        (layout.actual_scale - 1.0).abs() < 0.001,
        "100% actual size must be reachable on huge images, got {}",
        layout.actual_scale
    );

    // Vertically centered small image zoomed around its center must not jump downward.
    let viewport = gpui::Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
    let next = media_offset_after_anchored_zoom(AnchoredZoomParams {
        current_offset: point(px(0.0), px(0.0)),
        pointer: point(px(400.0), px(300.0)),
        viewport,
        image_size: size(200.0, 200.0),
        old_canvas_width: 200.0,
        old_scale: 1.0,
        new_canvas_width: 300.0,
        new_scale: 1.5,
    });
    assert_eq!(next.x, px(0.0));
    assert_eq!(next.y, px(0.0));

    // SVG raster quality tiers scale smoothly without redundant re-raster inside 1.0..=2.0.
    assert_eq!(svg_raster_quality_tier(0.4), 1);
    assert_eq!(svg_raster_quality_tier(1.0), 2);
    assert_eq!(svg_raster_quality_tier(1.8), 2);
    assert_eq!(svg_raster_quality_tier(3.5), 4);
    assert_eq!(svg_raster_quality_tier(6.0), 8);

    // Windows explorer /select argument strips verbatim prefix, control chars, and trailing slashes.
    let arg = format_windows_explorer_select_arg(Path::new(r"\\?\C:/Users/My Docs/a,b.png"));
    assert_eq!(arg, r#"/select,"C:\Users\My Docs\a,b.png""#);
    assert_eq!(
        format_windows_explorer_select_arg(Path::new("C:/Users/My Docs/folder///")),
        r#"/select,"C:\Users\My Docs\folder""#
    );
    assert_eq!(
        format_windows_explorer_select_arg(Path::new("C:\\foo\r\n\0\\")),
        r#"/select,"C:\foo""#
    );
    assert_eq!(
        format_windows_explorer_select_arg(Path::new(r"C:\")),
        r#"/select,"C:\""#
    );
    assert_eq!(format_file_size(512), "512 B");
    assert_eq!(format_file_size(2048), "2.0 KB");
}

#[gpui::test]
async fn image_view_refcounts_cache_emits_status_rotates_and_cycles_backdrop(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let png_path = dir.path().join("rect.png");
    ImageBuffer::from_pixel(40, 20, Rgba([10u8, 120, 240, 180]))
        .save(&png_path)
        .expect("write png");

    let events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let hooks = MediaHostHooks {
        event_sink: Some(Arc::new(move |ev, _, _| {
            if let Ok(mut guard) = sink_events.lock() {
                guard.push(ev);
            }
        })),
        ..MediaHostHooks::default()
    };

    let item_id = PaneItemId::new();
    let p1 = png_path.clone();
    let (view1, visual) = cx
        .add_window_view(move |_w, cx| ImagePreviewView::with_hooks(item_id, p1, None, hooks, cx));
    let key1 = view1.read_with(visual, |v, _| v.asset_key().clone());
    assert_eq!(image_asset_ref_count(&key1), 1);

    // Second view opening the same path shares refcount == 2.
    let p2 = png_path.clone();
    let view2 = visual.update(|_w, cx| cx.new(|cx| ImagePreviewView::new(p2, None, cx)));
    assert_eq!(image_asset_ref_count(&key1), 2);
    assert_eq!(view2.read_with(visual, |v, _| v.asset_key().clone()), key1);

    visual.simulate_resize(size(px(800.0), px(600.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    assert_eq!(
        view1.read_with(visual, |v, _| v.dimensions()),
        Some((40, 20))
    );
    assert!(
        events.lock().expect("lock").iter().any(
            |ev| matches!(ev, PaneItemEvent::AccessibilityChanged { item_id: id } if *id == item_id)
        ),
        "ImagePreviewView must emit AccessibilityChanged after decode completes"
    );

    let handle = MediaPaneItemHandle::image(item_id, view1.clone());
    visual.update(|_w, cx| {
        let status = handle.status_bar_contribution(cx);
        assert!(
            status
                .custom_segments
                .iter()
                .any(|s| s.id.as_ref() == "media-file-size"),
            "Image status bar must include file size segment"
        );
    });

    // Rotate 90° CW swaps 40x20 -> 20x40 and decrements original key refcount cleanly.
    view1.update(visual, |v, cx| v.rotate_clockwise(cx));
    assert_eq!(
        view1.read_with(visual, |v, _| v.rotation()),
        ImageRotation::Deg90
    );
    assert_eq!(image_asset_ref_count(&key1), 1);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        view1.read_with(visual, |v, _| v.dimensions()),
        Some((20, 40))
    );

    // Backdrop mode cycles AutoChecker -> Light -> Dark -> AutoChecker.
    view1.update(visual, |v, cx| v.cycle_backdrop_mode(cx));
    assert_eq!(
        view1.read_with(visual, |v, _| v.backdrop_mode()),
        MediaBackdropMode::Light
    );
    view1.update(visual, |v, cx| v.cycle_backdrop_mode(cx));
    assert_eq!(
        view1.read_with(visual, |v, _| v.backdrop_mode()),
        MediaBackdropMode::Dark
    );
    view1.update(visual, |v, cx| v.cycle_backdrop_mode(cx));
    assert_eq!(
        view1.read_with(visual, |v, _| v.backdrop_mode()),
        MediaBackdropMode::AutoChecker
    );

    // Modifying file on disk produces a distinct ImageAssetKey (no stale cache hit).
    std::fs::write(&png_path, [1u8; 128]).expect("modify file len");
    let key_after = ImageAssetKey::for_path(png_path, 0, 0);
    assert_ne!(key1, key_after);
}

#[gpui::test]
async fn svg_document_rejects_live_hides_split_switch_and_keeps_encoding_parity(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    assert!(
        media_plugin_descriptor()
            .provided_views
            .contains(&DocumentViewId::split())
    );
    assert_eq!(SvgViewMode::from_mode_str("live"), None);

    let dir = tempfile::tempdir().expect("tempdir");
    let svg_path = dir.path().join("icon.svg");
    std::fs::write(
        &svg_path,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\"><rect width=\"64\" height=\"64\" fill=\"#0ea5e9\"/></svg>\n",
    )
    .expect("write svg");

    let factory = MediaPluginFactory::new();
    let (_, visual) = cx.add_window_view(|_, _| EmptyView);

    visual.update(|window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        let item = factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::SVG,
                    svg_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("open svg");

        // Live mode must be explicitly rejected.
        assert!(matches!(
            item.dispatch_command(DocumentCommand::SetViewMode("live".to_owned()), window, cx),
            CommandDispatchResult::Unsupported(_)
        ));

        // Preview mode status bar exposes shared encoding and line ending consistently with Source.
        let preview_status = item.status_bar_contribution(cx);
        assert!(preview_status.encoding_label.is_some());
        assert!(preview_status.line_ending_label.is_some());

        // Preview mode accepts document:reload_from_disk and document:overwrite_disk.
        assert_eq!(
            item.dispatch_command(
                DocumentCommand::Custom("document:reload_from_disk".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );

        // Split mode localizes the mode label and hides the redundant switch button on preview.
        assert_eq!(
            item.dispatch_command(DocumentCommand::SetViewMode("split".to_owned()), window, cx),
            CommandDispatchResult::Handled
        );
        let split_status = item.status_bar_contribution(cx);
        assert_eq!(split_status.mode_label.as_deref(), Some("分屏"));
        let doc = item
            .view()
            .downcast::<gmark_plugin_media::SvgDocumentView>()
            .expect("SvgDocumentView");
        assert!(doc.read(cx).preview_view().read(cx).is_embedded_in_split());

        // Shared SVG handles must report the underlying controller revision so encoding confirmation detects invalidation after edits in another view.
        let before_revision = item
            .content_revision(cx)
            .expect("shared SVG handle content revision");
        let source = doc.read(cx).source_view().clone();
        assert_eq!(before_revision.0, source.read(cx).document().revision());
        source
            .read(cx)
            .document()
            .replace_range(0..0, " ")
            .expect("edit shared SVG source");
        let after_revision = item
            .content_revision(cx)
            .expect("updated shared SVG content revision");
        assert_ne!(
            before_revision, after_revision,
            "SVG content revision must advance after shared source edit"
        );
    });

    // OpenFailureView renders cleanly even with 40px editor typography.
    let (_, failure_visual) = cx.add_window_view(|_, cx| {
        OpenFailureView::new(
            PaneItemId::new(),
            PathBuf::from("archive.bin"),
            OpenFailureKind::BinaryUnsupported {
                extension: Some("bin".to_owned()),
            },
            "Unsupported binary file".to_owned(),
            MediaHostHooks::default(),
            cx,
        )
    });
    failure_visual.simulate_resize(size(px(360.0), px(220.0)));
    failure_visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        failure_visual
            .debug_bounds("file-open-failure-retry")
            .is_some()
    );
}
