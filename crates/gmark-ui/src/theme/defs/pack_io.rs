// @author kongweiguang

//! The upper limit of the volume shared by the external theme package and style package, format recognition, ID validation, and security read-write boundary.

use std::{
    fmt,
    fs::{self, File},
    io::Read as _,
    path::{Component, Path, PathBuf},
};

use gmark_config::atomic_write_pack_file;
use serde::{Deserialize, de::DeserializeOwned};

#[derive(Deserialize)]
struct PackIdOnly {
    id: String,
}

/// The maximum allowed size for a single external theme package or style package file is 256 KiB.
pub const MAX_PACK_BYTES: usize = 256 * 1024;

/// The mode version number of the current theme package and style package.
pub const PACK_SCHEMA_VERSION: u32 = 1;

/// `extends` represents the maximum depth of the inheritance chain, preventing maliciously long chains from consuming too much stack space.
pub const MAX_EXTENDS_DEPTH: usize = 16;

/// The external package is in text format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackFormat {
    Json,
    Toml,
}

impl PackFormat {
    /// Identify supported package formats based on the file extension (case-insensitive).
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "json" => Some(Self::Json),
            "toml" => Some(Self::Toml),
            _ => None,
        }
    }

    /// Returns the specified lowercase file extension.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Toml => "toml",
        }
    }

    /// Return to another supported format, used for cleaning up outdated copies after importing files with different extensions like `id`.
    #[must_use]
    pub const fn alternate(self) -> Self {
        match self {
            Self::Json => Self::Toml,
            Self::Toml => Self::Json,
        }
    }
}

/// Non-fatal diagnostic entries recorded during the scan of the user's package directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackLoadDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// Domain errors occurred during the loading, parsing, inheritance, and import of theme packages and style packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    /// The file or text exceeds the maximum size of 256 KiB.
    SizeLimitExceeded { bytes: usize, limit: usize },
    /// The file extension is neither `.json` nor `.toml`.
    UnsupportedFormat { path: PathBuf },
    /// The package identifier is empty, too long, or contains invalid characters.
    InvalidId { id: String, reason: &'static str },
    /// Unsupported `schema_version`.
    UnsupportedSchemaVersion { version: u32 },
    /// Circular inheritance of `extends` was detected.
    CyclicInheritance { chain: Vec<String> },
    /// The inheritance depth has exceeded the maximum limit.
    InheritanceTooDeep { id: String, limit: usize },
    /// The referenced base class package does not exist.
    MissingBase { id: String, extends: String },
    /// The target packet for the switch request does not exist.
    NotFound { id: String },
    /// Error occurred during deserialize of JSON/TOML syntax or fields.
    Parse { message: String },
    /// Failed to read or write from the file system.
    Io { path: PathBuf, message: String },
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SizeLimitExceeded { bytes, limit } => {
                write!(f, "pack size {bytes} bytes exceeds limit of {limit} bytes")
            }
            Self::UnsupportedFormat { path } => {
                write!(
                    f,
                    "unsupported pack format '{}': expected .json or .toml",
                    path.display()
                )
            }
            Self::InvalidId { id, reason } => {
                write!(f, "invalid pack id '{id}': {reason}")
            }
            Self::UnsupportedSchemaVersion { version } => {
                write!(
                    f,
                    "unsupported pack schema_version {version} (expected {PACK_SCHEMA_VERSION})"
                )
            }
            Self::CyclicInheritance { chain } => {
                write!(
                    f,
                    "cyclic pack inheritance detected: {}",
                    chain.join(" -> ")
                )
            }
            Self::InheritanceTooDeep { id, limit } => {
                write!(
                    f,
                    "pack '{id}' exceeds maximum inheritance depth of {limit}"
                )
            }
            Self::MissingBase { id, extends } => {
                write!(f, "pack '{id}' extends unknown base '{extends}'")
            }
            Self::NotFound { id } => write!(f, "pack '{id}' not found"),
            Self::Parse { message } => write!(f, "failed to parse pack: {message}"),
            Self::Io { path, message } => {
                write!(f, "I/O error on '{}': {message}", path.display())
            }
        }
    }
}

impl std::error::Error for PackError {}

/// Validate the package identifier. It should be uniformly constrained by `gmark_config::validate_pack_id` (including path traversal and Windows reserved names).
pub fn validate_pack_id(id: &str) -> Result<(), PackError> {
    if id != id.trim() {
        return Err(PackError::InvalidId {
            id: id.to_owned(),
            reason: "must not have leading or trailing whitespace",
        });
    }
    gmark_config::validate_pack_id(id)
        .map(|_| ())
        .map_err(|error| {
            let message = error.to_string();
            let reason = if message.contains("empty") {
                "must not be empty"
            } else if message.contains("maximum length") {
                "exceeds 64 characters"
            } else if message.contains("..") {
                "must not contain path traversal segments"
            } else if message.contains("end with '.'") {
                "must not end with '.'"
            } else if message.contains("reserved OS device name") {
                "uses a reserved OS device name"
            } else {
                "must start with ASCII alphanumeric and only contain [A-Za-z0-9._-]"
            };
            PackError::InvalidId {
                id: id.to_owned(),
                reason,
            }
        })
}

/// Validate that the memory text volume does not exceed 256 KiB.
pub fn ensure_within_size_limit(bytes_len: usize) -> Result<(), PackError> {
    if bytes_len > MAX_PACK_BYTES {
        return Err(PackError::SizeLimitExceeded {
            bytes: bytes_len,
            limit: MAX_PACK_BYTES,
        });
    }
    Ok(())
}

/// Check on-disk file metadata and actual byte length before parsing, rejecting symlinks/reparse points and preventing huge files from exhausting memory.
pub fn read_bounded_pack_file(path: &Path) -> Result<(PackFormat, String), PackError> {
    let format = PackFormat::from_path(path).ok_or_else(|| PackError::UnsupportedFormat {
        path: path.to_path_buf(),
    })?;
    let metadata = fs::symlink_metadata(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if is_symlink_or_reparse_point(&metadata) {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack file must not be a symbolic link or reparse point".to_owned(),
        });
    }
    if !metadata.is_file() {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack path is not a regular file".to_owned(),
        });
    }
    if metadata.len() > MAX_PACK_BYTES as u64 {
        let bytes = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        return Err(PackError::SizeLimitExceeded {
            bytes,
            limit: MAX_PACK_BYTES,
        });
    }
    let file = File::open(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut raw = Vec::with_capacity(metadata.len().min(MAX_PACK_BYTES as u64) as usize);
    file.take((MAX_PACK_BYTES as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|error| PackError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    ensure_within_size_limit(raw.len())?;
    let text = String::from_utf8(raw).map_err(|error| PackError::Parse {
        message: format!("pack file is not valid UTF-8: {error}"),
    })?;
    Ok((format, text))
}

/// Deserialize the packet text in the specified format, and perform a check for the maximum size of 256 KiB first.
pub fn parse_pack_text<T: DeserializeOwned>(
    format: PackFormat,
    text: &str,
) -> Result<T, PackError> {
    ensure_within_size_limit(text.len())?;
    match format {
        PackFormat::Json => serde_json::from_str(text).map_err(|error| PackError::Parse {
            message: error.to_string(),
        }),
        PackFormat::Toml => gmark_config::parse_toml_str(text).map_err(|error| PackError::Parse {
            message: format!("{error:#}"),
        }),
    }
}

/// List all `.json` / `.toml` files in the directory, excluding symbolic links and reroutes. The results are sorted alphabetically by path.
pub fn list_pack_files(dir: &Path) -> Result<Vec<PathBuf>, PackError> {
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(PackError::Io {
                path: dir.to_path_buf(),
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    ensure_safe_dir(dir)?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(PackError::Io {
                path: dir.to_path_buf(),
                message: error.to_string(),
            });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| PackError::Io {
            path: dir.to_path_buf(),
            message: error.to_string(),
        })?;
        let path = entry.path();
        if PackFormat::from_path(&path).is_none() {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !is_symlink_or_reparse_point(&metadata) && metadata.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Write the validated package text to the target directory using the `gmark_config::atomic_write_pack_file` security mechanism (including symlink/reparse validation).
pub fn write_pack_file(
    dest_dir: &Path,
    id: &str,
    format: PackFormat,
    text: &str,
) -> Result<PathBuf, PackError> {
    validate_pack_id(id)?;
    ensure_within_size_limit(text.len())?;
    let target = dest_dir.join(format!("{id}.{}", format.extension()));
    atomic_write_pack_file(&target, text.as_bytes()).map_err(|error| PackError::Io {
        path: target.clone(),
        message: format!("{error:#}"),
    })?;
    Ok(target)
}

/// Extract brief causes from disk diagnostic errors, to avoid repeating the full path in `PackLoadDiagnostic { path, message }`.
pub(crate) fn pack_error_diagnostic_message(error: &PackError, path: &Path) -> String {
    match error {
        PackError::Io {
            path: err_path,
            message,
        } if err_path == path => message.clone(),
        other => other.to_string(),
    }
}

/// Read and return the `id` field specified in the disk package file (after checking for any issues related to size limits or symbolic links/resolutions points).
pub fn read_declared_pack_id(path: &Path) -> Result<String, PackError> {
    let (format, text) = read_bounded_pack_file(path)?;
    let parsed: PackIdOnly = parse_pack_text(format, &text)?;
    Ok(parsed.id.trim().to_owned())
}

/// Safe delete the package file according to the actual loading path. Verify that the directory container boundary is correct, and that it is not a symbolic link or re-parse point. Also, confirm that the file declares `id` correctly.
pub fn delete_loaded_pack_file(
    dest_dir: &Path,
    expected_id: &str,
    source_path: &Path,
) -> Result<bool, PackError> {
    validate_pack_id(expected_id)?;
    match fs::symlink_metadata(dest_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(PackError::Io {
                path: dest_dir.to_path_buf(),
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    ensure_safe_dir(dest_dir)?;
    match fs::symlink_metadata(source_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(PackError::Io {
                path: source_path.to_path_buf(),
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    verify_contained_regular_file(source_path, dest_dir)?;
    let declared_id = read_declared_pack_id(source_path)?;
    if declared_id != expected_id {
        return Err(PackError::Io {
            path: source_path.to_path_buf(),
            message: format!(
                "refusing to delete pack file declaring id '{declared_id}' instead of '{expected_id}'"
            ),
        });
    }
    fs::remove_file(source_path).map_err(|error| PackError::Io {
        path: source_path.to_path_buf(),
        message: error.to_string(),
    })?;
    Ok(true)
}

/// Clean up old package files in the target directory that have the same `id` but different extensions. These files will be deleted only when the container boundary is validated and `id` is declared to be consistent.
pub fn remove_alternate_pack_file(
    dest_dir: &Path,
    id: &str,
    keep_format: PackFormat,
) -> Result<(), PackError> {
    validate_pack_id(id)?;
    let stale = dest_dir.join(format!("{id}.{}", keep_format.alternate().extension()));
    match fs::symlink_metadata(&stale) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(PackError::Io {
                path: stale,
                message: error.to_string(),
            });
        }
        Ok(_) => {}
    }
    verify_contained_regular_file(&stale, dest_dir)?;
    if read_declared_pack_id(&stale).ok().as_deref() == Some(id) {
        fs::remove_file(&stale).map_err(|error| PackError::Io {
            path: stale,
            message: error.to_string(),
        })?;
    }
    Ok(())
}

fn verify_contained_regular_file(path: &Path, dir: &Path) -> Result<(), PackError> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack path must not contain '..'".to_owned(),
        });
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if is_symlink_or_reparse_point(&metadata) {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "refusing to operate on symbolic link or reparse point pack file".to_owned(),
        });
    }
    if !metadata.is_file() {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "refusing to operate on non-file pack path".to_owned(),
        });
    }
    let canon_dir = fs::canonicalize(dir).map_err(|error| PackError::Io {
        path: dir.to_path_buf(),
        message: error.to_string(),
    })?;
    let canon_path = fs::canonicalize(path).map_err(|error| PackError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if canon_path.parent() != Some(canon_dir.as_path()) {
        return Err(PackError::Io {
            path: path.to_path_buf(),
            message: "pack path escapes pack directory".to_owned(),
        });
    }
    Ok(())
}

fn ensure_safe_dir(dir: &Path) -> Result<(), PackError> {
    let metadata = fs::symlink_metadata(dir).map_err(|error| PackError::Io {
        path: dir.to_path_buf(),
        message: error.to_string(),
    })?;
    if is_symlink_or_reparse_point(&metadata) {
        return Err(PackError::Io {
            path: dir.to_path_buf(),
            message: "pack directory must not be a symbolic link or reparse point".to_owned(),
        });
    }
    if !metadata.is_dir() {
        return Err(PackError::Io {
            path: dir.to_path_buf(),
            message: "pack path is not a directory".to_owned(),
        });
    }
    Ok(())
}

/// Determine whether the metadata points to symbolic links or NTFS junction points (allow OneDrive/iCloud cloud placeholder redirection).
///
/// In Windows 11, directly detecting `FILE_ATTRIBUTE_REPARSE_POINT` or `0x0400` may accidentally
/// affect cloud-synchronized files. The `FileType::is_symlink()` in the Rust standard library can
/// accurately distinguish between links and placeholders in the cloud.
fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}
