// @author kongweiguang

//! GPUI adapter for the pure `gmark-i18n` catalog and language-pack domain.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use gmark_config::{AppDirs, PackKind, read_app_preferences};
use gmark_i18n::{LanguageDirectoryLoadReport, LanguageLoadDiagnostic, LanguagePackSummary};
use gpui::{App, Global};
use serde_json::{Map, Value};

use super::super::I18nStrings;

/// Global GPUI manager for localized UI strings and custom language packs.
pub struct I18nManager {
    catalog: gmark_i18n::I18nCatalog,
    strings: Arc<I18nStrings>,
    reload_generation: u64,
    diagnostics: Vec<LanguageLoadDiagnostic>,
}

impl Global for I18nManager {}

impl Default for I18nManager {
    fn default() -> Self {
        Self::new_with_language_id(gmark_i18n::DEFAULT_LANGUAGE_ID)
    }
}

impl I18nManager {
    /// Installs the configured UI language into GPUI's global state.
    pub fn init(cx: &mut App) {
        let language_id = read_app_preferences()
            .map(|preferences| preferences.default_language_id)
            .unwrap_or_else(|_| gmark_i18n::DEFAULT_LANGUAGE_ID.into());
        Self::init_with_language_id(cx, &language_id);
    }

    /// Installs a language selection and all persisted custom packs into GPUI.
    pub fn init_with_language_id(cx: &mut App, language_id: &str) {
        let mut manager = Self::new_with_language_id(gmark_i18n::DEFAULT_LANGUAGE_ID);
        if let Ok(dirs) = AppDirs::from_system()
            && let Err(error) = manager.load_custom_languages_from_dirs(&dirs)
        {
            eprintln!("failed to load custom languages: {error}");
        }
        let _ = manager.set_language_by_id(language_id);
        cx.set_global(manager);
    }

    /// Creates a manager with a supported built-in language or English fallback.
    #[must_use]
    pub fn new_with_language_id(language_id: &str) -> Self {
        let catalog = gmark_i18n::I18nCatalog::new_with_language_id(language_id);
        let strings = Arc::new(I18nStrings::from_translation_bundle_with_id(
            catalog.strings(),
            catalog.current_language_id(),
        ));
        Self {
            catalog,
            strings,
            reload_generation: 0,
            diagnostics: Vec::new(),
        }
    }

    /// Returns the currently selected language identifier.
    #[must_use]
    pub fn current_language_id(&self) -> &str {
        self.catalog.current_language_id()
    }

    /// Monotonic generation bumped on every language change, import, delete, or directory reload delta.
    #[must_use]
    pub fn reload_generation(&self) -> u64 {
        self.reload_generation
    }

    /// Returns the strong UI projection used by GPUI render code.
    #[must_use]
    pub fn strings(&self) -> &I18nStrings {
        &self.strings
    }

    /// Returns an O(1) snapshot for render paths that outlive a read borrow.
    #[must_use]
    pub fn strings_arc(&self) -> Arc<I18nStrings> {
        self.strings.clone()
    }

    /// Returns an O(1) snapshot of the active language's resolved `settings_tab` strings.
    #[must_use]
    pub fn settings_tab_strings(&self) -> Arc<BTreeMap<String, String>> {
        self.catalog.settings_tab_strings()
    }

    /// Resolves `settings_tab` strings for a specific language ID without switching active language.
    #[must_use]
    pub fn settings_tab_strings_for(&self, language_id: &str) -> Option<BTreeMap<String, String>> {
        self.catalog.settings_tab_strings_for(language_id)
    }

    /// Returns built-in and imported UI languages in legacy menu order.
    #[must_use]
    pub fn available_languages(&self) -> &[gmark_i18n::LanguageCatalogEntry] {
        self.catalog.available_languages()
    }

    /// Returns lightweight summaries of all installed custom language packs.
    #[must_use]
    pub fn custom_language_summaries(&self) -> Vec<LanguagePackSummary> {
        self.catalog.custom_language_summaries()
    }

    /// Returns diagnostics captured during the latest user language directory reload.
    #[must_use]
    pub fn language_diagnostics(&self) -> &[LanguageLoadDiagnostic] {
        &self.diagnostics
    }

    /// Exports the currently active language (built-in or custom) as pretty JSON.
    pub fn export_active_language_json(&self) -> gmark_i18n::Result<String> {
        self.catalog.export_active_language_json()
    }

    /// Exports a built-in or installed custom language by ID as pretty JSON.
    pub fn export_language_json(&self, id: &str) -> gmark_i18n::Result<String> {
        self.catalog.export_language_json(id)
    }

    /// Selects a language and updates the GPUI projection on any successful lookup.
    pub fn set_language_by_id(&mut self, language_id: &str) -> bool {
        let changed = self.catalog.set_language_by_id(language_id);
        if changed || self.catalog.current_language_id() == language_id {
            self.refresh_strings();
        }
        if changed {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }
        changed
    }

    /// Reloads all custom language packs from `dir`, refreshing active strings and bumping generation
    /// whenever pack content (including in-place edits to the same language ID) or diagnostics changed.
    pub fn reload_user_languages(&mut self, dir: &Path) -> LanguageDirectoryLoadReport {
        let report = self.catalog.reload_language_directory(dir);
        let diagnostics_changed = self.diagnostics != report.diagnostics;
        self.diagnostics = report.diagnostics.clone();
        if report.content_changed || diagnostics_changed {
            self.refresh_strings();
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }
        report
    }

    /// Safely deletes a custom language pack from `dir` and reloads installed custom packs.
    pub fn delete_language_pack(&mut self, id: &str, dir: &Path) -> anyhow::Result<bool> {
        let removed = self.catalog.delete_custom_language(id, dir)?;
        let report = self.reload_user_languages(dir);
        if removed && !report.content_changed {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }
        Ok(removed)
    }

    /// Imports, persists, activates, and projects a custom JSON or JSONC pack.
    pub fn import_language_config(&mut self, path: impl AsRef<Path>) -> anyhow::Result<String> {
        let dirs = AppDirs::from_system()?;
        self.import_language_config_with_dirs(path, &dirs)
    }

    /// Imports and persists a custom language pack into explicit [`AppDirs`] for testing or custom roots.
    pub fn import_language_config_with_dirs(
        &mut self,
        path: impl AsRef<Path>,
        dirs: &AppDirs,
    ) -> anyhow::Result<String> {
        let languages_dir = dirs.ensure_pack_dir(PackKind::Language)?;
        let imported = self.catalog.import_language_file(path, &languages_dir)?;
        let report = self.catalog.reload_language_directory(&languages_dir);
        self.diagnostics = report.diagnostics;
        self.refresh_strings();
        self.reload_generation = self.reload_generation.wrapping_add(1);
        Ok(imported.id)
    }

    fn load_custom_languages_from_dirs(&mut self, dirs: &AppDirs) -> anyhow::Result<()> {
        dirs.validate_config_root()?;
        let report = self.reload_user_languages(&dirs.languages_dir());
        for diagnostic in &report.diagnostics {
            eprintln!(
                "skipping custom language config '{}': {}",
                diagnostic.path.display(),
                diagnostic.message
            );
        }
        Ok(())
    }

    fn refresh_strings(&mut self) {
        self.strings = Arc::new(I18nStrings::from_translation_bundle_with_id(
            self.catalog.strings(),
            self.catalog.current_language_id(),
        ));
    }
}

impl I18nStrings {
    /// Returns `true` when the active BCP-47 language identifier belongs to Chinese (`zh*`).
    #[must_use]
    pub fn is_chinese(&self) -> bool {
        gmark_i18n::is_chinese_language_id(&self.language_id)
    }

    /// Projects a complete domain bundle onto the strongly typed UI API, returning an error if
    /// the bundle schema diverges from [`I18nStrings`].
    pub fn try_from_translation_bundle(
        bundle: &gmark_i18n::TranslationBundle,
    ) -> Result<Self, serde_json::Error> {
        let mut values = Map::new();
        for (key, text) in bundle.scalars() {
            values.insert(key.clone(), Value::String(text.clone()));
        }
        for (group, entries) in bundle.groups() {
            values.insert(
                group.clone(),
                Value::Object(
                    entries
                        .iter()
                        .map(|(key, text)| (key.clone(), Value::String(text.clone())))
                        .collect(),
                ),
            );
        }
        serde_json::from_value(Value::Object(values))
    }

    /// Projects a complete domain bundle onto the strongly typed UI API.
    ///
    /// Logs schema mismatches and falls back to default empty strings instead of panicking in UI paths.
    #[must_use]
    pub fn from_translation_bundle(bundle: &gmark_i18n::TranslationBundle) -> Self {
        Self::try_from_translation_bundle(bundle).unwrap_or_else(|error| {
            eprintln!("gmark-i18n translation schema mismatch with UI string adapter: {error}");
            Self::default()
        })
    }

    /// Projects a domain bundle and stamps the resolved BCP-47 `language_id`.
    #[must_use]
    pub fn from_translation_bundle_with_id(
        bundle: &gmark_i18n::TranslationBundle,
        language_id: &str,
    ) -> Self {
        let mut strings = Self::from_translation_bundle(bundle);
        strings.language_id = language_id.to_owned();
        strings
    }

    /// Built-in Simplified Chinese strings, sourced from `gmark-i18n`.
    #[must_use]
    pub fn zh_cn() -> Self {
        let catalog =
            gmark_i18n::I18nCatalog::new_with_language_id(gmark_i18n::BUILTIN_LANGUAGE_ZH_CN_ID);
        Self::from_translation_bundle_with_id(catalog.strings(), catalog.current_language_id())
    }

    /// Built-in English strings, sourced from `gmark-i18n`.
    #[must_use]
    pub fn en_us() -> Self {
        let catalog =
            gmark_i18n::I18nCatalog::new_with_language_id(gmark_i18n::BUILTIN_LANGUAGE_EN_US_ID);
        Self::from_translation_bundle_with_id(catalog.strings(), catalog.current_language_id())
    }

    /// Returns the typed projection of a built-in language.
    #[must_use]
    pub fn for_language_id(language_id: &str) -> Option<Self> {
        match language_id {
            gmark_i18n::BUILTIN_LANGUAGE_ZH_CN_ID | gmark_i18n::BUILTIN_LANGUAGE_EN_US_ID => {
                let catalog = gmark_i18n::I18nCatalog::new_with_language_id(language_id);
                Some(Self::from_translation_bundle_with_id(
                    catalog.strings(),
                    catalog.current_language_id(),
                ))
            }
            _ => None,
        }
    }

    /// Returns an owned large-document translation, preserving missing-key behavior.
    #[must_use]
    pub fn large_document_text(&self, key: &str) -> String {
        self.large_document
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }

    /// Returns an owned formula-palette translation, preserving missing-key behavior.
    #[must_use]
    pub fn math_palette_text(&self, key: &str) -> String {
        self.math_palette
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }
}
