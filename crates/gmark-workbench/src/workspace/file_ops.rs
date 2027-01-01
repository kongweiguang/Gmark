// @author kongweiguang

//! Workplace security file operations (creating zero-byte files/directories, renaming, moving, and deleting via controlled reclaim).
//!
//! Key engineering constraints:
//! - Strictly follow `AGENTS.md`: New files should remain empty (0 bytes); Deleted
//!   `WorkspaceTrashPort` injected into the system should be processed in background tasks. It is
//!   strictly prohibited to touch the real system recycle bin during testing.
//! - All operations are validated within the boundary of the canonical workspace, and symbolic link escapes are rejected.
//! - The entire `PaneTree` synchronization logic is located at `pane_sync.rs`, and is unified and re-exported through this module.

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
    canonicalize_parent_preserving_leaf, is_symlink_or_junction, normalize_workspace_path,
    path_identity_eq, path_identity_is_within, path_is_within, paths_match,
};

/// Reclaim port deletion: The production shell injects the platform reclaim adapter. Headless testing injects into the isolation directory port without affecting the user's reclaim station.
pub trait WorkspaceTrashPort: Send + Sync {
    /// The target files or directories that have passed the validation and verification of symbolic links will be moved to the recycle bin.
    fn move_to_trash(&self, path: &Path) -> Result<()>;
}

/// No reclamation port is configured by default: an explicit error message will be displayed to prevent the silent permanent deletion of user data in case the platform adapter is missing.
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

/// Isolated directory reclaim port: Move the entries to be deleted to the specified isolated directory for testing or sandbox environments.
#[derive(Debug)]
pub struct DirectoryTrashPort {
    trash_dir: PathBuf,
    counter: AtomicU64,
}

impl DirectoryTrashPort {
    /// Create a reclamation port based on the specified isolation directory.
    #[must_use]
    pub fn new(trash_dir: PathBuf) -> Self {
        Self {
            trash_dir,
            counter: AtomicU64::new(1),
        }
    }

    /// Return the path to the isolated reclaim directory.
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

/// New entry type in the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceCreateKind {
    File,
    Directory,
}

/// A new plan created after checking for boundary and duplicate names; the newly created file is strictly filled with zero bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCreatePlan {
    pub root: PathBuf,
    pub path: PathBuf,
    pub kind: WorkspaceCreateKind,
}

impl WorkspaceCreatePlan {
    /// Atomic creation execution: The file is created with zero bytes (`create_new(true)`); directories are created using `create_dir`.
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
                // Strictly follow the rules defined in AGENTS.md: New files should contain zero bytes of content. Once opened, the first frame can be edited immediately.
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

    /// Undo creation: Only removes the file if it still contains zero bytes, or the directory is empty and not a symbolic link.
    pub fn undo(&self) -> Result<()> {
        let metadata = fs::symlink_metadata(&self.path)
            .with_context(|| format!("created path no longer exists: '{}'", self.path.display()))?;
        if is_symlink_or_junction(&metadata) {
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

/// Plan the creation of files or directories in the workspace.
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

/// Renaming or moving a plan that requires boundary checking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceMovePlan {
    pub root: PathBuf,
    pub source: PathBuf,
    pub destination: PathBuf,
}

impl WorkspaceMovePlan {
    /// Generate a reverse movement plan for undoing.
    #[must_use]
    pub fn reversed(&self) -> Self {
        Self {
            root: self.root.clone(),
            source: self.destination.clone(),
            destination: self.source.clone(),
        }
    }

    /// Perform disk renaming/moving, and immediately after the operation, validate the root boundary of the workspace again.
    ///
    /// Both the source and target directories need to re-parse the parent directory and maintain
    /// the final link status. For ordinary files, hard links are used to achieve an atomic
    /// placement without overwriting. In Windows, uppercase naming conventions use `rename`
    /// explicitly to avoid misjudgment that the target already exists.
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
        if is_symlink_or_junction(&source_meta) {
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
        // Use platform-level atomic overwrite primitives to move files or directories in one step,
        // eliminating the window where hard links and remove_file operations may cause loss of new
        // version data during concurrent saving.
        match gmark_file_platform::rename_noreplace(&source, &destination) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                bail!("destination already exists: '{}'", destination.display())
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
}

/// Planning and renaming of directories (only allows changes to a single file name component; cross-directory delimiters are not allowed).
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

/// Plan the movement or renaming of files/directories within the workspace.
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
    if is_symlink_or_junction(&metadata) {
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
    // In Windows, renaming a file will create a new entry in the directory. The rename operation is only allowed if both the path and the name of the file remain unchanged.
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

/// A deletion plan that involves symbolic links and boundary checks for the root directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceDeletePlan {
    pub root: PathBuf,
    pub workspace_path: PathBuf,
    pub path: PathBuf,
}

impl WorkspaceDeletePlan {
    /// Execute the secure deletion by injecting `WorkspaceTrashPort`; before execution, verify again whether the root directory boundary complies with the non-symbolic link constraints.
    pub fn execute(&self, trash: &dyn WorkspaceTrashPort) -> Result<()> {
        let root = normalize_workspace_path(&self.root);
        let path = canonicalize_parent_preserving_leaf(&self.path)?;
        ensure_within_root(&root, &path, "deletion target")?;
        if paths_match(&path, &root) {
            bail!("the workspace root cannot be deleted");
        }
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("failed to inspect deletion target '{}'", path.display()))?;
        if is_symlink_or_junction(&metadata) {
            bail!("symbolic links cannot be deleted from the workspace");
        }
        trash
            .move_to_trash(&path)
            .with_context(|| format!("failed to move '{}' to the trash", path.display()))
    }
}

/// Workplace deletion operation: Retains the last-level link identity detection and fixes the real path used for synchronization before the files are deleted.
pub fn plan_workspace_delete(root: &Path, path: &Path) -> Result<WorkspaceDeletePlan> {
    let root = normalize_workspace_path(root);
    let resolved = canonicalize_parent_preserving_leaf(path)?;
    ensure_within_root(&root, &resolved, "deletion target")?;
    if paths_match(&resolved, &root) {
        bail!("the workspace root cannot be deleted");
    }
    let metadata = fs::symlink_metadata(&resolved)
        .with_context(|| format!("failed to inspect deletion target '{}'", resolved.display()))?;
    if is_symlink_or_junction(&metadata) {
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

/// It determines whether the renaming is a case-sensitive operation in Windows environment. If the path remains identical, it will still be treated as an existing file.
fn is_windows_case_only_rename(source: &Path, destination: &Path) -> bool {
    cfg!(windows) && source != destination && path_identity_eq(source, destination)
}

/// Validate the target before execution: The target must not exist yet; case-sensitive renaming is only allowed for pointing to the same existing entry.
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
            if is_symlink_or_junction(&metadata) {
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
