// @author kongweiguang

//! 工作区全文检索执行器（统一 Regex/Unicode 匹配、`.gitignore`/Glob 过滤、按文件分组与高亮切片）。
//!
//! 匹配内核与预览切片位于 `search_matcher.rs`，本模块聚焦目录遍历、过滤剪枝与分组结果装配。

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::gitignore::{GitIgnoreStack, PathFilterSet};
use super::paths::workspace_path_is_excluded_metadata_dir;
use super::search_matcher::{CompiledSearchMatcher, build_preview, is_likely_binary};
use super::tree::{
    WORKSPACE_SCAN_MAX_DEPTH, WORKSPACE_SCAN_MAX_ENTRIES, normalize_workspace_path,
    relative_display, workspace_path_is_hidden,
};

/// 单次全文搜索返回的最大命中条数。
pub const SEARCH_MAX_RESULTS: usize = 500;
/// 跳过超大单文件的体积阈值（5 MiB），避免侧栏检索占用过多内存。
pub const SEARCH_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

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

/// 在工作区根目录下执行有界全文搜索并返回分组与扁平结果。
pub fn search_workspace_grouped(
    root: &Path,
    query: &str,
    options: &WorkspaceSearchOptions,
    show_hidden_files: bool,
    cancelled: &AtomicBool,
) -> Result<WorkspaceSearchOutcome, String> {
    if query.is_empty() {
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
    let mut ctx = SearchWalkContext {
        root: &root,
        show_hidden_files,
        matcher: &matcher,
        filter_set: &filter_set,
        gitignore: gitignore.as_mut(),
        cancelled,
        visited: 0,
        truncated: false,
        groups: Vec::new(),
        matches: Vec::new(),
    };
    search_dir_recursive(&root, 0, &mut ctx);
    let total_matches = ctx.matches.len();
    Ok(WorkspaceSearchOutcome {
        groups: ctx.groups,
        matches: ctx.matches,
        total_matches,
        truncated: ctx.truncated,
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

struct SearchWalkContext<'a> {
    root: &'a Path,
    show_hidden_files: bool,
    matcher: &'a CompiledSearchMatcher,
    filter_set: &'a PathFilterSet,
    gitignore: Option<&'a mut GitIgnoreStack>,
    cancelled: &'a AtomicBool,
    visited: usize,
    truncated: bool,
    groups: Vec<WorkspaceSearchFileGroup>,
    matches: Vec<WorkspaceSearchMatch>,
}

fn search_dir_recursive(dir: &Path, depth: usize, ctx: &mut SearchWalkContext<'_>) {
    if depth >= WORKSPACE_SCAN_MAX_DEPTH
        || ctx.matches.len() >= SEARCH_MAX_RESULTS
        || ctx.cancelled.load(Ordering::Acquire)
    {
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
        if ctx.matches.len() >= SEARCH_MAX_RESULTS {
            ctx.truncated = true;
            break;
        }
        ctx.visited = ctx.visited.saturating_add(1);
        if ctx.visited > WORKSPACE_SCAN_MAX_ENTRIES {
            ctx.truncated = true;
            break;
        }
        if is_dir {
            search_dir_recursive(&path, depth + 1, ctx);
        } else if is_file && ctx.filter_set.matches_file(ctx.root, &path) {
            search_single_file(ctx, &path);
        }
    }

    if pushed_ignore && let Some(stack) = ctx.gitignore.as_deref_mut() {
        stack.pop();
    }
}

fn search_single_file(ctx: &mut SearchWalkContext<'_>, path: &Path) {
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if metadata.len() == 0 || metadata.len() > SEARCH_MAX_FILE_BYTES {
        return;
    }
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    if is_likely_binary(&bytes) {
        return;
    }
    let Ok(full_text) = std::str::from_utf8(&bytes) else {
        return;
    };
    let bom_len = if bytes.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    let content = &full_text[bom_len..];
    let remaining = SEARCH_MAX_RESULTS.saturating_sub(ctx.matches.len());
    if remaining == 0 {
        ctx.truncated = true;
        return;
    }
    // 多取 1 条用于精确判断当前文件是否触发截断上限。
    let mut ranges = ctx.matcher.find_ranges(content, remaining + 1);
    if ranges.is_empty() {
        return;
    }
    if ranges.len() > remaining {
        ranges.truncate(remaining);
        ctx.truncated = true;
    }

    let line_starts = collect_line_starts(content);
    let normalized_path = normalize_workspace_path(path);
    let relative_path = relative_display(ctx.root, path);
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

        let hit = WorkspaceSearchMatch {
            path: normalized_path.clone(),
            relative_path: relative_path.clone(),
            byte_range: (bom_len + range.start)..(bom_len + range.end),
            line: line_idx + 1,
            column,
            preview,
            preview_match_range,
        };
        group_matches.push(hit.clone());
        ctx.matches.push(hit);
    }

    ctx.groups.push(WorkspaceSearchFileGroup {
        path: normalized_path,
        relative_path,
        file_name,
        directory,
        matches: group_matches,
    });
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
