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
    "gmark-updater",
    "gmark-document",
    "gmark-paged-document",
    "gmark-math-edit",
];
const TOOLING_CRATES: &[&str] = &["gmark-fuzz-support"];
const EXPORT_ALLOWED_WORKSPACE_DEPENDENCIES: &[&str] = &[
    "gmark-config",
    "gmark-markdown",
    "gmark-source-tools",
    "gmark-typst",
];
const UI_FORBIDDEN_DEPENDENCIES: &[&str] =
    &["gmark-export", "gmark-session", "gmark-paged-document"];
const MARKDOWN_PLUGIN_FORBIDDEN_DEPENDENCIES: &[&str] = &["gmark-export", "gmark-typst"];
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

/// 执行全仓 Cargo 依赖方向、五层架构门禁、根包模块边界与源码结构检查。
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

/// 校验显式注册的受审计 FFI 底层包 `gmark-file-platform`。
///
/// 仅允许依赖最小 OS 原语包（`windows-sys` / `rustix`），禁止反向依赖 UI/AccessKit/上层工作区包，
/// 且 `Cargo.toml` 必须显式声明 `unsafe_code = "deny"`（防止静默漂移为未受控 unsafe）。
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

/// 检查 `Cargo.toml` 是否在 `[lints.rust]` 区块下显式声明 `unsafe_code = "deny"`。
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

/// 校验全部 10 个纯域/引擎 crate 与测试工具 crate 不依赖 GPUI、AccessKit、窗口平台或上层应用壳。
///
/// 纯域 crate 与 `gmark-fuzz-support` 必须可在无窗口环境独立编译复用；同时禁止源码中直接引用平台进程或
/// UI 根路径。`gmark-markdown` 作为最底层文档模型，禁止依赖任何工作区内部包。
fn check_domain_dependencies(
    root: &Path,
    metadata: &WorkspaceMetadata,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    for (crate_name, label) in DOMAIN_CRATES
        .iter()
        .map(|name| (*name, "domain"))
        .chain(TOOLING_CRATES.iter().map(|name| (*name, "tooling")))
    {
        let Some(package) = metadata.package(crate_name) else {
            continue;
        };
        let manifest = source::relative(root, &package.manifest_path);
        for dependency in &package.dependencies {
            if let Some(category) = forbidden_platform_dependency(dependency) {
                violations.push(format!(
                    "{manifest}: {label} crate '{}' depends on forbidden {category} package '{dependency}'",
                    package.name
                ));
            }
            if dependency == "gmark" {
                violations.push(format!(
                    "{manifest}: {label} crate '{}' must not depend on main application package 'gmark'",
                    package.name
                ));
            } else if crate_name == "gmark-markdown" && metadata.is_workspace_package(dependency) {
                violations.push(format!(
                    "{manifest}: domain crate '{}' must not depend on internal workspace package '{dependency}'",
                    package.name
                ));
            } else if is_higher_layer_crate(dependency) {
                violations.push(format!(
                    "{manifest}: {label} crate '{}' must not depend on higher-layer package '{dependency}'",
                    package.name
                ));
            }
        }
        check_crate_source_paths(root, package, label, true, violations)?;
    }
    Ok(())
}

/// 校验 23-crate / 25-workspace-member 分层架构（含 `gmark-session` 与 `gmark-plugin-sdk`）的单向依赖门禁。
///
/// 门禁对当前工作区已存在的目标层 crate 强制锁死反向边：
/// - `gmark-session` 禁 GPUI/AccessKit/窗口平台及上层 UI/SDK/壳包，允许按需调用
///   `std::os::windows::process` / `std::process::Command` 以支持 `open_local_resource`/`reveal_local_resource`；
/// - `gmark-ui` 禁依赖 `gmark-export`、`gmark-session`、`gmark-paged-document`、`gmark-plugin-sdk`、
///   `gmark-workbench`、`gmark-plugin-*` 与 `gmark`；
/// - `gmark-plugin-sdk` 禁依赖 `gmark-workbench`、`gmark-plugin-*` 与 `gmark`；
/// - `gmark-workbench` 禁依赖 `gmark-plugin-*` 与 `gmark`（允许依赖 `gmark-plugin-sdk`）；
/// - `gmark-plugin-*` 禁依赖 `gmark` 与 `gmark-workbench`（生产依赖与源码均禁止），
///   插件间仅允许 `gmark-plugin-{markdown,structured,media,typst}` 复用统一源码编辑器核 `gmark-plugin-source`，
///   且 `gmark-plugin-markdown` 禁依赖 `gmark-export` 与 `gmark-typst`。
fn check_layered_crate_dependencies(
    root: &Path,
    metadata: &WorkspaceMetadata,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    check_ui_free_layer_crate(
        root,
        metadata,
        "gmark-session",
        "session",
        false,
        violations,
    )?;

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
                || (crate_name == "gmark-ui"
                    && UI_FORBIDDEN_DEPENDENCIES.contains(&dependency.as_str()))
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
            } else if package.name == "gmark-plugin-markdown"
                && MARKDOWN_PLUGIN_FORBIDDEN_DEPENDENCIES.contains(&dependency.as_str())
            {
                violations.push(format!(
                    "{manifest}: plugin crate '{}' must not depend on '{dependency}'",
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

/// 扫描插件生产 `src/` 目录，拦截任何 `gmark_workbench::` 反向源码引用。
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

/// 校验无 UI 依赖的文档会话层 crate（`gmark-session`）。
///
/// 禁止 GPUI/AccessKit/窗口平台及上层 UI/SDK/壳包；允许按需封装 OS 进程扩展
/// （如 `open_local_resource`/`reveal_local_resource`）。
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

/// 判定 crate 名称是否属于 Layer 4 文档插件（排除 Layer 3.5 的 `gmark-plugin-sdk`）。
fn is_plugin_crate(name: &str) -> bool {
    name.starts_with("gmark-plugin-") && name != "gmark-plugin-sdk"
}

/// 扫描 `crates/` 下的全部 `gmark-plugin-*` 文档插件包（排除 `gmark-plugin-sdk`）。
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
        "gmark-session" | "gmark-ui" | "gmark-plugin-sdk" | "gmark-workbench"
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
                "{}: gmark-export may depend only on allowed workspace crates (gmark-config, gmark-markdown, gmark-source-tools, gmark-typst), not '{dependency}'",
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

/// 扫描桌面根包 `src/`，禁止重新引入对具体插件视图实体的 `downcast::<...>` 耦合。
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
