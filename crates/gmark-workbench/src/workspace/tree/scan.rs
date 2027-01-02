// @author kongweiguang

//! Bounded breadth-first workspace directory scanning with nested `.gitignore` support
//! and single-level lazy loading.
//!
//! Design invariants:
//! - `.gitignore`-matched entries stay visible in the tree (`ignored: true`) instead of hidden;
//!   ignored directories are lazily deferred unless explicitly in `expanded_paths`.
//! - `scan_workspace` traverses breadth-first (level-order) so shallow levels and top-level
//!   siblings are NEVER starved by a single massive subdirectory.
//! - Any directory that cannot be eagerly expanded within `max_entries` or `max_depth` is left
//!   as a lazily expandable node (`children_loaded = false`, `has_children = true`) instead of
//!   an unexpandable dead end.
//! - `scan_single_directory_children` loads strictly one level of direct children so expanding
//!   any lazy directory (ignored or budget/depth-deferred) stays O(direct children).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};

use super::super::gitignore::GitIgnoreStack;
use super::super::paths::{
    is_symlink_or_junction, path_identity_eq, path_identity_is_within, path_identity_key,
    strip_windows_verbatim_prefix, workspace_entry_is_hidden,
};
use super::{
    WORKSPACE_SCAN_MAX_DEPTH, WORKSPACE_SCAN_MAX_ENTRIES, WorkspaceTreeNode,
    insert_workspace_directory_bounded, is_always_excluded_dir_name, make_dir_node, make_file_node,
    path_is_within, path_label, relative_display, sort_workspace_tree,
    workspace_path_is_always_excluded, workspace_path_is_git_metadata_dir,
    workspace_path_is_hidden,
};

/// Upper bound on entries inspected when peeking whether a deferred directory has any visible
/// child. Large enough to skip dozens of leading dotfiles on alphabetical filesystems (NTFS)
/// while keeping peek latency strictly bounded.
const DIR_VISIBLE_CHILD_PEEK_LIMIT: usize = 512;

/// File-tree scan configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScanOptions {
    pub show_hidden_files: bool,
    /// Whether `.gitignore`-matched files are excluded from the `all_files` search index.
    /// Tree presentation always shows ignored entries dimmed; this flag only controls
    /// search/index semantics and is explicit so the tree never advertises a dead toggle.
    pub exclude_gitignored_from_file_index: bool,
    pub max_entries: usize,
    pub max_depth: usize,
    pub pinned_empty_directories: Vec<PathBuf>,
    /// Currently expanded directory paths; ignored dirs in this set are eagerly scanned.
    pub expanded_paths: HashSet<PathBuf>,
}

impl Default for WorkspaceScanOptions {
    /// Creates bounded defaults with dot-prefixed hidden files/folders included
    /// (`.git` metadata remains excluded) and `.gitignore` evaluation enabled.
    fn default() -> Self {
        Self {
            show_hidden_files: true,
            exclude_gitignored_from_file_index: true,
            max_entries: WORKSPACE_SCAN_MAX_ENTRIES,
            max_depth: WORKSPACE_SCAN_MAX_DEPTH,
            pinned_empty_directories: Vec::new(),
            expanded_paths: HashSet::new(),
        }
    }
}

/// Result snapshot of one complete background scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScanResult {
    pub root: PathBuf,
    pub tree: WorkspaceTreeNode,
    pub all_files: Vec<PathBuf>,
    /// True when a limit or read failure prevented a complete snapshot.
    pub truncated: bool,
    /// Records only directories whose own direct children were actually truncated or failed to read;
    /// unlike `truncated` (which also covers snapshot/index impact from depth, entry, or inspection budgets),
    /// directories deferred purely for lazy expansion are not listed here.
    pub truncated_dirs: Vec<PathBuf>,
}

/// Safely scans the workspace directory tree in the background; uses breadth-first (level-order) traversal and degrades seamlessly to lazy directories at budget/depth boundaries.
///
/// `.gitignore`-matched entries appear in the tree with `ignored: true`; ignored directories defer recursion lazily by default,
/// scanning children immediately only when their path is already in `expanded_paths`.
/// Cancellation and root read failure still return errors; `NotFound` caused by concurrent deletion during a single traversal is silently skipped,
/// while real permission/IO failures or size limits mark truncation but never let the tree degrade to empty or an unexpandable dead end.
pub fn scan_workspace(
    path: &Path,
    options: &WorkspaceScanOptions,
    cancelled: &AtomicBool,
) -> Result<WorkspaceScanResult> {
    scan_workspace_with_gitignore(path, options, cancelled).map(|(result, _)| result)
}

/// Map from normalized directory identity key to the compiled `.gitignore` stack active at that directory (root plus any subdirectories with `.gitignore`).
pub(crate) type WorkspaceGitIgnoreMap = HashMap<String, Arc<GitIgnoreStack>>;

/// Scans ONLY the direct children of the workspace root with a single `read_dir` syscall so the sidebar can paint immediately on folder open.
///
/// Child directories are left as lazily expandable (`children_loaded = false`, `has_children = true`) with zero per-subdirectory peeks,
/// while still evaluating the root `.gitignore` stack (which is returned for the workspace watcher).
pub fn scan_workspace_root_preview(
    path: &Path,
    options: &WorkspaceScanOptions,
    cancelled: &AtomicBool,
) -> Result<(WorkspaceScanResult, WorkspaceGitIgnoreMap)> {
    if cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    let canonical_root = fs::canonicalize(path)
        .with_context(|| format!("failed to resolve workspace root '{}'", path.display()))?;
    let root_path = strip_windows_verbatim_prefix(&canonical_root);
    if !root_path.is_dir() {
        bail!(
            "workspace root is not a directory: '{}'",
            root_path.display()
        );
    }

    let mut gitignore = GitIgnoreStack::new_canonical(root_path.clone());
    gitignore.push_dir(&root_path);
    let mut gitignores = WorkspaceGitIgnoreMap::new();
    gitignores.insert(path_identity_key(&root_path), Arc::new(gitignore.clone()));
    let max_inspected = options.max_entries.saturating_mul(8).max(16_384);
    let mut inspected_entries = 0usize;
    let mut dir_ctx = DirScanCtx {
        show_hidden_files: options.show_hidden_files,
        cancelled,
        inspected_entries: &mut inspected_entries,
        max_inspected,
    };

    if options.max_depth == 0 {
        fs::read_dir(&root_path)
            .with_context(|| format!("failed to read workspace root '{}'", root_path.display()))?;
        let has_visible = dir_has_visible_child(&mut dir_ctx, &root_path)?;
        let mut root_node = make_dir_node(&root_path);
        root_node.children_loaded = !has_visible;
        root_node.has_children = has_visible;
        return Ok((
            WorkspaceScanResult {
                root: root_path,
                tree: root_node,
                all_files: Vec::new(),
                truncated: has_visible,
                truncated_dirs: Vec::new(),
            },
            gitignores,
        ));
    }

    let batch = match read_direct_entries(
        &mut dir_ctx,
        &root_path,
        true,
        "workspace root",
        false,
        options.max_entries,
        &gitignore,
    )? {
        DirectReadOutcome::Loaded(batch) => batch,
        DirectReadOutcome::SkippedNotFound => {
            bail!("workspace root no longer exists: '{}'", root_path.display());
        }
        DirectReadOutcome::Unreadable => {
            bail!("failed to read workspace root '{}'", root_path.display());
        }
    };

    let mut entries = batch.entries;
    sort_scan_entries(&mut entries);
    let truncated = batch.limit_exceeded || batch.had_io_error;
    let mut truncated_dirs = Vec::new();
    if truncated {
        push_unique_dir(&mut truncated_dirs, &root_path);
    }

    let mut root_node = make_dir_node(&root_path);
    root_node.children.reserve(entries.len());
    let mut all_files = Vec::new();
    for entry in entries {
        if entry.is_dir {
            let mut child = make_dir_node(&entry.path);
            child.ignored = entry.ignored;
            // Optimistically mark expandable with zero extra `read_dir` syscalls; Stage 2 fills exact state.
            child.children_loaded = false;
            child.has_children = true;
            root_node.children.push(child);
        } else if entry.is_file {
            let mut child = make_file_node(&entry.path);
            child.ignored = entry.ignored;
            if !entry.ignored || !options.exclude_gitignored_from_file_index {
                all_files.push(entry.path);
            }
            root_node.children.push(child);
        }
    }
    root_node.children_loaded = true;
    root_node.has_children = !root_node.children.is_empty();
    sort_all_files(&root_path, &mut all_files);

    Ok((
        WorkspaceScanResult {
            root: root_path,
            tree: root_node,
            all_files,
            truncated,
            truncated_dirs,
        },
        gitignores,
    ))
}

/// Runs the bounded breadth-first workspace scan and also returns compiled root + nested `.gitignore` stacks for watcher filtering.
pub(crate) fn scan_workspace_with_gitignore(
    path: &Path,
    options: &WorkspaceScanOptions,
    cancelled: &AtomicBool,
) -> Result<(WorkspaceScanResult, WorkspaceGitIgnoreMap)> {
    if cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    let canonical_root = fs::canonicalize(path)
        .with_context(|| format!("failed to resolve workspace root '{}'", path.display()))?;
    let root_path = strip_windows_verbatim_prefix(&canonical_root);
    if !root_path.is_dir() {
        bail!(
            "workspace root is not a directory: '{}'",
            root_path.display()
        );
    }
    if options.max_entries == 0 || options.max_depth == 0 {
        // Verifies the root directory is readable before applying zero limits, avoiding misreporting a permissionless root as empty.
        fs::read_dir(&root_path)
            .with_context(|| format!("failed to read workspace root '{}'", root_path.display()))?;
    }

    let mut root_node = make_dir_node(&root_path);
    let mut entry_count = 0usize;
    let mut all_files = Vec::new();
    let mut truncated = false;
    let mut truncated_dirs: Vec<PathBuf> = Vec::new();
    let mut gitignores = WorkspaceGitIgnoreMap::new();
    let expanded_keys: HashSet<String> = options
        .expanded_paths
        .iter()
        .map(|p| path_identity_key(p))
        .collect();
    let max_inspected = options.max_entries.saturating_mul(8).max(16_384);
    let mut inspected_entries = 0usize;

    let mut queue = VecDeque::new();
    queue.push_back(BfsDirTask {
        node_path: Vec::new(),
        dir_path: root_path.clone(),
        depth: 0,
        parent_ignored: false,
        gitignore: GitIgnoreStack::new_canonical(root_path.clone()),
    });

    while let Some(task) = queue.pop_front() {
        if cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        if inspected_entries >= max_inspected {
            truncated = true;
            if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                node.children_loaded = false;
                node.has_children = true;
            }
            for pending in queue.drain(..) {
                if let Some(node) = node_at_path_mut(&mut root_node, &pending.node_path) {
                    node.children_loaded = false;
                    node.has_children = true;
                }
            }
            break;
        }

        // Depth boundary: defer non-empty directories so the user can still expand them lazily.
        let mut dir_ctx = DirScanCtx {
            show_hidden_files: options.show_hidden_files,
            cancelled,
            inspected_entries: &mut inspected_entries,
            max_inspected,
        };
        if task.depth >= options.max_depth {
            let has_visible = dir_has_visible_child(&mut dir_ctx, &task.dir_path)?;
            if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                node.children_loaded = !has_visible;
                node.has_children = has_visible;
            }
            if has_visible {
                truncated = true;
            }
            continue;
        }

        let remaining = options.max_entries.saturating_sub(entry_count);
        // Budget already exhausted before reading this directory: defer queued subdirs immediately without peek storms.
        if remaining == 0 {
            if task.depth == 0 {
                let has_visible = dir_has_visible_child(&mut dir_ctx, &task.dir_path)?;
                if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                    node.children_loaded = true;
                    node.has_children = false;
                }
                if has_visible {
                    truncated = true;
                    push_unique_dir(&mut truncated_dirs, &root_path);
                }
                continue;
            }
            truncated = true;
            if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                node.children_loaded = false;
                node.has_children = true;
            }
            for pending in queue.drain(..) {
                if let Some(node) = node_at_path_mut(&mut root_node, &pending.node_path) {
                    node.children_loaded = false;
                    node.has_children = true;
                }
            }
            break;
        }

        let mut gitignore = task.gitignore;
        let pushed_gitignore = gitignore.push_dir(&task.dir_path);
        if task.depth == 0 || pushed_gitignore {
            gitignores.insert(
                path_identity_key(&task.dir_path),
                Arc::new(gitignore.clone()),
            );
        }

        let batch = match read_direct_entries(
            &mut dir_ctx,
            &task.dir_path,
            task.depth == 0,
            "workspace root",
            task.parent_ignored,
            remaining,
            &gitignore,
        )? {
            DirectReadOutcome::Loaded(batch) => batch,
            DirectReadOutcome::SkippedNotFound => {
                if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                    node.children_loaded = true;
                    node.has_children = false;
                }
                continue;
            }
            DirectReadOutcome::Unreadable => {
                truncated = true;
                push_unique_dir(&mut truncated_dirs, &task.dir_path);
                if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                    node.children_loaded = true;
                    node.has_children = false;
                }
                continue;
            }
        };

        if batch.had_io_error {
            truncated = true;
            push_unique_dir(&mut truncated_dirs, &task.dir_path);
        }

        // For non-root directories, if direct entries overflow the remaining global budget,
        // defer this whole directory as lazy rather than committing a partial half-list and
        // starving smaller sibling directories at the same BFS level.
        if batch.limit_exceeded && task.depth > 0 {
            truncated = true;
            if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                node.children_loaded = false;
                node.has_children = true;
            }
            continue;
        }
        if batch.limit_exceeded {
            truncated = true;
            if task.depth == 0 {
                push_unique_dir(&mut truncated_dirs, &root_path);
            }
        }

        let mut entries = batch.entries;
        sort_scan_entries(&mut entries);
        entry_count = entry_count
            .checked_add(entries.len())
            .ok_or_else(|| anyhow!("workspace scan entry count overflow"))?;

        let mut next_tasks = Vec::new();
        let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) else {
            continue;
        };
        node.children.reserve(entries.len());

        for entry in entries {
            if entry.is_dir {
                let mut child = make_dir_node(&entry.path);
                child.ignored = entry.ignored;
                let should_eager_scan =
                    !entry.ignored || expanded_keys.contains(&path_identity_key(&entry.path));
                if should_eager_scan {
                    let child_index = node.children.len();
                    node.children.push(child);
                    let mut child_node_path = Vec::with_capacity(task.node_path.len() + 1);
                    child_node_path.extend_from_slice(&task.node_path);
                    child_node_path.push(child_index);
                    next_tasks.push(BfsDirTask {
                        node_path: child_node_path,
                        dir_path: entry.path,
                        depth: task.depth.saturating_add(1),
                        parent_ignored: entry.ignored,
                        gitignore: gitignore.clone(),
                    });
                } else {
                    let has_visible = dir_has_visible_child(&mut dir_ctx, &entry.path)?;
                    child.children_loaded = !has_visible;
                    child.has_children = has_visible;
                    node.children.push(child);
                }
            } else if entry.is_file {
                let mut child = make_file_node(&entry.path);
                child.ignored = entry.ignored;
                if !entry.ignored || !options.exclude_gitignored_from_file_index {
                    all_files.push(entry.path);
                }
                node.children.push(child);
            }
        }
        node.children_loaded = true;
        node.has_children = !node.children.is_empty();

        for next_task in next_tasks {
            queue.push_back(next_task);
        }
    }

    let mut pinned_inserted = 0usize;
    for pinned in &options.pinned_empty_directories {
        if cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        let Ok(resolved) = fs::canonicalize(pinned) else {
            continue;
        };
        let resolved = strip_windows_verbatim_prefix(&resolved);
        if !resolved.is_dir()
            || !path_is_within(&resolved, &root_path)
            || workspace_path_is_git_metadata_dir(&root_path, &resolved)
            || (!options.show_hidden_files && workspace_path_is_hidden(&root_path, &resolved))
        {
            continue;
        }
        let remaining = options.max_entries.saturating_sub(entry_count);
        let (added, limit_hit) =
            insert_workspace_directory_bounded(&mut root_node, &root_path, &resolved, remaining);
        entry_count = entry_count.saturating_add(added);
        pinned_inserted = pinned_inserted.saturating_add(added);
        if limit_hit {
            truncated = true;
            break;
        }
    }

    if cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    if pinned_inserted > 0 {
        sort_workspace_tree(&mut root_node);
    }
    sort_all_files(&root_path, &mut all_files);
    let root_key = path_identity_key(&root_path);
    gitignores.entry(root_key).or_insert_with(|| {
        let mut stack = GitIgnoreStack::new_canonical(root_path.clone());
        stack.push_dir(&root_path);
        Arc::new(stack)
    });

    Ok((
        WorkspaceScanResult {
            root: root_path,
            tree: root_node,
            all_files,
            truncated,
            truncated_dirs,
        },
        gitignores,
    ))
}

/// Sorts indexed workspace files by precomputed case-insensitive relative display path with exact-case tiebreak.
fn sort_all_files(root_path: &Path, all_files: &mut [PathBuf]) {
    all_files.sort_by_cached_key(|path| {
        let display = relative_display(root_path, path);
        (display.to_lowercase(), display)
    });
}

/// Deduplicates a directory path by path identity before recording it in the truncated directory list.
fn push_unique_dir(dirs: &mut Vec<PathBuf>, path: &Path) {
    if !dirs.iter().any(|existing| path_identity_eq(existing, path)) {
        dirs.push(path.to_path_buf());
    }
}

/// Scans the direct children of a single directory (used for lazy expansion of ignored or budget/depth-deferred directories).
///
/// Strictly loads only one level of direct children: returned subdirectories keep `children_loaded = false`, avoiding another deep recursion explosion
/// when expanding a non-ignored large directory.
pub fn scan_single_directory_children(
    root: &Path,
    dir: &Path,
    options: &WorkspaceScanOptions,
    parent_ignored: bool,
    cancelled: &AtomicBool,
) -> Result<(Vec<WorkspaceTreeNode>, bool)> {
    if cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    let dir_meta = fs::symlink_metadata(dir)
        .with_context(|| format!("failed to inspect directory '{}'", dir.display()))?;
    if is_symlink_or_junction(&dir_meta) {
        bail!("refusing to traverse symlink directory '{}'", dir.display());
    }
    let canonical_root = fs::canonicalize(root)
        .with_context(|| format!("failed to resolve workspace root '{}'", root.display()))?;
    let root_path = strip_windows_verbatim_prefix(&canonical_root);
    let canonical_dir = fs::canonicalize(dir)
        .with_context(|| format!("failed to resolve directory '{}'", dir.display()))?;
    let dir_path = strip_windows_verbatim_prefix(&canonical_dir);
    if !path_identity_is_within(&dir_path, &root_path) {
        bail!(
            "directory '{}' is outside workspace root '{}'",
            dir_path.display(),
            root_path.display()
        );
    }
    if workspace_path_is_always_excluded(&root_path, &dir_path) {
        return Ok((Vec::new(), false));
    }
    if !dir_path.is_dir() {
        bail!("not a directory: '{}'", dir_path.display());
    }

    let mut gitignore = GitIgnoreStack::new(&root_path);
    let mut ancestors: Vec<PathBuf> = dir_path
        .ancestors()
        .filter(|a| path_identity_is_within(a, &root_path))
        .map(Path::to_path_buf)
        .collect();
    ancestors.reverse();
    for ancestor in &ancestors {
        gitignore.push_dir(ancestor);
    }

    let max_inspected = options.max_entries.saturating_mul(8).max(16_384);
    let mut inspected_entries = 0usize;
    let mut dir_ctx = DirScanCtx {
        show_hidden_files: options.show_hidden_files,
        cancelled,
        inspected_entries: &mut inspected_entries,
        max_inspected,
    };
    let batch = match read_direct_entries(
        &mut dir_ctx,
        &dir_path,
        true,
        "directory",
        parent_ignored,
        options.max_entries,
        &gitignore,
    )? {
        DirectReadOutcome::Loaded(batch) => batch,
        DirectReadOutcome::SkippedNotFound => {
            bail!("directory no longer exists: '{}'", dir_path.display());
        }
        DirectReadOutcome::Unreadable => {
            bail!("failed to read directory '{}'", dir_path.display());
        }
    };

    let mut entries = batch.entries;
    sort_scan_entries(&mut entries);
    let truncated = batch.limit_exceeded || batch.had_io_error;

    let mut children = Vec::with_capacity(entries.len());
    for entry in entries {
        if cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        if entry.is_dir {
            let mut child = make_dir_node(&entry.path);
            child.ignored = entry.ignored;
            let has_visible = dir_has_visible_child(&mut dir_ctx, &entry.path)?;
            child.children_loaded = !has_visible;
            child.has_children = has_visible;
            children.push(child);
        } else if entry.is_file {
            let mut child = make_file_node(&entry.path);
            child.ignored = entry.ignored;
            children.push(child);
        }
    }

    Ok((children, truncated))
}

struct BfsDirTask {
    node_path: Vec<usize>,
    dir_path: PathBuf,
    depth: usize,
    parent_ignored: bool,
    gitignore: GitIgnoreStack,
}

struct ScanEntry {
    path: PathBuf,
    is_dir: bool,
    is_file: bool,
    ignored: bool,
}

struct DirectEntryBatch {
    entries: Vec<ScanEntry>,
    limit_exceeded: bool,
    had_io_error: bool,
}

enum DirectReadOutcome {
    Loaded(DirectEntryBatch),
    SkippedNotFound,
    Unreadable,
}

struct DirScanCtx<'a> {
    show_hidden_files: bool,
    cancelled: &'a AtomicBool,
    inspected_entries: &'a mut usize,
    max_inspected: usize,
}

/// Reads a single directory's direct entries, stopping immediately at `max_entries` and the global inspection budget to avoid unbounded memory use by huge flat directories.
///
/// `NotFound` caused by concurrent deletion is silently skipped and never misreported as "file tree too large".
fn read_direct_entries(
    ctx: &mut DirScanCtx<'_>,
    dir: &Path,
    fail_on_read_error: bool,
    error_label: &str,
    parent_ignored: bool,
    max_entries: usize,
    gitignore: &GitIgnoreStack,
) -> Result<DirectReadOutcome> {
    let read_dir = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if fail_on_read_error => {
            return Err(error)
                .with_context(|| format!("failed to read {error_label} '{}'", dir.display()));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(DirectReadOutcome::SkippedNotFound);
        }
        Err(_) => {
            return Ok(DirectReadOutcome::Unreadable);
        }
    };

    let mut entries = Vec::new();
    let mut limit_exceeded = false;
    let mut had_io_error = false;

    for entry_result in read_dir {
        if ctx.cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        if *ctx.inspected_entries >= ctx.max_inspected {
            limit_exceeded = true;
            break;
        }
        *ctx.inspected_entries = (*ctx.inspected_entries).saturating_add(1);
        let entry = match entry_result {
            Ok(entry) => entry,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => {
                had_io_error = true;
                continue;
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => {
                had_io_error = true;
                continue;
            }
        };
        if file_type.is_symlink() {
            continue;
        }
        let entry_path = strip_windows_verbatim_prefix(&entry.path());
        if entry_path
            .file_name()
            .is_some_and(is_always_excluded_dir_name)
        {
            continue;
        }
        if !ctx.show_hidden_files {
            let metadata = entry.metadata().ok();
            if workspace_entry_is_hidden(&entry_path, metadata.as_ref()) {
                continue;
            }
        }
        let is_dir = file_type.is_dir();
        let is_file = file_type.is_file();
        if !is_dir && !is_file {
            continue;
        }
        if entries.len() >= max_entries {
            limit_exceeded = true;
            break;
        }
        let ignored = parent_ignored || gitignore.is_entry_ignored(&entry_path, is_dir);
        entries.push(ScanEntry {
            path: entry_path,
            is_dir,
            is_file,
            ignored,
        });
    }

    Ok(DirectReadOutcome::Loaded(DirectEntryBatch {
        entries,
        limit_exceeded,
        had_io_error,
    }))
}

/// Sorts single-level scan results by "directories first, case-insensitive name, path as tiebreak" using precomputed sort keys.
fn sort_scan_entries(entries: &mut [ScanEntry]) {
    entries.sort_by_cached_key(|entry| {
        (
            !entry.is_dir,
            path_label(&entry.path).to_lowercase(),
            entry.path.clone(),
        )
    });
}

/// Locates a mutable node by child-index path, used by BFS tasks to backfill the corresponding directory state.
fn node_at_path_mut<'a>(
    root: &'a mut WorkspaceTreeNode,
    path: &[usize],
) -> Option<&'a mut WorkspaceTreeNode> {
    let mut current = root;
    for &idx in path {
        current = current.children.get_mut(idx)?;
    }
    Some(current)
}

/// Cheaply checks whether a directory has at least one visible child (skipping leading dotfiles and symlinks within the limit).
///
/// On filesystems that return entries alphabetically (e.g. Windows NTFS), many leading dotfiles sort before normal files;
/// checking only the first 8 entries would misjudge a non-empty directory as empty and lose the expand arrow. Here we keep probing within `DIR_VISIBLE_CHILD_PEEK_LIMIT`
/// and the global `max_inspected` budget; if either limit is hit before the directory is exhausted, conservatively return `true` to keep it expandable.
/// Every raw directory entry counts toward `inspected_entries`, and the cancel flag is checked before each read.
fn dir_has_visible_child(ctx: &mut DirScanCtx<'_>, dir: &Path) -> Result<bool> {
    if ctx.cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    if *ctx.inspected_entries >= ctx.max_inspected {
        return Ok(true);
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Ok(false);
    };
    for (inspected_here, entry_result) in read_dir.enumerate() {
        if ctx.cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        if inspected_here >= DIR_VISIBLE_CHILD_PEEK_LIMIT {
            return Ok(true);
        }
        if *ctx.inspected_entries >= ctx.max_inspected {
            return Ok(true);
        }
        *ctx.inspected_entries = (*ctx.inspected_entries).saturating_add(1);
        let Ok(entry) = entry_result else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let entry_path = strip_windows_verbatim_prefix(&entry.path());
        if entry_path
            .file_name()
            .is_some_and(is_always_excluded_dir_name)
        {
            continue;
        }
        if !ctx.show_hidden_files {
            let metadata = entry.metadata().ok();
            if workspace_entry_is_hidden(&entry_path, metadata.as_ref()) {
                continue;
            }
        }
        if file_type.is_dir() || file_type.is_file() {
            return Ok(true);
        }
    }
    Ok(false)
}
