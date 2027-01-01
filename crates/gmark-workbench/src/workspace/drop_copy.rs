// @author kongweiguang

//! Safe external file/directory drag-drop copy module.
//!
//! Pure filesystem operations with zero `.unwrap()` / `.expect()`; never follows symlinks or reparse points, refuses to copy a directory into itself or its descendants,
//! and deterministically generates unique names on conflict, never overwriting existing user files.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::paths::{
    canonicalize_path_for_io, is_symlink_or_junction, path_identity_eq, path_identity_is_within,
};

/// Monotonic counter for temp file naming in same-batch/concurrent external copies, ensuring temp files never collide.
static COPY_TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Upper bound on conflict retries for top-level exclusive creation, avoiding infinite loops under extreme concurrency.
const TOP_LEVEL_CONFLICT_RETRIES: usize = 32;

/// Entries actively skipped during external drag-drop copy; each variant retains the source path that triggered the skip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalDropSkip {
    /// The target directory equals or lies inside the source directory; continuing would cause recursion.
    SameOrDescendantTarget { source: PathBuf },
    /// A symlink, junction, mount point, or other Windows reparse point was encountered.
    SymlinkOrReparseSkipped { source: PathBuf },
    /// The source path does not exist.
    MissingSource { source: PathBuf },
    /// The canonicalized subdirectory escapes the source root or unexpectedly coincides with the root.
    OutsideSourceRoot { source: PathBuf },
    /// A special file type that is neither a regular file nor a directory.
    UnsupportedFileType { source: PathBuf },
}

/// Result report of an external drag-drop copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalDropCopyReport {
    pub copied: Vec<PathBuf>,
    pub renamed: Vec<(PathBuf, PathBuf)>,
    pub skipped: Vec<ExternalDropSkip>,
    /// Each failed source path with a displayable reason; partial failures inside a directory do not interrupt other sibling entries.
    pub failed: Vec<(PathBuf, String)>,
}

/// Fatal errors of external drag-drop copy (invalid target directory, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalDropCopyError {
    TargetNotDirectory(PathBuf),
    TargetMissing(PathBuf),
    IoError(String),
}

impl std::fmt::Display for ExternalDropCopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TargetNotDirectory(path) => {
                write!(f, "target is not a directory: '{}'", path.display())
            }
            Self::TargetMissing(path) => {
                write!(f, "target directory does not exist: '{}'", path.display())
            }
            Self::IoError(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for ExternalDropCopyError {}

impl ExternalDropSkip {
    /// Return the source path that produced this skip entry, shared by structured logging and the localized summary.
    fn source(&self) -> &Path {
        match self {
            Self::SameOrDescendantTarget { source }
            | Self::SymlinkOrReparseSkipped { source }
            | Self::MissingSource { source }
            | Self::OutsideSourceRoot { source }
            | Self::UnsupportedFileType { source } => source,
        }
    }

    /// Return the localized reason without the path; the summary appends the path uniformly, avoiding duplicate concatenation in each variant.
    fn reason(&self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::SameOrDescendantTarget { .. }, true) => "目标目录与源目录相同或位于源目录内",
            (Self::SameOrDescendantTarget { .. }, false) => {
                "target is the source directory or one of its descendants"
            }
            (Self::SymlinkOrReparseSkipped { .. }, true) => "符号链接或重解析点已跳过",
            (Self::SymlinkOrReparseSkipped { .. }, false) => {
                "symbolic link or reparse point skipped"
            }
            (Self::MissingSource { .. }, true) => "源路径不存在",
            (Self::MissingSource { .. }, false) => "source does not exist",
            (Self::OutsideSourceRoot { .. }, true) => "解析后的目录超出源根目录范围",
            (Self::OutsideSourceRoot { .. }, false) => "resolved directory escapes the source root",
            (Self::UnsupportedFileType { .. }, true) => "不支持的文件类型",
            (Self::UnsupportedFileType { .. }, false) => "unsupported file type",
        }
    }
}

/// Format the structured copy report as a sidebar notification; returns `None` when there is nothing displayable.
///
/// Both skips and failures escalate to warnings; with multiple problems the first failure is preferred, otherwise the first skip reason is shown.
#[must_use]
pub fn format_drop_copy_notice(
    report: &ExternalDropCopyReport,
    chinese: bool,
) -> Option<(bool, String)> {
    if report.copied.is_empty()
        && report.renamed.is_empty()
        && report.skipped.is_empty()
        && report.failed.is_empty()
    {
        return None;
    }

    let copied = report.copied.len();
    let renamed = report.renamed.len();
    if report.skipped.is_empty() && report.failed.is_empty() {
        let mut message = if chinese {
            format!("已复制 {copied} 项到工作区")
        } else {
            format!("Copied {} to workspace", english_item_count(copied))
        };
        if renamed > 0 {
            if chinese {
                message.push_str(&format!("（重命名 {renamed} 项）"));
            } else {
                message.push_str(&format!(" ({renamed} renamed)"));
            }
        }
        return Some((false, message));
    }

    let mut message = if chinese {
        format!(
            "复制完成：成功 {copied} 项，跳过 {} 项，失败 {} 项",
            report.skipped.len(),
            report.failed.len()
        )
    } else {
        let failed = format!(
            "{} {}",
            report.failed.len(),
            if report.failed.len() == 1 {
                "failure"
            } else {
                "failures"
            }
        );
        format!(
            "Copy finished: {} copied, {} skipped, {failed}",
            english_item_count(copied),
            english_item_count(report.skipped.len())
        )
    };
    if renamed > 0 {
        if chinese {
            message.push_str(&format!("，重命名 {renamed} 项"));
        } else {
            message.push_str(&format!(", {renamed} renamed"));
        }
    }

    let first_issue = report
        .failed
        .first()
        .map(|(source, reason)| (source.as_path(), reason.as_str()))
        .or_else(|| {
            report
                .skipped
                .first()
                .map(|skip| (skip.source(), skip.reason(chinese)))
        });
    if let Some((source, reason)) = first_issue {
        let source = if source.as_os_str().is_empty() {
            if chinese {
                "<空路径>".to_owned()
            } else {
                "<empty path>".to_owned()
            }
        } else {
            source.display().to_string()
        };
        if chinese {
            message.push_str(&format!("。首个问题：{source}：{reason}"));
        } else {
            message.push_str(&format!(". First issue: {source}: {reason}"));
        }
    }
    Some((true, message))
}

/// Generate an English item-count label, avoiding `1 items` in notifications.
fn english_item_count(count: usize) -> String {
    format!("{count} {}", if count == 1 { "item" } else { "items" })
}

/// Resolve the drop target directory from the hovered row.
///
/// - Hovering a directory row: use it only when it lies inside the workspace root, otherwise fall back to the workspace root;
/// - Hovering a file row: the target is its parent directory (clamped inside the workspace root);
/// - Hovering no row: the target is the workspace root.
#[must_use]
pub fn resolve_drop_target_dir(
    workspace_root: &Path,
    hovered_path: Option<&Path>,
    hovered_is_dir: bool,
) -> PathBuf {
    let Some(path) = hovered_path else {
        return workspace_root.to_path_buf();
    };
    if hovered_is_dir {
        // Directory rows must also be constrained by the workspace root, preventing hovering an external path from dragging the copy target outside the workspace.
        if path_identity_is_within(path, workspace_root) {
            return path.to_path_buf();
        }
        return workspace_root.to_path_buf();
    }
    path.parent()
        .filter(|parent| path_identity_is_within(parent, workspace_root))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| workspace_root.to_path_buf())
}

/// Safely copy an external path into a target directory inside the workspace.
///
/// Canonicalizes both the workspace root and the target directory, rejecting targets that are themselves symlinks/reparse points or escape the workspace root after canonicalization,
/// then reuses the underlying copy implementation to preserve all conflict-naming and partial-failure semantics.
pub fn copy_external_paths_to_workspace_dir(
    workspace_root: &Path,
    sources: &[PathBuf],
    target_dir: &Path,
) -> Result<ExternalDropCopyReport, ExternalDropCopyError> {
    let canonical_root = canonicalize_path_for_io(workspace_root).map_err(|error| {
        ExternalDropCopyError::IoError(format!(
            "failed to canonicalize workspace root '{}': {error}",
            workspace_root.display()
        ))
    })?;
    let canonical_target = validate_target_directory(target_dir)?;
    if !path_identity_is_within(&canonical_target, &canonical_root) {
        return Err(ExternalDropCopyError::IoError(format!(
            "target directory '{}' escapes the workspace root '{}'",
            target_dir.display(),
            workspace_root.display()
        )));
    }
    copy_external_paths_to_dir(sources, &canonical_target)
}

/// Validate that the copy target exists, is itself not a symlink/reparse point, and is a directory; return the canonical path.
fn validate_target_directory(target_dir: &Path) -> Result<PathBuf, ExternalDropCopyError> {
    let metadata = fs::symlink_metadata(target_dir).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            ExternalDropCopyError::TargetMissing(target_dir.to_path_buf())
        } else {
            ExternalDropCopyError::IoError(format!(
                "failed to access target directory '{}': {error}",
                target_dir.display()
            ))
        }
    })?;
    if is_symlink_or_junction(&metadata) {
        return Err(ExternalDropCopyError::IoError(format!(
            "target directory is a symbolic link or reparse point: '{}'",
            target_dir.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(ExternalDropCopyError::TargetNotDirectory(
            target_dir.to_path_buf(),
        ));
    }
    canonicalize_path_for_io(target_dir).map_err(|error| {
        ExternalDropCopyError::IoError(format!(
            "failed to canonicalize target directory '{}': {error}",
            target_dir.display()
        ))
    })
}

/// Safely copy an external path into the target directory, returning a structured report.
///
/// On conflict, generate unique names in the form `foo (copy).md`, `foo (copy 2).md`, or `.agents (copy)`;
/// all I/O keeps canonical/verbatim paths, directory recursion never follows any reparse point, and partial failures are recorded per entry.
pub fn copy_external_paths_to_dir(
    sources: &[PathBuf],
    target_dir: &Path,
) -> Result<ExternalDropCopyReport, ExternalDropCopyError> {
    // The target must already exist as a real directory; non-NotFound errors keep their reason and must not masquerade as "missing".
    let canonical_target = validate_target_directory(target_dir)?;

    let mut report = ExternalDropCopyReport::default();
    // All selected targets within the same batch have been reserved, ensuring that variations in case or failures do not cause conflicts.
    let mut reserved: Vec<PathBuf> = Vec::new();

    for source in sources {
        if source.as_os_str().is_empty() {
            report.skipped.push(ExternalDropSkip::MissingSource {
                source: source.clone(),
            });
            continue;
        }
        let source_meta = match fs::symlink_metadata(source) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                report.skipped.push(ExternalDropSkip::MissingSource {
                    source: source.clone(),
                });
                continue;
            }
            Err(error) => {
                report.failed.push((
                    source.clone(),
                    format!("failed to read source metadata: {error}"),
                ));
                continue;
            }
        };
        if is_symlink_or_junction(&source_meta) {
            report
                .skipped
                .push(ExternalDropSkip::SymlinkOrReparseSkipped {
                    source: source.clone(),
                });
            continue;
        }
        let canonical_source = match canonicalize_path_for_io(source) {
            Ok(path) => path,
            Err(error) => {
                report.failed.push((
                    source.clone(),
                    format!("failed to canonicalize source: {error}"),
                ));
                continue;
            }
        };

        if source_meta.is_dir() && path_identity_is_within(&canonical_target, &canonical_source) {
            report
                .skipped
                .push(ExternalDropSkip::SameOrDescendantTarget {
                    source: source.clone(),
                });
            continue;
        }

        let Some(file_name) = source.file_name() else {
            report.skipped.push(ExternalDropSkip::MissingSource {
                source: source.clone(),
            });
            continue;
        };
        let desired = canonical_target.join(file_name);
        let mut final_path =
            reserve_unique_destination(&desired, source_meta.is_dir(), &mut reserved);

        let copy_succeeded = if source_meta.is_dir() || source_meta.is_file() {
            copy_top_level_entry(
                &canonical_source,
                &desired,
                source_meta.is_dir(),
                &mut final_path,
                &mut reserved,
                &mut report,
            )
        } else {
            report.skipped.push(ExternalDropSkip::UnsupportedFileType {
                source: source.clone(),
            });
            continue;
        };

        if copy_succeeded && final_path != desired {
            report.renamed.push((desired, final_path));
        }
    }

    Ok(report)
}

/// Top-level entries have exclusive copy access: directories are denoted by `create_dir`, and files by `create_new`. In case of concurrency conflicts, the names are rechecked 32 times.
fn copy_top_level_entry(
    source: &Path,
    desired: &Path,
    is_dir: bool,
    final_path: &mut PathBuf,
    reserved: &mut Vec<PathBuf>,
    report: &mut ExternalDropCopyReport,
) -> bool {
    if is_dir {
        for _ in 0..TOP_LEVEL_CONFLICT_RETRIES {
            match fs::create_dir(&*final_path) {
                Ok(()) => {
                    return match copy_directory_recursive(source, source, final_path, report) {
                        Ok(()) => true,
                        Err(error) => {
                            report
                                .failed
                                .push((source.to_path_buf(), error.to_string()));
                            false
                        }
                    };
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    release_reserved_destination(reserved, final_path);
                    *final_path = reserve_unique_destination(desired, true, reserved);
                }
                Err(error) => {
                    report.failed.push((
                        source.to_path_buf(),
                        format!(
                            "failed to create target directory '{}': {error}",
                            final_path.display()
                        ),
                    ));
                    return false;
                }
            }
        }
        report.failed.push((
            source.to_path_buf(),
            format!(
                "failed to allocate a unique target directory for '{}'",
                desired.display()
            ),
        ));
        return false;
    }
    for _ in 0..TOP_LEVEL_CONFLICT_RETRIES {
        match copy_file_safe(source, final_path) {
            Ok(()) => {
                report.copied.push(final_path.clone());
                return true;
            }
            Err(error) if error.is_already_exists() => {
                release_reserved_destination(reserved, final_path);
                *final_path = reserve_unique_destination(desired, false, reserved);
            }
            Err(error) => {
                record_copy_file_error(source, final_path, error, report);
                return false;
            }
        }
    }
    report.failed.push((
        source.to_path_buf(),
        format!(
            "failed to allocate a unique destination for '{}'",
            desired.display()
        ),
    ));
    false
}

/// Recursively copy directories; `canonical_source_root` remains unchanged throughout the entire recursive tree structure. This is used to ensure that each subdirectory remains identical.
///
/// The caller is responsible for creating `target_dir` exclusively. If any one of the sub-items
/// fails to be created, only a report will be generated, and the process will continue as normal.
/// Only when the current directory itself cannot be read does an error message be sent back to the
/// caller.
fn copy_directory_recursive(
    source_dir: &Path,
    canonical_source_root: &Path,
    target_dir: &Path,
    report: &mut ExternalDropCopyReport,
) -> Result<(), io::Error> {
    report.copied.push(target_dir.to_path_buf());

    let entries = fs::read_dir(source_dir).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "failed to read source directory '{}': {error}",
                source_dir.display()
            ),
        )
    })?;
    for entry_result in entries {
        let entry = match entry_result {
            Ok(entry) => entry,
            Err(error) => {
                report.failed.push((
                    source_dir.to_path_buf(),
                    format!("failed to read a directory entry: {error}"),
                ));
                continue;
            }
        };
        let entry_path = entry.path();
        let meta = match fs::symlink_metadata(&entry_path) {
            Ok(meta) => meta,
            Err(error) => {
                report.failed.push((
                    entry_path,
                    format!("failed to read directory entry metadata: {error}"),
                ));
                continue;
            }
        };
        if is_symlink_or_junction(&meta) {
            report
                .skipped
                .push(ExternalDropSkip::SymlinkOrReparseSkipped { source: entry_path });
            continue;
        }
        let Some(name) = entry_path.file_name() else {
            report
                .failed
                .push((entry_path, "directory entry has no file name".to_owned()));
            continue;
        };
        let destination = target_dir.join(name);
        if meta.is_dir() {
            // Verifies canonical containment before recursion occurs. In addition to checking for redirection points, this approach also provides additional protection against escape attacks.
            let canonical_child = match canonicalize_path_for_io(&entry_path) {
                Ok(path) => path,
                Err(error) => {
                    report.failed.push((
                        entry_path,
                        format!("failed to canonicalize child directory: {error}"),
                    ));
                    continue;
                }
            };
            if !path_identity_is_within(&canonical_child, canonical_source_root)
                || path_identity_eq(&canonical_child, canonical_source_root)
            {
                report
                    .skipped
                    .push(ExternalDropSkip::OutsideSourceRoot { source: entry_path });
                continue;
            }
            // Subdirectories are also created using the create_dir function. If there is a failure, only the current entry will be recorded, and this will not affect any sibling items.
            if let Err(error) = fs::create_dir(&destination) {
                report.failed.push((
                    canonical_child,
                    format!(
                        "failed to create target directory '{}': {error}",
                        destination.display()
                    ),
                ));
                continue;
            }
            if let Err(error) = copy_directory_recursive(
                &canonical_child,
                canonical_source_root,
                &destination,
                report,
            ) {
                report.failed.push((canonical_child, error.to_string()));
            }
        } else if meta.is_file() {
            copy_file_and_record(&entry_path, &destination, report);
        } else {
            report
                .skipped
                .push(ExternalDropSkip::UnsupportedFileType { source: entry_path });
        }
    }
    Ok(())
}

/// Copy a file and immediately report whether the operation was successful, failed, or skipped. Then determine whether the renaming process was successful, so that the top-level entity can generate a proper report based on the results.
fn copy_file_and_record(
    source: &Path,
    destination: &Path,
    report: &mut ExternalDropCopyReport,
) -> bool {
    match copy_file_safe(source, destination) {
        Ok(()) => {
            report.copied.push(destination.to_path_buf());
            true
        }
        Err(error) => {
            record_copy_file_error(source, destination, error, report);
            false
        }
    }
}

/// Error messages related to single-file copying operations are recorded in a structured report. It's necessary to distinguish between cases where the operation is safely skipped and those where an I/O failure occurs.
fn record_copy_file_error(
    source: &Path,
    destination: &Path,
    error: CopyFileError,
    report: &mut ExternalDropCopyReport,
) {
    match error {
        CopyFileError::ReparseOrSymlink => {
            report
                .skipped
                .push(ExternalDropSkip::SymlinkOrReparseSkipped {
                    source: source.to_path_buf(),
                });
        }
        CopyFileError::Io(error) => {
            report.failed.push((
                source.to_path_buf(),
                format!("failed to copy to '{}': {error}", destination.display()),
            ));
        }
    }
}

/// Exclusive copy of a single file: First, write the own temporary file in the same directory and synchronize permissions. Then, perform the atomic release using `rename_noreplace`.
///
/// Avoid letting other readers see semi-finished files, maintain permissions such as Unix
/// executable status, and only clean up their own temporary files in case of any failures. Never
/// mistakenly delete files created by other parties along the target path due to concurrency
/// issues.
fn copy_file_safe(source: &Path, destination: &Path) -> Result<(), CopyFileError> {
    let meta = fs::symlink_metadata(source)?;
    if is_symlink_or_junction(&meta) {
        return Err(CopyFileError::ReparseOrSymlink);
    }
    if !meta.is_file() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "source is not a regular file").into(),
        );
    }
    let source_perms = meta.permissions();
    let mut source_file = fs::File::open(source)?;
    let parent = destination
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let (temp_path, mut temp_file) = create_owned_copy_temp(parent)?;
    let write_res = io::copy(&mut source_file, &mut temp_file)
        .and_then(|_| io::Write::flush(&mut temp_file))
        .and_then(|()| temp_file.sync_all());
    drop(temp_file);
    if let Err(error) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(CopyFileError::Io(error));
    }
    if !source_perms.readonly() {
        let _ = fs::set_permissions(&temp_path, source_perms);
    }
    if let Err(error) = gmark_file_platform::rename_noreplace(&temp_path, destination) {
        let _ = fs::remove_file(&temp_path);
        return Err(CopyFileError::Io(error));
    }
    Ok(())
}

/// Create a temporary file in the target parent directory that is exclusive to the current process. This file is used to securely store the copied results.
fn create_owned_copy_temp(parent: &Path) -> io::Result<(PathBuf, fs::File)> {
    let pid = std::process::id();
    for _ in 0..TOP_LEVEL_CONFLICT_RETRIES {
        let seq = COPY_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".gmark-copy-{pid}-{seq}.tmp"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "failed to allocate unique copy temp file in '{}'",
            parent.display()
        ),
    ))
}

/// Differentiate between newly encountered redirection points during replication processes, and ordinary I/O failures. This helps prevent false positives that might lead to the assumption that files are damaged.
#[derive(Debug)]
enum CopyFileError {
    ReparseOrSymlink,
    Io(io::Error),
}

impl CopyFileError {
    /// Determine whether there is a conflict due to the target already existing, and if so, retry the renaming process at the top level.
    fn is_already_exists(&self) -> bool {
        matches!(self, Self::Io(error) if error.kind() == io::ErrorKind::AlreadyExists)
    }
}

impl From<io::Error> for CopyFileError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Reserve a unique target for the top layer, and write it into the corresponding batch reservation table. This ensures that copies from the same batch do not use the same name.
fn reserve_unique_destination(
    desired: &Path,
    is_dir: bool,
    reserved: &mut Vec<PathBuf>,
) -> PathBuf {
    let candidate = unique_destination(desired, is_dir, reserved);
    reserved.push(candidate.clone());
    candidate
}

/// Release the old reservations that were reserved before the conflict was resolved. This ensures that the reservation table only keeps those candidates that are still valid at the moment.
fn release_reserved_destination(reserved: &mut Vec<PathBuf>, path: &Path) {
    if let Some(index) = reserved
        .iter()
        .position(|candidate| path_identity_eq(candidate, path))
    {
        reserved.remove(index);
    }
}

/// Determine whether the candidate path does not exist, or has already been reserved by other parties in the same batch.
fn candidate_is_available(candidate: &Path, reserved: &[PathBuf]) -> bool {
    !path_entry_may_exist(candidate)
        && !reserved
            .iter()
            .any(|path| path_identity_eq(path, candidate))
}

/// Generate a unique name for the target path. If the path already exists or has been reserved in the same batch, then append ` (copy)` / ` (copy N)` to it.
fn unique_destination(desired: &Path, is_dir: bool, reserved: &[PathBuf]) -> PathBuf {
    if candidate_is_available(desired, reserved) {
        return desired.to_path_buf();
    }
    let parent = desired.parent().unwrap_or_else(|| Path::new("."));
    let file_name = desired
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();

    let (stem, extension) = split_file_stem_extension(&file_name, is_dir);
    for index in 1..10_000usize {
        let candidate_name = if index == 1 {
            format!("{stem} (copy){extension}")
        } else {
            format!("{stem} (copy {index}){extension}")
        };
        let candidate = parent.join(&candidate_name);
        if candidate_is_available(&candidate, reserved) {
            return candidate;
        }
    }
    // In extreme cases, fall back to the timestamped name and continue checking the occupancy and reservations for the same batch. Never return any unverified candidates.
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    // Setting a maximum limit prevents the target directory from becoming permanently unreadable due to infinite spinning. If resources are exhausted, the last available candidate will be used for creation. The creation process is then handled exclusively by the caller.
    let mut last_candidate = desired.to_path_buf();
    for attempt in 0..10_000usize {
        let candidate_name = if attempt == 0 {
            format!("{stem} (copy {timestamp}){extension}")
        } else {
            format!("{stem} (copy {timestamp}-{attempt}){extension}")
        };
        let candidate = parent.join(candidate_name);
        if candidate_is_available(&candidate, reserved) {
            return candidate;
        }
        last_candidate = candidate;
    }
    last_candidate
}

/// Also consider metadata query failures as potential targets, to avoid overwriting existing files due to permission issues or temporary I/O errors.
fn path_entry_may_exist(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// Splitting files involves separating the stem name from the extension; for directories, dot-separated files, and files without an extension, the extension part is left empty.
fn split_file_stem_extension(file_name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (file_name.to_owned(), String::new());
    }
    // Files with no extension (e.g., `.agents`), or files that lack a file extension: such files are treated as stems.
    if file_name.starts_with('.') && file_name[1..].find('.').is_none() {
        return (file_name.to_owned(), String::new());
    }
    match file_name.rfind('.') {
        Some(index) if index > 0 => (file_name[..index].to_owned(), file_name[index..].to_owned()),
        _ => (file_name.to_owned(), String::new()),
    }
}
