// @author kongweiguang

//! Workspace path canonicalization, cross-platform matching, hidden attribute detection, and stable node hash tools.

use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result};

/// Returns the standard path used for file system I/O operations. The `\\?\`/`\\?\UNC\` prefix, which is returned by Windows, is retained intact.
///
/// The caller must distinguish between the return value and `path_identity_key`: the former can be directly passed to `fs::*`, while the latter is only used for comparison purposes.
pub fn canonicalize_path_for_io(path: &Path) -> std::io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// Strip out the extended path prefixes of Windows and try to canonicalize them. For missing paths,
/// still resolve to the deepest existing ancestor. Ensure that the directory aliases before and
/// after creation or deletion are aligned with the actual paths in the workspace.
///
/// The return value is used for display and identity comparison purposes. For I/O operations that
/// require breaking through the limitations of the legacy MAX_PATH mechanism, it's important not to
/// remove any prefixes. Instead, use [`canonicalize_path_for_io`] instead.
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

/// Only canonicalize the parent directory and retain the last-level name. Ensure that no symbolic links at the last level are followed during deletion/checking.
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

/// Cross-platform path equality check: Comparison after canonicalization (case-insensitivity is ignored on Windows).
#[must_use]
pub fn paths_match(left: &Path, right: &Path) -> bool {
    let a = normalize_workspace_path(left);
    let b = normalize_workspace_path(right);
    path_identity_eq(&a, &b)
}

/// Determine whether `path` exists in the `prefix` directory (including equality checks). This is used to detect any impacts caused by renaming, moving, or deleting subtrees.
#[must_use]
pub fn path_is_within(path: &Path, prefix: &Path) -> bool {
    let a = normalize_workspace_path(path);
    let b = normalize_workspace_path(prefix);
    path_identity_is_within(&a, &b)
}

/// It depends on whether the metadata refers to symbolic links or NTFS junction points. This task is delegated to `gmark-file-platform` for handling.
#[must_use]
pub fn is_symlink_or_junction(meta: &fs::Metadata) -> bool {
    gmark_file_platform::is_symlink_or_junction(meta)
}

/// Generate the stable string ID for the workspace node.
#[must_use]
pub fn file_node_id(path: &Path) -> String {
    format!(
        "file:{}",
        strip_windows_verbatim_prefix(path).to_string_lossy()
    )
}

/// Stable hash value of the computing node ID, used for identifying elements in the GPUI list.
#[must_use]
pub fn stable_node_hash(id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// Strip the root prefix of the workspace by path components, without accessing the file system throughout the process.
///
/// In Windows, first remove the "verbatim" prefix and perform lexical cleaning. Then, compare each
/// segment in lowercase using Unicode. This approach handles mixed use of slashes and backslashes,
/// and avoids truncation of multi-byte characters when slicing UTF-8 paths. In non-Windows
/// environments, after lexical cleaning, continue to use the standard `strip_prefix` semantics that
/// is sensitive to case.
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

/// On Windows systems, the names of metadata directories are matched regardless of case sensitivity. On other platforms, exact matches are used instead.
fn metadata_name_matches(name: &str, target: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(target)
    } else {
        name == target
    }
}

/// Determine whether the relative path falls within the metadata directory that is permanently excluded from searches (`.git` / `.worktrees`).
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

/// Determine whether the relative path falls within the `.git` metadata directory. The semantics of current tree scanning remain unchanged.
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

/// Determine whether the relative path includes a hidden segment starting with `.`.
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

/// Only determine whether a single directory item is hidden (starting with a dot or containing `FILE_ATTRIBUTE_HIDDEN` in the Windows system).
///
/// When traversing directories from top to bottom, the ancestor directories have already been
/// filtered at a higher level. Reusing the `Metadata` from the intention cache can avoid triggering
/// the $O(\text{depth})$ times of the `symlink_metadata` system call for each file on Windows.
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

/// Determines whether a path is hidden based on the combination of point numbers and platform-specific hidden attributes.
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

/// Return the string displayed along with the path relative to the root of the workspace.
///
/// Reuse the component-level `strip_workspace_prefix` to accommodate the difference in case sensitivity between Windows drive letter sizes, without accessing the file system throughout the process.
#[must_use]
pub fn relative_display(root: &Path, path: &Path) -> String {
    strip_workspace_prefix(root, path)
        .unwrap_or_else(|| path.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
}

/// Remove the extended path prefixes of Windows (`\\?\` / `\\?\UNC\`).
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

/// Generate path identity keys that are used only for display purposes, equality checks, and determining whether a directory contains certain elements.
///
/// In Windows environments, it's necessary to remove the "verbatim" prefix, convert all slashes to
/// hyphens, and ignore case differences during the conversion process. These changes must not be
/// written back to the I/O paths. On non-Windows platforms, trailing slashes and case sensitivity
/// are retained, as they are valid characters for file names.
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

/// Only the path identity is used to determine equality. No file system I/O operations are performed, and the path used by the caller for I/O operations also remains unchanged.
#[must_use]
pub fn path_identity_eq(left: &Path, right: &Path) -> bool {
    path_identity_key(left) == path_identity_key(right)
}

/// Determine whether `path` is equal to `prefix` or lies beneath it, based on the full path segment. This helps prevent `Foo` from mistakenly matching `Foobar`.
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
