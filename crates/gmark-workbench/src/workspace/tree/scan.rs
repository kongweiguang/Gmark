// @author kongweiguang

//! Bounded workspace directory scanning with nested `.gitignore` support.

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
    /// Whether nested `.gitignore` rules prune ignored files and directories.
    pub respect_gitignore: bool,
    pub max_entries: usize,
    pub max_depth: usize,
    pub pinned_empty_directories: Vec<PathBuf>,
}

impl Default for WorkspaceScanOptions {
    /// Creates bounded defaults with hidden files excluded and `.gitignore` enabled.
    fn default() -> Self {
        Self {
            show_hidden_files: false,
            respect_gitignore: true,
            max_entries: WORKSPACE_SCAN_MAX_ENTRIES,
            max_depth: WORKSPACE_SCAN_MAX_DEPTH,
            pinned_empty_directories: Vec::new(),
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
    /// Number of direct entries skipped by `.gitignore` rules (pruned subtrees count once).
    pub ignored_skipped: usize,
}

/// 在后台安全扫描工作区目录树；忽略规则与条目/深度上限均返回可继续使用的部分快照。
///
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
        gitignore: options
            .respect_gitignore
            .then(|| GitIgnoreStack::new(&root_path)),
        entry_count: 0,
        all_files: Vec::new(),
        ignored_skipped: 0,
        ignored_directories: Vec::new(),
        truncated: false,
        stop: false,
    };
    walk_dir_recursive(&root_path, 0, &mut walk_ctx, &mut root_node)?;
    let mut entry_count = walk_ctx.entry_count;
    let mut all_files = std::mem::take(&mut walk_ctx.all_files);
    let ignored_directories = std::mem::take(&mut walk_ctx.ignored_directories);
    let mut ignored_skipped = walk_ctx.ignored_skipped;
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
        if options.respect_gitignore && path_ignored_by_nested_rules(&root_path, &resolved, true) {
            // A pruned parent already accounts for this pinned descendant; do not count it twice.
            if !ignored_directories
                .iter()
                .any(|ignored| path_is_within(&resolved, ignored))
            {
                ignored_skipped = ignored_skipped.saturating_add(1);
            }
            continue;
        }
        let remaining = options.max_entries.saturating_sub(entry_count);
        let (added, limit_hit) =
            insert_workspace_directory_bounded(&mut root_node, &root_path, &resolved, remaining);
        entry_count = entry_count
            .checked_add(added)
            .ok_or_else(|| anyhow!("workspace scan entry count overflow"))?;
        if limit_hit || walk_ctx.stop {
            truncated = true;
            break;
        }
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
        ignored_skipped,
    })
}

struct ScanWalkContext<'a> {
    root: &'a Path,
    options: &'a WorkspaceScanOptions,
    cancelled: &'a AtomicBool,
    gitignore: Option<GitIgnoreStack>,
    entry_count: usize,
    all_files: Vec<PathBuf>,
    ignored_skipped: usize,
    ignored_directories: Vec<PathBuf>,
    truncated: bool,
    stop: bool,
}

struct ScanEntry {
    path: PathBuf,
    is_dir: bool,
    is_file: bool,
}

/// 进入目录时压入该目录的 `.gitignore`，并用包装层保证所有返回路径都弹栈。
fn walk_dir_recursive(
    dir: &Path,
    depth: usize,
    ctx: &mut ScanWalkContext<'_>,
    tree_node: &mut WorkspaceTreeNode,
) -> Result<()> {
    let pushed_ignore = ctx
        .gitignore
        .as_mut()
        .is_some_and(|stack| stack.push_dir(dir));
    let result = walk_dir_recursive_inner(dir, depth, ctx, tree_node);
    if pushed_ignore && let Some(stack) = ctx.gitignore.as_mut() {
        stack.pop();
    }
    result
}

/// 实际遍历实现；超限只停止后续下降，已读取的节点仍组成有序、可操作的部分树。
fn walk_dir_recursive_inner(
    dir: &Path,
    depth: usize,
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
        if ctx
            .gitignore
            .as_ref()
            .is_some_and(|stack| stack.is_entry_ignored(&entry_path, is_dir))
        {
            if is_dir && !ctx.options.pinned_empty_directories.is_empty() {
                ctx.ignored_directories.push(entry_path.clone());
            }
            ctx.ignored_skipped = ctx.ignored_skipped.saturating_add(1);
            continue;
        }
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
            walk_dir_recursive(&entry.path, depth.saturating_add(1), ctx, &mut child)?;
            tree_node.children.push(child);
        } else if entry.is_file {
            ctx.all_files.push(entry.path.clone());
            tree_node.children.push(make_file_node(&entry.path));
        }
    }
    if batch_truncated {
        ctx.truncated = true;
        ctx.stop = true;
    }
    Ok(())
}

/// 为置顶目录重建祖先规则栈；常规遍历不使用此慢路径，避免重复读取规则。
fn path_ignored_by_nested_rules(root: &Path, path: &Path, is_dir: bool) -> bool {
    let mut stack = GitIgnoreStack::new(root);
    let mut directories: Vec<PathBuf> = path
        .ancestors()
        .filter(|ancestor| ancestor.starts_with(root))
        .map(Path::to_path_buf)
        .collect();
    directories.reverse();
    for directory in directories {
        stack.push_dir(&directory);
    }
    stack.is_ignored(path, is_dir)
}
