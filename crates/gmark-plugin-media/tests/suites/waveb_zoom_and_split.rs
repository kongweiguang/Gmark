// @author kongweiguang

//! Wave B regression tests for `gmark-plugin-media`:
//! - `Ctrl+=` / `Ctrl+-` / `Ctrl+0` keyboard zoom shortcuts in both SVG and raster image previews;
//! - `SvgPreviewView` mounted as the right child of a Split container responds cleanly to container
//!   width changes (both initial split mount and dynamic split divider resizing).

#[allow(dead_code)]
use crate::common;

use std::path::PathBuf;

use gmark_plugin_media::{ImagePreviewView, MediaHostHooks, SvgPreviewView};
use gmark_workbench::PaneItemId;
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, Render, Styled, TestAppContext,
    Window, div, prelude::*, px, size,
};
use image::{ImageBuffer, Rgba};

struct SplitSvgHost {
    left_width: f32,
    right_svg: Entity<SvgPreviewView>,
}

impl Render for SplitSvgHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("test-svg-split-host")
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(
                div()
                    .id("test-svg-split-left")
                    .w(px(self.left_width))
                    .h_full()
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .id("test-svg-split-right")
                    .debug_selector(|| "test-svg-split-right".to_owned())
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(self.right_svg.clone()),
            )
    }
}

#[gpui::test]
async fn ctrl_zoom_shortcuts_work_in_svg_and_image_previews(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let sample_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="400" viewBox="0 0 800 400">
        <rect x="0" y="0" width="800" height="400" fill="#2563eb"/>
    </svg>"##;

    // 1. SVG preview Ctrl+= / Ctrl+- / Ctrl+0.
    let (svg_view, svg_visual) = cx.add_window_view(move |_window, cx| {
        SvgPreviewView::from_bytes(
            PaneItemId::new(),
            Some(PathBuf::from("diagram.svg")),
            sample_svg.as_slice(),
            1,
            None,
            MediaHostHooks::default(),
            cx,
        )
    });
    svg_visual.simulate_resize(size(px(900.0), px(600.0)));
    svg_visual.update(|window, cx| {
        let handle = svg_view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
    });
    svg_visual.run_until_parked();

    let base_zoom = svg_view.read_with(svg_visual, |v, _| v.zoom());
    svg_visual.simulate_keystrokes("ctrl-=");
    let zoomed_in = svg_view.read_with(svg_visual, |v, _| v.zoom());
    assert!(
        zoomed_in > base_zoom,
        "Ctrl+= must zoom in SVG (before={base_zoom}, after={zoomed_in})"
    );

    svg_visual.simulate_keystrokes("ctrl--");
    let zoomed_out = svg_view.read_with(svg_visual, |v, _| v.zoom());
    assert!(
        zoomed_out < zoomed_in,
        "Ctrl+- must zoom out SVG (before={zoomed_in}, after={zoomed_out})"
    );

    svg_visual.simulate_keystrokes("ctrl-= ctrl-=");
    assert!(svg_view.read_with(svg_visual, |v, _| v.zoom()) > 1.05);
    svg_visual.simulate_keystrokes("ctrl-0");
    let reset_zoom = svg_view.read_with(svg_visual, |v, _| v.zoom());
    assert!(
        (reset_zoom - 1.0).abs() < 1e-4,
        "Ctrl+0 must reset SVG zoom to fit (1.0), got {reset_zoom}"
    );

    // 2. Raster image preview Ctrl+= / Ctrl+- / Ctrl+0.
    let dir = tempfile::tempdir().expect("tempdir");
    let png_path = dir.path().join("photo.png");
    ImageBuffer::from_pixel(640, 360, Rgba([16u8, 185, 129, 255]))
        .save(&png_path)
        .expect("write png");

    let (img_view, img_visual) = cx.add_window_view({
        let path = png_path.clone();
        move |_window, cx| ImagePreviewView::new(path, None, cx)
    });
    img_visual.simulate_resize(size(px(900.0), px(600.0)));
    img_visual.update(|window, cx| {
        let handle = img_view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
    });
    img_visual.run_until_parked();
    img_visual.update(|window, cx| window.draw(cx).clear(cx));

    let img_base = img_view.read_with(img_visual, |v, _| v.zoom());
    img_visual.simulate_keystrokes("ctrl-=");
    let img_in = img_view.read_with(img_visual, |v, _| v.zoom());
    assert!(
        img_in > img_base,
        "Ctrl+= must zoom in image (before={img_base}, after={img_in})"
    );

    img_visual.simulate_keystrokes("ctrl--");
    let img_out = img_view.read_with(img_visual, |v, _| v.zoom());
    assert!(
        img_out < img_in,
        "Ctrl+- must zoom out image (before={img_in}, after={img_out})"
    );

    img_visual.simulate_keystrokes("ctrl-= ctrl-=");
    assert!(img_view.read_with(img_visual, |v, _| v.zoom()) > 1.05);
    img_visual.simulate_keystrokes("ctrl-0");
    let img_reset = img_view.read_with(img_visual, |v, _| v.zoom());
    assert!(
        (img_reset - 1.0).abs() < 1e-4,
        "Ctrl+0 must reset image zoom to fit (1.0), got {img_reset}"
    );
}

#[gpui::test]
async fn svg_preview_in_split_right_pane_tracks_container_width_changes(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let wide_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="400" viewBox="0 0 1000 400">
        <rect x="0" y="0" width="1000" height="400" fill="#0ea5e9"/>
    </svg>"##;

    let (host, visual) = cx.add_window_view(move |_window, cx| {
        let right_svg = cx.new(|cx| {
            SvgPreviewView::from_bytes(
                PaneItemId::new(),
                Some(PathBuf::from("split.svg")),
                wide_svg.as_slice(),
                1,
                None,
                MediaHostHooks::default(),
                cx,
            )
        });
        SplitSvgHost {
            left_width: 600.0,
            right_svg,
        }
    });

    // Window is 1200x700; left pane is 600px -> right SVG split pane is 600px.
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let right_600 = visual
        .debug_bounds("test-svg-split-right")
        .expect("right split bounds");
    let content_600 = visual
        .debug_bounds("svg-preview-content")
        .expect("svg content bounds at 600px");
    let scale_600 = host.read_with(visual, |h, cx| h.right_svg.read(cx).actual_scale());
    assert!(
        f32::from(content_600.size.width) <= f32::from(right_600.size.width),
        "SVG canvas width {:?} must fit inside 600px split container {:?}",
        content_600.size.width,
        right_600.size.width
    );
    assert!(
        scale_600 < 0.65,
        "1000px SVG in 600px split container must scale down (<0.65), got {scale_600}"
    );

    // Narrow the right Split pane to 360px (left=840px).
    host.update(visual, |h, cx| {
        h.left_width = 840.0;
        cx.notify();
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let right_360 = visual
        .debug_bounds("test-svg-split-right")
        .expect("right split bounds at 360px");
    let content_360 = visual
        .debug_bounds("svg-preview-content")
        .expect("svg content bounds at 360px");
    let scale_360 = host.read_with(visual, |h, cx| h.right_svg.read(cx).actual_scale());
    assert!(
        f32::from(content_360.size.width) <= f32::from(right_360.size.width),
        "SVG canvas width {:?} must shrink to fit 360px split container {:?}",
        content_360.size.width,
        right_360.size.width
    );
    assert!(
        scale_360 < scale_600 - 0.15,
        "narrowing split pane must shrink actual_scale (600px={scale_600}, 360px={scale_360})"
    );

    // Widen the right Split pane to 840px (left=360px).
    host.update(visual, |h, cx| {
        h.left_width = 360.0;
        cx.notify();
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let scale_840 = host.read_with(visual, |h, cx| h.right_svg.read(cx).actual_scale());
    assert!(
        scale_840 > scale_600 + 0.15,
        "widening split pane must expand actual_scale (600px={scale_600}, 840px={scale_840})"
    );
}
