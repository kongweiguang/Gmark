// @author kongweiguang

//! Shared text and coordinate helpers for structural format outlines.

use crate::lexical_state::{is_identifier_continue, is_identifier_start};

pub(crate) fn markdown_heading(line: &str) -> Option<(u8, usize, String)> {
    let leading = line.len() - line.trim_start_matches(' ').len();
    if leading > 3 {
        return None;
    }
    let rest = &line[leading..];
    let level = rest.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&level)
        || !rest
            .as_bytes()
            .get(level)
            .is_none_or(|byte| byte.is_ascii_whitespace())
    {
        return None;
    }
    let content = rest[level..].trim();
    let content = content.trim_end_matches('#').trim_end();
    if content.is_empty() {
        return None;
    }
    let content_offset = line.find(content).unwrap_or(leading + level);
    Some((level as u8, content_offset, content.to_owned()))
}

pub(crate) fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let marker = *trimmed.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let count = trimmed.bytes().take_while(|byte| *byte == marker).count();
    (count >= 3).then_some((marker, count))
}

pub(crate) fn quoted_end(bytes: &[u8], start: usize) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

pub(crate) fn next_non_space(bytes: &[u8], mut index: usize) -> Option<u8> {
    while index < bytes.len() {
        if !bytes[index].is_ascii_whitespace() {
            return Some(bytes[index]);
        }
        index += 1;
    }
    None
}

pub(crate) fn line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(source.match_indices('\n').map(|(index, _)| index + 1));
    starts
}

pub(crate) fn line_column(starts: &[usize], offset: usize) -> (usize, usize) {
    let line = starts
        .partition_point(|start| *start <= offset)
        .saturating_sub(1);
    (
        line,
        offset.saturating_sub(starts.get(line).copied().unwrap_or(0)),
    )
}

pub(crate) fn source_lines(source: &str) -> Vec<&str> {
    source.lines().collect()
}

pub(crate) fn indentation(line: &str) -> usize {
    line.chars()
        .take_while(|character| matches!(character, ' ' | '\t'))
        .map(|character| if character == '\t' { 4 } else { 1 })
        .sum()
}

pub(crate) fn trim_range(text: &str) -> std::ops::Range<usize> {
    let start = text
        .char_indices()
        .find(|(_, character)| !character.is_whitespace())
        .map_or(text.len(), |(index, _)| index);
    let end = text
        .char_indices()
        .rev()
        .find(|(_, character)| !character.is_whitespace())
        .map_or(start, |(index, character)| index + character.len_utf8());
    start..end
}

pub(crate) fn finish_previous(
    symbols: &mut [crate::SourceSymbol],
    previous: Option<usize>,
    line_count: usize,
) {
    if let Some(index) = previous
        && let Some(symbol) = symbols.get_mut(index)
    {
        symbol.end_line = line_count.saturating_sub(1).max(symbol.line);
    }
}

pub(crate) fn find_ascii_word(text: &str, word: &str, insensitive: bool) -> Option<usize> {
    let haystack = if insensitive {
        text.to_ascii_lowercase()
    } else {
        text.to_owned()
    };
    let needle = if insensitive {
        word.to_ascii_lowercase()
    } else {
        word.to_owned()
    };
    haystack
        .match_indices(&needle)
        .map(|(index, _)| index)
        .find(|index| {
            let before = haystack[..*index].chars().next_back();
            let after = haystack[*index + needle.len()..].chars().next();
            !before.is_some_and(is_identifier_continue)
                && !after.is_some_and(is_identifier_continue)
        })
}

pub(crate) fn name_after(text: &str, mut index: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    while index < bytes.len() {
        if bytes[index].is_ascii_whitespace() || matches!(bytes[index], b'&' | b'*') {
            index += 1;
            continue;
        }
        if bytes[index] == b'<' {
            let mut depth = 1usize;
            index += 1;
            while index < bytes.len() && depth > 0 {
                match bytes[index] {
                    b'<' => depth += 1,
                    b'>' => depth -= 1,
                    _ => {}
                }
                index += 1;
            }
            continue;
        }
        break;
    }
    if index < bytes.len() && matches!(bytes[index], b'\'' | b'"' | b'`') {
        index += 1;
    }
    let start = index;
    while index < bytes.len() {
        let character = text.get(index..)?.chars().next()?;
        if !is_identifier_continue(character) {
            break;
        }
        index += character.len_utf8();
    }
    if start == index
        || !text
            .get(start..index)?
            .chars()
            .next()
            .is_some_and(is_identifier_start)
    {
        return None;
    }
    Some((start, index))
}

/// Returns the Setext heading level for an underline-only Markdown line.
pub(crate) fn setext_level(line: &str) -> Option<u8> {
    let trimmed = line.trim();
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '=' | '-') || !trimmed.chars().all(|character| character == marker) {
        return None;
    }
    Some(if marker == '=' { 1 } else { 2 })
}
