// @author kongweiguang

//! Zero-LSP code-reading helpers: brackets, occurrences, indent guides, and sticky headers.

use std::ops::Range;

use crate::lexical_keywords::{is_constant, is_keyword};
use crate::lexical_state::{
    LexicalLineState, LexicalPieceKind, identifier_range_at, is_identifier_continue,
    is_identifier_start, scan_line_pieces,
};
use crate::{FoldKind, FoldRange, SourceLanguage};

pub const MAX_BRACKET_SCAN_BYTES: usize = 128 * 1024;
const MAX_IDENTIFIER_SCAN_BYTES: usize = 8 * 1024 * 1024;

/// Finds the pair containing a bracket at or immediately next to `caret_byte`.
/// The scan is centred on the caret and capped at 128 KiB; a pair outside that window returns
/// `None` instead of making a huge paged document stall the UI thread.
pub fn find_matching_bracket(
    source: &str,
    caret_byte: usize,
    language: SourceLanguage,
) -> Option<(usize, usize)> {
    if source.is_empty() || caret_byte > source.len() || !source.is_char_boundary(caret_byte) {
        return None;
    }
    let (window_start, window_end) = bracket_window(source, caret_byte);
    let window = source.get(window_start..window_end)?;
    let mask = source_code_mask(language, window);
    let bytes = window.as_bytes();
    let mut candidates = Vec::with_capacity(2);
    candidates.push(caret_byte);
    if caret_byte > 0 {
        candidates.push(caret_byte - 1);
    }
    for candidate in candidates {
        if candidate < window_start || candidate >= window_end {
            continue;
        }
        let local = candidate - window_start;
        if !mask.get(local).copied().unwrap_or(false)
            || !matches!(
                bytes.get(local),
                Some(b'(' | b')' | b'[' | b']' | b'{' | b'}')
            )
        {
            continue;
        }
        if let Some((open, close)) = matching_in_mask(window, &mask, local) {
            return Some((window_start + open, window_start + close));
        }
    }
    None
}

/// Finds whole-word occurrences of the identifier at the caret, excluding comments and strings.
/// Identifiers shorter than two characters and language keywords are intentionally ignored.
pub fn find_identifier_occurrences(
    source: &str,
    caret_byte: usize,
    language: SourceLanguage,
    max_hits: usize,
) -> Vec<Range<usize>> {
    if max_hits == 0 || source.is_empty() || caret_byte > source.len() {
        return Vec::new();
    }
    let Some(identifier) = identifier_range_at(source, caret_byte) else {
        return Vec::new();
    };
    let Some(name) = source.get(identifier.clone()) else {
        return Vec::new();
    };
    if name.chars().count() < 2 || is_keyword(language, name) || is_constant(language, name) {
        return Vec::new();
    }
    // Scan a caret-centered bounded window rather than allocating for an entire paged file.
    let (window_start, window_end) = bounded_window(source, caret_byte, MAX_IDENTIFIER_SCAN_BYTES);
    let Some(window) = source.get(window_start..window_end) else {
        return Vec::new();
    };
    if identifier.start < window_start || identifier.end > window_end {
        return Vec::new();
    }
    let local_identifier = (identifier.start - window_start)..(identifier.end - window_start);
    let mask = source_code_mask(language, window);
    if !range_is_code(&mask, local_identifier) {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut index = 0usize;
    while index < window.len() && hits.len() < max_hits {
        let Some(character) = window.get(index..).and_then(|tail| tail.chars().next()) else {
            break;
        };
        if !mask.get(index).copied().unwrap_or(false) || !is_identifier_start(character) {
            index += character.len_utf8();
            continue;
        }
        let end = identifier_end(window, index);
        if window.get(index..end) == Some(name) && range_is_code(&mask, index..end) {
            hits.push(window_start + index..window_start + end);
        }
        index = end;
    }
    hits
}

/// Returns interior visual indent stops. A stop is emitted only when the next complete tab stop
/// fits in the leading whitespace: eight spaces at width four produce `[0, 4]`, while 0–3 produce
/// no guides. Tabs advance to the next tab stop rather than counting as one column.
pub fn indent_guide_columns(line: &str, tab_width: usize) -> Vec<usize> {
    if tab_width == 0 {
        return Vec::new();
    }
    let mut visual = 0usize;
    for character in line.chars() {
        match character {
            ' ' => visual = visual.saturating_add(1),
            '\t' => {
                visual = visual.saturating_add(tab_width - (visual % tab_width));
            }
            _ => break,
        }
    }
    let mut guides = Vec::new();
    let mut column = 0usize;
    while let Some(next) = column.checked_add(tab_width) {
        if next > visual || next == column {
            break;
        }
        guides.push(column);
        column = next;
    }
    guides
}

/// A meaningful fold header projected for Sticky Scroll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeHeader {
    pub start_line: usize,
    pub end_line: usize,
    pub level: usize,
    pub text: String,
}

/// Projects fold starts into sticky headers using legacy generic matching plus safe import filtering.
///
/// Plain-text callers retain the historical acceptance of declaration and control-flow headers;
/// new UI code should use [`extract_scope_headers_for_language`] so directives match the active language.
pub fn extract_scope_headers(source: &str, fold_regions: &[FoldRange]) -> Vec<ScopeHeader> {
    extract_scope_headers_for_language(SourceLanguage::PlainText, source, fold_regions)
}

/// Projects only meaningful source scopes into sticky headers for `language`.
///
/// Import/include/use blocks are directives rather than enclosing semantic scopes. Filtering them
/// here keeps every caller consistent, while comment, attribute, macro-invocation, and punctuation-
/// only lines remain excluded. Unknown plain text keeps legacy behavior with cross-language import
/// filtering rather than guessing a grammar.
pub fn extract_scope_headers_for_language(
    language: SourceLanguage,
    source: &str,
    fold_regions: &[FoldRange],
) -> Vec<ScopeHeader> {
    let lines: Vec<&str> = source.lines().collect();
    let mut headers = Vec::new();
    for fold in fold_regions {
        if matches!(fold.kind, FoldKind::Comment | FoldKind::MarkdownFence) {
            continue;
        }
        let Some(line) = lines.get(fold.start_line) else {
            continue;
        };
        let text = line.trim();
        if !meaningful_scope_header(language, text) {
            continue;
        }
        headers.push(ScopeHeader {
            start_line: fold.start_line,
            end_line: fold.end_line.max(fold.start_line),
            level: fold.depth,
            text: text.to_owned(),
        });
    }
    headers.sort_by(|left, right| {
        (left.start_line, left.level, &left.text).cmp(&(right.start_line, right.level, &right.text))
    });
    headers.dedup_by(|right, left| {
        right.start_line == left.start_line
            && right.end_line == left.end_line
            && right.text == left.text
    });
    headers
}

/// Rejects non-scope lines before applying language-specific directive rules.
fn meaningful_scope_header(language: SourceLanguage, text: &str) -> bool {
    if text.is_empty()
        || text
            .chars()
            .all(|character| character.is_whitespace() || "{}[]();".contains(character))
    {
        return false;
    }
    if text.starts_with("#") && !text[1..].starts_with(char::is_whitespace) {
        return false;
    }
    if text.starts_with("//")
        || text.starts_with("/*")
        || text.starts_with('*')
        || text.starts_with("<!--")
        || text.starts_with("--")
        || text.starts_with(';')
        || text.starts_with("REM ")
        || text.starts_with("rem ")
        || is_import_directive(language, text)
    {
        return false;
    }
    !is_attribute_or_macro_invocation(language, text)
}

/// Matches complete directive keywords so identifiers such as `using_scope` remain eligible.
fn starts_keyword(text: &str, keyword: &str) -> bool {
    text.strip_prefix(keyword)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// Matches Rust `use` after plain or restricted `pub` visibility.
fn is_rust_use(text: &str) -> bool {
    if starts_keyword(text, "use") {
        return true;
    }
    let Some(rest) = text.strip_prefix("pub") else {
        return false;
    };
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) && !rest.starts_with('(') {
        return false;
    }
    let rest = rest.trim_start();
    let rest = if rest.starts_with('(') {
        rest.split_once(')').map_or(rest, |(_, tail)| tail)
    } else {
        rest
    };
    starts_keyword(rest.trim_start(), "use")
}

/// Matches Python's `from module import ...` without rejecting ordinary `from` identifiers.
fn is_python_import(text: &str) -> bool {
    starts_keyword(text, "import")
        || (starts_keyword(text, "from") && text.split_whitespace().any(|part| part == "import"))
}

/// Matches JavaScript/TypeScript re-export blocks, which are module directives like imports.
fn is_export_block(text: &str) -> bool {
    text.strip_prefix("export").is_some_and(|rest| {
        (rest.starts_with(char::is_whitespace) || rest.starts_with('{') || rest.starts_with('*'))
            && (rest.trim_start().starts_with('{') || rest.trim_start().starts_with('*'))
    })
}

/// Matches C-family preprocessor includes while allowing whitespace after `#`.
fn is_c_include(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|rest| {
        let directive = rest.trim_start();
        starts_keyword(directive, "include") || starts_keyword(directive, "import")
    })
}

/// Matches C# namespace imports, including the `global using` form.
fn is_csharp_using(text: &str) -> bool {
    starts_keyword(text, "using")
        || text.strip_prefix("global").is_some_and(|rest| {
            rest.starts_with(char::is_whitespace) && starts_keyword(rest.trim_start(), "using")
        })
}

/// Returns whether a fold header is an import/include/use directive for its language.
fn is_import_directive(language: SourceLanguage, text: &str) -> bool {
    match language {
        SourceLanguage::Rust => is_rust_use(text),
        SourceLanguage::C | SourceLanguage::Cpp => is_c_include(text),
        SourceLanguage::CSharp => is_csharp_using(text),
        SourceLanguage::Php => starts_keyword(text, "use"),
        SourceLanguage::Python => is_python_import(text),
        SourceLanguage::JavaScript
        | SourceLanguage::JavaScriptJsx
        | SourceLanguage::TypeScript
        | SourceLanguage::TypeScriptTsx => starts_keyword(text, "import") || is_export_block(text),
        SourceLanguage::Java
        | SourceLanguage::Kotlin
        | SourceLanguage::Go
        | SourceLanguage::Scala
        | SourceLanguage::Swift => starts_keyword(text, "import"),
        SourceLanguage::Css | SourceLanguage::Scss => {
            text.strip_prefix("@import").is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(char::is_whitespace)
                    || rest.starts_with('(')
                    || rest.starts_with('"')
                    || rest.starts_with('\'')
            })
        }
        SourceLanguage::Ruby => {
            starts_keyword(text, "require") || starts_keyword(text, "require_relative")
        }
        SourceLanguage::PlainText => {
            const AUTO_SAFE_LANGUAGES: &[SourceLanguage] = &[
                SourceLanguage::Rust,
                SourceLanguage::C,
                SourceLanguage::Cpp,
                SourceLanguage::CSharp,
                SourceLanguage::Php,
                SourceLanguage::Python,
                SourceLanguage::JavaScript,
                SourceLanguage::TypeScript,
                SourceLanguage::Java,
                SourceLanguage::Kotlin,
                SourceLanguage::Go,
                SourceLanguage::Scala,
                SourceLanguage::Swift,
                SourceLanguage::Css,
                SourceLanguage::Ruby,
            ];
            AUTO_SAFE_LANGUAGES
                .iter()
                .any(|language| is_import_directive(*language, text))
        }
        _ => false,
    }
}

/// Rejects Rust attributes and macro invocations but retains real `macro_rules!` definitions.
fn is_attribute_or_macro_invocation(language: SourceLanguage, text: &str) -> bool {
    if text.starts_with("#[") || text.starts_with("#![") {
        return true;
    }
    if language != SourceLanguage::Rust || text.starts_with("macro_rules!") {
        return false;
    }
    text.split_whitespace().next().is_some_and(|first| {
        first.ends_with('!') || first.contains("!(") || first.contains("!{") || first.contains("![")
    })
}

fn bracket_window(source: &str, caret: usize) -> (usize, usize) {
    bounded_window(source, caret, MAX_BRACKET_SCAN_BYTES)
}

fn bounded_window(source: &str, caret: usize, limit: usize) -> (usize, usize) {
    if source.len() <= limit {
        return (0, source.len());
    }
    let half = limit / 2;
    let mut start = caret.saturating_sub(half);
    let mut end = start.saturating_add(limit).min(source.len());
    if end == source.len() {
        start = source.len().saturating_sub(limit);
    }
    while start > 0 && !source.is_char_boundary(start) {
        start -= 1;
    }
    while end > start && !source.is_char_boundary(end) {
        end -= 1;
    }
    (start, end)
}

fn source_code_mask(language: SourceLanguage, source: &str) -> Vec<bool> {
    let mut mask = Vec::with_capacity(source.len());
    let mut state = LexicalLineState::Normal;
    for raw_line in source.split_inclusive('\n') {
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let (pieces, next) = scan_line_pieces(language, state, line);
        for piece in pieces {
            let value = piece.kind == LexicalPieceKind::Code;
            mask.extend(std::iter::repeat_n(value, piece.end - piece.start));
        }
        if raw_line.ends_with('\n') {
            mask.push(true);
        }
        state = next;
    }
    mask
}

fn matching_in_mask(source: &str, mask: &[bool], target: usize) -> Option<(usize, usize)> {
    let mut stack: Vec<(u8, usize)> = Vec::new();
    for (index, byte) in source.bytes().enumerate() {
        if !mask.get(index).copied().unwrap_or(false) {
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => stack.push((byte, index)),
            b')' | b']' | b'}' => {
                let expected = match byte {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                let Some(position) = stack.iter().rposition(|(open, _)| *open == expected) else {
                    continue;
                };
                let (_, open) = stack.remove(position);
                if target == open || target == index {
                    return Some((open, index));
                }
            }
            _ => {}
        }
    }
    None
}

fn range_is_code(mask: &[bool], range: Range<usize>) -> bool {
    mask.get(range)
        .is_some_and(|slots| !slots.is_empty() && slots.iter().all(|slot| *slot))
}

fn identifier_end(source: &str, start: usize) -> usize {
    let mut end = start;
    while end < source.len() {
        let Some(character) = source.get(end..).and_then(|tail| tail.chars().next()) else {
            break;
        };
        if !is_identifier_continue(character) {
            break;
        }
        end += character.len_utf8();
    }
    end
}
