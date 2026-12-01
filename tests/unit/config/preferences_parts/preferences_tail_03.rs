// @author kongweiguang

#[gpui::test]
async fn preferences_search_navigates_and_stays_inside_compact_windows(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);

    for viewport in [size(px(720.0), px(520.0)), size(px(980.0), px(700.0))] {
        visual.simulate_resize(viewport);
        handle
            .update(&mut visual, |preferences, window, cx| {
                let input = preferences.search_input.clone();
                input.update(cx, |input, cx| {
                    input.set_text("theme", cx);
                });
                input.focus_handle(cx).focus(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();

        let content = visual.debug_bounds("preferences-content").unwrap();
        let search = visual.debug_bounds("preferences-search-input").unwrap();
        let clear = visual.debug_bounds("preferences-search-clear").unwrap();
        let results = visual.debug_bounds("preferences-search-results").unwrap();
        let first = visual.debug_bounds("preferences-search-result-0").unwrap();
        for (name, bounds) in [
            ("search", search),
            ("clear", clear),
            ("results", results),
            ("first result", first),
        ] {
            assert!(bounds.left() >= content.left(), "{name} escaped left");
            assert!(bounds.right() <= content.right(), "{name} escaped right");
            assert!(bounds.top() >= content.top(), "{name} escaped top");
            assert!(bounds.bottom() <= content.bottom(), "{name} escaped bottom");
        }
        assert_eq!(f32::from(first.size.height), 40.0);

        visual.simulate_click(first.center(), Modifiers::default());
        visual.run_until_parked();
        handle
            .update(&mut visual, |preferences, _window, cx| {
                assert_eq!(preferences.nav, PreferencesNav::Theme);
                assert!(preferences.search_query(cx).is_empty());
            })
            .unwrap();
    }

    handle
        .update(&mut visual, |preferences, window, cx| {
            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("status", cx);
            });
            input.focus_handle(cx).focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, cx| {
            let down = KeyDownEvent {
                keystroke: Keystroke::parse("down").expect("valid down keystroke"),
                is_held: false,
                prefer_character_input: false,
            };
            preferences.capture_shortcut_key(&down, window, cx);
            assert_eq!(preferences.search_selected, 1);
            let escape = KeyDownEvent {
                keystroke: Keystroke::parse("escape").expect("valid escape keystroke"),
                is_held: false,
                prefer_character_input: false,
            };
            preferences.capture_shortcut_key(&escape, window, cx);
            assert!(preferences.search_query(cx).is_empty());
            assert_eq!(preferences.search_selected, 0);
        })
        .unwrap();

    handle
        .update(&mut visual, |preferences, window, cx| {
            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("image", cx);
            });
            input.focus_handle(cx).focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, window, cx| {
            let enter = KeyDownEvent {
                keystroke: Keystroke::parse("enter").expect("valid enter keystroke"),
                is_held: false,
                prefer_character_input: false,
            };
            preferences.capture_shortcut_key(&enter, window, cx);
            assert_eq!(preferences.nav, PreferencesNav::Image);
            assert!(preferences.search_query(cx).is_empty());
        })
        .unwrap();

    handle
        .update(&mut visual, |preferences, _window, cx| {
            let input = preferences.search_input.clone();
            input.update(cx, |input, cx| {
                input.set_text("definitely-missing-setting", cx);
            });
        })
        .unwrap();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let content = visual.debug_bounds("preferences-content").unwrap();
    let empty = visual
        .debug_bounds("preferences-search-no-results")
        .unwrap();
    assert!(empty.left() >= content.left());
    assert!(empty.right() <= content.right());
    assert!(empty.top() >= content.top());
    assert!(empty.bottom() <= content.bottom());
}

#[gpui::test]
async fn theme_selection_previews_live_and_unsaved_preview_restores(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();

    handle
        .update(cx, |preferences, _window, cx| {
            preferences.nav = PreferencesNav::Theme;
            preferences.preview_theme_appearance(ThemeAppearance::Light, cx);
            preferences.preview_theme_palette(ThemePalette::Fleet, cx);
            assert_eq!(preferences.theme_appearance, ThemeAppearance::Light);
            assert_eq!(preferences.theme_palette, ThemePalette::Fleet);
            assert!(preferences.has_unsaved_changes());
            assert_eq!(
                cx.global::<ThemeManager>().current_theme_id(),
                "fleet-light"
            );
        })
        .expect("preferences window should be updateable");
    handle
        .update(cx, |preferences, _window, cx| {
            preferences.restore_saved_theme(cx);
            assert_eq!(preferences.theme_appearance, ThemeAppearance::System);
            assert_eq!(preferences.theme_palette, ThemePalette::Paper);
            assert!(!preferences.has_unsaved_changes());
            assert_eq!(
                cx.global::<ThemeManager>().selected_palette(),
                ThemePalette::Paper
            );
        })
        .expect("preferences window should be updateable");
}

#[gpui::test]
async fn follow_system_preview_keeps_selection_identity_and_restores(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();

    handle
        .update(cx, |preferences, _window, cx| {
            preferences.preview_theme_appearance(ThemeAppearance::System, cx);
            assert_eq!(preferences.theme_appearance, ThemeAppearance::System);
            assert_eq!(
                cx.global::<ThemeManager>().selected_appearance(),
                ThemeAppearance::System
            );

            preferences.restore_saved_theme(cx);
            assert_eq!(preferences.theme_appearance, ThemeAppearance::System);
            assert_eq!(
                cx.global::<ThemeManager>().selected_palette(),
                ThemePalette::Paper
            );
        })
        .expect("preferences window should be updateable");
}

#[gpui::test]
async fn editor_typography_steppers_preview_and_restore_in_compact_window(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(720.0), px(520.0)));
    handle
        .update(&mut visual, |preferences, _window, cx| {
            preferences.nav = PreferencesNav::Editor;
            // `gpui-pre 0.3.14` 的无头 `TestPlatform` 使用 `NoopTextSystem`（`all_font_names` 为空），
            // 测试中补齐确定性字体候选以验证下拉列表渲染、键盘选择与还原流程。
            if preferences.font_options.len() == 1 {
                preferences.font_options.push("Cascadia Mono".to_owned());
                preferences.font_options.push("Segoe UI".to_owned());
            }
            assert_eq!(
                preferences.font_options.first().map(String::as_str),
                Some("")
            );
            assert_eq!(
                preferences.dropdown_current_index(PreferencesDropdown::Font),
                0
            );
            assert!(preferences.font_options.len() > 1);
            cx.notify();
        })
        .unwrap();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    handle
        .update(&mut visual, |preferences, _window, cx| {
            let search_bounds = preferences
                .search_input
                .read(cx)
                .last_bounds()
                .expect("search TextInput should report painted bounds");
            assert!(
                search_bounds.size.width > px(20.0),
                "search TextInput must not collapse inside horizontal flex host: {search_bounds:?}"
            );
            for field in [
                PreferencesNumericInput::FontSize,
                PreferencesNumericInput::LineHeight,
                PreferencesNumericInput::ContentWidth,
            ] {
                let bounds = preferences.numeric_inputs[field.index()]
                    .read(cx)
                    .last_bounds()
                    .expect("numeric TextInput should report painted bounds");
                assert!(
                    bounds.size.width > px(16.0),
                    "{field:?} TextInput must not collapse inside stepper host: {bounds:?}"
                );
            }
        })
        .unwrap();

    let page = visual.debug_bounds("preferences-page-scroll").unwrap();
    for selector in [
        "preferences-editor-font-family",
        "preferences-editor-font-size",
        "preferences-editor-font-size-decrease",
        "preferences-editor-font-size-increase",
        "preferences-editor-line-height",
        "preferences-editor-line-height-decrease",
        "preferences-editor-line-height-increase",
        "preferences-editor-content-width",
        "preferences-editor-content-width-decrease",
        "preferences-editor-content-width-increase",
    ] {
        let bounds = visual.debug_bounds(selector).unwrap();
        assert!(bounds.left() >= page.left(), "{selector} escaped left");
        assert!(bounds.right() <= page.right(), "{selector} escaped right");
        assert!(bounds.top() >= page.top(), "{selector} escaped top");
        assert!(
            bounds.bottom() <= page.bottom(),
            "{selector} escaped bottom"
        );
    }

    let font_dropdown = visual
        .debug_bounds("preferences-editor-font-family")
        .unwrap();
    visual.simulate_click(font_dropdown.center(), Modifiers::default());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    let font_list = visual.debug_bounds("preferences-editor-font-list").unwrap();
    assert!(font_list.size.height <= px(260.0));
    assert!(
        visual
            .debug_bounds("preferences-editor-font-option-0")
            .is_some()
    );
    visual.simulate_keystrokes("down enter");
    visual.run_until_parked();

    let font_increase = visual
        .debug_bounds("preferences-editor-font-size-increase")
        .unwrap();
    visual.simulate_click(font_increase.center(), Modifiers::default());
    let line_height_increase = visual
        .debug_bounds("preferences-editor-line-height-increase")
        .unwrap();
    visual.simulate_click(line_height_increase.center(), Modifiers::default());
    let content_width_increase = visual
        .debug_bounds("preferences-editor-content-width-increase")
        .unwrap();
    visual.simulate_click(content_width_increase.center(), Modifiers::default());
    visual.run_until_parked();

    handle
        .update(&mut visual, |preferences, _window, cx| {
            assert_eq!(preferences.editor_font_size, 17);
            assert_eq!(preferences.editor_line_height_percent, 165);
            assert_eq!(preferences.editor_content_width, 1240);
            assert_eq!(preferences.editor_font_family, preferences.font_options[1]);
            assert!(preferences.has_unsaved_changes());
            assert_eq!(
                cx.global::<ThemeManager>().current().typography.text_size,
                17.0
            );
            assert_eq!(
                cx.global::<ThemeManager>()
                    .current()
                    .typography
                    .text_line_height,
                1.65
            );
            assert_eq!(
                cx.global::<ThemeManager>()
                    .current()
                    .dimensions
                    .centered_max_width,
                1240.0
            );
            assert_eq!(
                EditorSettings::editor_font_family(cx),
                preferences.font_options[1]
            );

            preferences.restore_saved_theme(cx);
            assert_eq!(preferences.editor_font_size, 16);
            assert_eq!(preferences.editor_line_height_percent, 160);
            assert_eq!(preferences.editor_content_width, 1200);
            assert!(preferences.editor_font_family.is_empty());
            assert!(!preferences.has_unsaved_changes());
            assert_eq!(
                cx.global::<ThemeManager>().current().typography.text_size,
                16.0
            );
            assert_eq!(
                cx.global::<ThemeManager>()
                    .current()
                    .typography
                    .text_line_height,
                1.6
            );
            assert_eq!(
                cx.global::<ThemeManager>()
                    .current()
                    .dimensions
                    .centered_max_width,
                1200.0
            );
            assert!(EditorSettings::editor_font_family(cx).is_empty());
            assert_eq!(
                preferences.dropdown_current_index(PreferencesDropdown::Font),
                0
            );
        })
        .unwrap();
}
