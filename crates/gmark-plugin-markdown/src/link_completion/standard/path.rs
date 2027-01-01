// @author kongweiguang

//! Standard Markdown link path/anchor escaping, parsing, and workspace boundary utilities.
//!
//! Generated paths must be consumable by `MarkdownView`'s existing relative-path resolution and anchor navigation:
//! paths are percent-encoded on demand (mainly covering spaces, parentheses, `#`, `%`), and anchors use the
//! `slugify` character set of actual navigation; parsing keeps the navigation-consistent `#` split and UTF-8-safe percent decoding.

use std::path::{Component, Path, PathBuf};

use gmark_markdown::{format_standard_markdown_link, percent_decode_link_component};

/// Parsed standard Markdown link target, keeping both raw text and decoded results for trigger re-verification and path resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLinkDestination {
    /// Raw path fragment before `#`.
    pub raw_path: String,
    /// Raw anchor fragment after `#`; `None` when there is no `#`, `Some("")` for a trailing empty `#`.
    pub raw_anchor: Option<String>,
    /// Path fragment after UTF-8-safe percent decoding.
    pub decoded_path: String,
    /// Anchor fragment after UTF-8-safe percent decoding.
    pub decoded_anchor: Option<String>,
}

/// Percent-encodes a path fragment, preserving `/`, unreserved ASCII, and readable Unicode characters.
///
/// Only ASCII and whitespace/control characters that would break Markdown target parsing or subsequent navigation
/// delimiting are encoded; this keeps non-ASCII paths readable while `%`, `#`, parentheses and spaces still round-trip losslessly.
#[must_use]
pub fn escape_link_path(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch == '/' || is_safe_path_char(ch) {
            escaped.push(ch);
        } else {
            push_percent_encoded_char(ch, &mut escaped);
        }
    }
    escaped
}

/// Percent-encodes a heading anchor, keeping only Unicode alphanumerics, `_` and `-`.
///
/// Generated anchors come from `slugify` and normally need no escaping; this function prevents callers passing
/// custom anchors containing spaces, `#` or `%` from breaking link target delimiting.
#[must_use]
pub fn escape_link_anchor(anchor: &str) -> String {
    let mut escaped = String::with_capacity(anchor.len());
    for ch in anchor.chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '-') {
            escaped.push(ch);
        } else {
            push_percent_encoded_char(ch, &mut escaped);
        }
    }
    escaped
}

/// Combines an escaped relative path with an optional anchor into the target text inside link parentheses.
#[must_use]
pub fn format_link_destination(relative_path: &str, anchor: Option<&str>) -> String {
    let mut destination = escape_link_path(relative_path);
    if let Some(anchor) = anchor {
        destination.push('#');
        destination.push_str(&escape_link_anchor(anchor));
    }
    destination
}

/// Formats a full link or image with the shared standard Markdown serializer, avoiding divergence of label escaping from other write paths in the repo.
#[must_use]
pub fn format_standard_link(label: &str, destination: &str, is_image: bool) -> String {
    format_standard_markdown_link(label, destination, None, is_image)
}

/// Splits and decodes a target per navigation rules: first unescape ASCII punctuation per Markdown rules, then split on `#` and safely percent-decode.
#[must_use]
pub fn parse_link_destination(destination: &str) -> ParsedLinkDestination {
    let trimmed = destination.trim();
    let unwrapped = trimmed
        .strip_prefix('<')
        .and_then(|value| value.strip_suffix('>'))
        .unwrap_or(trimmed);
    let normalized = unescape_ascii_punctuation(unwrapped);
    let (raw_path, raw_anchor) = match normalized.split_once('#') {
        Some((path, anchor)) => (path.to_owned(), Some(anchor.to_owned())),
        None => (normalized, None),
    };
    let decoded_path = percent_decode_link_component(&raw_path).into_owned();
    let decoded_anchor = raw_anchor
        .as_deref()
        .map(|anchor| percent_decode_link_component(anchor).into_owned());
    ParsedLinkDestination {
        raw_path,
        raw_anchor,
        decoded_path,
        decoded_anchor,
    }
}

/// Decodes the target query in the input per Markdown navigation semantics: ASCII punctuation unescaped first, then percent-decoded.
///
/// Only used for matching and path resolution; the trigger keeps the raw query so confirming can exactly verify the input position was not rewritten.
#[must_use]
pub fn decode_link_destination_query(raw: &str) -> String {
    let unescaped = unescape_ascii_punctuation(raw);
    percent_decode_link_component(&unescaped).into_owned()
}

/// Computes the POSIX relative path from the current file's directory to the target file, with a `./` or natural `../` prefix.
///
/// Output is meant for direct insertion into standard Markdown links; encoding happens uniformly at the call site, and the legacy Wiki path format is unaffected.
#[must_use]
pub fn relative_completion_destination(current_file: &Path, target: &Path) -> Option<String> {
    let current_dir = current_file.parent()?;
    let relative = relative_path_between(current_dir, target)?;
    if relative.is_empty() || relative == "." {
        return None;
    }
    let with_prefix =
        if relative.starts_with("../") || relative == ".." || relative.starts_with("./") {
            relative
        } else {
            format!("./{relative}")
        };
    Some(escape_link_path(&with_prefix))
}

/// Strips the workspace root prefix and outputs a POSIX relative path, reused by index entries and their display/sort keys.
pub(super) fn relative_workspace_path(root: &Path, path: &Path) -> Option<String> {
    if !path_is_within_root(root, path) {
        return None;
    }
    let root_components = root.components().count();
    let parts = path
        .components()
        .skip(root_components)
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().to_string()),
            _ => None,
        })
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Performs ASCII punctuation unescaping only, without percent decoding, as the fallback query for literal `%20` file names.
pub(super) fn unescape_link_destination_query(raw: &str) -> String {
    unescape_ascii_punctuation(raw)
}

/// Decodes a relative target query and resolves it to an absolute lexical path inside the workspace; out-of-bounds, absolute paths and empty targets return `None`.
///
/// Purely lexical normalization without filesystem access; whether the result belongs to the scan index is up to the caller, avoiding blocking I/O on trigger.
#[must_use]
pub fn resolve_relative_workspace_path(
    root: &Path,
    current_file: &Path,
    raw_relative_path: &str,
) -> Option<PathBuf> {
    let decoded = decode_link_destination_query(raw_relative_path);
    resolve_relative_workspace_path_decoded(root, current_file, &decoded)
}

/// Resolution entry for explicit target document paths: shares the same lexical normalization and workspace boundary as relative path resolution.
#[must_use]
pub fn resolve_workspace_target_path(
    root: &Path,
    current_file: &Path,
    raw_target: &str,
) -> Option<PathBuf> {
    if raw_target.trim().is_empty() {
        return None;
    }
    resolve_relative_workspace_path(root, current_file, raw_target)
}

/// Navigation-consistent "unescape punctuation but do not percent-decode" resolution branch, for fallback matching of literal `%20` file names.
pub(super) fn resolve_relative_workspace_path_literal(
    root: &Path,
    current_file: &Path,
    raw_relative_path: &str,
) -> Option<PathBuf> {
    let unescaped = unescape_ascii_punctuation(raw_relative_path);
    resolve_relative_workspace_path_decoded(root, current_file, &unescaped)
}

/// Whether two lexical paths point to the same workspace file; reuses the path-component case-folding rule so views can re-verify identity.
#[must_use]
pub fn same_workspace_file_path(left: &Path, right: &Path) -> bool {
    paths_lexically_equal(left, right)
}

/// Whether a path lies under the workspace root, comparing components ASCII case-insensitively consistent with repo workspace paths.
#[must_use]
pub fn path_is_within_root(root: &Path, path: &Path) -> bool {
    let root_components = root.components().collect::<Vec<_>>();
    let path_components = path.components().collect::<Vec<_>>();
    root_components.len() <= path_components.len()
        && root_components
            .iter()
            .zip(path_components.iter())
            .all(|(left, right)| component_eq(*left, *right))
}

/// Resolves a decoded relative path fragment: rejects absolute paths, drive letters, and `..` escaping the workspace root, with lexical normalization.
fn resolve_relative_workspace_path_decoded(
    root: &Path,
    current_file: &Path,
    decoded_path: &str,
) -> Option<PathBuf> {
    if decoded_path.is_empty()
        || decoded_path.contains('\0')
        || decoded_path.chars().any(char::is_control)
    {
        return None;
    }
    if is_absolute_like(decoded_path) {
        return None;
    }
    let base_dir = current_file.parent()?;
    if !path_is_within_root(root, base_dir) {
        return None;
    }
    let mut normalized = base_dir.to_path_buf();
    for segment in decoded_path.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                if paths_lexically_equal(root, &normalized) {
                    return None;
                }
                if !normalized.pop() || !path_is_within_root(root, &normalized) {
                    return None;
                }
            }
            value => {
                if value.contains(':') {
                    return None;
                }
                normalized.push(value);
            }
        }
    }
    path_is_within_root(root, &normalized).then_some(normalized)
}

/// Whether the input has absolute-path or Windows drive-letter shape, avoiding escape paths passing even on non-Windows platforms.
fn is_absolute_like(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || Path::new(path).is_absolute()
}

/// Computes a relative POSIX path from path components only; consistent with the existing Wiki relative-path algorithm without depending on the parent module.
fn relative_path_between(from_dir: &Path, target: &Path) -> Option<String> {
    let from = from_dir.components().collect::<Vec<_>>();
    let to = target.components().collect::<Vec<_>>();
    let mut common = 0usize;
    while common < from.len() && common < to.len() && component_eq(from[common], to[common]) {
        common += 1;
    }
    if common == 0 {
        return None;
    }
    let mut parts = vec!["..".to_owned(); from.len().saturating_sub(common)];
    parts.extend(to[common..].iter().filter_map(|component| match component {
        Component::Normal(value) => Some(value.to_string_lossy().to_string()),
        _ => None,
    }));
    Some(parts.join("/"))
}

/// Whether two paths point to the same location at the lexical component level, reused for current-file exclusion and target-document hits.
pub(super) fn paths_lexically_equal(left: &Path, right: &Path) -> bool {
    let left_components = left.components().collect::<Vec<_>>();
    let right_components = right.components().collect::<Vec<_>>();
    left_components.len() == right_components.len()
        && left_components
            .iter()
            .zip(right_components.iter())
            .all(|(a, b)| component_eq(*a, *b))
}

/// Component comparison folds ASCII case only, preserving non-ASCII file names as-is, consistent with existing workspace scan behavior.
fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

/// Mirrors the ASCII punctuation unescaping rules of `parse_link_target`, ensuring query matching and actual navigation see the same path.
fn unescape_ascii_punctuation(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek().is_some_and(|next| next.is_ascii_punctuation()) {
            if let Some(escaped) = chars.next() {
                output.push(escaped);
            }
        } else {
            output.push(ch);
        }
    }
    output
}

/// Decides readable preserved characters in ASCII paths; non-ASCII non-whitespace characters are kept as-is so non-ASCII paths stay readable instead of becoming unreadable encodings.
fn is_safe_path_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(ch, '-' | '_' | '.' | '~')
        || (!ch.is_ascii() && !ch.is_whitespace() && !ch.is_control())
}

/// Writes a single character as uppercase `%XX` sequences per UTF-8 byte.
fn push_percent_encoded_char(ch: char, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut bytes = [0u8; 4];
    for byte in ch.encode_utf8(&mut bytes).as_bytes() {
        out.push('%');
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0F)]));
    }
}
