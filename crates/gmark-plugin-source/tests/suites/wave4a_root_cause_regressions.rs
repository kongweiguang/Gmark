// @author kongweiguang

//! Wave 4A GPUI regressions for wrapping, sticky scopes, and directed reading aids.

use crate::common;

use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_source::{SourceSurfaceConfig, SourceSurfaceView};
use gpui::{TestAppContext, VisualTestContext, px, size};
use tempfile::TempDir;

/// Draws enough frames for viewport bounds and variable-height measurements to converge.
fn draw_frames(cx: &mut VisualTestContext, frames: usize) {
    cx.update(|window, cx| {
        for _ in 0..frames {
            let _ = window.draw(cx);
        }
    });
    cx.run_until_parked();
}

#[gpui::test]
fn soft_wrap_propagates_narrow_pane_width_and_wraps_long_lines(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let text = format!("{}short\n", "wrapped content ".repeat(80));
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &text,
            SourceSurfaceConfig {
                soft_wrap: Some(true),
                folding_enabled: false,
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create wrapped source view")
    });

    visual.read(|cx| {
        let initial_w = view.read(cx).soft_wrap_text_width();
        assert!(
            initial_w == 0.0 || initial_w > 100.0,
            "an unmeasured first frame must not clamp width to 1px: {initial_w}"
        );
    });
    visual.simulate_resize(size(px(360.0), px(240.0)));
    draw_frames(visual, 4);

    visual.read(|cx| {
        let surface = view.read(cx);
        let wrap_width = surface.soft_wrap_text_width();
        assert!(wrap_width > 100.0, "real pane width must arrive: {wrap_width}");
        assert!(
            wrap_width <= 330.0,
            "360px window must lose row padding, scrollbar clearance, and gutter: {wrap_width}"
        );

        let long_line = surface.mounted_line(0).expect("long line mounted");
        let short_line = surface.mounted_line(1).expect("short line mounted");
        let long_line = long_line.read(cx);
        let short_line = short_line.read(cx);
        let layout_key = long_line.layout_cache_key().expect("shape long line");
        assert_eq!(layout_key.wrap_width_bits, Some(wrap_width.to_bits()));

        let long_bounds = long_line.last_bounds().expect("paint long line");
        let short_bounds = short_line.last_bounds().expect("paint short line");
        assert!(f32::from(long_bounds.size.width) <= wrap_width + 1.0);
        assert!(
            long_bounds.size.height > short_bounds.size.height * 2.0,
            "long line must occupy continuation rows inside the narrow pane: {long_bounds:?} vs {short_bounds:?}"
        );
    });
}

#[gpui::test]
fn soft_wrap_width_changes_preserve_logical_anchor_in_both_directions(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let text = (0..180)
        .map(|line| {
            format!(
                "line {line} with enough wrapped content to change height when the pane resizes and an outline opens\n"
            )
        })
        .collect::<String>();
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &text,
            SourceSurfaceConfig {
                soft_wrap: Some(true),
                folding_enabled: false,
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create resize source view")
    });
    visual.simulate_resize(size(px(720.0), px(360.0)));
    draw_frames(visual, 4);
    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(90, 0, cx);
    });
    draw_frames(visual, 4);

    let (anchor, wide_width) = visual.read(|cx| {
        let surface = view.read(cx);
        (surface.visible_top_line(), surface.soft_wrap_text_width())
    });
    assert!(anchor > 0, "test must begin away from the document start");

    visual.simulate_resize(size(px(360.0), px(360.0)));
    draw_frames(visual, 5);
    let (narrow_anchor, narrow_width) = visual.read(|cx| {
        let surface = view.read(cx);
        (surface.visible_top_line(), surface.soft_wrap_text_width())
    });
    assert!(narrow_width < wide_width);
    assert_eq!(
        narrow_anchor, anchor,
        "outline-open resize moved the logical anchor"
    );

    visual.simulate_resize(size(px(720.0), px(360.0)));
    draw_frames(visual, 5);
    visual.read(|cx| {
        assert_eq!(
            view.read(cx).visible_top_line(),
            anchor,
            "outline-close resize moved the logical anchor"
        );
    });
}

#[gpui::test]
fn live_sticky_headers_exclude_rust_import_blocks(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(
        &path,
        concat!(
            "use crate::render_rows::{\n    RenderRows,\n};\n\n",
            "fn main() {\n    let value = 1;\n    println!(\"{value}\");\n}\n",
        ),
    )
    .expect("write Rust fixture");
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open Rust source")
    });
    visual.simulate_resize(size(px(640.0), px(360.0)));
    draw_frames(visual, 3);

    visual.read(|cx| {
        let headers = view.read(cx).scope_headers();
        assert!(
            !headers.iter().any(|header| header.text.starts_with("use ")),
            "import block became a sticky scope: {headers:?}"
        );
        assert!(
            headers
                .iter()
                .any(|header| header.text.starts_with("fn main")),
            "real function scope was lost: {headers:?}"
        );
    });
}

#[gpui::test]
fn reversing_selection_recomputes_occurrences_for_the_new_head(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let source = concat!(
        "fn main() {\n",
        "    let result = compute + 1;\n",
        "    print(compute);\n",
        "    print(result);\n",
        "}\n",
    );
    let compute_start = source.find("compute").expect("first compute");
    let compute_end = compute_start + "compute".len();
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(&path, source).expect("write occurrence fixture");
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open occurrence source")
    });
    draw_frames(visual, 3);

    view.update_in(visual, |view, _window, cx| {
        let range = compute_start as u64..compute_end as u64;
        view.document()
            .set_selection(SourceSelection::from_range(range.clone(), false))
            .expect("set forward selection");
        view.refresh_reading_aids(cx);
        let first = view.mounted_line(1).expect("first occurrence row");
        let second = view.mounted_line(2).expect("second occurrence row");
        assert!(first.read(cx).occurrence_highlights().is_empty());
        assert!(second.read(cx).occurrence_highlights().is_empty());

        view.document()
            .set_selection(SourceSelection::from_range(range, true))
            .expect("reverse identical selection range");
        view.refresh_reading_aids(cx);
        assert!(
            !first.read(cx).occurrence_highlights().is_empty(),
            "reversed head must recompute occurrences at the identifier start"
        );
        assert!(!second.read(cx).occurrence_highlights().is_empty());
    });
}

#[gpui::test]
fn reversing_selection_reanchors_brackets_to_the_new_head(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let source = "fn main() { call(one); call(two); }\n";
    let first_open = source.find("call(").expect("first call") + "call".len();
    let second_open = source.rfind("call(").expect("second call") + "call".len();
    let first_close = source[first_open..].find(')').expect("first close") + first_open;
    let second_close = source[second_open..].find(')').expect("second close") + second_open;
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(&path, source).expect("write bracket fixture");
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open bracket source")
    });
    draw_frames(visual, 3);

    view.update_in(visual, |view, _window, cx| {
        let range = first_open as u64..second_open as u64;
        view.document()
            .set_selection(SourceSelection::from_range(range.clone(), false))
            .expect("set forward bracket selection");
        view.refresh_reading_aids(cx);
        let line = view.mounted_line(0).expect("bracket row");
        assert_eq!(
            line.read(cx).bracket_highlights(),
            &[second_open..second_open + 1, second_close..second_close + 1]
        );

        view.document()
            .set_selection(SourceSelection::from_range(range, true))
            .expect("reverse identical bracket range");
        view.refresh_reading_aids(cx);
        assert_eq!(
            line.read(cx).bracket_highlights(),
            &[first_open..first_open + 1, first_close..first_close + 1]
        );
    });
}
