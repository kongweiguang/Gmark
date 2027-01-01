// @author kongweiguang

//! File validation, directory scanning, import, export and safe deletion primitives for declarative snippet packs.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;

use crate::pack_id::{
    MAX_PACK_BYTES, PackKind, atomic_write_pack_file, has_allowed_pack_extension,
};

use super::types::{SnippetLoadDiagnostic, SnippetPack};

#[derive(Deserialize)]
struct PackIdOnly {
    id: String,
}

#[derive(Clone, Debug)]
pub(crate) struct LoadedSnippetPack {
    pub(crate) pack: SnippetPack,
    pub(crate) path: PathBuf,
}

pub(crate) struct DirLoadOutcome {
    pub(crate) packs: BTreeMap<String, LoadedSnippetPack>,
    pub(crate) diagnostics: Vec<SnippetLoadDiagnostic>,
    pub(crate) dir_error: bool,
}

/// Validates and parses a single `.json` or `.toml` snippet pack file.
///
/// Rejects symlinks/reparse points, non-regular files and files over `MAX_PACK_BYTES` before reading,
/// and re-limits bytes via `take` while reading to guard against file growth between validation and reading.
pub(crate) fn validate_pack_file(path: &Path) -> Result<SnippetPack> {
    let ext = normalized_pack_extension(path)?;
    let text = read_bounded_regular_text(path)?;
    let mut pack: SnippetPack = match ext {
        "json" => serde_json::from_str(&text).context("failed to parse JSON snippet pack")?,
        "toml" => toml::from_str(&text).context("failed to parse TOML snippet pack")?,
        _ => bail!("unsupported snippet pack extension '{ext}'"),
    };
    pack.validate_and_normalize()?;
    Ok(pack)
}

fn read_bounded_regular_text(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path).context("failed to inspect snippet pack")?;
    // Use FileType::is_symlink() to cover symlinks and NTFS junctions while letting OneDrive/iCloud cloud placeholder files through.
    if metadata.file_type().is_symlink() {
        bail!("snippet pack must not be a symbolic link or reparse point");
    }
    if !metadata.is_file() {
        bail!("snippet pack is not a regular file");
    }
    if metadata.len() > MAX_PACK_BYTES as u64 {
        bail!("snippet pack exceeds maximum size of {MAX_PACK_BYTES} bytes");
    }

    let file = File::open(path).context("failed to open snippet pack")?;
    let mut raw = Vec::with_capacity(metadata.len().min(MAX_PACK_BYTES as u64) as usize);
    file.take((MAX_PACK_BYTES as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .context("failed to read snippet pack")?;
    if raw.len() > MAX_PACK_BYTES {
        bail!("snippet pack exceeds maximum size of {MAX_PACK_BYTES} bytes");
    }
    String::from_utf8(raw).context("snippet pack is not valid UTF-8")
}

fn read_declared_pack_id(path: &Path) -> Result<String> {
    let ext = normalized_pack_extension(path)?;
    let text = read_bounded_regular_text(path)?;
    let parsed: PackIdOnly = match ext {
        "json" => serde_json::from_str(&text).context("failed to parse JSON snippet pack id")?,
        "toml" => toml::from_str(&text).context("failed to parse TOML snippet pack id")?,
        _ => bail!("unsupported snippet pack extension '{ext}'"),
    };
    Ok(parsed.id.trim().to_owned())
}

/// Deterministically scans all `.json`/`.toml` snippet packs in a directory in lexicographic order.
///
/// A missing directory is treated as a valid empty state; symlink/reparse-point directories and other directory-level IO errors are
/// distinguished explicitly via `dir_error = true`, letting upper layers preserve the previously valid registry state.
pub(crate) fn load_dir(dir: &Path) -> DirLoadOutcome {
    if let Err(err) = ensure_safe_dir_or_missing(dir) {
        return DirLoadOutcome {
            packs: BTreeMap::new(),
            diagnostics: vec![SnippetLoadDiagnostic {
                path: dir.to_path_buf(),
                message: format!("{err:#}"),
            }],
            dir_error: true,
        };
    }

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DirLoadOutcome {
                packs: BTreeMap::new(),
                diagnostics: Vec::new(),
                dir_error: false,
            };
        }
        Err(err) => {
            return DirLoadOutcome {
                packs: BTreeMap::new(),
                diagnostics: vec![SnippetLoadDiagnostic {
                    path: dir.to_path_buf(),
                    message: format!("failed to read snippet directory: {err}"),
                }],
                dir_error: true,
            };
        }
    };

    let mut diagnostics = Vec::new();
    let mut candidate_paths = Vec::new();
    for entry in entries {
        match entry {
            Ok(item) => {
                let path = item.path();
                if has_allowed_pack_extension(PackKind::Snippet, &path) {
                    candidate_paths.push(path);
                }
            }
            Err(err) => diagnostics.push(SnippetLoadDiagnostic {
                path: dir.to_path_buf(),
                message: format!("failed to inspect snippet directory entry: {err}"),
            }),
        }
    }
    candidate_paths.sort();

    let mut packs: BTreeMap<String, LoadedSnippetPack> = BTreeMap::new();
    for path in candidate_paths {
        match validate_pack_file(&path) {
            Ok(pack) => {
                if let Some(existing) = packs.get(&pack.id) {
                    diagnostics.push(SnippetLoadDiagnostic {
                        path,
                        message: format!(
                            "duplicate snippet pack id '{}' (already loaded from '{}')",
                            pack.id,
                            file_label(&existing.path)
                        ),
                    });
                    continue;
                }
                let id = pack.id.clone();
                packs.insert(id, LoadedSnippetPack { pack, path });
            }
            Err(err) => diagnostics.push(SnippetLoadDiagnostic {
                path,
                message: format!("{err:#}"),
            }),
        }
    }

    DirLoadOutcome {
        packs,
        diagnostics,
        dir_error: false,
    }
}

/// Pre-validates the source snippet pack, writes it atomically into the target directory and cleans up old-format sibling files of the same pack ID.
pub(crate) fn import_pack_file(src: &Path, dest_dir: &Path) -> Result<String> {
    let ext = normalized_pack_extension(src)?;
    let pack = validate_pack_file(src)?;
    let serialized = match ext {
        "json" => serde_json::to_string_pretty(&pack)
            .context("failed to serialize snippet pack as JSON")?,
        "toml" => {
            toml::to_string_pretty(&pack).context("failed to serialize snippet pack as TOML")?
        }
        _ => bail!("unsupported snippet pack extension '{ext}'"),
    };
    if serialized.len() > MAX_PACK_BYTES {
        bail!(
            "normalized snippet pack '{}' exceeds maximum size of {MAX_PACK_BYTES} bytes",
            pack.id
        );
    }

    ensure_safe_dir_or_missing(dest_dir)?;
    let dest_path = dest_dir.join(format!("{}.{ext}", pack.id));
    atomic_write_pack_file(&dest_path, serialized.as_bytes())?;

    let alternate_ext = if ext == "json" { "toml" } else { "json" };
    let alternate_path = dest_dir.join(format!("{}.{alternate_ext}", pack.id));
    remove_sibling_if_matching_id(&alternate_path, dest_dir, &pack.id)?;

    Ok(pack.id)
}

/// Exports a loaded snippet pack as a formatted JSON string.
pub(crate) fn export_pack_json(pack: &SnippetPack) -> Result<String> {
    serde_json::to_string_pretty(pack).context("failed to export snippet pack as JSON")
}

/// Safely deletes the file of the given `pack_id` at its real loaded path.
///
/// Before deletion, validates the directory is not a symlink/reparse point, that `source_path` lies strictly inside `dir` without `..`,
/// and re-reads the file to confirm the declared `id` still equals `pack_id`, preventing mis-deletion from external renames or swaps.
pub(crate) fn delete_loaded_pack_file(
    pack_id: &str,
    source_path: &Path,
    dir: &Path,
) -> Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                bail!(
                    "snippet directory '{}' must not be a symbolic link or reparse point",
                    dir.display()
                );
            }
            if !metadata.is_dir() {
                bail!("snippet path '{}' is not a directory", dir.display());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to inspect snippet directory '{}'", dir.display())
            });
        }
    }

    match fs::symlink_metadata(source_path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(err).context("failed to inspect snippet pack");
        }
    }

    verify_contained_regular_file(source_path, dir)?;
    let declared_id = read_declared_pack_id(source_path)
        .context("failed to verify snippet pack id before deletion")?;
    if declared_id != pack_id {
        bail!(
            "refusing to delete snippet pack '{}': file declares id '{declared_id}' instead of '{pack_id}'",
            file_label(source_path)
        );
    }

    fs::remove_file(source_path).with_context(|| {
        format!(
            "failed to remove snippet pack '{}'",
            file_label(source_path)
        )
    })?;
    Ok(true)
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn normalized_pack_extension(path: &Path) -> Result<&'static str> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("json") => Ok("json"),
        Some("toml") => Ok("toml"),
        _ => bail!("unsupported snippet pack extension (expected .json or .toml)"),
    }
}

fn ensure_safe_dir_or_missing(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                bail!("snippet directory must not be a symbolic link or reparse point");
            }
            if !metadata.is_dir() {
                bail!("snippet path is not a directory");
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).context("failed to inspect snippet directory"),
    }
}

fn verify_contained_regular_file(path: &Path, dir: &Path) -> Result<()> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        bail!("snippet pack path must not contain '..'");
    }
    let metadata = fs::symlink_metadata(path).context("failed to inspect snippet pack")?;
    if metadata.file_type().is_symlink() {
        bail!("refusing to operate on symbolic link or reparse point snippet pack");
    }
    if !metadata.is_file() {
        bail!("refusing to operate on non-file snippet pack path");
    }
    let canon_dir = fs::canonicalize(dir).context("failed to canonicalize snippet directory")?;
    let canon_path = fs::canonicalize(path).context("failed to canonicalize snippet pack")?;
    if canon_path.parent() != Some(canon_dir.as_path()) {
        bail!("snippet pack path escapes snippet directory");
    }
    Ok(())
}

fn remove_sibling_if_matching_id(path: &Path, dir: &Path, expected_id: &str) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).context("failed to inspect sibling snippet pack"),
    }
    verify_contained_regular_file(path, dir)?;
    match read_declared_pack_id(path) {
        Ok(declared_id) if declared_id == expected_id => {
            fs::remove_file(path).with_context(|| {
                format!(
                    "failed to remove stale sibling snippet pack '{}'",
                    file_label(path)
                )
            })?;
            Ok(true)
        }
        Ok(_) | Err(_) => Ok(false),
    }
}
