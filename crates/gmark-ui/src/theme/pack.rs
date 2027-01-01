// @author kongweiguang

//! External JSON/TOML theme packages (`ThemePack`) and hot reloadable registry (`ThemePackRegistry`).
//!
//! It comes with 5 built-in core palettes (10 in total, including light and dark versions), along
//! with carefully selected JSON-based theme presets. It requires zero IO operations. Additionally,
//! it supports loading themes from user `themes_dir`'s scanned `.json`/`.toml` theme packages,
//! local overwriting by `extends`, cyclic inheritance and interception, as well as protection
//! against a maximum size of 256 KiB.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{
    Theme,
    markdown_style::MarkdownStylePatch,
    pack_colors::ThemePackColors,
    pack_io::{
        MAX_EXTENDS_DEPTH, PACK_SCHEMA_VERSION, PackError, PackFormat, PackLoadDiagnostic,
        list_pack_files, pack_error_diagnostic_message, parse_pack_text, read_bounded_pack_file,
        validate_pack_id,
    },
};

pub use super::pack_colors::{
    ChromeColorsPatch, EditorColorsPatch, MarkdownColorsPatch, MediaColorsPatch, SyntaxColorsPatch,
    WorkbenchColorsPatch,
};
pub use super::pack_families::ThemeFamily;
pub use super::pack_io::{
    MAX_PACK_BYTES, PackError as ThemePackError, PackFormat as ThemePackFormat,
};

const BUILTIN_THEME_NORD_DARK_JSON: &str = include_str!("../../assets/themes/nord-dark.json");
const BUILTIN_THEME_SOLARIZED_LIGHT_JSON: &str =
    include_str!("../../assets/themes/solarized-light.json");
const BUILTIN_THEME_SOLARIZED_DARK_JSON: &str =
    include_str!("../../assets/themes/solarized-dark.json");

const fn default_schema_version() -> u32 {
    PACK_SCHEMA_VERSION
}

/// The light and dark polarity of the theme package itself (only specific `light` or `dark` are allowed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePackAppearance {
    Light,
    Dark,
}

impl ThemePackAppearance {
    /// Return a stable string suffix (`"light"` / `"dark"`), used to combine the palette family identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// Determine the polarity of `Theme` based on the brightness of its background.
    #[must_use]
    pub fn from_theme(theme: &Theme) -> Self {
        if theme.colors.editor_background.l < 0.5 {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// A serialized, exportable external theme package definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemePack {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub appearance: ThemePackAppearance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    #[serde(default)]
    pub colors: ThemePackColors,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_style: Option<MarkdownStylePatch>,
}

impl ThemePack {
    /// Export the theme in standard Hex format that is readable by humans from the running state `Theme` (no dependencies on `extends`, ready to use immediately).
    #[must_use]
    pub fn from_theme(
        id: impl Into<String>,
        name: impl Into<String>,
        author: Option<String>,
        theme: &Theme,
    ) -> Self {
        Self {
            schema_version: PACK_SCHEMA_VERSION,
            id: id.into(),
            name: name.into(),
            family: None,
            author,
            appearance: ThemePackAppearance::from_theme(theme),
            extends: None,
            colors: ThemePackColors::from_theme_colors(&theme.colors),
            markdown_style: Some(MarkdownStylePatch::from_tokens(&theme.markdown_style)),
        }
    }

    /// Parse the JSON theme package and verify the validity of the version number and ID.
    pub fn from_json_str(text: &str) -> Result<Self, PackError> {
        let pack: Self = parse_pack_text(PackFormat::Json, text)?;
        pack.validate()?;
        Ok(pack)
    }

    /// Parse the TOML theme package and verify the validity of the version number and ID.
    pub fn from_toml_str(text: &str) -> Result<Self, PackError> {
        let pack: Self = parse_pack_text(PackFormat::Toml, text)?;
        pack.validate()?;
        Ok(pack)
    }

    /// Parse the theme package from disk files (automatically identify JSON/TOML based on file extensions, with a mandatory size limit of 256 KiB).
    pub fn from_file(path: &Path) -> Result<(PackFormat, String, Self), PackError> {
        let (format, text) = read_bounded_pack_file(path)?;
        let pack: Self = parse_pack_text(format, &text)?;
        pack.validate()?;
        Ok((format, text, pack))
    }

    /// Export as a formatted HexJSON string.
    pub fn to_json_pretty(&self) -> Result<String, PackError> {
        serde_json::to_string_pretty(self).map_err(|error| PackError::Parse {
            message: error.to_string(),
        })
    }

    /// Validate the legitimacy of the theme package metadata.
    pub fn validate(&self) -> Result<(), PackError> {
        if self.schema_version != PACK_SCHEMA_VERSION {
            return Err(PackError::UnsupportedSchemaVersion {
                version: self.schema_version,
            });
        }
        validate_pack_id(&self.id)?;
        if let Some(ref family) = self.family {
            validate_pack_id(family)?;
        }
        if let Some(ref extends) = self.extends {
            validate_pack_id(extends)?;
        }
        if let Some(ref style_patch) = self.markdown_style {
            style_patch.validate()?;
        }
        Ok(())
    }

    fn apply_to_theme(&self, theme: &mut Theme) {
        theme.name = self.name.clone();
        self.colors.apply_to(&mut theme.colors);
        if let Some(ref style_patch) = self.markdown_style {
            let mut merged = theme.markdown_style.clone();
            style_patch.apply_to(&mut merged);
            merged.apply_to_theme(theme);
        }
    }
}

/// Summary of theme packages displayed in the UI list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeSummary {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub appearance: ThemePackAppearance,
    pub is_builtin: bool,
}

#[derive(Debug, Clone)]
enum ThemeSource {
    BuiltinNative(fn() -> Theme),
    Pack(Box<ThemePack>),
}

type BuiltinNativeSpec = (
    &'static str,
    &'static str,
    ThemePackAppearance,
    fn() -> Theme,
);

#[derive(Debug, Clone)]
struct ThemeEntry {
    summary: ThemeSummary,
    source: ThemeSource,
    source_path: Option<PathBuf>,
}

/// Manage the registry of all built-in themes and user-defined theme packages. Supports `extends` inheritance chain expansion and hot reload.
#[derive(Debug, Clone)]
pub struct ThemePackRegistry {
    entries: BTreeMap<String, ThemeEntry>,
    diagnostics: Vec<PackLoadDiagnostic>,
}

impl Default for ThemePackRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl ThemePackRegistry {
    /// Build a registry that includes 10 sets of core built-in palettes and selected built-in JSON theme presets.
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut registry = Self {
            entries: BTreeMap::new(),
            diagnostics: Vec::new(),
        };
        registry.insert_builtin_entries();
        registry
    }

    /// The display name can be standardized for a unified brand spelling. However, the entry ID must be retained to ensure compatibility with existing theme settings.
    fn insert_builtin_entries(&mut self) {
        let natives: [BuiltinNativeSpec; 12] = [
            (
                "gmark-dark",
                "Gmark Dark",
                ThemePackAppearance::Dark,
                Theme::gmark_dark,
            ),
            (
                "gmark-light",
                "Gmark Light",
                ThemePackAppearance::Light,
                Theme::gmark_light,
            ),
            (
                "paper-dark",
                "Paper Dark",
                ThemePackAppearance::Dark,
                Theme::paper_dark,
            ),
            (
                "paper-light",
                "Paper Light",
                ThemePackAppearance::Light,
                Theme::paper_light,
            ),
            (
                "xcode-dark",
                "Xcode Dark",
                ThemePackAppearance::Dark,
                Theme::xcode_dark,
            ),
            (
                "xcode-light",
                "Xcode Light",
                ThemePackAppearance::Light,
                Theme::xcode_light,
            ),
            (
                "fleet-dark",
                "Fleet Dark",
                ThemePackAppearance::Dark,
                Theme::fleet_dark,
            ),
            (
                "fleet-light",
                "Fleet Light",
                ThemePackAppearance::Light,
                Theme::fleet_light,
            ),
            (
                "obsidian-dark",
                "Obsidian Dark",
                ThemePackAppearance::Dark,
                Theme::obsidian_dark,
            ),
            (
                "obsidian-light",
                "Obsidian Light",
                ThemePackAppearance::Light,
                Theme::obsidian_light,
            ),
            (
                "claude-dark",
                "Claude Dark",
                ThemePackAppearance::Dark,
                Theme::claude_dark,
            ),
            (
                "claude-light",
                "Claude Light",
                ThemePackAppearance::Light,
                Theme::claude_light,
            ),
        ];
        for (id, name, appearance, builder) in natives {
            self.entries.insert(
                id.to_owned(),
                ThemeEntry {
                    summary: ThemeSummary {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        author: Some("GMark".to_owned()),
                        appearance,
                        is_builtin: true,
                    },
                    source: ThemeSource::BuiltinNative(builder),
                    source_path: None,
                },
            );
        }

        for raw in [
            BUILTIN_THEME_NORD_DARK_JSON,
            BUILTIN_THEME_SOLARIZED_LIGHT_JSON,
            BUILTIN_THEME_SOLARIZED_DARK_JSON,
        ] {
            if let Ok(pack) = ThemePack::from_json_str(raw) {
                let summary = ThemeSummary {
                    id: pack.id.clone(),
                    name: pack.name.clone(),
                    author: pack.author.clone(),
                    appearance: pack.appearance,
                    is_builtin: true,
                };
                self.entries.insert(
                    pack.id.clone(),
                    ThemeEntry {
                        summary,
                        source: ThemeSource::Pack(Box::new(pack)),
                        source_path: None,
                    },
                );
            }
        }
    }

    /// Scan the user theme directory again and refresh the registry; errors related to directory-level IO/symbolic links will retain the previously loaded snapshot.
    pub fn reload_from_dir(&mut self, dir: Option<&Path>) {
        let Some(dir) = dir else {
            *self = Self::with_builtins();
            return;
        };
        let files = match list_pack_files(dir) {
            Ok(files) => files,
            Err(error) => {
                self.diagnostics = vec![PackLoadDiagnostic {
                    path: dir.to_path_buf(),
                    message: pack_error_diagnostic_message(&error, dir),
                }];
                return;
            }
        };
        let mut candidate = Self::with_builtins();
        let mut seen_ids: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut staged = Vec::new();
        for path in files {
            match ThemePack::from_file(&path) {
                Ok((_format, _raw, pack)) => {
                    if let Some(existing) = seen_ids.get(&pack.id) {
                        let existing_name = existing
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| existing.display().to_string());
                        candidate.diagnostics.push(PackLoadDiagnostic {
                            path,
                            message: format!(
                                "duplicate theme pack id '{}' (already loaded from '{existing_name}')",
                                pack.id
                            ),
                        });
                        continue;
                    }
                    seen_ids.insert(pack.id.clone(), path.clone());
                    staged.push((path, pack));
                }
                Err(error) => candidate.diagnostics.push(PackLoadDiagnostic {
                    message: pack_error_diagnostic_message(&error, &path),
                    path,
                }),
            }
        }
        for (path, pack) in &staged {
            let summary = ThemeSummary {
                id: pack.id.clone(),
                name: pack.name.clone(),
                author: pack.author.clone(),
                appearance: pack.appearance,
                is_builtin: false,
            };
            candidate.entries.insert(
                pack.id.clone(),
                ThemeEntry {
                    summary,
                    source: ThemeSource::Pack(Box::new(pack.clone())),
                    source_path: Some(path.clone()),
                },
            );
        }
        let mut invalid_ids = Vec::new();
        for (path, pack) in &staged {
            if let Err(error) = candidate.resolve_theme(&pack.id) {
                candidate.diagnostics.push(PackLoadDiagnostic {
                    path: path.clone(),
                    message: pack_error_diagnostic_message(&error, path),
                });
                invalid_ids.push(pack.id.clone());
            }
        }
        for id in invalid_ids {
            candidate.entries.remove(&id);
        }
        // Restore the built-in theme that may be obscured by invalid user packages.
        let builtins = Self::with_builtins();
        for (id, entry) in builtins.entries {
            candidate.entries.entry(id).or_insert(entry);
        }
        *self = candidate;
    }

    /// Register a theme package for a single user and immediately validate the integrity of the `extends` chain. If it fails, perform a rollback without contaminating the registry.
    pub fn register_user_pack(&mut self, pack: ThemePack) -> Result<ThemeSummary, PackError> {
        pack.validate()?;
        let id = pack.id.clone();
        let summary = ThemeSummary {
            id: pack.id.clone(),
            name: pack.name.clone(),
            author: pack.author.clone(),
            appearance: pack.appearance,
            is_builtin: false,
        };
        let previous = self.entries.insert(
            id.clone(),
            ThemeEntry {
                summary: summary.clone(),
                source: ThemeSource::Pack(Box::new(pack)),
                source_path: None,
            },
        );
        if let Err(error) = self.resolve_theme(&id) {
            match previous {
                Some(prev) => {
                    self.entries.insert(id, prev);
                }
                None => {
                    self.entries.remove(&id);
                }
            }
            return Err(error);
        }
        Ok(summary)
    }

    /// Returns the actual disk loading path of the specified user's theme package (`None` for built-in or memory-registered packages).
    #[must_use]
    pub fn source_path(&self, id: &str) -> Option<&Path> {
        self.entries
            .get(id)
            .and_then(|entry| entry.source_path.as_deref())
    }

    /// Export the specified theme as a formatted Hex JSON text based on the exact ID (never revert to the active theme).
    pub fn export_pack_json(&self, id: &str) -> Result<String, PackError> {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| PackError::NotFound { id: id.to_owned() })?;
        match &entry.source {
            ThemeSource::Pack(pack) => pack.to_json_pretty(),
            ThemeSource::BuiltinNative(builder) => {
                let theme = builder();
                ThemePack::from_theme(
                    entry.summary.id.clone(),
                    entry.summary.name.clone(),
                    entry.summary.author.clone(),
                    &theme,
                )
                .to_json_pretty()
            }
        }
    }

    /// Parse the final `Theme` instance by theme ID, and expand `extends` inheritance to detect loops at any depth.
    pub fn resolve_theme(&self, id: &str) -> Result<Theme, PackError> {
        let mut visiting = Vec::new();
        self.resolve_theme_inner(id, &mut visiting)
    }

    fn resolve_theme_inner(
        &self,
        id: &str,
        visiting: &mut Vec<String>,
    ) -> Result<Theme, PackError> {
        if let Some(pos) = visiting.iter().position(|seen| seen == id) {
            let mut chain = visiting[pos..].to_vec();
            chain.push(id.to_owned());
            return Err(PackError::CyclicInheritance { chain });
        }
        if visiting.len() >= MAX_EXTENDS_DEPTH {
            return Err(PackError::InheritanceTooDeep {
                id: id.to_owned(),
                limit: MAX_EXTENDS_DEPTH,
            });
        }
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| PackError::NotFound { id: id.to_owned() })?;
        match &entry.source {
            ThemeSource::BuiltinNative(builder) => Ok(builder()),
            ThemeSource::Pack(pack) => {
                visiting.push(id.to_owned());
                let mut base = match pack.extends.as_deref() {
                    Some(base_id) => {
                        if !self.entries.contains_key(base_id) {
                            visiting.pop();
                            return Err(PackError::MissingBase {
                                id: id.to_owned(),
                                extends: base_id.to_owned(),
                            });
                        }
                        self.resolve_theme_inner(base_id, visiting)?
                    }
                    None => match pack.appearance {
                        ThemePackAppearance::Dark => Theme::paper_dark(),
                        ThemePackAppearance::Light => Theme::paper_light(),
                    },
                };
                visiting.pop();
                pack.apply_to_theme(&mut base);
                Ok(base)
            }
        }
    }

    /// Returns all available topic summaries sorted by ID in a stable order.
    #[must_use]
    pub fn summaries(&self) -> Vec<ThemeSummary> {
        self.entries
            .values()
            .map(|entry| entry.summary.clone())
            .collect()
    }

    /// Return the list of theme families aggregated in a fixed order (5 native families → built-in packages → user families).
    #[must_use]
    pub fn families(&self) -> Vec<ThemeFamily> {
        super::pack_families::group_theme_families(self.entries.values().map(|entry| {
            let explicit_family = match &entry.source {
                ThemeSource::BuiltinNative(_) => None,
                ThemeSource::Pack(pack) => pack.family.as_deref(),
            };
            (&entry.summary, explicit_family)
        }))
    }

    /// Search for the corresponding `ThemeFamily` by using the family ID (or any of its variant IDs).
    #[must_use]
    pub fn family(&self, id: &str) -> Option<ThemeFamily> {
        let normalized = id.trim();
        self.families()
            .into_iter()
            .find(|family| family.contains_theme_id(normalized))
    }

    /// Search for summary information by ID.
    #[must_use]
    pub fn summary(&self, id: &str) -> Option<ThemeSummary> {
        self.entries.get(id).map(|entry| entry.summary.clone())
    }

    /// Determine whether the theme with the specified ID exists in the registry.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    /// Returns the list of non-fatal diagnostics recorded during the last scan of the user directory.
    #[must_use]
    pub fn diagnostics(&self) -> &[PackLoadDiagnostic] {
        &self.diagnostics
    }
}
