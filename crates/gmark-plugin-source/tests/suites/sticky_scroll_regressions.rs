// @author kongweiguang

//! Root-cause regressions for Sticky Scroll math, highlighting cache, edits, lifecycle, and click-to-reveal.

use crate::common;
#[path = "sticky_scroll_regressions/structural.rs"]
mod structural;

use std::fmt::Write as _;

use gmark_document_core::FormatId;
use gmark_plugin_source::{
    FoldProjectionIndex, FoldRegion, SourceSurfaceConfig, SourceSurfaceView, place_sticky_rows,
    scope_has_closing_delimiter, shift_scope_headers_for_edit,
};
use gmark_source_tools::{ScopeHeader, SourceLanguage};
use gpui::{TestAppContext, VisualTestContext, px, size};
use tempfile::TempDir;

fn draw_frames(cx: &mut VisualTestContext, frames: usize) {
    cx.update(|window, cx| {
        for _ in 0..frames {
            let _ = window.draw(cx);
        }
    });
    cx.run_until_parked();
}

#[test]
fn place_sticky_rows_handles_partial_scroll_nesting_push_up_caps_and_folds() {
    let headers = vec![
        ScopeHeader {
            start_line: 0,
            end_line: 50,
            level: 0,
            text: "class A {".to_owned(),
        },
        ScopeHeader {
            start_line: 1,
            end_line: 10,
            level: 1,
            text: "void foo() {".to_owned(),
        },
    ];
    let mut folds = FoldProjectionIndex::default();
    folds.set_real_line_count(60);

    // At scroll top 0 nothing is pinned.
    assert!(place_sticky_rows(&headers, &folds, SourceLanguage::Java, 0.0, 20, 20.0).is_empty());

    // Partial 1px scroll pins class A at depth 0; because void foo() sits directly on line 1
    // (1.0 < 0.05 + 1.0), it is pinned at depth 1 immediately to prevent self-occlusion.
    let partial = place_sticky_rows(&headers, &folds, SourceLanguage::Java, 0.05, 20, 20.0);
    assert_eq!(partial.len(), 2);
    assert_eq!(partial[0].header.start_line, 0);
    assert_eq!(partial[0].y_px, 0.0);
    assert_eq!(partial[1].header.start_line, 1);
    assert_eq!(partial[1].y_px, 20.0);

    // When the child scope starts further down (line 3), a 1px scroll pins only class A.
    let spaced_headers = vec![
        headers[0].clone(),
        ScopeHeader {
            start_line: 3,
            end_line: 10,
            level: 1,
            text: "void bar() {".to_owned(),
        },
    ];
    let spaced_partial = place_sticky_rows(
        &spaced_headers,
        &folds,
        SourceLanguage::Java,
        0.05,
        20,
        20.0,
    );
    assert_eq!(spaced_partial.len(), 1);
    assert_eq!(spaced_partial[0].header.start_line, 0);
    assert_eq!(spaced_partial[0].y_px, 0.0);

    // Eliminates self-occlusion gap: at top=1.0, class A covers row 0 (line 1), so foo is pinned at depth 1.
    let nested = place_sticky_rows(&headers, &folds, SourceLanguage::Java, 1.0, 20, 20.0);
    assert_eq!(nested.len(), 2);
    assert_eq!(nested[0].header.start_line, 0);
    assert_eq!(nested[0].y_px, 0.0);
    assert_eq!(nested[1].header.start_line, 1);
    assert_eq!(nested[1].y_px, 20.0);

    // Smooth continuous push-up: Java excludes closing brace line 10, so last_sticky_vis = 9.
    // At scroll_top_vis = 8.5, foo's y_px is min(1.0, 9.0 - 8.5) * 20 = 10.0.
    let pushing = place_sticky_rows(&headers, &folds, SourceLanguage::Java, 8.5, 20, 20.0);
    assert_eq!(pushing.len(), 2);
    assert!(
        (pushing[1].y_px - 10.0).abs() < 0.01,
        "got {}",
        pushing[1].y_px
    );

    // Folded inner lines shorten push-out timing in visible coordinates.
    folds.set_regions(
        60,
        vec![FoldRegion {
            id: 1,
            kind: "syntax",
            byte_range: 0..0,
            start_line: 3,
            end_line: 8,
            depth: 2,
            structure_path: Vec::new(),
            closing: Some('}'),
        }],
    );
    folds.set_collapsed(1, true);
    // Line 10 maps to visible line 5 (lines 4..=8 hidden -> 5 collapsed), so last_sticky_vis = 4.
    let folded_push = place_sticky_rows(&headers, &folds, SourceLanguage::Java, 3.5, 20, 20.0);
    assert_eq!(folded_push.len(), 2);
    assert!(
        (folded_push[1].y_px - 10.0).abs() < 0.01,
        "fold-projected push-up mismatch: {:?}",
        folded_push
    );

    // Dual cap: max 5 rows and floor(visible * 0.4).
    let deep_headers: Vec<ScopeHeader> = (0..8)
        .map(|i| ScopeHeader {
            start_line: i,
            end_line: 100,
            level: i,
            text: format!("scope {i}"),
        })
        .collect();
    let mut flat = FoldProjectionIndex::default();
    flat.set_real_line_count(120);
    assert_eq!(
        place_sticky_rows(&deep_headers, &flat, SourceLanguage::Java, 20.0, 100, 20.0).len(),
        5
    );
    assert_eq!(
        place_sticky_rows(&deep_headers, &flat, SourceLanguage::Java, 20.0, 10, 20.0).len(),
        4
    );
    assert!(
        place_sticky_rows(&deep_headers, &flat, SourceLanguage::Java, 20.0, 2, 20.0).is_empty()
    );
}

#[test]
fn shift_scope_headers_for_edit_shifts_and_prunes_synchronously() {
    let mut headers = vec![
        ScopeHeader {
            start_line: 0,
            end_line: 20,
            level: 0,
            text: "class Outer {".to_owned(),
        },
        ScopeHeader {
            start_line: 5,
            end_line: 8,
            level: 1,
            text: "void gone() {".to_owned(),
        },
        ScopeHeader {
            start_line: 12,
            end_line: 18,
            level: 1,
            text: "void shifted() {".to_owned(),
        },
    ];

    // Insert 2 newlines at line 2 -> everything after shifts down by +2.
    shift_scope_headers_for_edit(&mut headers, 2, 2, false, false, "\n\n");
    assert_eq!(headers[0].start_line, 0);
    assert_eq!(headers[0].end_line, 22);
    assert_eq!(headers[1].start_line, 7);
    assert_eq!(headers[2].start_line, 14);

    // Delete lines 6..=9 -> removes `void gone()`, shifts `void shifted()` up by -3.
    shift_scope_headers_for_edit(&mut headers, 6, 9, false, false, "");
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[0].end_line, 19);
    assert_eq!(headers[1].start_line, 11);
    assert_eq!(headers[1].end_line, 17);
}

#[test]
fn shift_scope_headers_for_edit_handles_col0_newline_and_full_line_delete() {
    let mut headers = vec![
        ScopeHeader {
            start_line: 0,
            end_line: 20,
            level: 0,
            text: "class Outer {".to_owned(),
        },
        ScopeHeader {
            start_line: 5,
            end_line: 8,
            level: 1,
            text: "void first() {".to_owned(),
        },
        ScopeHeader {
            start_line: 6,
            end_line: 12,
            level: 1,
            text: "void second() {".to_owned(),
        },
    ];

    // Inserting '\n' at col 0 of line 5 pushes `void first()` down to line 6.
    shift_scope_headers_for_edit(&mut headers, 5, 5, true, true, "\n");
    assert_eq!(headers[0].start_line, 0);
    assert_eq!(headers[0].end_line, 21);
    assert_eq!(headers[1].start_line, 6);
    assert_eq!(headers[1].end_line, 9);
    assert_eq!(headers[2].start_line, 7);
    assert_eq!(headers[2].end_line, 13);

    // Deleting full line `[line6_start..line7_start)` prunes dead `void first()` and shifts
    // surviving `void second()` from line 7 to line 6.
    shift_scope_headers_for_edit(&mut headers, 6, 7, true, true, "");
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[0].end_line, 20);
    assert_eq!(headers[1].start_line, 6);
    assert_eq!(headers[1].end_line, 12);

    // Non-closing-delimiter classification includes Ini and Containerfile.
    assert!(!scope_has_closing_delimiter(SourceLanguage::Ini));
    assert!(!scope_has_closing_delimiter(SourceLanguage::Containerfile));
    assert!(scope_has_closing_delimiter(SourceLanguage::Java));
}

#[test]
fn five_thousand_collapsed_folds_project_accurately_and_quickly() {
    const FOLD_COUNT: usize = 5_000;
    let total_lines = FOLD_COUNT * 4 + 20;
    let mut folds = FoldProjectionIndex::default();
    let regions: Vec<FoldRegion> = (0..FOLD_COUNT)
        .map(|i| FoldRegion {
            id: i as u64 + 1,
            kind: "syntax",
            byte_range: 0..0,
            start_line: i * 4,
            end_line: i * 4 + 2,
            depth: 0,
            structure_path: Vec::new(),
            closing: Some('}'),
        })
        .collect();
    folds.set_regions(total_lines, regions);
    let gen_before_collapse = folds.topology_generation();
    folds.collapse_all();
    let gen_after_collapse = folds.topology_generation();
    assert_ne!(gen_before_collapse, gen_after_collapse);

    // Changing only real_line_count without altering effective collapsed intervals keeps topology_generation stable.
    folds.set_real_line_count(total_lines + 5);
    assert_eq!(folds.topology_generation(), gen_after_collapse);

    // Spot-check O(log F) visible mapping inside, at boundary, and outside folds.
    assert_eq!(folds.visible_line_for_real(0), 0);
    assert_eq!(folds.visible_line_for_real(1), 0);
    assert_eq!(folds.visible_line_for_real(2), 0);
    assert_eq!(folds.visible_line_for_real(3), 1);
    assert_eq!(folds.visible_line_for_real(4), 2);
    assert_eq!(folds.visible_line_for_real(5), 2);
    assert_eq!(folds.visible_line_for_real(7), 3);

    let headers: Vec<ScopeHeader> = (0..FOLD_COUNT)
        .map(|i| ScopeHeader {
            start_line: i * 4,
            end_line: i * 4 + 2,
            level: 0,
            text: format!("fn f{i}() {{"),
        })
        .collect();
    let start = std::time::Instant::now();
    for step in 0..100 {
        let _ = place_sticky_rows(
            &headers,
            &folds,
            SourceLanguage::Rust,
            (step * 25) as f64 + 0.5,
            40,
            20.0,
        );
    }
    assert!(
        start.elapsed().as_millis() < 250,
        "100 place_sticky_rows calls over 5,000 folds took {:?}",
        start.elapsed()
    );
}

#[test]
fn place_sticky_rows_deep_nesting_push_up_stays_within_max_rows_window() {
    let mut headers: Vec<ScopeHeader> = (0..7)
        .map(|i| ScopeHeader {
            start_line: i,
            end_line: if i == 6 { 24 } else { 100 },
            level: i,
            text: format!("scope_{i} {{"),
        })
        .collect();
    headers.sort_by_key(|h| h.start_line);
    let mut folds = FoldProjectionIndex::default();
    folds.set_real_line_count(120);

    // Java excludes closing line 24, so scope_6 last_sticky_vis = 23.
    // With max_rows = 5 and scroll_top_vis = 19.5, scope_6 sits at depth 4 and pushes up to y_rows = 3.5.
    let pushing = place_sticky_rows(&headers, &folds, SourceLanguage::Java, 19.5, 40, 20.0);
    assert_eq!(pushing.len(), 5);
    assert_eq!(pushing[4].header.start_line, 6);
    assert!(
        (pushing[4].y_px - 70.0).abs() < 0.01,
        "expected capped depth-4 row pushed to 70px, got {:?}",
        pushing
    );

    // Once scrolled past 20.0 (last_sticky_vis + 1.0 <= scroll_top_vis + 4.0), scope_6 tucks away cleanly.
    let tucked = place_sticky_rows(&headers, &folds, SourceLanguage::Java, 20.0, 40, 20.0);
    assert_eq!(tucked.len(), 5);
    assert!(
        tucked.iter().all(|row| row.header.start_line != 6),
        "scope_6 should have tucked cleanly beneath row 3: {:?}",
        tucked
    );
}

#[gpui::test]
fn sticky_header_keeps_syntax_highlights_after_scrolling_past_and_clears_on_save_as_txt_and_reload(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("Example.java");
    let mut java = String::from("public final class Example {\n    public void run() {\n");
    for i in 0..160 {
        let _ = writeln!(java, "        int value_{i} = {i};");
    }
    java.push_str("    }\n}\n");
    std::fs::write(&path, &java).expect("write Java fixture");

    let (view, visual) = cx.add_window_view({
        let path = path.clone();
        move |_window, cx| {
            SourceSurfaceView::open_file(
                path,
                FormatId::PLAIN_TEXT,
                Default::default(),
                None,
                SourceSurfaceConfig::default(),
                cx,
            )
            .expect("open Java file")
        }
    });
    visual.simulate_resize(size(px(800.0), px(360.0)));
    draw_frames(visual, 4);

    // Scroll deep into the method body so line 0 & 1 are evicted from visible highlight window.
    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(120, 0, cx);
    });
    draw_frames(visual, 4);

    view.update_in(visual, |view, _window, cx| {
        assert!(
            view.sticky_overlay_height_px() > 0.0,
            "sticky overlay must be active when scrolled inside Example.run"
        );
        let hl = view
            .sticky_header_highlight(0)
            .expect("scrolled-past class header must still resolve syntax highlight spans");
        assert!(
            !hl.spans.is_empty(),
            "sticky header highlight spans must not be empty"
        );
        let cache_len_after_first = view.sticky_highlight_cache_len();
        assert!(cache_len_after_first >= 1);
        let hl_cached = view.sticky_header_highlight(0).expect("cached hit");
        assert_eq!(hl.spans, hl_cached.spans);
        assert_eq!(view.sticky_highlight_cache_len(), cache_len_after_first);

        // Reload must clear stale scope headers & sticky highlight cache.
        view.reload_from_disk(cx).expect("reload");
        assert!(view.scope_headers().is_empty());
        assert_eq!(view.sticky_highlight_cache_len(), 0);
        assert_eq!(view.sticky_overlay_height_px(), 0.0);
    });
    draw_frames(visual, 4);

    // Re-populate scopes after reload, then switch language to PlainText (like Save As .txt).
    visual.read(|cx| {
        assert!(
            !view.read(cx).scope_headers().is_empty(),
            "scopes should refresh after reload"
        );
    });
    let txt_path = dir.path().join("Example.txt");
    view.update_in(visual, |view, _window, cx| {
        let rev = gmark_document_core::DocumentRevision(view.document().revision());
        view.apply_save_completion(&txt_path, rev, cx);
        assert_eq!(view.source_language(), SourceLanguage::PlainText);
        assert!(view.scope_headers().is_empty());
        assert_eq!(view.sticky_highlight_cache_len(), 0);
        assert_eq!(view.sticky_overlay_height_px(), 0.0);
    });
}

#[gpui::test]
fn navigate_to_sticky_header_reveals_below_outer_parent_depth(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("Jump.java");
    let mut java = String::from("public class Jump {\n    public void target() {\n");
    for i in 0..80 {
        let _ = writeln!(java, "        int x_{i} = {i};");
    }
    java.push_str("    }\n}\n");
    std::fs::write(&path, &java).expect("write Java fixture");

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

    view.update_in(visual, |view, window, cx| {
        view.navigate_to_line_and_column(60, 0, cx);
        view.navigate_to_sticky_header(1, 1, window, cx);
        assert_eq!(view.active_line(), 1);
        assert_eq!(
            view.visible_top_line(),
            0,
            "clicking depth-1 header on line 1 must scroll to line 0 so parent doesn't hide it"
        );
    });
}

#[gpui::test]
fn delayed_fold_parse_after_newer_edit_does_not_lock_stale_scopes(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("Race.java");
    let mut java = String::from("public class Race {\n    public void run() {\n");
    for i in 0..80 {
        let _ = writeln!(java, "        int v_{i} = {i};");
    }
    java.push_str("    }\n}\n");
    std::fs::write(&path, &java).expect("write Java fixture");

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
    // Draw one frame to schedule the background parse for revision 0, then mutate before parking.
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    view.update_in(visual, |view, _window, cx| {
        assert!(view.replace_document_range(0..0, "\n\n", cx));
    });
    draw_frames(visual, 5);

    visual.read(|cx| {
        let headers = view.read(cx).scope_headers();
        assert!(
            !headers.is_empty(),
            "scopes must refresh for newer revision"
        );
        assert_eq!(
            headers[0].start_line, 2,
            "stale parse must not overwrite shifted class header line: {headers:?}"
        );
    });
}

#[gpui::test]
fn capped_deep_nesting_sticky_header_click_reveals_below_outer_parents(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("Deep.java");
    let mut java = String::new();
    for i in 0..7 {
        let indent = "    ".repeat(i);
        let _ = writeln!(java, "{indent}class Level{i} {{");
    }
    for i in 0..90 {
        let _ = writeln!(java, "                            int x_{i} = {i};");
    }
    for i in (0..7).rev() {
        let indent = "    ".repeat(i);
        let _ = writeln!(java, "{indent}}}");
    }
    std::fs::write(&path, &java).expect("write Deep.java");

    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open Deep.java")
    });
    // Tall enough for max_rows = 5 sticky headers.
    visual.simulate_resize(size(px(800.0), px(520.0)));
    draw_frames(visual, 4);

    view.update_in(visual, |view, window, cx| {
        view.navigate_to_line_and_column(60, 0, cx);
        // Simulate clicking Level2 whose post-truncation display depth was 0.
        view.navigate_to_sticky_header(2, 0, window, cx);
        assert_eq!(view.active_line(), 2);
        assert_eq!(
            view.visible_top_line(),
            0,
            "clicking capped Level2 (display depth 0) must reserve rows for Level0 and Level1"
        );
        // Simulate clicking Level6 (true ancestor count 6, capped at max_rows = 5).
        view.navigate_to_sticky_header(6, 4, window, cx);
        assert_eq!(view.active_line(), 6);
        assert_eq!(
            view.visible_top_line(),
            1,
            "clicking capped Level6 must reserve 5 rows below viewport top"
        );
    });
}
