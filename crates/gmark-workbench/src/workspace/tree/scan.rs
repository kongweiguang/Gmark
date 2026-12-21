// @author kongweiguang

//! Bounded workspace directory scanning with nested `.gitignore` support.
//!
//! `.gitignore`-matched entries are shown dimmed in the tree (`ignored: true`) instead of hidden.
//! Ignored directories are lazily deferred: their children are only scanned when expanded,
//! preventing massive folders like `target/` or `node_modules/` from triggering tree truncation.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};

use super::super::gitignore::GitIgnoreStack;
use super::super::paths::strip_windows_verbatim_prefix;
use super::{
    WORKSPACE_SCAN_MAX_DEPTH, WORKSPACE_SCAN_MAX_ENTRIES, WorkspaceTreeNode,
    insert_workspace_directory_bounded, make_dir_node, make_file_node, path_is_within, path_label,
    relative_display, sort_workspace_tree, workspace_path_is_git_metadata_dir,
    workspace_path_is_hidden,
};

/// 文件树扫描配置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScanOptions {
    pub show_hidden_files: bool,
    /// Legacy toggle kept for API compatibility; `.gitignore` no longer hides nodes from the tree.
    /// Ignored entries are always shown dimmed; this flag only controls `all_files` exclusion.
    pub respect_gitignore: bool,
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
            respect_gitignore: true,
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
    /// Always 0: ignored entries are now shown dimmed rather than skipped.
    pub ignored_skipped: usize,
}

/// 在后台安全扫描工作区目录树；忽略规则与条目/深度上限均返回可继续使用的部分快照。
///
/// `.gitignore` 匹配项以 `ignored: true` 显示在树中；被忽略目录默认惰性延迟递归，
/// 仅当其路径已在 `expanded_paths` 中时才立即扫描子节点。
/// 取消和根目录读取失败仍然返回错误；普通子目录失败只标记截断，避免一个损坏目录让整个工作区不可用。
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
    let mut walk_ctx = ScanWalkContext {
        root: &root_path,
        options,
        cancelled,
        gitignore: GitIgnoreStack::new(&root_path),
        entry_count: 0,
        all_files: Vec::new(),
        truncated: false,
        stop: false,
    };
    walk_dir_recursive(&root_path, 0, false, &mut walk_ctx, &mut root_node)?;
    let entry_count = walk_ctx.entry_count;
    let mut all_files = std::mem::take(&mut walk_ctx.all_files);
    let mut truncated = walk_ctx.truncated;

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
        if limit_hit || walk_ctx.stop {
            truncated = true;
            break;
        }
        let _ = added;
    }

    if cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    sort_workspace_tree(&mut root_node);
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
        ignored_skipped: 0,
    })
}

/// 扫描单个目录的直接子节点（用于惰性加载被忽略目录的展开）。
///
/// 子节点继承 `parent_ignored`；其自身的子目录同样惰性延迟，除非已在 `expanded_paths` 中。
/// 返回子节点列表与是否因上限/读取失败而截断。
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
    if !dir_path.is_dir() {
        bail!("not a directory: '{}'", dir_path.display());
    }

    let mut ctx = ScanWalkContext {
        root: &root_path,
        options,
        cancelled,
        gitignore: GitIgnoreStack::new(&root_path),
        entry_count: 0,
        all_files: Vec::new(),
        truncated: false,
        stop: false,
    };
    // 重建从根到目标目录父级的规则栈（目标目录自身的 .gitignore 由 walk_dir_recursive 压入）。
    let mut ancestors: Vec<PathBuf> = dir_path
        .ancestors()
        .filter(|a| a.starts_with(&root_path) && *a != dir_path)
        .map(Path::to_path_buf)
        .collect();
    ancestors.reverse();
    for ancestor in &ancestors {
        ctx.gitignore.push_dir(ancestor);
    }

    let mut holder = make_dir_node(&dir_path);
    walk_dir_recursive(&dir_path, 0, parent_ignored, &mut ctx, &mut holder)?;
    let children = std::mem::take(&mut holder.children);
    Ok((children, ctx.truncated))
}

struct ScanWalkContext<'a> {
    root: &'a Path,
    options: &'a WorkspaceScanOptions,
    cancelled: &'a AtomicBool,
    gitignore: GitIgnoreStack,
    entry_count: usize,
    all_files: Vec<PathBuf>,
    truncated: bool,
    stop: bool,
}

struct ScanEntry {
    path: PathBuf,
    is_dir: bool,
    is_file: bool,
    ignored: bool,
}

/// 进入目录时压入该目录的 `.gitignore`，并用包装层保证所有返回路径都弹栈。
fn walk_dir_recursive(
    dir: &Path,
    depth: usize,
    parent_ignored: bool,
    ctx: &mut ScanWalkContext<'_>,
    tree_node: &mut WorkspaceTreeNode,
) -> Result<()> {
    let pushed_ignore = ctx.gitignore.push_dir(dir);
    let result = walk_dir_recursive_inner(dir, depth, parent_ignored, ctx, tree_node);
    if pushed_ignore {
        ctx.gitignore.pop();
    }
    result
}

/// 实际遍历实现；超限只停止后续下降，已读取的节点仍组成有序、可操作的部分树。
fn walk_dir_recursive_inner(
    dir: &Path,
    depth: usize,
    parent_ignored: bool,
    ctx: &mut ScanWalkContext<'_>,
    tree_node: &mut WorkspaceTreeNode,
) -> Result<()> {
    if ctx.cancelled.load(Ordering::Acquire) {
        bail!("workspace scan cancelled");
    }
    let depth_limited = depth >= ctx.options.max_depth;
    let read_dir = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if depth == 0 => {
            return Err(error)
                .with_context(|| format!("failed to read workspace root '{}'", dir.display()));
        }
        Err(_) => {
            ctx.truncated = true;
            return Ok(());
        }
    };

    // 每目录仅缓存剩余预算内的条目，避免超大扁平目录本身成为无界内存占用。
    let mut entries = Vec::new();
    let mut batch_truncated = false;
    for entry_result in read_dir {
        if ctx.cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        let entry = match entry_result {
            Ok(entry) => entry,
            Err(_) => {
                ctx.truncated = true;
                continue;
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => {
                ctx.truncated = true;
                continue;
            }
        };
        if file_type.is_symlink() {
            continue;
        }
        let entry_path = strip_windows_verbatim_prefix(&entry.path());
        if workspace_path_is_git_metadata_dir(ctx.root, &entry_path) {
            continue;
        }
        if !ctx.options.show_hidden_files && workspace_path_is_hidden(ctx.root, &entry_path) {
            continue;
        }
        let is_dir = file_type.is_dir();
        let is_file = file_type.is_file();
        if !is_dir && !is_file {
            continue;
        }
        // Always evaluate `.gitignore` for the dimmed display flag; the legacy toggle
        // only controls whether ignored files enter `all_files`, never tree visibility.
        let ignored = parent_ignored || ctx.gitignore.is_entry_ignored(&entry_path, is_dir);
        if depth_limited {
            // Read far enough to distinguish an empty/ignored directory from omitted children.
            batch_truncated = true;
            break;
        }
        if ctx.entry_count.saturating_add(entries.len()) >= ctx.options.max_entries {
            batch_truncated = true;
            break;
        }
        entries.push(ScanEntry {
            path: entry_path,
            is_dir,
            is_file,
            ignored,
        });
    }
    if depth_limited {
        if batch_truncated {
            ctx.truncated = true;
        }
        return Ok(());
    }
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

    for entry in entries {
        if ctx.stop {
            break;
        }
        if ctx.cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        if ctx.entry_count >= ctx.options.max_entries {
            ctx.truncated = true;
            ctx.stop = true;
            break;
        }
        ctx.entry_count = ctx
            .entry_count
            .checked_add(1)
            .ok_or_else(|| anyhow!("workspace scan entry count overflow"))?;
        if entry.is_dir {
            let mut child = make_dir_node(&entry.path);
            child.ignored = entry.ignored;
            if entry.ignored {
                // Lazily defer ignored directories unless already expanded.
                let is_expanded = ctx
                    .options
                    .expanded_paths
                    .iter()
                    .any(|p| paths_eq(&entry.path, p));
                if is_expanded {
                    walk_dir_recursive(
                        &entry.path,
                        depth.saturating_add(1),
                        true,
                        ctx,
                        &mut child,
                    )?;
                    child.children_loaded = true;
                    child.has_children = !child.children.is_empty();
                } else {
                    child.children_loaded = false;
                    child.has_children =
                        dir_has_visible_child(ctx.root, &entry.path, ctx.options.show_hidden_files);
                }
            } else {
                walk_dir_recursive(&entry.path, depth.saturating_add(1), false, ctx, &mut child)?;
                child.children_loaded = true;
                child.has_children = !child.children.is_empty();
            }
            tree_node.children.push(child);
        } else if entry.is_file {
            let mut child = make_file_node(&entry.path);
            child.ignored = entry.ignored;
            // `all_files` exclusion follows the legacy toggle for backward compatibility;
            // tree visibility never depends on it.
            if !entry.ignored || !ctx.options.respect_gitignore {
                ctx.all_files.push(entry.path.clone());
            }
            tree_node.children.push(child);
        }
    }
    if batch_truncated {
        ctx.truncated = true;
        ctx.stop = true;
    }
    // Update has_children for the current node based on what was actually loaded.
    if tree_node.is_directory() {
        tree_node.has_children = !tree_node.children.is_empty();
    }
    Ok(())
}

/// 廉价检查目录是否至少有一个可见子项（最多读取少量条目）。
fn dir_has_visible_child(root: &Path, dir: &Path, show_hidden: bool) -> bool {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return false;
    };
    for entry_result in read_dir.take(8) {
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
        if !show_hidden && workspace_path_is_hidden(root, &entry_path) {
            continue;
        }
        if file_type.is_dir() || file_type.is_file() {
            return true;
        }
    }
    false
}

/// 跨平台路径相等判断（内部轻量版本，避免完整规范化开销）。
fn paths_eq(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase()
    } else {
        left == right
    }
}
