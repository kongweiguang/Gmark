// @author kongweiguang

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::builtins::builtin_catalog;
use crate::locale::{BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, is_builtin_language_id};
use crate::pack_io::{ensure_size, parse_value, read_value_from_file, write_pack_atomically};
use crate::{I18nError, LanguagePackFormat, Result, TranslationBundle};

/// Maximum accepted source size for a language pack (1 MiB).
pub const MAX_LANGUAGE_PACK_BYTES: usize = 1024 * 1024;
const MAX_LANGUAGE_ID_BYTES: usize = 64;

/// Lightweight metadata summary for a built-in or installed custom language pack.
#[derive(Clone, Debug, PartialEq, Eq)]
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

/// A parsed language pack with its fallback-completed translations.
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

/// A custom pack that passed import validation and has a persistence-safe form.
#[derive(Clone, Debug)]
pub struct CustomLanguagePack {
    pack: LanguagePack,
    normalized: Value,
}

impl LanguagePack {
    /// Parses a JSON language pack. Missing strings use the id-specific
    /// built-in fallback, or English for an unknown id.
    pub fn from_json(input: &str) -> Result<Self> {
        Self::parse_text(input, LanguagePackFormat::Json)
    }

    /// Parses a JSONC language pack with line and block comments.
    pub fn from_jsonc(input: &str) -> Result<Self> {
        Self::parse_text(input, LanguagePackFormat::Jsonc)
    }

    /// Reads a `.json` or `.jsonc` language pack, enforcing the size limit
    /// and symlink/reparse checks before deserializing untrusted content.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let (value, _format) = read_value_from_file(path.as_ref())?;
        Self::from_value(value)
    }

    /// Returns a metadata summary without cloning the translation bundle.
    pub fn summary(&self) -> LanguagePackSummary {
        LanguagePackSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            author: self.author.clone(),
            description: self.description.clone(),
            version: self.version.clone(),
            homepage: self.homepage.clone(),
            license: self.license.clone(),
            is_builtin: is_builtin_language_id(&self.id),
        }
    }

    pub(crate) fn export_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.clone()));
        object.insert("name".to_owned(), Value::String(self.name.clone()));
        for (key, value) in [
            ("author", &self.author),
            ("description", &self.description),
            ("version", &self.version),
            ("homepage", &self.homepage),
            ("license", &self.license),
        ] {
            if let Some(text) = value {
                object.insert(key.to_owned(), Value::String(text.clone()));
            }
        }
        object.insert("strings".to_owned(), bundle_to_json_value(&self.strings));
        Value::Object(object)
    }

    fn parse_text(input: &str, format: LanguagePackFormat) -> Result<Self> {
        ensure_size(input.len(), None)?;
        Self::from_value(parse_value(input, format)?)
    }

    pub(crate) fn from_value(mut value: Value) -> Result<Self> {
        prune_empty_json_values(&mut value);
        let object = value.as_object().ok_or(I18nError::InvalidDocumentRoot)?;
        let id = required_raw_text(object, "id")?;
        let name = optional_text(object, "name")?
            .or_else(|| builtin_catalog().language_name(&id).map(str::to_owned))
            .unwrap_or_else(|| id.clone());
        let partial = match object.get("strings") {
            Some(value) => {
                let strings = value
                    .as_object()
                    .ok_or_else(|| I18nError::invalid_field("strings", "expected an object"))?;
                TranslationBundle::from_partial_object(strings, builtin_catalog().schema())?
            }
            None => TranslationBundle::default(),
        };

        Ok(Self {
            id: id.clone(),
            name,
            author: optional_text(object, "author")?,
            description: optional_text(object, "description")?,
            version: optional_text(object, "version")?,
            homepage: optional_text(object, "homepage")?,
            license: optional_text(object, "license")?,
            strings: partial.merge_over(&builtin_catalog().fallback_bundle(&id)),
        })
    }
}

impl CustomLanguagePack {
    /// Parses JSON and applies the custom-id, required-name, and field
    /// whitelisting rules used for importable language packs.
    pub fn from_json(input: &str) -> Result<Self> {
        Self::parse_text(input, LanguagePackFormat::Json)
    }

    /// Parses JSONC and applies the custom-id, required-name, and field
    /// whitelisting rules used for importable language packs.
    pub fn from_jsonc(input: &str) -> Result<Self> {
        Self::parse_text(input, LanguagePackFormat::Jsonc)
    }

    /// Reads and validates an importable custom language pack from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let (value, _format) = read_value_from_file(path.as_ref())?;
        Self::from_value(value)
    }

    /// Returns the fallback-completed pack ready for catalog installation.
    pub fn pack(&self) -> &LanguagePack {
        &self.pack
    }

    /// Consumes the validated wrapper and returns its language pack.
    pub fn into_pack(self) -> LanguagePack {
        self.pack
    }

    /// Returns the normalized, whitelist-only value written during import.
    pub fn normalized_value(&self) -> &Value {
        &self.normalized
    }

    /// Serializes the normalized persistence format with stable indentation.
    pub fn normalized_json_pretty(&self) -> Result<String> {
        serde_json::to_string_pretty(&self.normalized).map_err(|error| I18nError::Serialization {
            message: error.to_string(),
        })
    }

    /// Atomically persists the normalized pack under its sanitized id in `directory`,
    /// rejecting symlink/reparse targets and removing stale `<stem>.jsonc` files.
    pub fn write_to_directory(&self, directory: impl AsRef<Path>) -> Result<PathBuf> {
        let stem = sanitize_language_file_stem(&self.pack.id);
        let contents = self.normalized_json_pretty()?;
        write_pack_atomically(
            directory.as_ref(),
            &stem,
            LanguagePackFormat::Json,
            &contents,
        )
    }

    fn parse_text(input: &str, format: LanguagePackFormat) -> Result<Self> {
        ensure_size(input.len(), None)?;
        Self::from_value(parse_value(input, format)?)
    }

    fn from_value(mut value: Value) -> Result<Self> {
        prune_empty_json_values(&mut value);
        let object = value.as_object().ok_or(I18nError::InvalidDocumentRoot)?;
        let id = required_custom_id(object)?;
        let name = required_text(object, "name")?;
        let mut normalized = Map::new();
        normalized.insert("id".to_owned(), Value::String(id));
        normalized.insert("name".to_owned(), Value::String(name));
        for key in ["author", "description", "version", "homepage", "license"] {
            if let Some(value) = object.get(key) {
                normalized.insert(key.to_owned(), value.clone());
            }
        }
        if let Some(strings) = object.get("strings").and_then(Value::as_object) {
            let mut normalized_strings = Map::new();
            let schema = builtin_catalog().schema();
            for (key, value) in strings {
                if schema.scalar_keys.contains(key) || schema.group_keys.contains(key) {
                    normalized_strings.insert(key.clone(), value.clone());
                }
            }
            if !normalized_strings.is_empty() {
                normalized.insert("strings".to_owned(), Value::Object(normalized_strings));
            }
        }

        let normalized = Value::Object(normalized);
        let pack = LanguagePack::from_value(normalized.clone())?;
        Ok(Self { pack, normalized })
    }
}

/// Returns whether an id can safely name an imported custom language.
///
/// Enforces ASCII `[A-Za-z0-9._-]`, length `<= 64`, alphanumeric start, at least one
/// ASCII letter, no `..`, no trailing `.`, no Windows reserved device stems, and no
/// collision with built-in language ids (`zh-CN`, `en-US`, case-insensitively).
pub fn is_valid_custom_language_id(language_id: &str) -> bool {
    if language_id.is_empty() || language_id.len() > MAX_LANGUAGE_ID_BYTES {
        return false;
    }
    if language_id.contains("..") || language_id.ends_with('.') {
        return false;
    }
    if !language_id.as_bytes()[0].is_ascii_alphanumeric() {
        return false;
    }
    if !language_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return false;
    }
    if !language_id.bytes().any(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    if is_builtin_id_ignore_case(language_id) || is_windows_reserved_stem(language_id) {
        return false;
    }
    true
}

/// Produces a filesystem-safe persistence stem for a language id.
///
/// Strips unsafe characters, collapses `..`, trims trailing `.`/`_`, caps length at
/// 64 bytes on UTF-8 boundaries, and avoids Windows reserved device stems.
pub fn sanitize_language_file_stem(value: &str) -> String {
    let mut output = String::new();
    let mut last_was_separator = false;
    let mut last_was_dot = false;
    for character in value.trim().chars() {
        if character.is_whitespace() {
            if !last_was_separator && !output.is_empty() {
                output.push('_');
                last_was_separator = true;
                last_was_dot = false;
            }
        } else if character == '.' {
            // Collapse runs of dots so the stem never contains `..`.
            if !last_was_dot && !output.is_empty() {
                output.push('.');
                last_was_dot = true;
                last_was_separator = false;
            }
        } else if character.is_alphanumeric() || matches!(character, '-' | '_') {
            output.push(character);
            last_was_separator = false;
            last_was_dot = false;
        }
    }
    let mut stem = truncate_utf8(&output, MAX_LANGUAGE_ID_BYTES)
        .trim_matches(['_', '.'])
        .to_owned();
    if stem.is_empty() {
        return "custom".to_owned();
    }
    if is_windows_reserved_stem(&stem) {
        let prefixed = format!("lang_{stem}");
        stem = truncate_utf8(&prefixed, MAX_LANGUAGE_ID_BYTES)
            .trim_end_matches(['_', '.'])
            .to_owned();
    }
    stem
}

pub(crate) fn export_builtin_value(id: &str, name: &str, bundle: &TranslationBundle) -> Value {
    let mut object = Map::new();
    object.insert("id".to_owned(), Value::String(id.to_owned()));
    object.insert("name".to_owned(), Value::String(name.to_owned()));
    object.insert("strings".to_owned(), bundle_to_json_value(bundle));
    Value::Object(object)
}

fn bundle_to_json_value(bundle: &TranslationBundle) -> Value {
    let mut strings = Map::new();
    for (key, text) in bundle.scalars() {
        strings.insert(key.clone(), Value::String(text.clone()));
    }
    for (group, entries) in bundle.groups() {
        let group_map = entries
            .iter()
            .map(|(key, text)| (key.clone(), Value::String(text.clone())))
            .collect();
        strings.insert(group.clone(), Value::Object(group_map));
    }
    Value::Object(strings)
}

pub(crate) fn is_builtin_id_ignore_case(id: &str) -> bool {
    id.eq_ignore_ascii_case(BUILTIN_LANGUAGE_ZH_CN_ID)
        || id.eq_ignore_ascii_case(BUILTIN_LANGUAGE_EN_US_ID)
}

fn is_windows_reserved_stem(value: &str) -> bool {
    let base = value.split('.').next().unwrap_or(value).trim_end();
    let upper = base.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn truncate_utf8(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    &input[..end]
}

fn required_custom_id(object: &Map<String, Value>) -> Result<String> {
    let id = required_text(object, "id")?;
    if is_builtin_language_id(&id) || is_builtin_id_ignore_case(&id) {
        return Err(I18nError::BuiltinLanguageOverride { id });
    }
    if !is_valid_custom_language_id(&id) {
        return Err(I18nError::InvalidLanguageId { id });
    }
    Ok(id)
}

fn required_raw_text(object: &Map<String, Value>, key: &str) -> Result<String> {
    let value = object
        .get(key)
        .ok_or_else(|| I18nError::MissingRequiredField {
            field: key.to_owned(),
        })?;
    let text = value
        .as_str()
        .ok_or_else(|| I18nError::invalid_field(key, "expected a non-empty string"))?;
    if text.trim().is_empty() {
        return Err(I18nError::invalid_field(key, "expected a non-empty string"));
    }
    Ok(text.to_owned())
}

fn required_text(object: &Map<String, Value>, key: &str) -> Result<String> {
    let value = object
        .get(key)
        .ok_or_else(|| I18nError::MissingRequiredField {
            field: key.to_owned(),
        })?;
    let text = value
        .as_str()
        .ok_or_else(|| I18nError::invalid_field(key, "expected a non-empty string"))?;
    let text = text.trim();
    if text.is_empty() {
        return Err(I18nError::invalid_field(key, "expected a non-empty string"));
    }
    Ok(text.to_owned())
}

fn optional_text(object: &Map<String, Value>, key: &str) -> Result<Option<String>> {
    object
        .get(key)
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| I18nError::invalid_field(key, "expected a string"))
        })
        .transpose()
}

fn prune_empty_json_values(value: &mut Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => {
            items.retain_mut(|item| !prune_empty_json_values(item));
            items.is_empty()
        }
        Value::Object(object) => {
            object.retain(|_, item| !prune_empty_json_values(item));
            object.is_empty()
        }
        Value::Bool(_) | Value::Number(_) => false,
    }
}
