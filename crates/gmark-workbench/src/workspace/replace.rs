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
    canonicalize_parent_preserving_leaf, is_symlink_or_junction, normalize_workspace_path,
    path_identity_is_within, paths_match, relative_display,
};
use super::search::{SEARCH_MAX_FILE_BYTES, WorkspaceSearchOptions};
use super::search_matcher::{CompiledSearchMatcher, is_likely_binary};

/// 临时文件命名自增序号，确保并发或连续替换绝不撞名。
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 磁盘文件修改指纹，组合 `(len, modified, change_marker, content_hash)` 以检测恢复 mtime 后的原位改写。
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

    /// 对比快速元数据指纹（长度、修改时间、系统变化时间），用于发布前最后一道复核。
    fn metadata_matches(&self, meta: &fs::Metadata, file: &fs::File) -> bool {
        let modified = meta.modified().ok();
        let change_marker = gmark_file_platform::file_change_marker(file, meta);
        meta.len() == self.len && modified == self.modified && change_marker == self.change_marker
    }
}

/// 零依赖 FNV-1a 64 位内容摘要，用于在规划与发布之间识别同长度、同 mtime 的内容变动。
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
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
            && is_symlink_or_junction(&raw_metadata)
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
        // 流式精确计数，保证确认框展示数量与 `execute_workspace_replace` 实际替换数一致且不预分配 Range 数组。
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

        // 先落盘到自有临时文件，在最终原子发布前再次校验根边界与磁盘指纹，最大限度压缩竞争窗口。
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

/// 打开目标文件并一次性读取内容与指纹，避免 metadata 与 read 之间二次打开漂移。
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

/// 区分并发冲突与普通 I/O 错误。
enum AtomicReplaceError {
    Conflict,
    Io(String),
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

/// 在目标文件同目录暂存新内容，并在最终 `rename` 前再次验证工作区边界、元数据指纹与系统变化时间。
///
/// 失败或检测到外部并发保存时仅清理自有临时文件，绝不覆写较新版本。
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
