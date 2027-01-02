// @author kongweiguang

//! Workspace file-tree model, safe directory scanning, incremental updates, and filtered projection.
//!
//! Scanning runs on a background thread, always skipping `.git`, hidden entries (per options), and symlinks; the UI thread only consumes snapshots or
//! performs incremental tree updates.

mod scan;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub use super::paths::{
    canonicalize_parent_preserving_leaf, file_node_id, normalize_workspace_path, path_identity_eq,
    path_identity_is_within, path_is_within, paths_match, relative_display, stable_node_hash,
    strip_workspace_prefix, workspace_path_has_dot_hidden_component,
    workspace_path_is_git_metadata_dir, workspace_path_is_hidden,
};
pub(crate) use scan::{WorkspaceGitIgnoreMap, scan_workspace_with_gitignore};
pub use scan::{
    WorkspaceScanOptions, WorkspaceScanResult, scan_single_directory_children, scan_workspace,
    scan_workspace_root_preview,
};

/// Default maximum entry count per scan, preventing users from accidentally picking a giant directory and crippling the UI.
pub const WORKSPACE_SCAN_MAX_ENTRIES: usize = 20_000;
/// Default maximum directory recursion depth, preventing stack overflow or degradation on abnormally deep paths.
pub const WORKSPACE_SCAN_MAX_DEPTH: usize = 64;

/// Determines whether a single directory/file name is an always-excluded workspace metadata directory (`.git`).
///
/// Matched ASCII case-insensitively on Windows; shared by directory scanning and incremental insertion of newly created entries,
/// ensuring a created `.git` never briefly flashes into the file tree or gets written into the pinned empty-directory set.
#[must_use]
pub(crate) fn is_always_excluded_dir_name(name: &OsStr) -> bool {
    name.to_str().is_some_and(|text| {
        if cfg!(windows) {
            text.eq_ignore_ascii_case(".git")
        } else {
            text == ".git"
        }
    })
}

/// Determines whether a target path falls inside an always-excluded metadata directory (`.git`) relative to the workspace root.
///
/// Reused by the single-directory lazy-scan entry point that bypasses parent BFS filtering, preventing direct `read_dir`
/// on `.git` or its subdirectories from exposing metadata; matched ASCII case-insensitively on Windows, checking only components relative to the root.
#[must_use]
pub(crate) fn workspace_path_is_always_excluded(root: &Path, path: &Path) -> bool {
    strip_workspace_prefix(root, path).is_some_and(|relative| {
        relative
            .components()
            .any(|component| is_always_excluded_dir_name(component.as_os_str()))
    })
}

/// Tree node type: directory or regular file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceTreeKind {
    Directory(PathBuf),
    File(PathBuf),
}

/// Workspace file-tree node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTreeNode {
    pub id: String,
    pub label: String,
    pub kind: WorkspaceTreeKind,
    pub children: Vec<WorkspaceTreeNode>,
    /// True when matched by `.gitignore` rules or a descendant of an ignored directory.
    pub ignored: bool,
    /// True for files and eagerly scanned dirs; false for lazily deferred ignored directories.
    pub children_loaded: bool,
    /// For directories: whether it appears non-empty / expandable (chevron shown even before lazy load).
    pub has_children: bool,
}

impl WorkspaceTreeNode {
    /// Returns the disk path bound to this node.
    #[must_use]
    pub fn path(&self) -> &Path {
        match &self.kind {
            WorkspaceTreeKind::Directory(path) | WorkspaceTreeKind::File(path) => path.as_path(),
        }
    }

    /// Returns whether this node is a directory.
    #[must_use]
    pub fn is_directory(&self) -> bool {
        matches!(self.kind, WorkspaceTreeKind::Directory(_))
    }
}

/// A single directory segment in a compact folder chain (ordered shallow to deep).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactFolderSegment {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
}

/// Flattened visible file-tree row, shared by keyboard up/down navigation and list rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleTreeRow {
    pub id: String,
    pub label: String,
    pub kind: WorkspaceTreeKind,
    pub depth: usize,
    pub has_children: bool,
    pub expanded: bool,
    pub parent_id: Option<String>,
    /// True when matched by `.gitignore` rules or a descendant of an ignored directory.
    pub ignored: bool,
    /// True for files and eagerly scanned dirs; false for lazily deferred ignored directories.
    pub children_loaded: bool,
    /// Stays empty for non-compact rows to avoid extra heap allocation; after merging holds `>= 2` directory segments ordered shallow to deep.
    pub compact_segments: Vec<CompactFolderSegment>,
}

impl VisibleTreeRow {
    /// Returns the disk path bound to this row (compact rows return the deepest tail-node path).
    #[must_use]
    pub fn path(&self) -> &Path {
        match &self.kind {
            WorkspaceTreeKind::Directory(path) | WorkspaceTreeKind::File(path) => path.as_path(),
        }
    }

    /// Returns whether this row merges two or more single-child directory nodes.
    #[must_use]
    pub fn is_compact(&self) -> bool {
        self.compact_segments.len() > 1
    }

    /// Determines whether a target path hits this row itself or any intermediate directory segment in the compact chain.
    #[must_use]
    pub fn contains_path(&self, target: &Path) -> bool {
        path_identity_eq(self.path(), target)
            || self
                .compact_segments
                .iter()
                .any(|seg| path_identity_eq(&seg.path, target))
    }

    /// Determines whether a node ID hits this row itself or any intermediate directory segment in the compact chain.
    #[must_use]
    pub fn contains_id(&self, node_id: &str) -> bool {
        self.id == node_id || self.compact_segments.iter().any(|seg| seg.id == node_id)
    }
}

/// File-tree flattening projection options.
#[derive(Clone, Debug, Default)]
pub struct FlattenTreeOptions<'a> {
    /// Whether to merge single-child directory chains into compact single rows (the root node always stays independent to host the toolbar).
    pub compact_folders: bool,
    /// IDs of directories whose direct children were truncated; these directories may have omitted siblings and must not be merged downward.
    pub truncated_dir_ids: Option<&'a HashSet<String>>,
}

/// Observable state machine for background file-tree scanning.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceScanState {
    #[default]
    Idle,
    Scanning {
        generation: u64,
    },
    Ready {
        generation: u64,
    },
    Failed {
        generation: u64,
        error: String,
    },
}

/// Performs case-insensitive path/name filtering on the file tree, keeping only hit nodes and their ancestor directory chains.
#[must_use]
pub fn filter_workspace_tree(root: &WorkspaceTreeNode, query: &str) -> Option<WorkspaceTreeNode> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(root.clone());
    }
    let needle = trimmed.to_lowercase();
    filter_node(root, &needle, true)
}

/// Flattens the tree into visible rows according to the current expansion set (no compact folding), reused by existing callers and compatibility tests.
#[must_use]
pub fn flatten_visible_rows(
    nodes: &[WorkspaceTreeNode],
    expanded: &HashSet<String>,
    force_expand_all: bool,
) -> Vec<VisibleTreeRow> {
    flatten_visible_rows_with_options(
        nodes,
        expanded,
        force_expand_all,
        &FlattenTreeOptions::default(),
    )
}

/// Flattens the tree into visible rows according to the expansion set and optional compact-folding rules.
///
/// Compact folding only merges consecutive single-child directory chains that are loaded, untruncated, and share the same ignored flag, and always keeps the root node independent;
/// the row ID and `kind` point to the deepest tail node, keeping direct child rows' `parent_id` and keyboard navigation semantics stable and consistent.
#[must_use]
pub fn flatten_visible_rows_with_options(
    nodes: &[WorkspaceTreeNode],
    expanded: &HashSet<String>,
    force_expand_all: bool,
    options: &FlattenTreeOptions<'_>,
) -> Vec<VisibleTreeRow> {
    let mut out = Vec::new();
    collect_visible_rows(
        nodes,
        expanded,
        force_expand_all,
        options,
        0,
        None,
        &mut out,
    );
    out
}

/// Incrementally inserts a newly created file and its missing parent directory chain into the tree.
pub fn insert_workspace_file(root: &mut WorkspaceTreeNode, base: &Path, file: &Path) {
    let Some(parent) = file.parent() else {
        return;
    };
    let Some(relative_parent) = strip_workspace_prefix(base, parent) else {
        return;
    };
    let mut current = root;
    let mut dir_path = base.to_path_buf();
    for component in relative_parent.components() {
        dir_path.push(component.as_os_str());
        let idx = ensure_dir_child(current, &dir_path);
        current = &mut current.children[idx];
    }
    if !current
        .children
        .iter()
        .any(|node| matches!(&node.kind, WorkspaceTreeKind::File(p) if path_identity_eq(p, file)))
    {
        current.children.push(make_file_node(file));
    }
    current.has_children = true;
}

/// Incrementally inserts a directory node into the tree and returns the number of newly added directories.
pub fn insert_workspace_directory(
    root: &mut WorkspaceTreeNode,
    base: &Path,
    directory: &Path,
) -> usize {
    insert_workspace_directory_bounded(root, base, directory, usize::MAX).0
}

/// Inserts a directory chain within the remaining entry budget; when the budget runs out, keeps the already-inserted prefix and reports truncation.
fn insert_workspace_directory_bounded(
    root: &mut WorkspaceTreeNode,
    base: &Path,
    directory: &Path,
    limit: usize,
) -> (usize, bool) {
    let Some(relative) = strip_workspace_prefix(base, directory) else {
        return (0, false);
    };
    let mut current = root;
    let mut dir_path = base.to_path_buf();
    let mut added = 0usize;
    for component in relative.components() {
        dir_path.push(component.as_os_str());
        let existing = current.children.iter().position(
            |node| matches!(&node.kind, WorkspaceTreeKind::Directory(p) if path_identity_eq(p, &dir_path)),
        );
        let idx = match existing {
            Some(i) => i,
            None => {
                if added >= limit {
                    return (added, true);
                }
                added += 1;
                current.children.push(make_dir_node(&dir_path));
                current.has_children = true;
                current.children.len() - 1
            }
        };
        current = &mut current.children[idx];
    }
    (added, false)
}

/// Removes the target path node (directory or file) from the tree snapshot, clearing `has_children` when a loaded directory becomes empty.
pub fn remove_workspace_path(node: &mut WorkspaceTreeNode, target: &Path) -> bool {
    let mut removed = false;
    node.children.retain_mut(|child| {
        if path_identity_eq(child.path(), target) {
            removed = true;
            return false;
        }
        if child.is_directory() {
            removed |= remove_workspace_path(child, target);
        }
        true
    });
    if removed && node.is_directory() && node.children_loaded {
        node.has_children = !node.children.is_empty();
    }
    removed
}

/// Locates whether the target path is a directory (`Some(true)`) or file (`Some(false)`) in the tree snapshot, with zero disk IO.
#[must_use]
pub fn snapshot_path_is_directory(node: &WorkspaceTreeNode, target: &Path) -> Option<bool> {
    if path_identity_eq(node.path(), target) {
        return Some(node.is_directory());
    }
    node.children
        .iter()
        .find_map(|child| snapshot_path_is_directory(child, target))
}

/// Recursively sorts the file tree: directories first, then case-insensitively by name within the same kind.
pub fn sort_workspace_tree(node: &mut WorkspaceTreeNode) {
    node.children.sort_by(|left, right| {
        right
            .is_directory()
            .cmp(&left.is_directory())
            .then_with(|| left.label.to_lowercase().cmp(&right.label.to_lowercase()))
            .then_with(|| left.label.cmp(&right.label))
    });
    for child in &mut node.children {
        sort_workspace_tree(child);
    }
}

fn filter_node(node: &WorkspaceTreeNode, needle: &str, is_root: bool) -> Option<WorkspaceTreeNode> {
    let label_matches = !is_root && node.label.to_lowercase().contains(needle);
    if label_matches {
        return Some(node.clone());
    }
    if !node.is_directory() {
        return None;
    }
    let filtered_children: Vec<WorkspaceTreeNode> = node
        .children
        .iter()
        .filter_map(|child| filter_node(child, needle, false))
        .collect();
    if filtered_children.is_empty() && !is_root {
        return None;
    }
    Some(WorkspaceTreeNode {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind.clone(),
        children: filtered_children,
        ignored: node.ignored,
        children_loaded: node.children_loaded,
        has_children: node.has_children,
    })
}

/// Determines whether a directory qualifies for merging downward into its sole child directory.
///
/// Requires both parent and child to be loaded (avoiding accidentally swallowing the next level when expanding lazy directories), the parent must not be truncated (it may have omitted siblings),
/// and the `.gitignore` ignored flags must match (keeping the visual dimming boundary clear).
fn single_compactable_child<'a>(
    node: &'a WorkspaceTreeNode,
    truncated_dir_ids: Option<&HashSet<String>>,
) -> Option<&'a WorkspaceTreeNode> {
    if !node.is_directory() || !node.children_loaded {
        return None;
    }
    if truncated_dir_ids.is_some_and(|set| set.contains(&node.id)) {
        return None;
    }
    if node.children.len() != 1 {
        return None;
    }
    let only_child = &node.children[0];
    if only_child.is_directory() && only_child.children_loaded && only_child.ignored == node.ignored
    {
        Some(only_child)
    } else {
        None
    }
}

fn collect_visible_rows(
    nodes: &[WorkspaceTreeNode],
    expanded: &HashSet<String>,
    force_expand_all: bool,
    options: &FlattenTreeOptions<'_>,
    depth: usize,
    parent_id: Option<&str>,
    out: &mut Vec<VisibleTreeRow>,
) {
    for node in nodes {
        let mut tail = node;
        let mut compact_segments = Vec::new();
        // The root node hosts the five-button toolbar and is never allowed to merge with other directories.
        if options.compact_folders && depth > 0 && node.is_directory() {
            while let Some(next) = single_compactable_child(tail, options.truncated_dir_ids) {
                if compact_segments.is_empty() {
                    compact_segments.push(CompactFolderSegment {
                        id: tail.id.clone(),
                        label: tail.label.clone(),
                        path: tail.path().to_path_buf(),
                    });
                }
                compact_segments.push(CompactFolderSegment {
                    id: next.id.clone(),
                    label: next.label.clone(),
                    path: next.path().to_path_buf(),
                });
                tail = next;
            }
        }
        let label = if compact_segments.len() > 1 {
            compact_segments
                .iter()
                .map(|seg| seg.label.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        } else {
            tail.label.clone()
        };
        // Directories with deferred lazy children still show a chevron via `has_children`.
        // A compact chain requires every directory segment of the chain to be in the expansion set, preventing a collapsed ancestor from accidentally popping open due to merging/sibling deletion/option changes.
        let has_children = tail.has_children || !tail.children.is_empty();
        let is_expanded = has_children
            && (force_expand_all
                || if compact_segments.len() > 1 {
                    compact_segments
                        .iter()
                        .all(|seg| expanded.contains(&seg.id))
                } else {
                    expanded.contains(&tail.id)
                });
        out.push(VisibleTreeRow {
            id: tail.id.clone(),
            label,
            kind: tail.kind.clone(),
            depth,
            has_children,
            expanded: is_expanded,
            parent_id: parent_id.map(str::to_owned),
            ignored: tail.ignored,
            children_loaded: tail.children_loaded,
            compact_segments,
        });
        if is_expanded {
            collect_visible_rows(
                &tail.children,
                expanded,
                force_expand_all,
                options,
                depth + 1,
                Some(&tail.id),
                out,
            );
        }
    }
}

fn ensure_dir_child(parent: &mut WorkspaceTreeNode, dir_path: &Path) -> usize {
    if let Some(index) = parent.children.iter().position(
        |node| matches!(&node.kind, WorkspaceTreeKind::Directory(p) if path_identity_eq(p, dir_path)),
    ) {
        parent.has_children = true;
        return index;
    }
    parent.children.push(make_dir_node(dir_path));
    parent.has_children = true;
    parent.children.len() - 1
}

fn make_dir_node(path: &Path) -> WorkspaceTreeNode {
    WorkspaceTreeNode {
        id: file_node_id(path),
        label: path_label(path),
        kind: WorkspaceTreeKind::Directory(path.to_path_buf()),
        children: Vec::new(),
        ignored: false,
        children_loaded: true,
        has_children: false,
    }
}

fn make_file_node(path: &Path) -> WorkspaceTreeNode {
    WorkspaceTreeNode {
        id: file_node_id(path),
        label: path_label(path),
        kind: WorkspaceTreeKind::File(path.to_path_buf()),
        children: Vec::new(),
        ignored: false,
        children_loaded: true,
        has_children: false,
    }
}

fn path_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}
