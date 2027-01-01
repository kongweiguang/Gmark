// @author kongweiguang

//! Token-based source path scanning helpers for `xtask::architecture`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::source::{self, Token};

pub(super) const WINDOW_PLATFORM_PACKAGES: &[&str] = &[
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

pub(super) fn source_files_for_module(root: &Path, module: &str) -> Result<Vec<PathBuf>, String> {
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

pub(super) fn root_module_path(root: &Path, path: &Path) -> Option<Vec<String>> {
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

pub(super) fn references_root_module(
    tokens: &[Token],
    module_path: &[String],
    target: &str,
) -> bool {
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

/// Determine whether the dependency name belongs to those UI/platform packages that are prohibited from accessing pure domains/application layers or infrastructure components (the pure data structure package `gpui_sum_tree` is exempted).
pub(super) fn forbidden_platform_dependency(dependency: &str) -> Option<&'static str> {
    let is_gpui = matches!(
        dependency,
        "gpui"
            | "gpui-pre"
            | "gpui-macros"
            | "gpui_platform"
            | "gpui-kit"
            | "gpui_kit"
            | "gpui-component"
            | "gpui-base"
    ) || dependency.starts_with("gpui-kit-")
        || dependency.starts_with("gpui-component-")
        || (dependency.starts_with("gpui-pre-") && dependency != "gpui-pre-sum-tree")
        || (dependency.starts_with("gpui_") && dependency != "gpui_sum_tree");
    if is_gpui {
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

pub(super) fn forbidden_platform_source_path(
    tokens: &[Token],
    forbid_process_ext: bool,
) -> Option<String> {
    forbidden_source_path(tokens, forbid_process_ext, false)
}

/// Scan the source code of the underlying packages under audit FFI: UI/AccessKit/window processes are prohibited, but `windows_sys::` native calls are allowed.
pub(super) fn forbidden_ffi_source_path(tokens: &[Token]) -> Option<String> {
    forbidden_source_path(tokens, true, true)
}

fn forbidden_source_path(
    tokens: &[Token],
    forbid_process_ext: bool,
    allow_windows_sys: bool,
) -> Option<String> {
    if forbid_process_ext && contains_path(tokens, &["std", "os", "windows", "process"]) {
        return Some("std::os::windows::process".to_owned());
    }
    let prefixes = [
        "gpui",
        "gpui_pre",
        "gpui_platform",
        "gpui_pre_platform",
        "gpui_kit",
        "gpui_component",
        "gpui_base",
        "accesskit",
        "windows",
        "windows_sys",
    ];
    for dependency in prefixes
        .into_iter()
        .chain(WINDOW_PLATFORM_PACKAGES.iter().copied())
    {
        if allow_windows_sys && dependency == "windows_sys" {
            continue;
        }
        let source_name = dependency.replace('-', "_");
        if contains_root_path(tokens, source_name.as_str()) {
            return Some(source_name);
        }
    }
    None
}

pub(super) fn contains_root_path(tokens: &[Token], name: &str) -> bool {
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
