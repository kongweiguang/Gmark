// @author kongweiguang

//! Sandboxed workspace path resolution, bounded regular-file reading, and date conversion
//! helpers for [`super::GmarkTypstWorld`].

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read as _;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use typst::diag::{FileError, FileResult, eco_format};
use typst::foundations::Bytes;
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};

use super::{DiskStamp, MAX_WORKSPACE_FILE_BYTES, ResolvedMode, TypstWorldMode};

pub(super) fn build_mode_and_main_id(mode: TypstWorldMode) -> (ResolvedMode, FileId, String) {
    match mode {
        TypstWorldMode::OfflineExport { virtual_assets } => {
            let assets = virtual_assets
                .into_iter()
                .map(|(key, value)| (normalize_virtual_key(&key), Bytes::new(value)))
                .collect::<HashMap<_, _>>();
            let main_id = default_main_file_id();
            (
                ResolvedMode::Offline { assets },
                main_id,
                "main.typ".to_owned(),
            )
        }
        TypstWorldMode::WorkspaceFile {
            root_dir,
            main_path,
        } => {
            let canonical_root = root_dir.as_deref().and_then(canonicalize_existing_dir);
            let (main_id, display) = match (canonical_root.as_deref(), main_path.as_deref()) {
                (Some(root), Some(path)) => {
                    let vpath = virtualize_main_path(root, path);
                    let display = vpath.get_without_slash().to_owned();
                    let id = RootedPath::new(VirtualRoot::Project, vpath).intern();
                    (id, display)
                }
                (_, Some(path)) => {
                    let display = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("main.typ")
                        .to_owned();
                    (default_main_file_id(), display)
                }
                _ => (default_main_file_id(), "untitled.typ".to_owned()),
            };
            (ResolvedMode::Workspace { canonical_root }, main_id, display)
        }
    }
}

pub(super) fn default_main_file_id() -> FileId {
    match VirtualPath::new("main.typ") {
        Ok(vpath) => RootedPath::new(VirtualRoot::Project, vpath).intern(),
        Err(_) => Source::detached("").id(),
    }
}

fn canonicalize_existing_dir(path: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
    canonical.is_dir().then_some(canonical)
}

fn virtualize_main_path(canonical_root: &Path, main_path: &Path) -> VirtualPath {
    if let Ok(vpath) = VirtualPath::virtualize(canonical_root, main_path) {
        return vpath;
    }
    if let Ok(canonical_main) = fs::canonicalize(main_path)
        && let Ok(vpath) = VirtualPath::virtualize(canonical_root, &canonical_main)
    {
        return vpath;
    }
    main_path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| VirtualPath::new(name).ok())
        .unwrap_or_else(|| {
            VirtualPath::new("main.typ")
                .unwrap_or_else(|_| Source::detached("").id().vpath().clone())
        })
}

pub(super) fn normalize_virtual_key(raw: &str) -> String {
    raw.replace('\\', "/").trim_start_matches('/').to_owned()
}

pub(super) fn is_safe_virtual_segments(relative: &str) -> bool {
    if relative.is_empty() {
        return false;
    }
    let mut has_segment = false;
    for raw_segment in relative.split('/') {
        if raw_segment.is_empty()
            || raw_segment == "."
            || raw_segment == ".."
            || raw_segment.contains('\\')
            || raw_segment.contains('\0')
            || raw_segment.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return false;
        }
        let mut components = Path::new(raw_segment).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None) => has_segment = true,
            _ => return false,
        }
    }
    has_segment
}

pub(super) fn resolve_sandboxed_workspace_path_with_meta(
    canonical_root: &Path,
    vpath: &VirtualPath,
) -> FileResult<(PathBuf, DiskStamp)> {
    let relative = vpath.get_without_slash();
    if relative.is_empty() {
        return Err(FileError::IsDirectory);
    }

    let mut segments = Vec::new();
    for raw_segment in relative.split('/') {
        if raw_segment.is_empty()
            || raw_segment == "."
            || raw_segment == ".."
            || raw_segment.contains('\\')
            || raw_segment.contains('\0')
            || raw_segment.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Err(FileError::AccessDenied);
        }
        let mut components = Path::new(raw_segment).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(part)), None) => segments.push(part),
            _ => return Err(FileError::AccessDenied),
        }
    }

    if segments.is_empty() {
        return Err(FileError::IsDirectory);
    }

    // Verify realized path via Typst's own path sanitizer as an additional layer.
    let _ = vpath.realize(canonical_root)?;

    let mut current = canonical_root.to_path_buf();
    let mut final_stamp = None;
    for (index, segment) in segments.iter().enumerate() {
        current.push(segment);
        let metadata =
            fs::symlink_metadata(&current).map_err(|err| FileError::from_io(err, &current))?;
        if is_disallowed_reparse_point(&current, &metadata) {
            return Err(FileError::AccessDenied);
        }
        let is_last = index + 1 == segments.len();
        if is_last {
            if metadata.file_type().is_dir() {
                return Err(FileError::IsDirectory);
            }
            if !metadata.file_type().is_file() {
                return Err(FileError::AccessDenied);
            }
            final_stamp = Some(DiskStamp::from_metadata(&metadata));
        } else if !metadata.file_type().is_dir() {
            return Err(FileError::AccessDenied);
        }
    }

    let canonical_target =
        fs::canonicalize(&current).map_err(|err| FileError::from_io(err, &current))?;
    if !canonical_target.starts_with(canonical_root) {
        return Err(FileError::AccessDenied);
    }
    let stamp = match final_stamp {
        Some(stamp) => stamp,
        None => return Err(FileError::AccessDenied),
    };
    Ok((canonical_target, stamp))
}

pub(super) fn read_bounded_regular_file(path: &Path) -> FileResult<Bytes> {
    let metadata = fs::symlink_metadata(path).map_err(|err| FileError::from_io(err, path))?;
    if is_disallowed_reparse_point(path, &metadata) || !metadata.file_type().is_file() {
        return Err(FileError::AccessDenied);
    }
    if metadata.len() > MAX_WORKSPACE_FILE_BYTES {
        return Err(FileError::Other(Some(eco_format!(
            "file exceeds maximum allowed size ({MAX_WORKSPACE_FILE_BYTES} bytes)"
        ))));
    }
    let file = File::open(path).map_err(|err| FileError::from_io(err, path))?;
    let mut bytes = Vec::new();
    let limit = MAX_WORKSPACE_FILE_BYTES.saturating_add(1);
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| FileError::from_io(err, path))?;
    if bytes.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
        return Err(FileError::Other(Some(eco_format!(
            "file exceeds maximum allowed size ({MAX_WORKSPACE_FILE_BYTES} bytes)"
        ))));
    }
    Ok(Bytes::new(bytes))
}

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT` bit shared by symlinks, junctions, and benign cloud placeholders.
#[cfg(any(windows, test))]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Determine whether the path metadata points to a symbolic link that must be rejected, an NTFS junction point, or a mount point.
///
/// In Windows 11, cloud placeholder files in OneDrive/iCloud Drive also contain
/// `FILE_ATTRIBUTE_REPARSE_POINT` (`0x0400`). Directly rejecting these files based on this
/// attribute may accidentally harm normal cloud storage documents. It is recommended to use the
/// standard library `FileType::is_symlink()` instead. If `0x0400` is still present, rejection
/// should only occur when `fs::read_link` is successfully resolved as a link/join target, thereby
/// allowing cloud placeholder files to be used.
pub(crate) fn is_disallowed_reparse_point(path: &Path, metadata: &fs::Metadata) -> bool {
    let is_symlink = metadata.file_type().is_symlink();
    #[cfg(windows)]
    {
        let attrs = metadata.file_attributes();
        classify_reparse_point(attrs, is_symlink, || fs::read_link(path).is_ok())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        is_symlink
    }
}

/// Pure classification helper so cloud-placeholder vs link-redirection rules are testable on any host.
#[cfg(any(windows, test))]
fn classify_reparse_point(
    file_attributes: u32,
    is_symlink: bool,
    has_link_target: impl FnOnce() -> bool,
) -> bool {
    if is_symlink {
        return true;
    }
    if file_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return has_link_target();
    }
    false
}

/// Converts days since 1970-01-01 to Gregorian `(year, month, day)` using Howard Hinnant's algorithm.
pub(super) fn civil_from_unix_days(days_since_epoch: i64) -> (i32, u8, u8) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year as i32, month as u8, day as u8)
}

#[cfg(test)]
#[path = "../tests/unit/world_sandbox.rs"]
mod tests;
