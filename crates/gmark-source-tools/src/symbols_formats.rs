// @author kongweiguang

//! Structural outline extractors for documents and configuration formats.

use std::sync::atomic::AtomicUsize;

use crate::SourceLanguage;
use crate::lexical_state::{LexicalLineState, masked_line};
use crate::symbol_format_utils::{
    fence_marker, find_ascii_word, finish_previous, indentation, line_column, line_starts,
    markdown_heading, name_after, next_non_space, quoted_end, setext_level, source_lines,
    trim_range,
};

use crate::symbols::{SymbolCollector, SymbolKind, is_cancelled, new_symbol};

pub(crate) fn markdown_symbols(
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<crate::SourceSymbol>> {
    let lines = source_lines(source);
    let mut collector = SymbolCollector::new(max_symbols, cancellation);
    let mut open: Vec<(u8, usize, String)> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut pending_paragraph: Option<(usize, usize, String)> = None;
    for (line_number, line) in lines.iter().copied().enumerate() {
        if is_cancelled(cancellation) {
            return None;
        }
        if collector.is_full() {
            break;
        }
        if let Some((marker, length)) = fence {
            pending_paragraph = None;
            if fence_marker(line).is_some_and(|(candidate, count)| {
                candidate == marker
                    && count >= length
                    && line.trim().chars().all(|ch| ch == marker as char)
            }) {
                fence = None;
            }
            continue;
        }
        if let Some((marker, length)) = fence_marker(line) {
            pending_paragraph = None;
            fence = Some((marker, length));
            continue;
        }
        if indentation(line) <= 3
            && let Some(level) = setext_level(line)
        {
            if let Some((heading_line, column, name)) = pending_paragraph.take() {
                close_markdown_headings(
                    &mut collector.symbols,
                    &mut open,
                    level,
                    heading_line.saturating_sub(1),
                );
                let container = open.last().map(|(_, _, name)| name.clone());
                let index = collector.symbols.len();
                collector.push(new_symbol(
                    &name,
                    SymbolKind::Heading,
                    level,
                    heading_line,
                    column,
                    line_number,
                    container,
                ))?;
                if collector.symbols.len() > index {
                    open.push((level, index, name));
                }
            }
            continue;
        }
        if let Some((level, content_offset, name)) = markdown_heading(line) {
            pending_paragraph = None;
            close_markdown_headings(
                &mut collector.symbols,
                &mut open,
                level,
                line_number.saturating_sub(1),
            );
            let container = open.last().map(|(_, _, name)| name.clone());
            let index = collector.symbols.len();
            collector.push(new_symbol(
                &name,
                SymbolKind::Heading,
                level,
                line_number,
                content_offset,
                line_number,
                container,
            ))?;
            if collector.symbols.len() > index {
                open.push((level, index, name));
            }
            continue;
        }
        let content = line.trim();
        if content.is_empty()
            || indentation(line) > 3
            || ["- ", "* ", "+ ", "> "]
                .iter()
                .any(|prefix| content.starts_with(prefix))
        {
            pending_paragraph = None;
            continue;
        }
        pending_paragraph = Some((
            line_number,
            line.len() - line.trim_start().len(),
            content.to_owned(),
        ));
    }
    let last_line = lines.len().saturating_sub(1);
    for (_, index, _) in open {
        if let Some(symbol) = collector.symbols.get_mut(index) {
            symbol.end_line = last_line.max(symbol.line);
        }
    }
    Some(collector.symbols)
}

fn close_markdown_headings(
    symbols: &mut [crate::SourceSymbol],
    open: &mut Vec<(u8, usize, String)>,
    level: u8,
    end_line: usize,
) {
    while open
        .last()
        .is_some_and(|(open_level, _, _)| *open_level >= level)
    {
        if let Some((_, index, _)) = open.pop()
            && let Some(symbol) = symbols.get_mut(index)
        {
            symbol.end_line = end_line.max(symbol.line);
        }
    }
}

pub(crate) fn json_symbols(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<crate::SourceSymbol>> {
    let bytes = source.as_bytes();
    let starts = line_starts(source);
    let mut collector = SymbolCollector::new(max_symbols, cancellation);
    let mut stack: Vec<u8> = Vec::new();
    let mut index = 0usize;
    let mut last_significant = 0u8;
    while index < bytes.len() {
        if index.is_multiple_of(1024) && is_cancelled(cancellation) {
            return None;
        }
        if collector.is_full() {
            break;
        }
        match bytes[index] {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
                continue;
            }
            b'"' => {
                let end = quoted_end(bytes, index);
                let key = stack.len() == 1
                    && stack.first() == Some(&b'{')
                    && matches!(last_significant, b'{' | b',')
                    && next_non_space(bytes, end) == Some(b':');
                if key && end > index + 1 {
                    let name_start = index + 1;
                    let name_end = end.saturating_sub(1);
                    let name = source.get(name_start..name_end).unwrap_or_default();
                    if !name.is_empty() {
                        let (line, column) = line_column(&starts, name_start);
                        collector.push(new_symbol(
                            name,
                            SymbolKind::Field,
                            1,
                            line,
                            column,
                            line,
                            None,
                        ))?;
                    }
                }
                index = end;
                last_significant = b'"';
                continue;
            }
            b'{' | b'[' => {
                stack.push(bytes[index]);
                last_significant = bytes[index];
            }
            b'}' | b']' => {
                stack.pop();
                last_significant = bytes[index];
            }
            b',' | b':' => last_significant = bytes[index],
            b'\n' if language == SourceLanguage::JsonLines && stack.is_empty() => {
                last_significant = 0;
            }
            byte if !byte.is_ascii_whitespace() => last_significant = byte,
            _ => {}
        }
        index += 1;
    }
    Some(collector.symbols)
}

pub(crate) fn yaml_symbols(
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<crate::SourceSymbol>> {
    let lines = source_lines(source);
    let mut collector = SymbolCollector::new(max_symbols, cancellation);
    let mut state = LexicalLineState::Normal;
    let mut previous: Option<usize> = None;
    for (line_number, line) in lines.iter().copied().enumerate() {
        if is_cancelled(cancellation) {
            return None;
        }
        let (masked, next) = masked_line(SourceLanguage::Yaml, state, line);
        state = next;
        if indentation(line) != 0 || masked.trim().is_empty() {
            continue;
        }
        let Some(colon) = masked.find(':') else {
            continue;
        };
        let key_range = trim_range(&masked[..colon]);
        if key_range.is_empty() || masked[key_range.clone()].starts_with(['-', '?', '#']) {
            continue;
        }
        let name = line.get(key_range.clone()).unwrap_or_default().trim();
        if name.is_empty() {
            continue;
        }
        if let Some(index) = previous
            && let Some(symbol) = collector.symbols.get_mut(index)
        {
            symbol.end_line = line_number.saturating_sub(1).max(symbol.line);
        }
        let index = collector.symbols.len();
        collector.push(new_symbol(
            name,
            SymbolKind::Section,
            1,
            line_number,
            key_range.start,
            line_number,
            None,
        ))?;
        if collector.symbols.len() > index {
            previous = Some(index);
        }
        if collector.is_full() {
            break;
        }
    }
    finish_previous(&mut collector.symbols, previous, lines.len());
    Some(collector.symbols)
}

pub(crate) fn section_symbols(
    language: SourceLanguage,
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<crate::SourceSymbol>> {
    let lines = source_lines(source);
    let mut collector = SymbolCollector::new(max_symbols, cancellation);
    let mut state = LexicalLineState::Normal;
    let mut previous: Option<usize> = None;
    for (line_number, line) in lines.iter().copied().enumerate() {
        if is_cancelled(cancellation) {
            return None;
        }
        let (masked, next) = masked_line(language, state, line);
        state = next;
        let trimmed = masked.trim();
        if !trimmed.starts_with('[') {
            continue;
        }
        let Some(close) = trimmed.find(']') else {
            continue;
        };
        let leading = line.len() - line.trim_start().len();
        let name_start = leading + 1;
        let name_end = leading + close;
        let name = line
            .get(name_start..name_end)
            .unwrap_or_default()
            .trim()
            .trim_matches(['[', ']'])
            .trim();
        if name.is_empty() {
            continue;
        }
        if let Some(index) = previous
            && let Some(symbol) = collector.symbols.get_mut(index)
        {
            symbol.end_line = line_number.saturating_sub(1).max(symbol.line);
        }
        let level =
            (name.bytes().filter(|byte| *byte == b'.').count() + 1).min(u8::MAX as usize) as u8;
        let container = name.rsplit_once('.').map(|(parent, _)| parent.to_owned());
        let index = collector.symbols.len();
        collector.push(new_symbol(
            name,
            SymbolKind::Section,
            level,
            line_number,
            name_start,
            line_number,
            container,
        ))?;
        if collector.symbols.len() > index {
            previous = Some(index);
        }
        if collector.is_full() {
            break;
        }
    }
    finish_previous(&mut collector.symbols, previous, lines.len());
    Some(collector.symbols)
}

pub(crate) fn sql_symbols(
    source: &str,
    max_symbols: usize,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<crate::SourceSymbol>> {
    let lines = source_lines(source);
    let mut collector = SymbolCollector::new(max_symbols, cancellation);
    let mut state = LexicalLineState::Normal;
    let mut previous: Option<usize> = None;
    for (line_number, line) in lines.iter().copied().enumerate() {
        if is_cancelled(cancellation) {
            return None;
        }
        let (masked, next) = masked_line(SourceLanguage::Sql, state, line);
        state = next;
        let Some(create) = find_ascii_word(&masked, "create", true) else {
            continue;
        };
        let after_create = &masked[create + "create".len()..];
        let Some(object_offset) = ["table", "view", "function", "procedure", "index", "trigger"]
            .iter()
            .find_map(|word| {
                find_ascii_word(after_create, word, true).map(|offset| (word, offset))
            })
        else {
            continue;
        };
        let (object, relative) = object_offset;
        let mut name_start_in_line = create + "create".len() + relative + object.len();
        let after_object = masked.get(name_start_in_line..).unwrap_or_default();
        let leading = after_object.len() - after_object.trim_start().len();
        let candidate = after_object.trim_start();
        const IF_NOT_EXISTS: &str = "if not exists";
        if candidate
            .get(..IF_NOT_EXISTS.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(IF_NOT_EXISTS))
            && candidate
                .get(IF_NOT_EXISTS.len()..)
                .and_then(|rest| rest.chars().next())
                .is_none_or(|character| character.is_whitespace())
        {
            name_start_in_line += leading + IF_NOT_EXISTS.len();
        }
        let Some((name_start, mut name_end)) = name_after(&masked, name_start_in_line) else {
            continue;
        };
        while masked
            .get(name_end..)
            .is_some_and(|rest| rest.starts_with('.'))
        {
            let Some((_, next_end)) = name_after(&masked, name_end + 1) else {
                break;
            };
            name_end = next_end;
        }
        let name = line.get(name_start..name_end).unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        if let Some(index) = previous
            && let Some(symbol) = collector.symbols.get_mut(index)
        {
            symbol.end_line = line_number.saturating_sub(1).max(symbol.line);
        }
        let kind = if matches!(*object, "function" | "procedure") {
            SymbolKind::Function
        } else {
            SymbolKind::Section
        };
        let index = collector.symbols.len();
        collector.push(new_symbol(
            name,
            kind,
            1,
            line_number,
            name_start,
            line_number,
            None,
        ))?;
        if collector.symbols.len() > index {
            previous = Some(index);
        }
        if collector.is_full() {
            break;
        }
    }
    finish_previous(&mut collector.symbols, previous, lines.len());
    Some(collector.symbols)
}
