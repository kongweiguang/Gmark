// @author kongweiguang

//! Unit tests for settings page font fallback chain state operations, dedup, toggle switching, and search hits.

use std::sync::Arc;

use gmark_config::{AppPreferences, EditorFontStack, ThemeAppearance, ThemePalette};
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{SharedString, TestAppContext};

use crate::state_font::normalize_installed_font_names;
use crate::{SettingsHostHooks, SettingsSection, SettingsView};

fn init_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn font_stack_helpers_update_preferences_and_input_silently(cx: &mut TestAppContext) {
    init_globals(cx);
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));

    handle
        .update(cx, |view, _w, cx| {
            // Append primary font, fallback fonts, and generic keywords; duplicates dedupe case-insensitively.
            view.append_font_to_stack("Liga SFMono Nerd Font", cx);
            view.append_font_to_stack("'LXGW WenKai Mono Medium'", cx);
            view.append_font_to_stack("monospace", cx);
            view.append_font_to_stack("liga sfmono nerd font", cx);
            let expected = "Liga SFMono Nerd Font, LXGW WenKai Mono Medium, monospace";
            assert_eq!(view.preferences().editor_font_family, expected);
            assert_eq!(view.font_family_input.read(cx).text(), expected);

            // Move-left/move-right swap ordering; out-of-range moves stay idempotent.
            let gen_before_noop = view.edit_generation();
            view.move_font_in_stack(0, -1, cx);
            view.move_font_in_stack(2, 1, cx);
            assert_eq!(view.edit_generation(), gen_before_noop);

            view.move_font_in_stack(1, -1, cx);
            let swapped = "LXGW WenKai Mono Medium, Liga SFMono Nerd Font, monospace";
            assert_eq!(view.preferences().editor_font_family, swapped);
            assert_eq!(view.font_family_input.read(cx).text(), swapped);

            // Remove a middle entry and verify sync; out-of-range removal is ignored.
            view.remove_font_from_stack(9, cx);
            view.remove_font_from_stack(1, cx);
            let removed = "LXGW WenKai Mono Medium, monospace";
            assert_eq!(view.preferences().editor_font_family, removed);
            assert_eq!(view.font_family_input.read(cx).text(), removed);

            // Clearing restores the system default.
            view.clear_font_stack(cx);
            assert_eq!(view.preferences().editor_font_family, "");
            assert_eq!(view.font_family_input.read(cx).text(), "");

            // toggle_font_in_stack: add -> clicking again removes case-insensitively -> re-add.
            view.toggle_font_in_stack("Fira Code", cx);
            assert_eq!(view.preferences().editor_font_family, "Fira Code");
            view.toggle_font_in_stack("fira code", cx);
            assert_eq!(view.preferences().editor_font_family, "");
            view.toggle_font_in_stack("Fira Code", cx);
            assert_eq!(view.preferences().editor_font_family, "Fira Code");

            // font_family_input must match the config layer's MAX_EDITOR_FONT_FAMILY_CHARS cap.
            let max_len = gmark_application::settings::MAX_EDITOR_FONT_FAMILY_CHARS;
            let oversized = "a".repeat(max_len + 32);
            view.font_family_input.update(cx, |input, cx| {
                input.set_text(oversized, cx);
                assert_eq!(input.text().chars().count(), max_len);
            });
        })
        .expect("font stack helpers");
}

#[gpui::test]
async fn font_family_input_accepts_vscode_string_and_search_matches_fallback_keywords(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });

    let vscode_raw = "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace";
    handle
        .update(cx, |view, _w, cx| {
            view.font_family_input.update(cx, |input, cx| {
                input.set_text(vscode_raw, cx);
            });
        })
        .expect("set vscode font string");
    cx.run_until_parked();
    handle
        .update(cx, |view, _w, cx| {
            assert_eq!(view.preferences().editor_font_family, vscode_raw);
            assert_eq!(view.edit_generation(), 1);

            view.set_search_query("fallback", cx);
            assert!(
                view.matching_sections(cx)
                    .contains_key(&SettingsSection::Editor),
                "search query 'fallback' must hit Editor section"
            );
            view.set_search_query("回退", cx);
            assert!(
                view.matching_sections(cx)
                    .contains_key(&SettingsSection::Editor),
                "search query '回退' must hit Editor section"
            );
        })
        .expect("vscode string input and search");
}

#[test]
fn normalize_installed_font_names_filters_vertical_dedups_and_sorts() {
    let raw = vec![
        "@SimSun".to_owned(),
        "Consolas".to_owned(),
        "arial".to_owned(),
        "@MS Gothic".to_owned(),
        "Arial".to_owned(),
        "beta".to_owned(),
        "CONSOLAS".to_owned(),
        "Alpha".to_owned(),
    ];
    let normalized = normalize_installed_font_names(raw);
    assert_eq!(
        normalized,
        vec![
            SharedString::from("Alpha"),
            SharedString::from("arial"),
            SharedString::from("beta"),
            SharedString::from("Consolas"),
        ]
    );
}

#[gpui::test]
async fn toggle_font_preserves_comma_name_and_apply_warns_on_max_length(cx: &mut TestAppContext) {
    init_globals(cx);
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });

    handle
        .update(cx, |view, _w, cx| {
            // Comma-containing font names stay a single target via from_entries; they must not be wrongly split or lose the latter half.
            view.toggle_font_in_stack("Acme, Sans", cx);
            assert_eq!(view.preferences().editor_font_family, "Acme, Sans");
            assert!(view.status_notice.is_none());

            // Exceeding the 256-char cap should trigger a Warning notice instead of silently swallowing extra entries.
            let entries: Vec<String> = (0..12)
                .map(|idx| format!("VeryLongFontFamilyName_{idx:02}_Extra"))
                .collect();
            let oversized = EditorFontStack::from_entries(entries);
            view.apply_font_stack(oversized, cx);
            assert!(
                view.preferences().editor_font_family.chars().count()
                    <= gmark_application::settings::MAX_EDITOR_FONT_FAMILY_CHARS
            );
            let (level, message) = view
                .status_notice
                .as_ref()
                .expect("expected warning notice when font stack exceeds 256 chars");
            assert_eq!(*level, NoticeLevel::Warning);
            assert!(message.contains("256"), "unexpected notice: {message}");

            // When the value is unchanged but still over the cap, the warning notice must persist (not silently skipped due to changed == false).
            view.status_notice = None;
            let current = view.preferences().editor_font_family.clone();
            let mut next_entries = EditorFontStack::parse(&current).entries().to_vec();
            next_entries.push("OneMoreVeryLongFontFamilyThatCannotFitInLimit".to_owned());
            view.apply_font_stack(EditorFontStack::from_entries(next_entries), cx);
            assert_eq!(view.preferences().editor_font_family, current);
            assert_eq!(
                view.status_notice.as_ref().map(|(lvl, _)| *lvl),
                Some(NoticeLevel::Warning)
            );
        })
        .expect("comma name and max length warning");
}
