// @author kongweiguang

use std::{
    fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use tempfile::Builder;
use thiserror::Error;

#[cfg(unix)]
use std::fs::File;

/// The stable stage at which an atomic write failed, for UI mapping to actionable errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AtomicWriteStage {
    /// Validate the target path.
    ValidateTarget,
    /// Read existing file metadata.
    InspectTarget,
    /// Create a temporary file in the target directory.
    CreateTemporary,
    /// Inherit existing file permissions.
    ApplyPermissions,
    /// Write all contents.
    WriteContents,
    /// Flush user-space buffers.
    FlushContents,
    /// Sync temporary file contents to the storage device.
    SyncTemporary,
    /// Atomically replace the target directory entry.
    PersistTemporary,
    /// Sync the replaced target file.
    SyncPersisted,
    /// Sync parent directory metadata.
    SyncDirectory,
    /// Re-read the target after the save completes and verify all bytes.
    VerifyPersisted,
}

impl fmt::Display for AtomicWriteStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::ValidateTarget => "validate-target",
            Self::InspectTarget => "inspect-target",
            Self::CreateTemporary => "create-temporary",
            Self::ApplyPermissions => "apply-permissions",
            Self::WriteContents => "write-contents",
            Self::FlushContents => "flush-contents",
            Self::SyncTemporary => "sync-temporary",
            Self::PersistTemporary => "persist-temporary",
            Self::SyncPersisted => "sync-persisted",
            Self::SyncDirectory => "sync-directory",
            Self::VerifyPersisted => "verify-persisted",
        };
        formatter.write_str(label)
    }
}

impl AtomicWriteStage {
    /// When a failure occurs after the atomic replacement completes, the target file may already contain the new content.
    pub fn target_may_have_changed(self) -> bool {
        matches!(
            self,
            Self::SyncPersisted | Self::SyncDirectory | Self::VerifyPersisted
        )
    }
}

/// Atomic write error, preserving the failed stage, target path, and underlying error chain.
#[derive(Debug, Error)]
#[error("原子写入 {path:?} 在 {stage} 阶段失败: {source}")]
pub struct AtomicWriteError {
    path: PathBuf,
    stage: AtomicWriteStage,
    #[source]
    source: io::Error,
}

impl AtomicWriteError {
    fn new(path: &Path, stage: AtomicWriteStage, source: io::Error) -> Self {
        Self {
            path: path.to_path_buf(),
            stage,
            source,
        }
    }

    /// Returns the failed stage.
    pub fn stage(&self) -> AtomicWriteStage {
        self.stage
    }

    /// Returns the original target path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns whether the atomic replacement had already completed when the failure occurred.
    pub fn target_may_have_changed(&self) -> bool {
        self.stage.target_may_have_changed()
    }
}

/// Performs write, sync, and atomic replacement in the target file's directory.
///
/// The temporary file and the target file are on the same file system. Failures before
/// `PersistTemporary` leave the existing target unchanged; post-replacement durable sync
/// can still fail, so callers must distinguish via
/// [`AtomicWriteError::target_may_have_changed`] and refresh the on-disk baseline. When the
/// target exists, its permissions are inherited.
pub fn atomic_write(path: impl AsRef<Path>, contents: &[u8]) -> Result<(), AtomicWriteError> {
    atomic_write_with_stage_hook(path.as_ref(), contents, |_| Ok(()))
}

/// Reopens the target after atomic replacement and verifies byte by byte; only a matching read-back may commit the new document baseline.
pub fn atomic_write_verified(
    path: impl AsRef<Path>,
    contents: &[u8],
) -> Result<(), AtomicWriteError> {
    let path = path.as_ref();
    atomic_write(path, contents)?;
    let persisted = fs::read(path)
        .map_err(|error| AtomicWriteError::new(path, AtomicWriteStage::VerifyPersisted, error))?;
    if persisted != contents {
        return Err(AtomicWriteError::new(
            path,
            AtomicWriteStage::VerifyPersisted,
            io::Error::new(
                io::ErrorKind::InvalidData,
                "persisted bytes differ from the save snapshot",
            ),
        ));
    }
    Ok(())
}

fn atomic_write_with_stage_hook(
    path: &Path,
    contents: &[u8],
    mut before_stage: impl FnMut(AtomicWriteStage) -> io::Result<()>,
) -> Result<(), AtomicWriteError> {
    run_stage_hook(path, AtomicWriteStage::ValidateTarget, &mut before_stage)?;
    if path.file_name().is_none() {
        return Err(AtomicWriteError::new(
            path,
            AtomicWriteStage::ValidateTarget,
            io::Error::new(io::ErrorKind::InvalidInput, "目标路径缺少文件名"),
        ));
    }

    let parent = path
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    run_stage_hook(path, AtomicWriteStage::InspectTarget, &mut before_stage)?;
    let existing_permissions = match fs::metadata(path) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(AtomicWriteError::new(
                path,
                AtomicWriteStage::InspectTarget,
                error,
            ));
        }
    };

    run_stage_hook(path, AtomicWriteStage::CreateTemporary, &mut before_stage)?;
    let mut temporary = Builder::new()
        .prefix(".gmark-save-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|error| AtomicWriteError::new(path, AtomicWriteStage::CreateTemporary, error))?;

    if let Some(permissions) = existing_permissions {
        run_stage_hook(path, AtomicWriteStage::ApplyPermissions, &mut before_stage)?;
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(|error| {
                AtomicWriteError::new(path, AtomicWriteStage::ApplyPermissions, error)
            })?;
    }

    run_stage_hook(path, AtomicWriteStage::WriteContents, &mut before_stage)?;
    temporary
        .as_file_mut()
        .write_all(contents)
        .map_err(|error| AtomicWriteError::new(path, AtomicWriteStage::WriteContents, error))?;
    run_stage_hook(path, AtomicWriteStage::FlushContents, &mut before_stage)?;
    temporary
        .as_file_mut()
        .flush()
        .map_err(|error| AtomicWriteError::new(path, AtomicWriteStage::FlushContents, error))?;
    run_stage_hook(path, AtomicWriteStage::SyncTemporary, &mut before_stage)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| AtomicWriteError::new(path, AtomicWriteStage::SyncTemporary, error))?;

    run_stage_hook(path, AtomicWriteStage::PersistTemporary, &mut before_stage)?;
    let persisted = temporary.persist(path).map_err(|error| {
        AtomicWriteError::new(path, AtomicWriteStage::PersistTemporary, error.error)
    })?;
    run_stage_hook(path, AtomicWriteStage::SyncPersisted, &mut before_stage)?;
    persisted
        .sync_all()
        .map_err(|error| AtomicWriteError::new(path, AtomicWriteStage::SyncPersisted, error))?;

    run_stage_hook(path, AtomicWriteStage::SyncDirectory, &mut before_stage)?;
    sync_parent_directory(parent, path)
}

fn run_stage_hook(
    path: &Path,
    stage: AtomicWriteStage,
    before_stage: &mut impl FnMut(AtomicWriteStage) -> io::Result<()>,
) -> Result<(), AtomicWriteError> {
    before_stage(stage).map_err(|error| AtomicWriteError::new(path, stage, error))
}

#[cfg(unix)]
fn sync_parent_directory(parent: &Path, target: &Path) -> Result<(), AtomicWriteError> {
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| AtomicWriteError::new(target, AtomicWriteStage::SyncDirectory, error))
}

#[cfg(not(unix))]
fn sync_parent_directory(_parent: &Path, _target: &Path) -> Result<(), AtomicWriteError> {
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/atomic_save.rs"]
mod tests;
