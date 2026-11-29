// @author kongweiguang

//! Persistent app preferences and the preferences window.

use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::components::{
    Block, BlockEvent, BlockRecord, ShortcutCategory, ShortcutCommand, ShortcutDefinition,
    install_keybindings, normalize_shortcut_config, normalize_shortcut_keys,
    resolved_shortcut_keys, shortcut_conflict_for, shortcut_definitions, switch::Switch,
};
use crate::i18n::{I18nManager, LanguageCatalogEntry, language_id_for_locale_preferences};
use crate::theme::{Theme, ThemeAppearance, ThemeManager, ThemePalette};
use crate::window_chrome::{custom_titlebar_height, gmark_window_options, render_custom_titlebar};

pub(crate) use gmark_config::{
    AppPreferences, AutoSavePreference, DocumentLoadingPreferences, ImagePasteBehavior,
    ResourceInsertBehavior, StartupOpenPreference, StatusBarButton, StatusBarPreferences,
    VisualAccessibilityPreferences,
};

const DEFAULT_LANGUAGE_ID: &str = gmark_config::DEFAULT_LANGUAGE_ID;
#[cfg(test)]
const DEFAULT_EDITOR_FONT_SIZE: u8 = 16;
#[cfg(test)]
const DEFAULT_EDITOR_LINE_HEIGHT_PERCENT: u16 = 160;
const MIN_EDITOR_FONT_SIZE: u8 = 12;
const MAX_EDITOR_FONT_SIZE: u8 = 24;
const MIN_EDITOR_LINE_HEIGHT_PERCENT: u16 = 120;
const MAX_EDITOR_LINE_HEIGHT_PERCENT: u16 = 200;
const EDITOR_LINE_HEIGHT_STEP: u16 = 5;
#[cfg(test)]
const DEFAULT_EDITOR_CONTENT_WIDTH: u16 = 1200;
const MIN_EDITOR_CONTENT_WIDTH: u16 = 680;
const MAX_EDITOR_CONTENT_WIDTH: u16 = 1600;
const EDITOR_CONTENT_WIDTH_STEP: u16 = 40;
const MAX_EDITOR_FONT_FAMILY_CHARS: usize = 80;

fn normalize_editor_line_height_percent(value: u16) -> u16 {
    let clamped = value.clamp(
        MIN_EDITOR_LINE_HEIGHT_PERCENT,
        MAX_EDITOR_LINE_HEIGHT_PERCENT,
    );
    ((clamped + EDITOR_LINE_HEIGHT_STEP / 2) / EDITOR_LINE_HEIGHT_STEP * EDITOR_LINE_HEIGHT_STEP)
        .clamp(
            MIN_EDITOR_LINE_HEIGHT_PERCENT,
            MAX_EDITOR_LINE_HEIGHT_PERCENT,
        )
}

fn normalize_editor_content_width(value: u16) -> u16 {
    let clamped = value.clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH);
    ((clamped + EDITOR_CONTENT_WIDTH_STEP / 2) / EDITOR_CONTENT_WIDTH_STEP
        * EDITOR_CONTENT_WIDTH_STEP)
        .clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH)
}

fn normalize_editor_font_family(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_EDITOR_FONT_FAMILY_CHARS)
        .collect()
}
const PREFERENCES_NAV_WIDTH: f32 = 200.0;
const PREFERENCES_FORM_WIDTH: f32 = 560.0;
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CHECK_ICON: &str = "icon/ui/check.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";
const MINUS_ICON: &str = "icon/ui/minus.svg";
const PLUS_ICON: &str = "icon/ui/plus.svg";

/// Status Bar Settings
#[derive(Clone)]
struct StatusBarSettings {
    status_bar_enabled: bool,
    status_bar_show_word_count: bool,
    status_bar_show_cursor_position: bool,
    status_bar_show_sidebar_toggle: bool,
    status_bar_show_mode_switch: bool,
    custom_buttons: Vec<StatusBarButton>,
}

/// Runtime-accessible editor settings mirrored from [`AppPreferences`] so the
/// render path can read them without touching disk. Toggling persists the new
/// value back to the preferences file.
#[derive(Clone)]
pub struct EditorSettings {
    show_table_headers: bool,
    show_hidden_files: bool,
    auto_save: AutoSavePreference,
    spell_check: bool,
    auto_pair_brackets: bool,
    auto_pair_markdown: bool,
    code_folding: bool,
    format_on_save: bool,
    editor_font_family: String,
    show_tab_bar_actions: bool,
    status_bar_settings: StatusBarSettings,
}

impl Global for EditorSettings {}

impl EditorSettings {
    fn from_preferences(preferences: &AppPreferences) -> Self {
        Self {
            show_table_headers: preferences.show_table_headers,
            show_hidden_files: preferences.show_hidden_files,
            auto_save: preferences.auto_save,
            spell_check: preferences.spell_check,
            auto_pair_brackets: preferences.auto_pair_brackets,
            auto_pair_markdown: preferences.auto_pair_markdown,
            code_folding: preferences.code_folding,
            format_on_save: preferences.format_on_save,
            editor_font_family: normalize_editor_font_family(&preferences.editor_font_family),
            show_tab_bar_actions: preferences.show_tab_bar_actions,
            status_bar_settings: StatusBarSettings {
                status_bar_enabled: preferences.status_bar.enabled,
                status_bar_show_word_count: preferences.status_bar.show_word_count,
                status_bar_show_cursor_position: preferences.status_bar.show_cursor_position,
                status_bar_show_sidebar_toggle: preferences.status_bar.show_sidebar_toggle,
                status_bar_show_mode_switch: preferences.status_bar.show_mode_switch,
                custom_buttons: preferences.status_bar.custom_buttons.clone(),
            },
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
        cx.set_global(Self::from_preferences(preferences));
        if cx.try_global::<ThemeManager>().is_some() {
            cx.update_global::<ThemeManager, _>(|theme_manager, _cx| {
                theme_manager.set_editor_typography(
                    preferences.editor_font_size,
                    preferences.editor_line_height_percent,
                );
                theme_manager.set_editor_content_width(preferences.editor_content_width);
            });
        }
    }

    /// Whether table top rows are styled as headers. Defaults to `true` when
    /// the global has not been installed (e.g. in unit tests).
    pub fn show_table_headers(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.show_table_headers)
            .unwrap_or(true)
    }

    /// 工作区是否加载隐藏文件和隐藏目录；未初始化全局设置时默认返回 `false`。
    pub(crate) fn show_hidden_files(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|settings| settings.show_hidden_files)
    }

    #[cfg(test)]
    pub(crate) fn set_show_hidden_files_for_test(cx: &mut App, show: bool) {
        if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _cx| {
                settings.show_hidden_files = show;
            });
        } else {
            let mut settings = Self::from_preferences(&AppPreferences::default());
            settings.show_hidden_files = show;
            cx.set_global(settings);
        }
    }

    pub fn set_show_table_headers(cx: &mut App, show_table_headers: bool) {
        // 原地更新已有全局状态，避免新增运行态设置项时在重建路径中被静默重置为默认值。
        if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _cx| {
                settings.show_table_headers = show_table_headers;
            });
        } else {
            let mut settings = Self::from_preferences(&AppPreferences::default());
            settings.show_table_headers = show_table_headers;
            cx.set_global(settings);
        }
        match read_app_preferences() {
            Ok(mut preferences) => {
                preferences.show_table_headers = show_table_headers;
                if let Err(err) = save_app_preferences(&preferences) {
                    eprintln!("failed to save table header preference: {err}");
                }
            }
            Err(err) => eprintln!("failed to read table header preference: {err}"),
        }
    }

    pub fn status_bar_preferences(cx: &App) -> StatusBarPreferences {
        cx.try_global::<Self>()
            .map(|s| StatusBarPreferences {
                enabled: s.status_bar_settings.status_bar_enabled,
                show_word_count: s.status_bar_settings.status_bar_show_word_count,
                show_cursor_position: s.status_bar_settings.status_bar_show_cursor_position,
                show_sidebar_toggle: s.status_bar_settings.status_bar_show_sidebar_toggle,
                show_mode_switch: s.status_bar_settings.status_bar_show_mode_switch,
                custom_buttons: s.status_bar_settings.custom_buttons.clone(),
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn set_status_bar_preferences_for_test(
        cx: &mut App,
        preferences: StatusBarPreferences,
    ) {
        cx.update_global::<Self, _>(|settings, _cx| {
            settings.status_bar_settings = StatusBarSettings {
                status_bar_enabled: preferences.enabled,
                status_bar_show_word_count: preferences.show_word_count,
                status_bar_show_cursor_position: preferences.show_cursor_position,
                status_bar_show_sidebar_toggle: preferences.show_sidebar_toggle,
                status_bar_show_mode_switch: preferences.show_mode_switch,
                custom_buttons: preferences.custom_buttons,
            };
        });
    }

    pub(crate) fn auto_save(cx: &App) -> AutoSavePreference {
        cx.try_global::<Self>()
            .map(|settings| settings.auto_save)
            .unwrap_or_default()
    }

    pub(crate) fn spell_check(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.spell_check)
            .unwrap_or(false)
    }

    pub(crate) fn auto_pair_brackets(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.auto_pair_brackets)
            .unwrap_or(true)
    }

    pub(crate) fn auto_pair_markdown(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.auto_pair_markdown)
            .unwrap_or(true)
    }

    pub(crate) fn code_folding(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.code_folding)
            .unwrap_or(true)
    }

    pub(crate) fn format_on_save(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|settings| settings.format_on_save)
    }

    pub(crate) fn editor_font_family(cx: &App) -> String {
        cx.try_global::<Self>()
            .map(|settings| settings.editor_font_family.clone())
            .unwrap_or_default()
    }

    pub(crate) fn show_tab_bar_actions(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|settings| settings.show_tab_bar_actions)
    }

    #[cfg(test)]
    pub(crate) fn set_show_tab_bar_actions_for_test(cx: &mut App, show: bool) {
        cx.update_global::<Self, _>(|settings, _cx| {
            settings.show_tab_bar_actions = show;
        });
    }
}
mod storage;
use storage::PreferencesNav;
#[cfg(test)]
use storage::*;
pub(crate) use storage::{
    apply_configured_language, first_existing_recent_markdown_file,
    import_language_config_and_select, load_or_create_app_preferences, read_app_preferences,
    save_app_preferences, save_preferences_from_window,
};

mod window;
pub(crate) use window::{localized_shortcut_command_label, open_preferences_window};
