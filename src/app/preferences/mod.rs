// @author kongweiguang

//! Persistent app preferences and the preferences window.
//!
//! Pure editor settings state and normalizers are delegated to
//! `gmark_application::settings` so lower layers never depend back on the root crate.

use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::i18n::{I18nManager, LanguageCatalogEntry, language_id_for_locale_preferences};
use crate::theme::{Theme, ThemeAppearance, ThemeManager, ThemePalette};
use crate::window_chrome::{custom_titlebar_height, gmark_window_options, render_custom_titlebar};
use gmark_ui::{
    actions::{
        ShortcutCategory, ShortcutCommand, ShortcutDefinition, format_shortcut_for_display,
        install_keybindings, normalize_shortcut_config, normalize_shortcut_keys,
        resolved_shortcut_keys, shortcut_conflict_for, shortcut_definitions,
    },
    controls::switch::Switch,
    text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions, text_input_host},
    theme::workbench::{ResolvedVisualPreferences, SurfaceKind},
    visual_preferences::VisualPreferencesManager,
};

use gmark_application::settings::{
    EDITOR_CONTENT_WIDTH_STEP, EDITOR_LINE_HEIGHT_STEP, EditorSettingsState,
    MAX_EDITOR_CONTENT_WIDTH, MAX_EDITOR_FONT_SIZE, MAX_EDITOR_LINE_HEIGHT_PERCENT,
    MIN_EDITOR_CONTENT_WIDTH, MIN_EDITOR_FONT_SIZE, MIN_EDITOR_LINE_HEIGHT_PERCENT,
    normalize_editor_content_width, normalize_editor_font_family,
    normalize_editor_line_height_percent,
};
#[cfg(test)]
pub(crate) use gmark_config::ResourceInsertBehavior;
pub(crate) use gmark_config::{
    AppPreferences, AutoSavePreference, DocumentLoadingPreferences, ImagePasteBehavior,
    StartupOpenPreference, StatusBarButton, StatusBarPreferences, VisualAccessibilityPreferences,
};

const DEFAULT_LANGUAGE_ID: &str = gmark_config::DEFAULT_LANGUAGE_ID;
const PREFERENCES_NAV_WIDTH: f32 = 200.0;
const PREFERENCES_FORM_WIDTH: f32 = 560.0;
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CHECK_ICON: &str = "icon/ui/check.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";
const MINUS_ICON: &str = "icon/ui/minus.svg";
const PLUS_ICON: &str = "icon/ui/plus.svg";

/// Runtime-accessible editor settings mirrored from [`AppPreferences`] via
/// `gmark_application::EditorSettingsState` so the render path never touches disk.
#[derive(Clone)]
pub struct EditorSettings {
    state: EditorSettingsState,
}

impl Global for EditorSettings {}

impl EditorSettings {
    fn from_preferences(preferences: &AppPreferences) -> Self {
        Self {
            state: EditorSettingsState::from_preferences(preferences),
        }
    }

    /// 测试入口固定从默认偏好派生，避免读取宿主磁盘上的用户配置污染测试结果。
    #[cfg(test)]
    pub fn init(
        cx: &mut App,
        show_table_headers: bool,
        auto_save: AutoSavePreference,
        spell_check: bool,
    ) {
        let preferences = AppPreferences {
            show_table_headers,
            auto_save,
            spell_check,
            ..AppPreferences::default()
        };
        Self::init_from_preferences(cx, &preferences);
    }

    /// 从已加载的权威偏好一次性初始化运行态与排版参数，避免重复读取磁盘配置并防止漏字段。
    pub fn init_from_preferences(cx: &mut App, preferences: &AppPreferences) {
        let settings = Self::from_preferences(preferences);
        gmark_plugin_markdown::MarkdownEditorSettings::set_with_image_paste_behavior(
            settings.state.clone(),
            preferences.image_paste_behavior,
            cx,
        );
        gmark_plugin_source::SourceEditorSettings::set(settings.state.clone(), cx);
        gmark_workbench::GlobalEditorSettings::set(settings.state.clone(), cx);
        cx.set_global(settings);
        if cx.try_global::<ThemeManager>().is_some() {
            cx.update_global::<ThemeManager, _>(|theme_manager, _cx| {
                if let Some(custom_id) = preferences.custom_theme_id.as_deref() {
                    let _ = theme_manager.set_theme_by_id(custom_id, preferences.theme_appearance);
                }
                if theme_manager.current_markdown_style_id() != preferences.markdown_style_id {
                    let _ = theme_manager.set_markdown_style_by_id(&preferences.markdown_style_id);
                }
                theme_manager.set_editor_typography(
                    preferences.editor_font_size,
                    preferences.editor_line_height_percent,
                );
                theme_manager.set_editor_content_width(preferences.editor_content_width);
            });
            crate::theme::sync_current_gpui_kit_theme(cx);
        }
    }

    /// 更新运行态编辑器字体族并同步镜像至各编辑器与工作台全局设置。
    pub(super) fn update_editor_font_family(cx: &mut App, font_family: String) {
        let next_state = if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _cx| {
                settings.state.editor_font_family = font_family;
                settings.state.clone()
            })
        } else {
            let mut state = EditorSettingsState::from_preferences(&AppPreferences::default());
            state.editor_font_family = font_family;
            cx.set_global(Self {
                state: state.clone(),
            });
            state
        };
        gmark_plugin_markdown::MarkdownEditorSettings::set(next_state.clone(), cx);
        gmark_plugin_source::SourceEditorSettings::set(next_state.clone(), cx);
        gmark_workbench::GlobalEditorSettings::set(next_state, cx);
    }

    /// 用最新保存的偏好全量刷新运行态与各插件共享的全局设置镜像。
    pub(crate) fn sync_from_preferences(cx: &mut App, preferences: &AppPreferences) {
        let next_state = EditorSettingsState::from_preferences(preferences);
        if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _cx| {
                settings.state = next_state.clone();
            });
        } else {
            cx.set_global(Self {
                state: next_state.clone(),
            });
        }
        gmark_plugin_markdown::MarkdownEditorSettings::set(next_state.clone(), cx);
        gmark_plugin_markdown::MarkdownEditorSettings::set_image_paste_behavior(
            preferences.image_paste_behavior,
            cx,
        );
        gmark_plugin_source::SourceEditorSettings::set(next_state.clone(), cx);
        gmark_workbench::GlobalEditorSettings::set(next_state, cx);
    }

    /// 返回运行态是否在工作区文件树展示隐藏文件。
    #[must_use]
    pub(crate) fn show_hidden_files(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.show_hidden_files)
            .unwrap_or(false)
    }

    /// 返回运行态自动保存偏好设置。
    #[must_use]
    pub(crate) fn auto_save(cx: &App) -> AutoSavePreference {
        cx.try_global::<Self>()
            .map(|settings| settings.state.auto_save)
            .unwrap_or(AutoSavePreference::Off)
    }

    /// 返回运行态状态栏显隐与分段设置快照。
    #[must_use]
    pub(crate) fn status_bar_settings(
        cx: &App,
    ) -> gmark_application::settings::StatusBarSettingsState {
        cx.try_global::<Self>()
            .map(|settings| settings.state.status_bar.clone())
            .unwrap_or_default()
    }

    /// 返回是否在标签栏右侧展示额外快捷动作按钮（默认 `false`）。
    #[must_use]
    pub(crate) fn show_tab_bar_actions(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.show_tab_bar_actions)
            .unwrap_or(false)
    }

    /// 返回运行态媒体与附件展示偏好快照，供 HTML 导出与渲染共享。
    #[must_use]
    pub(crate) fn media_display(cx: &App) -> gmark_config::MediaDisplayPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.media_display)
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn editor_font_family(cx: &App) -> String {
        cx.try_global::<Self>()
            .map(|settings| settings.state.editor_font_family.clone())
            .unwrap_or_default()
    }
}

mod storage;
use storage::PreferencesNav;
#[cfg(test)]
use storage::*;
pub(crate) use storage::{
    apply_configured_language, import_language_config_and_select, load_or_create_app_preferences,
    read_app_preferences, save_preferences_from_window,
};

mod window;
pub(crate) use window::open_preferences_window;
