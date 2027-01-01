// @author kongweiguang

//! 工作区全文检索执行器（统一 Regex/Unicode 匹配、`.gitignore`/Glob 过滤、`rayon` 分块并行与高亮切片）。
//!
//! 匹配内核与预览切片位于 `search_matcher.rs`；本模块先按确定性排序收集候选文件，
//! 再以 `rayon` 分块并行嗅探二进制/体积上限并检索内容，合并时严格保持路径顺序、
//! `SEARCH_MAX_RESULTS` 上限与精确的 `truncated` 标记。

use std::fs::{self, File};
use std::io::Read as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use super::gitignore::{GitIgnoreStack, PathFilterSet};
use super::paths::workspace_path_is_excluded_metadata_dir;
use super::search_matcher::{
    BINARY_SNIFF_BYTES, CompiledSearchMatcher, build_preview, is_likely_binary,
};
use super::tree::{
    WORKSPACE_SCAN_MAX_DEPTH, WORKSPACE_SCAN_MAX_ENTRIES, normalize_workspace_path,
    relative_display, workspace_path_is_hidden,
};

/// 单次全文搜索返回的最大命中条数。
pub const SEARCH_MAX_RESULTS: usize = 500;
/// 跳过超大单文件的体积阈值（5 MiB），避免侧栏检索占用过多内存。
pub const SEARCH_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// 并行检索的分块大小：兼顾多核吞吐与达到命中上限后的早停粒度。
const SEARCH_PAR_CHUNK_SIZE: usize = 64;

/// 工作区全文搜索开关与过滤选项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// 正则模式：启用完整 Rust `regex` 语法（多行与 CRLF 感知）。
    pub regex: bool,
    /// 是否遵循工作区各级 `.gitignore` 规则（默认开启）。
    pub respect_gitignore: bool,
    /// 逗号分隔包含 Glob（如 `*.md, docs/**`），为空表示不限制。
    pub include_glob: String,
    /// 逗号分隔排除 Glob（如 `dist/**, *.min.js`），为空表示不排除。
    pub exclude_glob: String,
}

impl Default for WorkspaceSearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            whole_word: false,
            regex: false,
            respect_gitignore: true,
            include_glob: String::new(),
            exclude_glob: String::new(),
        }
    }
}

/// 单条工作区全文搜索命中记录，携带文件精确字节区间与预览高亮区间。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSearchMatch {
    pub path: PathBuf,
    pub relative_path: String,
    /// 命中内容在原 UTF-8 文件中的精确字节区间（含 BOM 偏移）。
    pub byte_range: Range<usize>,
    /// 1-based 行号。
    pub line: usize,
    /// 1-based 字符列号。
    pub column: usize,
    pub preview: String,
    /// 命中内容在 `preview` 中的精确 UTF-8 字节区间，供高亮胶囊切片渲染。
    pub preview_match_range: Range<usize>,
}

/// 按文件聚合的全文搜索结果分组。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSearchFileGroup {
    pub path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub directory: String,
    pub matches: Vec<WorkspaceSearchMatch>,
}

/// 工作区全文搜索完整结果（同时提供按文件分组视图、扁平命中表与截断标记）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSearchOutcome {
    pub groups: Vec<WorkspaceSearchFileGroup>,
    pub matches: Vec<WorkspaceSearchMatch>,
    pub total_matches: usize,
    pub truncated: bool,
}

struct FileSearchHits {
    group: WorkspaceSearchFileGroup,
}

/// 在工作区根目录下执行有界并行全文搜索并返回分组与扁平结果。
///
/// 目录遍历与候选排序保持确定性顺序；文件内容读取前先嗅探大小与前 8 KiB 二进制特征，
/// 并按有序分块并行执行，确保跨线程命中顺序、`SEARCH_MAX_RESULTS` 与 `truncated` 完全确定。
pub fn search_workspace_grouped(
    root: &Path,
    query: &str,
    options: &WorkspaceSearchOptions,
    show_hidden_files: bool,
    cancelled: &AtomicBool,
) -> Result<WorkspaceSearchOutcome, String> {
    if query.is_empty() || cancelled.load(Ordering::Acquire) {
        return Ok(WorkspaceSearchOutcome::default());
    }
    let root = normalize_workspace_path(root);
    if !root.is_dir() {
        return Err(format!(
            "workspace root is not a directory: '{}'",
            root.display()
        ));
    }
    let matcher = CompiledSearchMatcher::compile(query, options)?;
    let filter_set = PathFilterSet::compile(&options.include_glob, &options.exclude_glob)?;
    let mut gitignore = options
        .respect_gitignore
        .then(|| GitIgnoreStack::new(&root));
    let mut walk = CollectWalkContext {
        root: &root,
        show_hidden_files,
        filter_set: &filter_set,
        gitignore: gitignore.as_mut(),
        cancelled,
        visited: 0,
        truncated: false,
        eligible_files: Vec::new(),
    };
    collect_eligible_files(&root, 0, &mut walk);
    if cancelled.load(Ordering::Acquire) {
        return Ok(WorkspaceSearchOutcome::default());
    }

    let mut truncated = walk.truncated;
    let mut groups = Vec::new();
    let mut matches = Vec::new();

    for chunk in walk.eligible_files.chunks(SEARCH_PAR_CHUNK_SIZE) {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let remaining = SEARCH_MAX_RESULTS.saturating_sub(matches.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        // 每个分块请求 remaining + 1 条上限，以便准确判断是否触发全局截断。
        let per_file_limit = remaining.saturating_add(1);
        let chunk_results: Vec<Option<FileSearchHits>> = if chunk.len() <= 4 {
            chunk
                .iter()
                .map(|path| {
                    search_single_file_candidate(&root, path, &matcher, per_file_limit, cancelled)
                })
                .collect()
        } else {
            chunk
                .par_iter()
                .map(|path| {
                    search_single_file_candidate(&root, path, &matcher, per_file_limit, cancelled)
                })
                .collect()
        };
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        for hits in chunk_results.into_iter().flatten() {
            let remaining = SEARCH_MAX_RESULTS.saturating_sub(matches.len());
            if remaining == 0 {
                truncated = true;
                break;
            }
            let mut file_matches = hits.group.matches;
            if file_matches.len() > remaining {
                file_matches.truncate(remaining);
                truncated = true;
            }
            matches.extend(file_matches.iter().cloned());
            groups.push(WorkspaceSearchFileGroup {
                path: hits.group.path,
                relative_path: hits.group.relative_path,
                file_name: hits.group.file_name,
                directory: hits.group.directory,
                matches: file_matches,
            });
        }
        if truncated && matches.len() >= SEARCH_MAX_RESULTS {
            break;
        }
    }

    let total_matches = matches.len();
    Ok(WorkspaceSearchOutcome {
        groups,
        matches,
        total_matches,
        truncated,
    })
}

/// 在工作区根目录下执行有界全文搜索并返回扁平命中列表（兼容既有调用方）。
pub fn search_workspace(
    root: &Path,
    query: &str,
    options: WorkspaceSearchOptions,
    show_hidden_files: bool,
    cancelled: &AtomicBool,
) -> Result<Vec<WorkspaceSearchMatch>, String> {
    search_workspace_grouped(root, query, &options, show_hidden_files, cancelled)
        .map(|outcome| outcome.matches)
}

struct CollectWalkContext<'a> {
    root: &'a Path,
    show_hidden_files: bool,
    filter_set: &'a PathFilterSet,
    gitignore: Option<&'a mut GitIgnoreStack>,
    cancelled: &'a AtomicBool,
    visited: usize,
    truncated: bool,
    eligible_files: Vec<PathBuf>,
}

fn collect_eligible_files(dir: &Path, depth: usize, ctx: &mut CollectWalkContext<'_>) {
    if depth >= WORKSPACE_SCAN_MAX_DEPTH || ctx.cancelled.load(Ordering::Acquire) {
        return;
    }
    let pushed_ignore = ctx
        .gitignore
        .as_deref_mut()
        .is_some_and(|stack| stack.push_dir(dir));

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => {
            if pushed_ignore && let Some(stack) = ctx.gitignore.as_deref_mut() {
                stack.pop();
            }
            return;
        }
    };

    let mut child_paths = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        // 即使显示隐藏文件或关闭 gitignore，也绝不把元数据/关联工作树混入结果。
        if workspace_path_is_excluded_metadata_dir(ctx.root, &path) {
            continue;
        }
        if !ctx.show_hidden_files && workspace_path_is_hidden(ctx.root, &path) {
            continue;
        }
        let is_dir = file_type.is_dir();
        if ctx
            .gitignore
            .as_deref()
            .is_some_and(|stack| stack.is_entry_ignored(&path, is_dir))
        {
            continue;
        }
        if is_dir && ctx.filter_set.is_dir_excluded(ctx.root, &path) {
            continue;
        }
        child_paths.push((path, is_dir, file_type.is_file()));
    }
    child_paths.sort_by(|a, b| a.0.cmp(&b.0));

    for (path, is_dir, is_file) in child_paths {
        if ctx.cancelled.load(Ordering::Acquire) {
            break;
        }
        ctx.visited = ctx.visited.saturating_add(1);
        if ctx.visited > WORKSPACE_SCAN_MAX_ENTRIES {
            ctx.truncated = true;
            break;
        }
        if is_dir {
            collect_eligible_files(&path, depth + 1, ctx);
        } else if is_file && ctx.filter_set.matches_file(ctx.root, &path) {
            ctx.eligible_files.push(path);
        }
    }

    if pushed_ignore && let Some(stack) = ctx.gitignore.as_deref_mut() {
        stack.pop();
    }
}

/// 在完整读取文件内容前先检查体积并嗅探前 8 KiB 是否包含 NUL 字节。
///
/// 对小文件一次性返回已读字节避免二次 I/O；对并发增长的文件用 `take(limit + 1)` 防止无界分配。
fn read_searchable_text_bytes(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::metadata(path).ok()?;
    let meta_len = metadata.len();
    if !metadata.is_file() || meta_len == 0 || meta_len > SEARCH_MAX_FILE_BYTES {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut sniff = [0u8; BINARY_SNIFF_BYTES];
    let mut filled = 0usize;
    while filled < BINARY_SNIFF_BYTES {
        let read = file.read(&mut sniff[filled..]).ok()?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    if filled == 0 || is_likely_binary(&sniff[..filled]) {
        return None;
    }
    if filled < BINARY_SNIFF_BYTES {
        return Some(sniff[..filled].to_vec());
    }
    let remaining_cap = SEARCH_MAX_FILE_BYTES.saturating_sub(filled as u64);
    let mut bytes = Vec::with_capacity(
        usize::try_from(meta_len)
            .unwrap_or(filled)
            .min(usize::try_from(SEARCH_MAX_FILE_BYTES).unwrap_or(usize::MAX)),
    );
    bytes.extend_from_slice(&sniff[..filled]);
    file.take(remaining_cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > SEARCH_MAX_FILE_BYTES {
        return None;
    }
    Some(bytes)
}

fn search_single_file_candidate(
    root: &Path,
    path: &Path,
    matcher: &CompiledSearchMatcher,
    max_matches: usize,
    cancelled: &AtomicBool,
) -> Option<FileSearchHits> {
    if cancelled.load(Ordering::Acquire) || max_matches == 0 {
        return None;
    }
    let bytes = read_searchable_text_bytes(path)?;
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let full_text = std::str::from_utf8(&bytes).ok()?;
    let bom_len = if bytes.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    let content = &full_text[bom_len..];
    let ranges = matcher.find_ranges(content, max_matches);
    if ranges.is_empty() {
        return None;
    }

    let line_starts = collect_line_starts(content);
    let normalized_path = normalize_workspace_path(path);
    let relative_path = relative_display(root, path);
    let (file_name, directory) = split_relative_file_dir(&relative_path);
    let mut group_matches = Vec::with_capacity(ranges.len());

    for range in ranges {
        let line_idx = line_starts
            .partition_point(|start| *start <= range.start)
            .saturating_sub(1);
        let line_start = line_starts.get(line_idx).copied().unwrap_or(0);
        let raw_line_end = line_starts
            .get(line_idx + 1)
            .map(|next| next.saturating_sub(1))
            .unwrap_or(content.len());
        let line_end = if raw_line_end > line_start && content.as_bytes()[raw_line_end - 1] == b'\r'
        {
            raw_line_end - 1
        } else {
            raw_line_end
        };
        let line_text = &content[line_start..line_end];
        let local_start = range.start.saturating_sub(line_start).min(line_text.len());
        let local_end = range
            .end
            .min(line_end)
            .saturating_sub(line_start)
            .min(line_text.len());
        let column = content[line_start..range.start].chars().count() + 1;
        let (preview, preview_match_range) = build_preview(line_text, local_start, local_end);

        group_matches.push(WorkspaceSearchMatch {
            path: normalized_path.clone(),
            relative_path: relative_path.clone(),
            byte_range: (bom_len + range.start)..(bom_len + range.end),
            line: line_idx + 1,
            column,
            preview,
            preview_match_range,
        });
    }

    Some(FileSearchHits {
        group: WorkspaceSearchFileGroup {
            path: normalized_path,
            relative_path,
            file_name,
            directory,
            matches: group_matches,
        },
    })
}

fn collect_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn split_relative_file_dir(relative_path: &str) -> (String, String) {
    match relative_path.rsplit_once('/') {
        Some((dir, file)) => (file.to_owned(), dir.to_owned()),
        None => (relative_path.to_owned(), String::new()),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/workspace_search_parallel.rs"]
mod tests;
