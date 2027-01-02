// @author kongweiguang

//! GMark DTO adapters and error cloning helpers over `kong-i18n`.

use std::path::{Path, PathBuf};

use kong_i18n::{
    DEFAULT_LANGUAGE_ID, I18nError, LanguagePackFormat, Result, TranslationBundle,
};
use serde::{Deserialize, Serialize};

/// Metadata for a selectable UI language exposed to GMark UI layers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageCatalogEntry {
    pub id: String,
    pub name: String,
}

impl From<&kong_i18n::LanguageCatalogEntry> for LanguageCatalogEntry {
    fn from(entry: &kong_i18n::LanguageCatalogEntry) -> Self {
        Self {
            id: entry.id().to_owned(),
            name: entry.name().to_owned(),
        }
    }
}

/// Lightweight metadata summary of a built-in or installed custom language pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguagePackSummary {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub is_builtin: bool,
}

impl From<&kong_i18n::LanguagePackSummary> for LanguagePackSummary {
    fn from(summary: &kong_i18n::LanguagePackSummary) -> Self {
        Self {
            id: summary.id().to_owned(),
            name: summary.name().to_owned(),
            author: summary.author().map(str::to_owned),
            description: summary.description().map(str::to_owned),
            version: summary.version().map(str::to_owned),
            homepage: summary.homepage().map(str::to_owned),
            license: summary.license().map(str::to_owned),
            is_builtin: summary.is_builtin(),
        }
    }
}

/// A parsed language pack backed by `kong_i18n::LanguagePack`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguagePack {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub strings: TranslationBundle,
}

impl LanguagePack {
    /// Parses a JSON language pack with GMark built-in fallback completion.
    pub fn from_json(input: &str) -> Result<Self> {
        let catalog = crate::gmark_default_kong_catalog();
        let schema = catalog.schema();
        let fallback_id = serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|v| v.get("id").and_then(|id| id.as_str()).map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_LANGUAGE_ID.to_owned());
        let fallback = catalog.fallback_bundle_for(&fallback_id);
        kong_i18n::LanguagePack::from_json_with_fallback(input, Some(&fallback), Some(&schema))
            .map(Self::from)
    }

    /// Parses a JSONC language pack with GMark built-in fallback completion.
    pub fn from_jsonc(input: &str) -> Result<Self> {
        let catalog = crate::gmark_default_kong_catalog();
        let schema = catalog.schema();
        let fallback_id = kong_i18n::parse_jsonc(input)
            .ok()
            .and_then(|v| v.get("id").and_then(|id| id.as_str()).map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_LANGUAGE_ID.to_owned());
        let fallback = catalog.fallback_bundle_for(&fallback_id);
        kong_i18n::LanguagePack::from_jsonc_with_fallback(input, Some(&fallback), Some(&schema))
            .map(Self::from)
    }

    /// Reads and validates a `.json` or `.jsonc` language pack file safely via `kong_i18n`.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let catalog = crate::gmark_default_kong_catalog();
        let schema = catalog.schema();
        let fallback = catalog.fallback_bundle_for(DEFAULT_LANGUAGE_ID);
        kong_i18n::read_language_pack_file(path.as_ref(), Some(&fallback), Some(&schema))
            .map(Self::from)
    }
}

impl From<kong_i18n::LanguagePack> for LanguagePack {
    fn from(pack: kong_i18n::LanguagePack) -> Self {
        Self {
            id: pack.id().to_owned(),
            name: pack.name().to_owned(),
            author: pack.author().map(str::to_owned),
            description: pack.description().map(str::to_owned),
            version: pack.version().map(str::to_owned),
            homepage: pack.homepage().map(str::to_owned),
            license: pack.license().map(str::to_owned),
            strings: pack.strings().clone(),
        }
    }
}

/// A validated custom language pack guaranteed not to shadow GMark built-in ids.
#[derive(Clone, Debug)]
pub struct CustomLanguagePack {
    inner: kong_i18n::CustomLanguagePack,
    pack: LanguagePack,
}

impl PartialEq for CustomLanguagePack {
    fn eq(&self, other: &Self) -> bool {
        self.pack == other.pack
    }
}

impl Eq for CustomLanguagePack {}

impl CustomLanguagePack {
    /// Parses a custom JSON language pack via `kong_i18n`.
    pub fn from_json(input: &str) -> Result<Self> {
        Self::parse_custom(input, LanguagePackFormat::Json)
    }

    /// Parses a custom JSONC language pack via `kong_i18n`.
    pub fn from_jsonc(input: &str) -> Result<Self> {
        Self::parse_custom(input, LanguagePackFormat::Jsonc)
    }

    fn parse_custom(input: &str, format: LanguagePackFormat) -> Result<Self> {
        let catalog = crate::gmark_default_kong_catalog();
        let schema = catalog.schema();
        let fallback = catalog.fallback_bundle_for(DEFAULT_LANGUAGE_ID);
        let inner = kong_i18n::CustomLanguagePack::from_text_with_fallback(
            input,
            format,
            Some(&fallback),
            Some(&schema),
        )?;
        let pack = LanguagePack::from(inner.pack().clone());
        Ok(Self { inner, pack })
    }

    /// Reads and validates a custom language pack file via `kong_i18n`.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let catalog = crate::gmark_default_kong_catalog();
        let schema = catalog.schema();
        let fallback = catalog.fallback_bundle_for(DEFAULT_LANGUAGE_ID);
        let inner = kong_i18n::read_custom_language_pack_file(
            path.as_ref(),
            Some(&fallback),
            Some(&schema),
        )?;
        let pack = LanguagePack::from(inner.pack().clone());
        Ok(Self { inner, pack })
    }

    /// Borrows the validated pack DTO.
    #[must_use]
    pub fn pack(&self) -> &LanguagePack {
        &self.pack
    }

    /// Consumes this wrapper and returns the validated pack DTO.
    #[must_use]
    pub fn into_pack(self) -> LanguagePack {
        self.pack
    }

    /// Serializes the normalized custom language pack as pretty JSON via `kong_i18n`.
    pub fn normalized_json_pretty(&self) -> Result<String> {
        self.inner.normalized_json_pretty()
    }

    /// Persists the pack atomically using `kong_core::AtomicWritePolicy::ConfigStrict`.
    pub fn write_to_dir(&self, dir: impl AsRef<Path>) -> Result<PathBuf> {
        kong_i18n::write_custom_language_pack(&self.inner, dir.as_ref())
            .map(|path| kong_core::strip_verbatim_prefix(&path))
    }

    /// Alias for [`Self::write_to_dir`] preserving GMark's existing API name.
    pub fn write_to_directory(&self, dir: impl AsRef<Path>) -> Result<PathBuf> {
        self.write_to_dir(dir)
    }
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

/// Result of importing a pack: persisted, installed, and activated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedLanguagePack {
    pub id: String,
    pub path: PathBuf,
}

pub(crate) fn clone_i18n_error(error: &I18nError) -> I18nError {
    match error {
        I18nError::UnsupportedFileExtension { path } => I18nError::UnsupportedFileExtension {
            path: path.clone(),
        },
        I18nError::NotRegularFile { path } => I18nError::NotRegularFile { path: path.clone() },
        I18nError::SymlinkRejected { path } => I18nError::SymlinkRejected { path: path.clone() },
        I18nError::PathTraversal { path } => I18nError::PathTraversal { path: path.clone() },
        I18nError::FileTooLarge {
            path,
            limit_bytes,
            actual_bytes,
        } => I18nError::FileTooLarge {
            path: path.clone(),
            limit_bytes: *limit_bytes,
            actual_bytes: *actual_bytes,
        },
        I18nError::Io {
            operation,
            path,
            kind,
            source,
        } => I18nError::Io {
            operation,
            path: path.clone(),
            kind: *kind,
            source: std::io::Error::new(*kind, source.to_string()),
        },
        I18nError::InvalidUtf8 { path, source } => I18nError::InvalidUtf8 {
            path: path.clone(),
            source: *source,
        },
        I18nError::InvalidJson { format, message } => I18nError::InvalidJson {
            format: *format,
            message: message.clone(),
        },
        I18nError::UnterminatedJsoncComment => I18nError::UnterminatedJsoncComment,
        I18nError::InvalidDocumentRoot => I18nError::InvalidDocumentRoot,
        I18nError::MissingRequiredField { field } => I18nError::MissingRequiredField {
            field: field.clone(),
        },
        I18nError::InvalidField { field, reason } => I18nError::InvalidField {
            field: field.clone(),
            reason: reason.clone(),
        },
        I18nError::BuiltinLanguageOverride { id } => {
            I18nError::BuiltinLanguageOverride { id: id.clone() }
        }
        I18nError::InvalidLanguageId { id } => I18nError::InvalidLanguageId { id: id.clone() },
        I18nError::LanguageNotFound { id } => I18nError::LanguageNotFound { id: id.clone() },
        I18nError::Serialization { message } => I18nError::Serialization {
            message: message.clone(),
        },
        I18nError::InvalidBuiltinCatalog { message } => I18nError::InvalidBuiltinCatalog {
            message: message.clone(),
        },
    }
}
