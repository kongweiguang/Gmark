// @author kongweiguang

//! Lightweight, pure Rust-based `.gitignore` rules stack, along with comma-separated Include/Exclude Glob filters.
//!
//! Design objectives:
//! - By directly using `regex::RegexSet`, each frame of rules can be grouped and compiled into
//!   single-pass linear automata according to `basename` / `anchored`. In most cases, there's no need
//!   to run these rules hundreds or thousands of times through `Regex::is_match` for those paths that
//!   aren't ignored.
//! - It strictly adheres to the rules defined in Git: matching last encountered rules, using the
//!   `.gitignore` scope, applying `!` negation, allowing `/` to match only directories at the end of
//!   a string, and using `/` to anchor the string at the beginning or middle. Additionally, it
//!   supports character class semantics for `**`, `*`, `?`, and `[...]`.
//! - Evaluate from the inner layer to the outer layer in reverse order, and abort at the first hit
//!   frame. When a single frame `RegexSet` compilation exceeds the limit or contains an illegal rule,
//!   it will automatically fall back to safe compilation step by step, ensuring that the result is
//!   100% equivalent to the original step-by-step evaluation, and no valid rules will be silently
//!   lost.

use std::borrow::Cow;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};

use super::paths::{
    normalize_workspace_path, relative_display, strip_workspace_prefix,
    workspace_path_is_git_metadata_dir,
};

/// The maximum size of a single `.gitignore` file that can be read is 256 KiB. This prevents overly large files from slowing down the scanning process.
const MAX_GITIGNORE_BYTES: u64 = 256 * 1024;
/// The maximum number of rules that can be parsed from a single `.gitignore` file.
const MAX_RULES_PER_FILE: usize = 2048;
/// The maximum size of a compiled Regex from a single Glob object.
const GLOB_REGEX_SIZE_LIMIT: usize = 256 * 1024;
/// For a single rule frame `RegexSet`, the maximum compiled size is 4 MiB. If this limit is exceeded, the system will revert to matching rules one by one as a safety measure.
const FRAME_REGEX_SET_SIZE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
struct GitIgnoreRuleMeta {
    negated: bool,
    dir_only: bool,
}

#[derive(Clone, Debug)]
enum CompiledRuleGroup {
    /// Fast path: The entire set of rules is compiled as a single pass `RegexSet`; the `indices[set_idx]` values are mapped back to the original rule indices within the frame.
    Set { set: RegexSet, indices: Vec<usize> },
    /// Fallback path: Used only when the entire frame `RegexSet` exceeds the volume limit or contains illegal single-mode elements. It maintains consistent semantics for each individual element.
    Fallback(Vec<(usize, Regex)>),
}

impl CompiledRuleGroup {
    fn compile(items: Vec<(usize, String)>) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let sources: Vec<&str> = items.iter().map(|(_, src)| src.as_str()).collect();
        if let Ok(set) = RegexSetBuilder::new(&sources)
            .size_limit(FRAME_REGEX_SET_SIZE_LIMIT)
            .build()
        {
            let indices = items.into_iter().map(|(idx, _)| idx).collect();
            return Some(Self::Set { set, indices });
        }
        let fallback: Vec<(usize, Regex)> = items
            .into_iter()
            .filter_map(|(idx, src)| {
                compile_glob_regex(&src, &src)
                    .ok()
                    .map(|regex| (idx, regex))
            })
            .collect();
        (!fallback.is_empty()).then_some(Self::Fallback(fallback))
    }

    /// Find the largest (i.e., the last defined) rule index within the group that matches `text` and satisfies the `dir_only` constraint.
    fn last_match_index(
        &self,
        text: &str,
        is_dir: bool,
        meta: &[GitIgnoreRuleMeta],
        has_dir_only: bool,
    ) -> Option<usize> {
        match self {
            Self::Set { set, indices } => {
                let mut best: Option<usize> = None;
                for set_idx in set.matches(text) {
                    let rule_idx = indices[set_idx];
                    if has_dir_only && !is_dir && meta[rule_idx].dir_only {
                        continue;
                    }
                    best = Some(best.map_or(rule_idx, |prev| prev.max(rule_idx)));
                }
                best
            }
            Self::Fallback(rules) => {
                for &(rule_idx, ref regex) in rules.iter().rev() {
                    if has_dir_only && !is_dir && meta[rule_idx].dir_only {
                        continue;
                    }
                    if regex.is_match(text) {
                        return Some(rule_idx);
                    }
                }
                None
            }
        }
    }
}

#[derive(Clone, Debug)]
struct GitIgnoreFrame {
    base_dir: PathBuf,
    rules: Vec<GitIgnoreRuleMeta>,
    has_dir_only: bool,
    basename_group: Option<CompiledRuleGroup>,
    anchored_group: Option<CompiledRuleGroup>,
}

impl GitIgnoreFrame {
    /// Returns the decision made for the last rule that was matched in this frame. Values are `Some(true)` for ignoring the rule, `Some(false)` for applying the opposite action, and `None` for indicating that no rule was matched.
    fn evaluate(&self, rel_slash: Option<&str>, basename: &str, is_dir: bool) -> Option<bool> {
        let mut last_idx = self.basename_group.as_ref().and_then(|group| {
            group.last_match_index(basename, is_dir, &self.rules, self.has_dir_only)
        });
        if let (Some(group), Some(rel)) = (self.anchored_group.as_ref(), rel_slash)
            && let Some(idx) = group.last_match_index(rel, is_dir, &self.rules, self.has_dir_only)
        {
            last_idx = Some(last_idx.map_or(idx, |prev| prev.max(idx)));
        }
        last_idx.map(|idx| !self.rules[idx].negated)
    }
}

/// The `.gitignore` evaluator that performs stack pushing/popping based on directory structure.
///
/// Semantics is defined in the order of outer to inner layers, with rules applied from top to
/// bottom. The final rule that is satisfied determines the final result. In implementation,
/// evaluations are performed in reverse order, from inner to outer layers. The first frame that is
/// satisfied will be returned immediately. Once a parent directory is ignored, any rules involving
/// negation within it will no longer be considered again (this is consistent with how Git works).
#[derive(Clone, Debug)]
pub struct GitIgnoreStack {
    root: PathBuf,
    /// By using `Arc` to share rule frames, BFS can maintain an O(depth) pointer copy when cloning rule stacks across branches, without needing to duplicate the RegexSet.
    frames: Vec<Arc<GitIgnoreFrame>>,
}

impl GitIgnoreStack {
    /// Create the `.gitignore` rule stack using the specified workspace root directory (The root
    /// directory `.gitignore` will not be automatically read. Please load it through
    /// [`Self::push_dir`] or [`Self::for_root`]).
    #[must_use]
    pub fn new(root: &Path) -> Self {
        Self {
            root: normalize_workspace_path(root),
            frames: Vec::new(),
        }
    }

    /// Create a rule stack from an already-canonicalized, verbatim-stripped workspace root without repeating `fs::canonicalize`.
    #[must_use]
    pub fn new_canonical(root: PathBuf) -> Self {
        Self {
            root,
            frames: Vec::new(),
        }
    }

    /// Create a rule stack and immediately load `.gitignore` (if exists) from the root directory.
    #[must_use]
    pub fn for_root(root: &Path) -> Self {
        let mut stack = Self::new(root);
        let _ = stack.push_dir(&stack.root.clone());
        stack
    }

    /// Attempting to load `.gitignore` from the directory `dir` while pushing it onto the stack; if a rule frame is encountered, `true` will be returned.
    pub fn push_dir(&mut self, dir: &Path) -> bool {
        let ignore_file = dir.join(".gitignore");
        let Ok(meta) = fs::metadata(&ignore_file) else {
            return false;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_GITIGNORE_BYTES {
            return false;
        }
        let Ok(content) = fs::read_to_string(&ignore_file) else {
            return false;
        };
        self.push_rules(dir, &content)
    }

    /// Manually push a set of `.gitignore` text rules targeting `base_dir` into the rule stack (for testing and diskless environment construction).
    pub fn push_rules(&mut self, base_dir: &Path, content: &str) -> bool {
        let Some(frame) = compile_gitignore_frame(base_dir, content) else {
            return false;
        };
        self.frames.push(Arc::new(frame));
        true
    }

    /// When exiting the directory, the most recent rule frame that was pushed into the system will be displayed.
    pub fn pop(&mut self) {
        self.frames.pop();
    }

    /// Determine whether any path (including all its ancestor directories) is ignored.
    ///
    /// Always skip the `.git` directory. If any ancestor directories have been ignored, then directly return to `true`.
    #[must_use]
    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let normalized = normalize_workspace_path(path);
        if workspace_path_is_git_metadata_dir(&self.root, &normalized) {
            return true;
        }
        let Some(relative) = strip_workspace_prefix(&self.root, &normalized) else {
            return false;
        };
        let mut components = relative.components().peekable();
        if components.peek().is_none() {
            return false;
        }
        let mut cursor = self.root.clone();
        while let Some(comp) = components.next() {
            cursor.push(comp.as_os_str());
            let current_is_dir = components.peek().is_some() || is_dir;
            if self.is_entry_ignored(&cursor, current_is_dir) {
                return true;
            }
        }
        false
    }

    /// Once it is confirmed that the parent directory has not been ignored, the system can quickly determine whether any individual direct subdirectories have been ignored.
    ///
    /// Traverse the frames in reverse order, and return immediately upon encountering the first
    /// frame that matches the criteria. A single `rel_buf` buffer is used across different frames.
    /// Frames containing only `basename` rules do not require the creation of relative paths.
    #[must_use]
    pub fn is_entry_ignored(&self, path: &Path, is_dir: bool) -> bool {
        if workspace_path_is_git_metadata_dir(&self.root, path) {
            return true;
        }
        let Some(basename) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        if if cfg!(windows) {
            basename.eq_ignore_ascii_case(".git")
        } else {
            basename == ".git"
        } {
            return true;
        }
        if self.frames.is_empty() {
            return false;
        }
        let mut rel_buf = String::new();
        for frame in self.frames.iter().rev() {
            let need_rel = frame.anchored_group.is_some();
            let has_entry = match relative_slash_into(&frame.base_dir, path, need_rel, &mut rel_buf)
            {
                Some(has_entry) => has_entry,
                None => continue,
            };
            if !has_entry {
                continue;
            }
            let rel_slash = need_rel.then_some(rel_buf.as_str());
            if let Some(decision) = frame.evaluate(rel_slash, basename, is_dir) {
                return decision;
            }
        }
        false
    }
}

/// Check whether `path` is strictly under the canonicalized `base_dir`, and write the relative path with slashes to the reused buffer `buf` as needed.
///
/// Returning `Some(true)` indicates a non-empty subpath located under `base_dir`; `Some(false)`
/// means it is equal to `base_dir`; `None` means it is not within `base_dir`. If the path contains
/// `.`/`..` or a Windows `\\?\UNC\` prefix, then `strip_workspace_prefix` will be returned.
fn relative_slash_into(
    base_dir: &Path,
    path: &Path,
    write_rel: bool,
    buf: &mut String,
) -> Option<bool> {
    if write_rel {
        buf.clear();
    }
    let stripped_path = strip_verbatim_borrowed(path)?;
    let base_comps = base_dir.components();
    let mut path_comps = stripped_path.components();

    for base_comp in base_comps {
        let path_comp = path_comps.next()?;
        if matches!(path_comp, Component::CurDir | Component::ParentDir)
            || matches!(base_comp, Component::CurDir | Component::ParentDir)
        {
            return relative_slash_fallback(base_dir, path, write_rel, buf);
        }
        if !components_match(base_comp, path_comp) {
            return if !stripped_path.is_absolute() && base_dir.is_absolute() {
                relative_slash_fallback(base_dir, path, write_rel, buf)
            } else {
                None
            };
        }
    }

    let mut wrote_any = false;
    for comp in path_comps {
        if matches!(comp, Component::CurDir | Component::ParentDir) {
            return relative_slash_fallback(base_dir, path, write_rel, buf);
        }
        if write_rel {
            if wrote_any {
                buf.push('/');
            }
            let text = comp.as_os_str().to_string_lossy();
            if text.contains('\\') {
                for ch in text.chars() {
                    buf.push(if ch == '\\' { '/' } else { ch });
                }
            } else {
                buf.push_str(&text);
            }
        }
        wrote_any = true;
    }
    Some(wrote_any)
}

fn relative_slash_fallback(
    base_dir: &Path,
    path: &Path,
    write_rel: bool,
    buf: &mut String,
) -> Option<bool> {
    let normalized_owned;
    let effective_path = if !path.is_absolute() && base_dir.is_absolute() {
        normalized_owned = normalize_workspace_path(path);
        normalized_owned.as_path()
    } else {
        path
    };
    let relative = strip_workspace_prefix(base_dir, effective_path)?;
    if relative.as_os_str().is_empty() {
        return Some(false);
    }
    if write_rel {
        buf.clear();
        let text = relative.to_string_lossy();
        for ch in text.chars() {
            buf.push(if ch == '\\' { '/' } else { ch });
        }
    }
    Some(true)
}

fn strip_verbatim_borrowed(path: &Path) -> Option<&Path> {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if text.starts_with(r"\\?\UNC\") {
                return None;
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                return Some(Path::new(rest));
            }
        }
    }
    Some(path)
}

fn components_match(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        let a = left.as_os_str().to_string_lossy();
        let b = right.as_os_str().to_string_lossy();
        if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(&b)
        } else {
            a.to_lowercase() == b.to_lowercase()
        }
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// The comma-separated Include/Exclude Glob filter sets used in the workspace search.
///
/// Agreement:
/// - Multiple modes are separated by `,`. Any leading or trailing spaces are automatically removed, and the separator is standardized to `/`.
/// - The mode without `/` (such as `*.md`) matches file names of any depth; the mode with `/` (such as `docs/**`) is anchored at the root of the workspace.
/// - If the "Include" list is not empty, then the file must match at least one condition in the "Include" list, and must not match any conditions in the "Exclude" list. Otherwise, the file will not be retrieved.
#[derive(Clone, Debug, Default)]
pub struct PathFilterSet {
    includes: Option<RegexSet>,
    excludes: Option<RegexSet>,
    exclude_dirs: Option<RegexSet>,
}

impl PathFilterSet {
    /// Compiles comma-separated strings of Include and Exclude glob patterns.
    pub fn compile(include_glob: &str, exclude_glob: &str) -> Result<Self, String> {
        let include_patterns: Vec<(String, String)> = split_glob_list(include_glob)
            .into_iter()
            .map(|raw| {
                let source = file_filter_regex_source(&raw);
                (raw, source)
            })
            .collect();
        let includes = compile_filter_regex_set(&include_patterns)?;

        let mut exclude_patterns = Vec::new();
        let mut exclude_dir_patterns = Vec::new();
        for raw in split_glob_list(exclude_glob) {
            let source = file_filter_regex_source(&raw);
            exclude_patterns.push((raw.clone(), source));
            if let Some(dir_source) = dir_prune_regex_source(&raw) {
                exclude_dir_patterns.push((raw, dir_source));
            }
        }
        let excludes = compile_filter_regex_set(&exclude_patterns)?;
        let exclude_dirs = compile_filter_regex_set(&exclude_dir_patterns)?;

        Ok(Self {
            includes,
            excludes,
            exclude_dirs,
        })
    }

    /// Returns information on whether any Include or Exclude rules have been configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.includes.is_none() && self.excludes.is_none()
    }

    /// Determine whether the file path relative to the root of the workspace passes the Include/Exclude filter.
    #[must_use]
    pub fn matches_file(&self, root: &Path, path: &Path) -> bool {
        if self.is_empty() {
            return true;
        }
        let rel = relative_display(root, path);
        self.matches_relative_file(&rel)
    }

    /// Determine whether files that have been converted to positive slash relative paths pass the Include/Exclude filtering criteria.
    #[must_use]
    pub fn matches_relative_file(&self, rel_slash: &str) -> bool {
        let normalized: Cow<'_, str> = if rel_slash.contains('\\') {
            Cow::Owned(rel_slash.replace('\\', "/"))
        } else {
            Cow::Borrowed(rel_slash)
        };
        if let Some(includes) = self.includes.as_ref()
            && !includes.is_match(&normalized)
        {
            return false;
        }
        !self
            .excludes
            .as_ref()
            .is_some_and(|excludes| excludes.is_match(&normalized))
    }

    /// Determines whether a directory subtree is completely excluded by an Exclude rule. This mechanism is used to optimize traversal speed during pruning processes.
    #[must_use]
    pub fn is_dir_excluded(&self, root: &Path, dir: &Path) -> bool {
        let Some(exclude_dirs) = self.exclude_dirs.as_ref() else {
            return false;
        };
        let rel = relative_display(root, dir);
        !rel.is_empty() && exclude_dirs.is_match(&rel)
    }
}

fn compile_filter_regex_set(patterns: &[(String, String)]) -> Result<Option<RegexSet>, String> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let sources: Vec<&str> = patterns.iter().map(|(_, src)| src.as_str()).collect();
    match RegexSetBuilder::new(&sources)
        .size_limit(FRAME_REGEX_SET_SIZE_LIMIT)
        .build()
    {
        Ok(set) => Ok(Some(set)),
        Err(set_err) => {
            // Determine the specific illegal Glob, and retain accurate error messages.
            for (original, source) in patterns {
                compile_glob_regex(source, original)?;
            }
            Err(format!("invalid glob filter set: {set_err}"))
        }
    }
}

fn split_glob_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let slash = part.replace('\\', "/");
            slash
                .strip_prefix("./")
                .or_else(|| slash.strip_prefix('/'))
                .unwrap_or(&slash)
                .to_owned()
        })
        .filter(|part| !part.is_empty())
        .collect()
}

fn file_filter_regex_source(pattern: &str) -> String {
    let effective = if let Some(dir_prefix) = pattern.strip_suffix('/') {
        format!("{dir_prefix}/**")
    } else {
        pattern.to_owned()
    };
    if effective.contains('/') {
        format!("^{}$", glob_to_regex_body(&effective))
    } else {
        format!("^(?:.+/)?{}$", glob_to_regex_body(&effective))
    }
}

fn dir_prune_regex_source(pattern: &str) -> Option<String> {
    let prefix = pattern
        .strip_suffix("/**")
        .or_else(|| pattern.strip_suffix('/'))?;
    if prefix.is_empty() {
        return None;
    }
    let source = if prefix.contains('/') {
        format!("^{}$", glob_to_regex_body(prefix))
    } else {
        format!("^(?:.+/)?{}$", glob_to_regex_body(prefix))
    };
    Some(source)
}

fn compile_gitignore_frame(base_dir: &Path, content: &str) -> Option<GitIgnoreFrame> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut rules = Vec::new();
    let mut basename_items = Vec::new();
    let mut anchored_items = Vec::new();
    let mut has_dir_only = false;

    for raw_line in content.lines() {
        if rules.len() >= MAX_RULES_PER_FILE {
            break;
        }
        let line = trim_unescaped_trailing_spaces(raw_line.trim_end_matches('\r'));
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut pattern = line.as_str();
        let mut negated = false;
        if let Some(rest) = pattern.strip_prefix('!') {
            negated = true;
            pattern = rest;
        }
        if pattern.is_empty() {
            continue;
        }
        let mut dir_only = false;
        if let Some(rest) = pattern.strip_suffix('/') {
            dir_only = true;
            pattern = rest;
        }
        if pattern.is_empty() {
            continue;
        }
        let anchored = if let Some(rest) = pattern.strip_prefix('/') {
            pattern = rest;
            true
        } else {
            pattern.contains('/')
        };
        if pattern.is_empty() {
            continue;
        }
        let regex_source = format!("^{}$", glob_to_regex_body(pattern));
        let rule_idx = rules.len();
        rules.push(GitIgnoreRuleMeta { negated, dir_only });
        has_dir_only |= dir_only;
        if anchored {
            anchored_items.push((rule_idx, regex_source));
        } else {
            basename_items.push((rule_idx, regex_source));
        }
    }

    if rules.is_empty() {
        return None;
    }
    let basename_group = CompiledRuleGroup::compile(basename_items);
    let anchored_group = CompiledRuleGroup::compile(anchored_items);
    if basename_group.is_none() && anchored_group.is_none() {
        return None;
    }

    Some(GitIgnoreFrame {
        base_dir: normalize_workspace_path(base_dir),
        rules,
        has_dir_only,
        basename_group,
        anchored_group,
    })
}

fn trim_unescaped_trailing_spaces(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        let mut backslashes = 0usize;
        let mut idx = end - 1;
        while idx > 0 && bytes[idx - 1] == b'\\' {
            backslashes += 1;
            idx -= 1;
        }
        if backslashes % 2 == 1 {
            break;
        }
        end -= 1;
    }
    line[..end].to_owned()
}

fn compile_glob_regex(source: &str, original: &str) -> Result<Regex, String> {
    RegexBuilder::new(source)
        .size_limit(GLOB_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|err| format!("invalid glob pattern '{original}': {err}"))
}

/// Convert the standard Glob syntax (`**`, `*`, `?`, `[...]`, and `\` escaped characters) into a Regex text without anchors.
fn glob_to_regex_body(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len().saturating_mul(2));
    let mut i = 0usize;

    while i < chars.len() {
        match chars[i] {
            '\\' => {
                if i + 1 < chars.len() {
                    push_regex_escaped(&mut out, chars[i + 1]);
                    i += 2;
                } else {
                    out.push_str(r"\\");
                    i += 1;
                }
            }
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    // Fold multiple `*`s together
                    let mut next = i + 2;
                    while next < chars.len() && chars[next] == '*' {
                        next += 1;
                    }
                    if next < chars.len() && chars[next] == '/' {
                        out.push_str("(?:.+/)?");
                        i = next + 1;
                    } else {
                        out.push_str(".*");
                        i = next;
                    }
                } else {
                    out.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                i += 1;
            }
            '[' => {
                if let Some((class_regex, next_idx)) = parse_char_class(&chars, i) {
                    out.push_str(&class_regex);
                    i = next_idx;
                } else {
                    out.push_str(r"\[");
                    i += 1;
                }
            }
            ch => {
                push_regex_escaped(&mut out, ch);
                i += 1;
            }
        }
    }
    out
}

fn parse_char_class(chars: &[char], open_idx: usize) -> Option<(String, usize)> {
    let mut i = open_idx + 1;
    if i >= chars.len() {
        return None;
    }
    let mut out = String::from("[");
    if chars[i] == '!' || chars[i] == '^' {
        out.push('^');
        i += 1;
    }
    let start_body = i;
    while i < chars.len() {
        let ch = chars[i];
        if ch == ']' && i > start_body {
            out.push(']');
            return Some((out, i + 1));
        }
        if ch == '\\' && i + 1 < chars.len() {
            out.push('\\');
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == '[' {
            out.push_str(r"\[");
        } else {
            out.push(ch);
        }
        i += 1;
    }
    None
}

fn push_regex_escaped(out: &mut String, ch: char) {
    if matches!(
        ch,
        '.' | '+' | '*' | '?' | '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\'
    ) {
        out.push('\\');
    }
    out.push(ch);
}

#[cfg(test)]
#[path = "../../tests/unit/workspace_gitignore_regexset.rs"]
mod tests;
