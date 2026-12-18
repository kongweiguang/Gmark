// @author kongweiguang

use crate::folding::{FoldCoordinates, FoldKind, FoldRange, line_end, push_fold};

/// One open Markdown list item tracked while scanning structural heading scope.
struct MarkdownListItem {
    content_indent: usize,
    end_line: usize,
}

/// A discovered Markdown heading plus the list-item/document scope that owns its fold range.
struct MarkdownHeading {
    line: usize,
    level: usize,
    scope: Option<usize>,
}

struct MarkdownListMarker<'a> {
    content_indent: usize,
    content: &'a str,
    task_marker: bool,
}

/// Detects top-level and list-nested ATX headings without a grammar while scoping nested
/// folds to their owning list item, so sibling items and later headings stay visible.
pub(crate) fn markdown_ranges(
    source: &str,
    starts: &[usize],
    coordinates: FoldCoordinates,
) -> Vec<FoldRange> {
    let lines = source.lines().collect::<Vec<_>>();
    let mut output = Vec::new();
    let mut items = Vec::<MarkdownListItem>::new();
    let mut item_stack = Vec::<usize>::new();
    let mut headings = Vec::<MarkdownHeading>::new();
    let mut fence = None::<(usize, char, usize)>;
    let total_lines = lines.len();

    for (line, text) in lines.iter().copied().enumerate() {
        if let Some((start, marker, length)) = fence {
            if markdown_fence_closes(text, marker, length) {
                if let Some(&start_byte) = starts.get(start) {
                    push_fold(
                        &mut output,
                        starts,
                        coordinates,
                        start_byte,
                        line_end(starts, source.len(), line),
                        FoldKind::MarkdownFence,
                        None,
                    );
                }
                fence = None;
            }
            continue;
        }
        if text.trim().is_empty() {
            continue;
        }

        let (indent, indent_bytes) = indentation_details(text);
        close_markdown_items_below(&mut items, &mut item_stack, indent, line);
        let base_indent = item_stack.last().map_or(0, |id| items[*id].content_indent);
        let relative_indent = indent.saturating_sub(base_indent);
        if relative_indent > 3 {
            // Four columns beyond the active container is indented code: it can neither open a
            // list/fence nor start an ATX heading.
            continue;
        }
        let rest = &text[indent_bytes..];
        if let Some(marker) = markdown_list_marker(rest) {
            let item_id = items.len();
            items.push(MarkdownListItem {
                content_indent: indent + marker.content_indent,
                end_line: total_lines,
            });
            item_stack.push(item_id);
            if !marker.task_marker {
                if let Some(level) = markdown_atx_level(marker.content) {
                    headings.push(MarkdownHeading {
                        line,
                        level,
                        scope: Some(item_id),
                    });
                } else if let Some((fence_marker, fence_length)) =
                    markdown_fence_opens(marker.content)
                {
                    fence = Some((line, fence_marker, fence_length));
                }
            }
            continue;
        }

        if let Some((marker, length)) = markdown_fence_opens(rest) {
            fence = Some((line, marker, length));
            continue;
        }
        if let Some(level) = markdown_atx_level(rest) {
            headings.push(MarkdownHeading {
                line,
                level,
                scope: item_stack.last().copied(),
            });
        }
    }

    for id in item_stack.drain(..) {
        items[id].end_line = total_lines;
    }
    for (index, heading) in headings.iter().enumerate() {
        let scope_bound = heading.scope.map_or(total_lines, |id| items[id].end_line);
        let next_close = headings[index + 1..]
            .iter()
            .find(|other| {
                other.level <= heading.level
                    && other.scope == heading.scope
                    && other.line < scope_bound
            })
            .map(|other| other.line);
        let end_exclusive = next_close.map_or(scope_bound, |next| next.min(scope_bound));
        let end_line = end_exclusive.saturating_sub(1);
        if end_line > heading.line
            && let Some(&start_byte) = starts.get(heading.line)
        {
            push_fold(
                &mut output,
                starts,
                coordinates,
                start_byte,
                line_end(starts, source.len(), end_line),
                FoldKind::MarkdownHeading,
                None,
            );
        }
    }
    output
}

/// Closes every open list item whose content column is outdented by the current line,
/// recording the first excluded line as the item's fold boundary.
fn close_markdown_items_below(
    items: &mut [MarkdownListItem],
    stack: &mut Vec<usize>,
    indent: usize,
    line: usize,
) {
    while let Some(&id) = stack.last() {
        if indent >= items[id].content_indent {
            break;
        }
        stack.pop();
        items[id].end_line = line;
    }
}

/// Recognizes CommonMark backtick/tilde fences while allowing list-item indentation.
fn markdown_fence_opens(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let length = trimmed.chars().take_while(|ch| *ch == marker).count();
    if length < 3 {
        return None;
    }
    let info = &trimmed[marker.len_utf8() * length..];
    (marker != '`' || !info.contains('`')).then_some((marker, length))
}

/// Requires a closing fence to match the marker family/length with no trailing info text.
fn markdown_fence_closes(line: &str, marker: char, min_length: usize) -> bool {
    let trimmed = line.trim_start().trim_end();
    let length = trimmed.chars().take_while(|ch| *ch == marker).count();
    length >= min_length && trimmed[marker.len_utf8() * length..].is_empty()
}

/// Parses a bullet or ordered list marker and its content column so nested headings can be
/// scoped to the owning list item; task markers remain paragraph content, never headings.
fn markdown_list_marker(rest: &str) -> Option<MarkdownListMarker<'_>> {
    if is_thematic_break(rest) {
        return None;
    }
    let bytes = rest.as_bytes();
    let (marker_bytes, marker_columns) = match bytes.first().copied()? {
        b'-' | b'+' | b'*' => (1usize, 1usize),
        byte if byte.is_ascii_digit() => {
            let digits = bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if !(1..=9).contains(&digits) {
                return None;
            }
            if !matches!(bytes.get(digits), Some(b'.' | b')')) {
                return None;
            }
            (digits + 1, digits + 1)
        }
        _ => return None,
    };
    if !matches!(bytes.get(marker_bytes), Some(b' ' | b'\t')) {
        return None;
    }
    let mut cursor = marker_bytes;
    let mut columns = marker_columns;
    let mut spacing = 0usize;
    while let Some(byte) = bytes.get(cursor).copied() {
        match byte {
            b' ' => {
                cursor += 1;
                columns += 1;
                spacing += 1;
            }
            b'\t' => {
                cursor += 1;
                let advance = 4 - (columns % 4);
                columns += advance;
                spacing += advance;
            }
            _ => break,
        }
    }
    if spacing == 0 {
        return None;
    }
    if spacing > 4 {
        // CommonMark treats only the first space as list padding; extra indentation starts a
        // code block inside the item, so no ATX heading can begin on this marker line.
        return Some(MarkdownListMarker {
            content_indent: marker_columns + 1,
            content: "",
            task_marker: false,
        });
    }
    let content = &rest[cursor..];
    Some(MarkdownListMarker {
        content_indent: marker_columns + spacing,
        content,
        task_marker: is_task_list_marker(content),
    })
}

/// Distinguishes horizontal rules (`---`, `***`) from list markers before opening an item.
fn is_thematic_break(rest: &str) -> bool {
    let trimmed = rest.trim_end();
    let mut marker = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match marker {
            Some(active) if active != ch => return false,
            None => marker = Some(ch),
            Some(_) => {}
        }
        count += 1;
    }
    count >= 3
}

/// Matches GFM task-list markers (`[ ]`, `[x]`, `[X]`) that keep the item in paragraph mode.
fn is_task_list_marker(content: &str) -> bool {
    let bytes = content.as_bytes();
    matches!(bytes, [b'[', b' ' | b'x' | b'X', b']', ..])
        && bytes.get(3).is_none_or(|byte| matches!(byte, b' ' | b'\t'))
}

/// Returns the ATX heading level only when 1-6 hashes are followed by whitespace or EOL.
fn markdown_atx_level(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let level = bytes.iter().take_while(|byte| **byte == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    match bytes.get(level) {
        None | Some(b' ' | b'\t') => Some(level),
        _ => None,
    }
}

/// Counts leading indentation in columns and bytes with 4-column tab stops for list scoping.
fn indentation_details(line: &str) -> (usize, usize) {
    let mut columns = 0usize;
    let mut bytes = 0usize;
    for byte in line.bytes() {
        match byte {
            b' ' => {
                columns += 1;
                bytes += 1;
            }
            b'\t' => {
                columns += 4 - (columns % 4);
                bytes += 1;
            }
            _ => break,
        }
    }
    (columns, bytes)
}

pub(crate) fn indentation_ranges(
    source: &str,
    starts: &[usize],
    coordinates: FoldCoordinates,
) -> Vec<FoldRange> {
    let lines = source.lines().collect::<Vec<_>>();
    let mut output = Vec::new();
    let mut stack = Vec::<(usize, usize)>::new();
    for (line, text) in lines.iter().enumerate() {
        if text.trim().is_empty() || text.trim_start().starts_with('#') {
            continue;
        }
        let indent = indentation(text);
        while let Some((start, previous_indent)) = stack.last().copied() {
            if indent > previous_indent {
                break;
            }
            stack.pop();
            let end_line = line.saturating_sub(1);
            if end_line > start
                && let Some(&start_byte) = starts.get(start)
            {
                push_fold(
                    &mut output,
                    starts,
                    coordinates,
                    start_byte,
                    line_end(starts, source.len(), end_line),
                    FoldKind::Indentation,
                    None,
                );
            }
        }
        let trimmed = text.trim_end();
        if trimmed.ends_with(':') || trimmed.ends_with('|') || trimmed.ends_with('>') {
            stack.push((line, indent));
        }
    }

    let last = lines.len().saturating_sub(1);
    for (start, _) in stack {
        if last > start
            && let Some(&start_byte) = starts.get(start)
        {
            push_fold(
                &mut output,
                starts,
                coordinates,
                start_byte,
                source.len(),
                FoldKind::Indentation,
                None,
            );
        }
    }
    output
}

pub(crate) fn toml_ranges(
    source: &str,
    starts: &[usize],
    coordinates: FoldCoordinates,
) -> Vec<FoldRange> {
    let lines = source.lines().collect::<Vec<_>>();
    let headers = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            let trimmed = line.trim();
            trimmed.starts_with('[') && trimmed.ends_with(']')
        })
        .map(|(line, _)| line)
        .collect::<Vec<_>>();
    let mut output = Vec::new();
    for (index, start) in headers.iter().copied().enumerate() {
        let end_line = headers
            .get(index + 1)
            .copied()
            .unwrap_or(lines.len())
            .saturating_sub(1);
        if end_line > start
            && let Some(&start_byte) = starts.get(start)
        {
            push_fold(
                &mut output,
                starts,
                coordinates,
                start_byte,
                line_end(starts, source.len(), end_line),
                FoldKind::TomlTable,
                None,
            );
        }
    }
    output
}

pub(crate) fn keyword_ranges(
    language: crate::SourceLanguage,
    source: &str,
    starts: &[usize],
    coordinates: FoldCoordinates,
) -> Vec<FoldRange> {
    let mut output = Vec::new();
    let mut stack = Vec::<(usize, FoldKind)>::new();
    for (line, text) in source.lines().enumerate() {
        let trimmed = text.trim();
        let opener = match language {
            crate::SourceLanguage::Mermaid if trimmed.starts_with("subgraph") => {
                Some(FoldKind::MermaidSubgraph)
            }
            crate::SourceLanguage::Ruby
                if trimmed.starts_with("class ")
                    || trimmed.starts_with("module ")
                    || trimmed.starts_with("def ")
                    || trimmed.starts_with("if ")
                    || trimmed.starts_with("unless ")
                    || trimmed.starts_with("case ")
                    || trimmed.starts_with("while ")
                    || trimmed.starts_with("for ")
                    || trimmed.ends_with(" do") =>
            {
                Some(FoldKind::RubyKeyword)
            }
            crate::SourceLanguage::Bash
                if trimmed.starts_with("if ")
                    || trimmed.starts_with("for ")
                    || trimmed.starts_with("while ")
                    || trimmed.starts_with("case ")
                    || trimmed.ends_with("() {") =>
            {
                Some(FoldKind::BashKeyword)
            }
            _ => None,
        };
        if let Some(kind) = opener {
            stack.push((line, kind));
        }
        let closes = (matches!(
            language,
            crate::SourceLanguage::Mermaid | crate::SourceLanguage::Ruby
        ) && trimmed == "end")
            || (language == crate::SourceLanguage::Bash
                && matches!(trimmed, "fi" | "done" | "esac" | "}"));
        if closes
            && let Some((start, kind)) = stack.pop()
            && let Some(&start_byte) = starts.get(start)
        {
            push_fold(
                &mut output,
                starts,
                coordinates,
                start_byte,
                line_end(starts, source.len(), line),
                kind,
                None,
            );
        }
    }
    output
}

pub(crate) fn html_ranges(
    source: &str,
    starts: &[usize],
    coordinates: FoldCoordinates,
) -> Vec<FoldRange> {
    let bytes = source.as_bytes();
    let mut stack = Vec::<(String, usize)>::new();
    let mut output = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'<' || bytes.get(index + 1).is_none() {
            index += 1;
            continue;
        }
        let close = bytes.get(index + 1) == Some(&b'/');
        let name_start = index + if close { 2 } else { 1 };
        let mut name_end = name_start;
        while bytes
            .get(name_end)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b':' | b'_'))
        {
            name_end += 1;
        }
        if name_end == name_start {
            index += 1;
            continue;
        }
        let name = source[name_start..name_end].to_ascii_lowercase();
        let Some(relative_end) = source[name_end..].find('>') else {
            break;
        };
        let tag_end = name_end + relative_end + 1;
        if close {
            if let Some(position) = stack.iter().rposition(|(candidate, _)| *candidate == name) {
                let (_, start) = stack.remove(position);
                push_fold(
                    &mut output,
                    starts,
                    coordinates,
                    start,
                    tag_end,
                    FoldKind::HtmlElement,
                    Some('>'),
                );
            }
        } else if !source[index..tag_end].trim_end().ends_with("/>") && !is_void_html_tag(&name) {
            stack.push((name, index));
        }
        index = tag_end;
    }
    output
}

fn is_void_html_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn indentation(line: &str) -> usize {
    line.bytes()
        .take_while(|byte| matches!(*byte, b' ' | b'\t'))
        .map(|byte| if byte == b'\t' { 4 } else { 1 })
        .sum()
}
