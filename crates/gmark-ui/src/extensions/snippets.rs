// @author kongweiguang

//! GPUI global adapter wrapping `gmark_config::SnippetRegistry`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_config::{
    SnippetEntry, SnippetLoadDiagnostic, SnippetPackSummary, SnippetRegistry, SnippetReloadReport,
    SnippetScope,
};
use gpui::Global;

/// Global GPUI manager for user-supplied declarative snippet packs.
#[derive(Clone, Debug, Default)]
pub struct SnippetManager {
    registry: SnippetRegistry,
    snippets_dir: Option<PathBuf>,
    reload_generation: u64,
}

impl Global for SnippetManager {}

impl SnippetManager {
    /// Creates an empty snippet manager with no bound directory.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a snippet manager bound to `dir` and loads packs immediately when provided.
    #[must_use]
    pub fn with_dir(dir: Option<PathBuf>) -> Self {
        let mut manager = Self::default();
        if let Some(path) = dir {
            let _ = manager.reload_from_dir(&path);
        }
        manager
    }

    /// Returns the currently bound snippets directory, if any.
    #[must_use]
    pub fn snippets_dir(&self) -> Option<&Path> {
        self.snippets_dir.as_deref()
    }

    /// Monotonic generation bumped whenever snippet packs, entries, or diagnostics change.
    #[must_use]
    pub fn reload_generation(&self) -> u64 {
        self.reload_generation
    }

    /// Reloads all snippet packs from `dir`, preserving previous valid packs on directory I/O errors.
    pub fn reload_from_dir(&mut self, dir: &Path) -> SnippetReloadReport {
        let prev_summaries = self.registry.summaries();
        let prev_entries = self.registry.all_entries().to_vec();
        let prev_diagnostics = self.registry.diagnostics().to_vec();

        self.snippets_dir = Some(dir.to_path_buf());
        let report = self.registry.reload_from_dir(dir);

        let changed = prev_diagnostics != report.diagnostics
            || (!report.preserved_previous
                && (prev_summaries != self.registry.summaries()
                    || prev_entries != self.registry.all_entries()));
        if changed {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }
        report
    }

    /// Reloads from the currently bound snippets directory, if configured.
    pub fn reload(&mut self) -> Option<SnippetReloadReport> {
        let dir = self.snippets_dir.clone()?;
        Some(self.reload_from_dir(&dir))
    }

    /// Validates, atomically imports, and reloads a snippet pack file into `dest_dir`.
    pub fn import_pack_file(&mut self, src: &Path, dest_dir: &Path) -> Result<SnippetPackSummary> {
        let summary = self.registry.import_pack_file(src, dest_dir)?;
        self.snippets_dir = Some(dest_dir.to_path_buf());
        self.reload_generation = self.reload_generation.wrapping_add(1);
        Ok(summary)
    }

    /// Exports a loaded snippet pack as pretty-printed JSON.
    pub fn export_pack_json(&self, pack_id: &str) -> Result<String> {
        self.registry.export_pack_json(pack_id)
    }

    /// Safely removes a snippet pack's `.json`/`.toml` files from `dir` and reloads.
    pub fn delete_pack(&mut self, pack_id: &str, dir: &Path) -> Result<bool> {
        let prev_summaries = self.registry.summaries();
        let prev_diagnostics = self.registry.diagnostics().to_vec();
        let deleted = self.registry.delete_pack(pack_id, dir)?;
        self.snippets_dir = Some(dir.to_path_buf());
        if deleted
            || prev_summaries != self.registry.summaries()
            || prev_diagnostics != self.registry.diagnostics()
        {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }
        Ok(deleted)
    }

    /// Returns all loaded snippet entries across every pack and scope without duplicating multi-scope entries.
    #[must_use]
    pub fn all_entries(&self) -> &[SnippetEntry] {
        self.registry.all_entries()
    }

    /// Returns snippet entries matching `scope` and optional source `language`.
    #[must_use]
    pub fn entries_for_scope(
        &self,
        scope: SnippetScope,
        language: Option<&str>,
    ) -> Vec<SnippetEntry> {
        self.registry.entries_for_scope(scope, language)
    }

    /// Looks up a single snippet entry by qualified ID (`<pack_id>/<snippet_id>`).
    #[must_use]
    pub fn get(&self, qualified_id: &str) -> Option<SnippetEntry> {
        self.registry.get(qualified_id)
    }

    /// Returns summaries of all loaded snippet packs ordered by pack ID.
    #[must_use]
    pub fn summaries(&self) -> Vec<SnippetPackSummary> {
        self.registry.summaries()
    }

    /// Returns diagnostics recorded during the most recent reload.
    #[must_use]
    pub fn diagnostics(&self) -> &[SnippetLoadDiagnostic] {
        self.registry.diagnostics()
    }

    /// Provides read-only access to the underlying domain registry.
    #[must_use]
    pub fn registry(&self) -> &SnippetRegistry {
        &self.registry
    }
}
