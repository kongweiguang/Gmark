// @author kongweiguang

//! Pure domain data structures and contract validation for declarative snippet packs.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::pack_id::{PACK_SCHEMA_VERSION, validate_pack_id};

/// Maximum number of snippets a single pack may declare.
pub const MAX_SNIPPETS_PER_PACK: usize = 200;

/// Maximum byte length of a snippet-local ID.
pub const MAX_SNIPPET_ID_BYTES: usize = 64;

/// Maximum byte length of a snippet icon key.
pub const MAX_SNIPPET_ICON_BYTES: usize = 64;

/// Editor scopes a snippet applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnippetScope {
    Markdown,
    Typst,
    Source,
}

/// Declarative specification of a single snippet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetSpec {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub scopes: Vec<SnippetScope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl SnippetSpec {
    /// Validates and normalizes a single snippet spec in place: unifies newlines, trims whitespace and dedups set fields.
    pub(crate) fn validate_and_normalize(&mut self, pack_id: &str) -> Result<()> {
        self.id = validate_local_snippet_id(&self.id, pack_id)?;
        self.title = validate_non_empty_text(&self.title, "snippet title", pack_id, &self.id)?;
        self.description = normalize_optional_text(self.description.take());
        self.aliases = normalize_string_list(std::mem::take(&mut self.aliases), false);

        if self.scopes.is_empty() {
            bail!(
                "snippet '{pack_id}.{}' must declare at least one scope",
                self.id
            );
        }
        self.scopes = dedup_preserve_order(std::mem::take(&mut self.scopes));
        self.languages = normalize_string_list(std::mem::take(&mut self.languages), true);

        self.body = self.body.replace("\r\n", "\n");
        if self.body.is_empty() {
            bail!("snippet '{pack_id}.{}' body must not be empty", self.id);
        }

        self.icon = validate_optional_icon_key(self.icon.take(), pack_id, &self.id)?;
        Ok(())
    }
}

/// Declarative snippet pack manifest (supports JSON and TOML).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetPack {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub snippets: Vec<SnippetSpec>,
}

impl SnippetPack {
    /// Validates and normalizes the whole snippet pack in place, rejecting version mismatches, over-limit counts or duplicate IDs within the pack.
    pub(crate) fn validate_and_normalize(&mut self) -> Result<()> {
        if self.schema_version != PACK_SCHEMA_VERSION {
            bail!(
                "unsupported snippet pack schema_version {} (expected {PACK_SCHEMA_VERSION})",
                self.schema_version
            );
        }
        self.id = validate_pack_id(&self.id)?;
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            bail!("snippet pack '{}' name must not be empty", self.id);
        }
        self.author = normalize_optional_text(self.author.take());
        self.description = normalize_optional_text(self.description.take());

        if self.snippets.len() > MAX_SNIPPETS_PER_PACK {
            bail!(
                "snippet pack '{}' declares {} snippets (maximum is {MAX_SNIPPETS_PER_PACK})",
                self.id,
                self.snippets.len()
            );
        }

        let pack_id = self.id.clone();
        let mut seen_ids = BTreeSet::new();
        for snippet in &mut self.snippets {
            snippet.validate_and_normalize(&pack_id)?;
            if !seen_ids.insert(snippet.id.clone()) {
                bail!(
                    "snippet pack '{pack_id}' contains duplicate snippet id '{}'",
                    snippet.id
                );
            }
        }
        Ok(())
    }

    /// Collects all scopes declared by snippets in this pack (deduplicated, stably sorted in enum order).
    #[must_use]
    pub fn collected_scopes(&self) -> Vec<SnippetScope> {
        let mut scopes = BTreeSet::new();
        for snippet in &self.snippets {
            scopes.extend(snippet.scopes.iter().copied());
        }
        scopes.into_iter().collect()
    }
}

/// Snippet pack summary information for the settings UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetPackSummary {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub snippet_count: usize,
    pub path: PathBuf,
    pub scopes: Vec<SnippetScope>,
}

/// Per-file or directory-level snippet pack loading diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetLoadDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// Runtime snippet entry expanded into the registry, sharing the read-only spec via `Arc` to avoid frequent cloning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetEntry {
    pub pack_id: String,
    pub pack_name: String,
    pub spec: Arc<SnippetSpec>,
    pub qualified_id: String,
}

impl SnippetEntry {
    /// Returns whether the snippet matches the given scope and optional source language.
    ///
    /// For the `Source` scope: an empty `languages` matches all languages (including `None`);
    /// a non-empty `languages` matches only the specified languages, case-insensitively.
    #[must_use]
    pub fn matches_scope(&self, scope: SnippetScope, language: Option<&str>) -> bool {
        if !self.spec.scopes.contains(&scope) {
            return false;
        }
        if scope == SnippetScope::Source && !self.spec.languages.is_empty() {
            let Some(lang) = language.map(str::trim).filter(|value| !value.is_empty()) else {
                return false;
            };
            let normalized = lang.to_ascii_lowercase();
            return self.spec.languages.iter().any(|entry| entry == &normalized);
        }
        true
    }
}

/// Execution result summary of `reload_from_dir`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetReloadReport {
    pub loaded_packs: usize,
    pub loaded_snippets: usize,
    pub diagnostics: Vec<SnippetLoadDiagnostic>,
    /// `true` when a directory-level IO failure caused the previous registry state to be preserved.
    pub preserved_previous: bool,
}

fn validate_local_snippet_id(raw: &str, pack_id: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("snippet pack '{pack_id}' contains a snippet with empty id");
    }
    if trimmed.len() > MAX_SNIPPET_ID_BYTES {
        bail!(
            "snippet id '{trimmed}' in pack '{pack_id}' exceeds maximum length of {MAX_SNIPPET_ID_BYTES} bytes"
        );
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        bail!(
            "snippet id '{trimmed}' in pack '{pack_id}' may only contain ASCII letters, digits, '.', '_', or '-'"
        );
    }
    Ok(trimmed.to_owned())
}

fn validate_non_empty_text(
    raw: &str,
    field: &str,
    pack_id: &str,
    snippet_id: &str,
) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("snippet '{pack_id}.{snippet_id}' {field} must not be empty");
    }
    Ok(trimmed.to_owned())
}

fn validate_optional_icon_key(
    raw: Option<String>,
    pack_id: &str,
    snippet_id: &str,
) -> Result<Option<String>> {
    let Some(icon) = normalize_optional_text(raw) else {
        return Ok(None);
    };
    if icon.len() > MAX_SNIPPET_ICON_BYTES {
        bail!(
            "snippet '{pack_id}.{snippet_id}' icon key exceeds maximum length of {MAX_SNIPPET_ICON_BYTES} bytes"
        );
    }
    if !icon
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        bail!(
            "snippet '{pack_id}.{snippet_id}' icon key '{icon}' may only contain ASCII letters, digits, '.', '_', or '-'"
        );
    }
    Ok(Some(icon))
}

fn normalize_optional_text(raw: Option<String>) -> Option<String> {
    raw.map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn normalize_string_list(values: Vec<String>, lowercase: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = if lowercase {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        };
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    out
}

fn dedup_preserve_order<T: Eq>(values: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}
