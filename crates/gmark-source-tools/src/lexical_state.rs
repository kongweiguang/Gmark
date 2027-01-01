// @author kongweiguang

//! Small, allocation-bounded lexical primitives shared by source tools.
//! The scanner is intentionally not a parser: it only protects comments and strings.

use std::ops::Range;

use crate::SourceLanguage;
use crate::lexical_delimiters::{
    block_comment_open, hash_suffix, is_escaped, line_comment_length, lua_close_length,
    lua_open_length, rust_raw_open, should_start_single_quote, starts_with, supports_template,
    supports_triple_quotes,
};
use crate::lexical_scan_utils::utf8_step as bounded_utf8_step;

/// Lexical state at the beginning of a line. Line comments never occupy this state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LexicalLineState {
    #[default]
    Normal,
    BlockComment,
    HaskellBlockComment,
    HtmlComment,
    /// JavaScript/TypeScript backtick template literal.
    DoubleQuoteTemplate,
    TripleDoubleQuote,
    TripleSingleQuote,
    RawString {
        hashes: u8,
    },
    LuaLongString {
        eqs: u8,
    },
    LuaLongComment {
        eqs: u8,
    },
    SingleQuote,
    DoubleQuote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LexicalPieceKind {
    Code,
    Comment,
    String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LexicalPiece {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) kind: LexicalPieceKind,
}

/// Scans one line and returns disjoint byte pieces plus the state entering the next line.
/// Delimiters belong to the protected piece, which makes span projection unambiguous.
pub(crate) fn scan_line_pieces(
    language: SourceLanguage,
    initial: LexicalLineState,
    line: &str,
) -> (Vec<LexicalPiece>, LexicalLineState) {
    let bytes = line.as_bytes();
    let mut index = 0;
    let mut state = initial;
    let mut pieces = Vec::new();
    let mut segment_start = 0;
    let mut segment_kind = piece_kind_for_state(state);

    while index < bytes.len() {
        if state != LexicalLineState::Normal {
            match state {
                LexicalLineState::BlockComment => {
                    if starts_with(bytes, index, b"*/") {
                        index += 2;
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::HaskellBlockComment => {
                    if starts_with(bytes, index, b"-}") {
                        index += 2;
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::HtmlComment => {
                    if starts_with(bytes, index, b"-->") {
                        index += 3;
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::TripleDoubleQuote | LexicalLineState::TripleSingleQuote => {
                    let delimiter = if state == LexicalLineState::TripleDoubleQuote {
                        b"\"\"\"".as_slice()
                    } else {
                        b"'''".as_slice()
                    };
                    if starts_with(bytes, index, delimiter) && !is_escaped(bytes, index) {
                        index += 3;
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else if bytes[index] == b'\\' {
                        index = (index + 2).min(bytes.len());
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::RawString { hashes } => {
                    if bytes[index] == b'"' && hash_suffix(bytes, index + 1, hashes) {
                        index += 1 + usize::from(hashes);
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::LuaLongString { eqs }
                | LexicalLineState::LuaLongComment { eqs } => {
                    if let Some(length) = lua_close_length(bytes, index, eqs) {
                        index += length;
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::DoubleQuoteTemplate => {
                    if bytes[index] == b'`' && !is_escaped(bytes, index) {
                        index += 1;
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else if bytes[index] == b'\\' {
                        index = (index + 2).min(bytes.len());
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::SingleQuote | LexicalLineState::DoubleQuote => {
                    let quote = if state == LexicalLineState::SingleQuote {
                        b'\''
                    } else {
                        b'"'
                    };
                    if bytes[index] == quote && !is_escaped(bytes, index) {
                        index += 1;
                        state = LexicalLineState::Normal;
                        transition(
                            &mut pieces,
                            &mut segment_start,
                            &mut segment_kind,
                            index,
                            LexicalPieceKind::Code,
                        );
                    } else if bytes[index] == b'\\' {
                        index = (index + 2).min(bytes.len());
                    } else {
                        index += utf8_step(line, index);
                    }
                }
                LexicalLineState::Normal => {
                    index += utf8_step(line, index);
                }
            }
            continue;
        }

        if line_comment_length(language, line, index).is_some() {
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                LexicalPieceKind::Comment,
            );
            // The rest of this line is comment, including any apparent delimiters.
            break;
        }

        if language == SourceLanguage::Lua
            && starts_with(bytes, index, b"--")
            && let Some((length, eqs)) = lua_open_length(bytes, index + 2)
        {
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                LexicalPieceKind::Comment,
            );
            index += 2 + length;
            state = LexicalLineState::LuaLongComment { eqs };
            continue;
        }

        if let Some((length, next_state, kind)) = block_comment_open(language, bytes, index) {
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                kind,
            );
            index += length;
            state = next_state;
            continue;
        }

        if language == SourceLanguage::Rust
            && let Some((length, hashes)) = rust_raw_open(bytes, index)
        {
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                LexicalPieceKind::String,
            );
            index += length;
            state = LexicalLineState::RawString { hashes };
            continue;
        }

        if language == SourceLanguage::Lua
            && let Some((length, eqs)) = lua_open_length(bytes, index)
        {
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                LexicalPieceKind::String,
            );
            index += length;
            state = LexicalLineState::LuaLongString { eqs };
            continue;
        }

        if supports_triple_quotes(language) && starts_with(bytes, index, b"\"\"\"") {
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                LexicalPieceKind::String,
            );
            index += 3;
            state = LexicalLineState::TripleDoubleQuote;
            continue;
        }
        if language == SourceLanguage::Python && starts_with(bytes, index, b"'''") {
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                LexicalPieceKind::String,
            );
            index += 3;
            state = LexicalLineState::TripleSingleQuote;
            continue;
        }

        if matches!(bytes[index], b'\'' | b'"' | b'`')
            && (bytes[index] != b'\'' || should_start_single_quote(language, line, index))
        {
            let quote = bytes[index];
            let next_state = match quote {
                b'`' => LexicalLineState::DoubleQuoteTemplate,
                b'\'' => LexicalLineState::SingleQuote,
                _ => LexicalLineState::DoubleQuote,
            };
            transition(
                &mut pieces,
                &mut segment_start,
                &mut segment_kind,
                index,
                LexicalPieceKind::String,
            );
            index += 1;
            state = next_state;
            continue;
        }
        index += utf8_step(line, index);
    }

    // Ordinary quoted strings are line-local unless the language gave them a distinct state.
    if matches!(
        state,
        LexicalLineState::SingleQuote | LexicalLineState::DoubleQuote
    ) || (state == LexicalLineState::DoubleQuoteTemplate && !supports_template(language))
    {
        state = LexicalLineState::Normal;
    }
    push_piece(&mut pieces, segment_start, bytes.len(), segment_kind);
    (pieces, state)
}

/// Returns a same-length mask where `true` means executable/code text, not comment/string text.
pub(crate) fn code_mask_for_line(
    language: SourceLanguage,
    initial: LexicalLineState,
    line: &str,
) -> (Vec<bool>, LexicalLineState) {
    let (pieces, next) = scan_line_pieces(language, initial, line);
    let mut mask = vec![false; line.len()];
    for piece in pieces {
        if piece.kind == LexicalPieceKind::Code {
            for slot in mask.get_mut(piece.start..piece.end).into_iter().flatten() {
                *slot = true;
            }
        }
    }
    (mask, next)
}

/// Replaces protected bytes with spaces while preserving all UTF-8 byte offsets.
pub(crate) fn masked_line(
    language: SourceLanguage,
    initial: LexicalLineState,
    line: &str,
) -> (String, LexicalLineState) {
    let (mask, next) = code_mask_for_line(language, initial, line);
    let mut bytes = line.as_bytes().to_vec();
    for (byte, is_code) in bytes.iter_mut().zip(mask) {
        if !is_code {
            *byte = b' ';
        }
    }
    // Protected UTF-8 bytes were replaced independently; the resulting buffer is ASCII there.
    (String::from_utf8_lossy(&bytes).into_owned(), next)
}

/// Finds an identifier at an insertion offset, accepting either side of its boundaries.
pub(crate) fn identifier_range_at(text: &str, caret: usize) -> Option<Range<usize>> {
    if caret > text.len() || !text.is_char_boundary(caret) || text.is_empty() {
        return None;
    }
    let current = if caret < text.len() {
        text.get(caret..)?.chars().next()
    } else {
        None
    };
    if current.is_some_and(|character| character.is_whitespace()) {
        return None;
    }

    let (start, end) = if current.is_some_and(is_identifier_continue) {
        (caret, caret + current?.len_utf8())
    } else {
        let (previous_start, previous) = previous_char(text, caret)?;
        if !is_identifier_continue(previous) {
            return None;
        }
        (previous_start, caret)
    };
    let mut start = start;
    let mut end = end;
    while start > 0 {
        let Some((previous_start, previous)) = previous_char(text, start) else {
            break;
        };
        if !is_identifier_continue(previous) {
            break;
        }
        start = previous_start;
    }
    while end < text.len() {
        let Some(character) = text.get(end..)?.chars().next() else {
            break;
        };
        if !is_identifier_continue(character) {
            break;
        }
        end += character.len_utf8();
    }
    let first = text.get(start..)?.chars().next()?;
    if !is_identifier_start(first) {
        return None;
    }
    Some(start..end)
}

pub(crate) fn is_identifier_start(character: char) -> bool {
    character == '_'
        || character.is_alphabetic()
        || (!character.is_ascii() && character.is_alphanumeric())
}

pub(crate) fn is_identifier_continue(character: char) -> bool {
    is_identifier_start(character)
        || character.is_numeric()
        || matches!(character, '\u{200c}' | '\u{200d}')
}

fn previous_char(text: &str, offset: usize) -> Option<(usize, char)> {
    if offset == 0 || offset > text.len() || !text.is_char_boundary(offset) {
        return None;
    }
    let start = text.get(..offset)?.char_indices().next_back()?.0;
    Some((start, text.get(start..offset)?.chars().next()?))
}

fn utf8_step(text: &str, index: usize) -> usize {
    bounded_utf8_step(text, index, text.len())
}

fn transition(
    pieces: &mut Vec<LexicalPiece>,
    segment_start: &mut usize,
    segment_kind: &mut LexicalPieceKind,
    at: usize,
    new_kind: LexicalPieceKind,
) {
    if *segment_start < at {
        push_piece(pieces, *segment_start, at, *segment_kind);
    }
    *segment_start = at;
    *segment_kind = new_kind;
}

fn push_piece(pieces: &mut Vec<LexicalPiece>, start: usize, end: usize, kind: LexicalPieceKind) {
    if start >= end {
        return;
    }
    if let Some(last) = pieces.last_mut()
        && last.kind == kind
        && last.end == start
    {
        last.end = end;
        return;
    }
    pieces.push(LexicalPiece { start, end, kind });
}

fn piece_kind_for_state(state: LexicalLineState) -> LexicalPieceKind {
    match state {
        LexicalLineState::Normal => LexicalPieceKind::Code,
        LexicalLineState::BlockComment
        | LexicalLineState::HaskellBlockComment
        | LexicalLineState::HtmlComment
        | LexicalLineState::LuaLongComment { .. } => LexicalPieceKind::Comment,
        _ => LexicalPieceKind::String,
    }
}
