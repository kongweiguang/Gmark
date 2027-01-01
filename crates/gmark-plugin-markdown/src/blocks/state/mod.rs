// @author kongweiguang

//! Block semantic state and block-level Markdown parsing helpers.
//!
//! This module defines the persistent block record that is serialized to and
//! from Markdown. Block-level parsing stays intentionally narrow: only syntax
//! that the runtime tree can reconstruct is parsed into structured blocks.

use std::ops::Range;

use gpui::SharedString;
use uuid::Uuid;

use crate::markdown::html::{HtmlDocument, parse_html_document};
use crate::markdown::image::parse_standalone_image;
use crate::markdown::inline::InlineTextTree;
use crate::markdown::resource::ResourceRecord;
use crate::markdown::table::TableData;

/// List marker form preserved by a heading that is also a list item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadingListMarker {
    /// Bullet (`-`, `*`, or `+`) list item.
    Bulleted,
    /// Ordered (`1.` or `1)`) list item.
    Numbered,
}

/// Parsed ATX heading with the exact byte span of its trimmed content.
///
/// Callers derive raw first-line prefixes/suffixes from the original line so
/// non-canonical spelling (`## Title ##`, `##\tTitle`) maps back byte-exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedAtxHeadingLine {
    pub(crate) level: u8,
    pub(crate) content: String,
    pub(crate) content_range: Range<usize>,
}

/// Supported callout variants parsed from `[!TYPE]` quote headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutVariant {
    /// Informational note callout.
    Note,
    /// Helpful tip callout.
    Tip,
    /// High-emphasis important callout.
    Important,
    /// Warning callout for risky or surprising content.
    Warning,
    /// Caution callout for potentially harmful actions.
    Caution,
}

impl CalloutVariant {
    pub fn marker(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Important => "IMPORTANT",
            Self::Warning => "WARNING",
            Self::Caution => "CAUTION",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Important => "Important",
            Self::Warning => "Warning",
            Self::Caution => "Caution",
        }
    }

    pub fn parse_header_line(line: &str) -> Option<(Self, String)> {
        let trimmed = line.trim_start();
        let rest = trimmed.strip_prefix("[!")?;
        let marker_end = rest.find(']')?;
        let marker = &rest[..marker_end];
        let variant = match marker.to_ascii_uppercase().as_str() {
            "NOTE" => Self::Note,
            "TIP" => Self::Tip,
            "IMPORTANT" => Self::Important,
            "WARNING" => Self::Warning,
            "CAUTION" => Self::Caution,
            _ => return None,
        };
        let title = rest[marker_end + 1..].trim_start().to_string();
        Some((variant, title))
    }

    pub fn header_markdown(self, title_markdown: &str) -> String {
        if title_markdown.trim().is_empty() {
            format!("[!{}]", self.marker())
        } else {
            format!("[!{}] {}", self.marker(), title_markdown)
        }
    }

    pub fn escape_plain_quote_header(title_markdown: &str) -> String {
        let mut lines = title_markdown.splitn(2, '\n');
        let first = lines.next().unwrap_or_default();
        let rest = lines.next();
        let escaped_first = if Self::parse_header_line(first).is_some() {
            format!("\\{first}")
        } else {
            first.to_string()
        };
        match rest {
            Some(rest) => format!("{escaped_first}\n{rest}"),
            None => escaped_first,
        }
    }
}

/// The semantic type of a block, determining both its Markdown syntax and
/// visual rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// Plain paragraph with inline formatting.
    Paragraph,
    /// Horizontal rule.
    Separator,
    /// ATX or Setext heading with a CommonMark heading level.
    Heading { level: u8 },
    /// First-line heading owned by a bulleted or ordered list item.
    ///
    /// Task-list items keep their task kind and paragraph text, so they never
    /// enter this variant.
    HeadingListItem {
        level: u8,
        marker: HeadingListMarker,
    },
    /// Unordered list item.
    BulletedListItem,
    /// Task-list item with checked state.
    TaskListItem { checked: bool },
    /// Ordered list item; serialization uses canonical dot markers.
    NumberedListItem,
    /// Blockquote container.
    Quote,
    /// GitHub-style alert/callout container.
    Callout(CalloutVariant),
    /// Footnote definition container.
    FootnoteDefinition,
    /// Native pipe-table block.
    Table,
    /// Fenced code block with optional language info string.
    CodeBlock { language: Option<SharedString> },
    /// Visible HTML comment block preserved as raw comment text.
    Comment,
    /// Safe raw HTML rendered through native GPUI semantic elements.
    HtmlBlock,
    /// Display math block rendered with the LaTeX pipeline.
    MathBlock,
    /// Mermaid fenced block rendered as SVG.
    MermaidBlock,
    /// Raw Markdown fallback for syntax outside the native runtime subset.
    RawMarkdown,
}

/// Opening fence parsed from a fenced code block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeFenceOpening {
    /// Fence character, either backtick or tilde.
    pub ch: char,
    /// Length of the opening fence run.
    pub len: usize,
    /// Optional language/info string after the opening fence.
    pub language: Option<SharedString>,
}

impl BlockKind {
    /// Returns true when blocks of this kind may own child blocks in the
    /// current runtime tree.
    pub fn supports_children(&self) -> bool {
        self.is_list_item() || self.is_quote_container() || self.is_footnote_definition()
    }

    pub fn is_list_item(&self) -> bool {
        matches!(
            self,
            Self::BulletedListItem
                | Self::TaskListItem { .. }
                | Self::NumberedListItem
                | Self::HeadingListItem { .. }
        )
    }

    pub fn is_heading_list_item(&self) -> bool {
        matches!(self, Self::HeadingListItem { .. })
    }

    /// Returns the heading level for plain headings and list-item headings.
    pub fn heading_level(&self) -> Option<u8> {
        match self {
            Self::Heading { level } | Self::HeadingListItem { level, .. } => Some(*level),
            _ => None,
        }
    }

    pub fn is_numbered_list_item(&self) -> bool {
        matches!(
            self,
            Self::NumberedListItem
                | Self::HeadingListItem {
                    marker: HeadingListMarker::Numbered,
                    ..
                }
        )
    }

    pub fn is_task_list_item(&self) -> bool {
        matches!(self, Self::TaskListItem { .. })
    }

    /// Applies a heading level while retaining a bulleted/ordered list marker.
    pub fn with_heading_level(&self, level: u8) -> Self {
        let level = level.clamp(1, 6);
        match self {
            Self::BulletedListItem => Self::HeadingListItem {
                level,
                marker: HeadingListMarker::Bulleted,
            },
            Self::NumberedListItem => Self::HeadingListItem {
                level,
                marker: HeadingListMarker::Numbered,
            },
            Self::HeadingListItem { marker, .. } => Self::HeadingListItem {
                level,
                marker: *marker,
            },
            _ => Self::Heading { level },
        }
    }

    /// Applies a bulleted/ordered marker while preserving an existing heading
    /// level. Plain list items stay plain list items, so callers can switch
    /// markers without accidentally changing block semantics.
    pub fn with_list_marker(&self, marker: HeadingListMarker) -> Self {
        match self {
            Self::Heading { level } | Self::HeadingListItem { level, .. } => {
                Self::HeadingListItem {
                    level: *level,
                    marker,
                }
            }
            Self::BulletedListItem | Self::TaskListItem { .. } => match marker {
                HeadingListMarker::Bulleted => self.clone(),
                HeadingListMarker::Numbered => Self::NumberedListItem,
            },
            Self::NumberedListItem => match marker {
                HeadingListMarker::Bulleted => Self::BulletedListItem,
                HeadingListMarker::Numbered => Self::NumberedListItem,
            },
            other => other.clone(),
        }
    }

    /// Removes heading semantics while preserving the list marker.
    pub fn without_heading(&self) -> Self {
        match self {
            Self::HeadingListItem { marker, .. } => match marker {
                HeadingListMarker::Bulleted => Self::BulletedListItem,
                HeadingListMarker::Numbered => Self::NumberedListItem,
            },
            Self::Heading { .. } => Self::Paragraph,
            other => other.clone(),
        }
    }

    /// Removes list-item semantics while preserving the heading level.
    pub fn without_list_marker(&self) -> Self {
        match self {
            Self::HeadingListItem { level, .. } => Self::Heading { level: *level },
            Self::Heading { level } => Self::Heading { level: *level },
            other => other.clone(),
        }
    }

    pub fn is_code_block(&self) -> bool {
        matches!(self, Self::CodeBlock { .. })
    }

    pub fn is_quote_container(&self) -> bool {
        matches!(self, Self::Quote | Self::Callout(_))
    }

    /// Blocks that render as self-contained widgets with no caret position
    /// after them. At the end of a rendered document they need a trailing
    /// paragraph so a rendered-first user can keep typing past the structure
    /// instead of having to drop to source mode.
    pub fn is_atomic_structural(&self) -> bool {
        matches!(
            self,
            Self::Separator
                | Self::Table
                | Self::CodeBlock { .. }
                | Self::MathBlock
                | Self::MermaidBlock
                | Self::HtmlBlock
                | Self::Comment
                | Self::RawMarkdown
        )
    }

    pub fn is_callout(&self) -> bool {
        matches!(self, Self::Callout(_))
    }

    /// Blocks edited as multi-line raw text that render as self-contained
    /// widgets (code, math, HTML, mermaid, comment, raw markdown). Exiting one
    /// downward with `Down` or `Ctrl/Cmd+Enter` needs a line below to land on.
    pub fn is_multiline_text_block(&self) -> bool {
        self.is_code_block()
            || matches!(
                self,
                Self::MathBlock
                    | Self::HtmlBlock
                    | Self::MermaidBlock
                    | Self::Comment
                    | Self::RawMarkdown
            )
    }

    pub fn is_footnote_definition(&self) -> bool {
        matches!(self, Self::FootnoteDefinition)
    }

    pub fn callout_variant(&self) -> Option<CalloutVariant> {
        match self {
            Self::Callout(variant) => Some(*variant),
            _ => None,
        }
    }

    pub fn is_separator(&self) -> bool {
        matches!(self, Self::Separator)
    }

    pub fn can_nest_under(&self, parent: &Self) -> bool {
        if !parent.is_list_item() {
            return false;
        }

        self.is_list_item()
            || matches!(
                self,
                Self::Paragraph
                    | Self::Heading { .. }
                    | Self::Quote
                    | Self::Callout(_)
                    | Self::FootnoteDefinition
                    | Self::Table
                    | Self::CodeBlock { .. }
                    | Self::Comment
                    | Self::HtmlBlock
                    | Self::MathBlock
                    | Self::MermaidBlock
                    | Self::RawMarkdown
            )
    }

    pub fn newline_sibling_kind(&self) -> Self {
        match self {
            Self::TaskListItem { .. } => Self::TaskListItem { checked: false },
            Self::HeadingListItem {
                marker: HeadingListMarker::Bulleted,
                ..
            } => Self::BulletedListItem,
            Self::HeadingListItem {
                marker: HeadingListMarker::Numbered,
                ..
            } => Self::NumberedListItem,
            Self::BulletedListItem | Self::NumberedListItem | Self::Quote | Self::Callout(_) => {
                self.clone()
            }
            _ => Self::Paragraph,
        }
    }

    /// Live-detects a Markdown prefix from user input and returns the
    /// corresponding [`BlockKind`] together with the UTF-8 byte length of
    /// the prefix that should be stripped (compatible with ASCII space and U+3000 full-width space).
    pub fn detect_markdown_shortcut(value: &str) -> Option<(Self, usize)> {
        let hash_count = value.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hash_count)
            && let Some(space_len) = Self::shortcut_space_len(&value[hash_count..])
        {
            return Some((
                Self::Heading {
                    level: hash_count as u8,
                },
                hash_count + space_len,
            ));
        }
        if let Some((checked, prefix_len)) = Self::parse_task_list_shortcut(value) {
            Some((Self::TaskListItem { checked }, prefix_len))
        } else if value.starts_with('*') || value.starts_with('+') || value.starts_with('-') {
            Self::shortcut_space_len(&value[1..])
                .map(|space_len| (Self::BulletedListItem, 1 + space_len))
                .or_else(|| {
                    Self::parse_separator_shortcut(value)
                        .map(|prefix_len| (Self::Separator, prefix_len))
                })
        } else if let Some(prefix_len) = Self::numbered_list_shortcut_prefix_len(value) {
            Some((Self::NumberedListItem, prefix_len))
        } else if value.starts_with('>')
            && let Some(space_len) = Self::shortcut_space_len(&value[1..])
        {
            Some((Self::Quote, 1 + space_len))
        } else {
            Self::parse_separator_shortcut(value).map(|prefix_len| (Self::Separator, prefix_len))
        }
    }

    fn shortcut_space_len(rest: &str) -> Option<usize> {
        rest.starts_with(' ').then_some(1).or_else(|| {
            rest.starts_with('\u{3000}')
                .then_some('\u{3000}'.len_utf8())
        })
    }

    fn shortcut_separator_len(rest: &str) -> Option<usize> {
        (rest.starts_with(' ') || rest.starts_with('\t'))
            .then_some(1)
            .or_else(|| {
                rest.starts_with('\u{3000}')
                    .then_some('\u{3000}'.len_utf8())
            })
    }

    /// CommonMark ATX heading parser shared by projection, list-item heading
    /// splitting and derived-info invalidation. Opening hashes must be followed
    /// by EOL, a space or a tab; optional closing hashes are stripped only when
    /// preceded by space/tab (or when they are the entire content, as in
    /// `## ##`). The byte range lets source mapping preserve raw prefixes and
    /// closing-hash suffixes without drifting from the original snapshot.
    pub(crate) fn parse_atx_heading_line_parts(line: &str) -> Option<ParsedAtxHeadingLine> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
        if leading_spaces > 3 {
            return None;
        }
        let rest = &line[leading_spaces..];
        let level = rest.bytes().take_while(|b| *b == b'#').count();
        if !(1..=6).contains(&level) {
            return None;
        }
        let after = &rest[level..];
        let separator_len = if after.is_empty() {
            0
        } else if after.starts_with([' ', '\t']) {
            after
                .bytes()
                .take_while(|byte| matches!(byte, b' ' | b'\t'))
                .count()
        } else {
            return None;
        };
        let content_start = leading_spaces + level + separator_len;
        let tail = &line[content_start..];
        let trimmed_end = tail.trim_end_matches([' ', '\t']);
        let mut content_end = content_start + trimmed_end.len();
        let trailing_hashes = trimmed_end
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'#')
            .count();
        if trailing_hashes > 0 {
            let hash_start = trimmed_end.len() - trailing_hashes;
            let before = &trimmed_end[..hash_start];
            if before.is_empty() || before.ends_with([' ', '\t']) {
                let before = before.trim_end_matches([' ', '\t']);
                content_end = content_start + before.len();
            }
        }
        Some(ParsedAtxHeadingLine {
            level: level as u8,
            content: line[content_start..content_end].to_owned(),
            content_range: content_start..content_end,
        })
    }

    pub fn parse_atx_heading_line(line: &str) -> Option<(u8, String)> {
        Self::parse_atx_heading_line_parts(line).map(|parsed| (parsed.level, parsed.content))
    }

    pub fn parse_setext_underline(line: &str) -> Option<u8> {
        let trimmed_end = line.trim_end();
        let leading_spaces = trimmed_end.bytes().take_while(|b| *b == b' ').count();
        if leading_spaces > 3 {
            return None;
        }

        let rest = &trimmed_end[leading_spaces..];
        if rest.len() < 3 {
            return None;
        }

        if rest.bytes().all(|b| b == b'=') {
            Some(1)
        } else if rest.bytes().all(|b| b == b'-') {
            Some(2)
        } else {
            None
        }
    }

    pub fn parse_code_fence_opening(value: &str) -> Option<CodeFenceOpening> {
        let trimmed = value.trim_end();
        let ch = trimmed.chars().next()?;
        if ch != '`' && ch != '~' {
            return None;
        }

        let len = trimmed.chars().take_while(|&c| c == ch).count();
        if len < 3 {
            return None;
        }

        let rest = &trimmed[ch.len_utf8() * len..];
        if ch == '`' && rest.contains('`') {
            return None;
        }

        let language = rest.trim();
        Some(CodeFenceOpening {
            ch,
            len,
            language: if language.is_empty() {
                None
            } else {
                Some(language.to_string().into())
            },
        })
    }

    pub fn parse_separator_line(value: &str) -> bool {
        let trimmed_end = value.trim_end();
        let leading_spaces = trimmed_end.bytes().take_while(|b| *b == b' ').count();
        if leading_spaces > 3 {
            return false;
        }

        let rest = &trimmed_end[leading_spaces..];
        let mut marker = None;
        let mut marker_count = 0usize;
        for ch in rest.chars() {
            if ch == ' ' {
                continue;
            }
            if !matches!(ch, '-' | '*' | '_') {
                return false;
            }
            if let Some(existing) = marker {
                if existing != ch {
                    return false;
                }
            } else {
                marker = Some(ch);
            }
            marker_count += 1;
        }

        marker_count >= 3
    }

    /// Parses a task-list marker at the start of list-item content.
    ///
    /// Accepted forms are `[] ` / `[ ]` / `[x]` / `[X]`, optionally followed by a
    /// space, tab, or full-width space before the item text.
    pub fn parse_task_list_item_prefix(value: &str) -> Option<(bool, usize)> {
        if let Some(rest) = value.strip_prefix("[]")
            && let Some(sep_len) = Self::shortcut_separator_len(rest)
        {
            return Some((false, 2 + sep_len));
        }
        let bytes = value.as_bytes();
        if bytes.len() < 3 || bytes[0] != b'[' || bytes[2] != b']' {
            return None;
        }

        let checked = match bytes[1] {
            b' ' => false,
            b'x' | b'X' => true,
            _ => return None,
        };

        if bytes.len() == 3 {
            return Some((checked, 3));
        }

        Self::shortcut_separator_len(&value[3..]).map(|sep_len| (checked, 3 + sep_len))
    }

    fn parse_task_list_shortcut(value: &str) -> Option<(bool, usize)> {
        if value.starts_with('-')
            && let Some(space_len) = Self::shortcut_space_len(&value[1..])
        {
            let (checked, prefix_len) = Self::parse_task_list_item_prefix(&value[1 + space_len..])?;
            return Some((checked, 1 + space_len + prefix_len));
        }
        // Feishu/Typora-style leading task shortcut: `[] ` / `[ ] ` / `[x] ` (requires trailing whitespace to avoid matching `[label](url)`).
        if let Some(rest) = value.strip_prefix("[]")
            && let Some(sep_len) = Self::shortcut_separator_len(rest)
        {
            return Some((false, 2 + sep_len));
        }
        let bytes = value.as_bytes();
        if bytes.len() >= 4 && bytes[0] == b'[' && bytes[2] == b']' {
            let checked = match bytes[1] {
                b' ' => false,
                b'x' | b'X' => true,
                _ => return None,
            };
            if let Some(sep_len) = Self::shortcut_separator_len(&value[3..]) {
                return Some((checked, 3 + sep_len));
            }
        }
        None
    }

    /// Identify the beginning of the segment `--- ` / `*** ` / `___ ` and immediately convert it to a horizontal separator (compatible with full-width spaces).
    fn parse_separator_shortcut(value: &str) -> Option<usize> {
        let trimmed = value
            .strip_suffix(' ')
            .or_else(|| value.strip_suffix('\t'))
            .or_else(|| value.strip_suffix('\u{3000}'))?;
        (trimmed.len() >= 3 && Self::parse_separator_line(trimmed)).then_some(value.len())
    }

    fn numbered_list_shortcut_prefix_len(value: &str) -> Option<usize> {
        let digit_len = value.bytes().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=9).contains(&digit_len) {
            return None;
        }

        let marker = *value.as_bytes().get(digit_len)?;
        if !matches!(marker, b'.' | b')') {
            return None;
        }

        Self::shortcut_separator_len(&value[digit_len + 1..]).map(|sep_len| digit_len + 1 + sep_len)
    }
}

mod events;
mod record;
pub use events::*;
pub use record::*;
