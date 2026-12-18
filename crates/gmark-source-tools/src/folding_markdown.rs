// @author kongweiguang

//! Structural Markdown folding for ATX/Setext headings and container-scoped fences.

use crate::folding::{FoldCoordinates, FoldKind, FoldRange, line_end, push_fold};

/// One active Markdown container prefix (blockquote or list item) that must continue for
/// subsequent lines to stay inside the same structural scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MarkdownContainer {
    BlockQuote,
    ListItem { content_indent: usize },
}

/// A discovered Markdown heading plus the container depth that owns its fold range.
struct MarkdownHeading {
    line: usize,
    level: usize,
    scope: usize,
}

/// An active fenced code block owned by the container depth where it opened, so an
/// unterminated fence ends as soon as its enclosing list item or blockquote closes.
#[derive(Clone, Copy)]
struct MarkdownFence {
    line: usize,
    marker: char,
    length: usize,
    scope: usize,
}

/// A paragraph line that becomes a Setext heading if the next line in the same scope is an
/// underline (`===` / `---`).
#[derive(Clone, Copy)]
struct MarkdownSetextCandidate {
    line: usize,
    scope: usize,
}

struct MarkdownListMarker<'a> {
    content_indent: usize,
    content_offset: usize,
    content: &'a str,
    task_marker: bool,
}

/// Accumulates fold ranges while scanning one Markdown document, keeping open headings and
/// fences keyed by container depth so scope closure is O(1) amortized.
struct MarkdownScanner<'a> {
    source_len: usize,
    starts: &'a [usize],
    coordinates: FoldCoordinates,
    output: Vec<FoldRange>,
    containers: Vec<MarkdownContainer>,
    headings: Vec<MarkdownHeading>,
    fence: Option<MarkdownFence>,
}

impl<'a> MarkdownScanner<'a> {
    fn new(source_len: usize, starts: &'a [usize], coordinates: FoldCoordinates) -> Self {
        Self {
            source_len,
            starts,
            coordinates,
            output: Vec::new(),
            containers: Vec::new(),
            headings: Vec::new(),
            fence: None,
        }
    }

    /// Emits a fold only when it spans at least one following line, matching editor fold semantics.
    fn push_fold(&mut self, start_line: usize, end_line: usize, kind: FoldKind) {
        if end_line > start_line
            && let Some(&start_byte) = self.starts.get(start_line)
        {
            push_fold(
                &mut self.output,
                self.starts,
                self.coordinates,
                start_byte,
                line_end(self.starts, self.source_len, end_line),
                kind,
                None,
            );
        }
    }

    /// Closes headings/fences owned by container scopes deeper than `kept_scope`, ending them on
    /// the line before `boundary_line` where their container failed to continue.
    fn close_scope(&mut self, kept_scope: usize, boundary_line: usize) {
        let end_line = boundary_line.saturating_sub(1);
        while self
            .headings
            .last()
            .is_some_and(|open| open.scope > kept_scope)
        {
            if let Some(open) = self.headings.pop() {
                self.push_fold(open.line, end_line, FoldKind::MarkdownHeading);
            }
        }
        if let Some(active) = self.fence
            && active.scope > kept_scope
        {
            self.fence = None;
            self.push_fold(active.line, end_line, FoldKind::MarkdownFence);
        }
    }

    /// Pushes a heading onto the open-heading stack, closing same-scope headings at the same or
    /// deeper level on the preceding line so sibling sections fold independently.
    fn push_heading(&mut self, line: usize, level: usize, scope: usize) {
        let end_line = line.saturating_sub(1);
        while self
            .headings
            .last()
            .is_some_and(|open| open.scope == scope && open.level >= level)
        {
            if let Some(open) = self.headings.pop() {
                self.push_fold(open.line, end_line, FoldKind::MarkdownHeading);
            }
        }
        self.headings.push(MarkdownHeading { line, level, scope });
    }

    fn finish(mut self, end_line: usize) -> Vec<FoldRange> {
        while let Some(open) = self.headings.pop() {
            self.push_fold(open.line, end_line, FoldKind::MarkdownHeading);
        }
        if let Some(active) = self.fence.take() {
            self.push_fold(active.line, end_line, FoldKind::MarkdownFence);
        }
        self.output
    }
}

/// Detects Markdown ATX/Setext headings and fences with a single linear pass over containers.
///
/// Containers (blockquotes and content-indented list items) are resolved before any content
/// parsing so outdented lines immediately close owned fences/headings, and open headings are
/// kept on a scope-keyed stack so sibling headings close in amortized O(1).
pub(crate) fn markdown_ranges(
    source: &str,
    starts: &[usize],
    coordinates: FoldCoordinates,
) -> Vec<FoldRange> {
    let lines = source.lines().collect::<Vec<_>>();
    let total_lines = lines.len();
    let mut scanner = MarkdownScanner::new(source.len(), starts, coordinates);
    let mut setext = None::<MarkdownSetextCandidate>;

    for (line, text) in lines.iter().copied().enumerate() {
        let mut cursor = 0usize;
        let mut column = 0usize;
        let mut base_column = 0usize;
        let mut kept = 0usize;

        // Resolve active containers before looking at fence/heading content so an outdented
        // line closes its list item/blockquote together with any owned fence or headings.
        while kept < scanner.containers.len() {
            match scanner.containers[kept] {
                MarkdownContainer::BlockQuote => {
                    let Some((next_cursor, next_column)) =
                        match_blockquote_prefix(text, cursor, column, base_column)
                    else {
                        break;
                    };
                    cursor = next_cursor;
                    column = next_column;
                    base_column = column;
                    kept += 1;
                }
                MarkdownContainer::ListItem { content_indent } => {
                    if text[cursor..].trim().is_empty() {
                        base_column = content_indent;
                        kept += 1;
                        continue;
                    }
                    let (_, lead_bytes, end_column) = scan_indent(text, cursor, column);
                    if end_column < content_indent {
                        break;
                    }
                    cursor += lead_bytes;
                    column = end_column;
                    base_column = content_indent;
                    kept += 1;
                }
            }
        }
        if kept < scanner.containers.len() {
            scanner.containers.truncate(kept);
            scanner.close_scope(kept, line);
            setext = None;
        }

        let (lead_columns, lead_bytes, _) = scan_indent(text, cursor, column);
        let relative_indent = column.saturating_sub(base_column) + lead_columns;
        let content_cursor = cursor + lead_bytes;

        if let Some(active) = scanner.fence {
            if relative_indent <= 3
                && markdown_fence_closes(&text[content_cursor..], active.marker, active.length)
            {
                scanner.fence = None;
                scanner.push_fold(active.line, line, FoldKind::MarkdownFence);
            }
            continue;
        }

        if text[cursor..].trim().is_empty() {
            setext = None;
            continue;
        }
        if relative_indent > 3 {
            setext = None;
            continue;
        }

        let mut stop_line = false;
        loop {
            if let Some((next_cursor, next_column)) =
                match_blockquote_prefix(text, cursor, column, base_column)
            {
                scanner.containers.push(MarkdownContainer::BlockQuote);
                setext = None;
                cursor = next_cursor;
                column = next_column;
                base_column = column;
                continue;
            }
            let (lead_columns, lead_bytes, end_column) = scan_indent(text, cursor, column);
            if column.saturating_sub(base_column) + lead_columns > 3 {
                break;
            }
            let marker_cursor = cursor + lead_bytes;
            let Some(marker) = markdown_list_marker(&text[marker_cursor..], end_column) else {
                break;
            };
            let content_indent = end_column + marker.content_indent;
            scanner
                .containers
                .push(MarkdownContainer::ListItem { content_indent });
            setext = None;
            if marker.task_marker || marker.content.is_empty() {
                stop_line = true;
                break;
            }
            cursor = marker_cursor + marker.content_offset;
            column = content_indent;
            base_column = content_indent;
        }

        let (lead_columns, lead_bytes, _) = scan_indent(text, cursor, column);
        let relative_indent = column.saturating_sub(base_column) + lead_columns;
        let content_cursor = cursor + lead_bytes;
        let content = &text[content_cursor..];
        if stop_line || relative_indent > 3 || content.trim().is_empty() {
            if stop_line || relative_indent > 3 {
                setext = None;
            }
            continue;
        }

        if let Some(candidate) = setext
            && candidate.scope == scanner.containers.len()
            && let Some(level) = markdown_setext_level(content)
        {
            setext = None;
            scanner.push_heading(candidate.line, level, candidate.scope);
            continue;
        }

        if let Some((marker, length)) = markdown_fence_opens(content) {
            setext = None;
            scanner.fence = Some(MarkdownFence {
                line,
                marker,
                length,
                scope: scanner.containers.len(),
            });
            continue;
        }
        if let Some(level) = markdown_atx_level(content) {
            setext = None;
            let scope = scanner.containers.len();
            scanner.push_heading(line, level, scope);
            continue;
        }

        if is_thematic_break(content) {
            setext = None;
            continue;
        }
        if setext.is_none_or(|candidate| candidate.scope != scanner.containers.len()) {
            setext = Some(MarkdownSetextCandidate {
                line,
                scope: scanner.containers.len(),
            });
        }
    }

    let end_line = total_lines.saturating_sub(1);
    scanner.finish(end_line)
}

/// Matches a blockquote marker at the current container content start, allowing up to three
/// indentation columns before `>` and consuming one optional following space/tab.
fn match_blockquote_prefix(
    text: &str,
    cursor: usize,
    column: usize,
    base_column: usize,
) -> Option<(usize, usize)> {
    let (lead_columns, lead_bytes, end_column) = scan_indent(text, cursor, column);
    if column.saturating_sub(base_column) + lead_columns > 3 {
        return None;
    }
    let marker = cursor + lead_bytes;
    if text.as_bytes().get(marker) != Some(&b'>') {
        return None;
    }
    let mut next_cursor = marker + 1;
    let mut next_column = end_column + 1;
    match text.as_bytes().get(next_cursor).copied() {
        Some(b' ') => {
            next_cursor += 1;
            next_column += 1;
        }
        Some(b'\t') => {
            next_cursor += 1;
            next_column += 4 - (next_column % 4);
        }
        _ => {}
    }
    Some((next_cursor, next_column))
}

/// Scans leading spaces/tabs from `cursor`, returning `(columns, bytes, end_column)` with
/// 4-column tab stops so nested container indentation matches CommonMark columns.
fn scan_indent(text: &str, cursor: usize, column: usize) -> (usize, usize, usize) {
    let bytes = text.as_bytes();
    let mut index = cursor;
    let mut current = column;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b' ' => {
                index += 1;
                current += 1;
            }
            b'\t' => {
                index += 1;
                current += 4 - (current % 4);
            }
            _ => break,
        }
    }
    (current - column, index - cursor, current)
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
fn markdown_list_marker(rest: &str, start_column: usize) -> Option<MarkdownListMarker<'_>> {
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
                let advance = 4 - ((start_column + columns) % 4);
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
            content_offset: rest.len(),
            content: "",
            task_marker: false,
        });
    }
    let content = &rest[cursor..];
    Some(MarkdownListMarker {
        content_indent: marker_columns + spacing,
        content_offset: cursor,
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

/// Returns the Setext heading level (`===` -> 1, `---` -> 2) for underline-only content.
fn markdown_setext_level(text: &str) -> Option<usize> {
    let trimmed = text.trim_end();
    let marker = trimmed.as_bytes().first().copied()?;
    if !matches!(marker, b'=' | b'-') || !trimmed.bytes().all(|byte| byte == marker) {
        return None;
    }
    Some(if marker == b'=' { 1 } else { 2 })
}
