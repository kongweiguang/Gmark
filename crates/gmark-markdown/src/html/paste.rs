// @author kongweiguang

//! Bounded streaming HTML-fragment to Markdown conversion for smart paste.
//!
//! HTML tokenization stays on the existing html5ever token stream; this module
//! never builds a DOM. A bounded element stack keeps one buffer per open tag
//! and the shared HTML policy supplies the tag/URL whitelist. Total live
//! buffers, cumulative merge work, token count, and depth are all capped so a
//! hostile fragment cannot turn into unbounded memory or CPU. No I/O is done
//! and active content is dropped instead of executed or fetched.

use std::cell::RefCell;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};

use super::policy::{blocked_tag, dangerous_url_attribute, supported_tag};

const HTML_PASTE_CHUNK_BYTES: usize = 8 * 1024;

/// Explicit work budgets for one HTML clipboard fragment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HtmlPasteLimits {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_tokens: usize,
    pub max_depth: usize,
    pub max_table_cells: usize,
}

impl Default for HtmlPasteLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024 * 1024,
            max_output_bytes: 64 * 1024 * 1024,
            max_tokens: 100_000,
            max_depth: 128,
            max_table_cells: 10_000,
        }
    }
}

/// Why an HTML fragment could not be converted within the configured budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlPasteError {
    InputTooLarge,
    OutputTooLarge,
    TooManyTokens,
    TooDeep,
    TableTooLarge,
    Empty,
    UnclosedActiveContent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameKind {
    Root,
    BlockContainer,
    Transparent,
    Format(&'static str),
    Link,
    Code,
    Pre,
    Heading(u8),
    List { ordered: bool, next: usize },
    ListItem,
    BlockQuote,
    Table,
    TableRow,
    TableCell,
}

struct Frame {
    name: String,
    kind: FrameKind,
    buffer: String,
    pending_space: bool,
    marker: String,
    link_url: Option<String>,
    language: Option<String>,
    rows: Vec<Vec<String>>,
    cells: Vec<String>,
}

impl Frame {
    /// Creates one empty frame; all large state stays empty until needed.
    fn new(name: impl Into<String>, kind: FrameKind) -> Self {
        Self {
            name: name.into(),
            kind,
            buffer: String::new(),
            pending_space: false,
            marker: String::new(),
            link_url: None,
            language: None,
            rows: Vec::new(),
            cells: Vec::new(),
        }
    }
}

struct Converter {
    limits: HtmlPasteLimits,
    frames: Vec<Frame>,
    drop_stack: Vec<String>,
    token_count: usize,
    table_cells: usize,
    total_live_bytes: usize,
    merge_work_bytes: usize,
    pending_block_break: bool,
    error: Option<HtmlPasteError>,
}

impl Converter {
    /// Starts from a single root frame so every emitted byte belongs to a
    /// bounded frame buffer and the final output limit covers all copies.
    fn new(limits: HtmlPasteLimits) -> Self {
        Self {
            limits,
            frames: vec![Frame::new("#root", FrameKind::Root)],
            drop_stack: Vec::new(),
            token_count: 0,
            table_cells: 0,
            total_live_bytes: 0,
            merge_work_bytes: 0,
            pending_block_break: false,
            error: None,
        }
    }

    fn fail(&mut self, error: HtmlPasteError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }

    fn push_bytes(&mut self, frame_index: usize, text: &str) {
        if text.is_empty() || self.error.is_some() {
            return;
        }
        self.total_live_bytes = self.total_live_bytes.saturating_add(text.len());
        self.merge_work_bytes = self.merge_work_bytes.saturating_add(text.len());
        if self.total_live_bytes > self.limits.max_output_bytes.saturating_mul(2)
            || self.merge_work_bytes > self.limits.max_output_bytes.saturating_mul(4)
        {
            self.fail(HtmlPasteError::OutputTooLarge);
            return;
        }
        if let Some(frame) = self.frames.get_mut(frame_index) {
            frame.buffer.push_str(text);
        }
    }

    fn pop_frame(&mut self) -> Option<Frame> {
        let frame = self.frames.pop()?;
        self.total_live_bytes = self.total_live_bytes.saturating_sub(frame.buffer.len());
        Some(frame)
    }

    fn top_index(&self) -> usize {
        self.frames.len().saturating_sub(1)
    }

    fn in_pre(&self) -> bool {
        self.frames
            .iter()
            .rev()
            .any(|frame| frame.kind == FrameKind::Pre)
    }

    fn in_table_cell(&self) -> bool {
        self.frames
            .iter()
            .rev()
            .any(|frame| frame.kind == FrameKind::TableCell)
    }

    fn on_text(&mut self, text: &str) {
        if self.error.is_some() || text.is_empty() || !self.drop_stack.is_empty() {
            return;
        }
        let top_index = self.top_index();
        let top_kind = self.frames.get(top_index).map(|frame| frame.kind);
        if matches!(top_kind, Some(FrameKind::Pre | FrameKind::Code)) {
            self.push_bytes(top_index, text);
            return;
        }
        let normalized = normalize_whitespace(text);
        let escaped = escape_markdown_text(&normalized);
        let leading_space = escaped.starts_with(' ');
        let trailing_space = escaped.ends_with(' ');
        let body = escaped.trim();
        if body.is_empty() {
            if let Some(frame) = self.frames.get_mut(top_index)
                && !frame.buffer.is_empty()
            {
                frame.pending_space = true;
            }
            return;
        }
        if self.pending_block_break {
            let has_content = self
                .frames
                .get(top_index)
                .is_some_and(|frame| !frame.buffer.trim().is_empty());
            if has_content && !self.in_table_cell() && !self.in_pre() {
                self.push_bytes(top_index, "\n\n");
            }
            self.pending_block_break = false;
        }
        let pending_space = self.frames.get(top_index).is_some_and(|frame| {
            frame.pending_space || (leading_space && !frame.buffer.is_empty())
        });
        let needs_space = pending_space
            && self.frames.get(top_index).is_some_and(|frame| {
                !frame.buffer.is_empty()
                    && !frame.buffer.ends_with('\n')
                    && !frame.buffer.ends_with(' ')
            });
        if let Some(frame) = self.frames.get_mut(top_index) {
            frame.pending_space = false;
        }
        if needs_space {
            self.push_bytes(top_index, " ");
        }
        self.push_bytes(top_index, body);
        if trailing_space && let Some(frame) = self.frames.get_mut(top_index) {
            frame.pending_space = true;
        }
    }

    fn append_inline_to_top(&mut self, rendered: &str) {
        if rendered.is_empty() || self.error.is_some() {
            return;
        }
        if self.pending_block_break {
            let top_index = self.top_index();
            let has_content = self
                .frames
                .get(top_index)
                .is_some_and(|frame| !frame.buffer.trim().is_empty());
            if has_content && !self.in_table_cell() && !self.in_pre() {
                self.push_bytes(top_index, "\n\n");
            }
            self.pending_block_break = false;
        }
        let top_index = self.top_index();
        let leading_space = rendered.chars().next().is_some_and(char::is_whitespace);
        let trailing_space = rendered
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
        let body = rendered.trim();
        if body.is_empty() {
            if let Some(frame) = self.frames.get_mut(top_index)
                && !frame.buffer.is_empty()
            {
                frame.pending_space = true;
            }
            return;
        }
        let needs_space = if let Some(frame) = self.frames.get(top_index) {
            (frame.pending_space || (leading_space && !frame.buffer.is_empty()))
                && !frame.buffer.is_empty()
                && !frame.buffer.ends_with('\n')
                && !frame.buffer.ends_with(' ')
        } else {
            false
        };
        if let Some(frame) = self.frames.get_mut(top_index) {
            frame.pending_space = false;
        }
        if needs_space {
            self.push_bytes(top_index, " ");
        }
        self.push_bytes(top_index, body);
        if trailing_space && let Some(frame) = self.frames.get_mut(top_index) {
            frame.pending_space = true;
        }
    }

    fn append_block_to_top(&mut self, rendered: &str) {
        if rendered.is_empty() || self.error.is_some() {
            return;
        }
        let block = rendered.trim();
        if block.is_empty() {
            return;
        }
        self.pending_block_break = false;
        let top_index = self.top_index();
        let separator = match self.frames.get(top_index).map(|frame| frame.kind) {
            Some(FrameKind::List { .. } | FrameKind::ListItem) => "\n",
            Some(FrameKind::TableCell | FrameKind::TableRow) => " ",
            _ => "\n\n",
        };
        let has_existing = self
            .frames
            .get(top_index)
            .is_some_and(|frame| !frame.buffer.trim().is_empty());
        if let Some(frame) = self.frames.get_mut(top_index) {
            frame.pending_space = false;
        }
        if has_existing {
            let mut removed = 0usize;
            if let Some(frame) = self.frames.get_mut(top_index) {
                while frame
                    .buffer
                    .chars()
                    .next_back()
                    .is_some_and(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n'))
                {
                    frame.buffer.pop();
                    removed = removed.saturating_add(1);
                }
            }
            self.total_live_bytes = self.total_live_bytes.saturating_sub(removed);
            self.push_bytes(top_index, separator);
        }
        self.push_bytes(top_index, block);
        self.pending_block_break = true;
    }

    fn on_start_tag(&mut self, tag: Tag) -> Option<RawKind> {
        if self.error.is_some() {
            return None;
        }
        let name: &str = &tag.name;
        let name = name.to_ascii_lowercase();
        if !self.drop_stack.is_empty() {
            if is_drop_content_tag(&name) {
                let raw = raw_kind_for(&name);
                self.drop_stack.push(name);
                return raw;
            }
            return None;
        }
        if is_ignored_void_tag(&name) {
            return None;
        }
        if blocked_tag(&name) || is_drop_content_tag(&name) {
            if is_drop_content_tag(&name) {
                let raw = raw_kind_for(&name);
                if tag.self_closing && raw.is_none() {
                    return None;
                }
                self.drop_stack.push(name);
                return raw;
            }
            // Ordinary blocked containers (form/video/audio) only lose their
            // active tag; their text remains so malformed clipboard markup
            // cannot silently truncate a paste.
            if tag.self_closing {
                return None;
            }
            self.frames
                .push(Frame::new(name.as_str(), FrameKind::Transparent));
            return None;
        }
        if self.in_pre() {
            if name == "code"
                && let Some(language) = code_language(&tag.attrs)
                && let Some(frame) = self
                    .frames
                    .iter_mut()
                    .rev()
                    .find(|frame| frame.kind == FrameKind::Pre)
            {
                frame.language = Some(language);
            }
            return None;
        }
        if self.frames.len() >= self.limits.max_depth {
            self.fail(HtmlPasteError::TooDeep);
            return None;
        }
        let allowed = supported_tag(&name)
            || matches!(
                name.as_str(),
                "html"
                    | "body"
                    | "head"
                    | "div"
                    | "span"
                    | "br"
                    | "hr"
                    | "img"
                    | "strong"
                    | "b"
                    | "em"
                    | "i"
                    | "del"
                    | "s"
                    | "strike"
                    | "mark"
                    | "code"
                    | "pre"
                    | "a"
                    | "p"
                    | "ul"
                    | "ol"
                    | "li"
                    | "blockquote"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "table"
                    | "thead"
                    | "tbody"
                    | "tfoot"
                    | "tr"
                    | "td"
                    | "th"
            );
        if !allowed {
            self.frames
                .push(Frame::new(name.as_str(), FrameKind::Transparent));
            return None;
        }
        match name.as_str() {
            "br" => {
                let top_index = self.top_index();
                if let Some(frame) = self.frames.get_mut(top_index) {
                    frame.pending_space = false;
                }
                let target = if self.in_table_cell() { " " } else { "\n" };
                self.push_bytes(top_index, target);
            }
            "hr" => self.append_block_to_top("---"),
            "img" => self.emit_image(&tag),
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "aside"
            | "nav" | "figure" | "figcaption" | "details" | "summary" | "dl" | "dt" | "dd"
            | "html" | "body" | "head" => {
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::BlockContainer));
            }
            "strong" | "b" => {
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::Format("**")));
            }
            "em" | "i" => {
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::Format("*")));
            }
            "del" | "s" | "strike" => {
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::Format("~~")));
            }
            "mark" => {
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::Format("==")));
            }
            "code" => self.frames.push(Frame::new(name.as_str(), FrameKind::Code)),
            "pre" => self.frames.push(Frame::new(name.as_str(), FrameKind::Pre)),
            "a" => {
                let mut frame = Frame::new(name.as_str(), FrameKind::Link);
                frame.link_url = attr_value(&tag.attrs, "href")
                    .and_then(|value| sanitize_url(value, true, false));
                self.frames.push(frame);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name
                    .as_bytes()
                    .get(1)
                    .copied()
                    .unwrap_or(b'1')
                    .saturating_sub(b'0')
                    .clamp(1, 6);
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::Heading(level)));
            }
            "ul" | "ol" => {
                self.frames.push(Frame::new(
                    name.clone(),
                    FrameKind::List {
                        ordered: name == "ol",
                        next: 1,
                    },
                ));
            }
            "li" => {
                let list_index = self
                    .frames
                    .iter()
                    .rposition(|frame| matches!(frame.kind, FrameKind::List { .. }));
                let depth = self
                    .frames
                    .iter()
                    .filter(|frame| matches!(frame.kind, FrameKind::List { .. }))
                    .count()
                    .saturating_sub(1);
                let mut marker = String::new();
                if let Some(index) = list_index {
                    let indent = "  ".repeat(depth);
                    if let Some(frame) = self.frames.get_mut(index)
                        && let FrameKind::List { ordered, next } = &mut frame.kind
                    {
                        if *ordered {
                            let current = *next;
                            marker = format!("{indent}{current}. ");
                            *next = next.saturating_add(1);
                        } else {
                            marker = format!("{indent}- ");
                        }
                    }
                }
                let mut frame = Frame::new(name.as_str(), FrameKind::ListItem);
                frame.marker = marker;
                self.frames.push(frame);
            }
            "blockquote" => self
                .frames
                .push(Frame::new(name.as_str(), FrameKind::BlockQuote)),
            "table" => self
                .frames
                .push(Frame::new(name.as_str(), FrameKind::Table)),
            "thead" | "tbody" | "tfoot" => {
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::Transparent));
            }
            "tr" => self
                .frames
                .push(Frame::new(name.as_str(), FrameKind::TableRow)),
            "td" | "th" => {
                self.table_cells = self.table_cells.saturating_add(1);
                if self.table_cells > self.limits.max_table_cells {
                    self.fail(HtmlPasteError::TableTooLarge);
                    return None;
                }
                self.frames
                    .push(Frame::new(name.as_str(), FrameKind::TableCell));
            }
            _ => self
                .frames
                .push(Frame::new(name.as_str(), FrameKind::Transparent)),
        }
        None
    }

    fn emit_image(&mut self, tag: &Tag) {
        let Some(src) =
            attr_value(&tag.attrs, "src").and_then(|value| sanitize_url(value, false, true))
        else {
            return;
        };
        let alt = attr_value(&tag.attrs, "alt").unwrap_or("");
        let rendered = format!(
            "![{}]({})",
            escape_markdown_link_label(alt),
            escape_markdown_destination(&src)
        );
        self.append_inline_to_top(&rendered);
    }
}

#[cfg(test)]
#[path = "../../tests/unit/html/paste.rs"]
mod tests;

mod closing_tags;
pub use closing_tags::*;
