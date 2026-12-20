// @author kongweiguang

//! UTF-8-safe declaration text helpers for structural outlines.

use std::ops::Range;

use crate::lexical_state::{is_identifier_continue, is_identifier_start};

pub(crate) fn find_word(text: &str, word: &str) -> Option<usize> {
    text.match_indices(word)
        .map(|(index, _)| index)
        .find(|index| {
            let before = text[..*index].chars().next_back();
            let after = text[*index + word.len()..].chars().next();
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

pub(crate) fn previous_identifier(text: &str, before: usize) -> Option<(usize, usize)> {
    let prefix = text.get(..before)?;
    let end = prefix.trim_end().len();
    let mut start = end;
    while start > 0 {
        let (previous_start, character) = prefix[..start].char_indices().next_back()?;
        if !is_identifier_continue(character) {
            break;
        }
        start = previous_start;
    }
    if start == end
        || !prefix
            .get(start..end)?
            .chars()
            .next()
            .is_some_and(is_identifier_start)
    {
        return None;
    }
    Some((start, end))
}

pub(crate) fn indentation(line: &str) -> usize {
    line.chars()
        .take_while(|character| matches!(character, ' ' | '\t'))
        .map(|character| if character == '\t' { 4 } else { 1 })
        .sum()
}

pub(crate) fn trim_range(text: &str) -> Range<usize> {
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

pub(crate) fn is_single_identifier(text: &str) -> bool {
    let mut characters = text.chars();
    characters.next().is_some_and(is_identifier_start) && characters.all(is_identifier_continue)
}

pub(crate) fn source_lines(source: &str) -> Vec<&str> {
    source.lines().collect()
}

/// Normalizes one declaration name without retaining generic or delimiter clutter.
pub(crate) fn normalize_name(text: &str) -> String {
    let text = text.trim();
    let text = if text.starts_with("r#") || text.starts_with("r\"") {
        text.strip_prefix('r').unwrap_or(text)
    } else {
        text
    };
    let text = text.split('<').next().unwrap_or(text).trim();
    text.trim_matches(|character| matches!(character, '"' | '\'' | '`' | '*' | '&' | '(' | ')'))
        .trim()
        .to_owned()
}

/// Collapses whitespace in one Rust impl component while retaining readable qualified names.
fn normalize_impl_part(text: &str) -> String {
    normalize_name(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Formats trait and inherent Rust impls distinctly for outlines and their child containers.
pub(crate) fn format_rust_impl_name(trait_name: Option<&str>, type_name: &str) -> Option<String> {
    let type_name = normalize_impl_part(type_name);
    if type_name.is_empty() {
        return None;
    }
    let trait_name = trait_name
        .map(normalize_impl_part)
        .filter(|name| !name.is_empty());
    Some(match trait_name {
        Some(trait_name) => format!("impl {trait_name} for {type_name}"),
        None => format!("impl {type_name}"),
    })
}

/// Parses a line-oriented Rust impl header when no tree-sitter grammar is available.
pub(crate) fn format_rust_impl_header(header: &str) -> Option<String> {
    let header = header.split(" where ").next().unwrap_or(header).trim();
    let (start, _) = name_after(header, 0)?;
    let header = header.get(start..)?;
    let normalized = header.split_whitespace().collect::<Vec<_>>().join(" ");
    let (trait_name, type_name) = match normalized.split_once(" for ") {
        Some((trait_name, type_name)) => (Some(trait_name), type_name),
        None => (None, normalized.as_str()),
    };
    format_rust_impl_name(trait_name, type_name)
}
