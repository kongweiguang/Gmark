// @author kongweiguang

//! Thin GMark adapter over `kong-i18n` registering GMark's embedded built-in catalogs.
//!
//! All locale normalization, JSONC parsing, schema validation, atomic `ConfigStrict` pack IO
//! (Bug #17), catalog fallback, and interpolation are delegated directly to `kong_i18n`.

#![forbid(unsafe_code)]

mod builtins;
mod pack_types;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub use kong_i18n::{
    BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, DEFAULT_LANGUAGE_ID, I18nError,
    LanguagePackFormat, LanguageSelection, MAX_LANGUAGE_PACK_BYTES, Result, TranslationBundle,
    delete_custom_language_from_dir, interpolate, is_chinese_language_id,
    is_valid_custom_language_id, language_id_for_locale_preferences, normalize_locale,
    sanitize_language_file_stem,
};
pub use pack_types::{
    CustomLanguagePack, ImportedLanguagePack, LanguageCatalogEntry, LanguageDirectoryLoad,
    LanguageDirectoryLoadReport, LanguageLoadDiagnostic, LanguagePack, LanguagePackRejection,
    LanguagePackSummary,
};

const SETTINGS_TAB_GROUP: &str = "settings_tab";

/// GMark language catalog wrapping `kong_i18n::I18nCatalog` with GMark built-in resources.
pub struct I18nCatalog {
    inner: kong_i18n::I18nCatalog,
    settings_tab_strings: Arc<BTreeMap<String, String>>,
    custom_languages: Vec<LanguagePack>,
    language_catalog: Vec<LanguageCatalogEntry>,
    diagnostics: Vec<LanguageLoadDiagnostic>,
}

impl Default for I18nCatalog {
    fn default() -> Self {
        Self::new_with_language_id(DEFAULT_LANGUAGE_ID)
    }
}

impl I18nCatalog {
    /// Creates a catalog preloaded with GMark's embedded `zh-CN` and `en-US` catalogs.
    #[must_use]
    pub fn new_with_language_id(language_id: &str) -> Self {
        let mut inner = gmark_default_kong_catalog();
        if inner.select_language(language_id) == LanguageSelection::NotFound {
            let _ = inner.select_language(DEFAULT_LANGUAGE_ID);
        } else {
            inner.set_default_language_id(language_id);
        }
        let mut catalog = Self {
            inner,
            settings_tab_strings: Arc::new(BTreeMap::new()),
            custom_languages: Vec::new(),
            language_catalog: Vec::new(),
            diagnostics: Vec::new(),
        };
        catalog.sync_caches();
        catalog
    }

    /// Returns the active language id.
    #[must_use]
    pub fn current_language_id(&self) -> &str {
        self.inner.current_language_id()
    }

    /// Returns the complete active translation bundle.
    #[must_use]
    pub fn strings(&self) -> &TranslationBundle {
        self.inner.strings()
    }

    /// Returns an O(1) shared snapshot of the active translation bundle.
    #[must_use]
    pub fn strings_arc(&self) -> Arc<TranslationBundle> {
        self.inner.strings_arc()
    }

    /// Returns a cloned snapshot of the active translation bundle.
    #[must_use]
    pub fn strings_clone(&self) -> TranslationBundle {
        self.inner.strings().clone()
    }

    /// Returns the active language's resolved `settings_tab` group snapshot.
    #[must_use]
    pub fn settings_tab_strings(&self) -> Arc<BTreeMap<String, String>> {
        self.settings_tab_strings.clone()
    }

    /// Resolves `settings_tab` entries for a specific language without changing active state.
    #[must_use]
    pub fn settings_tab_strings_for(&self, language_id: &str) -> Option<BTreeMap<String, String>> {
        if let Some(bundle) = builtins::builtin_catalog().bundle(language_id) {
            return bundle.groups().get(SETTINGS_TAB_GROUP).cloned();
        }
        let pack = self
            .inner
            .custom_languages()
            .iter()
            .find(|p| p.id() == language_id)?;
        pack.strings().groups().get(SETTINGS_TAB_GROUP).cloned()
    }

    /// Translates `key` through `kong_i18n`'s deterministic fallback chain.
    #[must_use]
    pub fn translate(&self, key: &str) -> String {
        self.inner.translate(key)
    }

    /// Translates and interpolates `key` in a single pass.
    #[must_use]
    pub fn format_text(&self, key: &str, parameters: &[(&str, &str)]) -> String {
        self.inner.format_text(key, parameters)
    }

    /// Monotonic reload generation counter.
    #[must_use]
    pub fn reload_generation(&self) -> u64 {
        self.inner.reload_generation()
    }

    /// Returns diagnostics from the most recent directory reload.
    #[must_use]
    pub fn diagnostics(&self) -> &[LanguageLoadDiagnostic] {
        &self.diagnostics
    }

    /// Returns available built-in and custom languages in display order.
    #[must_use]
    pub fn available_languages(&self) -> &[LanguageCatalogEntry] {
        &self.language_catalog
    }

    /// Returns the active bundle's entries for a named group without allocating.
    #[must_use]
    pub fn strings_for_group(&self, group: &str) -> Option<&BTreeMap<String, String>> {
        self.inner.strings_for_group(group)
    }

    /// Returns installed custom language packs in catalog order.
    #[must_use]
    pub fn custom_languages(&self) -> &[LanguagePack] {
        &self.custom_languages
    }

    /// Returns the loaded source path for an installed custom pack, if loaded from disk.
    #[must_use]
    pub fn custom_language_source_path(&self, id: &str) -> Option<&Path> {
        self.inner.custom_language_source_path(id)
    }

    /// Returns lightweight summaries for all installed custom packs.
    #[must_use]
    pub fn custom_language_summaries(&self) -> Vec<LanguagePackSummary> {
        self.inner
            .custom_language_summaries()
            .iter()
            .map(LanguagePackSummary::from)
            .collect()
    }

    /// Selects a built-in or installed custom language.
    pub fn select_language(&mut self, language_id: &str) -> LanguageSelection {
        let selection = self.inner.select_language(language_id);
        if selection != LanguageSelection::NotFound {
            self.sync_caches();
        }
        selection
    }

    /// Returns `true` only when the active language id changed.
    pub fn set_language_by_id(&mut self, language_id: &str) -> bool {
        let changed = self.inner.set_language_by_id(language_id);
        if changed {
            self.sync_caches();
        }
        changed
    }

    /// Adds or replaces a custom language pack while forbidding built-in shadowing.
    pub fn upsert_custom_language(&mut self, pack: LanguagePack) -> Result<()> {
        let mut builder =
            kong_i18n::LanguagePack::builder(pack.id, pack.name).strings(pack.strings);
        if let Some(author) = pack.author {
            builder = builder.author(author);
        }
        if let Some(description) = pack.description {
            builder = builder.description(description);
        }
        if let Some(version) = pack.version {
            builder = builder.version(version);
        }
        if let Some(homepage) = pack.homepage {
            builder = builder.homepage(homepage);
        }
        if let Some(license) = pack.license {
            builder = builder.license(license);
        }
        self.inner.upsert_custom_language(builder.build())?;
        self.sync_caches();
        Ok(())
    }

    /// Exports the currently active language as pretty JSON.
    pub fn export_active_language_json(&self) -> Result<String> {
        self.inner.export_active_language_json()
    }

    /// Exports any registered built-in or installed custom language as pretty JSON.
    pub fn export_language_json(&self, id: &str) -> Result<String> {
        self.inner.export_language_json(id)
    }

    /// Imports, persists, installs, and activates a custom language pack.
    pub fn import_language_file(
        &mut self,
        source: impl AsRef<Path>,
        directory: impl AsRef<Path>,
    ) -> Result<ImportedLanguagePack> {
        let imported = self.inner.import_language_file(source, directory)?;
        self.sync_caches();
        Ok(ImportedLanguagePack {
            id: imported.id().to_owned(),
            path: imported.path().to_path_buf(),
        })
    }

    /// Safely deletes an installed custom pack at its loaded path and reloads `dir`.
    pub fn delete_custom_language(&mut self, id: &str, dir: &Path) -> Result<bool> {
        let removed = self.inner.delete_custom_language(id, dir)?;
        self.sync_caches();
        Ok(removed)
    }

    /// Replaces installed custom language packs from `dir`.
    pub fn reload_language_directory(&mut self, dir: &Path) -> LanguageDirectoryLoadReport {
        let report = self.inner.reload_language_directory(dir);
        self.sync_caches();
        LanguageDirectoryLoadReport {
            loaded: report
                .loaded()
                .iter()
                .map(LanguagePackSummary::from)
                .collect(),
            diagnostics: self.diagnostics.clone(),
            content_changed: report.content_changed(),
        }
    }

    /// Loads each regular file from `directory`, isolating per-file rejections.
    pub fn load_language_directory(
        &mut self,
        directory: impl AsRef<Path>,
    ) -> Result<LanguageDirectoryLoad> {
        let load = self.inner.load_language_directory(directory)?;
        self.sync_caches();
        Ok(LanguageDirectoryLoad {
            loaded: load
                .loaded()
                .iter()
                .map(LanguageCatalogEntry::from)
                .collect(),
            rejected: load
                .rejected()
                .iter()
                .map(|r| LanguagePackRejection {
                    path: r.path().to_path_buf(),
                    error: pack_types::clone_i18n_error(r.error()),
                })
                .collect(),
        })
    }

    fn sync_caches(&mut self) {
        let next_settings = self
            .inner
            .strings_for_group(SETTINGS_TAB_GROUP)
            .cloned()
            .unwrap_or_default();
        if *self.settings_tab_strings != next_settings {
            self.settings_tab_strings = Arc::new(next_settings);
        }
        self.custom_languages = self
            .inner
            .custom_languages()
            .iter()
            .cloned()
            .map(LanguagePack::from)
            .collect();
        let mut catalog: Vec<LanguageCatalogEntry> = self
            .inner
            .available_languages()
            .iter()
            .map(LanguageCatalogEntry::from)
            .collect();
        catalog.sort_by_key(|entry| match entry.id.as_str() {
            BUILTIN_LANGUAGE_ZH_CN_ID => 0u8,
            BUILTIN_LANGUAGE_EN_US_ID => 1u8,
            _ => 2u8,
        });
        self.language_catalog = catalog;
        self.diagnostics = self
            .inner
            .diagnostics()
            .iter()
            .map(|d| LanguageLoadDiagnostic {
                path: d.path().to_path_buf(),
                message: d.message().to_owned(),
            })
            .collect();
    }
}

pub(crate) fn gmark_default_kong_catalog() -> kong_i18n::I18nCatalog {
    let mut catalog = kong_i18n::I18nCatalog::new_with_language_id(DEFAULT_LANGUAGE_ID);
    builtins::register_gmark_builtins(&mut catalog);
    catalog
}
