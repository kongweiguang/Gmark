// @author kongweiguang

//! Cargo dependency and source-module architecture boundaries.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

#[path = "architecture_scan.rs"]
mod scan;

use crate::metadata::{self, Package, WorkspaceMetadata};
use crate::quality;
use crate::source;

use scan::{
    contains_root_path, forbidden_ffi_source_path, forbidden_platform_dependency,
    forbidden_platform_source_path, references_root_module, root_module_path,
    source_files_for_module,
};

const DOMAIN_CRATES: &[&str] = &[
    "gmark-config",
    "gmark-i18n",
    "gmark-markdown",
    "gmark-source-tools",
    "gmark-typst",
    "gmark-export",
    "gmark-update-core",
    "gmark-document-core",
    "gmark-document",
    "gmark-document-runtime",
    "gmark-paged-document",
    "gmark-math-edit",
    "gmark-fuzz-support",
];
const EXPORT_ALLOWED_WORKSPACE_DEPENDENCIES: &[&str] = &[
    "gmark-config",
    "gmark-markdown",
    "gmark-source-tools",
    "gmark-typst",
];
const AUDITED_FFI_CRATE: &str = "gmark-file-platform";
const AUDITED_FFI_ALLOWED_DEPENDENCIES: &[&str] = &["windows-sys", "rustix"];

const RESTRICTED_ROOT_MODULES: &[&str] = &["net", "ui", "platform", "adapters"];
const RESTRICTED_MODULE_FORBIDDEN_TARGETS: &[&str] = &["app"];
const FORBIDDEN_ROOT_PLUGIN_VIEW_DOWNCASTS: &[&str] = &[
    "MarkdownView",
    "SourceSurfaceView",
    "StructuredSurfaceView",
    "SvgDocumentView",
    "SvgPreviewView",
    "ImagePreviewView",
    "PdfViewerView",
    "TypstDocumentView",
    "OpenFailureView",
    "SettingsView",
];

/// Execute the full warehouse Cargo dependency directions, five-layer architecture gate management, root package module boundary checks, and source code structure inspections.
pub(crate) fn check(root: &Path) -> Result<(), String> {
    let metadata = metadata::load(root)?;
    let mut violations = Vec::new();
    check_domain_dependencies(root, &metadata, &mut violations)?;
    check_audited_ffi_layer(root, &metadata, &mut violations)?;
    check_layered_crate_dependencies(root, &metadata, &mut violations)?;
    check_export_dependencies(root, &metadata, &mut violations);
    check_module_boundaries(root, &mut violations)?;
    check_root_forbids_plugin_view_downcasts(root, &mut violations)?;
    quality::check_source_structure(root, &mut violations)?;
    source::finish("architecture", violations)
}

/// Validate the explicitly registered audited FFI underlying package `gmark-file-platform`.
///
/// Only dependency on the minimum OS primitive packages (`windows-sys` / `rustix`) is allowed.
/// Reverse dependencies on UI/AccessKit/upper-level workspace packages are prohibited.
/// Additionally, `Cargo.toml` must be explicitly declared in relation to `unsafe_code = "deny"` (to
/// prevent silent drift from becoming uncontrolled and unsafe).
fn check_audited_ffi_layer(
    root: &Path,
    metadata: &WorkspaceMetadata,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    let Some(package) = metadata.package(AUDITED_FFI_CRATE) else {
        return Ok(());
    };
    let manifest = source::relative(root, &package.manifest_path);
    for dependency in &package.dependencies {
        if AUDITED_FFI_ALLOWED_DEPENDENCIES.contains(&dependency.as_str()) {
            continue;
        }
        if let Some(category) = forbidden_platform_dependency(dependency) {
            violations.push(format!(
                "{manifest}: audited FFI crate '{AUDITED_FFI_CRATE}' depends on forbidden {category} package '{dependency}'"
            ));
        } else if dependency == "gmark" || metadata.is_workspace_package(dependency) {
            violations.push(format!(
                "{manifest}: audited FFI crate '{AUDITED_FFI_CRATE}' must not depend on workspace package '{dependency}'"
            ));
        }
    }
    let manifest_text = source::read_text(&package.manifest_path)?;
    if !declares_unsafe_code_deny(&manifest_text) {
        violations.push(format!(
            "{manifest}: audited FFI crate '{AUDITED_FFI_CRATE}' must declare unsafe_code = \"deny\" under [lints.rust]"
        ));
    }
    let source_root = package
        .manifest_path
        .parent()
        .map(|directory| directory.join("src"))
        .ok_or_else(|| format!("package '{}' manifest has no parent", package.name))?;
    for path in source::walk_files(&source_root)? {
        if path.extension() != Some(OsStr::new("rs")) {
            continue;
        }
        let tokens = source::rust_tokens(&source::read_text(&path)?);
        if let Some(forbidden) = forbidden_ffi_source_path(&tokens) {
            violations.push(format!(
                "{}: audited FFI crate '{}' references forbidden UI/platform path '{forbidden}'",
                source::relative(root, &path),
                package.name
            ));
        }
    }
    Ok(())
}

/// Check whether `Cargo.toml` is explicitly declared under the `[lints.rust]` block, with `unsafe_code = "deny"` as the parameter.
fn declares_unsafe_code_deny(manifest_text: &str) -> bool {
    let mut in_lints_rust = false;
    for raw_line in manifest_text.lines() {
        let line = raw_line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_lints_rust = line == "[lints.rust]";
            continue;
        }
        if in_lints_rust
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "unsafe_code"
            && value.trim() == "\"deny\""
        {
            return true;
        }
    }
    false
}

/// The validate of all 14 pure-domain crates does not depend on GPUI, AccessKit, window platforms, or upper-layer application shells.
///
/// The pure domain crate must be able to be compiled and reused independently in a windowless environment. At the same time, direct references to platform processes or UI root paths in the source code are prohibited.
fn check_domain_dependencies(
    root: &Path,
    metadata: &WorkspaceMetadata,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    for crate_name in DOMAIN_CRATES {
        let Some(package) = metadata.package(crate_name) else {
            continue;
        };
        let manifest = source::relative(root, &package.manifest_path);
        for dependency in &package.dependencies {
            if let Some(category) = forbidden_platform_dependency(dependency) {
                violations.push(format!(
                    "{manifest}: domain crate '{}' depends on forbidden {category} package '{dependency}'",
                    package.name
                ));
            }
            if dependency == "gmark" {
                violations.push(format!(
                    "{manifest}: domain crate '{}' must not depend on main application package 'gmark'",
                    package.name
                ));
            } else if is_higher_layer_crate(dependency) {
                violations.push(format!(
                    "{manifest}: domain crate '{}' must not depend on higher-layer package '{dependency}'",
                    package.name
                ));
            }
        }
        check_crate_source_paths(root, package, "domain", true, violations)?;
    }
    Ok(())
}

/// Validate the one-way dependency of the five-layer architecture of the target (including L3.5 `gmark-plugin-sdk`) on the gate.
///
/// The gate forces the lock on the target layer that already exists in the current workspace:
/// - `gmark-application` and `gmark-infrastructure` prohibit access to GPUI/AccessKit, window platforms, as well as upper-level UI/SDK/package layers;
/// - `gmark-ui` cannot depend on `gmark-plugin-sdk`, `gmark-workbench`, `gmark-plugin-*`, and `gmark`.
/// - `gmark-plugin-sdk` cannot depend on `gmark-workbench`, `gmark-plugin-*`, and `gmark`.
/// - `gmark-workbench` cannot depend on `gmark-plugin-*` and `gmark` (However, it can depend on `gmark-plugin-sdk`).
/// - `gmark-plugin-*` is prohibited from depending on `gmark` and `gmark-workbench` (both
///   production dependencies and source code are prohibited). Only `gmark-plugin-markdown`,
///   `gmark-plugin-structured`, and `gmark-plugin-media` are allowed to reuse the same source code
///   editor core with `gmark-plugin-source`.
fn check_layered_crate_dependencies(
    root: &Path,
    metadata: &WorkspaceMetadata,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    for (crate_name, label, forbid_process) in [
        ("gmark-application", "application", true),
        ("gmark-infrastructure", "infrastructure", false),
    ] {
        check_ui_free_layer_crate(
            root,
            metadata,
            crate_name,
            label,
            forbid_process,
            violations,
        )?;
    }

    for (crate_name, label, forbid_workbench, forbid_sdk) in [
        ("gmark-ui", "UI", true, true),
        ("gmark-plugin-sdk", "plugin SDK", true, false),
        ("gmark-workbench", "workbench", false, false),
    ] {
        let Some(package) = metadata.package(crate_name) else {
            continue;
        };
        let manifest = source::relative(root, &package.manifest_path);
        for dependency in &package.dependencies {
            if dependency == "gmark"
                || is_plugin_crate(dependency)
                || (forbid_workbench && dependency == "gmark-workbench")
                || (forbid_sdk && dependency == "gmark-plugin-sdk")
                || (crate_name == "gmark-ui" && dependency == "gmark-export")
            {
                violations.push(format!(
                    "{manifest}: {label} crate '{crate_name}' must not depend on higher-layer package '{dependency}'"
                ));
            }
        }
    }

    for package in discover_plugin_packages(root, metadata)? {
        let manifest = source::relative(root, &package.manifest_path);
        for dependency in &package.normal_dependencies {
            if dependency == "gmark-workbench" {
                violations.push(format!(
                    "{manifest}: plugin crate '{}' must not depend on 'gmark-workbench' (depend on 'gmark-plugin-sdk' instead)",
                    package.name
                ));
            }
        }
        for dependency in &package.dependencies {
            if dependency == "gmark" {
                violations.push(format!(
                    "{manifest}: plugin crate '{}' must not depend on main application package 'gmark'",
                    package.name
                ));
            } else if is_plugin_crate(dependency)
                && !matches!(
                    (package.name.as_str(), dependency.as_str()),
                    ("gmark-plugin-markdown", "gmark-plugin-source")
                        | ("gmark-plugin-structured", "gmark-plugin-source")
                        | ("gmark-plugin-media", "gmark-plugin-source")
                        | ("gmark-plugin-typst", "gmark-plugin-source")
                )
            {
                violations.push(format!(
                    "{manifest}: plugin crate '{}' must not depend on sibling plugin '{dependency}' (only gmark-plugin-markdown / gmark-plugin-structured / gmark-plugin-media / gmark-plugin-typst -> gmark-plugin-source are allowed)",
                    package.name
                ));
            }
        }
        check_plugin_forbids_workbench_source(root, package, violations)?;
    }
    Ok(())
}

/// Scan the plugin to generate the `src/` directory, and intercept any `gmark_workbench::` reference to the reverse source code.
fn check_plugin_forbids_workbench_source(
    root: &Path,
    package: &Package,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    let source_root = package
        .manifest_path
        .parent()
        .map(|directory| directory.join("src"))
        .ok_or_else(|| format!("package '{}' manifest has no parent", package.name))?;
    for path in source::walk_files(&source_root)? {
        if path.extension() != Some(OsStr::new("rs")) {
            continue;
        }
        let tokens = source::rust_tokens(&source::read_text(&path)?);
        if contains_root_path(&tokens, "gmark_workbench") {
            violations.push(format!(
                "{}: plugin crate '{}' production source must not reference 'gmark_workbench'",
                source::relative(root, &path),
                package.name
            ));
        }
    }
    Ok(())
}

/// Validate middle-level crates that have no UI dependencies (`gmark-application` and `gmark-infrastructure`).
///
/// Both methods prohibit the use of GPUI/AccessKit/window platforms, as well as upper-level
/// UI/SDK/package frameworks. `gmark-infrastructure` allows for the encapsulation of OS-related
/// processes as needed (e.g., external formatters/updaters can be launched). However,
/// `gmark-application` retains the pure use cases and port definitions.
fn check_ui_free_layer_crate(
    root: &Path,
    metadata: &WorkspaceMetadata,
    crate_name: &str,
    layer_label: &str,
    forbid_process_ext: bool,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    let Some(package) = metadata.package(crate_name) else {
        return Ok(());
    };
    let manifest = source::relative(root, &package.manifest_path);
    for dependency in &package.dependencies {
        if let Some(category) = forbidden_platform_dependency(dependency) {
            violations.push(format!(
                "{manifest}: {layer_label} crate '{crate_name}' depends on forbidden {category} package '{dependency}'"
            ));
        }
        if dependency == "gmark"
            || matches!(
                dependency.as_str(),
                "gmark-ui" | "gmark-plugin-sdk" | "gmark-workbench"
            )
            || is_plugin_crate(dependency)
        {
            violations.push(format!(
                "{manifest}: {layer_label} crate '{crate_name}' must not depend on UI/shell package '{dependency}'"
            ));
        }
    }
    check_crate_source_paths(root, package, layer_label, forbid_process_ext, violations)
}

/// Determine whether the crate name belongs to a Layer 4 documentation plugin (excluding `gmark-plugin-sdk` in Layer 3.5).
fn is_plugin_crate(name: &str) -> bool {
    name.starts_with("gmark-plugin-") && name != "gmark-plugin-sdk"
}

/// Scanned all `gmark-plugin-*` document plugins under `crates/` (excluding `gmark-plugin-sdk`).
fn discover_plugin_packages<'a>(
    root: &Path,
    metadata: &'a WorkspaceMetadata,
) -> Result<Vec<&'a Package>, String> {
    let crates_root = root.join("crates");
    if !crates_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(&crates_root)
        .map_err(|error| format!("failed to read '{}': {error}", crates_root.display()))?
    {
        let entry = entry
            .map_err(|error| format!("failed to inspect '{}': {error}", crates_root.display()))?;
        let is_dir = entry
            .file_type()
            .map_err(|error| format!("failed to inspect '{}': {error}", entry.path().display()))?
            .is_dir();
        if is_dir
            && let Some(name) = entry.file_name().to_str()
            && is_plugin_crate(name)
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names
        .iter()
        .filter_map(|name| metadata.package(name))
        .collect())
}

/// Scan the source code of `src/` without the UI crate. Intercept any direct references to GPUI/AccessKit, window platforms, or process extension paths.
fn check_crate_source_paths(
    root: &Path,
    package: &Package,
    layer_label: &str,
    forbid_process_ext: bool,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    let source_root = package
        .manifest_path
        .parent()
        .map(|directory| directory.join("src"))
        .ok_or_else(|| format!("package '{}' manifest has no parent", package.name))?;
    for path in source::walk_files(&source_root)? {
        if path.extension() != Some(OsStr::new("rs")) {
            continue;
        }
        let tokens = source::rust_tokens(&source::read_text(&path)?);
        if let Some(forbidden) = forbidden_platform_source_path(&tokens, forbid_process_ext) {
            violations.push(format!(
                "{}: {layer_label} crate '{}' references forbidden UI/platform path '{forbidden}'",
                source::relative(root, &path),
                package.name
            ));
        }
    }
    Ok(())
}

fn is_higher_layer_crate(dependency: &str) -> bool {
    matches!(
        dependency,
        "gmark-application"
            | "gmark-infrastructure"
            | "gmark-ui"
            | "gmark-plugin-sdk"
            | "gmark-workbench"
    ) || is_plugin_crate(dependency)
}

fn check_export_dependencies(
    root: &Path,
    metadata: &WorkspaceMetadata,
    violations: &mut Vec<String>,
) {
    let Some(package) = metadata.package("gmark-export") else {
        return;
    };
    for dependency in &package.dependencies {
        if metadata.is_workspace_package(dependency)
            && !EXPORT_ALLOWED_WORKSPACE_DEPENDENCIES.contains(&dependency.as_str())
        {
            violations.push(format!(
                "{}: gmark-export may depend on workspace crate '{dependency}' only through gmark-markdown or gmark-source-tools",
                source::relative(root, &package.manifest_path)
            ));
        }
    }
}

fn check_module_boundaries(root: &Path, violations: &mut Vec<String>) -> Result<(), String> {
    for source_module in RESTRICTED_ROOT_MODULES {
        for path in source_files_for_module(root, source_module)? {
            let tokens = source::rust_tokens(&source::read_text(&path)?);
            let module_path = root_module_path(root, &path).unwrap_or_default();
            for target in RESTRICTED_MODULE_FORBIDDEN_TARGETS {
                if references_root_module(&tokens, &module_path, target) {
                    violations.push(format!(
                        "{}: layer '{source_module}' must not depend on root module '{target}'",
                        source::relative(root, &path),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The desktop root package `src/` has been scanned. Reintroducing dependencies on specific plugin entities `downcast::<...>` is now prohibited.
fn check_root_forbids_plugin_view_downcasts(
    root: &Path,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    let source_root = root.join("src");
    for path in source::walk_files(&source_root)? {
        if path.extension() != Some(OsStr::new("rs")) {
            continue;
        }
        let tokens = source::rust_tokens(&source::read_text(&path)?);
        let mut index = 0;
        while index < tokens.len() {
            let is_downcast = tokens[index].is("downcast") || tokens[index].is("downcast_ref");
            if is_downcast
                && tokens.get(index + 1).is_some_and(|t| t.is("::"))
                && tokens.get(index + 2).is_some_and(|t| t.is("<"))
            {
                let mut cursor = index + 3;
                let mut depth = 1usize;
                while let Some(token) = tokens.get(cursor) {
                    if token.is("<") {
                        depth += 1;
                    } else if token.is(">") {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else if let Some(forbidden) = FORBIDDEN_ROOT_PLUGIN_VIEW_DOWNCASTS
                        .iter()
                        .copied()
                        .find(|name| token.is(name))
                    {
                        violations.push(format!(
                            "{}: root crate must not downcast concrete plugin view '{forbidden}' (use PaneItemHandle contract instead)",
                            source::relative(root, &path)
                        ));
                        break;
                    }
                    cursor += 1;
                }
            }
            index += 1;
        }
    }
    Ok(())
}
