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

/// Map the config-domain `TypstPreferences` into the runtime preference struct of `gmark-plugin-typst`.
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

    /// Test entry points always derive from default preferences, avoiding host-disk user config polluting test results.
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

    /// Initialize runtime state and layout parameters in one pass from loaded authoritative preferences, avoiding repeated disk reads and missing fields.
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

    /// Fully refresh runtime state and the global settings mirror shared by plugins with the latest saved preferences.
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

    /// Return whether the runtime shows hidden files in the workspace file tree.
    #[must_use]
    pub(crate) fn show_hidden_files(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.show_hidden_files)
            .unwrap_or(true)
    }

    /// Return whether the runtime enables compact collapsing of a single child workspace directory (enabled by default).
    #[must_use]
    pub(crate) fn compact_folders(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.compact_folders)
            .unwrap_or(true)
    }

    /// Return the runtime autosave preference.
    #[must_use]
    pub(crate) fn auto_save(cx: &App) -> AutoSavePreference {
        cx.try_global::<Self>()
            .map(|settings| settings.state.auto_save)
            .unwrap_or(AutoSavePreference::Off)
    }

    /// Return a snapshot of runtime status-bar visibility and segment settings.
    #[must_use]
    pub(crate) fn status_bar_settings(
        cx: &App,
    ) -> gmark_application::settings::StatusBarSettingsState {
        cx.try_global::<Self>()
            .map(|settings| settings.state.status_bar.clone())
            .unwrap_or_default()
    }

    /// Return whether to show extra shortcut action buttons on the right of the tab bar (default `false`).
    #[must_use]
    pub(crate) fn show_tab_bar_actions(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.show_tab_bar_actions)
            .unwrap_or(false)
    }

    /// Return a snapshot of runtime media/attachment display preferences shared by HTML export and rendering.
    #[must_use]
    pub(crate) fn media_display(cx: &App) -> gmark_config::MediaDisplayPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.media_display)
            .unwrap_or_default()
    }

    /// Return a snapshot of runtime default open-mode preferences per document format.
    #[must_use]
    pub(crate) fn default_view_modes(cx: &App) -> gmark_config::FormatDefaultModes {
        cx.try_global::<Self>()
            .map(|settings| settings.state.default_view_modes.clone())
            .unwrap_or_default()
    }

    /// Return a snapshot of runtime export preferences (theme color following and PDF/image export engines).
    #[must_use]
    pub(crate) fn export(cx: &App) -> gmark_config::ExportPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.export.clone())
            .unwrap_or_default()
    }

    /// Return a snapshot of runtime Typst layout, preview, compilation, and sandbox preferences.
    #[must_use]
    pub(crate) fn typst(cx: &App) -> gmark_config::TypstPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.typst)
            .unwrap_or_default()
    }

    /// Return the runtime normalized editor font family (empty means follow the system or current theme default font).
    #[must_use]
    pub(crate) fn editor_font_family(cx: &App) -> String {
        cx.try_global::<Self>()
            .map(|settings| settings.state.editor_font_family.clone())
            .unwrap_or_default()
    }
}

/// Immediately apply the latest preferences to all runtime global services (language, visual accessibility, theme/styles, editor settings, hidden files, and shortcuts) and refresh all windows.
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
