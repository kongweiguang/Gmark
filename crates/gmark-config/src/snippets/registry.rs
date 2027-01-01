// @author kongweiguang

//! Declarative snippet pack registry: directory reload, scoped queries and import/export orchestration.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};

use super::io::{self, LoadedSnippetPack};
use super::types::{
    SnippetEntry, SnippetLoadDiagnostic, SnippetPack, SnippetPackSummary, SnippetReloadReport,
    SnippetScope,
};
use crate::pack_id::validate_pack_id;

/// Pure in-memory domain snippet registry.
#[derive(Clone, Debug, Default)]
pub struct SnippetRegistry {
    packs: BTreeMap<String, LoadedSnippetPack>,
    entries: Vec<SnippetEntry>,
    diagnostics: Vec<SnippetLoadDiagnostic>,
}

impl SnippetRegistry {
    /// Creates an empty snippet registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fully reloads snippet packs from a directory.
    ///
    /// When the directory reads successfully (including a missing directory), a true full replacement is performed; on other directory-level IO errors,
    /// the previously valid packs and entries are preserved and only diagnostics are updated.
    pub fn reload_from_dir(&mut self, dir: &Path) -> SnippetReloadReport {
        let outcome = io::load_dir(dir);
        if outcome.dir_error {
            self.diagnostics = outcome.diagnostics;
            return SnippetReloadReport {
                loaded_packs: self.packs.len(),
                loaded_snippets: self.entries.len(),
                diagnostics: self.diagnostics.clone(),
                preserved_previous: true,
            };
        }

        self.packs = outcome.packs;
        self.entries = flatten_entries(&self.packs);
        self.diagnostics = outcome.diagnostics;
        SnippetReloadReport {
            loaded_packs: self.packs.len(),
            loaded_snippets: self.entries.len(),
            diagnostics: self.diagnostics.clone(),
            preserved_previous: false,
        }
    }

    /// Filters snippet entries by scope and optional source language (keeping deterministic ordering).
    #[must_use]
    pub fn entries_for_scope(
        &self,
        scope: SnippetScope,
        language: Option<&str>,
    ) -> Vec<SnippetEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.matches_scope(scope, language))
            .cloned()
            .collect()
    }

    /// Looks up a snippet entry by fully qualified ID (`<pack_id>/<spec_id>`);
    /// legacy `<pack_id>.<spec_id>` without `/` falls back to matching only when globally unambiguous.
    #[must_use]
    pub fn get(&self, qualified_id: &str) -> Option<SnippetEntry> {
        self.find_by_qualified_id(qualified_id)
    }

    /// Matches a snippet entry exactly by conflict-free `<pack_id>/<spec_id>`, tolerating legacy `<pack_id>.<spec_id>` when unambiguous.
    #[must_use]
    pub fn find_by_qualified_id(&self, qualified_id: &str) -> Option<SnippetEntry> {
        if let Some(exact) = self
            .entries
            .iter()
            .find(|entry| entry.qualified_id == qualified_id)
        {
            return Some(exact.clone());
        }
        if qualified_id.contains('/') {
            return None;
        }
        let mut matched = None;
        for entry in &self.entries {
            if legacy_dot_matches(&entry.pack_id, &entry.spec.id, qualified_id) {
                if matched.is_some() {
                    return None;
                }
                matched = Some(entry.clone());
            }
        }
        matched
    }

    /// Returns summary list of all currently loaded snippet packs (sorted lexicographically by pack ID).
    #[must_use]
    pub fn summaries(&self) -> Vec<SnippetPackSummary> {
        self.packs
            .values()
            .map(|loaded| SnippetPackSummary {
                id: loaded.pack.id.clone(),
                name: loaded.pack.name.clone(),
                author: loaded.pack.author.clone(),
                description: loaded.pack.description.clone(),
                snippet_count: loaded.pack.snippets.len(),
                path: loaded.path.clone(),
                scopes: loaded.pack.collected_scopes(),
            })
            .collect()
    }

    /// Returns all diagnostics recorded by the most recent reload.
    #[must_use]
    pub fn diagnostics(&self) -> &[SnippetLoadDiagnostic] {
        &self.diagnostics
    }

    /// Returns a slice of all currently loaded snippet entries.
    #[must_use]
    pub fn all_entries(&self) -> &[SnippetEntry] {
        &self.entries
    }

    /// Validates a single snippet pack file without modifying the current registry state.
    pub fn validate_pack_file(path: &Path) -> Result<SnippetPack> {
        io::validate_pack_file(path)
    }

    /// Imports an external snippet pack: pre-validate, write atomically into `dest_dir`, clean up opposing-extension legacy files, then fully reload.
    pub fn import_pack_file(&mut self, src: &Path, dest_dir: &Path) -> Result<SnippetPackSummary> {
        let imported_id = io::import_pack_file(src, dest_dir)?;
        let report = self.reload_from_dir(dest_dir);
        if report.preserved_previous {
            bail!(
                "imported snippet pack '{imported_id}', but failed to reload '{}'",
                dest_dir.display()
            );
        }
        self.summaries()
            .into_iter()
            .find(|summary| summary.id == imported_id)
            .with_context(|| {
                format!("imported snippet pack '{imported_id}' was not present after reload")
            })
    }

    /// Exports the loaded snippet pack of the given ID as a formatted JSON string.
    pub fn export_pack_json(&self, pack_id: &str) -> Result<String> {
        let loaded = self
            .packs
            .get(pack_id)
            .with_context(|| format!("snippet pack '{pack_id}' is not loaded"))?;
        io::export_pack_json(&loaded.pack)
    }

    /// Safely deletes the file for the given `pack_id` at its loaded real `source_path`, then fully reloads.
    pub fn delete_pack(&mut self, pack_id: &str, dir: &Path) -> Result<bool> {
        let valid_id = validate_pack_id(pack_id)?;
        let Some(source_path) = self.packs.get(&valid_id).map(|loaded| loaded.path.clone()) else {
            return Ok(false);
        };
        let deleted = io::delete_loaded_pack_file(&valid_id, &source_path, dir)?;
        self.reload_from_dir(dir);
        Ok(deleted)
    }
}

fn legacy_dot_matches(pack_id: &str, spec_id: &str, query: &str) -> bool {
    let expected_len = pack_id.len() + 1 + spec_id.len();
    query.len() == expected_len
        && query.starts_with(pack_id)
        && query.as_bytes().get(pack_id.len()) == Some(&b'.')
        && query.ends_with(spec_id)
}

fn flatten_entries(packs: &BTreeMap<String, LoadedSnippetPack>) -> Vec<SnippetEntry> {
    let total = packs
        .values()
        .map(|loaded| loaded.pack.snippets.len())
        .sum();
    let mut entries = Vec::with_capacity(total);
    for loaded in packs.values() {
        for spec in &loaded.pack.snippets {
            let qualified_id = format!("{}/{}", loaded.pack.id, spec.id);
            entries.push(SnippetEntry {
                pack_id: loaded.pack.id.clone(),
                pack_name: loaded.pack.name.clone(),
                spec: Arc::new(spec.clone()),
                qualified_id,
            });
        }
    }
    entries
}
