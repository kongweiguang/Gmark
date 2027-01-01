// @author kongweiguang

//! Markdown-to-editor-tree deserialization.
//!
//! Raw Markdown is parsed into the subset of native block structures gmark
//! can edit safely. Syntax that exceeds the current runtime model is preserved
//! as raw Markdown blocks so it can round-trip without loss.

use super::scanner::looks_like_root_block_start;
use crate::blocks::{BlockKind, CodeFenceOpening, HeadingListMarker};
use crate::markdown::fence::is_closing_fence as is_commonmark_closing_fence;
use crate::markdown::image::parse_standalone_image;

/// Parses a source snapshot into the shared pure Markdown value model.
///
/// The editor still owns its normalized rope, undo/redo history, and original
/// line-ending restoration. This adapter is deliberately read-only so those
/// behaviors cannot be changed by a rendering projection rebuild.
pub fn parse_markdown_value(source: &str) -> gmark_markdown::MarkdownDocument {
    let document = gmark_markdown::parse_markdown(source);
    debug_assert!(document.source_map.validate(source).is_ok());
    document
}

/// Parsed opening code-fence metadata.
///
/// The opening fence records both the marker character and its run length so
/// only a same-marker closing fence at least as long can terminate the block.
type FenceInfo = CodeFenceOpening;

/// HTML block form recognized by the Markdown importer.
pub(crate) enum HtmlBlockStart {
    /// HTML comment region beginning with `<!--`.
    Comment,
    /// HTML tag block whose closing behavior depends on the tag shape.
    Tag {
        name: String,
        self_closing: bool,
        closes_same_line: bool,
    },
}

/// Ordered-list or unordered-list marker parsed from one source line.
#[derive(Clone)]
pub(crate) struct ListMarker {
    pub(crate) kind: BlockKind,
    pub(crate) ordered_start: Option<usize>,
    pub(crate) indent_columns: usize,
    pub(crate) content_indent_columns: usize,
    pub(crate) text: String,
    /// Exact first-line source prefix before `text` (marker, consumed spaces,
    /// optional task/ATX opener); preserves non-canonical spelling for mapping.
    pub(crate) source_first_line_prefix: Option<String>,
    /// Raw trailing ATX closing hashes/spaces stripped from a heading item title.
    pub(crate) source_first_line_suffix: Option<String>,
}

/// How a line indents relative to an enclosing list item's marker/content indent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListItemIndentClass {
    /// Nested list marker at content indent or legacy shallow indent.
    NestedListMarker,
    /// Indented code: four or more columns past the item content indent.
    IndentedCode,
    /// Ordinary child block content at the item content indent (within 3 cols).
    Content,
    /// Shallow continuation between marker and content indent, or lazy text.
    ShallowContinuation,
    /// At or before the marker indent; cannot continue by indentation alone.
    Outside,
}

/// Relative columns past the item content indent; indents below content clamp to zero.
pub(crate) fn list_item_relative_indent_columns(
    line_indent_columns: usize,
    content_indent_columns: usize,
) -> usize {
    line_indent_columns.saturating_sub(content_indent_columns)
}

/// Whether a line is indented code relative to the item's content indent.
pub(crate) fn is_list_item_indented_code(
    line_indent_columns: usize,
    content_indent_columns: usize,
) -> bool {
    line_indent_columns >= content_indent_columns
        && list_item_relative_indent_columns(line_indent_columns, content_indent_columns) >= 4
}

/// Whether a nested list marker is allowed inside the item. Relative indent >= 4
/// stays indented code; indents below content indent preserve legacy two-space nesting.
pub(crate) fn list_item_nested_marker_allowed(
    line_indent_columns: usize,
    marker: &ListMarker,
) -> bool {
    if line_indent_columns <= marker.indent_columns {
        return false;
    }
    if line_indent_columns < marker.content_indent_columns {
        return true;
    }
    !is_list_item_indented_code(line_indent_columns, marker.content_indent_columns)
}

/// Centralized classification used by the scanner, simple fast path and fallback
/// list builder so nested markers, indented code and lazy/shallow lines cannot
/// be interpreted differently across paths.
pub(crate) fn classify_list_item_indent(
    line_indent_columns: usize,
    marker: &ListMarker,
    is_nested_marker: bool,
) -> ListItemIndentClass {
    if line_indent_columns <= marker.indent_columns {
        return ListItemIndentClass::Outside;
    }
    if line_indent_columns < marker.content_indent_columns {
        if is_nested_marker && list_item_nested_marker_allowed(line_indent_columns, marker) {
            ListItemIndentClass::NestedListMarker
        } else {
            ListItemIndentClass::ShallowContinuation
        }
    } else if is_nested_marker && list_item_nested_marker_allowed(line_indent_columns, marker) {
        ListItemIndentClass::NestedListMarker
    } else if is_list_item_indented_code(line_indent_columns, marker.content_indent_columns) {
        ListItemIndentClass::IndentedCode
    } else {
        ListItemIndentClass::Content
    }
}

pub(crate) fn strip_fence_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

pub(crate) fn collect_until_blank_line(lines: &[String], start: usize) -> usize {
    let mut index = start + 1;
    while index < lines.len() && !lines[index].trim().is_empty() {
        index += 1;
    }
    index
}

pub(crate) fn collect_html_fallback_region(lines: &[String], start: usize) -> usize {
    let mut index = start + 1;
    while index < lines.len() {
        if lines[index].trim().is_empty()
            || looks_like_root_block_start(lines, index)
            || parse_standalone_image(&lines[index]).is_some()
        {
            break;
        }
        index += 1;
    }
    index
}

pub(crate) fn pending_inline_code_run_len(markdown: &str) -> Option<usize> {
    let mut open_run_len = None;
    let mut chars = markdown.char_indices().peekable();

    while let Some((_, ch)) = chars.next() {
        if open_run_len.is_none() && ch == '\\' {
            let _ = chars.next();
            continue;
        }

        if ch != '`' {
            continue;
        }

        let mut run_len = 1usize;
        while chars.peek().is_some_and(|(_, ch)| *ch == '`') {
            let _ = chars.next();
            run_len += 1;
        }

        if open_run_len == Some(run_len) {
            open_run_len = None;
        } else if open_run_len.is_none() {
            open_run_len = Some(run_len);
        }
    }

    open_run_len
}

pub(crate) fn line_contains_matching_backtick_run(line: &str, run_len: usize) -> bool {
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '`' {
            continue;
        }

        let mut current_run_len = 1usize;
        while chars.peek().is_some_and(|ch| *ch == '`') {
            let _ = chars.next();
            current_run_len += 1;
        }

        if current_run_len == run_len {
            return true;
        }
    }

    false
}

pub(crate) fn paragraph_can_continue_through_boundary(
    paragraph_lines: &[String],
    lines: &[String],
    boundary_index: usize,
) -> bool {
    let Some(run_len) = pending_inline_code_run_len(&paragraph_lines.join("\n")) else {
        return false;
    };

    lines[boundary_index..]
        .iter()
        .any(|line| line_contains_matching_backtick_run(line, run_len))
}

pub(crate) fn parse_opening_fence(line: &str) -> Option<FenceInfo> {
    BlockKind::parse_code_fence_opening(strip_fence_indent(line)?.trim_end())
}

pub(crate) fn is_closing_fence(line: &str, opener: &FenceInfo) -> bool {
    let Some(line) = strip_fence_indent(line) else {
        return false;
    };
    is_commonmark_closing_fence(line, opener.ch, opener.len)
}

pub(crate) fn find_matching_closing_fence(
    lines: &[String],
    start_index: usize,
    opener: &FenceInfo,
) -> Option<usize> {
    for (offset, line) in lines.iter().skip(start_index + 1).enumerate() {
        let index = start_index + 1 + offset;
        // A fenced block closes at its first matching fence, as in CommonMark.
        // Scanning for a later fence (the previous behavior) let any opener
        // swallow the following blocks whose closing fences are bare, merging
        // them and corrupting them on round-trip (issue #58). A bare closing
        // fence is indistinguishable from an empty opener, so first-match is
        // the only unambiguous rule.
        if is_closing_fence(line, opener) {
            return Some(index);
        }

        // An info-tagged opener can never be a closing fence, so reaching one
        // first means this block was never closed and stays unmatched.
        if parse_opening_fence(line)
            .as_ref()
            .and_then(|fence| fence.language.as_ref())
            .is_some()
        {
            break;
        }
    }

    None
}

pub(crate) fn leading_indent_columns_and_bytes(line: &str) -> (usize, usize) {
    let mut columns = 0usize;
    let mut bytes = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => {
                columns += 1;
                bytes += 1;
            }
            '\t' => {
                columns += 4 - (columns % 4);
                bytes += 1;
            }
            _ => break,
        }
    }
    (columns, bytes)
}

pub(crate) fn strip_indented_code_prefix(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix('\t') {
        Some(rest)
    } else {
        line.strip_prefix("    ")
    }
}

pub fn display_columns(value: &str) -> usize {
    let mut columns = 0usize;
    for ch in value.chars() {
        match ch {
            '\t' => columns += 4 - (columns % 4),
            _ => columns += 1,
        }
    }
    columns
}

pub(crate) fn strip_leading_columns(line: &str, columns: usize) -> Option<&str> {
    if columns == 0 {
        return Some(line);
    }
    if line.trim().is_empty() {
        return Some("");
    }

    let mut consumed_columns = 0usize;
    for (idx, ch) in line.char_indices() {
        let bytes_after_char = idx + ch.len_utf8();
        match ch {
            ' ' => {
                consumed_columns += 1;
            }
            '\t' => {
                consumed_columns += 4 - (consumed_columns % 4);
            }
            _ => break,
        }

        if consumed_columns >= columns {
            return Some(&line[bytes_after_char..]);
        }
    }

    None
}

pub(crate) fn dedent_lines(lines: &[String], columns: usize) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            strip_leading_columns(line, columns)
                .unwrap_or(line.as_str())
                .to_string()
        })
        .collect()
}

/// Retain the values of the ordered markers for use in new list segments, to avoid starting from 1 after code blocks or empty lines.
pub(crate) fn parse_list_marker(line: &str) -> Option<ListMarker> {
    let (indent_columns, indent_bytes) = leading_indent_columns_and_bytes(line);
    let rest = &line[indent_bytes..];

    if let Some(marker) = rest.chars().next()
        && matches!(marker, '-' | '*' | '+')
    {
        let marker_bytes = marker.len_utf8();
        let after_marker = &rest[marker_bytes..];
        let (content_indent_columns, content_text) =
            list_marker_content_start(line, indent_bytes, marker_bytes, after_marker)?;
        let (kind, text) = if let Some((checked, prefix_len)) =
            BlockKind::parse_task_list_item_prefix(content_text)
        {
            (
                BlockKind::TaskListItem { checked },
                &content_text[prefix_len..],
            )
        } else {
            (BlockKind::BulletedListItem, content_text)
        };
        let prefix_len = line.len().saturating_sub(text.len());
        return Some(ListMarker {
            kind,
            ordered_start: None,
            indent_columns,
            content_indent_columns,
            text: text.to_string(),
            source_first_line_prefix: Some(line[..prefix_len].to_string()),
            source_first_line_suffix: None,
        });
    }

    let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if !(1..=9).contains(&digit_len) {
        return None;
    }
    let marker = *rest.as_bytes().get(digit_len)?;
    if !matches!(marker, b'.' | b')') {
        return None;
    }
    let marker_bytes = digit_len + 1;
    let after_marker = &rest[marker_bytes..];
    let (content_indent_columns, text) =
        list_marker_content_start(line, indent_bytes, marker_bytes, after_marker)?;
    let prefix_len = line.len().saturating_sub(text.len());
    Some(ListMarker {
        kind: BlockKind::NumberedListItem,
        ordered_start: Some(rest[..digit_len].parse().ok()?),
        indent_columns,
        content_indent_columns,
        text: text.to_string(),
        source_first_line_prefix: Some(line[..prefix_len].to_string()),
        source_first_line_suffix: None,
    })
}

/// Consumes 1-4 spaces (or a tab) after a list marker and returns the content
/// indent and first content text. Five or more spaces consume only one so the
/// remaining indentation stays literal CommonMark indented code.
fn list_marker_content_start<'a>(
    line: &str,
    indent_bytes: usize,
    marker_bytes: usize,
    after_marker: &'a str,
) -> Option<(usize, &'a str)> {
    let spaces = after_marker
        .bytes()
        .take_while(|byte| *byte == b' ')
        .count();
    if spaces > 0 {
        let consumed = if spaces <= 4 { spaces } else { 1 };
        let prefix_end = indent_bytes + marker_bytes + consumed;
        let content_indent_columns = display_columns(&line[..prefix_end]);
        return Some((content_indent_columns, &after_marker[consumed..]));
    }
    if let Some(stripped) = after_marker.strip_prefix('\t') {
        let prefix_end = indent_bytes + marker_bytes + 1;
        let content_indent_columns = display_columns(&line[..prefix_end]);
        return Some((content_indent_columns, stripped));
    }
    None
}

/// Parses a list marker and normalizes a first-line ATX heading into the
/// shared `HeadingListItem` shape. Task-list markers intentionally stay task
/// paragraphs to match CommonMark/GFM strict semantics.
pub(crate) fn parse_list_item_marker(line: &str) -> Option<ListMarker> {
    let mut marker = parse_list_marker(line)?;
    split_list_item_heading(&mut marker);
    Some(marker)
}

/// Parses heading semantics from either a plain ATX line or a list-item ATX
/// heading line; used by incremental derived-info invalidation.
pub(crate) fn parse_markdown_heading_line(line: &str) -> Option<(u8, String)> {
    if let Some((level, title)) = BlockKind::parse_atx_heading_line(line) {
        return Some((level, title));
    }
    let marker = parse_list_item_marker(line)?;
    match marker.kind {
        BlockKind::HeadingListItem { level, .. } => Some((level, marker.text)),
        _ => None,
    }
}

/// Splits `1. ## Title` / `- ## Title` into heading level + list marker.
///
/// The title stays the single-line ATX content; task markers and non-ATX
/// content remain plain list items.
pub(crate) fn split_list_item_heading(marker: &mut ListMarker) -> Option<(u8, HeadingListMarker)> {
    let marker_kind = match marker.kind {
        BlockKind::BulletedListItem => HeadingListMarker::Bulleted,
        BlockKind::NumberedListItem => HeadingListMarker::Numbered,
        _ => return None,
    };
    let first_line = marker.text.clone();
    let first_line = first_line.split('\n').next().unwrap_or_default();
    let parsed = BlockKind::parse_atx_heading_line_parts(first_line)?;
    let prefix_extra = &first_line[..parsed.content_range.start];
    let suffix = &first_line[parsed.content_range.end..];
    if let Some(prefix) = marker.source_first_line_prefix.as_mut() {
        prefix.push_str(prefix_extra);
    } else {
        marker.source_first_line_prefix = Some(prefix_extra.to_string());
    }
    if !suffix.is_empty() {
        marker.source_first_line_suffix = Some(suffix.to_string());
    }
    marker.kind = BlockKind::HeadingListItem {
        level: parsed.level,
        marker: marker_kind,
    };
    marker.text = parsed.content;
    Some((parsed.level, marker_kind))
}

pub(crate) fn strip_one_quote_level(line: &str) -> Option<String> {
    let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }

    let rest = &line[leading_spaces..];
    if !rest.starts_with('>') {
        return None;
    }

    Some(
        rest[1..]
            .strip_prefix(' ')
            .unwrap_or(&rest[1..])
            .to_string(),
    )
}
