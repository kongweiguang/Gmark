// @author kongweiguang

//! Fence-aware Markdown preprocessing for display math, inline math, `[TOC]`, scaled images,
//! and standalone resource cards prior to `pulldown-cmark` AST emission.

use std::collections::HashMap;

use crate::markdown::{PreRenderedAssetProvider, ResourceCardInfo};
use crate::{TypstCancellation, TypstError, TypstResult};

/// Placeholder prefix embedded as an HTML comment token so `pulldown-cmark` passes it verbatim.
pub(crate) const PLACEHOLDER_PREFIX: &str = "<!--GMARK_TYPST_TOKEN:";
pub(crate) const PLACEHOLDER_SUFFIX: &str = "-->";

#[derive(Clone, Debug)]
pub(crate) enum PreprocessedToken {
    Toc,
    DisplayMath {
        latex: String,
    },
    InlineMath {
        latex: String,
    },
    InlineSuperscript {
        text: String,
    },
    InlineSubscript {
        text: String,
    },
    ScaledImage {
        alt: String,
        destination: String,
        width_percent: u8,
    },
    ResourceCard(ResourceCardInfo),
}

pub(crate) struct PreprocessedMarkdown {
    pub(crate) markdown: String,
    pub(crate) tokens: Vec<PreprocessedToken>,
}

/// Runs fence-aware line preprocessing so display/inline math, `[TOC]`, scaled images,
/// and resource cards survive `pulldown-cmark` parsing cleanly with zero double-parsing.
pub(crate) fn preprocess_markdown(
    markdown: &str,
    assets: &dyn PreRenderedAssetProvider,
    cancelled: &dyn TypstCancellation,
) -> TypstResult<PreprocessedMarkdown> {
    let normalized = markdown.replace("\r\n", "\n");
    let body = strip_yaml_frontmatter(&normalized);
    let definitions = collect_image_definitions(body);
    let lines = body.split('\n').collect::<Vec<_>>();
    let mut output = Vec::with_capacity(lines.len());
    let mut tokens = Vec::new();
    let mut active_fence: Option<(char, usize)> = None;
    let mut index = 0;

    while index < lines.len() {
        if cancelled.is_cancelled() {
            return Err(TypstError::Cancelled);
        }
        let line = lines[index];
        if let Some((marker, length)) = active_fence {
            output.push(line.to_owned());
            if is_closing_fence(line, marker, length) {
                active_fence = None;
            }
            index += 1;
            continue;
        }
        if let Some(fence) = opening_fence(line) {
            active_fence = Some(fence);
            output.push(line.to_owned());
            index += 1;
            continue;
        }

        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("[toc]") {
            let id = push_token(&mut tokens, PreprocessedToken::Toc);
            output.push(placeholder_tag(id));
            index += 1;
            continue;
        }

        if is_display_math_start(line) {
            let end = collect_display_math_region(&lines, index);
            let raw = lines[index..end].join("\n");
            if let Some(latex) = parse_display_math_source(&raw) {
                let id = push_token(&mut tokens, PreprocessedToken::DisplayMath { latex });
                output.push(placeholder_tag(id));
                index = end;
                continue;
            }
        }

        if let Some((alt, destination, width_percent)) = parse_scaled_image(trimmed, &definitions) {
            let id = push_token(
                &mut tokens,
                PreprocessedToken::ScaledImage {
                    alt,
                    destination,
                    width_percent,
                },
            );
            output.push(placeholder_tag(id));
            index += 1;
            continue;
        }

        if !trimmed.is_empty()
            && let Some(card) = assets.resolve_resource_card(line)
        {
            let id = push_token(&mut tokens, PreprocessedToken::ResourceCard(card));
            output.push(placeholder_tag(id));
            index += 1;
            continue;
        }

        output.push(rewrite_inline_tokens(line, &mut tokens));
        index += 1;
    }

    Ok(PreprocessedMarkdown {
        markdown: output.join("\n"),
        tokens,
    })
}

pub(crate) fn parse_placeholder_id(html: &str) -> Option<usize> {
    let trimmed = html.trim();
    let rest = trimmed.strip_prefix(PLACEHOLDER_PREFIX)?;
    let num = rest.strip_suffix(PLACEHOLDER_SUFFIX)?;
    num.parse::<usize>().ok()
}

fn push_token(tokens: &mut Vec<PreprocessedToken>, token: PreprocessedToken) -> usize {
    let id = tokens.len();
    tokens.push(token);
    id
}

fn placeholder_tag(id: usize) -> String {
    format!("{PLACEHOLDER_PREFIX}{id}{PLACEHOLDER_SUFFIX}")
}

fn opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = strip_indent(line)?;
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let length = trimmed.chars().take_while(|ch| *ch == marker).count();
    let rest = &trimmed[marker.len_utf8() * length..];
    (length >= 3 && !(marker == '`' && rest.contains('`'))).then_some((marker, length))
}

fn is_closing_fence(line: &str, marker: char, min_length: usize) -> bool {
    let Some(trimmed) = strip_indent(line).map(str::trim_end) else {
        return false;
    };
    let length = trimmed.chars().take_while(|ch| *ch == marker).count();
    length >= min_length && trimmed[marker.len_utf8() * length..].trim().is_empty()
}

fn strip_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

fn is_display_math_start(line: &str) -> bool {
    strip_indent(line).is_some_and(|rest| rest.starts_with("$$"))
}

fn collect_display_math_region(lines: &[&str], start: usize) -> usize {
    let opener = lines[start].trim_start().trim_end();
    if opener != "$$" && opener[2..].contains("$$") {
        return start + 1;
    }
    let mut index = start + 1;
    while index < lines.len() {
        if lines[index].trim() == "$$" {
            return index + 1;
        }
        if lines[index].trim().is_empty() {
            return index;
        }
        index += 1;
    }
    lines.len()
}

fn parse_display_math_source(raw: &str) -> Option<String> {
    let raw = raw.trim_matches('\n');
    let lines = raw.split('\n').collect::<Vec<_>>();
    if lines.len() == 1 {
        let line = strip_indent(lines[0])?.trim_end();
        let source = line.strip_prefix("$$")?;
        return source
            .find("$$")
            .map(|close| source[..close].trim().to_owned())
            .filter(|body| !body.is_empty());
    }
    (lines.len() >= 2
        && strip_indent(lines[0])?.trim_end() == "$$"
        && lines.last()?.trim() == "$$")
        .then(|| lines[1..lines.len() - 1].join("\n"))
        .filter(|body| !body.trim().is_empty())
}

fn rewrite_inline_tokens(line: &str, tokens: &mut Vec<PreprocessedToken>) -> String {
    let mut out = String::with_capacity(line.len());
    let mut index = 0;
    while index < line.len() {
        if line[index..].starts_with('`') {
            let length = line[index..].bytes().take_while(|b| *b == b'`').count();
            if let Some(close) = find_backtick_run(line, index + length, length) {
                out.push_str(&line[index..close + length]);
                index = close + length;
                continue;
            }
        }
        if let Some((end, latex)) =
            locate_inline_dollar_math(line, index).or_else(|| locate_inline_paren_math(line, index))
        {
            let id = push_token(tokens, PreprocessedToken::InlineMath { latex });
            out.push_str(&placeholder_tag(id));
            index = end;
            continue;
        }
        if let Some((end, text, is_sup)) = locate_inline_script(line, index) {
            let token = if is_sup {
                PreprocessedToken::InlineSuperscript { text }
            } else {
                PreprocessedToken::InlineSubscript { text }
            };
            let id = push_token(tokens, token);
            out.push_str(&placeholder_tag(id));
            index = end;
            continue;
        }
        let Some(ch) = line[index..].chars().next() else {
            break;
        };
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn find_backtick_run(line: &str, mut index: usize, length: usize) -> Option<usize> {
    while index < line.len() {
        if line[index..].bytes().take_while(|b| *b == b'`').count() == length {
            return Some(index);
        }
        index += line[index..].chars().next()?.len_utf8();
    }
    None
}

fn locate_inline_dollar_math(line: &str, index: usize) -> Option<(usize, String)> {
    if !line[index..].starts_with('$') || line[index..].starts_with("$$") || is_escaped(line, index)
    {
        return None;
    }
    let mut cursor = index + 1;
    while cursor < line.len() {
        if line[cursor..].starts_with('$')
            && !line[cursor..].starts_with("$$")
            && !is_escaped(line, cursor)
        {
            let body = &line[index + 1..cursor];
            return (valid_math_body(body) && !looks_like_currency(line, index, cursor, body))
                .then(|| (cursor + 1, body.to_owned()));
        }
        cursor += line[cursor..].chars().next()?.len_utf8();
    }
    None
}

fn locate_inline_paren_math(line: &str, index: usize) -> Option<(usize, String)> {
    if !line[index..].starts_with("\\(") || is_escaped(line, index) {
        return None;
    }
    let mut cursor = index + 2;
    while cursor + 1 < line.len() {
        if line[cursor..].starts_with("\\)") {
            let body = &line[index + 2..cursor];
            return valid_math_body(body).then(|| (cursor + 2, body.to_owned()));
        }
        cursor += line[cursor..].chars().next()?.len_utf8();
    }
    None
}

fn locate_inline_script(line: &str, index: usize) -> Option<(usize, String, bool)> {
    if is_escaped(line, index) {
        return None;
    }
    if line[index..].starts_with('^') {
        locate_script_close(line, index, '^').map(|(end, body)| (end, body, true))
    } else if is_single_tilde(line, index) {
        locate_script_close(line, index, '~').map(|(end, body)| (end, body, false))
    } else {
        None
    }
}

fn locate_script_close(line: &str, index: usize, marker: char) -> Option<(usize, String)> {
    if !line
        .get(..index)?
        .chars()
        .next_back()?
        .is_ascii_alphanumeric()
    {
        return None;
    }
    let start = index + marker.len_utf8();
    if !line[start..].chars().next()?.is_ascii_alphanumeric() {
        return None;
    }
    let mut cursor = start;
    while cursor < line.len() {
        if line[cursor..].starts_with(marker)
            && !is_escaped(line, cursor)
            && (marker != '~' || is_single_tilde(line, cursor))
        {
            let body = &line[start..cursor];
            return body
                .chars()
                .all(char::is_alphanumeric)
                .then(|| (cursor + marker.len_utf8(), body.to_owned()));
        }
        cursor += line[cursor..].chars().next()?.len_utf8();
    }
    None
}

fn valid_math_body(body: &str) -> bool {
    !body.is_empty() && !body.contains(['\n', '\r']) && body.trim() == body
}

fn looks_like_currency(line: &str, open: usize, close: usize, body: &str) -> bool {
    (open > 0 && line.as_bytes()[open - 1].is_ascii_digit())
        || (close + 1 < line.len() && line.as_bytes()[close + 1].is_ascii_digit())
        || (body
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | ',' | '_'))
            && body.chars().any(|ch| ch.is_ascii_digit())
            && body.len() > 1)
}

fn is_single_tilde(line: &str, index: usize) -> bool {
    line[index..].starts_with('~')
        && line.get(..index).and_then(|v| v.chars().next_back()) != Some('~')
        && !line[index + 1..].starts_with('~')
}

fn is_escaped(line: &str, index: usize) -> bool {
    let mut count = 0;
    let mut cursor = index;
    while cursor > 0 && line.as_bytes()[cursor - 1] == b'\\' {
        count += 1;
        cursor -= 1;
    }
    count % 2 == 1
}

fn collect_image_definitions(markdown: &str) -> HashMap<String, String> {
    markdown
        .lines()
        .filter_map(|line| {
            let remainder = line.trim().strip_prefix('[')?;
            let close = remainder.find("]:")?;
            let label = normalize_label(&remainder[..close]);
            let dest = extract_destination(remainder[close + 2..].trim())?;
            Some((label, dest))
        })
        .collect()
}

fn parse_scaled_image(
    line: &str,
    definitions: &HashMap<String, String>,
) -> Option<(String, String, u8)> {
    let attr_start = line.rfind("{width=")?;
    let width = line[attr_start + 7..].strip_suffix("%}")?.parse::<u8>().ok()?;
    if !(10..=100).contains(&width) {
        return None;
    }
    let image = line[..attr_start].trim_end();
    if !image.starts_with("![") {
        return None;
    }
    let alt_end = image[2..].find(']')? + 2;
    let alt = image[2..alt_end].replace("\\]", "]");
    let tail = &image[alt_end + 1..];
    let destination = if tail.starts_with('(') && tail.ends_with(')') {
        extract_destination(&tail[1..tail.len() - 1])?
    } else if tail.starts_with('[') && tail.ends_with(']') {
        let label = tail[1..tail.len() - 1].trim();
        let key = normalize_label(if label.is_empty() { &alt } else { label });
        definitions.get(&key)?.clone()
    } else {
        return None;
    };
    Some((alt, destination, width))
}

fn extract_destination(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let dest = if let Some(rest) = trimmed.strip_prefix('<') {
        let close = rest.find('>')?;
        &rest[..close]
    } else {
        let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        &trimmed[..end]
    };
    (!dest.is_empty()).then(|| dest.to_owned())
}

fn normalize_label(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Strips a valid leading YAML frontmatter block (`---` ... `---` or `...`, optional UTF-8 BOM)
/// before line preprocessing so metadata lines (including `$...$`, `[TOC]`, or tag lists)
/// never leak into Typst output.
fn strip_yaml_frontmatter(markdown: &str) -> &str {
    let raw_lines: Vec<&str> = markdown.split_inclusive('\n').collect();
    let Some(first) = raw_lines.first() else {
        return markdown;
    };
    let opening = first
        .strip_prefix('\u{feff}')
        .unwrap_or(first)
        .trim_end_matches(['\r', '\n']);
    if opening.trim_end() != "---" {
        return markdown;
    }
    let Some(end_line) = raw_lines
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(idx, line)| {
            let trimmed = line.trim_end_matches(['\r', '\n']).trim_end();
            matches!(trimmed, "---" | "...").then_some(idx + 1)
        })
    else {
        return markdown;
    };
    let byte_offset: usize = raw_lines[..end_line].iter().map(|line| line.len()).sum();
    &markdown[byte_offset..]
}
