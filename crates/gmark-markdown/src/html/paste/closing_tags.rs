// @author kongweiguang

use super::*;

impl Converter {
    pub(super) fn on_end_tag(&mut self, tag: Tag) {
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

    pub(super) fn pop_and_close(&mut self) {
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

    pub(super) fn finish(mut self) -> Result<String, HtmlPasteError> {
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

pub(super) fn normalize_whitespace(raw: &str) -> String {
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

pub(super) fn escape_markdown_text(text: &str) -> String {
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

pub(super) fn wrap_format(content: &str, marker: &str) -> String {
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

pub(super) fn max_run_of(value: &str, needle: char) -> usize {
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

pub(super) fn format_code_span(raw: &str) -> String {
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

pub(super) fn format_code_block(content: &str, language: Option<&str>) -> String {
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

pub(super) fn format_table_rows(rows: &[Vec<String>]) -> String {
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

pub(super) fn raw_kind_for(tag: &str) -> Option<RawKind> {
    match tag {
        "script" => Some(RawKind::ScriptData),
        "style" | "xmp" | "iframe" | "noembed" | "noframes" => Some(RawKind::Rawtext),
        "title" | "textarea" => Some(RawKind::Rcdata),
        _ => None,
    }
}

pub(super) fn is_drop_content_tag(name: &str) -> bool {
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

pub(super) fn is_ignored_void_tag(name: &str) -> bool {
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

pub(super) fn attr_value<'a>(attrs: &'a [html5ever::Attribute], name: &str) -> Option<&'a str> {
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

pub(super) fn code_language(attrs: &[html5ever::Attribute]) -> Option<String> {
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

pub(super) fn sanitize_url(raw: &str, allow_mailto: bool, image_only_http: bool) -> Option<String> {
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

pub(super) struct Sink {
    pub(super) converter: RefCell<Converter>,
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
