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

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};

use super::super::gitignore::GitIgnoreStack;
use super::super::paths::{
    path_identity_eq, path_identity_is_within, strip_windows_verbatim_prefix,
    workspace_entry_is_hidden,
};
use super::{
    WORKSPACE_SCAN_MAX_DEPTH, WORKSPACE_SCAN_MAX_ENTRIES, WorkspaceTreeNode,
    insert_workspace_directory_bounded, make_dir_node, make_file_node, path_is_within, path_label,
    relative_display, sort_workspace_tree, workspace_path_is_git_metadata_dir,
    workspace_path_is_hidden,
};

/// Upper bound on entries inspected when peeking whether a deferred directory has any visible
/// child. Large enough to skip dozens of leading dotfiles on alphabetical filesystems (NTFS)
/// while keeping peek latency strictly bounded.
const DIR_VISIBLE_CHILD_PEEK_LIMIT: usize = 512;

/// 文件树扫描配置。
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
    /// Creates bounded defaults with hidden files excluded and `.gitignore` evaluation enabled.
    fn default() -> Self {
        Self {
            show_hidden_files: false,
            exclude_gitignored_from_file_index: true,
            max_entries: WORKSPACE_SCAN_MAX_ENTRIES,
            max_depth: WORKSPACE_SCAN_MAX_DEPTH,
            pinned_empty_directories: Vec::new(),
            expanded_paths: HashSet::new(),
        }
    }
}

/// 一次完整后台扫描的结果快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScanResult {
    pub root: PathBuf,
    pub tree: WorkspaceTreeNode,
    pub all_files: Vec<PathBuf>,
    /// True when a limit or read failure prevented a complete snapshot.
    pub truncated: bool,
    /// 仅记录自身直接子项确实被截断或读取失败的目录路径；
    /// 不同于 `truncated`（后者也包含快照/索引受深度、条目或检查预算影响），
    /// 仅为惰性展开而延迟的目录不在此列。
    pub truncated_dirs: Vec<PathBuf>,
}

/// 在后台安全扫描工作区目录树；采用广度优先（按层）遍历并在预算/深度边界无缝退化为惰性目录。
///
/// `.gitignore` 匹配项以 `ignored: true` 显示在树中；被忽略目录默认惰性延迟递归，
/// 仅当其路径已在 `expanded_paths` 中时才立即扫描子节点。
/// 取消和根目录读取失败仍然返回错误；单次遍历期间并发删除引发的 `NotFound` 静默跳过，
/// 真实权限/IO 失败或规模上限标记截断但绝不让树退化为空或不可展开死路。
pub fn scan_workspace(
    path: &Path,
    options: &WorkspaceScanOptions,
    cancelled: &AtomicBool,
) -> Result<WorkspaceScanResult> {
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
    // 在应用任何限制前验证根目录可读，避免把无权限根目录误报成空工作区。
    fs::read_dir(&root_path)
        .with_context(|| format!("failed to read workspace root '{}'", root_path.display()))?;

    let mut root_node = make_dir_node(&root_path);
    let mut entry_count = 0usize;
    let mut all_files = Vec::new();
    let mut truncated = false;
    let mut truncated_dirs: Vec<PathBuf> = Vec::new();
    let max_inspected = options.max_entries.saturating_mul(8).max(16_384);
    let mut inspected_entries = 0usize;

    let mut queue = VecDeque::new();
    queue.push_back(BfsDirTask {
        node_path: Vec::new(),
        dir_path: root_path.clone(),
        depth: 0,
        parent_ignored: false,
        gitignore: GitIgnoreStack::new(&root_path),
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
        if task.depth >= options.max_depth {
            let has_visible = dir_has_visible_child(
                &root_path,
                &task.dir_path,
                options.show_hidden_files,
                cancelled,
                &mut inspected_entries,
                max_inspected,
            )?;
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
        // Budget already exhausted before reading this directory: defer non-empty subdirs cleanly.
        if remaining == 0 {
            let has_visible = dir_has_visible_child(
                &root_path,
                &task.dir_path,
                options.show_hidden_files,
                cancelled,
                &mut inspected_entries,
                max_inspected,
            )?;
            if let Some(node) = node_at_path_mut(&mut root_node, &task.node_path) {
                if task.depth == 0 {
                    node.children_loaded = true;
                    node.has_children = false;
                } else {
                    node.children_loaded = !has_visible;
                    node.has_children = has_visible;
                }
            }
            if has_visible {
                truncated = true;
                if task.depth == 0 {
                    push_unique_dir(&mut truncated_dirs, &root_path);
                }
            }
            continue;
        }

        let mut gitignore = task.gitignore;
        gitignore.push_dir(&task.dir_path);

        let batch = match read_direct_entries(
            &root_path,
            &task.dir_path,
            task.depth == 0,
            task.parent_ignored,
            options.show_hidden_files,
            remaining,
            &gitignore,
            cancelled,
            &mut inspected_entries,
            max_inspected,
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
                let should_eager_scan = !entry.ignored
                    || options
                        .expanded_paths
                        .iter()
                        .any(|p| path_identity_eq(&entry.path, p));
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
                    child.children_loaded = false;
                    child.has_children = dir_has_visible_child(
                        &root_path,
                        &entry.path,
                        options.show_hidden_files,
                        cancelled,
                        &mut inspected_entries,
                        max_inspected,
                    )?;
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
    all_files.sort_by(|left, right| {
        let l = relative_display(&root_path, left);
        let r = relative_display(&root_path, right);
        l.to_lowercase()
            .cmp(&r.to_lowercase())
            .then_with(|| l.cmp(&r))
    });

    Ok(WorkspaceScanResult {
        root: root_path,
        tree: root_node,
        all_files,
        truncated,
        truncated_dirs,
    })
}

/// 将目录路径按路径身份去重后记入截断目录列表。
fn push_unique_dir(dirs: &mut Vec<PathBuf>, path: &Path) {
    if !dirs.iter().any(|existing| path_identity_eq(existing, path)) {
        dirs.push(path.to_path_buf());
    }
}

/// 扫描单个目录的直接子节点（用于惰性加载被忽略目录或预算/深度延迟目录的展开）。
///
/// 严格只加载一层直接子项：返回的子目录均保持 `children_loaded = false`，避免在展开
/// 未忽略的大目录时再次触发深层递归爆炸。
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
    let batch = match read_direct_entries(
        &root_path,
        &dir_path,
        true,
        parent_ignored,
        options.show_hidden_files,
        options.max_entries,
        &gitignore,
        cancelled,
        &mut inspected_entries,
        max_inspected,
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
            child.children_loaded = false;
            child.has_children = dir_has_visible_child(
                &root_path,
                &entry.path,
                options.show_hidden_files,
                cancelled,
                &mut inspected_entries,
                max_inspected,
            )?;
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

/// 读取单个目录的直接子项并在 `max_entries` 与全局检查预算处立即停止，避免超大扁平目录无界占内存。
///
/// 并发删除产生的 `NotFound` 静默跳过，不会误报“文件树过大”。
#[allow(clippy::too_many_arguments)]
fn read_direct_entries(
    root: &Path,
    dir: &Path,
    fail_on_read_error: bool,
    parent_ignored: bool,
    show_hidden_files: bool,
    max_entries: usize,
    gitignore: &GitIgnoreStack,
    cancelled: &AtomicBool,
    inspected_entries: &mut usize,
    max_inspected: usize,
) -> Result<DirectReadOutcome> {
    let read_dir = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if fail_on_read_error => {
            return Err(error)
                .with_context(|| format!("failed to read workspace root '{}'", dir.display()));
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
        if cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        if *inspected_entries >= max_inspected {
            limit_exceeded = true;
            break;
        }
        *inspected_entries = (*inspected_entries).saturating_add(1);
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
        if workspace_path_is_git_metadata_dir(root, &entry_path) {
            continue;
        }
        if !show_hidden_files {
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

/// 对单层扫描结果按“目录优先、名称忽略大小写、路径兜底”排序，确保插入树后各层直接子项有序。
fn sort_scan_entries(entries: &mut [ScanEntry]) {
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| {
                path_label(&left.path)
                    .to_lowercase()
                    .cmp(&path_label(&right.path).to_lowercase())
            })
            .then_with(|| left.path.cmp(&right.path))
    });
}

/// 按子节点索引路径定位可变节点，用于 BFS 任务回填对应目录状态。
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

/// 廉价检查目录是否至少有一个可见子项（在上限内跳过前导点文件与符号链接）。
///
/// 在按字母序返回目录项的文件系统（如 Windows NTFS）上，大量前导点文件会排在正常文件之前；
/// 仅检查前 8 项会导致非空目录误判为空并丢失展开箭头。这里在 `DIR_VISIBLE_CHILD_PEEK_LIMIT`
/// 与全局 `max_inspected` 预算内持续探测，若触达任一上限仍未穷尽目录则保守返回 `true` 保持可展开。
/// 每个原始目录项都会计入 `inspected_entries`，取消标志在每次读取前检查。
#[allow(clippy::too_many_arguments)]
fn dir_has_visible_child(
    root: &Path,
    dir: &Path,
    show_hidden: bool,
    cancelled: &AtomicBool,
    inspected_entries: &mut usize,
    max_inspected: usize,
) -> Result<bool> {
    if cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    if *inspected_entries >= max_inspected {
        return Ok(true);
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Ok(false);
    };
    for (inspected_here, entry_result) in read_dir.enumerate() {
        if cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        if inspected_here >= DIR_VISIBLE_CHILD_PEEK_LIMIT {
            return Ok(true);
        }
        if *inspected_entries >= max_inspected {
            return Ok(true);
        }
        *inspected_entries = (*inspected_entries).saturating_add(1);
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
        if workspace_path_is_git_metadata_dir(root, &entry_path) {
            continue;
        }
        if !show_hidden {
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
