// @author kongweiguang

//! Real keyboard/mouse interaction regressions for settings dropdowns and the file threshold.

use gmark_config::{AppPreferences, FormatDefaultModes, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsSection, SettingsView};
use gmark_ui::{
    actions::DismissTransientUi,
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{TestAppContext, VisualTestContext, px, size};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Uses isolated initialization to avoid depending on the user's current theme and language.
fn init_globals(cx: &mut TestAppContext, language_id: &str) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, language_id);
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

/// Desktop shortcuts convert to actions first and must close the dropdown the same as the key fallback without a keymap.
#[gpui::test]
async fn dismiss_action_closes_the_open_dropdown(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(900.0), px(900.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let trigger = visual
        .debug_bounds("settings-format-mode-markdown")
        .expect("markdown trigger");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.open_select_id(), Some("settings-format-mode-markdown"));
        })
        .expect("open dropdown");

    visual.dispatch_action(DismissTransientUi);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.open_select_id(), None);
        })
        .expect("dismissed dropdown");
    assert!(
        visual
            .debug_bounds("settings-format-mode-markdown-panel")
            .is_none()
    );
}

/// Short options should align with the trigger edge, and the menu must not cross the right boundary of the settings row's group.
#[gpui::test]
async fn short_dropdown_stays_inside_the_settings_group(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(600.0), px(1100.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let row = visual
        .debug_bounds("settings-row-default-mode-markdown")
        .expect("mode row");
    let trigger = visual
        .debug_bounds("settings-format-mode-markdown")
        .expect("mode trigger");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let panel = visual
        .debug_bounds("settings-format-mode-markdown-panel")
        .expect("mode panel");
    assert!(panel.left() >= trigger.left() - px(1.0));
    assert!(panel.right() <= trigger.right() + px(1.0));
    assert!(panel.right() <= row.right() + px(1.0));
    assert!((panel.size.width - trigger.size.width).abs() <= px(1.0));
}

/// Long options may extend leftward, but must still align with the trigger's right edge and be constrained by viewport width.
#[gpui::test]
async fn long_dropdown_expands_left_from_the_trigger(cx: &mut TestAppContext) {
    init_globals(cx, "en-US");
    let directory = tempfile::tempdir().expect("isolated language directory");
    let dirs = gmark_config::AppDirs::from_root(directory.path().join("config"));
    cx.update(|cx| {
        let mut manager = I18nManager::new_with_language_id("en-US");
        let path = directory.path().join("long-language.json");
        std::fs::write(
            &path,
            r#"{"id":"long-language","name":"A deliberately very long language name","strings":{}}"#,
        )
        .expect("write language pack");
        manager
            .import_language_config_with_dirs(&path, &dirs)
            .expect("import isolated language pack");
        cx.set_global(manager);
    });
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(600.0), px(900.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let row = visual.debug_bounds("settings-row-language").expect("row");
    let trigger = visual
        .debug_bounds("settings-language-select")
        .expect("language trigger");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let panel = visual
        .debug_bounds("settings-language-select-panel")
        .expect("language panel");
    assert!(panel.size.width > trigger.size.width);
    assert!(panel.size.width <= px(220.0));
    assert!((panel.right() - trigger.right()).abs() <= px(1.0));
    assert!(panel.right() <= row.right() + px(1.0));
    assert!(panel.left() >= px(8.0));
}

/// Pointer and keyboard share one candidate cursor; pressing Enter after hovering must select the row under the pointer.
#[gpui::test]
async fn hovering_an_option_moves_the_keyboard_selection(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(900.0), px(900.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let trigger = visual
        .debug_bounds("settings-format-mode-markdown")
        .expect("markdown trigger");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let option = visual
        .debug_bounds("settings-format-mode-markdown-opt-source")
        .expect("source option");
    visual.simulate_mouse_move(option.center(), None, gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_keystrokes("enter");
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.preferences().default_view_modes.markdown, "source");
            assert_eq!(view.open_select_id(), None);
        })
        .expect("hovered option selected");
}

/// After a viewport resize the old anchor invalidates immediately; close the menu to avoid a dangling mask.
#[gpui::test]
async fn resizing_the_viewport_dismisses_the_open_dropdown(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(900.0), px(900.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let trigger = visual
        .debug_bounds("settings-format-mode-markdown")
        .expect("markdown trigger");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-format-mode-markdown-panel")
            .is_some()
    );

    visual.simulate_resize(size(px(700.0), px(800.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.open_select_id(), None);
        })
        .expect("dropdown closed after resize");
    assert!(visual.debug_bounds("settings-select-backdrop").is_none());
}

/// Verifies real mouse hit-testing and the close flow of the overlay, avoiding tests of settings state alone that would miss mask click-through.
#[gpui::test]
async fn dropdown_clicks_select_close_and_isolate_backdrop(cx: &mut TestAppContext) {
    init_globals(cx, "en-US");
    let persisted = Arc::new(Mutex::new(Vec::<FormatDefaultModes>::new()));
    let sink = Arc::clone(&persisted);
    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        persist_preferences: Arc::new(move |prefs| {
            sink.lock()
                .expect("persist lock")
                .push(prefs.default_view_modes);
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(AppPreferences::default(), hooks, window, cx);
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1200.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let trigger = visual
        .debug_bounds("settings-format-mode-json")
        .expect("json trigger");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let panel = visual
        .debug_bounds("settings-format-mode-json-panel")
        .expect("popup panel");
    let backdrop = visual
        .debug_bounds("settings-select-backdrop")
        .expect("viewport backdrop");
    assert!(panel.top() >= trigger.bottom());
    assert!(backdrop.size.width >= px(1099.0) && backdrop.size.height >= px(1199.0));
    let option = visual
        .debug_bounds("settings-format-mode-json-opt-source")
        .expect("source option");
    visual.simulate_click(option.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.open_select_id(), None);
            assert_eq!(view.preferences().default_view_modes.json, "source");
        })
        .expect("read selected state");
    // Keyboard opens from the focused trigger and moves to the next item.
    visual.simulate_keystrokes("space down enter");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.preferences().default_view_modes.json, "split");
            assert_eq!(view.open_select_id(), None);
        })
        .expect("keyboard selection");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-format-mode-json-panel")
            .is_none()
    );
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_keystrokes("escape");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-format-mode-json-panel")
            .is_none()
    );
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_click(gpui::point(px(1050.0), px(1000.0)), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-format-mode-json-panel")
            .is_none()
    );
    handle
        .update(&mut visual, |view, _, cx| {
            view.toggle_select("one", cx);
            view.toggle_select("two", cx);
            assert_eq!(view.open_select_id(), Some("two"));
            view.set_search_query("json", cx);
            assert_eq!(view.open_select_id(), None);
            view.toggle_select("one", cx);
            view.select_section(SettingsSection::Editor, cx);
            assert_eq!(view.open_select_id(), None);
        })
        .expect("dropdown closure on navigation");
    drop(visual);
    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();
    assert_eq!(
        persisted
            .lock()
            .expect("persist lock")
            .last()
            .expect("saved")
            .json,
        "split"
    );
}

/// File mode rows keep controls in the same column even in a narrow content area, avoiding labels being pushed out of the viewport.
#[gpui::test]
async fn file_mode_rows_remain_aligned_in_a_narrow_window(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(600.0), px(1100.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let viewport = visual
        .debug_bounds("settings-content-scroll")
        .expect("content viewport");
    assert!(viewport.right() <= px(600.0));
    let mut x = None;
    for (row, control) in [
        (
            "settings-row-default-mode-markdown",
            "settings-format-mode-markdown",
        ),
        (
            "settings-row-default-mode-json",
            "settings-format-mode-json",
        ),
        (
            "settings-row-default-mode-jsonl",
            "settings-format-mode-jsonl",
        ),
        (
            "settings-row-default-mode-csv_tsv",
            "settings-format-mode-csv",
        ),
        ("settings-row-default-mode-svg", "settings-format-mode-svg"),
    ] {
        let row = visual.debug_bounds(row).expect("mode row");
        let control = visual.debug_bounds(control).expect("mode control");
        assert!(
            row.left() >= viewport.left() && row.right() <= viewport.right(),
            "mode row escapes viewport: {row:?} {viewport:?}"
        );
        assert!(
            control.left() >= viewport.left() && control.right() <= viewport.right(),
            "mode control escapes viewport: {control:?} {viewport:?}"
        );
        assert!(control.left() >= row.left() && control.right() <= row.right());
        assert!(control.top() >= row.top() && control.bottom() <= row.bottom());
        if let Some(previous) = x {
            assert_eq!(control.left(), previous);
        }
        x = Some(control.left());
    }
}

/// Commit and focus-loss correct invalid values; after preset operations, text and preferences must not overwrite each other again.
#[gpui::test]
async fn resident_threshold_input_clamps_restores_and_tracks_presets(cx: &mut TestAppContext) {
    init_globals(cx, "en-US");
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1500.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let input = visual
        .debug_bounds("settings-max-resident-box")
        .expect("threshold input");
    visual.simulate_click(input.center(), gpui::Modifiers::none());
    visual.simulate_keystrokes("ctrl-a");
    visual.simulate_input("10000");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(
                view.preferences()
                    .document_loading
                    .effective_max_resident_mib(),
                1024
            )
        })
        .expect("read clamped value");
    visual.simulate_keystrokes("ctrl-a");
    visual.simulate_input("abc");
    visual.simulate_click(gpui::point(px(1050.0), px(1300.0)), gpui::Modifiers::none());
    visual.run_until_parked();
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(
                view.preferences()
                    .document_loading
                    .effective_max_resident_mib(),
                1024
            )
        })
        .expect("read restored value");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let preset = visual
        .debug_bounds("settings-max-resident-preset-16")
        .expect("preset");
    visual.simulate_click(preset.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_click(input.center(), gpui::Modifiers::none());
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(
                view.preferences()
                    .document_loading
                    .effective_max_resident_mib(),
                16
            )
        })
        .expect("preset remains after submit");
}

/// Search results must both locate the section and show the corresponding setting, preventing the index from drifting out of sync with filtering.
#[gpui::test]
async fn localized_setting_labels_search_to_visible_controls(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(900.0)));
    for (query, section, selector) in [
        (
            "减少透明度",
            SettingsSection::Appearance,
            "settings-reduced-transparency-system",
        ),
        (
            "减少动态效果",
            SettingsSection::Appearance,
            "settings-reduced-motion-system",
        ),
        (
            "PDF",
            SettingsSection::FilesAndModes,
            "settings-row-fixed-mode-pdf",
        ),
        (
            "JSONL",
            SettingsSection::FilesAndModes,
            "settings-format-mode-jsonl",
        ),
    ] {
        handle
            .update(&mut visual, |view, _, cx| {
                view.set_search_query(query, cx);
                assert!(
                    view.matching_sections(cx).contains_key(&section),
                    "missing {query}"
                );
                view.select_section(section, cx);
            })
            .expect("search");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            visual.debug_bounds(selector).is_some(),
            "matching row hidden: {query}"
        );
    }
}

/// When the imported language pack list exceeds the viewport, arrow-key movement must scroll the current candidate into view.
#[gpui::test]
async fn keyboard_scrolls_to_language_in_long_catalog(cx: &mut TestAppContext) {
    init_globals(cx, "en-US");
    let directory = tempfile::tempdir().expect("isolated languages directory");
    let dirs = gmark_config::AppDirs::from_root(directory.path().join("config"));
    cx.update(|cx| {
        let mut manager = I18nManager::new_with_language_id("en-US");
        for index in 0..20 {
            let path = directory.path().join(format!("pack-{index}.json"));
            std::fs::write(
                &path,
                format!(
                    r#"{{"id":"custom-{index:02}","name":"Language {index:02}","strings":{{}}}}"#
                ),
            )
            .expect("write pack");
            manager
                .import_language_config_with_dirs(&path, &dirs)
                .expect("import isolated pack");
        }
        cx.set_global(manager);
    });
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(900.0), px(380.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let trigger = visual
        .debug_bounds("settings-language-select")
        .expect("language dropdown");
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    for _ in 0..21 {
        visual.simulate_keystrokes("down");
        visual.update(|window, cx| window.draw(cx).clear(cx));
    }
    let panel = visual
        .debug_bounds("settings-language-select-panel")
        .expect("language panel");
    assert!(
        panel.bottom() <= trigger.top() || panel.top() >= trigger.bottom(),
        "panel must not cover its trigger"
    );
    let option = visual
        .debug_bounds("settings-language-select-opt-custom-19")
        .expect("last language");
    assert!(
        option.top() >= panel.top() && option.bottom() <= panel.bottom(),
        "keyboard selection must scroll into view: {option:?} {panel:?}"
    );
    visual.simulate_keystrokes("enter");
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.preferences().default_language_id, "custom-19")
        })
        .expect("last option selected");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let panel = visual
        .debug_bounds("settings-language-select-panel")
        .expect("reopened panel");
    let selected = visual
        .debug_bounds("settings-language-select-opt-custom-19")
        .expect("selected language");
    assert!(
        selected.top() >= panel.top() && selected.bottom() <= panel.bottom(),
        "mouse reopen must reveal selected language"
    );
    visual.simulate_click(trigger.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-language-select-panel")
            .is_none(),
        "repeat click closes without selecting another option"
    );
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.preferences().default_language_id, "custom-19")
        })
        .expect("selection unchanged");
}
