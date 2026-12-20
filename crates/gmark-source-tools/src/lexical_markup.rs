// @author kongweiguang

//! Line-level markup scanning that preserves tag state across quoted values.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::SourceLanguage;
use crate::highlight::{HighlightSpan, TokenClass};
use crate::lexical_fallback::{highlight_code_segment, push_line_span};
use crate::lexical_state::{LexicalPiece, LexicalPieceKind};

/// Emits markup tags, attributes, and protected values in one line-level pass.
/// Unlike piece-local parsing, `parsing_value` survives quoted strings, so every attribute is
/// visited exactly once and no span is emitted twice.
pub(crate) fn emit_markup_pieces(
    language: SourceLanguage,
    line: &str,
    base: usize,
    pieces: &[LexicalPiece],
    spans: &mut Vec<HighlightSpan>,
    cancellation: Option<&AtomicUsize>,
) -> Option<()> {
    let mut classes = vec![None; line.len()];
    for piece in pieces {
        let class = match piece.kind {
            LexicalPieceKind::Code => None,
            LexicalPieceKind::Comment => Some(TokenClass::Comment),
            LexicalPieceKind::String => Some(TokenClass::String),
        };
        if let Some(class) = class
            && let Some(slots) = classes.get_mut(piece.start..piece.end)
        {
            for slot in slots {
                *slot = Some(class);
            }
        }
    }

    let bytes = line.as_bytes();
    let mut index = 0usize;
    while index < line.len() {
        if is_cancelled(cancellation) {
            return None;
        }
        if let Some(class) = classes[index] {
            let start = index;
            index += 1;
            while index < line.len() && classes[index] == Some(class) {
                index += 1;
            }
            push_line_span(spans, line, base, start, index, class);
            continue;
        }
        if bytes[index] == b'<' {
            match emit_tag(language, line, base, index, &classes, spans, cancellation) {
                Ok(Some(next)) => {
                    index = next;
                    continue;
                }
                Ok(None) => {}
                Err(()) => return None,
            }
        }
        let start = index;
        index += utf8_step(line, index);
        while index < line.len() && classes[index].is_none() && bytes[index] != b'<' {
            index += utf8_step(line, index);
        }
        highlight_code_segment(language, line, base, start, index, spans, cancellation)?;
    }
    Some(())
}

/// Scans one complete tag. `Err(())` is reserved for cancellation; `Ok(None)` means `<` was
/// ordinary operator text rather than a tag opener.
fn emit_tag(
    _language: SourceLanguage,
    line: &str,
    base: usize,
    start: usize,
    classes: &[Option<TokenClass>],
    spans: &mut Vec<HighlightSpan>,
    cancellation: Option<&AtomicUsize>,
) -> Result<Option<usize>, ()> {
    let bytes = line.as_bytes();
    let mut cursor = start + 1;
    if bytes.get(cursor) == Some(&b'/') {
        cursor += 1;
    }
    let name_start = cursor;
    if !bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_alphabetic() || matches!(*byte, b'_' | b':'))
    {
        return Ok(None);
    }
    while cursor < line.len() && classes[cursor].is_none() && is_tag_name_byte(bytes[cursor]) {
        cursor += 1;
    }
    push_line_span(spans, line, base, name_start, cursor, TokenClass::Keyword);

    let mut parsing_value = false;
    while cursor < line.len() {
        if is_cancelled(cancellation) {
            return Err(());
        }
        if let Some(class) = classes[cursor] {
            let value_start = cursor;
            cursor += 1;
            while cursor < line.len() && classes[cursor] == Some(class) {
                cursor += 1;
            }
            push_line_span(spans, line, base, value_start, cursor, class);
            parsing_value = false;
            continue;
        }
        match bytes[cursor] {
            b'>' => {
                cursor += 1;
                return Ok(Some(cursor));
            }
            b'=' => {
                parsing_value = true;
                cursor += 1;
            }
            b'/' => cursor += 1,
            byte if byte.is_ascii_whitespace() => {
                parsing_value = false;
                cursor += 1;
            }
            _ if parsing_value => cursor += utf8_step(line, cursor),
            _ => {
                let attribute_start = cursor;
                while cursor < line.len()
                    && classes[cursor].is_none()
                    && is_attribute_byte(bytes[cursor])
                {
                    cursor += 1;
                }
                if attribute_start == cursor {
                    cursor += utf8_step(line, cursor);
                } else {
                    push_line_span(
                        spans,
                        line,
                        base,
                        attribute_start,
                        cursor,
                        TokenClass::Property,
                    );
                }
            }
        }
    }
    Ok(Some(cursor))
}

fn is_tag_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.')
}

fn is_attribute_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.' | b'@')
}

fn utf8_step(line: &str, index: usize) -> usize {
    line.get(index..)
        .and_then(|tail| tail.chars().next())
        .map_or(1, char::len_utf8)
}

fn is_cancelled(cancellation: Option<&AtomicUsize>) -> bool {
    cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0)
}
