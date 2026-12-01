// @author kongweiguang

//! 工作区全文检索执行器（纯标准库、零阻塞、带大小与二进制保护）。
//!
//! 侧栏搜索框使用 `gmark-ui::text::TextInput`，后台线程扫描工作区文本文件，
//! 跳过 `.git`、符号链接、超限文件与二进制字节流，点击命中项统一回传 `WorkspaceAction::OpenSearchHit`。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::tree::{
    WORKSPACE_SCAN_MAX_DEPTH, WORKSPACE_SCAN_MAX_ENTRIES, normalize_workspace_path,
    relative_display, workspace_path_is_git_metadata_dir, workspace_path_is_hidden,
};

/// 单次全文搜索返回的最大命中条数。
pub const SEARCH_MAX_RESULTS: usize = 500;
/// 跳过超大单文件的体积阈值（5 MiB），避免侧栏检索占用过多内存。
pub const SEARCH_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// 二进制文件嗅探窗口大小（前 8 KiB 包含 NUL 字节即视为二进制跳过）。
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const PREVIEW_MAX_CHARS: usize = 240;

/// 工作区全文搜索开关选项。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// 通配模式：支持 `*`（任意字符序列）与 `?`（单字符）以及 `^`/`$` 行首尾锚点。
    pub wildcard: bool,
}

/// 单条工作区全文搜索命中记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSearchMatch {
    pub path: PathBuf,
    pub relative_path: String,
    pub line: usize,
    pub column: usize,
    pub preview: String,
}

/// 在工作区根目录下执行有界全文搜索，支持后台取消标志。
pub fn search_workspace(
    root: &Path,
    query: &str,
    options: WorkspaceSearchOptions,
    show_hidden_files: bool,
    cancelled: &AtomicBool,
) -> Result<Vec<WorkspaceSearchMatch>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let root = normalize_workspace_path(root);
    if !root.is_dir() {
        return Err(format!(
            "workspace root is not a directory: '{}'",
            root.display()
        ));
    }
    let matcher = SearchMatcher::compile(query, options)?;
    let mut ctx = SearchWalkContext {
        root: &root,
        show_hidden_files,
        matcher: &matcher,
        cancelled,
        visited: 0,
        results: Vec::new(),
    };
    search_dir_recursive(&root, 0, &mut ctx);
    Ok(ctx.results)
}

struct SearchWalkContext<'a> {
    root: &'a Path,
    show_hidden_files: bool,
    matcher: &'a SearchMatcher,
    cancelled: &'a AtomicBool,
    visited: usize,
    results: Vec<WorkspaceSearchMatch>,
}

fn search_dir_recursive(dir: &Path, depth: usize, ctx: &mut SearchWalkContext<'_>) {
    if depth >= WORKSPACE_SCAN_MAX_DEPTH
        || ctx.results.len() >= SEARCH_MAX_RESULTS
        || ctx.cancelled.load(Ordering::Acquire)
    {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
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
        if workspace_path_is_git_metadata_dir(ctx.root, &path) {
            continue;
        }
        if !ctx.show_hidden_files && workspace_path_is_hidden(ctx.root, &path) {
            continue;
        }
        child_paths.push((path, file_type.is_dir(), file_type.is_file()));
    }
    child_paths.sort_by(|a, b| a.0.cmp(&b.0));

    for (path, is_dir, is_file) in child_paths {
        if ctx.results.len() >= SEARCH_MAX_RESULTS || ctx.cancelled.load(Ordering::Acquire) {
            return;
        }
        ctx.visited = ctx.visited.saturating_add(1);
        if ctx.visited > WORKSPACE_SCAN_MAX_ENTRIES {
            return;
        }
        if is_dir {
            search_dir_recursive(&path, depth + 1, ctx);
        } else if is_file {
            search_single_file(ctx.root, &path, ctx.matcher, &mut ctx.results);
        }
    }
}

fn search_single_file(
    root: &Path,
    path: &Path,
    matcher: &SearchMatcher,
    results: &mut Vec<WorkspaceSearchMatch>,
) {
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if metadata.len() == 0 || metadata.len() > SEARCH_MAX_FILE_BYTES {
        return;
    }
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    let sniff_len = bytes.len().min(BINARY_SNIFF_BYTES);
    if bytes[..sniff_len].contains(&0) {
        return;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return;
    };
    let relative_path = relative_display(root, path);
    for (line_idx, line) in text.lines().enumerate() {
        for column in matcher.find_columns(line) {
            results.push(WorkspaceSearchMatch {
                path: normalize_workspace_path(path),
                relative_path: relative_path.clone(),
                line: line_idx + 1,
                column,
                preview: truncate_search_preview(line),
            });
            if results.len() >= SEARCH_MAX_RESULTS {
                return;
            }
        }
    }
}

struct SearchMatcher {
    query: String,
    options: WorkspaceSearchOptions,
    anchor_start: bool,
    anchor_end: bool,
}

impl SearchMatcher {
    fn compile(query: &str, options: WorkspaceSearchOptions) -> Result<Self, String> {
        if options.wildcard && query.ends_with('\\') {
            return Err("dangling escape character at end of pattern".to_owned());
        }
        let mut core = query;
        let mut anchor_start = false;
        let mut anchor_end = false;
        if options.wildcard {
            if let Some(rest) = core.strip_prefix('^') {
                anchor_start = true;
                core = rest;
            }
            if let Some(rest) = core.strip_suffix('$') {
                anchor_end = true;
                core = rest;
            }
            if core.is_empty() {
                return Err("search pattern must contain at least one character".to_owned());
            }
        }
        let prepared = if options.case_sensitive {
            core.to_owned()
        } else {
            core.to_lowercase()
        };
        Ok(Self {
            query: prepared,
            options,
            anchor_start,
            anchor_end,
        })
    }

    fn find_columns(&self, line: &str) -> Vec<usize> {
        let haystack: Vec<char> = if self.options.case_sensitive {
            line.chars().collect()
        } else {
            line.to_lowercase().chars().collect()
        };
        let pattern: Vec<char> = self.query.chars().collect();
        if pattern.is_empty() || haystack.is_empty() {
            return Vec::new();
        }
        if self.options.wildcard {
            return self.find_wildcard_columns(&haystack, &pattern);
        }
        let mut columns = Vec::new();
        let mut start = 0usize;
        while start + pattern.len() <= haystack.len() {
            if haystack[start..start + pattern.len()] == pattern[..] {
                let end = start + pattern.len();
                if !self.options.whole_word || is_whole_word_match(&haystack, start, end) {
                    columns.push(start + 1);
                    start = end;
                    continue;
                }
            }
            start += 1;
        }
        columns
    }

    fn find_wildcard_columns(&self, haystack: &[char], pattern: &[char]) -> Vec<usize> {
        let start_max = if self.anchor_start { 0 } else { haystack.len() };
        let mut columns = Vec::new();
        let mut start = 0usize;
        while start <= start_max && start < haystack.len() {
            if let Some(end) = match_wildcard_at(haystack, start, pattern, self.anchor_end)
                && (!self.options.whole_word || is_whole_word_match(haystack, start, end))
            {
                columns.push(start + 1);
                start = end.max(start + 1);
                continue;
            }
            if self.anchor_start {
                break;
            }
            start += 1;
        }
        columns
    }
}

fn match_wildcard_at(
    haystack: &[char],
    start: usize,
    pattern: &[char],
    must_reach_end: bool,
) -> Option<usize> {
    let mut hi = start;
    let mut pi = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_hi = start;

    while pi < pattern.len() {
        if pattern[pi] == '*' {
            star_pi = Some(pi);
            star_hi = hi;
            pi += 1;
        } else if hi < haystack.len() && (pattern[pi] == '?' || pattern[pi] == haystack[hi]) {
            hi += 1;
            pi += 1;
        } else if let Some(saved_pi) = star_pi {
            if star_hi < haystack.len() {
                star_hi += 1;
                hi = star_hi;
                pi = saved_pi + 1;
            } else {
                return None;
            }
        } else {
            return None;
        }
    }
    if must_reach_end && hi != haystack.len() {
        if star_pi.is_some() {
            return Some(haystack.len());
        }
        return None;
    }
    Some(hi)
}

fn is_whole_word_match(chars: &[char], start: usize, end: usize) -> bool {
    let left_ok = start == 0 || !is_word_char(chars[start - 1]);
    let right_ok = end >= chars.len() || !is_word_char(chars[end]);
    left_ok && right_ok
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn truncate_search_preview(line: &str) -> String {
    let mut chars = line.trim().chars();
    let preview: String = chars.by_ref().take(PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}
