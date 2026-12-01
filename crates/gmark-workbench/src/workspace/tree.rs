// @author kongweiguang

//! 工作区文件树模型、安全目录扫描、增量更新与过滤投影。
//!
//! 扫描在后台线程执行，始终跳过 `.git`、隐藏项（按选项）与符号链接，UI 线程仅消费快照或
//! 执行增量树更新。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};

use super::paths::strip_windows_verbatim_prefix;
pub use super::paths::{
    canonicalize_parent_preserving_leaf, file_node_id, normalize_workspace_path, path_is_within,
    paths_match, relative_display, stable_node_hash, workspace_path_has_dot_hidden_component,
    workspace_path_is_git_metadata_dir, workspace_path_is_hidden,
};

/// 默认单次扫描最大条目数上限，防止用户误选巨型目录拖垮 UI。
pub const WORKSPACE_SCAN_MAX_ENTRIES: usize = 20_000;
/// 默认最大目录递归深度上限，防止异常深层路径栈溢出或退化。
pub const WORKSPACE_SCAN_MAX_DEPTH: usize = 64;

/// 树节点类型：目录或常规文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceTreeKind {
    Directory(PathBuf),
    File(PathBuf),
}

/// 工作区文件树节点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTreeNode {
    pub id: String,
    pub label: String,
    pub kind: WorkspaceTreeKind,
    pub children: Vec<WorkspaceTreeNode>,
}

impl WorkspaceTreeNode {
    /// 返回节点绑定的磁盘路径。
    #[must_use]
    pub fn path(&self) -> &Path {
        match &self.kind {
            WorkspaceTreeKind::Directory(path) | WorkspaceTreeKind::File(path) => path.as_path(),
        }
    }

    /// 返回节点是否为目录。
    #[must_use]
    pub fn is_directory(&self) -> bool {
        matches!(self.kind, WorkspaceTreeKind::Directory(_))
    }
}

/// 扁平化后的可见文件树行，供键盘上下导航与列表渲染共用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleTreeRow {
    pub id: String,
    pub label: String,
    pub kind: WorkspaceTreeKind,
    pub depth: usize,
    pub has_children: bool,
    pub expanded: bool,
    pub parent_id: Option<String>,
}

/// 文件树扫描配置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScanOptions {
    pub show_hidden_files: bool,
    pub max_entries: usize,
    pub max_depth: usize,
    pub pinned_empty_directories: Vec<PathBuf>,
}

impl Default for WorkspaceScanOptions {
    fn default() -> Self {
        Self {
            show_hidden_files: false,
            max_entries: WORKSPACE_SCAN_MAX_ENTRIES,
            max_depth: WORKSPACE_SCAN_MAX_DEPTH,
            pinned_empty_directories: Vec::new(),
        }
    }
}

/// 文件树后台扫描的可观察状态机。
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

/// 一次完整后台扫描的结果快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScanResult {
    pub root: PathBuf,
    pub tree: WorkspaceTreeNode,
    pub all_files: Vec<PathBuf>,
}

/// 在后台安全扫描工作区目录树；跳过 `.git`、符号链接及超额条目，并合并置顶空目录。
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

    let mut root_node = make_dir_node(&root_path);
    let mut walk_ctx = ScanWalkContext {
        root: &root_path,
        options,
        cancelled,
        entry_count: 0,
        all_files: Vec::new(),
    };
    walk_dir_recursive(&root_path, 0, &mut walk_ctx, &mut root_node)?;
    let mut entry_count = walk_ctx.entry_count;
    let mut all_files = walk_ctx.all_files;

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
        let added = insert_workspace_directory(&mut root_node, &root_path, &resolved);
        entry_count = entry_count
            .checked_add(added)
            .ok_or_else(|| anyhow!("workspace scan entry count overflow"))?;
        if entry_count > options.max_entries {
            bail!(
                "workspace scan exceeds the {}-entry limit",
                options.max_entries
            );
        }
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
    })
}

/// 对文件树执行不区分大小写的路径/名称过滤，仅保留命中节点及其祖先目录链。
#[must_use]
pub fn filter_workspace_tree(root: &WorkspaceTreeNode, query: &str) -> Option<WorkspaceTreeNode> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(root.clone());
    }
    let needle = trimmed.to_lowercase();
    filter_node(root, &needle, true)
}

/// 按当前展开集合将树扁平化为可见行，供键盘上下/左右移动与虚拟列表渲染消费。
#[must_use]
pub fn flatten_visible_rows(
    nodes: &[WorkspaceTreeNode],
    expanded: &HashSet<String>,
    force_expand_all: bool,
) -> Vec<VisibleTreeRow> {
    let mut out = Vec::new();
    collect_visible_rows(nodes, expanded, force_expand_all, 0, None, &mut out);
    out
}

/// 向树中增量插入新创建的文件及其缺失的父目录链。
pub fn insert_workspace_file(root: &mut WorkspaceTreeNode, base: &Path, file: &Path) {
    let Some(parent) = file.parent() else {
        return;
    };
    let Ok(relative_parent) = parent.strip_prefix(base) else {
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
        .any(|node| matches!(&node.kind, WorkspaceTreeKind::File(p) if p == file))
    {
        current.children.push(make_file_node(file));
    }
}

/// 向树中增量插入目录节点，并返回新增目录数量。
pub fn insert_workspace_directory(
    root: &mut WorkspaceTreeNode,
    base: &Path,
    directory: &Path,
) -> usize {
    let Ok(relative) = directory.strip_prefix(base) else {
        return 0;
    };
    let mut current = root;
    let mut dir_path = base.to_path_buf();
    let mut added = 0usize;
    for component in relative.components() {
        dir_path.push(component.as_os_str());
        let existing = current.children.iter().position(
            |node| matches!(&node.kind, WorkspaceTreeKind::Directory(p) if p == &dir_path),
        );
        let idx = match existing {
            Some(i) => i,
            None => {
                added += 1;
                current.children.push(make_dir_node(&dir_path));
                current.children.len() - 1
            }
        };
        current = &mut current.children[idx];
    }
    added
}

/// 从树快照中移除目标路径节点（目录或文件）。
pub fn remove_workspace_path(node: &mut WorkspaceTreeNode, target: &Path) -> bool {
    let mut removed = false;
    node.children.retain_mut(|child| {
        if paths_match(child.path(), target) {
            removed = true;
            return false;
        }
        if child.is_directory() {
            removed |= remove_workspace_path(child, target);
        }
        true
    });
    removed
}

/// 在树快照中定位目标路径是目录（`Some(true)`）还是文件（`Some(false)`），零磁盘 IO。
#[must_use]
pub fn snapshot_path_is_directory(node: &WorkspaceTreeNode, target: &Path) -> Option<bool> {
    if paths_match(node.path(), target) {
        return Some(node.is_directory());
    }
    node.children
        .iter()
        .find_map(|child| snapshot_path_is_directory(child, target))
}

/// 目录优先、同类型按名称忽略大小写递归排序文件树。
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

struct ScanWalkContext<'a> {
    root: &'a Path,
    options: &'a WorkspaceScanOptions,
    cancelled: &'a AtomicBool,
    entry_count: usize,
    all_files: Vec<PathBuf>,
}

fn walk_dir_recursive(
    dir: &Path,
    depth: usize,
    ctx: &mut ScanWalkContext<'_>,
    tree_node: &mut WorkspaceTreeNode,
) -> Result<()> {
    if depth >= ctx.options.max_depth {
        bail!(
            "workspace scan exceeds the {}-level depth limit",
            ctx.options.max_depth
        );
    }
    let read_dir =
        fs::read_dir(dir).with_context(|| format!("failed to read '{}'", dir.display()))?;
    for entry_result in read_dir {
        if ctx.cancelled.load(Ordering::Acquire) {
            bail!("workspace scan cancelled");
        }
        let entry = entry_result
            .with_context(|| format!("failed to inspect entry under '{}'", dir.display()))?;
        let file_type = entry.file_type().with_context(|| {
            format!("failed to read file type for '{}'", entry.path().display())
        })?;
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
        ctx.entry_count = ctx
            .entry_count
            .checked_add(1)
            .ok_or_else(|| anyhow!("workspace scan entry count overflow"))?;
        if ctx.entry_count > ctx.options.max_entries {
            bail!(
                "workspace scan exceeds the {}-entry limit",
                ctx.options.max_entries
            );
        }

        if file_type.is_dir() {
            let mut child = make_dir_node(&entry_path);
            walk_dir_recursive(&entry_path, depth + 1, ctx, &mut child)?;
            tree_node.children.push(child);
        } else if file_type.is_file() {
            ctx.all_files.push(entry_path.clone());
            tree_node.children.push(make_file_node(&entry_path));
        }
    }
    Ok(())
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
    })
}

fn collect_visible_rows(
    nodes: &[WorkspaceTreeNode],
    expanded: &HashSet<String>,
    force_expand_all: bool,
    depth: usize,
    parent_id: Option<&str>,
    out: &mut Vec<VisibleTreeRow>,
) {
    for node in nodes {
        let has_children = !node.children.is_empty();
        let is_expanded = has_children && (force_expand_all || expanded.contains(&node.id));
        out.push(VisibleTreeRow {
            id: node.id.clone(),
            label: node.label.clone(),
            kind: node.kind.clone(),
            depth,
            has_children,
            expanded: is_expanded,
            parent_id: parent_id.map(str::to_owned),
        });
        if is_expanded {
            collect_visible_rows(
                &node.children,
                expanded,
                force_expand_all,
                depth + 1,
                Some(&node.id),
                out,
            );
        }
    }
}

fn ensure_dir_child(parent: &mut WorkspaceTreeNode, dir_path: &Path) -> usize {
    if let Some(index) = parent
        .children
        .iter()
        .position(|node| matches!(&node.kind, WorkspaceTreeKind::Directory(p) if p == dir_path))
    {
        return index;
    }
    parent.children.push(make_dir_node(dir_path));
    parent.children.len() - 1
}

fn make_dir_node(path: &Path) -> WorkspaceTreeNode {
    WorkspaceTreeNode {
        id: file_node_id(path),
        label: path_label(path),
        kind: WorkspaceTreeKind::Directory(path.to_path_buf()),
        children: Vec::new(),
    }
}

fn make_file_node(path: &Path) -> WorkspaceTreeNode {
    WorkspaceTreeNode {
        id: file_node_id(path),
        label: path_label(path),
        kind: WorkspaceTreeKind::File(path.to_path_buf()),
        children: Vec::new(),
    }
}

fn path_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}
