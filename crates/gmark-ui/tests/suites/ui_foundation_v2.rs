// @author kongweiguang

//! GMark v2 UI basic primitives regression and behavior testing:
//! - `BoundedLru` O(1) Elimination and Conditional Population
//! - `SourceLineDecorationCache` >= 512 capacity LRU (eliminates jitter in FIFO exceeding >16 rows)
//! - `compute_scale_bits` Composite key consistency (`BUG-046`)
//! - `TextInput` Blur IME callback interception (`BUG-023`) and shaping cache hit
//! - `PagedLayout` O(log N) hit rate and anchor scaling
//! - `PagedTextureCache` represents the maximum number of hard bytes allowed, along with the concept of "stale-first elimination" (`BUG-008` is the original design principle).
//! - `ZoomPanController` Anchor scaling and boundary clamping
//! - `shared_font_database_or_init` / `shared_system_font_families` Singleton Cache

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    BoundedLru, FitMode, PageMetrics, PagedCacheKey, PagedLayout, PagedTextureCache,
    SourceLineDecorationCache, ZoomLimits, ZoomPanController, actions,
    code_highlight::{CodeHighlightClass, CodeHighlightResult, CodeHighlightSpan, CodeLanguageKey},
    fonts::{get_shared_font_database, shared_font_database_or_init, shared_system_font_families},
    text::{
        DEFAULT_DECORATION_CACHE_CAPACITY, SourceDecorationCacheKey, TextInput, TextInputOptions,
        compute_scale_bits, resolve_gpui_code_font_stack, resolve_gpui_font_stack,
    },
    theme::{Theme, ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{
    Context, Entity, EntityInputHandler, FocusHandle, Font, Render, SharedString, Styled,
    TestAppContext, Window, div, prelude::*, px,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct FocusableInputHost {
    input: Entity<TextInput>,
    other: FocusHandle,
}

impl Render for FocusableInputHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(320.0))
            .child(div().track_focus(&self.other).h(px(12.0)))
            .child(self.input.clone())
    }
}

fn init_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });
}

#[test]
fn bounded_lru_promotes_hits_and_pops_oldest_matching_entry() {
    let mut lru = BoundedLru::new(3);
    assert!(lru.is_empty());
    lru.insert("a", 1);
    lru.insert("b", 2);
    lru.insert("c", 3);
    assert_eq!(lru.len(), 3);
    assert_eq!(lru.get(&"a"), Some(&1));

    // b is now oldest; inserting d must evict b.
    let (_, evicted) = lru.insert("d", 4);
    assert_eq!(evicted, Some(("b", 2)));
    assert_eq!(lru.peek(&"b"), None);
    assert_eq!(lru.peek(&"a"), Some(&1));

    // LRU order from oldest to newest is c(3) -> a(1) -> d(4), so oldest odd entry is c(3).
    assert_eq!(lru.pop_lru_matching(|_, v| v % 2 == 1), Some(("c", 3)));
    assert_eq!(lru.len(), 2);
    assert_eq!(lru.remove(&"a"), Some(1));
    assert_eq!(lru.remove(&"a"), None);
    lru.insert("e", 5);
    assert_eq!(lru.len(), 2);
}

#[test]
fn compute_scale_bits_tracks_both_scale_factor_and_rem_size() {
    let base = compute_scale_bits(1.0, px(16.0));
    let same = compute_scale_bits(1.0, px(16.0));
    let diff_dpi = compute_scale_bits(2.0, px(16.0));
    let diff_rem = compute_scale_bits(1.0, px(18.0));
    assert_eq!(base, same);
    assert_ne!(base, diff_dpi);
    assert_ne!(base, diff_rem);
    assert_ne!(diff_dpi, diff_rem);
}

#[test]
fn font_stack_resolution_memoization_returns_consistent_results() {
    let first = resolve_gpui_font_stack("'JetBrains Mono', monospace");
    let second = resolve_gpui_font_stack("'JetBrains Mono', monospace");
    assert_eq!(first, second);

    let code_a = resolve_gpui_code_font_stack(Some("Fira Code"), "Consolas, monospace");
    let code_b = resolve_gpui_code_font_stack(Some("Fira Code"), "Consolas, monospace");
    assert_eq!(code_a, code_b);
}

#[test]
fn paged_layout_binary_search_visible_range_and_anchor_zoom() {
    let pages = (0..1_000)
        .map(|i| PageMetrics::new(600.0, if i % 2 == 0 { 800.0 } else { 1_000.0 }))
        .collect();
    let layout = PagedLayout::new(pages, 16.0, 20.0);
    assert_eq!(layout.page_count(), 1_000);
    assert_eq!(layout.page_at_y(0.0, 1.0), Some(0));
    let top_500 = layout.page_top(500, 1.0).expect("page 500 top");
    assert_eq!(layout.page_at_y(top_500 + 10.0, 1.0), Some(500));

    let rect = layout.page_rect(0, 1.5, 1_200.0).expect("page 0 rect");
    assert_eq!(rect.width, 900.0);
    assert_eq!(rect.height, 1_200.0);
    assert_eq!(rect.x, 150.0);

    let visible = layout.visible_pages(top_500, 900.0, 1.0, 0.0);
    assert!(visible.contains(&500));
    assert!(visible.len() <= 3);

    let scroll_before = top_500 + 400.0;
    let anchor_y = 200.0;
    let page_before = layout.page_at_y(scroll_before + anchor_y, 1.0);
    let scroll_after = layout.anchor_scroll_for_zoom(1.0, 2.0, scroll_before, anchor_y);
    let page_after = layout.page_at_y(scroll_after + anchor_y, 2.0);
    assert_eq!(page_before, page_after);
}

#[test]
fn paged_texture_cache_enforces_hard_budget_and_evicts_stale_scales_first() {
    let mut cache: PagedTextureCache<u32, usize> = PagedTextureCache::new(100, 16);
    cache.set_active_scale_bucket(200);

    assert!(cache.insert(PagedCacheKey::new(0, 100, 0), 1, 40)); // stale
    assert!(cache.insert(PagedCacheKey::new(1, 200, 0), 2, 40)); // active
    assert_eq!(cache.resident_bytes(), 80);

    // Inserting 40 bytes must evict stale scale_bucket=100 before active scale_bucket=200.
    assert!(cache.insert(PagedCacheKey::new(2, 200, 0), 3, 40));
    assert!(cache.resident_bytes() <= cache.budget_bytes());
    assert_eq!(cache.resident_bytes(), 80);
    assert!(cache.peek(&PagedCacheKey::new(0, 100, 0)).is_none());
    assert_eq!(cache.peek(&PagedCacheKey::new(1, 200, 0)), Some(&2));
    assert_eq!(cache.stats().stale_evictions, 1);

    // Oversized single entry must be rejected without breaching budget.
    assert!(!cache.insert(PagedCacheKey::new(9, 200, 0), 9, 150));
    assert!(cache.resident_bytes() <= cache.budget_bytes());
    assert_eq!(cache.stats().rejected_oversized, 1);
}

#[test]
fn zoom_pan_controller_preserves_anchor_and_clamps_bounds() {
    let mut ctl = ZoomPanController::new(ZoomLimits::new(0.25, 4.0));
    assert_eq!(ctl.fit_width(1_000.0, 500.0), 0.5);
    assert_eq!(ctl.fit_mode(), FitMode::FitWidth);

    assert_eq!(ctl.fit_page(1_000.0, 2_000.0, 500.0, 500.0), 0.25);
    assert_eq!(ctl.fit_mode(), FitMode::FitPage);

    ctl.reset();
    ctl.set_pan(0.0, 0.0);
    let anchor_x = 100.0;
    let anchor_y = 50.0;
    let content_x_before = (anchor_x - ctl.pan_x()) / ctl.zoom();
    let content_y_before = (anchor_y - ctl.pan_y()) / ctl.zoom();
    assert!(ctl.zoom_by_factor_at(2.0, anchor_x, anchor_y));
    let content_x_after = (anchor_x - ctl.pan_x()) / ctl.zoom();
    let content_y_after = (anchor_y - ctl.pan_y()) / ctl.zoom();
    assert!((content_x_before - content_x_after).abs() < 1e-4);
    assert!((content_y_before - content_y_after).abs() < 1e-4);

    assert!(!ctl.zoom_by_factor_at(f32::NAN, 0.0, 0.0));
    ctl.pan_by(10_000.0, -10_000.0);
    ctl.clamp_pan(600.0, 400.0, 800.0, 600.0);
    assert_eq!(ctl.pan_x(), 400.0);
    assert_eq!(ctl.pan_y(), -200.0);
}

#[test]
fn shared_font_registry_initializes_once_per_type() {
    struct TestFontDb(usize);
    let calls = AtomicUsize::new(0);
    let first =
        shared_font_database_or_init(|| TestFontDb(calls.fetch_add(1, Ordering::SeqCst) + 1));
    let second =
        shared_font_database_or_init(|| TestFontDb(calls.fetch_add(1, Ordering::SeqCst) + 1));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(first.0, 1);
    assert!(Arc::ptr_eq(&first, &second));
    assert!(get_shared_font_database::<TestFontDb>().is_some());

    let family_calls = AtomicUsize::new(0);
    let fam_a = shared_system_font_families(|| {
        family_calls.fetch_add(1, Ordering::SeqCst);
        vec!["Zed Mono".into(), "Arial".into(), "Arial".into(), "".into()]
    });
    let fam_b = shared_system_font_families(|| {
        family_calls.fetch_add(1, Ordering::SeqCst);
        vec!["Other".into()]
    });
    assert_eq!(family_calls.load(Ordering::SeqCst), 1);
    assert_eq!(&*fam_a, &["Arial".to_owned(), "Zed Mono".to_owned()]);
    assert!(Arc::ptr_eq(&fam_a, &fam_b));
}

#[gpui::test]
async fn source_line_decoration_cache_avoids_thrashing_past_16_lines(cx: &mut TestAppContext) {
    init_globals(cx);
    let line_count = 64usize;
    const { assert!(DEFAULT_DECORATION_CACHE_CAPACITY >= 512) };

    let (_view, visual) = cx.add_window_view(|_window, _cx| {
        struct Dummy;
        impl Render for Dummy {
            fn render(&mut self, _w: &mut Window, _c: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        Dummy
    });

    visual.update(|window, _cx| {
        let theme = Theme::paper_dark();
        let font = Font {
            family: SharedString::from("Consolas"),
            ..Default::default()
        };
        let mut cache = SourceLineDecorationCache::new();
        assert!(cache.capacity() >= 512);

        let lines: Vec<(SharedString, gpui::WrappedLine)> = (0..line_count)
            .map(|idx| {
                // Mix inline SmolStr lines (<=23 bytes) and heap-backed lines (>64 bytes)
                // to verify both content-keyed and pointer-keyed decoration cache hits.
                let text: SharedString = if idx % 2 == 0 {
                    format!("let var_{idx} = {idx};").into()
                } else {
                    format!(
                        "let long_source_line_value_{idx} = compute_decoration_cache_entry({idx}, \"payload\");"
                    )
                    .into()
                };
                let shaped = window
                    .text_system()
                    .shape_text(
                        text.clone(),
                        px(14.0),
                        &[gpui::TextRun {
                            len: text.len(),
                            font: font.clone(),
                            color: theme.colors.code_text,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        None,
                        None,
                    )
                    .expect("shape line")
                    .into_vec()
                    .into_iter()
                    .next()
                    .expect("single line");
                (text, shaped)
            })
            .collect();

        let highlight = CodeHighlightResult {
            language: CodeLanguageKey::Rust,
            spans: vec![CodeHighlightSpan {
                range: 0..3,
                class: CodeHighlightClass::Keyword,
            }],
        };
        let scale_bits = compute_scale_bits(window.scale_factor(), window.rem_size());

        for _frame in 0..3 {
            for (text, shaped) in &lines {
                let key = SourceDecorationCacheKey {
                    text: text.clone(),
                    byte_start: 0,
                    syntax_generation: 1,
                    theme_identity: 1,
                    base_color: theme.colors.code_text,
                    marked_range: None,
                    underline_thickness_bits: theme.dimensions.underline_thickness.to_bits(),
                    font: font.clone(),
                    font_size_bits: f32::from(px(14.0)).to_bits(),
                    scale_bits,
                    wrap_width_bits: None,
                    soft_wrap: false,
                };
                assert!(
                    cache
                        .get_or_decorate(key, shaped, &highlight, |r| r, &theme)
                        .is_some()
                );
            }
        }
        assert_eq!(cache.recolor_count(), line_count as u64);
        assert_eq!(cache.len(), line_count);
    });
}

#[gpui::test]
async fn text_input_ignores_ime_callbacks_when_unfocused_and_memoizes_shaping(
    cx: &mut TestAppContext,
) {
    init_globals(cx);

    let (host, visual) = cx.add_window_view(|_window, cx| FocusableInputHost {
        input: cx.new(|cx| TextInput::new(cx, TextInputOptions::default())),
        other: cx.focus_handle(),
    });
    visual.run_until_parked();

    // Focus away from TextInput; late IME callbacks must be ignored (BUG-023).
    host.update_in(visual, |host, window, cx| {
        window.activate_window();
        host.other.focus(window, cx);
        host.input.update(cx, |input, cx| {
            input.set_text_silent("safe", cx);
            input.set_selection(4..4, false, cx);
            input.composition_started(window, cx);
            assert!(!input.has_ime_composition());
            input.replace_and_mark_text_in_range(None, "leak", None, window, cx);
            assert!(!input.has_ime_composition());
            input.replace_text_in_range(None, "leak", window, cx);
            assert_eq!(input.text(), "safe");
        });
    });

    // Trigger repeated unchanged renders and verify shaping memoization hits.
    visual.run_until_parked();
    let initial_misses =
        host.read_with(visual, |host, cx| host.input.read(cx).layout_cache_misses());
    let initial_hits = host.read_with(visual, |host, cx| host.input.read(cx).layout_cache_hits());
    host.update_in(visual, |host, _window, cx| {
        host.input.update(cx, |_input, cx| cx.notify());
    });
    visual.run_until_parked();
    host.update_in(visual, |host, _window, cx| {
        host.input.update(cx, |_input, cx| cx.notify());
    });
    visual.run_until_parked();

    let (final_misses, final_hits) = host.read_with(visual, |host, cx| {
        let input = host.input.read(cx);
        (input.layout_cache_misses(), input.layout_cache_hits())
    });
    assert_eq!(final_misses, initial_misses);
    assert!(
        final_hits > initial_hits,
        "expected shaping cache hits to increase on unchanged rerenders (before={initial_hits}, after={final_hits})"
    );
}
