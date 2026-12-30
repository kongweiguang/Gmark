// @author kongweiguang

//! Safe filesystem boundaries for reading, atomically persisting, and deleting
//! custom language packs without following symlinks or Windows reparse points.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::jsonc::parse_jsonc;
use crate::locale::is_builtin_language_id;
use crate::pack::{
    MAX_LANGUAGE_PACK_BYTES, is_builtin_id_ignore_case, is_valid_custom_language_id,
};
use crate::{I18nError, LanguagePackFormat, Result};

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Checks whether metadata represents a symlink or (on Windows) any reparse point.
pub(crate) fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_type().is_symlink()
            || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Validates a directory path before writing or deleting packs, rejecting
/// symlinks, Windows reparse points, and non-directory targets.
pub(crate) fn ensure_safe_directory(directory: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(directory) {
        Ok(metadata) => metadata,
        Err(source) => {
            return Err(I18nError::Io {
                operation: "inspect language-pack directory",
                path: directory.to_path_buf(),
                source,
            });
        }
    };
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_dir() {
        return Err(I18nError::Io {
            operation: "validate language-pack directory",
            path: directory.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "language-pack directory must be a real directory, not a symlink or reparse point",
            ),
        });
    }
    Ok(())
}

/// Reads and parses a `.json` or `.jsonc` regular file, rejecting symlinks,
/// reparse points, and payloads exceeding `MAX_LANGUAGE_PACK_BYTES`.
pub(crate) fn read_value_from_file(path: &Path) -> Result<(Value, LanguagePackFormat)> {
    let format = LanguagePackFormat::from_path(path)?;
    let metadata = fs::symlink_metadata(path).map_err(|source| I18nError::Io {
        operation: "read language-pack metadata",
        path: path.to_path_buf(),
        source,
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
        return Err(I18nError::NotRegularFile {
            path: path.to_path_buf(),
        });
    }
    ensure_file_size(metadata.len(), Some(path.to_path_buf()))?;

    let mut file = fs::File::open(path).map_err(|source| I18nError::Io {
        operation: "open language pack",
        path: path.to_path_buf(),
        source,
    })?;
    let mut bytes = Vec::with_capacity(metadata.len().min(MAX_LANGUAGE_PACK_BYTES as u64) as usize);
    Read::by_ref(&mut file)
        .take((MAX_LANGUAGE_PACK_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|source| I18nError::Io {
            operation: "read language pack",
            path: path.to_path_buf(),
            source,
        })?;
    ensure_size(bytes.len(), Some(path.to_path_buf()))?;
    let input = std::str::from_utf8(&bytes).map_err(|source| I18nError::InvalidUtf8 {
        path: Some(path.to_path_buf()),
        source,
    })?;
    Ok((parse_value(input, format)?, format))
}

pub(crate) fn parse_value(input: &str, format: LanguagePackFormat) -> Result<Value> {
    match format {
        LanguagePackFormat::Json => {
            serde_json::from_str(input).map_err(|error| I18nError::InvalidJson {
                format,
                message: error.to_string(),
            })
        }
        LanguagePackFormat::Jsonc => parse_jsonc(input),
    }
}

pub(crate) fn ensure_size(actual_bytes: usize, path: Option<PathBuf>) -> Result<()> {
    if actual_bytes > MAX_LANGUAGE_PACK_BYTES {
        return Err(I18nError::FileTooLarge {
            path,
            limit_bytes: MAX_LANGUAGE_PACK_BYTES,
            actual_bytes,
        });
    }
    Ok(())
}

fn ensure_file_size(actual_bytes: u64, path: Option<PathBuf>) -> Result<()> {
    if actual_bytes > MAX_LANGUAGE_PACK_BYTES as u64 {
        return Err(I18nError::FileTooLarge {
            path,
            limit_bytes: MAX_LANGUAGE_PACK_BYTES,
            actual_bytes: usize::try_from(actual_bytes).unwrap_or(usize::MAX),
        });
    }
    Ok(())
}

/// Atomically writes `<stem>.<ext>` into `directory` via a same-directory temp
/// file (`create_new`, `flush`, `sync_all`, `rename`), rejecting symlink/reparse
/// directories or targets, and removes any stale alternate extension file.
pub(crate) fn write_pack_atomically(
    directory: &Path,
    stem: &str,
    format: LanguagePackFormat,
    contents: &str,
) -> Result<PathBuf> {
    if !directory.exists() {
        fs::create_dir_all(directory).map_err(|source| I18nError::Io {
            operation: "create language-pack directory",
            path: directory.to_path_buf(),
            source,
        })?;
    }
    ensure_safe_directory(directory)?;

    let (ext, alt_ext) = match format {
        LanguagePackFormat::Json => ("json", "jsonc"),
        LanguagePackFormat::Jsonc => ("jsonc", "json"),
    };
    let target = directory.join(format!("{stem}.{ext}"));
    ensure_target_not_symlink_or_dir(&target)?;

    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = directory.join(format!(".{stem}.{}.{seq}.tmp", std::process::id()));
    let mut temp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|source| I18nError::Io {
            operation: "create temporary language pack",
            path: temp.clone(),
            source,
        })?;
    if let Err(source) = temp_file
        .write_all(contents.as_bytes())
        .and_then(|()| temp_file.flush())
        .and_then(|()| temp_file.sync_all())
    {
        drop(temp_file);
        let _ = fs::remove_file(&temp);
        return Err(I18nError::Io {
            operation: "write temporary language pack",
            path: temp,
            source,
        });
    }
    drop(temp_file);

    if let Err(source) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(I18nError::Io {
            operation: "commit normalized language pack",
            path: target,
            source,
        });
    }

    remove_stale_alternate_file(directory, stem, alt_ext, contents);
    Ok(target)
}

fn ensure_target_not_symlink_or_dir(target: &Path) -> Result<()> {
    match fs::symlink_metadata(target) {
        Ok(metadata) => {
            if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
                return Err(I18nError::NotRegularFile {
                    path: target.to_path_buf(),
                });
            }
            Ok(())
        }
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(I18nError::Io {
            operation: "inspect language-pack target",
            path: target.to_path_buf(),
            source,
        }),
    }
}

fn remove_stale_alternate_file(directory: &Path, stem: &str, alt_ext: &str, contents: &str) {
    let expected_id = serde_json::from_str::<Value>(contents)
        .ok()
        .and_then(|value| {
            value
                .get("id")
                .and_then(Value::as_str)
                .map(|id| id.trim().to_owned())
        })
        .filter(|id| !id.is_empty());
    let Some(expected_id) = expected_id else {
        return;
    };
    let alternate = directory.join(format!("{stem}.{alt_ext}"));
    if verify_contained_regular_file(&alternate, directory).is_err() {
        return;
    }
    if read_declared_language_id(&alternate).as_deref() == Some(expected_id.as_str()) {
        let _ = fs::remove_file(&alternate);
    }
}

fn read_declared_language_id(path: &Path) -> Option<String> {
    read_value_from_file(path).ok().and_then(|(value, _)| {
        value
            .get("id")
            .and_then(Value::as_str)
            .map(|declared| declared.trim().to_owned())
    })
}

fn verify_contained_regular_file(path: &Path, dir: &Path) -> Result<()> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(I18nError::Io {
            operation: "validate language-pack path",
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "language-pack path must not contain '..'",
            ),
        });
    }
    let metadata = fs::symlink_metadata(path).map_err(|source| I18nError::Io {
        operation: "inspect language-pack file",
        path: path.to_path_buf(),
        source,
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
        return Err(I18nError::NotRegularFile {
            path: path.to_path_buf(),
        });
    }
    let canon_dir = fs::canonicalize(dir).map_err(|source| I18nError::Io {
        operation: "canonicalize language-pack directory",
        path: dir.to_path_buf(),
        source,
    })?;
    let canon_path = fs::canonicalize(path).map_err(|source| I18nError::Io {
        operation: "canonicalize language-pack file",
        path: path.to_path_buf(),
        source,
    })?;
    if canon_path.parent() != Some(canon_dir.as_path()) {
        return Err(I18nError::Io {
            operation: "validate language-pack containment",
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::PermissionDenied,
                "language-pack path escapes language directory",
            ),
        });
    }
    Ok(())
}

/// Safely deletes a custom language pack at its exact loaded `source_path`.
///
/// Rejects symlinks/reparse points, paths escaping `dir`, and files whose
/// re-parsed declared `"id"` no longer equals `id`.
pub(crate) fn delete_language_pack_at_path(
    dir: &Path,
    id: &str,
    source_path: &Path,
) -> Result<bool> {
    if is_builtin_language_id(id) || is_builtin_id_ignore_case(id) {
        return Err(I18nError::BuiltinLanguageOverride { id: id.to_owned() });
    }
    if !is_valid_custom_language_id(id) {
        return Err(I18nError::InvalidLanguageId { id: id.to_owned() });
    }
    match fs::symlink_metadata(dir) {
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(I18nError::Io {
                operation: "inspect language-pack directory",
                path: dir.to_path_buf(),
                source,
            });
        }
        Ok(_) => {}
    }
    ensure_safe_directory(dir)?;
    match fs::symlink_metadata(source_path) {
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(I18nError::Io {
                operation: "inspect language-pack file",
                path: source_path.to_path_buf(),
                source,
            });
        }
        Ok(_) => {}
    }
    verify_contained_regular_file(source_path, dir)?;
    let (value, _) = read_value_from_file(source_path)?;
    let declared_id = value
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if declared_id != id {
        return Err(I18nError::Io {
            operation: "verify language-pack id before deletion",
            path: source_path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                format!("file declares id '{declared_id}' instead of '{id}'"),
            ),
        });
    }
    match fs::remove_file(source_path) {
        Ok(()) => Ok(true),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(I18nError::Io {
            operation: "delete custom language pack",
            path: source_path.to_path_buf(),
            source,
        }),
    }
}

/// Removes matching `.json` / `.jsonc` custom language pack files for `id` from `dir`.
///
/// Only removes regular files directly inside `dir` whose parsed top-level `"id"` equals `id`.
/// Filename stems are never trusted alone so swapped filenames cannot cause wrong deletions.
pub fn delete_custom_language_from_dir(dir: &Path, id: &str) -> Result<bool> {
    if is_builtin_language_id(id) || is_builtin_id_ignore_case(id) {
        return Err(I18nError::BuiltinLanguageOverride { id: id.to_owned() });
    }
    if !is_valid_custom_language_id(id) {
        return Err(I18nError::InvalidLanguageId { id: id.to_owned() });
    }
    match fs::symlink_metadata(dir) {
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(I18nError::Io {
                operation: "inspect language-pack directory",
                path: dir.to_path_buf(),
                source,
            });
        }
        Ok(_) => {}
    }
    ensure_safe_directory(dir)?;

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(I18nError::Io {
                operation: "read language-pack directory",
                path: dir.to_path_buf(),
                source,
            });
        }
    };

    let mut removed = false;
    for entry in entries {
        let entry = entry.map_err(|source| I18nError::Io {
            operation: "read language-pack directory entry",
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if LanguagePackFormat::from_path(&path).is_err() {
            continue;
        }
        if verify_contained_regular_file(&path, dir).is_err() {
            continue;
        }
        if read_declared_language_id(&path).as_deref() != Some(id) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => removed = true,
            Err(source) if source.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(I18nError::Io {
                    operation: "delete custom language pack",
                    path,
                    source,
                });
            }
        }
    }
    Ok(removed)
}
