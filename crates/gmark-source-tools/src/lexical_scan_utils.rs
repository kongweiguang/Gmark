// @author kongweiguang

//! Small UTF-8, numeric, and cancellation helpers for lexical highlighting.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::lexical_state::is_identifier_continue;

pub(crate) fn identifier_end(line: &str, start: usize, limit: usize) -> usize {
    let mut end = start;
    while end < limit {
        let Some(character) = line.get(end..limit).and_then(|tail| tail.chars().next()) else {
            break;
        };
        if !is_identifier_continue(character) {
            break;
        }
        end += character.len_utf8();
    }
    end
}

pub(crate) fn number_end(bytes: &[u8], start: usize, limit: usize) -> usize {
    let mut index = start;
    if bytes.get(index) == Some(&b'0')
        && matches!(
            bytes.get(index + 1),
            Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
        )
    {
        index += 2;
        while bytes
            .get(index)
            .is_some_and(|byte| byte.is_ascii_hexdigit() || matches!(*byte, b'_'))
            && index < limit
        {
            index += 1;
        }
        return index.min(limit);
    }
    while index < limit && bytes[index].is_ascii_digit() || index < limit && bytes[index] == b'_' {
        index += 1;
    }
    if index + 1 < limit && bytes[index] == b'.' && bytes[index + 1] != b'.' {
        index += 1;
        while index < limit && (bytes[index].is_ascii_digit() || bytes[index] == b'_') {
            index += 1;
        }
    }
    if index < limit && matches!(bytes[index], b'e' | b'E') {
        index += 1;
        if index < limit && matches!(bytes[index], b'+' | b'-') {
            index += 1;
        }
        while index < limit && (bytes[index].is_ascii_digit() || bytes[index] == b'_') {
            index += 1;
        }
    }
    while index < limit && bytes[index].is_ascii_alphabetic() {
        index += 1;
    }
    index
}

pub(crate) fn next_non_space(line: &str, mut index: usize, limit: usize) -> Option<u8> {
    while index < limit {
        let byte = line.as_bytes()[index];
        if !byte.is_ascii_whitespace() {
            return Some(byte);
        }
        index += 1;
    }
    None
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

pub(crate) fn utf8_step(line: &str, index: usize, limit: usize) -> usize {
    line.get(index..limit)
        .and_then(|tail| tail.chars().next())
        .map_or(1, char::len_utf8)
}

pub(crate) fn is_pascal_type(word: &str) -> bool {
    let mut characters = word.chars();
    characters.next().is_some_and(|first| first.is_uppercase())
        && characters.any(|character| character.is_lowercase())
}

pub(crate) fn is_cancelled(cancellation: Option<&AtomicUsize>) -> bool {
    cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0)
}
