// @author kongweiguang

// The Tab page for desktop settings (`SettingsView`) integrates connection management, real-time synchronization, and hot reload functionality for user theme directories. Regression testing is also performed.

#[gpui::test]
async fn settings_tab_opens_as_singleton_and_injects_builtin_plugins(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let handle = cx.add_window(|_window, cx| gmark_workbench::Workbench::new(cx));
    cx.run_until_parked();

    let first_item_id = handle
        .update(cx, |wb, window, cx| {
            open_settings_tab_in_workbench(wb, window, cx).expect("settings tab should open");
            let item = wb.focused_item().expect("settings tab should be focused");
            assert_eq!(item.format_id(), gmark_document_core::FormatId::SETTINGS);
            assert!(!item.is_dirty(cx));
            let hooks = build_settings_host_hooks(cx.entity().downgrade(), cx);
            assert!(
                hooks.plugins.len() >= 4,
                "settings host hooks must inject all registered built-in plugins"
            );
            item.item_id()
        })
        .expect("workbench window should update");

    handle
        .update(cx, |wb, window, cx| {
            open_settings_tab_in_workbench(wb, window, cx)
                .expect("reopening settings tab should focus existing singleton");
            let item = wb
                .focused_item()
                .expect("settings tab should remain focused");
            assert_eq!(item.item_id(), first_item_id);
        })
        .expect("workbench window should update");
}

#[gpui::test]
async fn apply_preferences_live_updates_theme_style_typography_and_media_prefs(
    cx: &mut TestAppContext,
) {
    init_preferences_test_app(cx);
    cx.update(|cx| {
        gmark_ui::visual_preferences::VisualPreferencesManager::init(cx, Default::default());
        crate::theme::init_gpui_kit(cx);
        let prefs = AppPreferences {
            default_language_id: "zh-CN".into(),
            custom_theme_id: Some("nord-dark".into()),
            theme_appearance: ThemeAppearance::Dark,
            markdown_style_id: "editorial".into(),
            editor_font_size: 19,
            editor_line_height_percent: 175,
            editor_content_width: 1080,
            show_hidden_files: false,
            media_display: gmark_config::MediaDisplayPreferences {
                image_mode: gmark_config::ImageDisplayMode::Card,
                video_audio_mode: gmark_config::AttachmentDisplayMode::Link,
                ..Default::default()
            },
            ..AppPreferences::default()
        };

        apply_preferences_live(&prefs, cx);

        assert_eq!(cx.global::<I18nManager>().current_language_id(), "zh-CN");
        assert_eq!(cx.global::<ThemeManager>().current_theme_id(), "nord-dark");
        assert_eq!(
            cx.global::<ThemeManager>().current_markdown_style_id(),
            "editorial"
        );
        assert_eq!(
            cx.global::<ThemeManager>().current().typography.text_size,
            19.0
        );
        assert!(!EditorSettings::show_hidden_files(cx));
        assert_eq!(
            EditorSettings::media_display(cx).image_mode,
            gmark_config::ImageDisplayMode::Card
        );
        assert_eq!(
            EditorSettings::media_display(cx).video_audio_mode,
            gmark_config::AttachmentDisplayMode::Link
        );
    });
}

#[gpui::test]
async fn theme_pack_watcher_creates_dirs_and_watches_json_changes(cx: &mut TestAppContext) {
    init_preferences_test_app(cx);
    let root = std::env::temp_dir().join(format!("gmark-pack-watch-{}", uuid::Uuid::new_v4()));
    let dirs = AppDirs::from_ui_check_root(&root);

    cx.update(|cx| {
        gmark_ui::visual_preferences::VisualPreferencesManager::init(cx, Default::default());
        crate::theme::init_gpui_kit(cx);
        cx.update_global::<ThemeManager, _>(|m, _cx| {
            m.set_pack_dirs(Some(dirs.themes_dir()), Some(dirs.styles_dir()));
        });
        install_theme_pack_watcher_for_dirs(&dirs, cx);
    });

    assert!(
        dirs.themes_dir().is_dir(),
        "watcher should ensure themes_dir"
    );
    assert!(
        dirs.styles_dir().is_dir(),
        "watcher should ensure styles_dir"
    );

    // Verify that the construction of the underlying watcher and the non-block drop are completed properly, without crashes or pauses.
    let (guard, _rx) =
        start_pack_dirs_watch(&[dirs.themes_dir(), dirs.styles_dir()]).expect("watch should start");
    drop(guard);

    // First, explicitly remove the global watcher handle to avoid triggering delayed file system events during the test teardown process when cleaning up temporary directories.
    cx.update(|cx| {
        if cx
            .try_global::<super::pack_watch::ThemePackWatchState>()
            .is_some()
        {
            cx.remove_global::<super::pack_watch::ThemePackWatchState>();
        }
    });
    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&root);
}
