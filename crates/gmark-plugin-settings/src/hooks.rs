// @author kongweiguang

//! Decoupled callback contract between the settings page and the desktop host, plus plugin metadata snapshots.
//!
//! The plugin itself never touches platform file dialogs, global menu rebuilds, or main-package state; everything is injected
//! through [`SettingsHostHooks`]; headless tests can swap in-memory callbacks, keeping debounced autosave, theme import/export, and preferences sync 100% testable.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use gmark_application::DocumentPluginRegistry;
use gmark_config::{
    AppPreferences, PackKey, PackKind, normalize_editor_content_width, normalize_editor_font_size,
    normalize_editor_line_height_percent,
};
use gmark_plugin_sdk::PaneItemEventSink;
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, resolved_theme_id, sync_current_gpui_kit_theme},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{App, BorrowAppContext as _, SharedString, WeakEntity, Window, WindowAppearance};

use crate::state::{DEFAULT_AUTOSAVE_DEBOUNCE, SettingsView};

/// Callback that immediately applies the latest preferences to the in-memory runtime (theme, language, editor settings, visual accessibility, etc.).
pub type ApplyPreferencesCallback = Arc<dyn Fn(&AppPreferences, &mut App) + Send + Sync>;

/// Background persistence callback that atomically writes the preferences snapshot to disk.
pub type PersistPreferencesCallback = Arc<dyn Fn(AppPreferences) -> Result<()> + Send + Sync>;

/// Callback that triggers host window-level interactive actions (e.g. opening a file picker, checking for updates).
pub type WindowHostCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// Callback for host interactive actions that must write back to the current [`SettingsView`] (e.g. import theme/style file pickers).
pub type SettingsViewHostCallback =
    Arc<dyn Fn(WeakEntity<SettingsView>, &mut Window, &mut App) + Send + Sync>;

/// Callback for host actions that may return an error (e.g. opening a system directory).
pub type FallibleWindowHostCallback =
    Arc<dyn Fn(&mut Window, &mut App) -> Result<()> + Send + Sync>;

/// Callback that triggers reloading theme/style packs or all extension packs.
pub type ReloadPacksCallback = Arc<dyn Fn(&mut App) -> Result<bool> + Send + Sync>;

/// Host callback invoked when toggling an optional built-in plugin's enabled/disabled state.
pub type TogglePluginCallback = Arc<dyn Fn(&str, bool, &mut App) -> Result<()> + Send + Sync>;

/// Host callback importing a declarative extension pack of the given kind (`Ok(true)` means the import completed).
pub type ImportPackCallback =
    Arc<dyn Fn(PackKind, &mut Window, &mut App) -> Result<bool> + Send + Sync>;

/// Host callback exporting the given extension pack (`Ok(true)` means the export completed).
pub type ExportPackCallback =
    Arc<dyn Fn(PackKey, &mut Window, &mut App) -> Result<bool> + Send + Sync>;

/// Host callback deleting the given user extension pack (`Ok(true)` means it was deleted).
pub type DeletePackCallback = Arc<dyn Fn(PackKey, &mut App) -> Result<bool> + Send + Sync>;

/// Host callback opening the extension pack directory of the given kind in the system file manager.
pub type OpenPackDirCallback = Arc<dyn Fn(PackKind, &mut App) -> Result<()> + Send + Sync>;

/// Read-only built-in plugin metadata entry displayed in the settings page "Plugins" section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsPluginMetadata {
    pub id: SharedString,
    pub display_name: SharedString,
    pub version: SharedString,
    pub description: SharedString,
    pub formats: Vec<SharedString>,
}

impl SettingsPluginMetadata {
    /// Extracts the real registered built-in plugin catalog from the runtime `DocumentPluginRegistry`; zero hard-coded fake data.
    #[must_use]
    pub fn from_registry(registry: &DocumentPluginRegistry) -> Vec<Self> {
        registry
            .all()
            .iter()
            .map(|plugin| Self {
                id: SharedString::from(plugin.id.clone().into_owned()),
                display_name: SharedString::from(plugin.display_name.clone().into_owned()),
                version: SharedString::from(plugin.version.clone().into_owned()),
                description: SharedString::from(plugin.description.clone().into_owned()),
                formats: plugin
                    .formats
                    .iter()
                    .map(|format| SharedString::from(format.label.clone().into_owned()))
                    .collect(),
            })
            .collect()
    }
}

/// Host capability hooks and read-only metadata injected into [`crate::SettingsView`].
#[derive(Clone)]
pub struct SettingsHostHooks {
    /// Callback syncing runtime globals immediately after every control change.
    pub apply_preferences: ApplyPreferencesCallback,
    /// Debounced single-flight CAS persistence callback (runs on a background thread).
    pub persist_preferences: PersistPreferencesCallback,
    /// Debounce delay (production default 250ms; tests may override with a shorter value).
    pub autosave_debounce: Duration,
    /// Optional user themes directory path, used by theme swatch previews to read custom theme colors.
    pub themes_dir: Option<PathBuf>,
    /// Import JSON/TOML theme pack action (receives a weak ref to the current `SettingsView` so view state syncs after import).
    pub import_theme: Option<SettingsViewHostCallback>,
    /// Export current theme as JSON action.
    pub export_theme: Option<WindowHostCallback>,
    /// Open the themes directory in the system file manager action.
    pub open_themes_dir: Option<FallibleWindowHostCallback>,
    /// Immediately rescan the user themes and style packs directories.
    pub reload_packs: Option<ReloadPacksCallback>,
    /// Import JSON/TOML Markdown style pack action (receives a weak ref to the current `SettingsView` so view state syncs after import).
    pub import_style: Option<SettingsViewHostCallback>,
    /// Export current Markdown style as JSON action.
    pub export_style: Option<WindowHostCallback>,
    /// Open the styles directory in the system file manager action.
    pub open_styles_dir: Option<FallibleWindowHostCallback>,
    /// Import custom language pack action (receives a weak ref to the current `SettingsView` so view state syncs after import).
    pub import_language: Option<SettingsViewHostCallback>,
    /// Host callback after toggling an optional built-in plugin (e.g. refreshing the open-policy snapshot and menus).
    pub toggle_plugin: Option<TogglePluginCallback>,
    /// Unified host callback importing declarative extension packs by kind.
    pub import_pack: Option<ImportPackCallback>,
    /// Unified host callback exporting declarative extension packs by `(PackKind, id)`.
    pub export_pack: Option<ExportPackCallback>,
    /// Unified host callback safely deleting user declarative extension packs by `(PackKind, id)`.
    pub delete_pack: Option<DeletePackCallback>,
    /// Unified host callback opening extension pack directories by kind in the system file manager.
    pub open_pack_dir: Option<OpenPackDirCallback>,
    /// Unified host callback rescanning all five declarative extension pack directories.
    pub reload_all_packs: Option<ReloadPacksCallback>,
    /// Trigger the manual check-for-updates action.
    pub check_updates: Option<WindowHostCallback>,
    /// Open the crash log directory in the system file manager action.
    pub open_crash_reports: Option<FallibleWindowHostCallback>,
    /// Application version string shown by the host (e.g. `0.2.13`).
    pub app_version: SharedString,
    /// Registered plugin metadata list injected by the host.
    pub plugins: Vec<SettingsPluginMetadata>,
    /// Reentrancy-safe channel for `SettingsPaneItemHandle` to send title-change or notice events to the workbench.
    pub event_sink: Option<PaneItemEventSink>,
}

impl Default for SettingsHostHooks {
    /// Default hooks syncing `I18nManager` / `ThemeManager` / `VisualPreferencesManager` and persisting via `gmark_config`.
    fn default() -> Self {
        Self {
            apply_preferences: Arc::new(default_apply_preferences),
            persist_preferences: Arc::new(|prefs| gmark_config::save_app_preferences(&prefs)),
            autosave_debounce: DEFAULT_AUTOSAVE_DEBOUNCE,
            themes_dir: gmark_config::AppDirs::from_system()
                .ok()
                .map(|dirs| dirs.themes_dir()),
            import_theme: None,
            export_theme: None,
            open_themes_dir: None,
            reload_packs: Some(Arc::new(default_reload_packs)),
            import_style: None,
            export_style: None,
            open_styles_dir: None,
            import_language: None,
            toggle_plugin: None,
            import_pack: None,
            export_pack: None,
            delete_pack: None,
            open_pack_dir: None,
            reload_all_packs: None,
            check_updates: None,
            open_crash_reports: None,
            app_version: SharedString::from(env!("CARGO_PKG_VERSION")),
            plugins: Vec::new(),
            event_sink: None,
        }
    }
}

/// Returns whether the preferences snapshot differs from the current runtime `ThemeManager` in theme, style, or typography.
///
/// Avoids needlessly triggering `cx.update_global::<ThemeManager>` and all its global observers
/// when only non-theme preferences change (font family input, spell check, folding toggles, etc.).
#[must_use]
pub fn theme_manager_needs_update(
    manager: &ThemeManager,
    preferences: &AppPreferences,
    platform_appearance: WindowAppearance,
) -> bool {
    let target_font_size = f32::from(normalize_editor_font_size(preferences.editor_font_size));
    let target_line_height = f32::from(normalize_editor_line_height_percent(
        preferences.editor_line_height_percent,
    )) / 100.0;
    let target_content_width = f32::from(normalize_editor_content_width(
        preferences.editor_content_width,
    ));
    let current = manager.current();
    if (current.typography.text_size - target_font_size).abs() > f32::EPSILON
        || (current.typography.text_line_height - target_line_height).abs() > 1e-4
        || (current.dimensions.centered_max_width - target_content_width).abs() > f32::EPSILON
        || current.dimensions.content_width_unlimited != preferences.editor_content_width_unlimited
    {
        return true;
    }
    if manager.current_markdown_style_id() != preferences.markdown_style_id.trim() {
        return true;
    }
    match preferences.custom_theme_id.as_deref().map(str::trim) {
        Some(custom_id) if !custom_id.is_empty() => {
            let expected_concrete = manager.preview_resolved_theme_id(
                custom_id,
                preferences.theme_appearance,
                platform_appearance,
            );
            let matches_concrete = expected_concrete
                .as_deref()
                .is_some_and(|expected| manager.current_theme_id() == expected);
            let matches_custom = manager.custom_theme_id() == Some(custom_id)
                || manager.current_theme_id() == custom_id
                || matches_concrete;
            !(matches_custom
                && matches_concrete
                && manager.selected_appearance() == preferences.theme_appearance)
        }
        _ => {
            let expected_id = resolved_theme_id(
                preferences.theme_appearance,
                preferences.theme_palette,
                platform_appearance,
            );
            manager.custom_theme_id().is_some()
                || manager.current_theme_id() != expected_id
                || manager.selected_appearance() != preferences.theme_appearance
                || manager.selected_palette() != preferences.theme_palette
        }
    }
}

/// Immediately applies language, theme, style, typography, and accessibility preferences in a minimal environment loading only `gmark-ui`.
pub fn default_apply_preferences(preferences: &AppPreferences, cx: &mut App) {
    if cx.try_global::<I18nManager>().is_some() {
        cx.update_global::<I18nManager, _>(|manager, _cx| {
            let _ = manager.set_language_by_id(&preferences.default_language_id);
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
        theme_manager_needs_update(manager, preferences, platform_appearance)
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
    cx.refresh_windows();
}

/// Default implementation reloading the user themes and style packs directories and syncing the `gpui-kit` theme.
pub fn default_reload_packs(cx: &mut App) -> Result<bool> {
    if cx.try_global::<ThemeManager>().is_none() {
        return Ok(false);
    }
    let changed = cx.update_global::<ThemeManager, _>(|manager, _cx| manager.reload_user_packs());
    sync_current_gpui_kit_theme(cx);
    cx.refresh_windows();
    Ok(changed)
}
