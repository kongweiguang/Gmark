// @author kongweiguang

//! Phase E 返工专项回归测试：
//! 1. 直接关闭承载 `SettingsView` 的窗口（`Drop` 路径）在防抖等待窗口内刷盘不丢数据；
//! 2. 经 `SettingsView` 导入主题/样式后继续修改其他设置不静默回滚，且同步极性；
//! 3. 外部 `ThemeManager::reload_user_packs()` 热重载后自动刷新 `SettingsView` 色板缓存并反映样式回退。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsSection, SettingsView};
use gmark_ui::{
    i18n::I18nManager,
    theme::{Theme, ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{BorrowAppContext as _, TestAppContext, VisualTestContext, px, size};
use tempfile::tempdir;

fn init_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn dropping_settings_window_within_debounce_window_flushes_on_drop(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let persisted = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let persisted_clone = Arc::clone(&persisted);

    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(250),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone.lock().expect("lock").push(prefs);
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let handle = cx.add_window(|window, cx| {
        SettingsView::new(AppPreferences::default(), hooks, window, cx)
    });
    cx.run_until_parked();

    handle
        .update(cx, |view, window, cx| {
            view.mutate_preferences(|p| p.editor_font_size = 24, cx);
            assert_eq!(view.saved_generation(), 0);
            // 直接关闭窗口触发 SettingsView::drop，不经过 Workbench::detach_state
            window.remove_window();
        })
        .expect("window should update");
    cx.run_until_parked();

    let saved = persisted.lock().expect("lock");
    assert_eq!(saved.len(), 1, "Drop must flush latest snapshot once");
    assert_eq!(saved[0].editor_font_size, 24);
}

#[gpui::test]
async fn importing_packs_via_settings_view_does_not_roll_back_on_subsequent_edits(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let dir = tempdir().expect("tempdir");
    let themes_dir = dir.path().join("themes");
    let styles_dir = dir.path().join("styles");
    let theme_src = dir.path().join("cobalt-dark.json");
    let style_src = dir.path().join("minimal-style.json");

    std::fs::write(
        &theme_src,
        r##"{
            "schema_version": 1,
            "id": "cobalt-dark",
            "name": "Cobalt Dark",
            "author": "kongweiguang",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": {
                "workbench": {
                    "accent": "#22C55E"
                }
            }
        }"##,
    )
    .expect("write theme");
    std::fs::write(
        &style_src,
        r#"{
            "schema_version": 1,
            "id": "minimal-style",
            "name": "Minimal Style",
            "author": "kongweiguang",
            "extends": "default",
            "layout": {
                "block_gap": 14.0
            }
        }"#,
    )
    .expect("write style");

    let persisted = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let persisted_clone = Arc::clone(&persisted);
    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone.lock().expect("lock").push(prefs);
            Ok(())
        }),
        themes_dir: Some(themes_dir.clone()),
        ..SettingsHostHooks::default()
    };

    let handle = cx.add_window(|window, cx| {
        SettingsView::new(AppPreferences::default(), hooks, window, cx)
    });
    cx.run_until_parked();

    handle
        .update(cx, |view, _window, cx| {
            view.import_theme_from_path(&theme_src, &themes_dir, cx)
                .expect("import theme");
            view.import_style_from_path(&style_src, &styles_dir, cx)
                .expect("import style");
            // 紧接着修改其他偏好项：不得回滚刚导入的主题、外观极性与样式
            view.mutate_preferences(|p| p.editor_font_size = 19, cx);
            assert_eq!(
                view.preferences().custom_theme_id.as_deref(),
                Some("cobalt-dark")
            );
            assert_eq!(view.preferences().theme_appearance, ThemeAppearance::Dark);
            assert_eq!(view.preferences().markdown_style_id, "minimal-style");
        })
        .expect("window should update");

    cx.background_executor.advance_clock(Duration::from_millis(40));
    cx.run_until_parked();

    let saved = persisted.lock().expect("lock");
    let last = saved.last().expect("preferences must be persisted");
    assert_eq!(last.custom_theme_id.as_deref(), Some("cobalt-dark"));
    assert_eq!(last.theme_appearance, ThemeAppearance::Dark);
    assert_eq!(last.markdown_style_id, "minimal-style");
    assert_eq!(last.editor_font_size, 19);
}

#[gpui::test]
async fn external_pack_hot_reload_syncs_swatches_and_deleted_style_fallback(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let dir = tempdir().expect("tempdir");
    let themes_dir = dir.path().join("themes");
    let styles_dir = dir.path().join("styles");
    std::fs::create_dir_all(&themes_dir).expect("create themes_dir");
    std::fs::create_dir_all(&styles_dir).expect("create styles_dir");

    let style_file = styles_dir.join("ephemeral-style.json");
    std::fs::write(
        &style_file,
        r#"{
            "schema_version": 1,
            "id": "ephemeral-style",
            "name": "Ephemeral Style",
            "extends": "default"
        }"#,
    )
    .expect("write style");

    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _cx| {
            m.set_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));
            let _ = m.set_markdown_style_by_id("ephemeral-style");
        });
    });

    let initial_prefs = AppPreferences {
        markdown_style_id: "ephemeral-style".to_owned(),
        ..AppPreferences::default()
    };

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        themes_dir: Some(themes_dir.clone()),
        ..SettingsHostHooks::default()
    };

    let handle = cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
    cx.run_until_parked();

    // 模拟外部 file_watch 拖入新主题包 + 删除当前外置样式包，并仅调用 ThemeManager::reload_user_packs()
    let dropped_theme = themes_dir.join("emerald-dark.json");
    std::fs::write(
        &dropped_theme,
        r##"{
            "schema_version": 1,
            "id": "emerald-dark",
            "name": "Emerald Dark",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": {
                "workbench": {
                    "accent": "#10B981"
                }
            }
        }"##,
    )
    .expect("drop theme");
    std::fs::remove_file(&style_file).expect("delete style");

    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _cx| {
            m.reload_user_packs();
        });
    });
    cx.run_until_parked();

    // 1. 新主题色板应自动热刷新，不再退回 Paper Dark 默认强调色
    handle
        .update(cx, |view, _window, cx| {
            let emerald = view
                .available_themes(cx)
                .into_iter()
                .find(|t| t.id == "emerald-dark")
                .expect("dropped theme should appear");
            let swatch = view.preview_swatch(&emerald);
            assert_ne!(
                swatch.accent,
                Theme::paper_dark().colors.workbench.accent,
                "hot-reloaded theme swatch must reflect custom accent instead of Paper fallback"
            );
            assert_eq!(
                cx.global::<ThemeManager>().current_markdown_style_id(),
                "default"
            );
            view.select_section(SettingsSection::MarkdownMedia, cx);
        })
        .expect("window should update");

    // 2. 渲染 Markdown 样式分区，确认回退后的 default 卡片可正常渲染不崩溃
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(960.0), px(680.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("settings-md-style-default").is_some(),
        "fallback default style card should render"
    );
}
