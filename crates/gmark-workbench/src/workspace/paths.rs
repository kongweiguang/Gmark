// @author kongweiguang

//! 工作区路径规范化、跨平台匹配、隐藏属性检测与稳定节点哈希工具。

use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result};

/// 返回用于文件系统 I/O 的规范路径，完整保留 Windows 返回的 `\\?\` / `\\?\UNC\` 前缀。
///
/// 调用方必须把返回值与 `path_identity_key` 区分：前者可直接交给 `fs::*`，后者只用于比较。
pub fn canonicalize_path_for_io(path: &Path) -> std::io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// 剥离 Windows 扩展长路径前缀并尽力规范化；缺失路径仍解析最深的现存祖先，
/// 保证创建或删除前后的目录别名能够与工作区真实路径对齐。
///
/// 返回值面向展示与身份比较；需要突破 legacy MAX_PATH 的 I/O 不应剥离前缀，
/// 而应使用 [`canonicalize_path_for_io`]。
#[must_use]
pub fn normalize_workspace_path(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path)
        .ok()
        .or_else(|| {
            path.ancestors().skip(1).find_map(|ancestor| {
                let suffix = path.strip_prefix(ancestor).ok()?;
                let base = if ancestor.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    ancestor
                };
                fs::canonicalize(base)
                    .ok()
                    .map(|resolved| clean_lexical_path(&resolved.join(suffix)))
            })
        })
        .unwrap_or_else(|| clean_lexical_path(path));
    strip_windows_verbatim_prefix(&resolved)
}

/// 仅规范化父目录并保留最后一级名称，确保删除/检查前绝不跟随末级符号链接。
pub fn canonicalize_parent_preserving_leaf(path: &Path) -> Result<PathBuf> {
    let Some(file_name) = path.file_name() else {
        let resolved = fs::canonicalize(path)
            .with_context(|| format!("failed to resolve path '{}'", path.display()))?;
        return Ok(strip_windows_verbatim_prefix(&resolved));
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical_parent = fs::canonicalize(parent)
        .with_context(|| format!("failed to resolve parent directory '{}'", parent.display()))?;
    Ok(strip_windows_verbatim_prefix(&canonical_parent).join(file_name))
}

/// 跨平台路径相等判断：规范化后比较（Windows 上忽略路径大小写差异）。
#[must_use]
pub fn paths_match(left: &Path, right: &Path) -> bool {
    let a = normalize_workspace_path(left);
    let b = normalize_workspace_path(right);
    path_identity_eq(&a, &b)
}

/// 判断 `path` 是否位于 `prefix` 目录下（含相等），用于重命名/移动/删除子树影响检测。
#[must_use]
pub fn path_is_within(path: &Path, prefix: &Path) -> bool {
    let a = normalize_workspace_path(path);
    let b = normalize_workspace_path(prefix);
    path_identity_is_within(&a, &b)
}

/// 返回元数据是否指向符号链接或 NTFS junction（名称代理重解析点）。
///
/// 在 Windows 11 上直接检查 `FILE_ATTRIBUTE_REPARSE_POINT`（`0x0400`）会误伤
/// OneDrive / iCloud Drive 的云占位文件（`IO_REPARSE_TAG_CLOUD_*`）。Rust 1.98 标准库的
/// `FileType::is_symlink()` 已精确覆盖符号链接与 junction，同时放行云文件。
#[must_use]
pub fn is_symlink_or_junction(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// 生成工作区节点的稳定字符串 ID。
#[must_use]
pub fn file_node_id(path: &Path) -> String {
    format!(
        "file:{}",
        strip_windows_verbatim_prefix(path).to_string_lossy()
    )
}

/// 计算节点 ID 的稳定哈希，供 GPUI 列表行元素标识复用。
#[must_use]
pub fn stable_node_hash(id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// 按路径组件剥离工作区根前缀，全程不访问文件系统。
///
/// Windows 下先剥离 verbatim 前缀并做词法清理，再逐段按 Unicode 小写折叠忽略大小写比较，
/// 既处理斜杠/反斜杠混用，也避免对 UTF-8 路径做字节切片时截断多字节字符；
/// 非 Windows 下在词法清理后沿用标准 `strip_prefix` 的大小写敏感语义。
#[must_use]
pub fn strip_workspace_prefix(root: &Path, path: &Path) -> Option<PathBuf> {
    let cleaned_root = clean_lexical_path(&strip_windows_verbatim_prefix(root));
    let cleaned_path = clean_lexical_path(&strip_windows_verbatim_prefix(path));
    #[cfg(windows)]
    {
        let root_components: Vec<_> = cleaned_root.components().collect();
        let path_components: Vec<_> = cleaned_path.components().collect();
        if root_components.len() > path_components.len() {
            return None;
        }
        let matches = root_components.iter().zip(path_components.iter()).all(
            |(root_component, path_component)| {
                root_component.as_os_str().to_string_lossy().to_lowercase()
                    == path_component.as_os_str().to_string_lossy().to_lowercase()
            },
        );
        if !matches {
            return None;
        }
        let mut relative = PathBuf::new();
        for component in &path_components[root_components.len()..] {
            relative.push(component.as_os_str());
        }
        Some(relative)
    }
    #[cfg(not(windows))]
    {
        cleaned_path
            .strip_prefix(&cleaned_root)
            .ok()
            .map(Path::to_path_buf)
    }
}

/// Windows 上元数据目录名按 ASCII 大小写不敏感匹配，其它平台保持精确匹配。
fn metadata_name_matches(name: &str, target: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(target)
    } else {
        name == target
    }
}

/// 判断相对路径是否落入搜索永久排除的元数据目录（`.git` / `.worktrees`）。
#[must_use]
pub fn workspace_path_is_excluded_metadata_dir(root: &Path, path: &Path) -> bool {
    strip_workspace_prefix(root, path).is_some_and(|relative| {
        relative.components().any(|component| {
            component.as_os_str().to_str().is_some_and(|name| {
                metadata_name_matches(name, ".git") || metadata_name_matches(name, ".worktrees")
            })
        })
    })
}

/// 判断相对路径是否落入 `.git` 元数据目录（现有树扫描语义保持不变）。
#[must_use]
pub fn workspace_path_is_git_metadata_dir(root: &Path, path: &Path) -> bool {
    strip_workspace_prefix(root, path).is_some_and(|relative| {
        relative.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| metadata_name_matches(name, ".git"))
        })
    })
}

/// 判断相对路径是否包含以 `.` 开头的隐藏段。
#[must_use]
pub fn workspace_path_has_dot_hidden_component(root: &Path, path: &Path) -> bool {
    strip_workspace_prefix(root, path).is_some_and(|relative| {
        relative.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with('.') && name != "." && name != "..")
        })
    })
}

/// 仅判断单个目录项自身是否隐藏（点号开头或 Windows `FILE_ATTRIBUTE_HIDDEN`）。
///
/// 自顶向下遍历目录时祖先目录已在上层过滤，直接复用意图缓存的 `Metadata` 可避免
/// Windows 上每个文件重复触发 $O(\text{depth})$ 次 `symlink_metadata` 系统调用。
#[must_use]
pub fn workspace_entry_is_hidden(path: &Path, metadata: Option<&fs::Metadata>) -> bool {
    let dot_hidden = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.') && name != "." && name != "..");
    #[cfg(windows)]
    {
        if dot_hidden {
            return true;
        }
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if let Some(meta) = metadata {
            return meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0;
        }
        fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        dot_hidden
    }
}

/// 综合点号与平台隐藏属性判断路径是否隐藏。
#[must_use]
pub fn workspace_path_is_hidden(root: &Path, path: &Path) -> bool {
    let dot_hidden = workspace_path_has_dot_hidden_component(root, path);
    #[cfg(windows)]
    {
        if dot_hidden {
            return true;
        }
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if let Some(relative) = strip_workspace_prefix(root, path) {
            let mut current = root.to_path_buf();
            for component in relative.components() {
                current.push(component.as_os_str());
                if fs::symlink_metadata(&current)
                    .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
                {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        dot_hidden
    }
}

/// 返回相对于工作区根的正斜杠路径展示字符串。
///
/// 复用组件级 `strip_workspace_prefix` 以兼容 Windows 盘符大小写差异，全程不访问文件系统。
#[must_use]
pub fn relative_display(root: &Path, path: &Path) -> String {
    strip_workspace_prefix(root, path)
        .unwrap_or_else(|| path.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
}

/// 剥离 Windows 扩展长路径前缀（`\\?\` / `\\?\UNC\`）。
#[must_use]
pub(super) fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

fn clean_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 生成仅用于展示、相等判断和目录包含判断的路径身份键。
///
/// Windows 下剥离 verbatim 前缀、统一斜杠并忽略大小写；这些转换绝不能回写到 I/O 路径。
/// 非 Windows 平台保留反斜杠及大小写，因为它们都是合法文件名字符。
#[must_use]
pub fn path_identity_key(path: &Path) -> String {
    let normalized = clean_lexical_path(&strip_windows_verbatim_prefix(path));
    let normalized = normalized.to_string_lossy();
    #[cfg(windows)]
    let normalized = normalized.replace('\\', "/").to_lowercase();
    #[cfg(not(windows))]
    let normalized = normalized.into_owned();
    normalized
}

/// 仅按路径身份键判断相等，不执行文件系统 I/O，也不修改调用方用于 I/O 的路径。
#[must_use]
pub fn path_identity_eq(left: &Path, right: &Path) -> bool {
    path_identity_key(left) == path_identity_key(right)
}

/// 按完整路径段判断 `path` 是否与 `prefix` 相同或位于其下，避免 `Foo` 误匹配 `Foobar`。
#[must_use]
pub fn path_identity_is_within(path: &Path, prefix: &Path) -> bool {
    let path_key = path_identity_key(path);
    let prefix_key = path_identity_key(prefix);
    if prefix_key.is_empty() {
        return path_key.is_empty();
    }
    if path_key == prefix_key {
        return true;
    }
    if !path_key.starts_with(&prefix_key) {
        return false;
    }
    prefix_key.ends_with('/') || path_key[prefix_key.len()..].starts_with('/')
}

#[cfg(test)]
#[path = "../../tests/unit/workspace_paths.rs"]
mod tests;
