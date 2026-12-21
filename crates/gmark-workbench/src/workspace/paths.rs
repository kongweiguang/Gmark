// @author kongweiguang

//! 工作区路径规范化、跨平台匹配、隐藏属性检测与稳定节点哈希工具。

use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result};

/// 剥离 Windows 扩展长路径前缀并尽力规范化；缺失路径仍解析最深的现存祖先，
/// 保证创建或删除前后的目录别名能够与工作区真实路径对齐。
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
    path_key(&a) == path_key(&b)
}

/// 判断 `path` 是否位于 `prefix` 目录下（含相等），用于重命名/移动/删除子树影响检测。
#[must_use]
pub fn path_is_within(path: &Path, prefix: &Path) -> bool {
    let a = normalize_workspace_path(path);
    let b = normalize_workspace_path(prefix);
    if cfg!(windows) {
        let a_parts: Vec<String> = a
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let b_parts: Vec<String> = b
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        b_parts.len() <= a_parts.len() && a_parts[..b_parts.len()] == b_parts[..]
    } else {
        a.starts_with(&b)
    }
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

/// 判断相对路径是否落入搜索永久排除的元数据目录（`.git` / `.worktrees`）。
#[must_use]
pub fn workspace_path_is_excluded_metadata_dir(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        relative
            .components()
            .any(|component| matches!(component.as_os_str().to_str(), Some(".git" | ".worktrees")))
    })
}

/// 判断相对路径是否落入 `.git` 元数据目录（现有树扫描语义保持不变）。
#[must_use]
pub fn workspace_path_is_git_metadata_dir(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        relative
            .components()
            .any(|component| component.as_os_str() == ".git")
    })
}

/// 判断相对路径是否包含以 `.` 开头的隐藏段。
#[must_use]
pub fn workspace_path_has_dot_hidden_component(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        relative.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with('.') && name != "." && name != "..")
        })
    })
}

/// 综合点号与平台隐藏属性判断路径是否隐藏。
#[must_use]
pub fn workspace_path_is_hidden(root: &Path, path: &Path) -> bool {
    if workspace_path_has_dot_hidden_component(root, path) {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if let Ok(relative) = path.strip_prefix(root) {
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
    }
    false
}

/// 返回相对于工作区根的正斜杠路径展示字符串。
#[must_use]
pub fn relative_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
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

fn path_key(path: &Path) -> String {
    let normalized = strip_windows_verbatim_prefix(path)
        .to_string_lossy()
        .replace('\\', "/");
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}
