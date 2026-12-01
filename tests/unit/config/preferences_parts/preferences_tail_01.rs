// @author kongweiguang

#[gpui::test]
async fn preferences_switches_share_stable_mouse_and_keyboard_focus(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(720.0), px(520.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    handle
        .update(&mut visual, |preferences, window, cx| {
            preferences.switch_focus_handles[PreferencesSwitch::SpellCheck.index()].focus(window, cx);
        })
        .unwrap();
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, cx| {
            assert!(!preferences.spell_check);
            assert!(preferences.switch_focus_handles[0].is_focused(window));
            assert!(preferences.has_unsaved_changes());
            preferences.switch_focus_handles[PreferencesSwitch::ShowHiddenFiles.index()]
                .focus(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, cx| {
            assert!(preferences.show_hidden_files);
            assert!(
                preferences.switch_focus_handles[PreferencesSwitch::ShowHiddenFiles.index()]
                    .is_focused(window)
            );
            preferences.select_nav(PreferencesNav::Editor, cx);
            preferences.switch_focus_handles[PreferencesSwitch::AutoPairBrackets.index()]
                .focus(window, cx);
        })
        .unwrap();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, cx| {
            assert!(!preferences.auto_pair_brackets);
            assert!(
                preferences.switch_focus_handles[PreferencesSwitch::AutoPairBrackets.index()]
                    .is_focused(window)
            );
            preferences.switch_focus_handles[PreferencesSwitch::AutoPairMarkdown.index()]
                .focus(window, cx);
        })
        .unwrap();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, cx| {
            assert!(!preferences.auto_pair_markdown);
            assert!(
                preferences.switch_focus_handles[PreferencesSwitch::AutoPairMarkdown.index()]
                    .is_focused(window)
            );
            preferences.switch_focus_handles[PreferencesSwitch::ShowTabBarActions.index()]
                .focus(window, cx);
        })
        .unwrap();

    handle
        .update(&mut visual, |preferences, window, _cx| {
            assert!(
                preferences.switch_focus_handles[PreferencesSwitch::ShowTabBarActions.index()]
                    .is_focused(window)
            );
            assert!(!preferences.show_tab_bar_actions);
        })
        .unwrap();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let tab_actions = visual
        .debug_bounds(PreferencesSwitch::ShowTabBarActions.id())
        .expect("tab-bar actions switch should render");
    assert_eq!(tab_actions.size, size(px(36.0), px(20.0)));
    for preference in [
        PreferencesSwitch::AutoPairBrackets,
        PreferencesSwitch::AutoPairMarkdown,
    ] {
        let bounds = visual
            .debug_bounds(preference.id())
            .unwrap_or_else(|| panic!("missing {}", preference.id()));
        assert_eq!(bounds.size, size(px(36.0), px(20.0)));
    }
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, cx| {
            assert!(preferences.show_tab_bar_actions);
            assert!(
                preferences.switch_focus_handles[PreferencesSwitch::ShowTabBarActions.index()]
                    .is_focused(window)
            );
            preferences.select_nav(PreferencesNav::StatusBar, cx);
            preferences.switch_focus_handles[PreferencesSwitch::StatusBarEnabled.index()]
                .focus(window, cx);
        })
        .unwrap();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, _cx| {
            assert!(!preferences.status_bar_enabled);
            assert!(
                preferences.switch_focus_handles[PreferencesSwitch::StatusBarEnabled.index()]
                    .is_focused(window)
            );
        })
        .unwrap();

    let word_count = visual
        .debug_bounds(PreferencesSwitch::StatusBarWordCount.id())
        .expect("word-count switch should render");
    assert_eq!(word_count.size, size(px(36.0), px(20.0)));
    visual.simulate_click(word_count.center(), Modifiers::default());
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, _cx| {
            assert!(!preferences.status_bar_show_word_count);
            assert!(
                preferences.switch_focus_handles[PreferencesSwitch::StatusBarWordCount.index()]
                    .is_focused(window)
            );
        })
        .unwrap();

    for viewport in [size(px(720.0), px(520.0)), size(px(980.0), px(700.0))] {
        visual.simulate_resize(viewport);
        visual.update(|window, cx| {
            assert_eq!(window.scale_factor(), 2.0);
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        let page = visual.debug_bounds("preferences-page-scroll").unwrap();
        for preference in [
            PreferencesSwitch::StatusBarEnabled,
            PreferencesSwitch::StatusBarWordCount,
            PreferencesSwitch::StatusBarCursorPosition,
            PreferencesSwitch::StatusBarSidebarToggle,
            PreferencesSwitch::StatusBarModeSwitch,
        ] {
            let bounds = visual
                .debug_bounds(preference.id())
                .unwrap_or_else(|| panic!("missing {}", preference.id()));
            assert_eq!(bounds.size, size(px(36.0), px(20.0)));
            assert!(bounds.left() >= page.left());
            assert!(bounds.right() <= page.right());
            assert!(bounds.top() >= page.top());
            assert!(bounds.bottom() <= page.bottom());
        }
    }
}

#[gpui::test]
async fn preferences_dropdown_lists_open_below_their_triggers(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    for viewport in [size(px(720.0), px(520.0)), size(px(980.0), px(700.0))] {
        visual.simulate_resize(viewport);

        for (nav, dropdown, trigger_selector, list_selector) in [
        (
            PreferencesNav::File,
            PreferencesDropdown::Startup,
            "preferences-startup-dropdown",
            "preferences-startup-dropdown-list",
        ),
        (
            PreferencesNav::File,
            PreferencesDropdown::AutoSave,
            "preferences-auto-save-dropdown",
            "preferences-auto-save-dropdown-list",
        ),
        (
            PreferencesNav::Editor,
            PreferencesDropdown::Font,
            "preferences-editor-font-family",
            "preferences-editor-font-list",
        ),
        (
            PreferencesNav::Theme,
            PreferencesDropdown::Language,
            "preferences-language-dropdown",
            "preferences-language-dropdown-list",
        ),
        (
            PreferencesNav::Image,
            PreferencesDropdown::Image,
            "preferences-image-dropdown",
            "preferences-image-dropdown-list",
        ),
        ] {
            handle
                .update(&mut visual, |preferences, _window, cx| {
                    preferences.select_nav(nav, cx);
                    preferences.set_dropdown_open(dropdown, true);
                    cx.notify();
                })
                .expect("preferences window should remain updateable");
            visual.update(|window, cx| window.draw(cx).clear(cx));
            visual.run_until_parked();

            let trigger = visual
                .debug_bounds(trigger_selector)
                .unwrap_or_else(|| panic!("missing {trigger_selector}"));
            let list = visual
                .debug_bounds(list_selector)
                .unwrap_or_else(|| panic!("missing {list_selector}"));
            assert_eq!(
                list.top() - trigger.bottom(),
                px(4.0),
                "{list_selector} should open directly below {trigger_selector}"
            );
            assert_eq!(
                list.left(),
                trigger.left(),
                "{list_selector} should align with {trigger_selector}"
            );
            assert_eq!(
                list.right(),
                trigger.right(),
                "{list_selector} should align with {trigger_selector}"
            );
        }
    }
}

#[gpui::test]
async fn preferences_search_matches_unicode_categories_and_shortcuts(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        ThemeManager::init_with_preference(cx, ThemeAppearance::System, ThemePalette::Paper);
        gmark_ui::actions::init(cx);
        EditorSettings::init(cx, true, AutoSavePreference::Off, true);
    });
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "偏好设置".into())
    });
    cx.run_until_parked();

    handle
        .update(cx, |preferences, _window, cx| {
            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("状态栏", cx);
            });
            let strings = cx.global::<I18nManager>().strings();
            let results = preferences.preference_search_results(strings, cx);
            assert_eq!(results.len(), 5);
            assert!(
                results
                    .iter()
                    .all(|result| result.nav == PreferencesNav::StatusBar)
            );

            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("编辑器", cx);
            });
            let strings = cx.global::<I18nManager>().strings();
            let results = preferences.preference_search_results(strings, cx);
            assert_eq!(results.len(), 7);
            assert!(
                results
                    .iter()
                    .all(|result| result.nav == PreferencesNav::Editor)
            );

            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("侧栏", cx);
            });
            let strings = cx.global::<I18nManager>().strings();
            let results = preferences.preference_search_results(strings, cx);
            assert!(results.is_empty());

            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("快捷操作", cx);
            });
            let strings = cx.global::<I18nManager>().strings();
            let results = preferences.preference_search_results(strings, cx);
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].nav, PreferencesNav::Editor);

            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("保存", cx);
            });
            let strings = cx.global::<I18nManager>().strings();
            let results = preferences.preference_search_results(strings, cx);
            assert!(
                results
                    .iter()
                    .any(|result| result.nav == PreferencesNav::Shortcuts)
            );

            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("外观", cx);
            });
            let strings = cx.global::<I18nManager>().strings();
            let results = preferences.preference_search_results(strings, cx);
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].nav, PreferencesNav::Theme);

            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("配色", cx);
            });
            let strings = cx.global::<I18nManager>().strings();
            let results = preferences.preference_search_results(strings, cx);
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].nav, PreferencesNav::Theme);
        })
        .expect("preferences window should be updateable");
}
