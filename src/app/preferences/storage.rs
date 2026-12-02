// @author kongweiguang

//! GPUI adapters around the configuration-domain preference storage.

use gpui::App;

use super::*;
use crate::config::AppDirs;

pub(crate) fn read_app_preferences() -> anyhow::Result<AppPreferences> {
    read_app_preferences_with_dirs(&AppDirs::from_system()?)
}

pub(crate) fn read_app_preferences_with_dirs(dirs: &AppDirs) -> anyhow::Result<AppPreferences> {
    Ok(normalize_loaded_preferences(
        gmark_config::read_app_preferences_with_dirs(dirs)?,
    ))
}

pub(crate) fn load_or_create_app_preferences() -> anyhow::Result<AppPreferences> {
    let dirs = AppDirs::from_system()?;
    load_or_create_app_preferences_with_dirs_and_locales(&dirs, sys_locale::get_locales())
}

pub(super) fn load_or_create_app_preferences_with_dirs_and_locales<I, S>(
    dirs: &AppDirs,
    locales: I,
) -> anyhow::Result<AppPreferences>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let fallback_language_id = language_id_for_locale_preferences(locales);
    let preferences = normalize_loaded_preferences(
        gmark_config::load_or_create_app_preferences_with_dirs(dirs, fallback_language_id)?,
    );
    // Shortcut validation belongs to the GPUI layer. Persist its legacy-normalized
    // result after the domain crate has handled TOML compatibility and atomic I/O.
    gmark_config::save_app_preferences_with_dirs(&preferences, dirs)?;
    crate::composition::DesktopComposition::update_live_loading_policy(
        preferences.document_loading.policy(),
    );
    Ok(preferences)
}

pub(crate) fn save_app_preferences(preferences: &AppPreferences) -> anyhow::Result<()> {
    let mut normalized = preferences.clone();
    normalized.keybindings = normalize_shortcut_config(&normalized.keybindings);
    crate::composition::DesktopComposition::update_live_loading_policy(
        normalized.document_loading.policy(),
    );
    gmark_config::save_app_preferences(&normalized)
}

#[cfg(test)]
pub(crate) fn save_app_preferences_with_dirs(
    preferences: &AppPreferences,
    dirs: &AppDirs,
) -> anyhow::Result<()> {
    let mut normalized = preferences.clone();
    normalized.keybindings = normalize_shortcut_config(&normalized.keybindings);
    gmark_config::save_app_preferences_with_dirs(&normalized, dirs)
}

pub(crate) fn apply_configured_language(cx: &mut App, language_id: &str) -> anyhow::Result<bool> {
    let mut applied = false;
    let changed = cx.update_global::<I18nManager, _>(|i18n_manager, _cx| {
        let changed = i18n_manager.set_language_by_id(language_id);
        applied = changed || i18n_manager.current_language_id() == language_id;
        changed
    });
    if !applied {
        return Ok(false);
    }
    update_app_preferences(|preferences| {
        preferences.default_language_id = language_id.into();
    })?;
    Ok(changed)
}

pub(crate) fn import_language_config_and_select(
    cx: &mut App,
    path: impl AsRef<std::path::Path>,
) -> anyhow::Result<String> {
    let imported_id = cx.update_global::<I18nManager, _>(|i18n_manager, _cx| {
        i18n_manager.import_language_config(path)
    })?;
    update_app_preferences(|preferences| {
        preferences.default_language_id = imported_id.clone();
    })?;
    Ok(imported_id)
}

fn normalize_loaded_preferences(mut preferences: AppPreferences) -> AppPreferences {
    preferences.keybindings = normalize_shortcut_config(&preferences.keybindings);
    preferences
}

fn update_app_preferences(
    update: impl FnOnce(&mut AppPreferences),
) -> anyhow::Result<AppPreferences> {
    let mut preferences = load_or_create_app_preferences()?;
    update(&mut preferences);
    save_app_preferences(&preferences)?;
    Ok(preferences)
}
