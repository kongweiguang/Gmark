// @author kongweiguang

//! 工作区安全文件操作（新建零字节文件/目录、重命名、移动、受控回收站删除）。
//!
//! 关键工程约束：
//! - 严格遵循 `AGENTS.md`：新建文件保持零内容（0 字节）；删除经注入的 `WorkspaceTrashPort`
//!   在后台任务执行，测试中严禁触碰真实系统回收站；
//! - 所有操作均在规范化工作区根目录边界内校验并拒绝符号链接逃逸；
//! - 全 `PaneTree` 同步逻辑位于 `pane_sync.rs` 并由此模块统一重导出。

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};

pub use super::pane_sync::{
    AffectedPaneTab, PATH_DELETED_COMMAND_PREFIX, PATH_RENAMED_COMMAND_PREFIX,
    WorkspacePathSyncReport, build_path_deleted_command, build_path_renamed_command,
    collect_affected_pane_tabs, has_dirty_affected_pane_tabs, map_moved_path,
    parse_path_deleted_command, parse_path_renamed_command, sync_pane_tree_path_deleted,
    sync_pane_tree_path_renamed,
};
use super::paths::{
    canonicalize_parent_preserving_leaf, normalize_workspace_path, path_identity_eq,
    path_identity_is_within, path_is_within, paths_match,
};

/// 回收站删除端口：生产壳注入平台回收站适配器，无头测试注入隔离目录端口而不触碰用户回收站。
pub trait WorkspaceTrashPort: Send + Sync {
    /// 将已经过边界与符号链接校验的目标文件或目录移入回收站。
    fn move_to_trash(&self, path: &Path) -> Result<()>;
}

/// 默认未配置回收站端口：显式报错，防止在缺少平台适配器时静默永久删除用户数据。
#[derive(Clone, Copy, Debug, Default)]
pub struct UnconfiguredTrashPort;

impl WorkspaceTrashPort for UnconfiguredTrashPort {
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        bail!(
            "no workspace trash port configured; refusing to delete '{}'",
            path.display()
        )
    }
}

/// 隔离目录回收站端口：将待删除条目原子移动到指定隔离目录中，用于测试或沙箱环境。
#[derive(Debug)]
pub struct DirectoryTrashPort {
    trash_dir: PathBuf,
    counter: AtomicU64,
}

impl DirectoryTrashPort {
    /// 构造基于指定隔离目录的回收站端口。
    #[must_use]
    pub fn new(trash_dir: PathBuf) -> Self {
        Self {
            trash_dir,
            counter: AtomicU64::new(1),
        }
    }

    /// 返回隔离回收站目录路径。
    #[must_use]
    pub fn trash_dir(&self) -> &Path {
        &self.trash_dir
    }
}

impl WorkspaceTrashPort for DirectoryTrashPort {
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        fs::create_dir_all(&self.trash_dir).with_context(|| {
            format!(
                "failed to create isolated trash directory '{}'",
                self.trash_dir.display()
            )
        })?;
        let seq = self.counter.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_owned());
        let target = self.trash_dir.join(format!("{seq}-{file_name}"));
        fs::rename(path, &target).with_context(|| {
            format!(
                "failed to move '{}' into isolated trash '{}'",
                path.display(),
                target.display()
            )
        })
    }
}

/// 工作区新建条目类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceCreateKind {
    File,
    Directory,
}

/// 经过边界与重名检查的新建计划；新建文件严格写入零字节。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCreatePlan {
    pub root: PathBuf,
    pub path: PathBuf,
    pub kind: WorkspaceCreateKind,
}

impl WorkspaceCreatePlan {
    /// 执行原子新建：文件严格零字节（`create_new(true)`），目录调用 `create_dir`。
    pub fn execute(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| anyhow!("created path has no parent"))?;
        let resolved_parent = normalize_workspace_path(parent);
        ensure_within_root(&self.root, &resolved_parent, "creation parent")?;
        if self.path.exists() {
            bail!("destination already exists: '{}'", self.path.display());
        }
        match self.kind {
            WorkspaceCreateKind::File => {
                // 严格遵守 AGENTS.md：新建文件保持零内容（0 字节），打开后首帧即可编辑。
                let file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&self.path)
                    .with_context(|| format!("failed to create file '{}'", self.path.display()))?;
                file.sync_all()?;
            }
            WorkspaceCreateKind::Directory => {
                fs::create_dir(&self.path).with_context(|| {
                    format!("failed to create directory '{}'", self.path.display())
                })?;
            }
        }
        Ok(())
    }

    /// 撤销新建：仅在文件仍保持零字节或目录仍为空且非符号链接时移除。
    pub fn undo(&self) -> Result<()> {
        let metadata = fs::symlink_metadata(&self.path)
            .with_context(|| format!("created path no longer exists: '{}'", self.path.display()))?;
        if metadata.file_type().is_symlink() {
            bail!("created path was replaced by a symbolic link");
        }
        match self.kind {
            WorkspaceCreateKind::File => {
                if !metadata.is_file() || metadata.len() != 0 {
                    bail!("created file has changed and cannot be removed safely");
                }
                fs::remove_file(&self.path)
                    .with_context(|| format!("failed to remove file '{}'", self.path.display()))
            }
            WorkspaceCreateKind::Directory => {
                if !metadata.is_dir() || fs::read_dir(&self.path)?.next().is_some() {
                    bail!("created directory is not empty and cannot be removed safely");
                }
                fs::remove_dir(&self.path).with_context(|| {
                    format!("failed to remove directory '{}'", self.path.display())
                })
            }
        }
    }
}

/// 规划工作区文件或目录新建操作。
pub fn plan_workspace_create(
    root: &Path,
    parent: &Path,
    name: &str,
    kind: WorkspaceCreateKind,
) -> Result<WorkspaceCreatePlan> {
    let root = normalize_workspace_path(root);
    let parent = normalize_workspace_path(parent);
    ensure_within_root(&root, &parent, "creation parent")?;
    let trimmed = name.trim();
    validate_single_component_name(trimmed)?;
    let path = parent.join(trimmed);
    if path.exists() {
        bail!("destination already exists: '{}'", path.display());
    }
    Ok(WorkspaceCreatePlan { root, path, kind })
}

/// 经过边界检查的重命名或移动计划。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceMovePlan {
    pub root: PathBuf,
    pub source: PathBuf,
    pub destination: PathBuf,
}

impl WorkspaceMovePlan {
    /// 生成撤销用的反向移动计划。
    #[must_use]
    pub fn reversed(&self) -> Self {
        Self {
            root: self.root.clone(),
            source: self.destination.clone(),
            destination: self.source.clone(),
        }
    }

    /// 执行磁盘重命名/移动，并在执行瞬间重新校验工作区根边界与目标状态。
    ///
    /// 源与目标都要重新解析父目录并保持末级链接身份；普通文件使用硬链接实现绝不覆盖的原子落位，
    /// Windows 大小写重命名则显式走 `rename`，避免 `path_identity_eq` 误判为目标已存在。
    pub fn execute(&self) -> Result<()> {
        let canonical_root = fs::canonicalize(&self.root).with_context(|| {
            format!("failed to resolve workspace root '{}'", self.root.display())
        })?;
        let source = canonicalize_parent_preserving_leaf(&self.source)?;
        if !path_identity_is_within(&source, &canonical_root) {
            bail!("source escapes the workspace root: '{}'", source.display());
        }
        if path_identity_eq(&source, &canonical_root) {
            bail!("the workspace root cannot be moved");
        }
        let source_meta = match fs::symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                bail!("source no longer exists: '{}'", source.display());
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to inspect source '{}'", source.display()));
            }
        };
        if is_symlink_or_reparse(&source_meta) {
            bail!("symbolic links cannot be moved from the workspace");
        }

        let destination = canonicalize_parent_preserving_leaf(&self.destination)?;
        if !path_identity_is_within(&destination, &canonical_root) {
            bail!(
                "destination escapes the workspace root: '{}'",
                destination.display()
            );
        }
        if path_identity_eq(&destination, &canonical_root) {
            bail!(
                "destination cannot replace the workspace root: '{}'",
                destination.display()
            );
        }
        let case_only_rename = is_windows_case_only_rename(&source, &destination);
        if source_meta.is_dir()
            && !case_only_rename
            && path_identity_is_within(&destination, &source)
        {
            bail!(
                "a directory cannot be moved into itself: '{}'",
                self.destination.display()
            );
        }

        ensure_move_destination_available(&destination, &source, case_only_rename)?;
        if case_only_rename {
            return fs::rename(&source, &destination).with_context(|| {
                format!(
                    "failed to rename '{}' to '{}'",
                    source.display(),
                    destination.display()
                )
            });
        }
        if source_meta.is_file() {
            return move_regular_file_no_overwrite(&source, &destination);
        }
        fs::rename(&source, &destination).with_context(|| {
            format!(
                "failed to move '{}' to '{}'",
                source.display(),
                destination.display()
            )
        })
    }
}

/// 规划同目录重命名操作（仅接受单个文件名组件，拒绝跨目录分隔符）。
pub fn plan_workspace_rename(
    root: &Path,
    source: &Path,
    new_name: &str,
) -> Result<WorkspaceMovePlan> {
    let trimmed = new_name.trim();
    validate_single_component_name(trimmed)?;
    let normalized_source = canonicalize_parent_preserving_leaf(source)?;
    let parent = normalized_source
        .parent()
        .ok_or_else(|| anyhow!("rename source has no parent directory"))?;
    plan_workspace_move(root, &normalized_source, &parent.join(trimmed))
}

/// 规划工作区范围内的文件/目录移动或重命名操作。
pub fn plan_workspace_move(
    root: &Path,
    source: &Path,
    destination: &Path,
) -> Result<WorkspaceMovePlan> {
    let root = normalize_workspace_path(root);
    let source = canonicalize_parent_preserving_leaf(source)?;
    ensure_within_root(&root, &source, "source")?;
    if paths_match(&source, &root) {
        bail!("the workspace root cannot be moved");
    }
    let metadata = fs::symlink_metadata(&source)
        .with_context(|| format!("failed to inspect source '{}'", source.display()))?;
    if metadata.file_type().is_symlink() {
        bail!("symbolic links cannot be moved from the workspace");
    }
    let dest_parent = destination
        .parent()
        .ok_or_else(|| anyhow!("destination has no parent directory"))?;
    let resolved_dest_parent = normalize_workspace_path(dest_parent);
    ensure_within_root(&root, &resolved_dest_parent, "destination parent")?;
    let dest_name = destination
        .file_name()
        .ok_or_else(|| anyhow!("destination has no file name"))?;
    let destination = resolved_dest_parent.join(dest_name);
    // Windows 大小写重命名会命中原目录项，只有路径身份相同且名称确实变化时才放行。
    let case_only_rename = is_windows_case_only_rename(&source, &destination);
    if destination.exists() && !case_only_rename {
        bail!("destination already exists: '{}'", destination.display());
    }
    if path_is_within(&destination, &source) && !case_only_rename {
        bail!("a directory cannot be moved into itself");
    }
    Ok(WorkspaceMovePlan {
        root,
        source,
        destination,
    })
}

/// 经过符号链接与根目录边界检查的删除计划。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceDeletePlan {
    pub root: PathBuf,
    pub workspace_path: PathBuf,
    pub path: PathBuf,
}

impl WorkspaceDeletePlan {
    /// 通过注入的 `WorkspaceTrashPort` 执行安全删除，执行前再次校验根目录边界与非符号链接约束。
    pub fn execute(&self, trash: &dyn WorkspaceTrashPort) -> Result<()> {
        let root = normalize_workspace_path(&self.root);
        let path = canonicalize_parent_preserving_leaf(&self.path)?;
        ensure_within_root(&root, &path, "deletion target")?;
        if paths_match(&path, &root) {
            bail!("the workspace root cannot be deleted");
        }
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("failed to inspect deletion target '{}'", path.display()))?;
        if metadata.file_type().is_symlink() {
            bail!("symbolic links cannot be deleted from the workspace");
        }
        trash
            .move_to_trash(&path)
            .with_context(|| format!("failed to move '{}' to the trash", path.display()))
    }
}

/// 规划工作区删除操作：保留末级链接身份检测，并在文件消失前固定同步用的真实路径。
pub fn plan_workspace_delete(root: &Path, path: &Path) -> Result<WorkspaceDeletePlan> {
    let root = normalize_workspace_path(root);
    let resolved = canonicalize_parent_preserving_leaf(path)?;
    ensure_within_root(&root, &resolved, "deletion target")?;
    if paths_match(&resolved, &root) {
        bail!("the workspace root cannot be deleted");
    }
    let metadata = fs::symlink_metadata(&resolved)
        .with_context(|| format!("failed to inspect deletion target '{}'", resolved.display()))?;
    if metadata.file_type().is_symlink() {
        bail!("symbolic links cannot be deleted from the workspace");
    }
    if !metadata.is_file() && !metadata.is_dir() {
        bail!("deletion target is not a regular file or directory");
    }
    Ok(WorkspaceDeletePlan {
        root,
        workspace_path: resolved.clone(),
        path: resolved,
    })
}

/// 判断是否为 Windows 下仅大小写变化的重命名；完全相同的路径仍按已存在处理。
fn is_windows_case_only_rename(source: &Path, destination: &Path) -> bool {
    cfg!(windows) && source != destination && path_identity_eq(source, destination)
}

/// 同时识别所有平台的符号链接与 Windows 重解析点（junction/挂载点）。
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 执行移动前的目标校验：目标必须不存在；大小写重命名仅允许指向同一个既有条目。
fn ensure_move_destination_available(
    destination: &Path,
    source: &Path,
    case_only_rename: bool,
) -> Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(metadata) => {
            if !case_only_rename {
                bail!("destination already exists: '{}'", destination.display());
            }
            if is_symlink_or_reparse(&metadata) {
                bail!("symbolic links cannot be replaced in the workspace");
            }
            let source_canonical = fs::canonicalize(source)
                .with_context(|| format!("failed to resolve source '{}'", source.display()))?;
            let destination_canonical = fs::canonicalize(destination).with_context(|| {
                format!("failed to resolve destination '{}'", destination.display())
            })?;
            if source_canonical != destination_canonical {
                bail!("destination already exists: '{}'", destination.display());
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("failed to inspect destination '{}'", destination.display())),
    }
}

/// 以硬链接实现普通文件的独占移动，确保不覆盖并发出现的同名目标。
///
/// 链接成功后删除源路径；仅在跨卷或文件系统不支持硬链接时，重新确认目标不存在后才回退到 `rename`。
fn move_regular_file_no_overwrite(source: &Path, destination: &Path) -> Result<()> {
    match fs::hard_link(source, destination) {
        Ok(()) => {
            if let Err(error) = fs::remove_file(source) {
                // 删除源失败时撤销刚建立的链接，避免留下重复文件条目。
                let _ = fs::remove_file(destination);
                return Err(error).with_context(|| {
                    format!(
                        "failed to remove source '{}' after linking to '{}'",
                        source.display(),
                        destination.display()
                    )
                });
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            bail!("destination already exists: '{}'", destination.display())
        }
        Err(error) if is_link_fallback_error(&error) => {
            // 回退 rename 前再次确认目标未出现，缩小 Windows 上 rename 覆盖窗口。
            match fs::symlink_metadata(destination) {
                Ok(_) => bail!("destination already exists: '{}'", destination.display()),
                Err(meta_error) if meta_error.kind() == io::ErrorKind::NotFound => {}
                Err(meta_error) => {
                    return Err(meta_error).with_context(|| {
                        format!("failed to inspect destination '{}'", destination.display())
                    });
                }
            }
            fs::rename(source, destination).with_context(|| {
                format!(
                    "failed to move '{}' to '{}'",
                    source.display(),
                    destination.display()
                )
            })
        }
        Err(error) => Err(error).with_context(|| {
            format!(
                "failed to move '{}' to '{}'",
                source.display(),
                destination.display()
            )
        }),
    }
}

/// 判断硬链接失败是否属于跨卷或文件系统不支持链接，可用于目标未存在时的安全回退。
fn is_link_fallback_error(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::CrossesDevices | io::ErrorKind::Unsupported
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        // Windows 部分文件系统以 ERROR_INVALID_FUNCTION / ERROR_NOT_SAME_DEVICE / ERROR_NOT_SUPPORTED 拒绝链接。
        matches!(error.raw_os_error(), Some(1 | 17 | 50))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn ensure_within_root(root: &Path, path: &Path, label: &str) -> Result<()> {
    if !path_is_within(path, root) {
        bail!("{label} escapes the workspace root: '{}'", path.display());
    }
    Ok(())
}

fn validate_single_component_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("name must not be empty");
    }
    let mut components = Path::new(name).components();
    let Some(Component::Normal(file_name)) = components.next() else {
        bail!("name must contain one file-system component");
    };
    if components.next().is_some() || file_name.is_empty() {
        bail!("name must contain one file-system component");
    }
    if name.contains('/') || name.contains('\\') {
        bail!("name must not contain path separators");
    }
    Ok(())
}
