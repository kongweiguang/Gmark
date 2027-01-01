// @author kongweiguang

//! Lightweight, UTF-8-safe declarative snippet body expander.

use std::fmt;
use std::ops::Range;

const SELECTION_TOKEN: &str = "SELECTION";

/// Maximum UTF-8 byte budget (4 MiB) for expanding a single declarative snippet, preventing OOM from repeated `$SELECTION` expansion.
pub const MAX_SNIPPET_EXPANDED_BYTES: usize = 4 * 1024 * 1024;

/// Snippet body expansion result: the expanded UTF-8 text and the initial selection or cursor byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetExpansion {
    pub text: String,
    pub selection: Range<usize>,
}

/// Failure reasons for declarative snippet body expansion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnippetExpandError {
    /// The projected expanded byte count exceeds the cap `max`.
    BudgetExceeded { required: usize, max: usize },
    /// Arithmetic overflow occurred while computing the expanded byte count.
    Overflow,
}

impl fmt::Display for SnippetExpandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BudgetExceeded { required, max } => write!(
                f,
                "snippet expansion requires {required} bytes, exceeding the {max}-byte budget"
            ),
            Self::Overflow => f.write_str("snippet expansion byte-size calculation overflowed"),
        }
    }
}

impl std::error::Error for SnippetExpandError {}

enum SnippetToken<'a> {
    Literal(&'a str),
    Selection,
    FinalCaret,
    Placeholder { tabstop: usize, text: &'a str },
}

/// Returns whether the snippet body contains a valid `$SELECTION` placeholder, so callers can read the selection text on demand.
#[must_use]
pub fn snippet_body_uses_selection(body: &str) -> bool {
    let mut found = false;
    let _ = for_each_snippet_token(body, |token| {
        if matches!(token, SnippetToken::Selection) {
            found = true;
        }
        Ok(())
    });
    found
}

/// Validates the budget with `checked_mul`/`checked_add` before allocating the output buffer, then safely expands the snippet body.
///
/// On failure returns [`SnippetExpandError`] with zero allocation, guaranteeing snippets with repeated `$SELECTION` cannot trigger OOM.
pub fn try_expand_snippet_body(
    body: &str,
    selection: &str,
    max_bytes: usize,
) -> Result<SnippetExpansion, SnippetExpandError> {
    let mut fixed_bytes: usize = 0;
    let mut selection_count: usize = 0;
    for_each_snippet_token(body, |token| {
        match token {
            SnippetToken::Literal(text) | SnippetToken::Placeholder { text, .. } => {
                fixed_bytes = fixed_bytes
                    .checked_add(text.len())
                    .ok_or(SnippetExpandError::Overflow)?;
            }
            SnippetToken::Selection => {
                selection_count = selection_count
                    .checked_add(1)
                    .ok_or(SnippetExpandError::Overflow)?;
            }
            SnippetToken::FinalCaret => {}
        }
        Ok(())
    })?;

    let selection_bytes = selection_count
        .checked_mul(selection.len())
        .ok_or(SnippetExpandError::Overflow)?;
    let total_bytes = fixed_bytes
        .checked_add(selection_bytes)
        .ok_or(SnippetExpandError::Overflow)?;
    if total_bytes > max_bytes {
        return Err(SnippetExpandError::BudgetExceeded {
            required: total_bytes,
            max: max_bytes,
        });
    }

    let mut out = String::with_capacity(total_bytes);
    let mut placeholders: Vec<(usize, Range<usize>)> = Vec::new();
    let mut final_caret: Option<usize> = None;

    for_each_snippet_token(body, |token| {
        match token {
            SnippetToken::Literal(text) => out.push_str(text),
            SnippetToken::Selection => out.push_str(selection),
            SnippetToken::FinalCaret => {
                if final_caret.is_none() {
                    final_caret = Some(out.len());
                }
            }
            SnippetToken::Placeholder { tabstop, text } => {
                let start = out.len();
                out.push_str(text);
                placeholders.push((tabstop, start..out.len()));
            }
        }
        Ok(())
    })?;

    let range = select_initial_range(&placeholders, final_caret, out.len());
    Ok(SnippetExpansion {
        text: out,
        selection: range,
    })
}

/// Expands the snippet body and returns `(expanded text, initial selection or cursor byte range)`.
///
/// Supported v1 syntax:
/// - `$$` -> literal `$`
/// - `$SELECTION` -> replaced with `selection` (treated as plain text when immediately followed by ASCII letters/digits/`_`)
/// - `${N:placeholder}` -> inserts `placeholder` and records tabstop `N` (`N` is ASCII digits)
/// - `$0` -> final zero-length cursor position when no `${N:placeholder}` is present
///
/// All slice boundaries are computed from ASCII delimiters, ensuring valid UTF-8 character boundaries even with Chinese text and Emoji.
/// If the expansion exceeds [`MAX_SNIPPET_EXPANDED_BYTES`], degrades to ignoring `$SELECTION` (empty text if still over the limit),
/// avoiding unbounded allocation or panic in the backward-compatible entry; call [`try_expand_snippet_body`] when explicit failure semantics are needed.
#[must_use]
pub fn expand_snippet_body(body: &str, selection: &str) -> (String, Range<usize>) {
    if let Ok(expanded) = try_expand_snippet_body(body, selection, MAX_SNIPPET_EXPANDED_BYTES) {
        return (expanded.text, expanded.selection);
    }
    if let Ok(expanded) = try_expand_snippet_body(body, "", MAX_SNIPPET_EXPANDED_BYTES) {
        return (expanded.text, expanded.selection);
    }
    (String::new(), 0..0)
}

/// Lexically scans `body` uniformly so the budget pre-check and actual expansion share one set of token boundary rules.
fn for_each_snippet_token<'a>(
    body: &'a str,
    mut visitor: impl FnMut(SnippetToken<'a>) -> Result<(), SnippetExpandError>,
) -> Result<(), SnippetExpandError> {
    let bytes = body.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        let Some(rel_dollar) = bytes[pos..].iter().position(|&b| b == b'$') else {
            visitor(SnippetToken::Literal(&body[pos..]))?;
            break;
        };
        let dollar = pos + rel_dollar;
        if dollar > pos {
            visitor(SnippetToken::Literal(&body[pos..dollar]))?;
        }

        let rest = &bytes[dollar + 1..];
        if let Some(&next) = rest.first() {
            if next == b'$' {
                visitor(SnippetToken::Literal("$"))?;
                pos = dollar + 2;
                continue;
            }
            if next == b'0' && !matches!(rest.get(1), Some(b) if b.is_ascii_digit()) {
                visitor(SnippetToken::FinalCaret)?;
                pos = dollar + 2;
                continue;
            }
            if starts_with_selection_token(rest) {
                visitor(SnippetToken::Selection)?;
                pos = dollar + 1 + SELECTION_TOKEN.len();
                continue;
            }
            if next == b'{' {
                if let Some((tabstop, text_range_in_body, end_pos)) =
                    parse_placeholder(bytes, dollar)
                {
                    visitor(SnippetToken::Placeholder {
                        tabstop,
                        text: &body[text_range_in_body],
                    })?;
                    pos = end_pos;
                    continue;
                }
                // Malformed `${...` is emitted as a literal and `${` is skipped, avoiding an infinite loop while keeping later tokens expandable.
                visitor(SnippetToken::Literal("${"))?;
                pos = dollar + 2;
                continue;
            }
        }

        visitor(SnippetToken::Literal("$"))?;
        pos = dollar + 1;
    }

    Ok(())
}

fn starts_with_selection_token(rest: &[u8]) -> bool {
    if !rest.starts_with(SELECTION_TOKEN.as_bytes()) {
        return false;
    }
    !matches!(
        rest.get(SELECTION_TOKEN.len()),
        Some(b) if b.is_ascii_alphanumeric() || *b == b'_'
    )
}

/// Parses `${N:text}` starting at `dollar`, returning `(N, byte range of text in the original body, offset after '}')`.
fn parse_placeholder(bytes: &[u8], dollar: usize) -> Option<(usize, Range<usize>, usize)> {
    let digits_start = dollar + 2;
    let mut cursor = digits_start;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == digits_start || cursor >= bytes.len() || bytes[cursor] != b':' {
        return None;
    }
    let digits = std::str::from_utf8(&bytes[digits_start..cursor]).ok()?;
    let tabstop = digits.parse::<usize>().ok()?;

    let text_start = cursor + 1;
    let rel_close = bytes[text_start..].iter().position(|&b| b == b'}')?;
    let text_end = text_start + rel_close;
    Some((tabstop, text_start..text_end, text_end + 1))
}

fn select_initial_range(
    placeholders: &[(usize, Range<usize>)],
    final_caret: Option<usize>,
    end_len: usize,
) -> Range<usize> {
    if let Some((_, range)) = placeholders
        .iter()
        .filter(|(index, _)| *index > 0)
        .min_by_key(|(index, _)| *index)
    {
        return range.clone();
    }
    if let Some((_, range)) = placeholders.iter().find(|(index, _)| *index == 0) {
        return range.clone();
    }
    if let Some(caret) = final_caret {
        return caret..caret;
    }
    end_len..end_len
}
