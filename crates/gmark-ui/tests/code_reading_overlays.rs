// @author kongweiguang

//! GPUI regression tests for paint-only code-reading overlays on `SourceLine`.

use std::cell::Cell;
use std::rc::Rc;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    actions,
    text::SourceLine,
    theme::{ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gpui::TestAppContext;

/// Verifies overlay getters and paint counts while preserving the shaping key and cache misses.
/// Identical values must not emit notifications or schedule another paint frame.
#[gpui::test]
async fn overlays_are_paint_only_and_equality_guarded(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    let sample = "    fn alpha() { alpha(); }";
    let first_alpha = sample.find("alpha").unwrap_or(0);
    let second_alpha = sample.rfind("alpha").unwrap_or(first_alpha);
    let open_brace = sample.find('{').unwrap_or(0);
    let close_brace = sample.rfind('}').unwrap_or(open_brace);
    assert!(
        first_alpha < second_alpha,
        "sample needs two distinct occurrences"
    );
    assert!(open_brace < close_brace, "sample needs a bracket pair");
    let occurrence_ranges = vec![
        first_alpha..(first_alpha + "alpha".len()),
        second_alpha..(second_alpha + "alpha".len()),
    ];
    let bracket_ranges = vec![open_brace..(open_brace + 1), close_brace..(close_brace + 1)];
    let indent_columns = vec![0, 2, 4];

    let (view, cx) = cx.add_window_view(|_window, cx| SourceLine::new(sample.to_owned(), cx));
    cx.run_until_parked();

    let (initial_key, initial_misses, initial_hits) = view.read_with(cx, |line, _| {
        (
            line.layout_cache_key().cloned(),
            line.layout_cache_misses(),
            line.layout_cache_hits(),
        )
    });
    assert!(
        initial_key.is_some(),
        "initial source text should be shaped"
    );

    let notifications = Rc::new(Cell::new(0usize));
    let notifications_ref = Rc::clone(&notifications);
    let _subscription = cx.update(|_window, app| {
        app.observe(&view, move |_, _| {
            notifications_ref.set(notifications_ref.get() + 1);
        })
    });

    view.update_in(cx, |line, _window, cx| {
        line.set_bracket_highlights(bracket_ranges.clone(), cx);
        line.set_occurrence_highlights(occurrence_ranges.clone(), cx);
        line.set_indent_guide_columns(indent_columns.clone(), cx);
        assert_eq!(line.bracket_highlights(), bracket_ranges.as_slice());
        assert_eq!(line.occurrence_highlights(), occurrence_ranges.as_slice());
        assert_eq!(line.indent_guide_columns(), indent_columns.as_slice());
    });
    assert!(
        notifications.get() > 0,
        "changed overlays notify after GPUI coalesces the update batch"
    );
    cx.run_until_parked();

    let (painted, key, misses, hits) = view.read_with(cx, |line, _| {
        (
            line.last_painted_code_reading_quads(),
            line.layout_cache_key().cloned(),
            line.layout_cache_misses(),
            line.layout_cache_hits(),
        )
    });
    assert_eq!(painted, (3, 2, 2));
    assert_eq!(
        key, initial_key,
        "paint-only overlays preserve the layout key"
    );
    assert_eq!(misses, initial_misses, "paint-only overlays never reshape");
    assert!(hits > initial_hits, "the next frame reuses shaped layout");

    notifications.set(0);
    view.update_in(cx, |line, _window, cx| {
        line.set_bracket_highlights(bracket_ranges.clone(), cx);
        line.set_occurrence_highlights(occurrence_ranges.clone(), cx);
        line.set_indent_guide_columns(indent_columns.clone(), cx);
    });
    assert_eq!(notifications.get(), 0, "identical values do not notify");
    cx.run_until_parked();
    view.read_with(cx, |line, _| {
        assert_eq!(
            line.layout_cache_hits(),
            hits,
            "no redundant frame is scheduled"
        );
        assert_eq!(line.layout_cache_misses(), initial_misses);
        assert_eq!(line.layout_cache_key().cloned(), initial_key);
        assert_eq!(line.bracket_highlights(), bracket_ranges.as_slice());
        assert_eq!(line.occurrence_highlights(), occurrence_ranges.as_slice());
        assert_eq!(line.indent_guide_columns(), indent_columns.as_slice());
    });
    assert_eq!(notifications.get(), 0);
}

/// Verifies symbol hover underlines are paint-only, segmented, equality-guarded, and clearable.
#[gpui::test]
async fn symbol_hover_underlines_preserve_layout_and_clear_cleanly(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });

    // Keep the sample heap-backed: SourceLayoutCacheKey intentionally compares SharedString
    // pointer identity, while short SmolStr values are inline and cloned by value.
    let sample = "alpha alpha alpha\nbeta beta beta";
    let hover_range = 0..sample.len();
    let (view, cx) = cx.add_window_view(|_window, cx| SourceLine::new(sample.to_owned(), cx));
    cx.run_until_parked();
    view.update_in(cx, |_line, window, cx| window.blur(cx));
    cx.run_until_parked();

    let (initial_key, initial_misses, initial_hits) = view.read_with(cx, |line, _| {
        (
            line.layout_cache_key().cloned(),
            line.layout_cache_misses(),
            line.layout_cache_hits(),
        )
    });
    assert!(initial_key.is_some());

    let notifications = Rc::new(Cell::new(0usize));
    let notifications_ref = Rc::clone(&notifications);
    let _subscription = cx.update(|_window, app| {
        app.observe(&view, move |_, _| {
            notifications_ref.set(notifications_ref.get() + 1);
        })
    });

    view.update_in(cx, |line, _window, cx| {
        line.set_symbol_hover_range(Some(hover_range.clone()), cx);
        assert_eq!(line.symbol_hover_range(), Some(&hover_range));
    });
    cx.run_until_parked();

    let (painted, key, misses, hits) = view.read_with(cx, |line, _| {
        (
            line.last_painted_symbol_hover_quads(),
            line.layout_cache_key().cloned(),
            line.layout_cache_misses(),
            line.layout_cache_hits(),
        )
    });
    assert_eq!(painted, 2, "one underline per hard-line segment");
    assert_eq!(key, initial_key, "hover must not reshape or change the key");
    assert_eq!(misses, initial_misses);
    assert!(hits > initial_hits, "the hover frame reuses shaped text");
    assert!(notifications.get() > 0);

    notifications.set(0);
    view.update_in(cx, |line, _window, cx| {
        line.set_symbol_hover_range(Some(hover_range.clone()), cx);
    });
    assert_eq!(notifications.get(), 0, "identical hover ranges are a no-op");
    cx.run_until_parked();

    view.update_in(cx, |line, _window, cx| {
        line.set_symbol_hover_range(None, cx);
        assert_eq!(line.symbol_hover_range(), None);
    });
    cx.run_until_parked();
    view.read_with(cx, |line, _| {
        assert_eq!(line.last_painted_symbol_hover_quads(), 0);
        assert_eq!(line.layout_cache_key().cloned(), initial_key);
        assert_eq!(line.layout_cache_misses(), initial_misses);
    });
}
