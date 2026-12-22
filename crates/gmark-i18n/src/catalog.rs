// @author kongweiguang

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fs, io};

use crate::builtins::builtin_catalog;
use crate::locale::{DEFAULT_LANGUAGE_ID, is_builtin_language_id};
use crate::pack::{export_builtin_value, is_builtin_id_ignore_case, is_valid_custom_language_id};
use crate::pack_io::{
    delete_language_pack_at_path, ensure_safe_directory, is_symlink_or_reparse_point,
};
use crate::{
    CustomLanguagePack, I18nError, LanguageCatalogEntry, LanguagePack, LanguagePackFormat,
    LanguagePackSummary, Result, TranslationBundle,
};

const SETTINGS_TAB_GROUP: &str = "settings_tab";

/// Result of selecting a language in an [`I18nCatalog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanguageSelection {
    Changed,
    Unchanged,
    NotFound,
}

/// A pack rejected while scanning an external language-pack directory.
#[derive(Debug)]
pub struct LanguagePackRejection {
    pub path: PathBuf,
    pub error: I18nError,
}

/// Observable result of loading a directory while retaining valid packs.
#[derive(Debug, Default)]
pub struct LanguageDirectoryLoad {
    pub loaded: Vec<LanguageCatalogEntry>,
    pub rejected: Vec<LanguagePackRejection>,
}

/// Non-fatal diagnostic recorded while scanning a language-pack directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanguageLoadDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// Result of replacing the installed custom language set from a directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanguageDirectoryLoadReport {
    pub loaded: Vec<LanguagePackSummary>,
    pub diagnostics: Vec<LanguageLoadDiagnostic>,
    pub content_changed: bool,
}

/// Result of importing a pack: it is persisted, installed, and activated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedLanguagePack {
    pub id: String,
    pub path: PathBuf,
}

/// Mutable, UI-runtime-independent language selection and custom-pack catalog.
pub struct I18nCatalog {
    default_language_id: String,
    current_language_id: String,
    strings: Arc<TranslationBundle>,
    settings_tab_strings: Arc<BTreeMap<String, String>>,
    custom_languages: Vec<LanguagePack>,
    custom_language_paths: BTreeMap<String, PathBuf>,
    language_catalog: Vec<LanguageCatalogEntry>,
    diagnostics: Vec<LanguageLoadDiagnostic>,
    reload_generation: u64,
}

impl Default for I18nCatalog {
    fn default() -> Self {
        Self::new_with_language_id(DEFAULT_LANGUAGE_ID)
    }
}

impl I18nCatalog {
    /// Creates a catalog using a built-in id, with English as the default.
    pub fn new_with_language_id(language_id: &str) -> Self {
        let catalog = builtin_catalog();
        let current_language_id = if catalog.bundle(language_id).is_some() {
            language_id
        } else {
            DEFAULT_LANGUAGE_ID
        };
        let strings = Arc::new(catalog.fallback_bundle(current_language_id));
        let settings_tab_strings = extract_settings_tab_arc(&strings);
        Self {
            default_language_id: current_language_id.to_owned(),
            current_language_id: current_language_id.to_owned(),
            strings,
            settings_tab_strings,
            custom_languages: Vec::new(),
            custom_language_paths: BTreeMap::new(),
            language_catalog: catalog.entries().to_vec(),
            diagnostics: Vec::new(),
            reload_generation: 0,
        }
    }

    /// Returns the exact id currently selected by the catalog.
    pub fn current_language_id(&self) -> &str {
        &self.current_language_id
    }

    /// Returns the complete active translation bundle.
    pub fn strings(&self) -> &TranslationBundle {
        self.strings.as_ref()
    }

    /// Returns a deep clone suitable for value snapshots.
    pub fn strings_clone(&self) -> TranslationBundle {
        self.strings.as_ref().clone()
    }

    /// Returns an O(1) snapshot handle for thin UI adapters and hot paths.
    pub fn strings_arc(&self) -> Arc<TranslationBundle> {
        self.strings.clone()
    }

    /// Returns the active bundle's entries for a named translation group without allocating.
    pub fn strings_for_group(&self, group: &str) -> Option<&BTreeMap<String, String>> {
        self.strings.groups().get(group)
    }

    /// Returns an O(1) snapshot of the active language's resolved `settings_tab` strings.
    pub fn settings_tab_strings(&self) -> Arc<BTreeMap<String, String>> {
        self.settings_tab_strings.clone()
    }

    /// Resolves `settings_tab` strings for any built-in or installed custom language id
    /// without changing the active selection or scanning disk.
    pub fn settings_tab_strings_for(&self, language_id: &str) -> Option<BTreeMap<String, String>> {
        builtin_catalog()
            .bundle(language_id)
            .and_then(|bundle| bundle.groups().get(SETTINGS_TAB_GROUP).cloned())
            .or_else(|| {
                self.custom_languages
                    .iter()
                    .find(|pack| pack.id == language_id)
                    .and_then(|pack| pack.strings.groups().get(SETTINGS_TAB_GROUP).cloned())
            })
    }

    /// Monotonic counter bumped whenever catalog content or the active bundle changes.
    pub fn reload_generation(&self) -> u64 {
        self.reload_generation
    }

    /// Returns diagnostics captured during the most recent `reload_language_directory`.
    pub fn diagnostics(&self) -> &[LanguageLoadDiagnostic] {
        &self.diagnostics
    }

    /// Returns built-in and imported languages in menu display order.
    pub fn available_languages(&self) -> &[LanguageCatalogEntry] {
        &self.language_catalog
    }

    /// Returns installed custom packs in their catalog order.
    pub fn custom_languages(&self) -> &[LanguagePack] {
        &self.custom_languages
    }

    /// Returns lightweight metadata summaries for all installed custom language packs.
    pub fn custom_language_summaries(&self) -> Vec<LanguagePackSummary> {
        self.custom_languages
            .iter()
            .map(LanguagePack::summary)
            .collect()
    }

    /// Returns the exact loaded source path for an installed custom language pack, if loaded from disk.
    pub fn custom_language_source_path(&self, id: &str) -> Option<&Path> {
        self.custom_language_paths.get(id).map(PathBuf::as_path)
    }

    /// Exports the currently active language (built-in or custom) as pretty JSON.
    pub fn export_active_language_json(&self) -> Result<String> {
        self.export_language_json(&self.current_language_id)
    }

    /// Exports a built-in or installed custom language by id as pretty JSON.
    pub fn export_language_json(&self, id: &str) -> Result<String> {
        let value = if let Some(bundle) = builtin_catalog().bundle(id) {
            let name = builtin_catalog().language_name(id).unwrap_or(id);
            export_builtin_value(id, name, &bundle)
        } else if let Some(pack) = self.custom_languages.iter().find(|pack| pack.id == id) {
            pack.export_value()
        } else {
            return Err(I18nError::LanguageNotFound { id: id.to_owned() });
        };
        serde_json::to_string_pretty(&value).map_err(|error| I18nError::Serialization {
            message: error.to_string(),
        })
    }

    /// Selects a language and reports whether the active bundle changed.
    pub fn select_language(&mut self, language_id: &str) -> LanguageSelection {
        let strings = builtin_catalog().bundle(language_id).or_else(|| {
            self.custom_languages
                .iter()
                .find(|pack| pack.id == language_id)
                .map(|pack| pack.strings.clone())
        });
        let Some(strings) = strings else {
            return LanguageSelection::NotFound;
        };
        let id_changed = self.current_language_id != language_id;
        let bundle_changed = self.strings.as_ref() != &strings;
        if id_changed {
            self.current_language_id = language_id.to_owned();
        }
        if bundle_changed {
            self.set_active_strings(Arc::new(strings));
        }
        if id_changed || bundle_changed {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }
        if id_changed {
            LanguageSelection::Changed
        } else {
            LanguageSelection::Unchanged
        }
    }

    /// Compatibility helper with legacy `I18nManager` semantics: only a real
    /// selection change returns `true`; an unknown or already-active id is false.
    pub fn set_language_by_id(&mut self, language_id: &str) -> bool {
        self.select_language(language_id) == LanguageSelection::Changed
    }

    /// Adds or replaces an imported custom language. Built-in IDs stay
    /// immutable, even when a caller constructed a pack programmatically.
    pub fn upsert_custom_language(&mut self, pack: LanguagePack) -> Result<()> {
        if is_builtin_language_id(&pack.id) {
            return Err(I18nError::BuiltinLanguageOverride {
                id: pack.id.clone(),
            });
        }
        if let Some(existing) = self
            .custom_languages
            .iter_mut()
            .find(|existing| existing.id == pack.id)
        {
            *existing = pack;
        } else {
            self.custom_languages.push(pack);
        }
        self.rebuild_language_catalog();
        self.reload_generation = self.reload_generation.wrapping_add(1);
        Ok(())
    }

    /// Imports a pack from `source`, writes its normalized copy to `directory`,
    /// installs it, and makes it active.
    pub fn import_language_file(
        &mut self,
        source: impl AsRef<Path>,
        directory: impl AsRef<Path>,
    ) -> Result<ImportedLanguagePack> {
        let custom = CustomLanguagePack::from_file(source)?;
        let path = custom.write_to_directory(directory)?;
        let id = custom.pack().id.clone();
        self.upsert_custom_language(custom.into_pack())?;
        self.custom_language_paths.insert(id.clone(), path.clone());
        let _ = self.select_language(&id);
        Ok(ImportedLanguagePack { id, path })
    }

    /// Safely deletes an installed custom language pack using its exact loaded `source_path`.
    ///
    /// Verifies containment inside `dir`, rejects symlinks/reparse points, and re-parses the
    /// file's declared `id` before removal. Returns `Ok(false)` when no loaded source path exists.
    pub fn delete_custom_language(&mut self, id: &str, dir: &Path) -> Result<bool> {
        if is_builtin_language_id(id) || is_builtin_id_ignore_case(id) {
            return Err(I18nError::BuiltinLanguageOverride { id: id.to_owned() });
        }
        if !is_valid_custom_language_id(id) {
            return Err(I18nError::InvalidLanguageId { id: id.to_owned() });
        }
        let Some(source_path) = self.custom_language_paths.get(id).cloned() else {
            return Ok(false);
        };
        let removed = delete_language_pack_at_path(dir, id, &source_path)?;
        let _ = self.reload_language_directory(dir);
        Ok(removed)
    }

    /// Replaces the installed custom language set from `dir` with deterministic
    /// ordering, strict regular-file filtering, and accurate change detection.
    ///
    /// A missing directory clears installed custom packs. A non-`NotFound`
    /// directory I/O error (or symlink/reparse directory) preserves the previous
    /// custom packs and records a directory-level diagnostic.
    pub fn reload_language_directory(&mut self, dir: &Path) -> LanguageDirectoryLoadReport {
        match fs::symlink_metadata(dir) {
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return self.apply_reloaded_packs(Vec::new(), BTreeMap::new(), Vec::new());
            }
            Err(source) => {
                let diagnostic = LanguageLoadDiagnostic {
                    path: dir.to_path_buf(),
                    message: source.to_string(),
                };
                self.diagnostics = vec![diagnostic.clone()];
                return LanguageDirectoryLoadReport {
                    loaded: Vec::new(),
                    diagnostics: vec![diagnostic],
                    content_changed: false,
                };
            }
            Ok(_) => {}
        }
        if let Err(error) = ensure_safe_directory(dir) {
            let diagnostic = LanguageLoadDiagnostic {
                path: dir.to_path_buf(),
                message: error.to_string(),
            };
            self.diagnostics = vec![diagnostic.clone()];
            return LanguageDirectoryLoadReport {
                loaded: Vec::new(),
                diagnostics: vec![diagnostic],
                content_changed: false,
            };
        }
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return self.apply_reloaded_packs(Vec::new(), BTreeMap::new(), Vec::new());
            }
            Err(source) => {
                let diagnostic = LanguageLoadDiagnostic {
                    path: dir.to_path_buf(),
                    message: source.to_string(),
                };
                self.diagnostics = vec![diagnostic.clone()];
                return LanguageDirectoryLoadReport {
                    loaded: Vec::new(),
                    diagnostics: vec![diagnostic],
                    content_changed: false,
                };
            }
        };

        let mut diagnostics = Vec::new();
        let mut candidate_paths = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(source) => {
                    diagnostics.push(LanguageLoadDiagnostic {
                        path: dir.to_path_buf(),
                        message: source.to_string(),
                    });
                    continue;
                }
            };
            let path = entry.path();
            if is_candidate_pack_file(&path) {
                candidate_paths.push(path);
            }
        }
        candidate_paths.sort();

        let mut loaded_packs: Vec<LanguagePack> = Vec::new();
        let mut source_paths: BTreeMap<String, PathBuf> = BTreeMap::new();
        for path in candidate_paths {
            match CustomLanguagePack::from_file(&path) {
                Ok(custom) => {
                    let pack = custom.into_pack();
                    if source_paths.contains_key(&pack.id) {
                        diagnostics.push(LanguageLoadDiagnostic {
                            path,
                            message: format!("duplicate custom language id '{}'", pack.id),
                        });
                        continue;
                    }
                    source_paths.insert(pack.id.clone(), path);
                    loaded_packs.push(pack);
                }
                Err(error) => diagnostics.push(LanguageLoadDiagnostic {
                    path,
                    message: error.to_string(),
                }),
            }
        }
        loaded_packs.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));

        self.apply_reloaded_packs(loaded_packs, source_paths, diagnostics)
    }

    /// Loads each regular file from a directory. Malformed or unsupported packs
    /// are reported individually so a valid neighboring pack remains usable.
    pub fn load_language_directory(
        &mut self,
        directory: impl AsRef<Path>,
    ) -> Result<LanguageDirectoryLoad> {
        let directory = directory.as_ref();
        match fs::symlink_metadata(directory) {
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return Ok(LanguageDirectoryLoad::default());
            }
            Err(source) => {
                return Err(I18nError::Io {
                    operation: "inspect language-pack directory",
                    path: directory.to_path_buf(),
                    source,
                });
            }
            Ok(_) => {}
        }
        ensure_safe_directory(directory)?;
        let entries = fs::read_dir(directory).map_err(|source| I18nError::Io {
            operation: "read language-pack directory",
            path: directory.to_path_buf(),
            source,
        })?;
        let mut loaded_packs: Vec<(LanguagePack, PathBuf)> = Vec::new();
        let mut rejected = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| I18nError::Io {
                operation: "read language-pack directory entry",
                path: directory.to_path_buf(),
                source,
            })?;
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
                continue;
            }
            match CustomLanguagePack::from_file(&path) {
                Ok(pack) => loaded_packs.push((pack.into_pack(), path)),
                Err(error) => rejected.push(LanguagePackRejection { path, error }),
            }
        }
        loaded_packs.sort_by(|left, right| {
            left.0
                .name
                .cmp(&right.0.name)
                .then(left.0.id.cmp(&right.0.id))
        });
        let mut loaded = Vec::with_capacity(loaded_packs.len());
        for (pack, path) in loaded_packs {
            loaded.push(LanguageCatalogEntry {
                id: pack.id.clone(),
                name: pack.name.clone(),
            });
            let id = pack.id.clone();
            self.upsert_custom_language(pack)?;
            self.custom_language_paths.insert(id, path);
        }
        Ok(LanguageDirectoryLoad { loaded, rejected })
    }

    fn apply_reloaded_packs(
        &mut self,
        new_packs: Vec<LanguagePack>,
        new_paths: BTreeMap<String, PathBuf>,
        diagnostics: Vec<LanguageLoadDiagnostic>,
    ) -> LanguageDirectoryLoadReport {
        let custom_changed = self.custom_languages != new_packs;
        let mut active_changed = false;

        if !is_builtin_language_id(&self.current_language_id) {
            if let Some(updated) = new_packs
                .iter()
                .find(|pack| pack.id == self.current_language_id)
            {
                if self.strings.as_ref() != &updated.strings {
                    self.set_active_strings(Arc::new(updated.strings.clone()));
                    active_changed = true;
                }
            } else {
                // Active custom language was deleted; fall back to catalog default.
                self.current_language_id = self.default_language_id.clone();
                let fallback = builtin_catalog().fallback_bundle(&self.default_language_id);
                self.set_active_strings(Arc::new(fallback));
                active_changed = true;
            }
        }

        let content_changed = custom_changed || active_changed;
        let loaded = new_packs.iter().map(LanguagePack::summary).collect();
        self.custom_languages = new_packs;
        self.custom_language_paths = new_paths;
        self.diagnostics = diagnostics.clone();
        self.rebuild_language_catalog();
        if content_changed {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }

        LanguageDirectoryLoadReport {
            loaded,
            diagnostics,
            content_changed,
        }
    }

    fn set_active_strings(&mut self, strings: Arc<TranslationBundle>) {
        self.settings_tab_strings = extract_settings_tab_arc(&strings);
        self.strings = strings;
    }

    fn rebuild_language_catalog(&mut self) {
        let mut catalog = builtin_catalog().entries().to_vec();
        catalog.extend(
            self.custom_languages
                .iter()
                .map(|pack| LanguageCatalogEntry {
                    id: pack.id.clone(),
                    name: pack.name.clone(),
                }),
        );
        self.language_catalog = catalog;
    }
}

fn is_candidate_pack_file(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if file_name.starts_with('.') {
        return false;
    }
    if LanguagePackFormat::from_path(path).is_err() {
        return false;
    }
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    !is_symlink_or_reparse_point(&metadata) && metadata.is_file()
}

fn extract_settings_tab_arc(bundle: &TranslationBundle) -> Arc<BTreeMap<String, String>> {
    Arc::new(
        bundle
            .groups()
            .get(SETTINGS_TAB_GROUP)
            .cloned()
            .unwrap_or_default(),
    )
}
