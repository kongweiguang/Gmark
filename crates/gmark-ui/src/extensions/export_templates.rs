// @author kongweiguang

//! GPUI global manager for user-supplied declarative export template packs.
//!
//! `gmark-export` stays serde-free, so this adapter owns bounded JSON/TOML
//! parsing, symlink/reparse rejection, duplicate-ID diagnostics, atomic import,
//! safe deletion, and snapshot-preserving directory reloads.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use gmark_config::{
    MAX_PACK_BYTES, PackKind, atomic_write_pack_file, has_allowed_pack_extension, validate_pack_id,
};
use gmark_export::{
    ExportTemplateDiagnostic, ExportTemplateDiagnosticSeverity, ExportTemplateRegistry,
    ExportTemplateSummary, ResolvedExportTemplate, validate_export_template,
};
use gpui::Global;
use serde::Deserialize;

#[derive(Deserialize)]
struct TemplateIdOnly {
    id: String,
}

#[path = "export_templates_schema.rs"]
mod schema;
use schema::ExportTemplatePackFile;

/// Result summary returned by [`ExportTemplateManager::reload_from_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportTemplateReloadReport {
    pub loaded_templates: usize,
    pub diagnostics: Vec<ExportTemplateDiagnostic>,
    /// `true` when a directory-level I/O or symlink error preserved the previous registry snapshot.
    pub preserved_previous: bool,
}

/// Global GPUI manager for validated declarative export templates.
#[derive(Clone, Debug, Default)]
pub struct ExportTemplateManager {
    registry: ExportTemplateRegistry,
    source_paths: BTreeMap<String, PathBuf>,
    file_diagnostics: Vec<ExportTemplateDiagnostic>,
    templates_dir: Option<PathBuf>,
    reload_generation: u64,
}

impl Global for ExportTemplateManager {}

impl ExportTemplateManager {
    /// Creates an empty export template manager.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a manager bound to `dir` and loads templates immediately when provided.
    #[must_use]
    pub fn with_dir(dir: Option<PathBuf>) -> Self {
        let mut manager = Self::default();
        if let Some(path) = dir {
            let _ = manager.reload_from_dir(&path);
        }
        manager
    }

    /// Returns the currently bound export-templates directory, if any.
    #[must_use]
    pub fn templates_dir(&self) -> Option<&Path> {
        self.templates_dir.as_deref()
    }

    /// Monotonic generation bumped whenever loaded templates or diagnostics change.
    #[must_use]
    pub fn reload_generation(&self) -> u64 {
        self.reload_generation
    }

    /// Reloads all `.json`/`.toml` export template packs from `dir`.
    ///
    /// Missing directories clear user templates cleanly. Non-`NotFound` directory I/O errors
    /// or symlink/reparse directories preserve the previously loaded valid snapshot and only
    /// update diagnostics.
    pub fn reload_from_dir(&mut self, dir: &Path) -> ExportTemplateReloadReport {
        let prev_summaries = self.registry.summaries();
        let prev_diagnostics = self.file_diagnostics.clone();
        self.templates_dir = Some(dir.to_path_buf());

        let outcome = scan_templates_dir(dir);
        if outcome.dir_error {
            self.file_diagnostics = outcome.diagnostics.clone();
            if prev_diagnostics != self.file_diagnostics {
                self.reload_generation = self.reload_generation.wrapping_add(1);
            }
            return ExportTemplateReloadReport {
                loaded_templates: self.registry.len(),
                diagnostics: self.file_diagnostics.clone(),
                preserved_previous: true,
            };
        }

        let next_summaries = outcome.registry.summaries();
        let content_changed = prev_summaries != next_summaries
            || summaries_resolved_changed(&self.registry, &outcome.registry);
        let diagnostics_changed = prev_diagnostics != outcome.diagnostics;
        self.registry = outcome.registry;
        self.source_paths = outcome.source_paths;
        self.file_diagnostics = outcome.diagnostics;
        if content_changed || diagnostics_changed {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }

        ExportTemplateReloadReport {
            loaded_templates: self.registry.len(),
            diagnostics: self.file_diagnostics.clone(),
            preserved_previous: false,
        }
    }

    /// Validates, atomically imports, and reloads a `.json`/`.toml` export template into `dest_dir`.
    pub fn import_pack_file(
        &mut self,
        src: &Path,
        dest_dir: &Path,
    ) -> Result<ExportTemplateSummary> {
        let ext = normalized_extension(src)?;
        let raw_pack = read_template_pack_file(src)?;
        let domain_pack = raw_pack.into_domain();
        let resolved = validate_export_template(&domain_pack).map_err(|diags| {
            let summary = diags
                .into_iter()
                .map(|diag| diag.message)
                .collect::<Vec<_>>()
                .join("; ");
            anyhow::anyhow!("invalid export template '{}': {summary}", src.display())
        })?;
        let file_dto = ExportTemplatePackFile::from_resolved(&resolved);
        let serialized = match ext {
            "json" => serde_json::to_string_pretty(&file_dto)
                .context("failed to serialize export template as JSON")?,
            "toml" => toml::to_string_pretty(&file_dto)
                .context("failed to serialize export template as TOML")?,
            _ => bail!("unsupported export template extension '{ext}'"),
        };
        if serialized.len() > MAX_PACK_BYTES {
            bail!(
                "normalized export template '{}' exceeds maximum size of {MAX_PACK_BYTES} bytes",
                resolved.id()
            );
        }

        ensure_safe_dir_or_missing(dest_dir)?;
        let dest_path = dest_dir.join(format!("{}.{ext}", resolved.id()));
        atomic_write_pack_file(&dest_path, serialized.as_bytes())?;

        let alt_ext = if ext == "json" { "toml" } else { "json" };
        let alt_path = dest_dir.join(format!("{}.{alt_ext}", resolved.id()));
        remove_sibling_if_matching_id(&alt_path, dest_dir, resolved.id())?;

        let report = self.reload_from_dir(dest_dir);
        if report.preserved_previous {
            bail!(
                "imported export template '{}', but failed to reload '{}'",
                resolved.id(),
                dest_dir.display()
            );
        }
        self.registry
            .summaries()
            .into_iter()
            .find(|summary| summary.id == resolved.id())
            .with_context(|| {
                format!(
                    "imported export template '{}' was not present after reload",
                    resolved.id()
                )
            })
    }

    /// Exports a loaded export template by ID as pretty-printed JSON.
    pub fn export_pack_json(&self, id: &str) -> Result<String> {
        let resolved = self
            .registry
            .get(id)
            .with_context(|| format!("export template '{id}' is not loaded"))?;
        let dto = ExportTemplatePackFile::from_resolved(resolved);
        serde_json::to_string_pretty(&dto).context("failed to export template as JSON")
    }

    /// Returns the exact loaded source path for a template ID, if loaded from disk.
    #[must_use]
    pub fn source_path(&self, id: &str) -> Option<&Path> {
        self.source_paths.get(id).map(PathBuf::as_path)
    }

    /// Safely deletes the exact loaded file for `id` after verifying directory containment
    /// and re-checking the file's declared `id`, then reloads.
    pub fn delete_pack(&mut self, id: &str, dir: &Path) -> Result<bool> {
        let valid_id = validate_pack_id(id)?;
        let Some(source_path) = self.source_paths.get(&valid_id).cloned() else {
            return Ok(false);
        };
        let removed = delete_loaded_template_file(&valid_id, &source_path, dir)?;
        let prev_gen = self.reload_generation;
        let _ = self.reload_from_dir(dir);
        if removed && self.reload_generation == prev_gen {
            self.reload_generation = self.reload_generation.wrapping_add(1);
        }
        Ok(removed)
    }

    /// Resolves an optional template ID into a validated [`ResolvedExportTemplate`].
    #[must_use]
    pub fn resolve(&self, id: Option<&str>) -> Option<ResolvedExportTemplate> {
        let id = id?.trim();
        if id.is_empty() {
            return None;
        }
        self.registry.get(id).cloned()
    }

    /// Returns summaries of all loaded templates ordered by ID.
    #[must_use]
    pub fn summaries(&self) -> Vec<ExportTemplateSummary> {
        self.registry.summaries()
    }

    /// Returns diagnostics recorded during the most recent reload.
    #[must_use]
    pub fn diagnostics(&self) -> &[ExportTemplateDiagnostic] {
        &self.file_diagnostics
    }

    /// Provides read-only access to the underlying domain registry.
    #[must_use]
    pub fn registry(&self) -> &ExportTemplateRegistry {
        &self.registry
    }
}

struct ScanOutcome {
    registry: ExportTemplateRegistry,
    source_paths: BTreeMap<String, PathBuf>,
    diagnostics: Vec<ExportTemplateDiagnostic>,
    dir_error: bool,
}

fn scan_templates_dir(dir: &Path) -> ScanOutcome {
    match fs::symlink_metadata(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return ScanOutcome {
                registry: ExportTemplateRegistry::new(),
                source_paths: BTreeMap::new(),
                diagnostics: Vec::new(),
                dir_error: false,
            };
        }
        Err(err) => {
            return ScanOutcome {
                registry: ExportTemplateRegistry::new(),
                source_paths: BTreeMap::new(),
                diagnostics: vec![file_diag(
                    None,
                    dir,
                    format!("failed to inspect directory: {err}"),
                )],
                dir_error: true,
            };
        }
        Ok(_) => {}
    }
    if let Err(err) = ensure_safe_dir_or_missing(dir) {
        return ScanOutcome {
            registry: ExportTemplateRegistry::new(),
            source_paths: BTreeMap::new(),
            diagnostics: vec![file_diag(None, dir, format!("{err:#}"))],
            dir_error: true,
        };
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return ScanOutcome {
                registry: ExportTemplateRegistry::new(),
                source_paths: BTreeMap::new(),
                diagnostics: Vec::new(),
                dir_error: false,
            };
        }
        Err(err) => {
            return ScanOutcome {
                registry: ExportTemplateRegistry::new(),
                source_paths: BTreeMap::new(),
                diagnostics: vec![file_diag(
                    None,
                    dir,
                    format!("failed to read directory: {err}"),
                )],
                dir_error: true,
            };
        }
    };

    let mut diagnostics = Vec::new();
    let mut candidates = Vec::new();
    for entry in entries {
        match entry {
            Ok(item) => {
                let path = item.path();
                if has_allowed_pack_extension(PackKind::ExportTemplate, &path) {
                    candidates.push(path);
                }
            }
            Err(err) => diagnostics.push(file_diag(
                None,
                dir,
                format!("failed to read directory entry: {err}"),
            )),
        }
    }
    candidates.sort();

    let mut registry = ExportTemplateRegistry::new();
    let mut seen_ids: BTreeMap<String, PathBuf> = BTreeMap::new();
    for path in candidates {
        let pack_file = match read_template_pack_file(&path) {
            Ok(pack) => pack,
            Err(err) => {
                diagnostics.push(file_diag(None, &path, format!("{err:#}")));
                continue;
            }
        };
        let domain_pack = pack_file.into_domain();
        if let Some(existing_path) = seen_ids.get(&domain_pack.id) {
            diagnostics.push(file_diag(
                Some(domain_pack.id.clone()),
                &path,
                format!(
                    "duplicate export template id '{}' (already loaded from '{}')",
                    domain_pack.id,
                    file_label(existing_path)
                ),
            ));
            continue;
        }
        match registry.register(&domain_pack) {
            Ok(resolved) => {
                seen_ids.insert(resolved.id().to_owned(), path);
            }
            Err(mut errors) => {
                let file_name = file_label(&path);
                for mut err in errors.drain(..) {
                    err.field = match err.field.take() {
                        Some(field) => Some(format!("{file_name}: {field}")),
                        None => Some(file_name.clone()),
                    };
                    diagnostics.push(err);
                }
            }
        }
    }

    ScanOutcome {
        registry,
        source_paths: seen_ids,
        diagnostics,
        dir_error: false,
    }
}

fn summaries_resolved_changed(
    previous: &ExportTemplateRegistry,
    next: &ExportTemplateRegistry,
) -> bool {
    previous
        .summaries()
        .iter()
        .any(|summary| previous.get(&summary.id) != next.get(&summary.id))
}

fn read_bounded_template_text(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path).context("failed to inspect export template")?;
    if is_symlink_or_reparse_point(&metadata) {
        bail!("export template must not be a symbolic link or reparse point");
    }
    if !metadata.is_file() {
        bail!("export template is not a regular file");
    }
    if metadata.len() > MAX_PACK_BYTES as u64 {
        bail!("export template exceeds maximum size of {MAX_PACK_BYTES} bytes");
    }
    let file = File::open(path).context("failed to open export template")?;
    let mut raw = Vec::with_capacity(metadata.len().min(MAX_PACK_BYTES as u64) as usize);
    file.take((MAX_PACK_BYTES as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .context("failed to read export template")?;
    if raw.len() > MAX_PACK_BYTES {
        bail!("export template exceeds maximum size of {MAX_PACK_BYTES} bytes");
    }
    String::from_utf8(raw).context("export template is not valid UTF-8")
}

fn read_template_pack_file(path: &Path) -> Result<ExportTemplatePackFile> {
    let ext = normalized_extension(path)?;
    let text = read_bounded_template_text(path)?;
    match ext {
        "json" => serde_json::from_str(&text).context("failed to parse JSON export template"),
        "toml" => toml::from_str(&text).context("failed to parse TOML export template"),
        _ => bail!("unsupported export template extension '{ext}'"),
    }
}

fn read_declared_template_id(path: &Path) -> Result<String> {
    let ext = normalized_extension(path)?;
    let text = read_bounded_template_text(path)?;
    let parsed: TemplateIdOnly = match ext {
        "json" => serde_json::from_str(&text).context("failed to parse JSON export template id")?,
        "toml" => toml::from_str(&text).context("failed to parse TOML export template id")?,
        _ => bail!("unsupported export template extension '{ext}'"),
    };
    Ok(parsed.id.trim().to_owned())
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn normalized_extension(path: &Path) -> Result<&'static str> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("json") => Ok("json"),
        Some("toml") => Ok("toml"),
        _ => bail!("unsupported export template extension (expected .json or .toml)"),
    }
}

fn file_diag(
    template_id: Option<String>,
    path: &Path,
    message: String,
) -> ExportTemplateDiagnostic {
    ExportTemplateDiagnostic {
        template_id,
        field: Some(file_label(path)),
        severity: ExportTemplateDiagnosticSeverity::Error,
        message,
    }
}

fn ensure_safe_dir_or_missing(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) => {
            if is_symlink_or_reparse_point(&metadata) {
                bail!("export templates directory must not be a symbolic link or reparse point");
            }
            if !metadata.is_dir() {
                bail!("export templates path is not a directory");
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).context("failed to inspect export templates directory"),
    }
}

fn verify_contained_regular_file(path: &Path, dir: &Path) -> Result<()> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        bail!("export template path must not contain '..'");
    }
    let metadata = fs::symlink_metadata(path).context("failed to inspect export template")?;
    if is_symlink_or_reparse_point(&metadata) {
        bail!("refusing to operate on symbolic link or reparse point export template");
    }
    if !metadata.is_file() {
        bail!("refusing to operate on non-file export template path");
    }
    let canon_dir =
        fs::canonicalize(dir).context("failed to canonicalize export templates directory")?;
    let canon_path = fs::canonicalize(path).context("failed to canonicalize export template")?;
    if canon_path.parent() != Some(canon_dir.as_path()) {
        bail!("export template path escapes export templates directory");
    }
    Ok(())
}

fn delete_loaded_template_file(id: &str, source_path: &Path, dir: &Path) -> Result<bool> {
    match fs::symlink_metadata(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).context("failed to inspect export templates directory"),
        Ok(_) => {}
    }
    ensure_safe_dir_or_missing(dir)?;
    match fs::symlink_metadata(source_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).context("failed to inspect export template"),
        Ok(_) => {}
    }
    verify_contained_regular_file(source_path, dir)?;
    let declared_id = read_declared_template_id(source_path)
        .context("failed to verify export template id before deletion")?;
    if declared_id != id {
        bail!(
            "refusing to delete export template '{}': file declares id '{declared_id}' instead of '{id}'",
            file_label(source_path)
        );
    }
    fs::remove_file(source_path).with_context(|| {
        format!(
            "failed to remove export template '{}'",
            file_label(source_path)
        )
    })?;
    Ok(true)
}

fn remove_sibling_if_matching_id(path: &Path, dir: &Path, expected_id: &str) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).context("failed to inspect sibling export template"),
    }
    verify_contained_regular_file(path, dir)?;
    match read_declared_template_id(path) {
        Ok(declared_id) if declared_id == expected_id => {
            fs::remove_file(path).with_context(|| {
                format!(
                    "failed to remove stale sibling export template '{}'",
                    file_label(path)
                )
            })?;
            Ok(true)
        }
        Ok(_) | Err(_) => Ok(false),
    }
}

#[cfg(windows)]
fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_type().is_symlink()
        || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}
