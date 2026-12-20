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
