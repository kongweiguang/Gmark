// @author kongweiguang

//! Validated copy-on-export asset directory management and cancellable file streaming.

use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(windows)]
use std::os::windows::fs::MetadataExt as _;

use anyhow::{Context as _, anyhow};

use crate::ExportCancellation;

#[derive(Debug)]
pub(crate) struct ExportAssetDirectory {
    pub(crate) path: PathBuf,
    pub(crate) canonical_path: PathBuf,
    pub(crate) canonical_export_directory: PathBuf,
    pub(crate) created_by_export: bool,
}

impl ExportAssetDirectory {
    pub(crate) fn ensure_current(&self) -> anyhow::Result<()> {
        let canonical_path =
            validate_export_asset_directory(&self.path, &self.canonical_export_directory)?;
        if canonical_path != self.canonical_path {
            return Err(anyhow!(
                "asset directory '{}' changed while preparing the export",
                self.path.display()
            ));
        }
        Ok(())
    }
}

/// Streams a resource copy without overwriting an existing path. A cancelled
/// copy removes its own partial output while preserving any prior target.
pub fn copy_export_asset_cancellable<C: ExportCancellation + ?Sized>(
    source: &Path,
    target: &Path,
    cancelled: &C,
) -> anyhow::Result<()> {
    let mut target_created = false;
    let result = (|| {
        let source_file = File::open(source)
            .with_context(|| format!("failed to open resource '{}'", source.display()))?;
        // exists 仅做确定命名，create_new 才是禁止竞态覆盖的最终防线。
        let target_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .with_context(|| format!("failed to create resource '{}'", target.display()))?;
        target_created = true;
        let mut reader = BufReader::new(source_file);
        let mut writer = BufWriter::new(target_file);
        let mut buffer = vec![0_u8; 256 * 1024];
        loop {
            if cancelled.is_cancelled() {
                return Err(anyhow!("export cancelled"));
            }
            let read = reader
                .read(&mut buffer)
                .with_context(|| format!("failed to read resource '{}'", source.display()))?;
            if read == 0 {
                break;
            }
            writer
                .write_all(&buffer[..read])
                .with_context(|| format!("failed to copy resource to '{}'", target.display()))?;
        }
        writer
            .flush()
            .with_context(|| format!("failed to finish resource '{}'", target.display()))
    })();
    if result.is_err() && target_created {
        let _ = fs::remove_file(target);
    }
    result
}

pub(crate) fn ensure_export_asset_directory<'a>(
    prepared: &'a mut Option<ExportAssetDirectory>,
    export_directory: &Path,
    asset_directory: &Path,
    created_asset_dir: &mut Option<PathBuf>,
    owned_asset_dir: &mut Option<PathBuf>,
) -> anyhow::Result<&'a ExportAssetDirectory> {
    if prepared.is_none() {
        let directory = prepare_export_asset_directory(export_directory, asset_directory)?;
        if directory.created_by_export {
            *created_asset_dir = Some(directory.path.clone());
            *owned_asset_dir = Some(directory.canonical_path.clone());
        }
        *prepared = Some(directory);
    }
    let Some(directory) = prepared.as_ref() else {
        return Err(anyhow!("failed to retain the export asset directory"));
    };
    directory.ensure_current()?;
    Ok(directory)
}

pub(crate) fn validate_export_asset_target(
    asset_directory: &ExportAssetDirectory,
    target: &Path,
) -> anyhow::Result<()> {
    asset_directory.ensure_current()?;
    if target.parent() != Some(asset_directory.canonical_path.as_path()) {
        return Err(anyhow!(
            "resource target '{}' is outside the validated asset directory '{}'",
            target.display(),
            asset_directory.canonical_path.display()
        ));
    }
    Ok(())
}

pub(crate) fn public_export_asset_path(
    asset_directory: &ExportAssetDirectory,
    target: &Path,
) -> PathBuf {
    target.file_name().map_or_else(
        || target.to_owned(),
        |file_name| asset_directory.path.join(file_name),
    )
}

pub(crate) fn select_export_asset_target(
    source: &Path,
    asset_directory: &ExportAssetDirectory,
    file_name: &str,
) -> anyhow::Result<(PathBuf, bool)> {
    asset_directory.ensure_current()?;
    let preferred = asset_directory.canonical_path.join(file_name);
    match fs::symlink_metadata(&preferred) {
        Ok(metadata) if is_regular_asset_file(&metadata) => {
            // 附件可能很大，相同内容比较不能同时整文件读入内存。
            if files_have_same_contents(source, &preferred)
                .with_context(|| format!("failed to compare resource '{}'", preferred.display()))?
            {
                Ok((preferred, true))
            } else {
                Ok((
                    unique_export_asset_path(&asset_directory.canonical_path, file_name)?,
                    false,
                ))
            }
        }
        Ok(_) => Ok((
            unique_export_asset_path(&asset_directory.canonical_path, file_name)?,
            false,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((preferred, false)),
        Err(error) => Err(error).with_context(|| {
            format!(
                "failed to inspect resource target '{}'",
                preferred.display()
            )
        }),
    }
}

pub(crate) fn cleanup_created_resources(
    created_files: &[PathBuf],
    created_asset_dir: Option<&Path>,
) {
    for path in created_files {
        let remove = fs::symlink_metadata(path)
            .map(|metadata| is_regular_asset_file(&metadata))
            .unwrap_or(false);
        if remove {
            let _ = fs::remove_file(path);
        }
    }
    if let Some(directory) = created_asset_dir {
        let _ = fs::remove_dir(directory);
    }
}

pub(crate) fn relative_export_asset_href(asset_directory_name: &str, file_name: &str) -> String {
    let Ok(mut url) = url::Url::parse("https://gmark.invalid/") else {
        return format!("./{asset_directory_name}/{file_name}");
    };
    let Ok(mut segments) = url.path_segments_mut() else {
        return format!("./{asset_directory_name}/{file_name}");
    };
    segments.push(asset_directory_name).push(file_name);
    drop(segments);
    format!(".{}", url.path())
}

fn prepare_export_asset_directory(
    export_directory: &Path,
    asset_directory: &Path,
) -> anyhow::Result<ExportAssetDirectory> {
    fs::create_dir_all(export_directory).with_context(|| {
        format!(
            "failed to create HTML export parent directory '{}'",
            export_directory.display()
        )
    })?;
    let canonical_export_directory = canonical_directory(export_directory, "HTML export parent")?;
    let created_by_export = match fs::symlink_metadata(asset_directory) {
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::create_dir(asset_directory) {
                Ok(()) => true,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "failed to create asset directory '{}'",
                            asset_directory.display()
                        )
                    });
                }
            }
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "failed to inspect asset directory '{}'",
                    asset_directory.display()
                )
            });
        }
    };
    let canonical_path =
        validate_export_asset_directory(asset_directory, &canonical_export_directory)?;
    Ok(ExportAssetDirectory {
        path: asset_directory.to_owned(),
        canonical_path,
        canonical_export_directory,
        created_by_export,
    })
}

fn canonical_directory(path: &Path, description: &str) -> anyhow::Result<PathBuf> {
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("failed to canonicalize {description} '{}'", path.display()))?;
    if !fs::metadata(&canonical)
        .with_context(|| format!("failed to inspect {description} '{}'", canonical.display()))?
        .is_dir()
    {
        return Err(anyhow!(
            "{description} '{}' is not a directory",
            path.display()
        ));
    }
    Ok(canonical)
}

fn validate_export_asset_directory(
    asset_directory: &Path,
    canonical_export_directory: &Path,
) -> anyhow::Result<PathBuf> {
    let metadata = fs::symlink_metadata(asset_directory).with_context(|| {
        format!(
            "failed to inspect asset directory '{}'",
            asset_directory.display()
        )
    })?;
    if is_link_or_reparse_point(&metadata) {
        return Err(anyhow!(
            "refusing redirected asset directory '{}'",
            asset_directory.display()
        ));
    }
    if !metadata.file_type().is_dir() {
        return Err(anyhow!(
            "asset path '{}' is not a directory",
            asset_directory.display()
        ));
    }

    let canonical_path = canonical_directory(asset_directory, "asset directory")?;
    if !canonical_path.starts_with(canonical_export_directory) {
        return Err(anyhow!(
            "asset directory '{}' resolves outside HTML export parent '{}'",
            asset_directory.display(),
            canonical_export_directory.display()
        ));
    }
    Ok(canonical_path)
}

fn is_regular_asset_file(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_file() && !is_link_or_reparse_point(metadata)
}

/// Checks whether metadata represents a symlink or (on Windows) any reparse point.
fn is_link_or_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        metadata.file_type().is_symlink()
            || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn unique_export_asset_path(directory: &Path, preferred_name: &str) -> anyhow::Result<PathBuf> {
    let preferred = Path::new(preferred_name);
    let stem = preferred
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("resource");
    let extension = preferred.extension().and_then(|value| value.to_str());
    for index in 0.. {
        let name = if index == 0 {
            preferred_name.to_owned()
        } else if let Some(extension) = extension {
            format!("{stem}{index}.{extension}")
        } else {
            format!("{stem}{index}")
        };
        let candidate = directory.join(name);
        match fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Ok(_) => {}
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "failed to inspect resource target '{}'",
                        candidate.display()
                    )
                });
            }
        }
    }
    unreachable!("unbounded asset name search should always return")
}

fn files_have_same_contents(source: &Path, target: &Path) -> std::io::Result<bool> {
    if fs::metadata(source)?.len() != fs::metadata(target)?.len() {
        return Ok(false);
    }
    let mut source = BufReader::new(File::open(source)?);
    let mut target = BufReader::new(File::open(target)?);
    let mut source_buffer = [0_u8; 64 * 1024];
    let mut target_buffer = [0_u8; 64 * 1024];
    loop {
        let source_length = source.read(&mut source_buffer)?;
        let target_length = target.read(&mut target_buffer)?;
        if source_length != target_length
            || source_buffer[..source_length] != target_buffer[..target_length]
        {
            return Ok(false);
        }
        if source_length == 0 {
            return Ok(true);
        }
    }
}
