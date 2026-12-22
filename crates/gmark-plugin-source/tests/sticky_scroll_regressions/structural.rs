// @author kongweiguang

//! Structural index complexity, occlusion, and stale-mount regressions for Sticky Scroll.

use std::fmt::Write as _;

use gmark_document_core::FormatId;
use gmark_plugin_source::{
    FoldProjectionIndex, FoldRegion, PlacedStickyRow, SourceSurfaceConfig, SourceSurfaceView,
};
use gmark_source_tools::{ScopeHeader, SourceLanguage};
use gpui::{TestAppContext, px, size};
use tempfile::TempDir;

use super::{common, draw_frames};

#[gpui::test]
fn caret_navigation_avoids_sticky_overlay_occlusion(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("Nav.java");
    let mut java = String::from("public class Nav {\n    public void work() {\n");
    for i in 0..120 {
        let _ = writeln!(java, "        int item_{i} = {i};");
    }
    java.push_str("    }\n}\n");
    std::fs::write(&path, &java).expect("write Nav.java");

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open Nav.java")
    });
    visual.simulate_resize(size(px(800.0), px(360.0)));
    draw_frames(visual, 4);

    let row_height = visual.read(|cx| {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        gmark_plugin_source::window::source_row_height_px(
            theme.typography.text_size,
            theme.typography.text_line_height,
        )
    });

    // Scroll deep so sticky overlay is active, then focus the line right underneath the overlay.
    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(60, 0, cx);
    });
    draw_frames(visual, 4);

    view.update_in(visual, |view, window, cx| {
        let sticky_h = view.sticky_overlay_height_px();
        assert!(sticky_h >= row_height, "expected active sticky overlay");
        let top_before = view.visible_top_line();
        view.focus_line_at(top_before, 0, window, cx);
        let item_top = view.fold_projection().visible_line_for_real(top_before) as f64
            * row_height as f64;
        assert!(
            item_top >= view.global_scroll_offset_y() + sticky_h as f64 - 0.5,
            "focused line ({top_before}, item_top={item_top}) must sit below sticky inset ({sticky_h}) at scroll={}",
            view.global_scroll_offset_y()
        );
    });
}

#[gpui::test]
fn drag_autoscroll_upper_edge_starts_below_sticky_overlay(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("DragSticky.java");
    let mut java = String::from("public class DragSticky {\n    public void body() {\n");
    for i in 0..120 {
        let _ = writeln!(java, "        int item_{i} = {i};");
    }
    java.push_str("    }\n}\n");
    std::fs::write(&path, &java).expect("write DragSticky.java");

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open DragSticky.java")
    });
    visual.simulate_resize(size(px(800.0), px(360.0)));
    draw_frames(visual, 4);

    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(60, 0, cx);
    });
    draw_frames(visual, 4);

    let (scroll_before, sticky_h) = visual.read(|cx| {
        let v = view.read(cx);
        (v.global_scroll_offset_y(), v.sticky_overlay_height_px())
    });
    assert!(
        sticky_h > 32.0,
        "expected 2-row sticky overlay above auto-scroll edge (got {sticky_h})"
    );

    // Start a drag on line 60 and move to `sticky_h + 12px` — strictly outside the raw 28px top
    // edge of the viewport, yet inside the 28px zone beneath the sticky overlay.
    view.update_in(visual, |view, window, cx| {
        view.handle_line_pointer_drag(
            60,
            gmark_ui::text::SourceLinePointerDrag::Start {
                position: gpui::point(px(120.0), px(180.0)),
                offset: 0,
                anchor_unit: 0..0,
                granularity: gmark_ui::text_editing::SelectionGranularity::Character,
                shift: false,
            },
            window,
            cx,
        );
        view.handle_line_pointer_drag(
            60,
            gmark_ui::text::SourceLinePointerDrag::Move {
                position: gpui::point(px(120.0), px(sticky_h + 12.0)),
                granularity: gmark_ui::text_editing::SelectionGranularity::Character,
            },
            window,
            cx,
        );
    });
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(120));
    draw_frames(visual, 2);

    let scroll_after = visual.read(|cx| {
        let v = view.read(cx);
        v.global_scroll_offset_y()
    });
    view.update_in(visual, |view, _window, cx| {
        view.finish_pointer_drag(cx);
    });
    assert!(
        scroll_after < scroll_before,
        "drag autoscroll must trigger inside the 28px band below sticky overlay ({sticky_h}px): before={scroll_before}, after={scroll_after}"
    );
}

/// P1-R4: `place_sticky_rows_indexed` must binary-search and break early on `prefix_max_end`,
/// visiting O(depth) headers rather than scanning 10,000 non-overlapping scopes near EOF.
#[test]
fn place_sticky_rows_indexed_visits_bounded_headers_near_eof() {
    const SCOPE_COUNT: usize = 10_000;
    let total_lines = SCOPE_COUNT * 4 + 20;
    let mut folds = FoldProjectionIndex::default();
    folds.set_real_line_count(total_lines);

    let headers: Vec<ScopeHeader> = (0..SCOPE_COUNT)
        .map(|i| ScopeHeader {
            start_line: i * 4,
            end_line: i * 4 + 2,
            level: 0,
            text: format!("fn s_{i}() {{"),
        })
        .collect();
    let prefix_max_end = PlacedStickyRow::build_prefix_max_end(&headers);
    let target_scroll = ((SCOPE_COUNT - 10) * 4) as f64 + 0.5;
    let (placed, visited) = PlacedStickyRow::place_indexed_with_visits(
        &headers,
        &prefix_max_end,
        &folds,
        SourceLanguage::Rust,
        target_scroll,
        40,
        20.0,
    );
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].header.start_line, (SCOPE_COUNT - 10) * 4);
    assert!(
        visited <= 16,
        "expected O(depth) visited count near EOF over {SCOPE_COUNT} non-overlapping scopes, got {visited}"
    );
}

/// P1-N4: visibility-first `ScrollStrategy::Center` leaves scroll unchanged when focusing an
/// already visible row, while scrolling enough to reveal a row occluded behind Sticky Scroll.
#[gpui::test]
fn focus_line_visibility_first_skips_scroll_for_visible_rows_and_reveals_occluded(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("VisibilityFirst.java");
    let mut java = String::from("public class VisibilityFirst {\n    public void run() {\n");
    for i in 0..120 {
        let _ = writeln!(java, "        int v_{i} = {i};");
    }
    java.push_str("    }\n}\n");
    std::fs::write(&path, &java).expect("write fixture");

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open Java file")
    });
    visual.simulate_resize(size(px(800.0), px(360.0)));
    draw_frames(visual, 4);

    let row_height = visual.read(|cx| {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        gmark_plugin_source::window::source_row_height_px(
            theme.typography.text_size,
            theme.typography.text_line_height,
        )
    });

    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(60, 0, cx);
    });
    draw_frames(visual, 4);

    view.update_in(visual, |view, window, cx| {
        let sticky_h = view.sticky_overlay_height_px();
        assert!(sticky_h >= row_height, "expected active sticky overlay");
        let scroll_before = view.global_scroll_offset_y();
        let top_before = view.visible_top_line();
        let visible_mid = top_before + 6;
        view.focus_line_at(visible_mid, 0, window, cx);
        let scroll_after_visible = view.global_scroll_offset_y();
        assert!(
            (scroll_after_visible - scroll_before).abs() < 0.01,
            "focusing already visible line {visible_mid} must not recenter/scroll: before={scroll_before}, after={scroll_after_visible}"
        );

        // Focusing the line hidden behind the sticky overlay must scroll to reveal it cleanly.
        view.focus_line_at(top_before, 0, window, cx);
        let scroll_after_occluded = view.global_scroll_offset_y();
        let item_top = view.fold_projection().visible_line_for_real(top_before) as f64
            * row_height as f64;
        assert!(
            scroll_after_occluded < scroll_before,
            "occluded line {top_before} behind sticky overlay must scroll upward"
        );
        assert!(
            item_top >= scroll_after_occluded + sticky_h as f64 - 0.5,
            "occluded line {top_before} must be revealed below sticky inset {sticky_h}: item_top={item_top}, scroll={scroll_after_occluded}"
        );
    });
}

/// P1-N3: after rendering line 0 and jumping to line 60 (leaving stale line 0 mounted), dragging
/// upward near the sticky overlay must hit visible lines near 60 and never stale line 0.
#[gpui::test]
fn drag_near_sticky_overlay_ignores_stale_mounted_line_zero(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("StaleDrag.java");
    let mut java = String::from("public class StaleDrag {\n    public void body() {\n");
    for i in 0..120 {
        let _ = writeln!(java, "        int line_item_{i} = {i};");
    }
    java.push_str("    }\n}\n");
    std::fs::write(&path, &java).expect("write fixture");

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open Java file")
    });
    visual.simulate_resize(size(px(800.0), px(360.0)));
    // Render near top so line 0 is mounted with top-of-viewport bounds.
    draw_frames(visual, 4);

    // Jump to line 60; because total lines < 256, line 0 stays mounted with stale bounds.
    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(60, 0, cx);
    });
    draw_frames(visual, 4);

    let (sticky_h, line0_mounted, top_before) = visual.read(|cx| {
        let v = view.read(cx);
        (
            v.sticky_overlay_height_px(),
            v.mounted_line(0).is_some(),
            v.visible_top_line(),
        )
    });
    assert!(line0_mounted, "precondition: stale line 0 remains mounted");
    assert!(sticky_h > 20.0, "expected active sticky overlay");
    assert!(
        top_before >= 40,
        "expected viewport jumped near line 60, got {top_before}"
    );

    let start_line = top_before + 6;
    view.update_in(visual, |view, window, cx| {
        view.handle_line_pointer_drag(
            start_line,
            gmark_ui::text::SourceLinePointerDrag::Start {
                position: gpui::point(px(140.0), px(180.0)),
                offset: 0,
                anchor_unit: 0..0,
                granularity: gmark_ui::text_editing::SelectionGranularity::Character,
                shift: false,
            },
            window,
            cx,
        );
        view.handle_line_pointer_drag(
            start_line,
            gmark_ui::text::SourceLinePointerDrag::Move {
                position: gpui::point(px(140.0), px(sticky_h + 6.0)),
                granularity: gmark_ui::text_editing::SelectionGranularity::Character,
            },
            window,
            cx,
        );
        let sel_start = view.document().selection().range().start;
        let sel_start_line = view.document().line_for_offset(sel_start).unwrap_or(0) as usize;
        view.finish_pointer_drag(cx);
        assert!(
            sel_start_line >= top_before && sel_start_line < start_line,
            "drag near sticky overlay hit wrong line {sel_start_line} (top_before={top_before}, start_line={start_line}; must never hit stale line 0)"
        );
    });
}

/// P1-R4: monotonic-stack `scope_parent` links jump straight over 10,000 completed sibling
/// methods inside an enclosing class spanning `0..40019`, visiting O(depth) headers and keeping
/// outer scopes that share the same closing line.
#[test]
fn place_sticky_rows_parent_linked_enclosing_class_with_10k_siblings() {
    const SIBLING_COUNT: usize = 10_000;
    let total_lines = SIBLING_COUNT * 4 + 20;
    let mut folds = FoldProjectionIndex::default();
    folds.set_real_line_count(total_lines);

    let mut headers = Vec::with_capacity(SIBLING_COUNT + 1);
    headers.push(ScopeHeader {
        start_line: 0,
        end_line: 40_019,
        level: 0,
        text: "class Big {".to_owned(),
    });
    for i in 0..SIBLING_COUNT {
        headers.push(ScopeHeader {
            start_line: 1 + i * 4,
            end_line: 3 + i * 4,
            level: 1,
            text: format!("fn s_{i}() {{"),
        });
    }

    let parents = PlacedStickyRow::build_parent_links(&headers);
    let target_idx = SIBLING_COUNT - 10;
    let target_start = 1 + target_idx * 4;
    let target_scroll = target_start as f64 + 0.5;
    let (placed, visited) = PlacedStickyRow::place_with_parents_with_visits(
        &headers,
        &parents,
        &folds,
        SourceLanguage::Rust,
        target_scroll,
        40,
        20.0,
    );
    assert_eq!(placed.len(), 2, "expected [Class, Method], got {placed:?}");
    assert_eq!(placed[0].header.start_line, 0);
    assert_eq!(placed[1].header.start_line, target_start);
    assert!(
        visited <= 16,
        "expected O(depth) visited count inside giant enclosing class over {SIBLING_COUNT} siblings, got {visited}"
    );

    // Nested scopes closing on the exact same line retain outer-to-inner parent links.
    let same_end = vec![
        ScopeHeader {
            start_line: 0,
            end_line: 10,
            level: 0,
            text: "class A {".to_owned(),
        },
        ScopeHeader {
            start_line: 1,
            end_line: 10,
            level: 1,
            text: "void f() {".to_owned(),
        },
        ScopeHeader {
            start_line: 2,
            end_line: 10,
            level: 2,
            text: "void g() {".to_owned(),
        },
    ];
    let same_end_parents = PlacedStickyRow::build_parent_links(&same_end);
    assert_eq!(same_end_parents, vec![None, Some(0), Some(1)]);
    let mut small_folds = FoldProjectionIndex::default();
    small_folds.set_real_line_count(20);
    let (same_placed, same_visited) = PlacedStickyRow::place_with_parents_with_visits(
        &same_end,
        &same_end_parents,
        &small_folds,
        SourceLanguage::Java,
        5.5,
        20,
        20.0,
    );
    assert_eq!(same_placed.len(), 3);
    assert_eq!(same_placed[0].header.start_line, 0);
    assert_eq!(same_placed[1].header.start_line, 1);
    assert_eq!(same_placed[2].header.start_line, 2);
    assert!(same_visited <= 6);
}

/// P1-F04: collapsing a giant enclosing class containing 10,000 methods must skip its hidden
/// interior in `O(log H)` via `enclosing_collapsed_fold` rather than walking every method header.
#[test]
fn place_sticky_rows_skips_collapsed_10k_method_class_in_log_time() {
    const SIBLING_COUNT: usize = 10_000;
    let total_lines = 10 + SIBLING_COUNT * 4 + 20;
    let mut folds = FoldProjectionIndex::default();
    folds.set_regions(
        total_lines,
        vec![FoldRegion {
            id: 42,
            kind: "syntax",
            byte_range: 0..0,
            start_line: 10,
            end_line: 40_019,
            depth: 1,
            structure_path: Vec::new(),
            closing: Some('}'),
        }],
    );
    assert!(folds.set_collapsed(42, true));

    let mut headers = Vec::with_capacity(SIBLING_COUNT + 2);
    headers.push(ScopeHeader {
        start_line: 0,
        end_line: total_lines - 1,
        level: 0,
        text: "namespace Root {".to_owned(),
    });
    headers.push(ScopeHeader {
        start_line: 10,
        end_line: 40_019,
        level: 1,
        text: "class Big {".to_owned(),
    });
    for i in 0..SIBLING_COUNT {
        headers.push(ScopeHeader {
            start_line: 11 + i * 4,
            end_line: 13 + i * 4,
            level: 2,
            text: format!("fn s_{i}() {{"),
        });
    }

    let parents = PlacedStickyRow::build_parent_links(&headers);
    let (placed, visited) = PlacedStickyRow::place_with_parents_with_visits(
        &headers,
        &parents,
        &folds,
        SourceLanguage::Rust,
        9.5,
        40,
        20.0,
    );
    assert_eq!(
        placed.len(),
        1,
        "only outer visible namespace should remain sticky when Big is collapsed at row 10: {placed:?}"
    );
    assert_eq!(placed[0].header.start_line, 0);
    assert!(
        visited <= 32,
        "expected O(log H) visited count across collapsed 10k-method class, got {visited}"
    );
}
