// @author kongweiguang

//! Pure in-memory registry for validated export templates.
//!
//! Filesystem scanning and TOML/JSON parsing intentionally live in upper application layers
//! so `gmark-export` stays independent of `gmark-config` and UI crates.

use std::collections::BTreeMap;

use crate::templates::types::{
    ExportTemplateDiagnostic, ExportTemplatePack, ExportTemplateSummary, ResolvedExportTemplate,
};
use crate::templates::validate::validate_export_template;

#[derive(Clone, Debug)]
struct RegistryEntry {
    template: ResolvedExportTemplate,
    builtin: bool,
}

/// Deterministic in-memory registry storing validated [`ResolvedExportTemplate`] definitions
/// alongside validation diagnostics from rejected registrations.
#[derive(Clone, Debug, Default)]
pub struct ExportTemplateRegistry {
    entries: BTreeMap<String, RegistryEntry>,
    diagnostics: Vec<ExportTemplateDiagnostic>,
}

impl ExportTemplateRegistry {
    /// Creates an empty template registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates and registers a user-supplied [`ExportTemplatePack`].
    ///
    /// On failure, diagnostics are appended to [`Self::diagnostics`] and returned to the caller
    /// without mutating any existing valid entry sharing the same ID.
    pub fn register(
        &mut self,
        pack: &ExportTemplatePack,
    ) -> Result<ResolvedExportTemplate, Vec<ExportTemplateDiagnostic>> {
        self.register_inner(pack, false)
    }

    /// Validates and registers a built-in [`ExportTemplatePack`].
    pub fn register_builtin(
        &mut self,
        pack: &ExportTemplatePack,
    ) -> Result<ResolvedExportTemplate, Vec<ExportTemplateDiagnostic>> {
        self.register_inner(pack, true)
    }

    /// Inserts an already-validated [`ResolvedExportTemplate`].
    pub fn insert_resolved(&mut self, template: ResolvedExportTemplate, builtin: bool) {
        self.entries
            .insert(template.id.clone(), RegistryEntry { template, builtin });
    }

    /// Looks up a registered template by exact ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&ResolvedExportTemplate> {
        self.entries.get(id).map(|entry| &entry.template)
    }

    /// Removes a template by ID, returning `true` when an entry was present.
    pub fn remove(&mut self, id: &str) -> bool {
        self.entries.remove(id).is_some()
    }

    /// Returns lightweight summaries of all registered templates ordered by ID.
    #[must_use]
    pub fn summaries(&self) -> Vec<ExportTemplateSummary> {
        self.entries
            .values()
            .map(|entry| ExportTemplateSummary {
                id: entry.template.id.clone(),
                name: entry.template.name.clone(),
                author: entry.template.author.clone(),
                description: entry.template.description.clone(),
                target: entry.template.target,
                builtin: entry.builtin,
            })
            .collect()
    }

    /// Returns accumulated validation diagnostics from rejected template registrations.
    #[must_use]
    pub fn diagnostics(&self) -> &[ExportTemplateDiagnostic] {
        &self.diagnostics
    }

    /// Records an external loader diagnostic (e.g. TOML/JSON parse failure in `gmark-ui`).
    pub fn push_diagnostic(&mut self, diagnostic: ExportTemplateDiagnostic) {
        self.diagnostics.push(diagnostic);
    }

    /// Clears recorded diagnostics.
    pub fn clear_diagnostics(&mut self) {
        self.diagnostics.clear();
    }

    /// Returns the number of registered valid templates.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no valid templates are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn register_inner(
        &mut self,
        pack: &ExportTemplatePack,
        builtin: bool,
    ) -> Result<ResolvedExportTemplate, Vec<ExportTemplateDiagnostic>> {
        match validate_export_template(pack) {
            Ok(resolved) => {
                self.insert_resolved(resolved.clone(), builtin);
                Ok(resolved)
            }
            Err(errors) => {
                self.diagnostics.extend(errors.iter().cloned());
                Err(errors)
            }
        }
    }
}
