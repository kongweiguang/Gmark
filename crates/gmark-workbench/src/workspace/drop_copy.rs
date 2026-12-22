// @author kongweiguang

//! 安全的外部文件/目录拖放复制模块。
//!
//! 纯文件系统操作，零 `.unwrap()` / `.expect()`；不跟随符号链接或重解析点，拒绝目录拷贝到自身或其后代，
//! 冲突时确定性生成唯一名称，绝不覆盖已有用户文件。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::paths::{
    canonicalize_path_for_io, is_symlink_or_junction, path_identity_eq, path_identity_is_within,
};

/// 同批/并发外部复制临时文件命名自增序号，确保临时文件绝不撞名。
static COPY_TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 顶层独占创建的冲突重试上限，避免极端并发下无限循环。
const TOP_LEVEL_CONFLICT_RETRIES: usize = 32;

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

/// 生成英文项数标签，避免通知出现 `1 items`。
fn english_item_count(count: usize) -> String {
    format!("{count} {}", if count == 1 { "item" } else { "items" })
}

/// 根据悬停行解析拖放目标目录。
///
/// - 悬停在目录行上：仅当目录位于工作区根内时使用，否则回退到工作区根；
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
        // 目录行同样必须受工作区根约束，防止悬停外部路径时把复制目标带出工作区。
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

/// 将外部路径安全复制到工作区内的目标目录。
///
/// 同时规范化工作区根与目标目录，拒绝目标自身为符号链接/重解析点或规范化后逃逸工作区根，
/// 通过后复用底层复制实现以保持全部冲突命名与部分失败语义。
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

/// 校验复制目标存在、自身非符号链接/重解析点且为目录，返回 canonical 路径。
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

/// 将外部路径安全复制到目标目录，返回结构化报告。
///
/// 冲突时按 `foo (copy).md`、`foo (copy 2).md` 或 `.agents (copy)` 格式生成唯一名称；
/// 所有 I/O 都保留 canonical/verbatim 路径，目录递归不跟随任何重解析点，部分失败逐项记录。
pub fn copy_external_paths_to_dir(
    sources: &[PathBuf],
    target_dir: &Path,
) -> Result<ExternalDropCopyReport, ExternalDropCopyError> {
    // 目标必须先存在且为真实目录；非 NotFound 错误保留原因，不能伪装成“缺失”。
    let canonical_target = validate_target_directory(target_dir)?;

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

/// 顶层条目独占复制入口：目录用 `create_dir`、文件用 `create_new`，并发冲突时换名重试 32 次。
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

/// 递归复制目录；`canonical_source_root` 在整棵递归树中保持不变，用于限制每个子目录。
///
/// 调用方负责先行独占创建 `target_dir`；单个子项失败只记录到报告并继续兄弟项，
/// 当前目录自身无法读取时才向调用方返回错误。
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
            // 子目录同样使用 create_dir 独占创建，失败仅记录当前条目，不影响兄弟项。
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
        Err(error) => {
            record_copy_file_error(source, destination, error, report);
            false
        }
    }
}

/// 将单文件复制错误写入结构化报告，区分安全跳过与 I/O 失败。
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

/// 独占复制单文件：先写入同目录自有临时文件并同步权限，再以 `rename_noreplace` 原子发布。
///
/// 避免其他读者看到半成品文件、保留 Unix 可执行位等权限语义，且任何失败只清理自有临时文件，
/// 绝不按目标路径误删并发创建的他方文件。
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

/// 在目标父目录创建当前进程独占拥有的临时文件，用于安全发布复制结果。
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

/// 区别对待复制期间新出现的重解析点和普通 I/O 失败，避免安全跳过被误报为损坏文件。
#[derive(Debug)]
enum CopyFileError {
    ReparseOrSymlink,
    Io(io::Error),
}

impl CopyFileError {
    /// 判断是否为目标已存在导致的独占创建冲突，供顶层换名重试。
    fn is_already_exists(&self) -> bool {
        matches!(self, Self::Io(error) if error.kind() == io::ErrorKind::AlreadyExists)
    }
}

impl From<io::Error> for CopyFileError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 预留一个顶层唯一目标并写入同批次预留表，防止同批复制互相占用同一名称。
fn reserve_unique_destination(
    desired: &Path,
    is_dir: bool,
    reserved: &mut Vec<PathBuf>,
) -> PathBuf {
    let candidate = unique_destination(desired, is_dir, reserved);
    reserved.push(candidate.clone());
    candidate
}

/// 释放冲突重试前的旧预留，确保预留表只保留当前有效候选。
fn release_reserved_destination(reserved: &mut Vec<PathBuf>, path: &Path) {
    if let Some(index) = reserved
        .iter()
        .position(|candidate| path_identity_eq(candidate, path))
    {
        reserved.remove(index);
    }
}

/// 判断候选路径是否既不存在也未被同批次预留。
fn candidate_is_available(candidate: &Path, reserved: &[PathBuf]) -> bool {
    !path_entry_may_exist(candidate)
        && !reserved
            .iter()
            .any(|path| path_identity_eq(path, candidate))
}

/// 为目标路径生成唯一名称；已存在或已被同批次预留时追加 ` (copy)` / ` (copy N)`。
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
    // 极端情况下回退到带时间戳的名称，并继续检查占用与同批预留，绝不返回未经检查的候选。
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    // 固定上限避免目标目录永久不可读时无限自旋；耗尽时返回最后一个候选，交由调用方独占创建失败。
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
