// @author kongweiguang

//! 安全的跨文件原子替换引擎（规划期指纹与脏标签隔离、执行期并发守卫、BOM/换行保持与同目录原子落盘）。
//!
//! 闭环不变量：
//! - 规划阶段 [`plan_workspace_replace`] 记录每个文件的 `(len, modified)` 磁盘指纹并将打开的脏标签
//!   隔离到 `skipped_dirty`，绝不覆写未保存编辑；
//! - 执行阶段 [`execute_workspace_replace`] 在后台线程运行，写入前复检磁盘指纹，若文件已变动则报冲突并跳过；
//! - 替换过程保持原文件的 UTF-8 BOM 与 `\r\n`/`\n` 行尾风格，通过同目录临时文件 + 原子重命名落盘；
//! - 替换完成后由侧栏发出 `WorkspaceAction::FilesReplaced`，驱动 `Workbench` 刷新所有已打开的干净标签。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use super::paths::{
    canonicalize_parent_preserving_leaf, normalize_workspace_path, path_identity_is_within,
    paths_match, relative_display,
};
use super::search::{SEARCH_MAX_FILE_BYTES, WorkspaceSearchOptions};
use super::search_matcher::{CompiledSearchMatcher, is_likely_binary};

/// 单文件替换允许的最大匹配计数上限，避免病态输入导致无限分配。
const MAX_REPLACE_MATCHES_PER_FILE: usize = 100_000;
/// 临时文件命名自增序号，确保并发或连续替换绝不撞名。
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 磁盘文件修改指纹，用于规划与执行阶段检测并发外部修改。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileDiskFingerprint {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl FileDiskFingerprint {
    fn from_metadata(meta: &fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

/// 目标文件在当前工作台中的打开与脏状态分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenFileTabState {
    /// 未在任何窗格中打开。
    Closed,
    /// 已在窗格中打开且无未保存更改，替换落盘后应自动重载。
    OpenClean,
    /// 已在窗格中打开且含未保存更改，必须跳过以防覆盖用户编辑。
    OpenDirty,
}

/// 从 `Workbench::pane_tree()` 采集的单个已打开标签状态快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTabReplaceState {
    pub path: PathBuf,
    pub dirty: bool,
}

/// 单个待替换文件的规划条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceReplaceFilePlan {
    pub path: PathBuf,
    pub relative_path: String,
    pub match_count: usize,
    pub tab_state: OpenFileTabState,
    pub fingerprint: FileDiskFingerprint,
}

/// 跨文件替换执行前生成的不可变计划（用于展示确认条并在用户确认后安全落盘）。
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

/// 跨文件替换执行期间的单文件失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceReplaceFileError {
    /// 文件在规划与写入之间发生并发外部修改，已安全跳过。
    ConcurrentModification { path: PathBuf },
    /// 读写或原子替换失败。
    Io { path: PathBuf, message: String },
    /// 匹配模式非法。
    InvalidPattern { message: String },
}

/// 跨文件替换执行完成后的结构化结果报告。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceReplaceReport {
    pub replaced_files: Vec<PathBuf>,
    pub total_replacements: usize,
    pub skipped_dirty: Vec<PathBuf>,
    pub conflicts: Vec<PathBuf>,
    pub errors: Vec<WorkspaceReplaceFileError>,
}

/// 规划跨文件替换：检查每个候选文件的磁盘指纹、精确匹配计数与打开/脏状态分类。
///
/// 所有 `OpenDirty` 文件均被隔离到 `skipped_dirty` 且绝不进入 `targets`。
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
        // 先检查原始候选的末级链接身份，避免规范化后丢失符号链接信息。
        if let Ok(raw_metadata) = fs::symlink_metadata(raw_path)
            && is_reparse_or_symlink(&raw_metadata)
        {
            continue;
        }
        let path = normalize_workspace_path(raw_path);
        // 规划阶段也强制工作区根包含，防止外部候选路径进入替换计划。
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
        if is_reparse_or_symlink(&metadata)
            || !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > SEARCH_MAX_FILE_BYTES
        {
            continue;
        }
        let fingerprint = FileDiskFingerprint::from_metadata(&metadata);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if is_likely_binary(&bytes) {
            continue;
        }
        let Ok(full_text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let content = strip_utf8_bom(full_text).1;
        let match_count = matcher
            .find_ranges(content, MAX_REPLACE_MATCHES_PER_FILE)
            .len();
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

/// 在后台线程执行经用户确认的跨文件替换计划。
///
/// 对每个目标文件严格复检 `(len, modified)` 指纹；保留原文件 UTF-8 BOM 与 `\r\n`/`\n` 行尾；
/// 通过同目录临时文件 + 原子重命名落盘，单文件失败或冲突不会中断其余文件。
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

        let meta = match fs::symlink_metadata(&target.path) {
            Ok(meta) => meta,
            Err(err) => {
                report.errors.push(WorkspaceReplaceFileError::Io {
                    path: target.path.clone(),
                    message: err.to_string(),
                });
                continue;
            }
        };
        let current_fp = FileDiskFingerprint::from_metadata(&meta);
        if current_fp != target.fingerprint {
            report.conflicts.push(target.path.clone());
            report
                .errors
                .push(WorkspaceReplaceFileError::ConcurrentModification {
                    path: target.path.clone(),
                });
            continue;
        }

        let bytes = match fs::read(&target.path) {
            Ok(bytes) => bytes,
            Err(err) => {
                report.errors.push(WorkspaceReplaceFileError::Io {
                    path: target.path.clone(),
                    message: err.to_string(),
                });
                continue;
            }
        };
        if bytes.len() as u64 != target.fingerprint.len {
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

        // 写入前再次校验边界与目标类型，防止规划后目标被替换为越界路径或符号链接。
        if let Err(message) = validate_replace_target(&plan.root, &target.path) {
            report.errors.push(WorkspaceReplaceFileError::Io {
                path: target.path.clone(),
                message,
            });
            continue;
        }
        if let Err(message) = write_file_atomically(&target.path, &output) {
            report.errors.push(WorkspaceReplaceFileError::Io {
                path: target.path.clone(),
                message,
            });
            continue;
        }

        report.replaced_files.push(target.path.clone());
        report.total_replacements = report.total_replacements.saturating_add(count);
    }

    report
}

/// 同时识别所有平台的符号链接与 Windows 重解析点（junction/挂载点）。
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

/// 校验替换目标仍位于工作区根内，且父目录与目标的规范化结果均不逃逸、末级为常规非链接文件。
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
    if is_reparse_or_symlink(&metadata) || !metadata.is_file() {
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

/// 在目标文件同目录创建唯一临时文件写入并执行原子重命名，失败时清理残留临时文件。
fn write_file_atomically(target: &Path, data: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| format!("target path '{}' has no parent directory", target.display()))?;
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
                return Err(format!(
                    "failed to create temp file in '{}': {err}",
                    parent.display()
                ));
            }
        }
    }

    let (Some(temp_path), Some(mut file)) = (temp_path, temp_file) else {
        return Err(format!(
            "failed to allocate unique temp file in '{}'",
            parent.display()
        ));
    };

    let write_res = file
        .write_all(data)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("failed to write temp file: {err}"));
    }

    if let Some(perms) = existing_perms
        && !perms.readonly()
    {
        let _ = fs::set_permissions(&temp_path, perms);
    }

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "failed to atomically replace '{}': {err}",
            target.display()
        ));
    }
    Ok(())
}
