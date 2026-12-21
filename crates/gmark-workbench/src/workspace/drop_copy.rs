// @author kongweiguang

//! 安全的外部文件/目录拖放复制模块。
//!
//! 纯文件系统操作，零 `.unwrap()` / `.expect()`；不跟随符号链接，拒绝目录拷贝到自身或其后代，
//! 冲突时确定性生成唯一名称，绝不覆盖已有用户文件。

use std::fs;
use std::path::{Path, PathBuf};

/// 外部拖放复制中跳过的条目及原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalDropSkip {
    /// 源目录与目标目录相同，或是目标目录的祖先（会造成无限递归）。
    SameOrDescendantTarget,
    /// 遇到符号链接，为安全起见跳过。
    SymlinkSkipped,
    /// 源路径不存在。
    MissingSource,
    /// 文件系统 I/O 错误。
    IoError(String),
}

/// 外部拖放复制的结果报告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalDropCopyReport {
    pub copied: Vec<PathBuf>,
    pub renamed: Vec<(PathBuf, PathBuf)>,
    pub skipped: Vec<ExternalDropSkip>,
}

/// 外部拖放复制的致命错误（目标目录无效等）。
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

/// 根据悬停行解析拖放目标目录。
///
/// - 悬停在目录行上：目标为该目录；
/// - 悬停在文件行上：目标为其父目录（钳制在工作区根内）；
/// - 未悬停任何行：目标为工作区根。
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
        return path.to_path_buf();
    }
    path.parent()
        .filter(|parent| parent.starts_with(workspace_root) || *parent == workspace_root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| workspace_root.to_path_buf())
}

/// 将外部路径安全复制到目标目录，返回结构化报告。
///
/// 冲突时按 `foo (copy).md`、`foo (copy 2).md` 或 `.agents (copy)` 格式生成唯一名称；
/// 目录递归复制时不跟随符号链接，拒绝拷贝到自身或其后代。
pub fn copy_external_paths_to_dir(
    sources: &[PathBuf],
    target_dir: &Path,
) -> Result<ExternalDropCopyReport, ExternalDropCopyError> {
    // 验证目标目录存在且为目录。
    let target_meta = fs::metadata(target_dir)
        .map_err(|_| ExternalDropCopyError::TargetMissing(target_dir.to_path_buf()))?;
    if !target_meta.is_dir() {
        return Err(ExternalDropCopyError::TargetNotDirectory(
            target_dir.to_path_buf(),
        ));
    }
    let canonical_target = normalize_path(target_dir);

    let mut report = ExternalDropCopyReport {
        copied: Vec::new(),
        renamed: Vec::new(),
        skipped: Vec::new(),
    };
    // 同一批次内已预留的目标名称，避免批量拖放时互相冲突。
    let mut reserved: Vec<PathBuf> = Vec::new();

    for source in sources {
        if source.as_os_str().is_empty() {
            report.skipped.push(ExternalDropSkip::MissingSource);
            continue;
        }
        let source_meta = match fs::symlink_metadata(source) {
            Ok(meta) => meta,
            Err(_) => {
                report.skipped.push(ExternalDropSkip::MissingSource);
                continue;
            }
        };
        if source_meta.file_type().is_symlink() {
            report.skipped.push(ExternalDropSkip::SymlinkSkipped);
            continue;
        }
        let canonical_source = normalize_path(source);

        if source_meta.is_dir() {
            // 拒绝目录拷贝到自身或其后代。
            if path_is_same_or_within(&canonical_target, &canonical_source) {
                report
                    .skipped
                    .push(ExternalDropSkip::SameOrDescendantTarget);
                continue;
            }
        }

        let Some(file_name) = source.file_name() else {
            report.skipped.push(ExternalDropSkip::MissingSource);
            continue;
        };
        let desired = canonical_target.join(file_name);
        let final_path = unique_destination(&desired, source_meta.is_dir(), &reserved);
        if final_path != desired {
            reserved.push(final_path.clone());
        }

        let result = if source_meta.is_dir() {
            copy_directory_recursive(&canonical_source, &final_path, &mut report)
        } else if source_meta.is_file() {
            copy_file_safe(&canonical_source, &final_path).map(|()| {
                report.copied.push(final_path.clone());
            })
        } else {
            report.skipped.push(ExternalDropSkip::MissingSource);
            continue;
        };

        if let Err(error) = result {
            report
                .skipped
                .push(ExternalDropSkip::IoError(error.to_string()));
            continue;
        }
        if final_path != desired {
            report.renamed.push((desired, final_path));
        }
    }

    Ok(report)
}

/// 递归复制目录，不跟随符号链接；遇到符号链接时记录跳过。
fn copy_directory_recursive(
    source_dir: &Path,
    target_dir: &Path,
    report: &mut ExternalDropCopyReport,
) -> Result<(), std::io::Error> {
    fs::create_dir_all(target_dir)?;
    report.copied.push(target_dir.to_path_buf());

    let entries = fs::read_dir(source_dir)?;
    for entry_result in entries {
        let entry = entry_result?;
        let entry_path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            report.skipped.push(ExternalDropSkip::SymlinkSkipped);
            continue;
        }
        let Some(name) = entry_path.file_name() else {
            continue;
        };
        let destination = target_dir.join(name);
        if file_type.is_dir() {
            copy_directory_recursive(&entry_path, &destination, report)?;
        } else if file_type.is_file() {
            copy_file_safe(&entry_path, &destination)?;
            report.copied.push(destination);
        }
    }
    Ok(())
}

/// 安全复制单个文件（不跟随符号链接）。
fn copy_file_safe(source: &Path, destination: &Path) -> Result<(), std::io::Error> {
    let meta = fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "symlink source refused",
        ));
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(source, destination)?;
    Ok(())
}

/// 为目标路径生成唯一名称；已存在或已被同批次预留时追加 ` (copy)` / ` (copy N)`。
fn unique_destination(desired: &Path, is_dir: bool, reserved: &[PathBuf]) -> PathBuf {
    if !desired.exists() && !reserved.iter().any(|p| paths_eq(p, desired)) {
        return desired.to_path_buf();
    }
    let parent = desired.parent().unwrap_or_else(|| Path::new("."));
    let file_name = desired
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let (stem, extension) = split_file_stem_extension(&file_name, is_dir);
    for index in 1..10_000usize {
        let candidate_name = if index == 1 {
            format!("{stem} (copy){extension}")
        } else {
            format!("{stem} (copy {index}){extension}")
        };
        let candidate = parent.join(&candidate_name);
        if !candidate.exists() && !reserved.iter().any(|p| paths_eq(p, &candidate)) {
            return candidate;
        }
    }
    // 极端情况下回退到带时间戳的名称，避免无限循环。
    let fallback = format!(
        "{stem} (copy {}){extension}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    parent.join(fallback)
}

/// 拆分文件名为词干与扩展名；目录、点文件、无扩展名文件的扩展名部分为空。
fn split_file_stem_extension(file_name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (file_name.to_owned(), String::new());
    }
    // 点文件（如 `.agents`）或无扩展名文件：整体作为词干。
    if file_name.starts_with('.') && file_name[1..].find('.').is_none() {
        return (file_name.to_owned(), String::new());
    }
    match file_name.rfind('.') {
        Some(idx) if idx > 0 => (file_name[..idx].to_owned(), file_name[idx..].to_owned()),
        _ => (file_name.to_owned(), String::new()),
    }
}

/// 尽力规范化路径；Windows 上剥离扩展前缀，失败时回退到词法清理。
fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|_| clean_lexical(path))
}

#[cfg(windows)]
fn strip_verbatim(path: &Path) -> PathBuf {
    if let Some(text) = path.to_str() {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

#[cfg(not(windows))]
fn strip_verbatim(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn clean_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 判断 `path` 是否与 `prefix` 相同或是其后代（跨平台大小写不敏感）。
fn path_is_same_or_within(path: &Path, prefix: &Path) -> bool {
    if cfg!(windows) {
        let a: Vec<String> = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let b: Vec<String> = prefix
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        b.len() <= a.len() && a[..b.len()] == b[..]
    } else {
        path.starts_with(prefix)
    }
}

fn paths_eq(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase()
    } else {
        left == right
    }
}
