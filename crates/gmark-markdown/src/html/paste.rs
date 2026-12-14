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

    fn on_end_tag(&mut self, tag: Tag) {
        if self.error.is_some() {
            return;
        }
        let name: &str = &tag.name;
        let name = name.to_ascii_lowercase();
        if !self.drop_stack.is_empty() {
            if self
                .drop_stack
                .last()
                .is_some_and(|open| open.eq_ignore_ascii_case(&name))
            {
                self.drop_stack.pop();
            }
            return;
        }
        if self.in_pre() {
            if name == "pre" {
                self.pop_and_close();
            }
            return;
        }
        let Some(index) = self
            .frames
            .iter()
            .rposition(|frame| frame.name.eq_ignore_ascii_case(&name))
        else {
            return;
        };
        while self.frames.len().saturating_sub(1) > index {
            self.pop_and_close();
            if self.error.is_some() {
                return;
            }
        }
        self.pop_and_close();
    }

    fn pop_and_close(&mut self) {
        let Some(frame) = self.pop_frame() else {
            return;
        };
        match frame.kind {
            FrameKind::Root => {
                self.frames.push(frame);
            }
            FrameKind::BlockContainer => {
                self.append_block_to_top(&frame.buffer);
            }
            FrameKind::Transparent => {
                if frame.buffer.contains('\n') {
                    self.append_block_to_top(&frame.buffer);
                } else {
                    self.append_inline_to_top(&frame.buffer);
                }
            }
            FrameKind::Format(marker) => {
                let wrapped = wrap_format(&frame.buffer, marker);
                self.append_inline_to_top(&wrapped);
            }
            FrameKind::Link => {
                let label = frame.buffer.trim();
                if label.is_empty() {
                    return;
                }
                if let Some(url) = frame.link_url.as_deref() {
                    let rendered = format!("[{}]({})", label, escape_markdown_destination(url));
                    self.append_inline_to_top(&rendered);
                } else {
                    self.append_inline_to_top(label);
                }
            }
            FrameKind::Code => {
                let code = format_code_span(&frame.buffer);
                self.append_inline_to_top(&code);
            }
            FrameKind::Pre => {
                let content = frame.buffer.trim_matches('\n');
                let block = format_code_block(content, frame.language.as_deref());
                self.append_block_to_top(&block);
            }
            FrameKind::Heading(level) => {
                let content = frame.buffer.trim().replace('\n', " ");
                if !content.is_empty() {
                    let block = format!("{} {content}", "#".repeat(level as usize));
                    self.append_block_to_top(&block);
                }
            }
            FrameKind::List { .. } => {
                let content = frame.buffer.trim();
                if !content.is_empty() {
                    self.append_block_to_top(content);
                }
            }
            FrameKind::ListItem => {
                let content = frame.buffer.trim();
                let marker = frame.marker.as_str();
                let rendered = if content.is_empty() {
                    marker.trim_end().to_owned()
                } else {
                    let mut lines = content.lines();
                    let first = lines.next().unwrap_or("");
                    let mut output = format!("{marker}{first}");
                    for line in lines {
                        if line.is_empty() {
                            output.push('\n');
                        } else {
                            output.push_str("\n  ");
                            output.push_str(line);
                        }
                    }
                    output
                };
                let mut appended_to_list = false;
                if let Some(parent) = self
                    .frames
                    .iter_mut()
                    .rev()
                    .find(|frame| matches!(frame.kind, FrameKind::List { .. }))
                {
                    parent.pending_space = false;
                    if !parent.buffer.is_empty() {
                        parent.buffer.push('\n');
                    }
                    parent.buffer.push_str(&rendered);
                    appended_to_list = true;
                }
                if appended_to_list {
                    self.total_live_bytes = self
                        .total_live_bytes
                        .saturating_add(rendered.len().saturating_add(1));
                    self.merge_work_bytes = self
                        .merge_work_bytes
                        .saturating_add(rendered.len().saturating_add(1));
                } else {
                    self.append_block_to_top(&rendered);
                }
            }
            FrameKind::BlockQuote => {
                let content = frame.buffer.trim();
                if !content.is_empty() {
                    let quoted = content
                        .lines()
                        .map(|line| {
                            if line.is_empty() {
                                ">".to_owned()
                            } else {
                                format!("> {line}")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.append_block_to_top(&quoted);
                }
            }
            FrameKind::Table => {
                let rendered = format_table_rows(&frame.rows);
                if !rendered.is_empty() {
                    self.append_block_to_top(&rendered);
                }
            }
            FrameKind::TableRow => {
                if let Some(table) = self
                    .frames
                    .iter_mut()
                    .rev()
                    .find(|frame| frame.kind == FrameKind::Table)
                {
                    table.rows.push(frame.cells);
                }
            }
            FrameKind::TableCell => {
                let rendered = frame
                    .buffer
                    .trim()
                    .replace(['\r', '\n'], " ")
                    .replace('|', "\\|");
                if let Some(row) = self
                    .frames
                    .iter_mut()
                    .rev()
                    .find(|frame| frame.kind == FrameKind::TableRow)
                {
                    row.cells.push(rendered);
                }
            }
        }
    }

    fn finish(mut self) -> Result<String, HtmlPasteError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if !self.drop_stack.is_empty() {
            return Err(HtmlPasteError::UnclosedActiveContent);
        }
        while self.frames.len() > 1 {
            self.pop_and_close();
            if let Some(error) = self.error {
                return Err(error);
            }
        }
        let rendered = self
            .frames
            .first()
            .map(|frame| frame.buffer.trim())
            .unwrap_or("");
        if rendered.is_empty() {
            return Err(HtmlPasteError::Empty);
        }
        if rendered.len() > self.limits.max_output_bytes {
            return Err(HtmlPasteError::OutputTooLarge);
        }
        Ok(rendered.to_owned())
    }
}

fn normalize_whitespace(raw: &str) -> String {
    let mut output = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !in_space {
                output.push(' ');
                in_space = true;
            }
        } else {
            output.push(ch);
            in_space = false;
        }
    }
    output
}

fn escape_markdown_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut at_line_start = true;
    while let Some(ch) = chars.next() {
        if at_line_start && matches!(ch, '#' | '-' | '+') {
            output.push('\\');
        }
        match ch {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '$' => {
                output.push('\\');
                output.push(ch);
            }
            '!' if chars.peek() == Some(&'[') => output.push_str("\\!"),
            _ => output.push(ch),
        }
        at_line_start = ch == '\n';
    }
    output
}

/// Escapes plain-text link/image labels without allowing active Markdown/HTML.
pub fn escape_markdown_link_label(value: &str) -> String {
    let mut normalized = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\r' | '\n') {
            normalized.push(' ');
        } else {
            normalized.push(ch);
        }
    }
    escape_markdown_text(&normalized)
}

/// Escapes a Markdown destination, wrapping whitespace/parenthesis cases.
pub fn escape_markdown_destination(value: &str) -> String {
    if value
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '(' | ')' | '"'))
    {
        format!(
            "<{}>",
            value
                .replace('\\', "\\\\")
                .replace('<', "\\<")
                .replace('>', "\\>")
        )
    } else {
        value
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
            .replace('<', "\\<")
            .replace('>', "\\>")
    }
}

fn wrap_format(content: &str, marker: &str) -> String {
    if content.trim().is_empty() {
        return content.to_owned();
    }
    let trimmed_start = content.trim_start();
    let leading_len = content.len().saturating_sub(trimmed_start.len());
    let trimmed_end = content.trim_end();
    let trailing_len = content.len().saturating_sub(trimmed_end.len());
    let middle_end = content.len().saturating_sub(trailing_len);
    let Some(middle) = content.get(leading_len..middle_end) else {
        return content.to_owned();
    };
    if middle.is_empty() {
        return content.to_owned();
    }
    let leading = content.get(..leading_len).unwrap_or("");
    let trailing = content.get(middle_end..).unwrap_or("");
    format!("{leading}{marker}{middle}{marker}{trailing}")
}

fn max_run_of(value: &str, needle: char) -> usize {
    let mut max_run = 0usize;
    let mut current = 0usize;
    for ch in value.chars() {
        if ch == needle {
            current = current.saturating_add(1);
            max_run = max_run.max(current);
        } else {
            current = 0;
        }
    }
    max_run
}

fn format_code_span(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let max_run = max_run_of(&collapsed, '`');
    let fence = "`".repeat(max_run.saturating_add(1));
    if collapsed.starts_with('`') || collapsed.ends_with('`') {
        format!("{fence} {collapsed} {fence}")
    } else {
        format!("{fence}{collapsed}{fence}")
    }
}

fn format_code_block(content: &str, language: Option<&str>) -> String {
    let max_run = max_run_of(content, '`');
    let fence = "`".repeat(max_run.saturating_add(1).max(3));
    let mut output = String::new();
    output.push_str(&fence);
    if let Some(language) = language {
        output.push_str(language);
    }
    output.push('\n');
    output.push_str(content);
    if !content.is_empty() && !content.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(&fence);
    output
}

fn format_table_rows(rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return String::new();
    }
    let mut output = String::new();
    for (row_index, row) in rows.iter().enumerate() {
        output.push('|');
        for column in 0..width {
            let cell = row.get(column).map(String::as_str).unwrap_or("");
            output.push(' ');
            output.push_str(cell);
            output.push(' ');
            output.push('|');
        }
        if row_index == 0 {
            output.push('\n');
            for _ in 0..width {
                output.push_str("| --- ");
            }
            output.push('|');
        }
        if row_index + 1 < rows.len() {
            output.push('\n');
        }
    }
    output
}

fn raw_kind_for(tag: &str) -> Option<RawKind> {
    match tag {
        "script" => Some(RawKind::ScriptData),
        "style" | "xmp" | "iframe" | "noembed" | "noframes" => Some(RawKind::Rawtext),
        "title" | "textarea" => Some(RawKind::Rcdata),
        _ => None,
    }
}

fn is_drop_content_tag(name: &str) -> bool {
    matches!(
        name,
        "script"
            | "style"
            | "iframe"
            | "object"
            | "svg"
            | "math"
            | "template"
            | "noscript"
            | "noframes"
            | "noembed"
            | "canvas"
            | "video"
            | "audio"
            | "applet"
            | "title"
            | "textarea"
            | "xmp"
    )
}

fn is_ignored_void_tag(name: &str) -> bool {
    matches!(
        name,
        "base"
            | "link"
            | "meta"
            | "input"
            | "embed"
            | "param"
            | "source"
            | "track"
            | "area"
            | "keygen"
            | "col"
            | "wbr"
    )
}

fn attr_value<'a>(attrs: &'a [html5ever::Attribute], name: &str) -> Option<&'a str> {
    attrs.iter().find_map(|attr| {
        let local: &str = &attr.name.local;
        if local.eq_ignore_ascii_case(name) {
            let value: &str = &attr.value;
            Some(value)
        } else {
            None
        }
    })
}

fn code_language(attrs: &[html5ever::Attribute]) -> Option<String> {
    let class = attr_value(attrs, "class")?;
    for token in class.split_whitespace() {
        let candidate = token
            .strip_prefix("language-")
            .or_else(|| token.strip_prefix("lang-"));
        let Some(candidate) = candidate else {
            continue;
        };
        if !candidate.is_empty()
            && candidate.len() <= 32
            && candidate.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'+' | b'#' | b'.')
            })
        {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn sanitize_url(raw: &str, allow_mailto: bool, image_only_http: bool) -> Option<String> {
    let value = raw.trim();
    if value.is_empty()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if dangerous_url_attribute("href", value)
        || ["javascript:", "vbscript:", "data:", "file:", "blob:"]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
    {
        return None;
    }
    let colon = value.find(':');
    let scheme_candidate = colon.and_then(|colon_index| {
        let before = value.get(..colon_index)?;
        if before.contains(['/', '?', '#']) {
            return None;
        }
        Some((before.to_ascii_lowercase(), colon_index))
    });
    if let Some((scheme, colon_index)) = scheme_candidate {
        let valid_scheme = !scheme.is_empty()
            && scheme.bytes().enumerate().all(|(index, byte)| {
                byte.is_ascii_alphabetic()
                    || (index > 0 && byte.is_ascii_digit())
                    || matches!(byte, b'+' | b'-' | b'.')
            });
        if !valid_scheme {
            return None;
        }
        if matches!(scheme.as_str(), "http" | "https") {
            return Some(value.to_owned());
        }
        if !image_only_http && allow_mailto && scheme == "mailto" {
            let address = value.get(colon_index.saturating_add(1)..).unwrap_or("");
            return (!address.is_empty() && address.contains('@')).then_some(value.to_owned());
        }
        return None;
    }
    if image_only_http || value.starts_with("//") {
        return None;
    }
    Some(value.to_owned())
}

struct Sink {
    converter: RefCell<Converter>,
}

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<Self::Handle> {
        let mut converter = self.converter.borrow_mut();
        converter.token_count = converter.token_count.saturating_add(1);
        if converter.token_count > converter.limits.max_tokens {
            converter.fail(HtmlPasteError::TooManyTokens);
            return TokenSinkResult::Continue;
        }
        let raw_kind = match token {
            Token::ParseError(_)
            | Token::EOFToken
            | Token::DoctypeToken(_)
            | Token::CommentToken(_)
            | Token::NullCharacterToken => None,
            Token::CharacterTokens(text) => {
                converter.on_text(&text);
                None
            }
            Token::TagToken(tag) => match tag.kind {
                TagKind::StartTag => converter.on_start_tag(tag),
                TagKind::EndTag => {
                    converter.on_end_tag(tag);
                    None
                }
            },
        };
        match raw_kind {
            Some(kind) => TokenSinkResult::RawData(kind),
            None => TokenSinkResult::Continue,
        }
    }
}

/// Converts an already validated UTF-8 HTML fragment into safe Markdown using
/// a bounded html5ever token stream and the shared HTML tag/URL whitelist.
pub fn html_fragment_to_markdown(
    input: &str,
    limits: HtmlPasteLimits,
) -> Result<String, HtmlPasteError> {
    if input.len() > limits.max_input_bytes {
        return Err(HtmlPasteError::InputTooLarge);
    }
    if input.trim().is_empty() {
        return Err(HtmlPasteError::Empty);
    }
    let tokenizer = Tokenizer::new(
        Sink {
            converter: RefCell::new(Converter::new(limits)),
        },
        TokenizerOpts::default(),
    );
    let queue = BufferQueue::default();
    let mut start = 0usize;
    while start < input.len() {
        let mut end = start
            .saturating_add(HTML_PASTE_CHUNK_BYTES)
            .min(input.len());
        while end < input.len() && !input.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        if end == start {
            end = input
                .get(start..)
                .and_then(|rest| rest.chars().next())
                .map(|ch| start.saturating_add(ch.len_utf8()))
                .unwrap_or(input.len());
        }
        if let Some(chunk) = input.get(start..end) {
            queue.push_back(StrTendril::from_slice(chunk));
        }
        let _ = tokenizer.feed(&queue);
        if tokenizer.sink.converter.borrow().error.is_some() {
            break;
        }
        start = end;
    }
    let failed = tokenizer.sink.converter.borrow().error.is_some();
    if !failed {
        tokenizer.end();
    }
    let converter = tokenizer.sink.converter.into_inner();
    converter.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_common_markup_without_dom() {
        let source = "<h2>Title</h2><p>Hello <em>there</em><br>line</p><ul><li>One</li><li>Two</li></ul><blockquote><p>Quote</p></blockquote><pre><code class=\"language-rust\">fn main() {}</code></pre><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>";
        let rendered = html_fragment_to_markdown(source, HtmlPasteLimits::default());
        assert_eq!(
            rendered,
            Ok("## Title\n\nHello *there*\nline\n\n- One\n- Two\n\n> Quote\n\n```rust\nfn main() {}\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2 |".to_owned())
        );
    }

    #[test]
    fn blocked_void_and_self_closing_tags_do_not_swallow_following_content() {
        let source = "<meta charset=\"utf-8\"><base href=\"https://evil.test/\"><svg/><form><p>drop</p></form><p>Kept</p>";
        assert_eq!(
            html_fragment_to_markdown(source, HtmlPasteLimits::default()),
            Ok("drop\n\nKept".to_owned())
        );
        assert_eq!(
            html_fragment_to_markdown("<p>a</p><form><p>b", HtmlPasteLimits::default()),
            Ok("a\n\nb".to_owned())
        );
        assert_eq!(
            html_fragment_to_markdown("<p>a</p><script>unclosed", HtmlPasteLimits::default()),
            Err(HtmlPasteError::UnclosedActiveContent)
        );
    }

    #[test]
    fn drops_scripts_and_unsafe_links() {
        let source = "<script>evil()</script><p>Hello <a href=\"javascript:alert(1)\">bad</a> <a href=\"https://safe.test/x\">safe</a></p><img src=\"data:image/png;base64,AAAA\" alt=\"x\">";
        let rendered = html_fragment_to_markdown(source, HtmlPasteLimits::default());
        assert_eq!(
            rendered,
            Ok("Hello bad [safe](https://safe.test/x)".to_owned())
        );
    }

    #[test]
    fn enforces_token_depth_and_output_budgets() {
        let source = "<b><b><b><b>x</b></b></b></b>";
        let limits = HtmlPasteLimits {
            max_depth: 3,
            ..HtmlPasteLimits::default()
        };
        assert_eq!(
            html_fragment_to_markdown(source, limits),
            Err(HtmlPasteError::TooDeep)
        );
        let output_limits = HtmlPasteLimits {
            max_output_bytes: 4,
            ..HtmlPasteLimits::default()
        };
        assert_eq!(
            html_fragment_to_markdown("<p>Hello</p>", output_limits),
            Err(HtmlPasteError::OutputTooLarge)
        );
        let token_limits = HtmlPasteLimits {
            max_tokens: 2,
            ..HtmlPasteLimits::default()
        };
        assert_eq!(
            html_fragment_to_markdown("<p>Hello</p>", token_limits),
            Err(HtmlPasteError::TooManyTokens)
        );
    }

    #[test]
    fn escapes_text_and_preserves_safe_links() {
        let source = "<p>Hello <a href=\"./doc.md\">doc</a> <a href=\"mailto:user@example.com\">mail</a> <img src=\"https://cdn.test/a.png\" alt=\"A <b>\"></p>";
        let rendered = html_fragment_to_markdown(source, HtmlPasteLimits::default());
        assert_eq!(
            rendered,
            Ok("Hello [doc](./doc.md) [mail](mailto:user@example.com) ![A \\<b\\>](https://cdn.test/a.png)".to_owned())
        );
    }
}
