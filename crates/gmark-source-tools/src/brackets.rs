// @author kongweiguang

//! Zero-LSP code-reading helpers: brackets, occurrences, indent guides, and sticky headers.

use std::ops::Range;

use crate::SourceLanguage;
use crate::lexical_keywords::{is_constant, is_keyword};
use crate::lexical_state::{
    LexicalLineState, LexicalPieceKind, identifier_range_at, is_identifier_continue,
    is_identifier_start, scan_line_pieces,
};
#[cfg(feature = "code-highlight-core")]
pub(crate) use crate::scope_builder::extract_scope_headers_for_tree;
use crate::scope_builder::split_lines_lf;
pub use crate::scope_builder::{
    ScopeHeader, dedup_scope_headers, extract_scope_headers, extract_scope_headers_for_language,
    extract_scope_headers_for_source,
};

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

/// Builds nested ATX and Setext heading scopes while skipping leading frontmatter and fenced blocks.
pub fn extract_markdown_scope_headers(source: &str) -> Vec<ScopeHeader> {
    let lines = split_lines_lf(source);
    let effective_len = if source.ends_with('\n') {
        lines.len().saturating_sub(1)
    } else {
        lines.len()
    };
    let last_line = effective_len.saturating_sub(1);
    let start_idx = frontmatter_end_line(&lines, effective_len);
    let mut headers = Vec::new();
    let mut stack: Vec<(usize, usize, String)> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut setext_candidate: Option<(usize, String)> = None;

    for (line_idx, raw_line) in lines.iter().take(effective_len).enumerate().skip(start_idx) {
        if let Some((fence_ch, fence_len)) = fence {
            if is_closing_fence(raw_line, fence_ch, fence_len) {
                fence = None;
            }
            continue;
        }
        if let Some(opening) = parse_opening_fence(raw_line) {
            fence = Some(opening);
            setext_candidate = None;
            continue;
        }
        if let Some((candidate_line, candidate_text)) = setext_candidate.as_ref()
            && *candidate_line + 1 == line_idx
            && let Some(level) = parse_setext_underline_level(raw_line)
        {
            let start_line = *candidate_line;
            let text = candidate_text.clone();
            setext_candidate = None;
            push_markdown_heading(&mut headers, &mut stack, level, start_line, text);
            continue;
        }
        if let Some(level) = parse_atx_heading_level(raw_line) {
            setext_candidate = None;
            push_markdown_heading(
                &mut headers,
                &mut stack,
                level,
                line_idx,
                raw_line.trim().to_owned(),
            );
            continue;
        }
        setext_candidate =
            is_setext_candidate_line(raw_line).then(|| (line_idx, raw_line.trim().to_owned()));
    }

    for (open_level, start_line, text) in stack {
        headers.push(ScopeHeader {
            start_line,
            end_line: last_line.max(start_line),
            level: open_level.saturating_sub(1),
            text,
        });
    }

    dedup_scope_headers(&mut headers);
    headers
}

/// Closes open Markdown headings at the same or deeper level before pushing a new heading so
/// ATX and Setext headings share identical nesting and section-closing boundaries.
fn push_markdown_heading(
    headers: &mut Vec<ScopeHeader>,
    stack: &mut Vec<(usize, usize, String)>,
    level: usize,
    heading_line: usize,
    text: String,
) {
    while let Some(&(open_level, _, _)) = stack.last() {
        if open_level < level {
            break;
        }
        if let Some((popped_level, start_line, popped_text)) = stack.pop() {
            let end_line = heading_line.saturating_sub(1).max(start_line);
            headers.push(ScopeHeader {
                start_line,
                end_line,
                level: popped_level.saturating_sub(1),
                text: popped_text,
            });
        }
    }
    stack.push((level, heading_line, text));
}

/// Returns the first body line after a cleanly closed YAML (`---`) or TOML (`+++`) frontmatter
/// block starting at line 0. Returns `0` when unclosed so thematic breaks never hide headings.
fn frontmatter_end_line(lines: &[&str], effective_len: usize) -> usize {
    let Some(first) = lines.first().copied() else {
        return 0;
    };
    let delimiter = match first.trim_end() {
        "---" => "---",
        "+++" => "+++",
        _ => return 0,
    };
    for (idx, raw_line) in lines.iter().take(effective_len).enumerate().skip(1) {
        let trimmed = raw_line.trim_end();
        if trimmed == delimiter || (delimiter == "---" && trimmed == "...") {
            return idx + 1;
        }
    }
    0
}

/// Strips up to 3 leading ASCII spaces allowed by CommonMark for block constructs.
/// Returns `None` for 4+ spaces or leading tabs (including tabs reaching column 4).
fn strip_fence_indent(raw_line: &str) -> Option<&str> {
    let bytes = raw_line.as_bytes();
    if bytes.first() == Some(&b'\t') {
        return None;
    }
    let spaces = bytes.iter().take_while(|b| **b == b' ').count();
    if spaces > 3 || bytes.get(spaces) == Some(&b'\t') {
        return None;
    }
    raw_line.get(spaces..)
}

/// Parses a CommonMark opening code fence (` ``` ` or `~~~`) with up to 3 leading spaces.
/// Backtick fences reject backticks in the info string so inline spans like ```` ```foo``` ````
/// never swallow subsequent Markdown headings.
fn parse_opening_fence(raw_line: &str) -> Option<(u8, usize)> {
    let rest = strip_fence_indent(raw_line)?;
    let bytes = rest.as_bytes();
    let ch = *bytes.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|b| **b == ch).count();
    if count < 3 {
        return None;
    }
    if ch == b'`' && rest.get(count..).is_some_and(|info| info.contains('`')) {
        return None;
    }
    Some((ch, count))
}

/// Matches a CommonMark closing code fence with up to 3 leading spaces and trailing whitespace only.
/// Enforces the 3-space limit so indented examples inside a fence cannot close it prematurely.
fn is_closing_fence(raw_line: &str, fence_ch: u8, fence_len: usize) -> bool {
    let Some(rest) = strip_fence_indent(raw_line) else {
        return false;
    };
    let bytes = rest.as_bytes();
    let count = bytes.iter().take_while(|b| **b == fence_ch).count();
    count >= fence_len && rest.get(count..).is_some_and(|tail| tail.trim().is_empty())
}

/// Parses a Setext underline (`===` -> level 1, `---` -> level 2) with at most 3 leading spaces.
fn parse_setext_underline_level(raw_line: &str) -> Option<usize> {
    let rest = strip_fence_indent(raw_line)?;
    let trimmed = rest.trim_end();
    let marker = trimmed.as_bytes().first().copied()?;
    if !matches!(marker, b'=' | b'-') || !trimmed.bytes().all(|byte| byte == marker) {
        return None;
    }
    Some(if marker == b'=' { 1 } else { 2 })
}

/// Accepts only plain paragraph lines as Setext heading candidates, excluding indented code,
/// blank lines, blockquotes, list items, and thematic breaks.
fn is_setext_candidate_line(raw_line: &str) -> bool {
    let Some(rest) = strip_fence_indent(raw_line) else {
        return false;
    };
    let trimmed = rest.trim_end();
    if trimmed.is_empty() || trimmed.starts_with('>') {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if matches!(bytes.first(), Some(b'-' | b'*' | b'+'))
        && bytes.get(1).is_none_or(|b| matches!(b, b' ' | b'\t'))
    {
        return false;
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits)
        && matches!(bytes.get(digits), Some(b'.' | b')'))
        && bytes
            .get(digits + 1)
            .is_none_or(|b| matches!(b, b' ' | b'\t'))
    {
        return false;
    }
    !is_markdown_thematic_break(trimmed)
}

/// Detects horizontal rules (`---`, `***`, `___`) so they are not paired with a following underline.
fn is_markdown_thematic_break(trimmed: &str) -> bool {
    let mut marker = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match marker {
            Some(active) if active != ch => return false,
            None => marker = Some(ch),
            Some(_) => {}
        }
        count += 1;
    }
    count >= 3
}

/// Returns heading depth `1..=6` for valid CommonMark ATX headings (allowing up to 3 leading spaces).
fn parse_atx_heading_level(raw_line: &str) -> Option<usize> {
    let rest = strip_fence_indent(raw_line)?;
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = rest.get(hashes..)?;
    (after.is_empty() || after.starts_with(' ') || after.starts_with('\t')).then_some(hashes)
}

/// Rejects non-scope lines before applying language-specific directive rules.
pub(crate) fn meaningful_scope_header(language: SourceLanguage, text: &str) -> bool {
    if text.is_empty()
        || text
            .chars()
            .all(|character| character.is_whitespace() || "{}[]();".contains(character))
    {
        return false;
    }
    if let Some(rest) = text.strip_prefix('#') {
        if language == SourceLanguage::Markdown && parse_atx_heading_level(text).is_some() {
            // Valid Markdown H1..H6 heading.
        } else if !rest.starts_with(char::is_whitespace) {
            return false;
        }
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
                // Require stack-top matching so crossed pairs like `({)}` never report false matches.
                let Some(&(open_byte, open)) = stack.last() else {
                    continue;
                };
                if open_byte != expected {
                    continue;
                }
                stack.pop();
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
