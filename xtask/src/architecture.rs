// @author kongweiguang

//! Cargo dependency and source-module architecture boundaries.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use crate::metadata::{self, Package, WorkspaceMetadata};
use crate::quality;
use crate::source::{self, Token};

const DOMAIN_CRATES: &[&str] = &[
    "gmark-config",
    "gmark-i18n",
    "gmark-markdown",
    "gmark-source-tools",
    "gmark-export",
    "gmark-update-core",
    "gmark-document-core",
    "gmark-document",
    "gmark-document-runtime",
    "gmark-paged-document",
    "gmark-recovery-codec",
    "gmark-math-edit",
    "gmark-json-graph",
    "gmark-fuzz-support",
];
const EXPORT_ALLOWED_WORKSPACE_DEPENDENCIES: &[&str] = &["gmark-markdown", "gmark-source-tools"];
const WINDOW_PLATFORM_PACKAGES: &[&str] = &[
    "cocoa",
    "core-foundation",
    "core-graphics",
    "objc",
    "objc2",
    "raw-window-handle",
    "wayland-client",
    "wayland-protocols",
    "winit",
    "x11rb",
];

struct ModuleBoundary {
    source: &'static str,
    forbidden_targets: &'static [&'static str],
}

const MODULE_BOUNDARIES: &[ModuleBoundary] = &[
    ModuleBoundary {
        source: "components",
        forbidden_targets: &["editor", "app"],
    },
    ModuleBoundary {
        source: "net",
        forbidden_targets: &["editor", "app"],
    },
    ModuleBoundary {
        source: "ui",
        forbidden_targets: &["editor", "app"],
    },
    ModuleBoundary {
        source: "platform",
        forbidden_targets: &["editor", "app"],
    },
    ModuleBoundary {
        source: "adapters",
        forbidden_targets: &["editor", "app"],
    },
    ModuleBoundary {
        source: "document_host",
        forbidden_targets: &["editor", "app"],
    },
];

/// 执行全仓 Cargo 依赖方向、五层架构门禁、根包模块边界与源码结构检查。
pub(crate) fn check(root: &Path) -> Result<(), String> {
    let metadata = metadata::load(root)?;
    let mut violations = Vec::new();
    check_domain_dependencies(root, &metadata, &mut violations)?;
    check_layered_crate_dependencies(root, &metadata, &mut violations)?;
    check_export_dependencies(root, &metadata, &mut violations);
    check_module_boundaries(root, &mut violations)?;
    quality::check_source_structure(root, &mut violations)?;
    source::finish("architecture", violations)
}

/// 校验全部 14 个纯域 crate 不依赖 GPUI、AccessKit、窗口平台或上层应用壳。
///
/// 纯域 crate 必须可在无窗口环境独立编译复用；同时禁止源码中直接引用平台进程或 UI 根路径。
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

/// 校验目标五层架构（application / infrastructure / ui / workbench / plugin-*）的单向依赖门禁。
///
/// 门禁按需对当前工作区已存在的目标层 crate 生效，便于分阶段迁移时提前锁死反向边：
/// - `gmark-application` 与 `gmark-infrastructure` 禁 GPUI/AccessKit/窗口平台及上层 UI/壳包；
/// - `gmark-ui` 禁依赖 `gmark-workbench`、`gmark-plugin-*` 与 `gmark`；
/// - `gmark-workbench` 禁依赖 `gmark-plugin-*` 与 `gmark`；
/// - `gmark-plugin-*` 禁依赖 `gmark`，插件间仅允许 `gmark-plugin-structured -> gmark-plugin-source`。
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

    for (crate_name, label, forbid_workbench) in [
        ("gmark-ui", "UI", true),
        ("gmark-workbench", "workbench", false),
    ] {
        let Some(package) = metadata.package(crate_name) else {
            continue;
        };
        let manifest = source::relative(root, &package.manifest_path);
        for dependency in &package.dependencies {
            if dependency == "gmark"
                || dependency.starts_with("gmark-plugin-")
                || (forbid_workbench && dependency == "gmark-workbench")
            {
                violations.push(format!(
                    "{manifest}: {label} crate '{crate_name}' must not depend on higher-layer package '{dependency}'"
                ));
            }
        }
    }

    for package in discover_plugin_packages(root, metadata)? {
        let manifest = source::relative(root, &package.manifest_path);
        for dependency in &package.dependencies {
            if dependency == "gmark" {
                violations.push(format!(
                    "{manifest}: plugin crate '{}' must not depend on main application package 'gmark'",
                    package.name
                ));
            } else if dependency.starts_with("gmark-plugin-")
                && !(package.name == "gmark-plugin-structured"
                    && dependency == "gmark-plugin-source")
            {
                violations.push(format!(
                    "{manifest}: plugin crate '{}' must not depend on sibling plugin '{dependency}' (only gmark-plugin-structured -> gmark-plugin-source is allowed)",
                    package.name
                ));
            }
        }
    }
    Ok(())
}

/// 校验无 UI 依赖的中层 crate（`gmark-application` 与 `gmark-infrastructure`）。
///
/// 两者均禁止 GPUI/AccessKit/窗口平台及上层 UI/壳包；`gmark-infrastructure` 允许按需封装
/// OS 进程扩展（如外部格式化器/更新器拉起），而 `gmark-application` 保持纯用例与端口定义。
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
            || matches!(dependency.as_str(), "gmark-ui" | "gmark-workbench")
            || dependency.starts_with("gmark-plugin-")
        {
            violations.push(format!(
                "{manifest}: {layer_label} crate '{crate_name}' must not depend on UI/shell package '{dependency}'"
            ));
        }
    }
    check_crate_source_paths(root, package, layer_label, forbid_process_ext, violations)
}

/// 扫描 `crates/` 下的全部 `gmark-plugin-*` 工作区包，无需额外硬编码插件列表。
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
            && name.starts_with("gmark-plugin-")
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

/// 扫描无 UI crate 的 `src/` 源码，拦截直接引入 GPUI/AccessKit/窗口平台或进程扩展路径。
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
        "gmark-application" | "gmark-infrastructure" | "gmark-ui" | "gmark-workbench"
    ) || dependency.starts_with("gmark-plugin-")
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
    for boundary in MODULE_BOUNDARIES {
        for path in source_files_for_module(root, boundary.source)? {
            let tokens = source::rust_tokens(&source::read_text(&path)?);
            let module_path = root_module_path(root, &path).unwrap_or_default();
            for target in boundary.forbidden_targets {
                if references_root_module(&tokens, &module_path, target) {
                    violations.push(format!(
                        "{}: layer '{}' must not depend on root module '{target}'",
                        source::relative(root, &path),
                        boundary.source
                    ));
                }
            }
        }
    }
    Ok(())
}

fn source_files_for_module(root: &Path, module: &str) -> Result<Vec<PathBuf>, String> {
    let source_root = root.join("src");
    let module_file = source_root.join(format!("{module}.rs"));
    let module_directory = source_root.join(module);
    let mut files = Vec::new();
    if module_file.is_file() {
        files.push(module_file);
    }
    for path in source::walk_files(&module_directory)? {
        if path.extension() == Some(OsStr::new("rs")) {
            files.push(path);
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn root_module_path(root: &Path, path: &Path) -> Option<Vec<String>> {
    let source_root = root.join("src");
    let relative = path.strip_prefix(source_root).ok()?;
    let mut components = relative
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let file_name = components.pop()?;
    let stem = file_name.strip_suffix(".rs")?;
    if !matches!(stem, "lib" | "main" | "mod") {
        components.push(stem.to_owned());
    }
    Some(components)
}

fn references_root_module(tokens: &[Token], module_path: &[String], target: &str) -> bool {
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].is("crate")
            && tokens.get(index + 1).is_some_and(|token| token.is("::"))
            && path_starts_with_target(tokens, index + 2, target)
        {
            return true;
        }
        if tokens[index].is("super") {
            let mut cursor = index;
            let mut levels = 0;
            while tokens.get(cursor).is_some_and(|token| token.is("super"))
                && tokens.get(cursor + 1).is_some_and(|token| token.is("::"))
            {
                levels += 1;
                cursor += 2;
            }
            if levels > 0
                && levels <= module_path.len()
                && module_path.len() == levels
                && path_starts_with_target(tokens, cursor, target)
            {
                return true;
            }
        }
        index += 1;
    }
    false
}

fn path_starts_with_target(tokens: &[Token], mut index: usize, target: &str) -> bool {
    if tokens.get(index).is_some_and(|token| token.is(target)) {
        return true;
    }
    if !tokens.get(index).is_some_and(|token| token.is("{")) {
        return false;
    }
    index += 1;
    let mut depth = 1;
    let mut expects_segment = true;
    while let Some(token) = tokens.get(index) {
        if token.is("{") {
            depth += 1;
            expects_segment = depth == 1;
        } else if token.is("}") {
            depth -= 1;
            if depth == 0 {
                return false;
            }
        } else if depth == 1 && token.is(",") {
            expects_segment = true;
        } else if depth == 1 && expects_segment {
            if token.is(target) {
                return true;
            }
            expects_segment = false;
        }
        index += 1;
    }
    false
}

fn forbidden_platform_dependency(dependency: &str) -> Option<&'static str> {
    if dependency == "gpui" {
        Some("GPUI")
    } else if dependency == "accesskit" || dependency.starts_with("accesskit_") {
        Some("AccessKit")
    } else if is_window_platform_package(dependency) {
        Some("window-platform")
    } else {
        None
    }
}

fn is_window_platform_package(dependency: &str) -> bool {
    WINDOW_PLATFORM_PACKAGES.contains(&dependency)
        || dependency == "windows"
        || dependency.starts_with("windows-")
}

fn forbidden_platform_source_path(tokens: &[Token], forbid_process_ext: bool) -> Option<String> {
    // Domain and application crates may use OS-specific filesystem extensions for
    // no-follow, reparse-point, permission, and atomic-I/O guarantees. Process
    // extensions remain forbidden there because they cross the pure-domain/side-effect
    // boundary, while `gmark-infrastructure` is permitted to wrap process launch.
    if forbid_process_ext && contains_path(tokens, &["std", "os", "windows", "process"]) {
        return Some("std::os::windows::process".to_owned());
    }
    for dependency in ["gpui", "accesskit"]
        .into_iter()
        .chain(WINDOW_PLATFORM_PACKAGES.iter().copied())
        .chain(["windows", "windows_sys"])
    {
        let source_name = dependency.replace('-', "_");
        if contains_root_path(tokens, source_name.as_str()) {
            return Some(source_name);
        }
    }
    None
}

fn contains_root_path(tokens: &[Token], name: &str) -> bool {
    tokens.iter().enumerate().any(|(index, token)| {
        token.is(name)
            && tokens.get(index + 1).is_some_and(|token| token.is("::"))
            && (index == 0
                || !tokens
                    .get(index.wrapping_sub(1))
                    .is_some_and(|token| token.is("::"))
                || index == 1)
    })
}

fn contains_path(tokens: &[Token], path: &[&str]) -> bool {
    tokens.iter().enumerate().any(|(index, token)| {
        token.is(path[0])
            && if path.len() == 1 {
                tokens.get(index + 1).is_some_and(|token| token.is("::"))
            } else {
                path.iter().enumerate().skip(1).all(|(part_index, part)| {
                    tokens
                        .get(index + part_index * 2 - 1)
                        .is_some_and(|token| token.is("::"))
                        && tokens
                            .get(index + part_index * 2)
                            .is_some_and(|token| token.is(part))
                })
            }
    })
}
