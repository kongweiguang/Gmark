// @author kongweiguang

//! Workplace files/pictures/relative directories are associated with heading candidates, sorted, and confirmed for rewriting.
//!
//! During the construction phase, the index pre-calculates relative paths, categories, and pinyin
//! keys. During completion, only bounded candidate scans and scoring are performed. The sorting
//! rule is set as "direct text matching takes precedence over pinyin/path fuzzy matching". For
//! cases with the same score, they are sorted based on the relative path or document order.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use gmark_markdown::is_image_extension;

use super::heading::{HeadingReadError, MarkdownHeading, read_target_headings_bounded};
use super::path::{
    decode_link_destination_query, escape_link_anchor, paths_lexically_equal,
    relative_completion_destination, relative_workspace_path, resolve_relative_workspace_path,
    resolve_relative_workspace_path_literal, resolve_workspace_target_path,
    unescape_link_destination_query,
};
use super::pinyin::{PinyinSearchKey, pinyin_search_keys};
use super::{
    MAX_STANDARD_LINK_RESULTS, StandardLinkCandidate, StandardLinkCandidateKind,
    StandardLinkCompletionContext, StandardLinkCompletionKind, StandardLinkTrigger,
};

/// Workspace file-completion category used to route `[text](` / `![](` and heading targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceLinkFileClass {
    Markdown,
    Image,
    Other,
}

/// Confirm the completion of the single text replacement; the view should submit it as a minor edit after reviewing the revised document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkCompletionEdit {
    pub range: Range<usize>,
    pub replacement: String,
}

#[derive(Clone, Debug)]
struct IndexedFile {
    path: PathBuf,
    relative_workspace_path: String,
    title: String,
    title_lower: String,
    relative_lower: String,
    class: WorkspaceLinkFileClass,
    disambiguate: bool,
    pinyin_keys: Vec<PinyinSearchKey>,
    path_pinyin_keys: Vec<PinyinSearchKey>,
}

struct ScoredCandidate {
    score: i64,
    tie_key: String,
    order: usize,
    candidate: StandardLinkCandidate,
}

/// Reusable workspace link index snapshot: Read-only after creation, avoiding the need to re-scan the file system each time data is input.
#[derive(Clone, Debug)]
pub struct WorkspaceLinkIndex {
    root: PathBuf,
    files: Vec<IndexedFile>,
    generation: u64,
}

impl WorkspaceLinkIndex {
    /// Build an index based on the results of the workspace scan; paths outside the workspace or duplicate paths will be filtered out. Duplicate headings will be resolved according to the full index range in advance.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, files: impl IntoIterator<Item = PathBuf>) -> Self {
        let root = root.into();
        let files = files.into_iter().collect::<Vec<_>>();
        let generation = Self::snapshot_generation(&root, &files);
        let mut entries = Vec::new();
        let mut seen_relative = HashSet::<String>::new();
        for path in files {
            let Some(relative) = relative_workspace_path(&root, &path) else {
                continue;
            };
            if relative.is_empty() || !seen_relative.insert(relative.clone()) {
                continue;
            }
            let title = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| !stem.is_empty())
                .or_else(|| path.file_name().and_then(|name| name.to_str()))
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| relative.clone());
            let class = Self::classify_file(&path);
            entries.push(IndexedFile {
                path,
                relative_workspace_path: relative.clone(),
                title: title.clone(),
                title_lower: title.to_lowercase(),
                relative_lower: relative.to_lowercase(),
                class,
                disambiguate: false,
                pinyin_keys: pinyin_search_keys(&title),
                path_pinyin_keys: pinyin_search_keys(&relative),
            });
        }
        let mut title_counts = HashMap::<String, usize>::new();
        for entry in &entries {
            *title_counts.entry(entry.title_lower.clone()).or_insert(0) += 1;
        }
        for entry in &mut entries {
            entry.disambiguate = title_counts.get(&entry.title_lower).copied().unwrap_or(0) > 1;
        }
        entries.sort_by(|left, right| {
            left.relative_lower
                .cmp(&right.relative_lower)
                .then_with(|| {
                    left.relative_workspace_path
                        .cmp(&right.relative_workspace_path)
                })
        });
        Self {
            root,
            files: entries,
            generation,
        }
    }

    /// The index generation identified by the workspace snapshot must be confirmed to be consistent with the generation recalculated from the on-site snapshot.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Calculate the stable generation of the root of the workspace and the set of files; the order of the files does not affect the result. Adding or removing files, or changing the root, will affect the generation.
    #[must_use]
    pub fn snapshot_generation(root: &Path, files: &[PathBuf]) -> u64 {
        /// Using the FNV-1a snapshot identifier byte by byte to avoid additional hash dependencies and maintain stability across calls.
        fn fnv_update(hash: &mut u64, bytes: &[u8]) {
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
        }
        let mut hash = 0xcbf29ce484222325u64;
        fnv_update(&mut hash, root.to_string_lossy().as_bytes());
        let mut keys = files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        keys.sort();
        for key in &keys {
            fnv_update(&mut hash, &[0]);
            fnv_update(&mut hash, key.as_bytes());
        }
        fnv_update(&mut hash, &(keys.len() as u64).to_le_bytes());
        hash
    }

    /// Returns the root path of the workspace where the index is overwritten, for the view to compare with the access boundary.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the number of unique workspace files that are included in the index, for diagnostic purposes and performance checks.
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Sort workspace files by file extension. Only image extensions supported by Markdown are allowed (including SVG graphic resources).
    #[must_use]
    pub fn classify_file(path: &Path) -> WorkspaceLinkFileClass {
        if is_markdown_completion_path(path) {
            WorkspaceLinkFileClass::Markdown
        } else if is_image_extension(path) {
            WorkspaceLinkFileClass::Image
        } else {
            WorkspaceLinkFileClass::Other
        }
    }

    /// Parse the actual path of the target document in the workspace index, so that validation can be performed before accessing the boundary of the heading as required.
    #[must_use]
    pub fn resolve_target_document_path(
        &self,
        current_file: &Path,
        trigger: &StandardLinkTrigger,
    ) -> Option<PathBuf> {
        let StandardLinkCompletionKind::TargetDocumentHeading { target } = &trigger.kind else {
            return None;
        };
        if target.trim().is_empty() || relative_workspace_path(&self.root, current_file).is_none() {
            return None;
        }
        if let Some(resolved) = resolve_workspace_target_path(&self.root, current_file, target)
            && let Some(entry) = self
                .files
                .iter()
                .find(|entry| paths_lexically_equal(&entry.path, &resolved))
        {
            return Some(entry.path.clone());
        }
        // Consistent with navigation: When the decoded path does not exist, the user's inputed `%` path will be used as a fallback.
        let literal = resolve_relative_workspace_path_literal(&self.root, current_file, target)?;
        self.files
            .iter()
            .find(|entry| paths_lexically_equal(&entry.path, &literal))
            .map(|entry| entry.path.clone())
    }

    /// To ensure that the target document triggers are read within a bounded range as needed; targets that are not part of the heading or the workspace will return `Ok(None)`.
    pub fn read_target_headings_for_trigger(
        &self,
        current_file: &Path,
        trigger: &StandardLinkTrigger,
        max_bytes: usize,
    ) -> Result<Option<Vec<MarkdownHeading>>, HeadingReadError> {
        let Some(path) = self.resolve_target_document_path(current_file, trigger) else {
            return Ok(None);
        };
        read_target_headings_bounded(&path, max_bytes).map(Some)
    }

    /// Generate a sorted completion candidate based on the trigger type; no disk reading is required, and the heading data is provided by the caller from the snapshot or page index.
    #[must_use]
    pub fn complete(
        &self,
        trigger: &StandardLinkTrigger,
        context: &StandardLinkCompletionContext<'_>,
    ) -> Vec<StandardLinkCandidate> {
        match &trigger.kind {
            StandardLinkCompletionKind::WorkspaceFile => {
                self.complete_files(trigger, context.current_file, false, None)
            }
            StandardLinkCompletionKind::ImageResource => self.complete_files(
                trigger,
                context.current_file,
                true,
                Some(WorkspaceLinkFileClass::Image),
            ),
            StandardLinkCompletionKind::RelativePath => {
                self.complete_relative(trigger, context.current_file)
            }
            StandardLinkCompletionKind::CurrentDocumentHeading => {
                self.complete_headings(trigger, context.current_headings, None)
            }
            StandardLinkCompletionKind::TargetDocumentHeading { target } => {
                if self
                    .resolve_target_document_path(context.current_file, trigger)
                    .is_none()
                {
                    return Vec::new();
                }
                self.complete_headings(trigger, context.target_headings, Some(target.as_str()))
            }
        }
    }

    /// Full workspace file/image candidates: Excludes the current document, filters by category, scores and sorts based on query variants, then truncates the results.
    fn complete_files(
        &self,
        trigger: &StandardLinkTrigger,
        current_file: &Path,
        image_mode: bool,
        required_class: Option<WorkspaceLinkFileClass>,
    ) -> Vec<StandardLinkCandidate> {
        let Some(current_relative) = relative_workspace_path(&self.root, current_file) else {
            return Vec::new();
        };
        let current_relative_lower = current_relative.to_lowercase();
        let queries = query_variants(&trigger.query);
        let mut scored = Vec::new();
        for (order, entry) in self.files.iter().enumerate() {
            if paths_lexically_equal(&entry.path, current_file)
                || entry.relative_lower == current_relative_lower
            {
                continue;
            }
            if required_class.is_some_and(|class| entry.class != class) {
                continue;
            }
            let Some(score) = file_match_score(&queries, entry) else {
                continue;
            };
            let Some(destination) = relative_completion_destination(current_file, &entry.path)
            else {
                continue;
            };
            let candidate = file_candidate(entry, destination, image_mode);
            scored.push(ScoredCandidate {
                score,
                tie_key: entry.relative_lower.clone(),
                order,
                candidate,
            });
        }
        finish_scored(scored)
    }

    /// Relative directory candidates: Only lists subfiles directly in the current/upper-level directories. After lexical normalization, these files are still strictly restricted to within the root of the workspace.
    fn complete_relative(
        &self,
        trigger: &StandardLinkTrigger,
        current_file: &Path,
    ) -> Vec<StandardLinkCandidate> {
        if relative_workspace_path(&self.root, current_file).is_none() {
            return Vec::new();
        }
        let raw_query = trigger.query.as_str();
        let Some(split_index) = raw_query.rfind(['/', '\\']) else {
            return Vec::new();
        };
        let dir_part = &raw_query[..=split_index];
        let file_part = &raw_query[split_index + 1..];
        let mut directories = Vec::new();
        if let Some(dir) = resolve_relative_workspace_path(&self.root, current_file, dir_part) {
            directories.push(dir);
        }
        if let Some(dir) =
            resolve_relative_workspace_path_literal(&self.root, current_file, dir_part)
            && directories
                .iter()
                .all(|existing| !paths_lexically_equal(existing, &dir))
        {
            directories.push(dir);
        }
        if directories.is_empty() {
            return Vec::new();
        }
        let queries = query_variants(file_part);
        let image_mode = trigger.is_image;
        let mut scored = Vec::new();
        for (order, entry) in self.files.iter().enumerate() {
            if paths_lexically_equal(&entry.path, current_file) {
                continue;
            }
            if image_mode && entry.class != WorkspaceLinkFileClass::Image {
                continue;
            }
            let Some(parent) = entry.path.parent() else {
                continue;
            };
            if !directories
                .iter()
                .any(|directory| paths_lexically_equal(directory, parent))
            {
                continue;
            }
            let Some(score) = file_match_score(&queries, entry) else {
                continue;
            };
            let Some(destination) = relative_completion_destination(current_file, &entry.path)
            else {
                continue;
            };
            let candidate = file_candidate(entry, destination, image_mode);
            scored.push(ScoredCandidate {
                score,
                tie_key: entry.relative_lower.clone(),
                order,
                candidate,
            });
        }
        finish_scored(scored)
    }

    /// Heading candidate: Keep the document order as a stable key for same scores. Mark `#anchor` for duplicate headings in the annotation process.
    fn complete_headings(
        &self,
        trigger: &StandardLinkTrigger,
        headings: &[MarkdownHeading],
        target: Option<&str>,
    ) -> Vec<StandardLinkCandidate> {
        let queries = query_variants(&trigger.query);
        let mut title_counts = HashMap::<String, usize>::new();
        for heading in headings {
            *title_counts
                .entry(heading.title.to_lowercase())
                .or_insert(0) += 1;
        }
        let mut scored = Vec::new();
        for (order, heading) in headings.iter().enumerate() {
            let Some(score) = heading_match_score(&queries, heading) else {
                continue;
            };
            let escaped_anchor = escape_link_anchor(&heading.anchor);
            let duplicate = title_counts
                .get(&heading.title.to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let detail = duplicate.then(|| format!("#{}", heading.anchor));
            let destination = match target {
                Some(target) => format!("{target}#{escaped_anchor}"),
                None => format!("#{escaped_anchor}"),
            };
            let candidate = StandardLinkCandidate {
                kind: StandardLinkCandidateKind::Heading,
                title: heading.title.clone(),
                detail,
                disambiguate: duplicate,
                path: None,
                relative_workspace_path: None,
                anchor: Some(heading.anchor.clone()),
                heading_level: Some(heading.level),
                insert_text: escaped_anchor,
                destination,
            };
            scored.push(ScoredCandidate {
                score,
                tie_key: String::new(),
                order,
                candidate,
            });
        }
        finish_scored(scored)
    }
}

/// Apply the completion candidates to the trigger text: Only replace the trigger range. If necessary, consume the existing right parentheses to ensure there is only one right parenthesis in the result.
#[must_use]
pub fn apply_standard_link_completion(
    text: &str,
    trigger: &StandardLinkTrigger,
    candidate: &StandardLinkCandidate,
) -> Option<StandardLinkCompletionEdit> {
    if !trigger.revalidate(text) {
        return None;
    }
    let mut range = trigger.replace_range.clone();
    let has_existing_closing = text
        .get(trigger.destination_range.end..)
        .is_some_and(|rest| rest.starts_with(')'));
    if has_existing_closing {
        range.end = range.end.checked_add(1)?;
    }
    let mut replacement = candidate.insert_text.clone();
    replacement.push(')');
    Some(StandardLinkCompletionEdit { range, replacement })
}

/// Assembled file candidates: The target path is already encoded. Files with the same name are accompanied by relative paths from the workspace for easier identification.
fn file_candidate(
    entry: &IndexedFile,
    destination: String,
    image_mode: bool,
) -> StandardLinkCandidate {
    let kind = if image_mode && entry.class == WorkspaceLinkFileClass::Image {
        StandardLinkCandidateKind::Image
    } else {
        StandardLinkCandidateKind::File
    };
    let detail = entry
        .disambiguate
        .then(|| entry.relative_workspace_path.clone());
    StandardLinkCandidate {
        kind,
        title: entry.title.clone(),
        detail,
        disambiguate: entry.disambiguate,
        path: Some(entry.path.clone()),
        relative_workspace_path: Some(entry.relative_workspace_path.clone()),
        anchor: None,
        heading_level: None,
        insert_text: destination.clone(),
        destination,
    }
}

/// Sort and truncate candidates, handle duplicate entries smoothly: Files are sorted by relative path dictionary order, and headings are arranged in document order.
fn finish_scored(mut scored: Vec<ScoredCandidate>) -> Vec<StandardLinkCandidate> {
    scored.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.tie_key.cmp(&right.tie_key))
            .then_with(|| left.order.cmp(&right.order))
    });
    scored.truncate(MAX_STANDARD_LINK_RESULTS);
    scored.into_iter().map(|item| item.candidate).collect()
}

/// Generate query variants: Prioritize using decoding queries that are consistent with navigation. If necessary, retain the literal `%` query as a fallback option.
fn query_variants(raw: &str) -> Vec<String> {
    let decoded = decode_link_destination_query(raw);
    let literal = unescape_link_destination_query(raw);
    if decoded == literal {
        vec![decoded]
    } else {
        vec![decoded, literal]
    }
}

/// Score the entries in the workspace, combining matching tags for headings, relative paths, full names/initials, and path pinyin.
fn file_match_score(queries: &[String], entry: &IndexedFile) -> Option<i64> {
    if queries.iter().any(|query| query.trim().is_empty()) {
        return Some(0);
    }
    let mut best: Option<i64> = None;
    for (variant_index, raw_query) in queries.iter().enumerate() {
        let query = raw_query.trim().to_lowercase();
        if query.is_empty() {
            return Some(0);
        }
        let mut score: Option<i64> = None;
        merge_score(
            &mut score,
            text_match_score(&entry.title_lower, &query, 100_000, 92_000, 84_000, 64_000),
        );
        merge_score(
            &mut score,
            text_match_score(
                &entry.relative_lower,
                &query,
                96_000,
                88_000,
                70_000,
                40_000,
            ),
        );
        if query.chars().all(|ch| ch.is_ascii_alphanumeric()) {
            for key in &entry.pinyin_keys {
                merge_score(
                    &mut score,
                    text_match_score(&key.full, &query, 78_000, 72_000, 66_000, 48_000),
                );
                merge_score(
                    &mut score,
                    text_match_score(&key.initials, &query, 68_000, 60_000, 55_000, 38_000),
                );
            }
            for key in &entry.path_pinyin_keys {
                merge_score(
                    &mut score,
                    text_match_score(&key.full, &query, 35_000, 30_000, 25_000, 18_000),
                );
                merge_score(
                    &mut score,
                    text_match_score(&key.initials, &query, 30_000, 26_000, 22_000, 15_000),
                );
            }
        }
        if let Some(mut variant_score) = score {
            if variant_index > 0 {
                variant_score -= 1;
            }
            best = Some(best.map_or(variant_score, |current| current.max(variant_score)));
        }
    }
    best
}

/// Scoring for heading candidates: Both the heading, anchor, and actual slug are involved in the matching process. Chinese/phonetic/duplicate heading queries can all be matched successfully.
fn heading_match_score(queries: &[String], heading: &MarkdownHeading) -> Option<i64> {
    if queries.iter().any(|query| query.trim().is_empty()) {
        return Some(0);
    }
    let title_lower = heading.title.to_lowercase();
    let anchor_lower = heading.anchor.to_lowercase();
    let pinyin_keys = pinyin_search_keys(&heading.title);
    let mut best: Option<i64> = None;
    for (variant_index, raw_query) in queries.iter().enumerate() {
        let query = raw_query.trim().to_lowercase();
        if query.is_empty() {
            return Some(0);
        }
        let mut score: Option<i64> = None;
        merge_score(
            &mut score,
            text_match_score(&title_lower, &query, 100_000, 92_000, 84_000, 64_000),
        );
        merge_score(
            &mut score,
            text_match_score(&anchor_lower, &query, 99_000, 94_000, 86_000, 60_000),
        );
        if query.chars().all(|ch| ch.is_ascii_alphanumeric()) {
            for key in &pinyin_keys {
                merge_score(
                    &mut score,
                    text_match_score(&key.full, &query, 78_000, 72_000, 66_000, 48_000),
                );
                merge_score(
                    &mut score,
                    text_match_score(&key.initials, &query, 68_000, 60_000, 55_000, 38_000),
                );
            }
        }
        if let Some(mut variant_score) = score {
            if variant_index > 0 {
                variant_score -= 1;
            }
            best = Some(best.map_or(variant_score, |current| current.max(variant_score)));
        }
    }
    best
}

/// Integrate the individual scores into the maximum value; if none of the matches are satisfied, keep `None`.
fn merge_score(best: &mut Option<i64>, candidate: Option<i64>) {
    if let Some(value) = candidate {
        *best = Some(best.map_or(value, |current| current.max(value)));
    }
}

/// Calculate four types of scores: accuracy, prefix matching, substring matching, and subsequence matching. Stable penalties are applied based on the length of the matched text and the positions of hits.
fn text_match_score(
    haystack: &str,
    query: &str,
    exact: i64,
    prefix: i64,
    contains: i64,
    subsequence: i64,
) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let char_len = haystack.chars().count() as i64;
    if haystack == query {
        return Some(exact - char_len);
    }
    if haystack.starts_with(query) {
        return Some(prefix - char_len);
    }
    if let Some(position) = haystack.find(query) {
        let prefix_chars = haystack[..position].chars().count() as i64;
        return Some(contains - prefix_chars * 4 - char_len);
    }
    fuzzy_subsequence(haystack, query).map(|score| subsequence + score.min(2_500) - char_len * 2)
}

/// Subsequence scoring after case-insensitivity normalization: Points are awarded for consecutive matches and matches at the beginning of the sequence. There is a penalty for sequences that end at the end of the text.
fn fuzzy_subsequence(haystack: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let mut wanted = query.chars();
    let mut current = wanted.next()?;
    let mut score = 0i64;
    let mut previous: Option<usize> = None;
    for (index, ch) in haystack.chars().enumerate() {
        if ch != current {
            continue;
        }
        score += 100;
        if previous == Some(index.saturating_sub(1)) {
            score += 60;
        }
        if index == 0 {
            score += 30;
        }
        previous = Some(index);
        if let Some(next) = wanted.next() {
            current = next;
        } else {
            return Some(score - (index as i64) * 2);
        }
    }
    None
}

/// Markdown documents should be identified only by their file name and extension, to avoid misclassifying images or attachments as targets that can be read as headings.
fn is_markdown_completion_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        })
}
