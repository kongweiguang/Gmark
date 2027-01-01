// @author kongweiguang

//! Persistent app preferences, live runtime synchronization, settings tab wiring,
//! and hot-reload watching for user theme/style packs.
//!
//! Pure editor settings state and normalizers are delegated to
//! `gmark_application::settings` so lower layers never depend back on the root crate.

use gpui::*;

use crate::i18n::{I18nManager, language_id_for_locale_preferences};
use crate::theme::{ThemeManager, sync_current_gpui_kit_theme};
use gmark_application::settings::EditorSettingsState;
use gmark_ui::{
    actions::{install_keybindings, normalize_shortcut_config},
    visual_preferences::VisualPreferencesManager,
};

pub(crate) use gmark_config::{AppPreferences, AutoSavePreference, StartupOpenPreference};
#[cfg(test)]
pub(crate) use gmark_config::{
    DocumentLoadingPreferences, ImagePasteBehavior, ResourceInsertBehavior, StatusBarPreferences,
};

/// 将配置域 `TypstPreferences` 映射为 `gmark-plugin-typst` 的运行期偏好结构。
#[must_use]
pub(crate) fn typst_runtime_preferences_from_config(
    preferences: gmark_config::TypstPreferences,
) -> gmark_plugin_typst::TypstRuntimePreferences {
    let compile_cadence = match preferences.compile_mode {
        gmark_config::TypstCompileMode::Realtime => {
            gmark_plugin_typst::TypstCompileCadence::Realtime
        }
        gmark_config::TypstCompileMode::Balanced => {
            gmark_plugin_typst::TypstCompileCadence::Balanced
        }
        gmark_config::TypstCompileMode::OnSave => gmark_plugin_typst::TypstCompileCadence::OnSave,
    };
    let default_fit = match preferences.preview_fit_mode {
        gmark_config::TypstPreviewFitPreference::FitWidth => {
            gmark_plugin_typst::TypstDefaultFit::FitWidth
        }
        gmark_config::TypstPreviewFitPreference::FitPage => {
            gmark_plugin_typst::TypstDefaultFit::FitPage
        }
        gmark_config::TypstPreviewFitPreference::ActualSize => {
            gmark_plugin_typst::TypstDefaultFit::ActualSize
        }
    };
    let sandbox = match preferences.sandbox_mode {
        gmark_config::TypstSandboxMode::Workspace => {
            gmark_plugin_typst::TypstSandboxPolicy::Workspace
        }
        gmark_config::TypstSandboxMode::CurrentFileOnly => {
            gmark_plugin_typst::TypstSandboxPolicy::CurrentFileOnly
        }
    };
    let preview_appearance = match preferences.preview_appearance {
        gmark_config::TypstPreviewAppearance::FollowTheme => {
            gmark_plugin_typst::hooks::TypstPreviewAppearancePolicy::FollowTheme
        }
        gmark_config::TypstPreviewAppearance::OriginalPaper => {
            gmark_plugin_typst::hooks::TypstPreviewAppearancePolicy::OriginalPaper
        }
    };
    gmark_plugin_typst::TypstRuntimePreferences {
        compile_cadence,
        default_fit,
        sandbox,
        allow_package_downloads: preferences.allow_package_downloads,
        preview_appearance,
    }
}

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
        gmark_plugin_typst::TypstEditorSettings::set(
            typst_runtime_preferences_from_config(preferences.typst),
            cx,
        );
        gmark_workbench::GlobalEditorSettings::set(settings.state.clone(), cx);
        gmark_workbench::GlobalLoadingPolicy::set(preferences.document_loading.policy(), cx);
        if let Some(composition) = cx.try_global::<crate::composition::DesktopComposition>() {
            composition
                .open_router()
                .set_default_view_modes(settings.state.default_view_modes.clone());
        }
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
                theme_manager
                    .set_editor_content_width_unlimited(preferences.editor_content_width_unlimited);
            });
            sync_current_gpui_kit_theme(cx);
        }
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
        gmark_plugin_typst::TypstEditorSettings::set(
            typst_runtime_preferences_from_config(preferences.typst),
            cx,
        );
        gmark_workbench::GlobalEditorSettings::set(next_state.clone(), cx);
        if let Some(composition) = cx.try_global::<crate::composition::DesktopComposition>() {
            composition
                .open_router()
                .set_default_view_modes(next_state.default_view_modes);
        }
    }

    /// 返回运行态是否在工作区文件树展示隐藏文件。
    #[must_use]
    pub(crate) fn show_hidden_files(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.show_hidden_files)
            .unwrap_or(true)
    }

    /// 返回运行态是否启用工作区单子目录紧凑折叠显示（默认开启）。
    #[must_use]
    pub(crate) fn compact_folders(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.compact_folders)
            .unwrap_or(true)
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

    /// 返回运行态各文档格式默认打开模式偏好快照。
    #[must_use]
    pub(crate) fn default_view_modes(cx: &App) -> gmark_config::FormatDefaultModes {
        cx.try_global::<Self>()
            .map(|settings| settings.state.default_view_modes.clone())
            .unwrap_or_default()
    }

    /// 返回运行态导出偏好快照（主题配色跟随与 PDF/图片导出引擎）。
    #[must_use]
    pub(crate) fn export(cx: &App) -> gmark_config::ExportPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.export.clone())
            .unwrap_or_default()
    }

    /// 返回运行态 Typst 排版、预览、编译与安全沙箱偏好快照。
    #[must_use]
    pub(crate) fn typst(cx: &App) -> gmark_config::TypstPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.typst)
            .unwrap_or_default()
    }

    /// 返回运行态规范化后的编辑器字体族（留空表示跟随系统或当前主题默认字体）。
    #[must_use]
    pub(crate) fn editor_font_family(cx: &App) -> String {
        cx.try_global::<Self>()
            .map(|settings| settings.state.editor_font_family.clone())
            .unwrap_or_default()
    }
}

/// 立即将最新偏好应用到全部运行态全局服务（语言、视觉无障碍、主题/样式、编辑器设置、隐藏文件与快捷键）并刷新全部窗口。
pub(crate) fn apply_preferences_live(preferences: &AppPreferences, cx: &mut App) {
    let mut language_changed = false;
    if cx.try_global::<I18nManager>().is_some() {
        language_changed = cx.update_global::<I18nManager, _>(|manager, _cx| {
            manager.set_language_by_id(&preferences.default_language_id)
        });
    }
    let visual_changed = if cx.try_global::<VisualPreferencesManager>().is_some() {
        cx.update_global::<VisualPreferencesManager, _>(|manager, _cx| {
            manager.set_preferences(preferences.visual_accessibility)
        })
    } else {
        false
    };
    let platform_appearance = cx.window_appearance();
    let theme_needs_update = cx.try_global::<ThemeManager>().is_some_and(|manager| {
        gmark_plugin_settings::theme_manager_needs_update(manager, preferences, platform_appearance)
    });
    if theme_needs_update {
        cx.update_global::<ThemeManager, _>(|manager, _cx| {
            if let Some(custom_id) = preferences.custom_theme_id.as_deref() {
                if manager
                    .set_theme_by_id(custom_id, preferences.theme_appearance)
                    .is_err()
                {
                    manager.set_theme_preference(
                        preferences.theme_appearance,
                        preferences.theme_palette,
                        platform_appearance,
                    );
                }
            } else {
                manager.set_theme_preference(
                    preferences.theme_appearance,
                    preferences.theme_palette,
                    platform_appearance,
                );
            }
            let _ = manager.set_markdown_style_by_id(&preferences.markdown_style_id);
            manager.set_editor_typography(
                preferences.editor_font_size,
                preferences.editor_line_height_percent,
            );
            manager.set_editor_content_width(preferences.editor_content_width);
            manager.set_editor_content_width_unlimited(preferences.editor_content_width_unlimited);
        });
    }
    if (theme_needs_update || visual_changed) && cx.try_global::<ThemeManager>().is_some() {
        sync_current_gpui_kit_theme(cx);
    }

    EditorSettings::sync_from_preferences(cx, preferences);
    crate::composition::extensions_wiring::sync_policy_to_globals(preferences, cx);
    crate::composition::extensions_wiring::refresh_all_command_palettes(cx);
    let loading_policy = preferences.document_loading.policy();
    gmark_workbench::GlobalLoadingPolicy::set(loading_policy, cx);
    crate::composition::DesktopComposition::update_live_loading_policy(loading_policy);
    if cx
        .try_global::<crate::updater::UpdateCoordinator>()
        .is_some()
    {
        crate::updater::UpdateCoordinator::set_auto_check(preferences.auto_check_updates, cx);
    }
    crate::composition::DesktopComposition::sync_show_hidden_files_to_all_windows(
        preferences.show_hidden_files,
        cx,
    );
    crate::composition::DesktopComposition::sync_compact_folders_to_all_windows(
        preferences.compact_folders,
        cx,
    );
    install_keybindings(cx, &preferences.keybindings);
    if language_changed {
        crate::app_menu::install_menus(cx);
    } else {
        #[cfg(target_os = "macos")]
        crate::app_menu::schedule_native_menu_sync(cx);
    }
    cx.refresh_windows();
}

pub(crate) mod extension_packs;
mod pack_watch;
mod settings_tab;
mod storage;

pub(crate) use pack_watch::{ExtensionPackWatchState, install_extension_pack_watcher};
#[cfg(test)]
pub(crate) use pack_watch::{install_theme_pack_watcher_for_dirs, start_pack_dirs_watch};
#[cfg(test)]
pub(crate) use settings_tab::build_settings_host_hooks;
pub(crate) use settings_tab::{
    open_plugins_settings_tab_in_workbench, open_settings_tab, open_settings_tab_in_workbench,
};
pub(crate) use storage::{
    apply_configured_language, import_language_config_and_select, load_or_create_app_preferences,
    read_app_preferences, save_app_preferences,
};
#[cfg(test)]
use storage::{
    load_or_create_app_preferences_with_dirs_and_locales, read_app_preferences_with_dirs,
    save_app_preferences_with_dirs,
};

#[cfg(test)]
#[path = "../../../tests/unit/config/preferences.rs"]
mod tests;

#[cfg(test)]
#[path = "../../../tests/unit/config/tests.rs"]
mod config_store_tests;

#[cfg(test)]
#[path = "../../../tests/unit/config/workspace_session.rs"]
mod workspace_session_tests;
