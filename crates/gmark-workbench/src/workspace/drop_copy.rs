// @author kongweiguang

//! 安全的外部文件/目录拖放复制模块。
//!
//! 纯文件系统操作，零 `.unwrap()` / `.expect()`；不跟随符号链接或重解析点，拒绝目录拷贝到自身或其后代，
//! 冲突时确定性生成唯一名称，绝不覆盖已有用户文件。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::paths::{canonicalize_path_for_io, path_identity_eq, path_identity_is_within};

/// 外部拖放复制中主动跳过的条目；每个变体都保留触发跳过的源路径。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalDropSkip {
    /// 目标目录与源目录相同或位于源目录内，继续复制会造成递归。
    SameOrDescendantTarget { source: PathBuf },
    /// 遇到符号链接、 junction、挂载点或其他 Windows 重解析点。
    SymlinkOrReparseSkipped { source: PathBuf },
    /// 源路径不存在。
    MissingSource { source: PathBuf },
    /// 规范化后的子目录逃逸出源根目录，或与根目录意外重合。
    OutsideSourceRoot { source: PathBuf },
    /// 既非常规文件也不是目录的特殊文件类型。
    UnsupportedFileType { source: PathBuf },
}

/// 外部拖放复制的结果报告。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalDropCopyReport {
    pub copied: Vec<PathBuf>,
    pub renamed: Vec<(PathBuf, PathBuf)>,
    pub skipped: Vec<ExternalDropSkip>,
    /// 每个失败源路径及可展示的原因；目录内部分失败不会中断其他兄弟条目。
    pub failed: Vec<(PathBuf, String)>,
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

impl ExternalDropSkip {
    /// 返回产生该跳过项的源路径，供结构化日志和本地化摘要共同使用。
    fn source(&self) -> &Path {
        match self {
            Self::SameOrDescendantTarget { source }
            | Self::SymlinkOrReparseSkipped { source }
            | Self::MissingSource { source }
            | Self::OutsideSourceRoot { source }
            | Self::UnsupportedFileType { source } => source,
        }
    }

    /// 返回不含路径的本地化原因，路径由摘要统一添加，避免各变体重复拼接。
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

/// 将结构化复制报告格式化为侧栏通知；没有可展示的结果时返回 `None`。
///
/// 跳过或失败均升级为警告；有多个问题时优先展示首个失败，否则展示首个跳过原因。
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
            format!("已复制 {copied} 项到 workspace")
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

/// 生成英文项数标签，避免通知出现 `1 items`。
fn english_item_count(count: usize) -> String {
    format!("{count} {}", if count == 1 { "item" } else { "items" })
}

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
        .filter(|parent| path_identity_is_within(parent, workspace_root))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| workspace_root.to_path_buf())
}

/// 将外部路径安全复制到目标目录，返回结构化报告。
///
/// 冲突时按 `foo (copy).md`、`foo (copy 2).md` 或 `.agents (copy)` 格式生成唯一名称；
/// 所有 I/O 都保留 canonical/verbatim 路径，目录递归不跟随任何重解析点，部分失败逐项记录。
pub fn copy_external_paths_to_dir(
    sources: &[PathBuf],
    target_dir: &Path,
) -> Result<ExternalDropCopyReport, ExternalDropCopyError> {
    // 目标必须先存在且为目录；非 NotFound 错误保留原因，不能伪装成“缺失”。
    let target_meta = fs::metadata(target_dir).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            ExternalDropCopyError::TargetMissing(target_dir.to_path_buf())
        } else {
            ExternalDropCopyError::IoError(format!(
                "failed to access target directory '{}': {error}",
                target_dir.display()
            ))
        }
    })?;
    if !target_meta.is_dir() {
        return Err(ExternalDropCopyError::TargetNotDirectory(
            target_dir.to_path_buf(),
        ));
    }
    let canonical_target = canonicalize_path_for_io(target_dir).map_err(|error| {
        ExternalDropCopyError::IoError(format!(
            "failed to canonicalize target directory '{}': {error}",
            target_dir.display()
        ))
    })?;

    let mut report = ExternalDropCopyReport::default();
    // 同一批次内所有已选目标都预留，防止大小写变体或失败重试互相冲突。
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
        if is_reparse_or_symlink(&source_meta) {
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
        let final_path = unique_destination(&desired, source_meta.is_dir(), &reserved);
        reserved.push(final_path.clone());

        let copy_succeeded = if source_meta.is_dir() {
            match copy_directory_recursive(
                &canonical_source,
                &canonical_source,
                &final_path,
                &mut report,
            ) {
                Ok(()) => true,
                Err(error) => {
                    report
                        .failed
                        .push((canonical_source.clone(), error.to_string()));
                    false
                }
            }
        } else if source_meta.is_file() {
            copy_file_and_record(&canonical_source, &final_path, &mut report)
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

/// 递归复制目录；`canonical_source_root` 在整棵递归树中保持不变，用于限制每个子目录。
///
/// 单个子项失败只记录到报告并继续兄弟项；当前目录自身无法创建或读取时才向调用方返回错误。
fn copy_directory_recursive(
    source_dir: &Path,
    canonical_source_root: &Path,
    target_dir: &Path,
    report: &mut ExternalDropCopyReport,
) -> Result<(), io::Error> {
    fs::create_dir_all(target_dir).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "failed to create target directory '{}': {error}",
                target_dir.display()
            ),
        )
    })?;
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
        if is_reparse_or_symlink(&meta) {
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
            // 在递归前同时验证 canonical containment；重解析点检查之外再提供一层逃逸防护。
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

/// 复制一个文件并立即记录成功、跳过或失败，返回是否成功以供顶层处理重命名报告。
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
        Err(CopyFileError::ReparseOrSymlink) => {
            report
                .skipped
                .push(ExternalDropSkip::SymlinkOrReparseSkipped {
                    source: source.to_path_buf(),
                });
            false
        }
        Err(CopyFileError::Io(error)) => {
            report.failed.push((
                source.to_path_buf(),
                format!("failed to copy to '{}': {error}", destination.display()),
            ));
            false
        }
    }
}

/// 在复制前再次检查源元数据，缩小检查与 I/O 之间的重解析点替换窗口。
fn copy_file_safe(source: &Path, destination: &Path) -> Result<(), CopyFileError> {
    let meta = fs::symlink_metadata(source)?;
    if is_reparse_or_symlink(&meta) {
        return Err(CopyFileError::ReparseOrSymlink);
    }
    if !meta.is_file() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "source is not a regular file").into(),
        );
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(source, destination)?;
    Ok(())
}

/// 区别对待复制期间新出现的重解析点和普通 I/O 失败，避免安全跳过被误报为损坏文件。
#[derive(Debug)]
enum CopyFileError {
    ReparseOrSymlink,
    Io(io::Error),
}

impl From<io::Error> for CopyFileError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 同时识别所有平台的符号链接，以及 Windows 上非 symlink 类型的 junction/挂载点/重解析点。
fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 为目标路径生成唯一名称；已存在或已被同批次预留时追加 ` (copy)` / ` (copy N)`。
fn unique_destination(desired: &Path, is_dir: bool, reserved: &[PathBuf]) -> PathBuf {
    if !path_entry_may_exist(desired)
        && !reserved.iter().any(|path| path_identity_eq(path, desired))
    {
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
        if !path_entry_may_exist(&candidate)
            && !reserved
                .iter()
                .any(|path| path_identity_eq(path, &candidate))
        {
            return candidate;
        }
    }
    // 极端情况下回退到带时间戳的名称，避免无限循环。
    let fallback = format!(
        "{stem} (copy {}){extension}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0)
    );
    parent.join(fallback)
}

/// 将元数据查询失败也视为目标可能存在，避免权限或瞬时 I/O 错误导致覆盖已有文件。
fn path_entry_may_exist(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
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
        Some(index) if index > 0 => (file_name[..index].to_owned(), file_name[index..].to_owned()),
        _ => (file_name.to_owned(), String::new()),
    }
}
