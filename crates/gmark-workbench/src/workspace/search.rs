// @author kongweiguang

//! Workspace full-text search executor (unified Regex/Unicode matching, `.gitignore`/Glob filtering, `rayon` chunked parallelism, and highlight slicing).
//!
//! The matching kernel and preview slicing live in `search_matcher.rs`; this module first collects candidate files in deterministic order,
//! then uses `rayon` chunked parallelism to sniff binary/size limits and search contents, merging with strict path ordering,
//! the `SEARCH_MAX_RESULTS` cap, and a precise `truncated` flag.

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

/// Maximum number of hits returned by a single full-text search.
pub const SEARCH_MAX_RESULTS: usize = 500;
/// Size threshold (5 MiB) for skipping oversized single files, avoiding excessive memory use in sidebar search.
pub const SEARCH_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Chunk size for parallel search: balances multi-core throughput against early-stop granularity once the hit cap is reached.
const SEARCH_PAR_CHUNK_SIZE: usize = 64;

/// Workspace full-text search switches and filter options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Regex mode: enables the full Rust `regex` syntax (multiline and CRLF aware).
    pub regex: bool,
    /// Whether to honor `.gitignore` rules at all levels of the workspace (on by default).
    pub respect_gitignore: bool,
    /// Comma-separated include Globs (e.g. `*.md, docs/**`); empty means unrestricted.
    pub include_glob: String,
    /// Comma-separated exclude Globs (e.g. `dist/**, *.min.js`); empty means nothing excluded.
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

/// A single workspace full-text search hit, carrying the exact byte range in the file and the highlight range in the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSearchMatch {
    pub path: PathBuf,
    pub relative_path: String,
    /// Exact byte range of the hit in the original UTF-8 file (including BOM offset).
    pub byte_range: Range<usize>,
    /// 1-based line number.
    pub line: usize,
    /// 1-based character column.
    pub column: usize,
    pub preview: String,
    /// Exact UTF-8 byte range of the hit inside `preview`, used for highlight capsule slice rendering.
    pub preview_match_range: Range<usize>,
}

/// Full-text search result grouping aggregated by file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSearchFileGroup {
    pub path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub directory: String,
    pub matches: Vec<WorkspaceSearchMatch>,
}

/// Complete workspace full-text search result (provides grouped-by-file view, flat hit list, and truncation flag).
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

/// Runs a bounded parallel full-text search under the workspace root and returns grouped and flat results.
///
/// Directory traversal and candidate ordering stay deterministic; file contents are sniffed for size and first-8-KiB binary signatures before reading,
/// and searched in ordered parallel chunks, so cross-thread hit ordering, `SEARCH_MAX_RESULTS`, and `truncated` are fully deterministic.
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
        // Each chunk requests a limit of remaining + 1 hits so global truncation can be detected precisely.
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

/// Runs a bounded full-text search under the workspace root and returns a flat hit list (compatible with existing callers).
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
        // Even when hidden files are shown or gitignore is disabled, metadata/linked worktrees must never be mixed into results.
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

/// Checks size and sniffs the first 8 KiB for NUL bytes before reading the full file content.
///
/// For small files the already-read bytes are returned in one shot to avoid a second I/O; for concurrently growing files `take(limit + 1)` prevents unbounded allocation.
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
