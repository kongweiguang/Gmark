// @author kongweiguang

//! 工作区文件树模型、安全目录扫描、增量更新与过滤投影。
//!
//! 扫描在后台线程执行，始终跳过 `.git`、隐藏项（按选项）与符号链接，UI 线程仅消费快照或
//! 执行增量树更新。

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
pub use scan::{
    WorkspaceScanOptions, WorkspaceScanResult, scan_single_directory_children, scan_workspace,
};

/// 默认单次扫描最大条目数上限，防止用户误选巨型目录拖垮 UI。
pub const WORKSPACE_SCAN_MAX_ENTRIES: usize = 20_000;
/// 默认最大目录递归深度上限，防止异常深层路径栈溢出或退化。
pub const WORKSPACE_SCAN_MAX_DEPTH: usize = 64;

/// 判断单个目录/文件名是否属于工作区始终排除的元数据目录（`.git`）。
///
/// Windows 上按 ASCII 大小写不敏感匹配，供目录扫描与新建条目增量插入共用，
/// 确保创建 `.git` 时不会短暂闪现在文件树或被写入固定空目录集合。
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

/// 判断目标路径相对工作区根是否落入始终排除的元数据目录（`.git`）。
///
/// 供绕过父级 BFS 过滤的单目录惰性扫描入口复用，防止直接对 `.git` 或其子目录
/// 执行 `read_dir` 暴露元数据；Windows 上按 ASCII 大小写不敏感匹配，且只检查相对根的组件。
#[must_use]
pub(crate) fn workspace_path_is_always_excluded(root: &Path, path: &Path) -> bool {
    strip_workspace_prefix(root, path).is_some_and(|relative| {
        relative
            .components()
            .any(|component| is_always_excluded_dir_name(component.as_os_str()))
    })
}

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
    /// True when matched by `.gitignore` rules or a descendant of an ignored directory.
    pub ignored: bool,
    /// True for files and eagerly scanned dirs; false for lazily deferred ignored directories.
    pub children_loaded: bool,
    /// For directories: whether it appears non-empty / expandable (chevron shown even before lazy load).
    pub has_children: bool,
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

/// 紧凑文件夹链中的单个目录段（按从浅到深排列）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactFolderSegment {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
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
    /// True when matched by `.gitignore` rules or a descendant of an ignored directory.
    pub ignored: bool,
    /// True for files and eagerly scanned dirs; false for lazily deferred ignored directories.
    pub children_loaded: bool,
    /// 非紧凑行保持为空避免额外堆分配；合并后按从浅到深保存 `>= 2` 个目录段。
    pub compact_segments: Vec<CompactFolderSegment>,
}

impl VisibleTreeRow {
    /// 返回该行绑定的磁盘路径（紧凑行返回最深层尾节点路径）。
    #[must_use]
    pub fn path(&self) -> &Path {
        match &self.kind {
            WorkspaceTreeKind::Directory(path) | WorkspaceTreeKind::File(path) => path.as_path(),
        }
    }

    /// 返回该行是否合并了两个及以上的单子目录节点。
    #[must_use]
    pub fn is_compact(&self) -> bool {
        self.compact_segments.len() > 1
    }

    /// 判断目标路径是否命中该行自身或紧凑链中的任意中间目录段。
    #[must_use]
    pub fn contains_path(&self, target: &Path) -> bool {
        path_identity_eq(self.path(), target)
            || self
                .compact_segments
                .iter()
                .any(|seg| path_identity_eq(&seg.path, target))
    }

    /// 判断节点 ID 是否命中该行自身或紧凑链中的任意中间目录段。
    #[must_use]
    pub fn contains_id(&self, node_id: &str) -> bool {
        self.id == node_id || self.compact_segments.iter().any(|seg| seg.id == node_id)
    }
}

/// 文件树扁平化投影选项。
#[derive(Clone, Debug, Default)]
pub struct FlattenTreeOptions<'a> {
    /// 是否将单子目录链合并为紧凑单行（根节点始终保持独立以承载工具栏）。
    pub compact_folders: bool,
    /// 自身直接子项被截断的目录 ID 集合；这些目录存在省略兄弟项，禁止向下合并。
    pub truncated_dir_ids: Option<&'a HashSet<String>>,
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

/// 按当前展开集合将树扁平化为可见行（不启用紧凑折叠），供既有调用方与兼容测试复用。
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

/// 按展开集合与可选紧凑折叠规则将树扁平化为可见行。
///
/// 紧凑折叠仅合并已加载、未截断且忽略属性一致的连续单子目录链，并始终保留根节点独立；
/// 行 ID 与 `kind` 指向最深层尾节点，保证直接子行的 `parent_id` 与键盘导航语义稳定一致。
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

/// 向树中增量插入新创建的文件及其缺失的父目录链。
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

/// 向树中增量插入目录节点，并返回新增目录数量。
pub fn insert_workspace_directory(
    root: &mut WorkspaceTreeNode,
    base: &Path,
    directory: &Path,
) -> usize {
    insert_workspace_directory_bounded(root, base, directory, usize::MAX).0
}

/// 在剩余条目预算内插入目录链；预算耗尽时保留已经插入的前缀并报告截断。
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

/// 从树快照中移除目标路径节点（目录或文件），并在已加载目录变空时同步清空 `has_children`。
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

/// 在树快照中定位目标路径是目录（`Some(true)`）还是文件（`Some(false)`），零磁盘 IO。
#[must_use]
pub fn snapshot_path_is_directory(node: &WorkspaceTreeNode, target: &Path) -> Option<bool> {
    if path_identity_eq(node.path(), target) {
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

/// 判定目录是否满足向下合并到唯一子目录的条件。
///
/// 要求父子均已加载（避免展开惰性目录时意外吞并下一层）、父目录未被截断（可能存在省略兄弟项）
/// 且 `.gitignore` 忽略属性一致（保持视觉降调边界清晰）。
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
        // 根节点承载五按钮工具栏，始终禁止与其他目录合并。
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
        // 紧凑链要求整条链的所有目录段均处于展开集，避免折叠态祖先因合并/删兄弟/切选项意外弹开。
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
