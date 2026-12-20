// @author kongweiguang

//! Deterministic, table-driven highlighting for languages without a Tree-sitter grammar.

use crate::lexical_scan_utils::{
    identifier_end, is_cancelled, is_pascal_type, next_non_space, number_end, trim_range, utf8_step,
};
use std::ops::Range;
use std::sync::atomic::AtomicUsize;

use crate::highlight::{HighlightSpan, TokenClass};
use crate::lexical_keywords::{is_constant, is_keyword, supports_pascal_types};
use crate::lexical_markup::emit_markup_pieces;
use crate::lexical_state::{
    LexicalLineState, LexicalPiece, LexicalPieceKind, is_identifier_start, scan_line_pieces,
};
use crate::{ByteRange, SourceLanguage};

/// Returns lexical spans, or an empty vector when cancellation was requested.
/// Use [`highlight_lexical_cancellable`] when the caller must distinguish cancellation.
pub fn highlight_lexical(
    language: SourceLanguage,
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Vec<HighlightSpan> {
    highlight_lexical_cancellable(language, source, cancellation).unwrap_or_default()
}

/// Cancellable form used by background highlighting; no partial spans escape on cancellation.
pub fn highlight_lexical_cancellable(
    language: SourceLanguage,
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<HighlightSpan>> {
    if is_cancelled(cancellation) {
        return None;
    }
    if !supports_lexical_fallback(language) {
        return Some(Vec::new());
    }

    let mut spans = Vec::new();
    let mut state = LexicalLineState::Normal;
    let mut base = 0usize;
    for raw_line in source.split_inclusive('\n') {
        if is_cancelled(cancellation) {
            return None;
        }
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (pieces, next_state) = scan_line_pieces(language, state, line);
        match language {
            SourceLanguage::Diff => highlight_diff_line(line, base, &mut spans),
            SourceLanguage::Ini => {
                if !highlight_ini_line(language, line, base, &pieces, &mut spans, cancellation)? {
                    emit_pieces(
                        language,
                        line,
                        base,
                        &pieces,
                        None,
                        &mut spans,
                        cancellation,
                    )?;
                }
            }
            _ => emit_pieces(
                language,
                line,
                base,
                &pieces,
                None,
                &mut spans,
                cancellation,
            )?,
        }
        state = next_state;
        base = base.saturating_add(raw_line.len());
    }
    Some(normalize_spans(source, spans))
}

/// Convenience synchronous entry point for pickers and small snippets.
pub fn highlight_lexical_source(language: SourceLanguage, source: &str) -> Vec<HighlightSpan> {
    highlight_lexical(language, source, None)
}

/// Languages with an intentional non-code display path do not use this fallback.
pub const fn supports_lexical_fallback(language: SourceLanguage) -> bool {
    !matches!(
        language,
        SourceLanguage::PlainText
            | SourceLanguage::Json
            | SourceLanguage::JsonLines
            | SourceLanguage::Mermaid
            | SourceLanguage::Typst
    )
}

fn emit_pieces(
    language: SourceLanguage,
    line: &str,
    base: usize,
    pieces: &[LexicalPiece],
    exclude: Option<Range<usize>>,
    spans: &mut Vec<HighlightSpan>,
    cancellation: Option<&AtomicUsize>,
) -> Option<()> {
    if exclude.is_none()
        && matches!(
            language,
            SourceLanguage::Html
                | SourceLanguage::Xml
                | SourceLanguage::Vue
                | SourceLanguage::Svelte
        )
    {
        return emit_markup_pieces(language, line, base, pieces, spans, cancellation);
    }
    for piece in pieces {
        if is_cancelled(cancellation) {
            return None;
        }
        match piece.kind {
            LexicalPieceKind::Comment => push_line_span(
                spans,
                line,
                base,
                piece.start,
                piece.end,
                TokenClass::Comment,
            ),
            LexicalPieceKind::String => push_line_span(
                spans,
                line,
                base,
                piece.start,
                piece.end,
                TokenClass::String,
            ),
            LexicalPieceKind::Code => {
                if let Some(excluded) = exclude.clone() {
                    if piece.start < excluded.start {
                        highlight_code_segment(
                            language,
                            line,
                            base,
                            piece.start,
                            piece.end.min(excluded.start),
                            spans,
                            cancellation,
                        )?;
                    }
                    if piece.end > excluded.end {
                        highlight_code_segment(
                            language,
                            line,
                            base,
                            piece.start.max(excluded.end),
                            piece.end,
                            spans,
                            cancellation,
                        )?;
                    }
                } else {
                    highlight_code_segment(
                        language,
                        line,
                        base,
                        piece.start,
                        piece.end,
                        spans,
                        cancellation,
                    )?;
                }
            }
        }
    }
    Some(())
}

pub(crate) fn highlight_code_segment(
    language: SourceLanguage,
    line: &str,
    base: usize,
    start: usize,
    end: usize,
    spans: &mut Vec<HighlightSpan>,
    cancellation: Option<&AtomicUsize>,
) -> Option<()> {
    if start >= end {
        return Some(());
    }
    let bytes = line.as_bytes();
    let mut index = start;
    let mut steps = 0usize;
    while index < end {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(512) && is_cancelled(cancellation) {
            return None;
        }
        let byte = bytes[index];
        if byte == b'@'
            && line
                .get(index + 1..end)
                .and_then(|tail| tail.chars().next())
                .is_some_and(is_identifier_start)
        {
            let name_start = index + 1;
            let name_end = identifier_end(line, name_start, end);
            push_line_span(spans, line, base, index, name_end, TokenClass::Type);
            index = name_end;
            continue;
        }
        if line
            .get(index..end)
            .and_then(|tail| tail.chars().next())
            .is_some_and(is_identifier_start)
        {
            let word_end = identifier_end(line, index, end);
            let word = line.get(index..word_end)?;
            let class = if is_keyword(language, word) {
                Some(TokenClass::Keyword)
            } else if is_constant(language, word) {
                Some(TokenClass::Constant)
            } else if is_pascal_type(word) && supports_pascal_types(language) {
                Some(TokenClass::Type)
            } else if next_non_space(line, word_end, end) == Some(b'(') {
                Some(TokenClass::Function)
            } else {
                None
            };
            if let Some(class) = class {
                push_line_span(spans, line, base, index, word_end, class);
            }
            index = word_end;
            continue;
        }
        if byte.is_ascii_digit()
            || (byte == b'.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
        {
            let number_end = number_end(bytes, index, end);
            push_line_span(spans, line, base, index, number_end, TokenClass::Number);
            index = number_end;
            continue;
        }
        if matches!(
            byte,
            b'+' | b'-'
                | b'*'
                | b'/'
                | b'='
                | b'!'
                | b'%'
                | b'&'
                | b'|'
                | b'^'
                | b'~'
                | b'<'
                | b'>'
        ) {
            push_line_span(spans, line, base, index, index + 1, TokenClass::Operator);
        } else if matches!(
            byte,
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b':' | b';' | b'.'
        ) {
            push_line_span(spans, line, base, index, index + 1, TokenClass::Punctuation);
        }
        index += utf8_step(line, index, end);
    }
    Some(())
}

fn highlight_diff_line(line: &str, base: usize, spans: &mut Vec<HighlightSpan>) {
    if line.is_empty() {
        return;
    }
    let class = if line.starts_with("diff --git")
        || line.starts_with("@@")
        || line.starts_with("+++")
        || line.starts_with("---")
    {
        TokenClass::Keyword
    } else if line.starts_with('+') || line.starts_with('-') {
        TokenClass::Operator
    } else {
        return;
    };
    push_line_span(spans, line, base, 0, line.len(), class);
}

fn highlight_ini_line(
    language: SourceLanguage,
    line: &str,
    base: usize,
    pieces: &[LexicalPiece],
    spans: &mut Vec<HighlightSpan>,
    cancellation: Option<&AtomicUsize>,
) -> Option<bool> {
    let trimmed = trim_range(line);
    if trimmed.is_empty() {
        return Some(false);
    }
    let text = &line[trimmed.clone()];
    if text.starts_with('[') && text.ends_with(']') {
        push_line_span(
            spans,
            line,
            base,
            trimmed.start,
            trimmed.end,
            TokenClass::Type,
        );
        return Some(true);
    }
    let Some(delimiter) = line.bytes().enumerate().find_map(|(index, byte)| {
        (matches!(byte, b'=' | b':')
            && pieces.iter().any(|piece| {
                piece.kind == LexicalPieceKind::Code && piece.start <= index && index < piece.end
            }))
        .then_some(index)
    }) else {
        return Some(false);
    };
    let key_range = trim_range(&line[..delimiter]);
    if key_range.is_empty() {
        return Some(false);
    }
    push_line_span(
        spans,
        line,
        base,
        key_range.start,
        key_range.end,
        TokenClass::Property,
    );
    // The key is already emitted; scan the remainder through the same protected-piece path.
    let excluded = key_range.start..key_range.end;
    emit_pieces(
        language,
        line,
        base,
        pieces,
        Some(excluded),
        spans,
        cancellation,
    )?;
    Some(true)
}

pub(crate) fn push_line_span(
    spans: &mut Vec<HighlightSpan>,
    line: &str,
    base: usize,
    start: usize,
    end: usize,
    class: TokenClass,
) {
    if start >= end || end > line.len() {
        return;
    }
    if ByteRange::from_source_offsets(line, start, end).is_err() {
        return;
    }
    let Ok(start) = u64::try_from(base.saturating_add(start)) else {
        return;
    };
    let Ok(end) = u64::try_from(base.saturating_add(end)) else {
        return;
    };
    let Ok(range) = ByteRange::new(start, end) else {
        return;
    };
    if let Some(last) = spans.last_mut()
        && last.class == class
        && last.range.end() == range.start()
    {
        last.range = ByteRange::new(last.range.start(), range.end()).unwrap_or(last.range);
        return;
    }
    spans.push(HighlightSpan { range, class });
}

fn normalize_spans(source: &str, mut spans: Vec<HighlightSpan>) -> Vec<HighlightSpan> {
    spans.sort_by_key(|span| (span.range.start(), span.range.end()));
    let mut output: Vec<HighlightSpan> = Vec::with_capacity(spans.len());
    let mut last_end = 0u64;
    for span in spans {
        let Ok(start) = usize::try_from(span.range.start()) else {
            continue;
        };
        let Ok(end) = usize::try_from(span.range.end()) else {
            continue;
        };
        if start >= end
            || end > source.len()
            || span.range.start() < last_end
            || !source.is_char_boundary(start)
            || !source.is_char_boundary(end)
        {
            continue;
        }
        last_end = span.range.end();
        output.push(span);
    }
    output
}
