// @author kongweiguang

//! Core UI foundation tests: Unicode text boundaries, centered column, backdrop, visual preferences, and accessibility DTOs.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gmark_config::{
    AccessibilityOverride, SystemVisualPreferences, VisualAccessibilityPreferences,
};
use gmark_ui::{
    accessibility::{
        AccessibilityFold, AccessibilityFoldTarget, AccessibilityMode, MAX_EXPOSED_LINE_BYTES,
        MAX_EXPOSED_LINES, PaneAccessibilitySnapshot,
    },
    controls::{centered_column_ratio, centered_column_width},
    text_editing::{
        grapheme_range_at, logical_line_range_at, next_grapheme_boundary,
        previous_grapheme_boundary, word_range_at,
    },
    theme::Theme,
    transparency_backdrop::{checker_cell_size, contain_bounds},
    visual_preferences::{SystemVisualPreferencesProvider, VisualPreferencesManager},
};
use gpui::{BorrowAppContext, Bounds, TestAppContext, point, px, size};

/// Keep platform byte offsets inside complete user-perceived Unicode characters.
#[test]
fn text_selection_helpers_keep_extended_graphemes_intact() {
    let text = "A👨‍👩‍👧‍👦e\u{301}🇨🇳Z";
    let family_start = 1;
    let family_end = family_start + "👨‍👩‍👧‍👦".len();
    let accent_start = family_end;
    let accent_end = accent_start + "e\u{301}".len();
    let flag_start = accent_end;
    let flag_end = flag_start + "🇨🇳".len();

    assert_eq!(
        grapheme_range_at(text, family_start + 2),
        family_start..family_end
    );
    assert_eq!(
        grapheme_range_at(text, accent_start + 1),
        accent_start..accent_end
    );
    assert_eq!(
        grapheme_range_at(text, flag_start + 1),
        flag_start..flag_end
    );
    assert_eq!(previous_grapheme_boundary(text, family_end), family_start);
    assert_eq!(next_grapheme_boundary(text, family_start + 2), family_end);
}

/// Use default Unicode boundaries for CJK and whole graphemes for emoji and punctuation.
#[test]
fn word_selection_uses_unicode_words_and_grapheme_fallbacks() {
    let text = "word_2 中文, 👨‍👩‍👧‍👦!";
    let word_start = 0;
    let word_end = "word_2".len();
    let chinese_start = text.find("中文").expect("Chinese sample should exist");
    let emoji_start = text.find("👨‍👩‍👧‍👦").expect("emoji sample should exist");
    let emoji_end = emoji_start + "👨‍👩‍👧‍👦".len();

    assert_eq!(word_range_at(text, 2), word_start..word_end);
    assert_eq!(
        word_range_at(text, chinese_start + 1),
        chinese_start..chinese_start + "中".len()
    );
    assert_eq!(word_range_at(text, emoji_start + 2), emoji_start..emoji_end);
}

/// Keep line selection bounded to content even when the source uses CRLF separators.
#[test]
fn logical_line_selection_excludes_crlf_and_handles_the_final_line() {
    let text = "first\r\n第二\r\nthird";
    let second_start = "first\r\n".len();
    let second_end = second_start + "第二".len();

    assert_eq!(logical_line_range_at(text, 5), 0..5);
    assert_eq!(
        logical_line_range_at(text, second_start + 1),
        second_start..second_end
    );
    assert_eq!(
        logical_line_range_at(text, text.len()),
        second_end + 2..text.len()
    );
}

/// Centered content width remains constrained by the active theme's viewport bounds.
#[test]
fn centered_columns_keep_the_existing_viewport_bounds() {
    let dimensions = Theme::xcode_dark().dimensions;

    assert_eq!(
        centered_column_ratio(dimensions.centered_shrink_start, &dimensions),
        1.0
    );
    assert_eq!(
        centered_column_ratio(dimensions.centered_shrink_end, &dimensions),
        dimensions.centered_min_ratio
    );
    assert_eq!(centered_column_width(100.0, &dimensions), 52.0);
}

/// The transparent media's rectangular shape strictly matches the centered dimensions specified by ObjectFit::Contain. There is no overflow, and no whitespace is left around the edges.
#[test]
fn transparency_backdrop_contain_bounds_and_cell_size() {
    let container = Bounds::new(point(px(10.0), px(20.0)), size(px(400.0), px(200.0)));
    let square = contain_bounds(container, (100, 100));
    assert!((f32::from(square.origin.x) - 110.0).abs() < 0.01);
    assert!((f32::from(square.origin.y) - 20.0).abs() < 0.01);
    assert!((f32::from(square.size.width) - 200.0).abs() < 0.01);
    assert!((f32::from(square.size.height) - 200.0).abs() < 0.01);
    assert_eq!(checker_cell_size(square), 12.0);

    let wide = contain_bounds(container, (800, 200));
    assert!((f32::from(wide.origin.x) - 10.0).abs() < 0.01);
    assert!((f32::from(wide.origin.y) - 70.0).abs() < 0.01);
    assert!((f32::from(wide.size.width) - 400.0).abs() < 0.01);
    assert!((f32::from(wide.size.height) - 100.0).abs() < 0.01);
}

#[test]
fn accessibility_snapshot_bounds_lines_utf8_safely_and_prunes_out_of_range_folds() {
    let long_line = "中".repeat(MAX_EXPOSED_LINE_BYTES);
    let mut lines = vec![(0, long_line)];
    for idx in 1..=(MAX_EXPOSED_LINES as u64 + 10) {
        lines.push((idx, format!("line {idx}")));
    }
    let snapshot = PaneAccessibilitySnapshot {
        title: "doc.md".into(),
        mode: AccessibilityMode::Live,
        dirty: true,
        status: "Ready".into(),
        lines,
        folds: vec![
            AccessibilityFold {
                start_line: 0,
                end_line: 5,
                collapsed: false,
                target: Some(AccessibilityFoldTarget::SourceLine),
            },
            AccessibilityFold {
                start_line: MAX_EXPOSED_LINES as u64 + 5,
                end_line: MAX_EXPOSED_LINES as u64 + 8,
                collapsed: true,
                target: None,
            },
        ],
        ..PaneAccessibilitySnapshot::default()
    }
    .bounded();

    assert_eq!(snapshot.lines.len(), MAX_EXPOSED_LINES);
    assert!(snapshot.lines[0].1.len() <= MAX_EXPOSED_LINE_BYTES);
    assert!(snapshot.lines[0].1.ends_with('…'));
    assert_eq!(snapshot.folds.len(), 1);
    assert_eq!(snapshot.folds[0].start_line, 0);

    let editor = snapshot.into_editor_snapshot(vec!["Update".into()], vec!["Save".into()]);
    assert_eq!(editor.mode.document_label(), "Live rendered view");
    assert_eq!(editor.update_actions, vec!["Update"]);
    assert_eq!(editor.close_actions, vec!["Save"]);
}

struct ToggleableProvider {
    high_contrast: Arc<AtomicBool>,
}

impl SystemVisualPreferencesProvider for ToggleableProvider {
    fn read(&self) -> SystemVisualPreferences {
        SystemVisualPreferences {
            high_contrast: self.high_contrast.load(Ordering::Acquire),
            reduced_transparency: false,
            reduced_motion: false,
        }
    }
}

#[gpui::test]
async fn visual_preferences_manager_uses_injected_provider_and_syncs_thread_mirror(
    cx: &mut TestAppContext,
) {
    let high_contrast = Arc::new(AtomicBool::new(false));
    let provider = Arc::new(ToggleableProvider {
        high_contrast: high_contrast.clone(),
    });

    cx.update(|cx| {
        VisualPreferencesManager::init_with_provider(
            cx,
            VisualAccessibilityPreferences::default(),
            provider,
        );
        assert!(!VisualPreferencesManager::resolved_in(cx).high_contrast);
        assert!(!VisualPreferencesManager::thread_current().high_contrast);

        high_contrast.store(true, Ordering::Release);
        let changed = cx.update_global::<VisualPreferencesManager, _>(|m, _| m.refresh_system());
        assert!(changed);
        assert!(VisualPreferencesManager::resolved_in(cx).high_contrast);
        assert!(VisualPreferencesManager::thread_current().high_contrast);

        let override_changed = cx.update_global::<VisualPreferencesManager, _>(|m, _| {
            m.set_preferences(VisualAccessibilityPreferences {
                high_contrast: AccessibilityOverride::Disabled,
                reduced_transparency: AccessibilityOverride::Enabled,
                reduced_motion: AccessibilityOverride::System,
            })
        });
        assert!(override_changed);
        let resolved = VisualPreferencesManager::resolved_in(cx);
        assert!(!resolved.high_contrast);
        assert!(resolved.reduced_transparency);
        assert_eq!(VisualPreferencesManager::thread_current(), resolved);
    });
}
