// @author kongweiguang

/// 脏状态使用真正的自定义键位作为输入；平台默认组合会被规范化掉，不能代表草稿变化。
#[gpui::test]
async fn preferences_dirty_state_tracks_draft_changes(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);

    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();

    handle
        .update(cx, |preferences, _window, _cx| {
            assert!(!preferences.has_unsaved_changes());
            preferences.startup_open = StartupOpenPreference::LastOpenedFile;
            assert!(preferences.has_unsaved_changes());
            preferences.startup_open = StartupOpenPreference::NewFile;
            assert!(!preferences.has_unsaved_changes());

            preferences.image_paste_behavior = ImagePasteBehavior::CopyToAssetsFolder;
            assert!(preferences.has_unsaved_changes());
            preferences.image_paste_behavior = ImagePasteBehavior::None;
            assert!(!preferences.has_unsaved_changes());

            preferences
                .keybindings
                .insert("save_document".into(), vec!["ctrl-alt-shift-s".into()]);
            assert!(preferences.has_unsaved_changes());
        })
        .expect("preferences window should be updateable");
}

#[gpui::test]
async fn applying_saved_preferences_keeps_window_open_and_focused(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);

    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();

    handle
        .update(cx, |preferences, window, cx| {
            preferences.startup_open = StartupOpenPreference::LastOpenedFile;
            assert!(preferences.has_unsaved_changes());
            let saved = AppPreferences {
                startup_open: StartupOpenPreference::LastOpenedFile,
                ..AppPreferences::default()
            };
            preferences.apply_saved_preferences(saved, window, cx);
        })
        .expect("preferences window should be updateable");
    cx.run_until_parked();

    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    let active_window = cx.update(|cx| cx.active_window().expect("window should be active"));
    assert_eq!(active_window.window_id(), handle.window_id());
    assert!(
        handle
            .update(cx, |preferences, window, _cx| preferences
                .focus_handle
                .is_focused(window))
            .expect("preferences window should remain updateable")
    );
    assert!(
        !handle
            .update(cx, |preferences, _window, _cx| preferences
                .has_unsaved_changes())
            .expect("preferences window should remain updateable")
    );
}

#[test]
fn numeric_preference_input_rejects_empty_non_numeric_and_out_of_range_values() {
    assert_eq!(
        parse_numeric_input(PreferencesNumericInput::FontSize, " 20 "),
        Some(20)
    );
    assert_eq!(
        parse_numeric_input(PreferencesNumericInput::ResidentMib, "1024"),
        Some(1_024)
    );
    assert_eq!(
        parse_numeric_input(PreferencesNumericInput::FontSize, ""),
        None
    );
    assert_eq!(
        parse_numeric_input(PreferencesNumericInput::FontSize, "large"),
        None
    );
    assert_eq!(
        parse_numeric_input(PreferencesNumericInput::FontSize, "25"),
        None
    );
}

#[gpui::test]
async fn numeric_preference_text_input_updates_preview_and_stays_in_sync(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();

    handle
        .update(cx, |preferences, _window, cx| {
            let input =
                preferences.numeric_inputs[PreferencesNumericInput::FontSize.index()].clone();
            input.update(cx, |input, cx| {
                input.set_text("20", cx);
            });
        })
        .expect("preferences window should be updateable");
    cx.run_until_parked();
    handle
        .update(cx, |preferences, _window, cx| {
            assert_eq!(preferences.editor_font_size, 20);
            assert_eq!(
                cx.global::<ThemeManager>().current().typography.text_size,
                20.0
            );
            assert!(preferences.numeric_input_is_valid(PreferencesNumericInput::FontSize, cx));

            let input =
                preferences.numeric_inputs[PreferencesNumericInput::FontSize.index()].clone();
            input.update(cx, |input, cx| {
                input.set_text("999", cx);
            });
        })
        .expect("preferences window should remain updateable");
    cx.run_until_parked();
    handle
        .update(cx, |preferences, _window, cx| {
            assert_eq!(preferences.editor_font_size, 20);
            assert!(preferences.has_invalid_numeric_input(cx));
            preferences.activate_stepper(PreferencesStepperControl::FontSizeIncrease, cx);
        })
        .expect("preferences window should remain updateable");
    cx.run_until_parked();
    handle
        .update(cx, |preferences, _window, cx| {
            assert_eq!(preferences.editor_font_size, 21);
            assert_eq!(
                preferences.numeric_inputs[PreferencesNumericInput::FontSize.index()]
                    .read(cx)
                    .text(),
                "21"
            );
            assert!(!preferences.has_invalid_numeric_input(cx));
        })
        .expect("preferences window should remain updateable");
}

#[gpui::test]
async fn visual_accessibility_drafts_preview_and_restore_with_keyboard_focus(
    cx: &mut TestAppContext,
) {
    init_preferences_test_app(cx);
    cx.update(|cx| {
        crate::ui::visual_preferences::VisualPreferencesManager::init(
            cx,
            gmark_config::VisualAccessibilityPreferences::default(),
        );
    });
    let initial_reduced_motion = cx.update(|cx| {
        cx.global::<crate::ui::visual_preferences::VisualPreferencesManager>()
            .current()
            .reduced_motion
    });
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();

    handle
        .update(cx, |preferences, window, cx| {
            preferences.nav = PreferencesNav::Theme;
            preferences.accessibility_focus_handles[0][1].focus(window, cx);
            preferences.set_accessibility_override(
                PreferencesAccessibilityControl::ReducedMotion,
                gmark_config::AccessibilityOverride::Enabled,
                cx,
            );
            assert_eq!(
                preferences.visual_accessibility.reduced_motion,
                gmark_config::AccessibilityOverride::Enabled
            );
            assert!(preferences.has_unsaved_changes());
            assert!(
                cx.global::<crate::ui::visual_preferences::VisualPreferencesManager>()
                    .current()
                    .reduced_motion
            );
            assert!(preferences.accessibility_focus_handles[0][1].is_focused(window));

            preferences.restore_saved_visual_accessibility(cx);
            assert_eq!(
                preferences.visual_accessibility,
                gmark_config::VisualAccessibilityPreferences::default()
            );
            assert!(!preferences.has_unsaved_changes());
            assert_eq!(
                cx.global::<crate::ui::visual_preferences::VisualPreferencesManager>()
                    .current()
                    .reduced_motion,
                initial_reduced_motion
            );
        })
        .expect("preferences window should remain updateable");
}

#[gpui::test]
async fn visual_accessibility_controls_reflow_below_navigation_on_narrow_windows(
    cx: &mut TestAppContext,
) {
    init_preferences_test_app(cx);
    let handle = cx.update(|cx| {
        open_preferences_window_with_state(cx, AppPreferences::default(), "Preferences".into())
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(680.0), px(520.0)));
    handle
        .update(&mut visual, |preferences, _window, cx| {
            preferences.nav = PreferencesNav::Theme;
            cx.notify();
        })
        .expect("preferences window should remain updateable");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    let content = visual.debug_bounds("preferences-content").unwrap();
    let navigation = visual.debug_bounds("preferences-navigation").unwrap();
    let main = visual.debug_bounds("preferences-main").unwrap();
    let page = visual.debug_bounds("preferences-page-scroll").unwrap();
    assert_eq!(navigation.left(), content.left());
    assert_eq!(navigation.right(), content.right());
    assert!(main.top() >= navigation.bottom());
    for selector in [
        "preferences-accessibility-reduced-motion",
        "preferences-accessibility-reduced-transparency",
        "preferences-accessibility-high-contrast",
    ] {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        assert!(bounds.left() >= page.left(), "{selector} escaped left");
        assert!(bounds.right() <= page.right(), "{selector} escaped right");
    }
}

/// 回归验证：偏好设置窗口在高对比度与降低透明度同时启用时彻底零旧 `dialog_*` 颜色与 `Block` 依赖，
/// 浮层材质遵循强边框去阴影契约，且 `TextInput` 搜索与数值输入框在水平布局内不塌缩、校验闭环。
#[gpui::test]
async fn preferences_window_high_contrast_reduced_transparency_uses_workbench_tokens_and_text_inputs(
    cx: &mut TestAppContext,
) {
    let preference_sources = [
        (
            "mod.rs",
            include_str!("../../../../src/app/preferences/mod.rs"),
        ),
        (
            "window/state.rs",
            include_str!("../../../../src/app/preferences/window/state.rs"),
        ),
        (
            "window/constructor.rs",
            include_str!("../../../../src/app/preferences/window/constructor.rs"),
        ),
        (
            "window/controls.rs",
            include_str!("../../../../src/app/preferences/window/controls.rs"),
        ),
        (
            "window/option_controls.rs",
            include_str!("../../../../src/app/preferences/window/option_controls.rs"),
        ),
        (
            "window/input_controls.rs",
            include_str!("../../../../src/app/preferences/window/input_controls.rs"),
        ),
        (
            "window/editor_page.rs",
            include_str!("../../../../src/app/preferences/window/editor_page.rs"),
        ),
        (
            "window/render.rs",
            include_str!("../../../../src/app/preferences/window/render.rs"),
        ),
        (
            "window/search_results.rs",
            include_str!("../../../../src/app/preferences/window/search_results.rs"),
        ),
        (
            "window/shortcuts.rs",
            include_str!("../../../../src/app/preferences/window/shortcuts.rs"),
        ),
        (
            "window/shortcut_labels.rs",
            include_str!("../../../../src/app/preferences/window/shortcut_labels.rs"),
        ),
        (
            "window/startup_page.rs",
            include_str!("../../../../src/app/preferences/window/startup_page.rs"),
        ),
        (
            "window/status_bar_page.rs",
            include_str!("../../../../src/app/preferences/window/status_bar_page.rs"),
        ),
        (
            "window/theme_page.rs",
            include_str!("../../../../src/app/preferences/window/theme_page.rs"),
        ),
    ];
    for (file, source) in preference_sources {
        assert!(
            !source.contains("colors.dialog_") && !source.contains("c.dialog_"),
            "{file} must not read legacy dialog_* color tokens"
        );
        assert!(
            !source.contains("crate::components")
                && !source.contains("Entity<Block>")
                && !source.contains("BlockEvent")
                && !source.contains("BlockRecord"),
            "{file} must not depend on legacy crate::components::Block"
        );
    }

    init_preferences_test_app(cx);
    let accessibility = gmark_config::VisualAccessibilityPreferences {
        reduced_motion: gmark_config::AccessibilityOverride::System,
        reduced_transparency: gmark_config::AccessibilityOverride::Enabled,
        high_contrast: gmark_config::AccessibilityOverride::Enabled,
    };
    cx.update(|cx| {
        crate::ui::visual_preferences::VisualPreferencesManager::init(cx, accessibility);
        let resolved = crate::ui::visual_preferences::VisualPreferencesManager::resolved_in(cx);
        assert!(resolved.high_contrast);
        assert!(resolved.reduced_transparency);

        let theme = cx.global::<ThemeManager>().current().clone();
        let wb = &theme.colors.workbench;
        let mut dropdown = super::PreferencesWindow::dropdown_list(&theme);
        assert_eq!(
            dropdown.style().background,
            Some(gpui::Fill::from(wb.elevated_surface))
        );
        assert_eq!(dropdown.style().border_color, Some(wb.border_strong));
        assert!(
            dropdown
                .style()
                .box_shadow
                .as_ref()
                .is_none_or(|shadows| shadows.is_empty()),
            "dropdown_list must suppress shadows under high_contrast=true"
        );
    });

    let preferences = AppPreferences {
        visual_accessibility: accessibility,
        ..AppPreferences::default()
    };
    let handle =
        cx.update(|cx| open_preferences_window_with_state(cx, preferences, "Preferences".into()));
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(860.0), px(620.0)));

    for nav in [
        PreferencesNav::File,
        PreferencesNav::Editor,
        PreferencesNav::Theme,
        PreferencesNav::Image,
        PreferencesNav::Shortcuts,
        PreferencesNav::StatusBar,
    ] {
        handle
            .update(&mut visual, |preferences, _window, cx| {
                preferences.select_nav(nav, cx);
            })
            .expect("preferences window should switch pages");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
    }

    handle
        .update(&mut visual, |preferences, _window, cx| {
            preferences.select_nav(PreferencesNav::Editor, cx);
            let search = preferences.search_input.clone();
            search.update(cx, |input, cx| input.set_text("font", cx));
        })
        .expect("search input should accept text");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    handle
        .update(&mut visual, |preferences, _window, cx| {
            let search_bounds = preferences
                .search_input
                .read(cx)
                .last_bounds()
                .expect("search TextInput should paint under high contrast");
            assert!(search_bounds.size.width > px(20.0));
            let strings = cx.global::<I18nManager>().strings();
            assert!(
                !preferences
                    .preference_search_results(strings, cx)
                    .is_empty()
            );

            preferences.clear_search(cx);
            assert!(preferences.search_query(cx).is_empty());

            let font_input =
                preferences.numeric_inputs[PreferencesNumericInput::FontSize.index()].clone();
            font_input.update(cx, |input, cx| input.set_text("19", cx));
        })
        .expect("numeric input should accept valid value");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    handle
        .update(&mut visual, |preferences, _window, cx| {
            assert_eq!(preferences.editor_font_size, 19);
            assert!(!preferences.has_invalid_numeric_input(cx));
            let numeric_bounds = preferences.numeric_inputs
                [PreferencesNumericInput::FontSize.index()]
            .read(cx)
            .last_bounds()
            .expect("numeric TextInput should paint under high contrast");
            assert!(numeric_bounds.size.width > px(16.0));

            let font_input =
                preferences.numeric_inputs[PreferencesNumericInput::FontSize.index()].clone();
            font_input.update(cx, |input, cx| input.set_text("999", cx));
        })
        .expect("numeric input should reject out-of-range value");
    visual.run_until_parked();

    handle
        .update(&mut visual, |preferences, _window, cx| {
            assert_eq!(preferences.editor_font_size, 19);
            assert!(preferences.has_invalid_numeric_input(cx));
        })
        .expect("preferences window should remain responsive");
}
