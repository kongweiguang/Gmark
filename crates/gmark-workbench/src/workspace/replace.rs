// @author kongweiguang

//! A secure, cross-file atomic replacement engine (isolates fingerprints from dirty tags during planning phase, ensures concurrency protection during execution, and maintains BOM/line wrap consistency when persisted to disk in the same directory).
//!
//! End-to-end invariant:
//! - In the planning phase [`plan_workspace_replace`], each file's `(len, modified)` disk
//!   fingerprint is recorded. Any dirty tags associated with opened files are isolated in
//!   `skipped_dirty`. No edits will be overwritten if they haven't been saved yet.
//! - The execution phase [`execute_workspace_replace`] runs in the background. It checks the disk fingerprint before writing the file. If the file has changed, a conflict will be reported and the operation will be skipped.
//! - The replacement process preserves the original file's UTF-8 BOM and `\r\n`/`\n` style at the end of each line. The changes are stored in temporary files within the same directory, followed by a simple renaming of those files.
//! - After the replacement is completed, the sidebar will send a `WorkspaceAction::FilesReplaced` signal, and the driver `Workbench` will be activated to refresh all the open, clean tabs.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use super::paths::{
    canonicalize_parent_preserving_leaf, is_symlink_or_junction, normalize_workspace_path,
    path_identity_is_within, paths_match, relative_display,
};
use super::search::{SEARCH_MAX_FILE_BYTES, WorkspaceSearchOptions};
use super::search_matcher::{CompiledSearchMatcher, is_likely_binary};

/// Temporary files are named with an incremental serial number to ensure that no conflicts occur during concurrent or continuous replacements.
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// The disk file's fingerprint has been modified. Combining `(len, modified, change_marker, content_hash)` can help detect any attempts to restore the file to its original state after the mtime was altered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileDiskFingerprint {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub change_marker: Option<i128>,
    pub content_hash: u64,
}

impl FileDiskFingerprint {
    fn from_metadata_and_bytes(meta: &fs::Metadata, file: &fs::File, bytes: &[u8]) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            change_marker: gmark_file_platform::file_change_marker(file, meta),
            content_hash: fnv1a_64(bytes),
        }
    }

    /// Compare the characteristics of the fast metadata fingerprints (length, modification time, system changes over time). This is used as a final check before publishing.
    fn metadata_matches(&self, meta: &fs::Metadata, file: &fs::File) -> bool {
        let modified = meta.modified().ok();
        let change_marker = gmark_file_platform::file_change_marker(file, meta);
        meta.len() == self.len && modified == self.modified && change_marker == self.change_marker
    }
}

/// It relies entirely on FNV-1a 64-bit content hashing algorithms. This approach allows for the identification of content changes that have the same length and mtime, thereby facilitating planning and release processes.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// The target file is categorized as open or dirty in the current workbench.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenFileTabState {
    /// Not opened in any pane.
    Closed,
    /// It has been opened in the pane and no changes have been saved. Any changes persisted to disk will be automatically reloaded after the replacement.
    OpenClean,
    /// The changes have already been made in the pane and are not saved. It is necessary to skip this step to avoid overwriting the user's edits.
    OpenDirty,
}

/// A snapshot of a single opened tag state collected from `Workbench::pane_tree()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTabReplaceState {
    pub path: PathBuf,
    pub dirty: bool,
}

/// The planning entries for each file that needs to be replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceReplaceFilePlan {
    pub path: PathBuf,
    pub relative_path: String,
    pub match_count: usize,
    pub tab_state: OpenFileTabState,
    pub fingerprint: FileDiskFingerprint,
}

/// Persist to disk the immutable plan generated before cross-file replacement execution (used to display confirmation bars and safely persist to disk after user confirmation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceReplacePlan {
    pub root: PathBuf,
    pub query: String,
    pub replacement: String,
    pub options: WorkspaceSearchOptions,
    pub targets: Vec<WorkspaceReplaceFilePlan>,
    pub skipped_dirty: Vec<PathBuf>,
    pub total_matches: usize,
}

/// Identifies the reasons for single-file failures during cross-file replacement operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceReplaceFileError {
    /// The file has undergone concurrent external modifications between planning and writing, which have been safely skipped.
    ConcurrentModification { path: PathBuf },
    /// Failed to read or write data, or perform atomic replacement operations.
    Io { path: PathBuf, message: String },
    /// Invalid matching mode.
    InvalidPattern { message: String },
}

/// A structured report detailing the results of the cross-file replacement operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceReplaceReport {
    pub replaced_files: Vec<PathBuf>,
    pub total_replacements: usize,
    pub skipped_dirty: Vec<PathBuf>,
    pub conflicts: Vec<PathBuf>,
    pub errors: Vec<WorkspaceReplaceFileError>,
}

/// Plan cross-file replacements: Check the disk fingerprint of each candidate file, calculate the number of exact matches, and determine whether the file is open or dirty.
///
/// All `OpenDirty` files are isolated in `skipped_dirty`, and never access `targets`.
pub fn plan_workspace_replace(
    root: &Path,
    files: &[PathBuf],
    query: &str,
    replacement: &str,
    options: &WorkspaceSearchOptions,
    open_tab_states: &[OpenTabReplaceState],
) -> Result<WorkspaceReplacePlan, String> {
    let matcher = CompiledSearchMatcher::compile(query, options)?;
    let normalized_root = normalize_workspace_path(root);
    let mut seen: Vec<PathBuf> = Vec::with_capacity(files.len());
    let mut targets = Vec::new();
    let mut skipped_dirty = Vec::new();
    let mut total_matches = 0usize;

    for raw_path in files {
        // First, check the identity of the original candidate's final link to avoid losing symbolic link information after canonicalization.
        if let Ok(raw_metadata) = fs::symlink_metadata(raw_path)
            && is_symlink_or_junction(&raw_metadata)
        {
            continue;
        }
        let path = normalize_workspace_path(raw_path);
        // The planning phase also enforces that the workspace root must be included, to prevent external candidate paths from being used in the replacement plan.
        if !path_identity_is_within(&path, &normalized_root) {
            continue;
        }
        if seen.iter().any(|prev| paths_match(prev, &path)) {
            continue;
        }
        seen.push(path.clone());

        let tab_state = classify_open_tab_state(&path, open_tab_states);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_junction(&metadata)
            || !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > SEARCH_MAX_FILE_BYTES
        {
            continue;
        }
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        if std::io::Read::read_to_end(&mut std::io::BufReader::new(&file), &mut bytes).is_err() {
            continue;
        }
        let fingerprint = FileDiskFingerprint::from_metadata_and_bytes(&metadata, &file, &bytes);
        drop(file);
        if is_likely_binary(&bytes) {
            continue;
        }
        let Ok(full_text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let content = strip_utf8_bom(full_text).1;
        // It implements precise counting for streaming operations, ensuring that the number displayed in the confirmation box matches the actual number of `execute_workspace_replace` elements being replaced. Additionally, the Range array is not preallocated during the process.
        let match_count = matcher.count_matches(content);
        if match_count == 0 {
            continue;
        }

        if tab_state == OpenFileTabState::OpenDirty {
            skipped_dirty.push(path);
            continue;
        }

        total_matches = total_matches.saturating_add(match_count);
        targets.push(WorkspaceReplaceFilePlan {
            relative_path: relative_display(&normalized_root, &path),
            path,
            match_count,
            tab_state,
            fingerprint,
        });
    }

    Ok(WorkspaceReplacePlan {
        root: normalized_root,
        query: query.to_owned(),
        replacement: replacement.to_owned(),
        options: options.clone(),
        targets,
        skipped_dirty,
        total_matches,
    })
}

/// The cross-file replacement operation, confirmed by the user, is executed in the background thread.
///
/// Strictly recheck the `(len, modified)` fingerprint for each target file; retain the original
/// file's UTF-8 BOM and the `\r\n`/`\n` line endings. Persist to disk by using temporary files in
/// the same directory, and perform atomic renaming. If a single file fails or causes conflicts, it
/// will not interrupt the operation of the remaining files.
#[must_use]
pub fn execute_workspace_replace(plan: &WorkspaceReplacePlan) -> WorkspaceReplaceReport {
    let mut report = WorkspaceReplaceReport {
        skipped_dirty: plan.skipped_dirty.clone(),
        ..WorkspaceReplaceReport::default()
    };
    let matcher = match CompiledSearchMatcher::compile(&plan.query, &plan.options) {
        Ok(matcher) => matcher,
        Err(message) => {
            report
                .errors
                .push(WorkspaceReplaceFileError::InvalidPattern { message });
            return report;
        }
    };

    for target in &plan.targets {
        if target.tab_state == OpenFileTabState::OpenDirty {
            report.skipped_dirty.push(target.path.clone());
            continue;
        }
        if let Err(message) = validate_replace_target(&plan.root, &target.path) {
            report.errors.push(WorkspaceReplaceFileError::Io {
                path: target.path.clone(),
                message,
            });
            continue;
        }

        let (meta, bytes, current_fp) = match read_verified_target(&target.path) {
            Ok(data) => data,
            Err(err) => {
                report.errors.push(WorkspaceReplaceFileError::Io {
                    path: target.path.clone(),
                    message: err,
                });
                continue;
            }
        };
        let _ = meta;
        if current_fp != target.fingerprint {
            report.conflicts.push(target.path.clone());
            report
                .errors
                .push(WorkspaceReplaceFileError::ConcurrentModification {
                    path: target.path.clone(),
                });
            continue;
        }
        if is_likely_binary(&bytes) {
            continue;
        }
        let full_text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(err) => {
                report.errors.push(WorkspaceReplaceFileError::Io {
                    path: target.path.clone(),
                    message: format!("file is not valid UTF-8: {err}"),
                });
                continue;
            }
        };

        let (has_bom, content) = strip_utf8_bom(full_text);
        let uses_crlf = content.contains("\r\n");
        let (replaced, count) = matcher.replace_all(content, &plan.replacement, uses_crlf);
        if count == 0 {
            continue;
        }

        let mut output = Vec::with_capacity(replaced.len() + if has_bom { 3 } else { 0 });
        if has_bom {
            output.extend_from_slice(b"\xEF\xBB\xBF");
        }
        output.extend_from_slice(replaced.as_bytes());

        // First, persist to disk the data in a temporary file. Before the final atomic release, validate the root boundary and disk fingerprint again to minimize the competition window.
        match write_file_atomically_if_unchanged(
            &plan.root,
            &target.path,
            &output,
            &target.fingerprint,
        ) {
            Ok(()) => {
                report.replaced_files.push(target.path.clone());
                report.total_replacements = report.total_replacements.saturating_add(count);
            }
            Err(AtomicReplaceError::Conflict) => {
                report.conflicts.push(target.path.clone());
                report
                    .errors
                    .push(WorkspaceReplaceFileError::ConcurrentModification {
                        path: target.path.clone(),
                    });
            }
            Err(AtomicReplaceError::Io(message)) => {
                report.errors.push(WorkspaceReplaceFileError::Io {
                    path: target.path.clone(),
                    message,
                });
            }
        }
    }

    report
}

/// Open the target file and read its content as well as its fingerprint in one go. This helps prevent any drift that might occur during the process of opening metadata again.
fn read_verified_target(
    path: &Path,
) -> Result<(fs::Metadata, Vec<u8>, FileDiskFingerprint), String> {
    let meta = fs::symlink_metadata(path).map_err(|err| err.to_string())?;
    if is_symlink_or_junction(&meta) || !meta.is_file() {
        return Err(format!(
            "target path '{}' is not a regular non-symlink file",
            path.display()
        ));
    }
    let file = fs::File::open(path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::with_capacity(meta.len().min(SEARCH_MAX_FILE_BYTES) as usize);
    std::io::Read::read_to_end(&mut std::io::BufReader::new(&file), &mut bytes)
        .map_err(|err| err.to_string())?;
    let fp = FileDiskFingerprint::from_metadata_and_bytes(&meta, &file, &bytes);
    Ok((meta, bytes, fp))
}

/// It is necessary to distinguish between concurrency conflicts and ordinary I/O errors.
enum AtomicReplaceError {
    Conflict,
    Io(String),
}

/// The validated target still resides within the root of the workspace. Both the parent directory and the normalized result of the target do not escape from the workspace. The ultimate level of the target is a regular, non-linked file.
fn validate_replace_target(root: &Path, path: &Path) -> Result<(), String> {
    let normalized_root = normalize_workspace_path(root);
    if !path_identity_is_within(path, &normalized_root) {
        return Err(format!(
            "target path '{}' is outside the workspace root",
            path.display()
        ));
    }
    let canonical_root = fs::canonicalize(root).map_err(|error| {
        format!(
            "failed to canonicalize workspace root '{}': {error}",
            root.display()
        )
    })?;
    let canonical_leaf = canonicalize_parent_preserving_leaf(path)
        .map_err(|error| format!("failed to resolve target parent: {error:#}"))?;
    if !path_identity_is_within(&canonical_leaf, &canonical_root) {
        return Err(format!(
            "target path '{}' escapes the workspace root",
            path.display()
        ));
    }
    let canonical_target = fs::canonicalize(path).map_err(|error| {
        format!(
            "failed to canonicalize target '{}': {error}",
            path.display()
        )
    })?;
    if !path_identity_is_within(&canonical_target, &canonical_root) {
        return Err(format!(
            "target path '{}' escapes the workspace root",
            path.display()
        ));
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("failed to inspect target '{}': {error}", path.display()))?;
    if is_symlink_or_junction(&metadata) || !metadata.is_file() {
        return Err(format!(
            "target path '{}' is not a regular non-symlink file",
            path.display()
        ));
    }
    Ok(())
}

fn classify_open_tab_state(
    path: &Path,
    open_tab_states: &[OpenTabReplaceState],
) -> OpenFileTabState {
    let mut is_open = false;
    for tab in open_tab_states {
        if paths_match(&tab.path, path) {
            if tab.dirty {
                return OpenFileTabState::OpenDirty;
            }
            is_open = true;
        }
    }
    if is_open {
        OpenFileTabState::OpenClean
    } else {
        OpenFileTabState::Closed
    }
}

fn strip_utf8_bom(text: &str) -> (bool, &str) {
    match text.strip_prefix('\u{feff}') {
        Some(rest) => (true, rest),
        None => (false, text),
    }
}

/// Save the new content in the same directory as the target file, and verify the workspace boundary, metadata fingerprint, and system change time again before finalizing `rename`.
///
/// If a save operation fails or detects external concurrency, only the own temporary files will be cleaned up. No newer versions will be overwritten.
fn write_file_atomically_if_unchanged(
    root: &Path,
    target: &Path,
    data: &[u8],
    expected: &FileDiskFingerprint,
) -> Result<(), AtomicReplaceError> {
    let parent = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| {
            AtomicReplaceError::Io(format!(
                "target path '{}' has no parent directory",
                target.display()
            ))
        })?;
    let existing_perms = fs::metadata(target).ok().map(|meta| meta.permissions());

    let pid = std::process::id();
    let mut temp_path = None;
    let mut temp_file = None;
    for _ in 0..32 {
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".gmark-replace-{pid}-{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                temp_path = Some(candidate);
                temp_file = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(AtomicReplaceError::Io(format!(
                    "failed to create temp file in '{}': {err}",
                    parent.display()
                )));
            }
        }
    }

    let (Some(temp_path), Some(mut file)) = (temp_path, temp_file) else {
        return Err(AtomicReplaceError::Io(format!(
            "failed to allocate unique temp file in '{}'",
            parent.display()
        )));
    };

    let write_res = file
        .write_all(data)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(AtomicReplaceError::Io(format!(
            "failed to write temp file: {err}"
        )));
    }

    if let Some(perms) = existing_perms
        && !perms.readonly()
    {
        let _ = fs::set_permissions(&temp_path, perms);
    }

    if let Err(message) = validate_replace_target(root, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(AtomicReplaceError::Io(message));
    }
    let check_meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(err) => {
            let _ = fs::remove_file(&temp_path);
            return Err(if err.kind() == std::io::ErrorKind::NotFound {
                AtomicReplaceError::Conflict
            } else {
                AtomicReplaceError::Io(err.to_string())
            });
        }
    };
    let check_file = match fs::File::open(target) {
        Ok(file) => file,
        Err(err) => {
            let _ = fs::remove_file(&temp_path);
            return Err(AtomicReplaceError::Io(err.to_string()));
        }
    };
    if !expected.metadata_matches(&check_meta, &check_file) {
        let _ = fs::remove_file(&temp_path);
        return Err(AtomicReplaceError::Conflict);
    }
    drop(check_file);

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(AtomicReplaceError::Io(format!(
            "failed to atomically replace '{}': {err}",
            target.display()
        )));
    }
    Ok(())
}
