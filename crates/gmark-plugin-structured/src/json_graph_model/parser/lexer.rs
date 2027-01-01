// @author kongweiguang

use super::model::{StringToken, Token};
use super::*;
use crate::json_graph_model::{JsonGraphError, JsonValueKind};

impl<'a> GraphParser<'a> {
    pub(super) fn next_token(&mut self) -> Result<Token, JsonGraphError> {
        self.cursor.skip_whitespace()?;
        let start = self.cursor.position();
        let Some(byte) = self.cursor.bump()? else {
            return Ok(Token::Eof(start));
        };
        match byte {
            b'{' => Ok(Token::ObjectStart(start)),
            b'}' => Ok(Token::ObjectEnd(self.cursor.position())),
            b'[' => Ok(Token::ArrayStart(start)),
            b']' => Ok(Token::ArrayEnd(self.cursor.position())),
            b':' => Ok(Token::Colon(start)),
            b',' => Ok(Token::Comma(start)),
            b'"' => self.read_string(start).map(Token::String),
            b't' => self.read_literal(start, b"rue", "true", JsonValueKind::Boolean),
            b'f' => self.read_literal(start, b"alse", "false", JsonValueKind::Boolean),
            b'n' => self.read_literal(start, b"ull", "null", JsonValueKind::Null),
            b'-' | b'0'..=b'9' => self.read_number(start, byte),
            _ => Err(self.invalid(start, "invalid JSON token")),
        }
    }

    fn read_literal(
        &mut self,
        start: u64,
        tail: &[u8],
        display: &str,
        kind: JsonValueKind,
    ) -> Result<Token, JsonGraphError> {
        for expected in tail {
            if self.cursor.bump()? != Some(*expected) {
                return Err(self.invalid(self.cursor.position(), "invalid JSON literal"));
            }
        }
        Ok(Token::Scalar {
            start,
            end: self.cursor.position(),
            display: display.to_owned(),
            kind,
        })
    }

    fn read_string(&mut self, start: u64) -> Result<StringToken, JsonGraphError> {
        let max_raw_bytes = DISPLAY_TEXT_BYTES * 4;
        let mut raw = vec![b'"'];
        let mut truncated = false;
        let mut escaped = false;
        loop {
            let Some(byte) = self.cursor.bump()? else {
                return Err(self.invalid(start, "unterminated string"));
            };
            if !truncated {
                if raw.len() < max_raw_bytes {
                    raw.push(byte);
                } else {
                    truncated = true;
                }
            }
            if escaped {
                if byte == b'u' {
                    for _ in 0..4 {
                        let Some(hex) = self.cursor.bump()? else {
                            return Err(self.invalid(start, "unterminated unicode escape"));
                        };
                        if !hex.is_ascii_hexdigit() {
                            return Err(
                                self.invalid(self.cursor.position() - 1, "invalid unicode escape")
                            );
                        }
                        if !truncated {
                            if raw.len() < max_raw_bytes {
                                raw.push(hex);
                            } else {
                                truncated = true;
                            }
                        }
                    }
                } else if !matches!(byte, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
                    return Err(self.invalid(self.cursor.position() - 1, "invalid string escape"));
                }
                escaped = false;
                continue;
            }
            match byte {
                b'\\' => escaped = true,
                b'"' => break,
                0x00..=0x1f => {
                    return Err(
                        self.invalid(self.cursor.position() - 1, "control character in string")
                    );
                }
                _ => {}
            }
        }
        let display = decode_bounded_string_prefix(raw, truncated)
            .ok_or_else(|| self.invalid(start, "invalid Unicode string escape"))?;
        Ok(StringToken {
            start,
            end: self.cursor.position(),
            display: truncate_display(display),
        })
    }

    /// Skip any JSON string with zero heap allocation while still fully validating escape sequences and unterminated control characters.
    pub(super) fn skip_string(&mut self, start: u64) -> Result<(), JsonGraphError> {
        loop {
            self.cursor.skip_plain_string_bytes()?;
            let Some(byte) = self.cursor.bump()? else {
                return Err(self.invalid(start, "unterminated string"));
            };
            match byte {
                b'"' => return Ok(()),
                b'\\' => self.skip_string_escape(start)?,
                0x00..=0x1f => {
                    return Err(
                        self.invalid(self.cursor.position() - 1, "control character in string")
                    );
                }
                _ => {}
            }
        }
    }

    fn skip_string_escape(&mut self, start: u64) -> Result<(), JsonGraphError> {
        let Some(escaped) = self.cursor.bump()? else {
            return Err(self.invalid(start, "unterminated string"));
        };
        if escaped == b'u' {
            for _ in 0..4 {
                let Some(hex) = self.cursor.bump()? else {
                    return Err(self.invalid(start, "unterminated unicode escape"));
                };
                if !hex.is_ascii_hexdigit() {
                    return Err(self.invalid(self.cursor.position() - 1, "invalid unicode escape"));
                }
            }
            return Ok(());
        }
        if !matches!(
            escaped,
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't'
        ) {
            return Err(self.invalid(self.cursor.position() - 1, "invalid string escape"));
        }
        Ok(())
    }

    /// Skip literals (`true`/`false`/`null`) with zero heap allocation, preserving exact error offsets.
    pub(super) fn skip_literal(&mut self, tail: &[u8]) -> Result<(), JsonGraphError> {
        for expected in tail {
            if self.cursor.bump()? != Some(*expected) {
                return Err(self.invalid(self.cursor.position(), "invalid JSON literal"));
            }
        }
        Ok(())
    }

    /// Skip JSON numbers with zero heap allocation, fully validating RFC 8259 syntax without materializing a text buffer.
    pub(super) fn skip_number(&mut self, start: u64, first: u8) -> Result<(), JsonGraphError> {
        let first_digit = if first == b'-' {
            let Some(digit) = self.cursor.bump()? else {
                return Err(self.invalid(start, "number is missing an integer part"));
            };
            if !digit.is_ascii_digit() {
                return Err(self.invalid(self.cursor.position() - 1, "invalid number"));
            }
            digit
        } else {
            first
        };
        if first_digit == b'0'
            && self
                .cursor
                .peek()?
                .is_some_and(|byte| byte.is_ascii_digit())
        {
            return Err(self.invalid(self.cursor.position(), "leading zero in number"));
        }
        self.cursor.skip_ascii_digits()?;
        if self.cursor.peek()? == Some(b'.') {
            self.bump_required(start, "number ended after decimal point")?;
            if self.cursor.skip_ascii_digits()? == 0 {
                return Err(self.invalid(self.cursor.position(), "fraction is missing digits"));
            }
        }
        if self
            .cursor
            .peek()?
            .is_some_and(|byte| matches!(byte, b'e' | b'E'))
        {
            self.bump_required(start, "exponent ended unexpectedly")?;
            if self
                .cursor
                .peek()?
                .is_some_and(|byte| matches!(byte, b'+' | b'-'))
            {
                self.bump_required(start, "exponent sign has no digits")?;
            }
            if self.cursor.skip_ascii_digits()? == 0 {
                return Err(self.invalid(self.cursor.position(), "exponent is missing digits"));
            }
        }
        Ok(())
    }

    fn read_number(&mut self, start: u64, first: u8) -> Result<Token, JsonGraphError> {
        let mut bytes = vec![first];
        let mut push = |byte| {
            if bytes.len() < DISPLAY_TEXT_BYTES {
                bytes.push(byte);
            }
        };
        let first_digit = if first == b'-' {
            let Some(digit) = self.cursor.bump()? else {
                return Err(self.invalid(start, "number is missing an integer part"));
            };
            if !digit.is_ascii_digit() {
                return Err(self.invalid(self.cursor.position() - 1, "invalid number"));
            }
            push(digit);
            digit
        } else {
            first
        };
        if first_digit == b'0'
            && self
                .cursor
                .peek()?
                .is_some_and(|byte| byte.is_ascii_digit())
        {
            return Err(self.invalid(self.cursor.position(), "leading zero in number"));
        }
        while self
            .cursor
            .peek()?
            .is_some_and(|byte| byte.is_ascii_digit())
        {
            push(self.bump_required(start, "number ended unexpectedly")?);
        }
        if self.cursor.peek()? == Some(b'.') {
            push(self.bump_required(start, "number ended after decimal point")?);
            if !self
                .cursor
                .peek()?
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                return Err(self.invalid(self.cursor.position(), "fraction is missing digits"));
            }
            while self
                .cursor
                .peek()?
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                push(self.bump_required(start, "fraction ended unexpectedly")?);
            }
        }
        if self
            .cursor
            .peek()?
            .is_some_and(|byte| matches!(byte, b'e' | b'E'))
        {
            push(self.bump_required(start, "exponent ended unexpectedly")?);
            if self
                .cursor
                .peek()?
                .is_some_and(|byte| matches!(byte, b'+' | b'-'))
            {
                push(self.bump_required(start, "exponent sign has no digits")?);
            }
            if !self
                .cursor
                .peek()?
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                return Err(self.invalid(self.cursor.position(), "exponent is missing digits"));
            }
            while self
                .cursor
                .peek()?
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                push(self.bump_required(start, "exponent ended unexpectedly")?);
            }
        }
        let display = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Token::Scalar {
            start,
            end: self.cursor.position(),
            display,
            kind: JsonValueKind::Number,
        })
    }

    pub(super) fn invalid(&self, offset: u64, message: impl Into<String>) -> JsonGraphError {
        JsonGraphError::InvalidJson {
            offset,
            message: message.into(),
        }
    }

    fn bump_required(&mut self, offset: u64, message: &'static str) -> Result<u8, JsonGraphError> {
        self.cursor
            .bump()?
            .ok_or_else(|| JsonGraphError::InvalidJson {
                offset,
                message: message.to_owned(),
            })
    }
}

pub(super) fn token_offset(token: &Token) -> u64 {
    match token {
        Token::ObjectStart(offset)
        | Token::ArrayStart(offset)
        | Token::Colon(offset)
        | Token::Comma(offset)
        | Token::Eof(offset) => *offset,
        Token::ObjectEnd(offset) | Token::ArrayEnd(offset) => offset.saturating_sub(1),
        Token::String(value) => value.start,
        Token::Scalar { start, .. } => *start,
    }
}

pub(super) fn escape_pointer_segment(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

fn truncate_display(mut value: String) -> String {
    if value.chars().count() <= DISPLAY_TEXT_BYTES {
        return value;
    }
    value = value.chars().take(DISPLAY_TEXT_BYTES).collect();
    value.push('…');
    value
}

/// Long strings are not materialized in full; when not truncated, a single `serde_json` call fully validates surrogate pairs,
/// and when truncated, a single-pass byte scan decodes the prefix and stops at a complete UTF-8/escape/surrogate-pair boundary, eliminating per-byte fallback retry loops.
fn decode_bounded_string_prefix(raw: Vec<u8>, truncated: bool) -> Option<String> {
    if !truncated {
        return serde_json::from_slice::<String>(&raw)
            .ok()
            .map(truncate_display);
    }
    let content = raw.get(1..).unwrap_or(&[]);
    Some(decode_truncated_json_string(content))
}

fn decode_truncated_json_string(content: &[u8]) -> String {
    let mut out = String::with_capacity(DISPLAY_TEXT_BYTES.min(content.len()).saturating_add(4));
    let mut char_count = 0usize;
    let mut i = 0usize;
    while i < content.len() && char_count < DISPLAY_TEXT_BYTES {
        let byte = content[i];
        if byte == b'\\' {
            let Some(&escaped) = content.get(i + 1) else {
                break;
            };
            let decoded = match escaped {
                b'"' => Some(('"', 2)),
                b'\\' => Some(('\\', 2)),
                b'/' => Some(('/', 2)),
                b'b' => Some(('\x08', 2)),
                b'f' => Some(('\x0c', 2)),
                b'n' => Some(('\n', 2)),
                b'r' => Some(('\r', 2)),
                b't' => Some(('\t', 2)),
                b'u' => {
                    let Some(hex_bytes) = content.get(i + 2..i + 6) else {
                        break;
                    };
                    let Some(hi) = parse_hex4(hex_bytes) else {
                        break;
                    };
                    if (0xD800..=0xDBFF).contains(&hi) {
                        if content.get(i + 6..i + 8) != Some(b"\\u") {
                            break;
                        }
                        let Some(lo_bytes) = content.get(i + 8..i + 12) else {
                            break;
                        };
                        let Some(lo) = parse_hex4(lo_bytes) else {
                            break;
                        };
                        if !(0xDC00..=0xDFFF).contains(&lo) {
                            break;
                        }
                        match char::decode_utf16([hi, lo]).next() {
                            Some(Ok(ch)) => Some((ch, 12)),
                            _ => break,
                        }
                    } else if (0xDC00..=0xDFFF).contains(&hi) {
                        break;
                    } else {
                        char::from_u32(u32::from(hi)).map(|ch| (ch, 6))
                    }
                }
                _ => None,
            };
            let Some((ch, advance)) = decoded else {
                break;
            };
            out.push(ch);
            char_count += 1;
            i += advance;
            continue;
        }
        if byte < 0x80 {
            let max_run = DISPLAY_TEXT_BYTES.saturating_sub(char_count);
            let rest = &content[i..];
            let run_end = rest
                .iter()
                .take(max_run)
                .position(|&b| b == b'\\' || b >= 0x80)
                .unwrap_or_else(|| rest.len().min(max_run));
            if let Ok(ascii) = std::str::from_utf8(&rest[..run_end]) {
                out.push_str(ascii);
                char_count += ascii.len();
            }
            i += run_end;
            continue;
        }
        // Multi-byte UTF-8: decode only up to the next escape or complete character boundary; stop immediately at a half sequence at the buffer tail.
        let rest = &content[i..];
        let end = rest.iter().position(|&b| b == b'\\').unwrap_or(rest.len());
        let chunk = &rest[..end];
        let (valid_slice, incomplete_tail) = match std::str::from_utf8(chunk) {
            Ok(s) => (s, false),
            Err(err) => {
                let valid = &chunk[..err.valid_up_to()];
                let s = std::str::from_utf8(valid).unwrap_or("");
                (s, err.error_len().is_none())
            }
        };
        if valid_slice.is_empty() {
            if incomplete_tail {
                break;
            }
            out.push(char::REPLACEMENT_CHARACTER);
            char_count += 1;
            i += 1;
            continue;
        }
        let mut consumed = 0usize;
        for ch in valid_slice.chars() {
            if char_count >= DISPLAY_TEXT_BYTES {
                break;
            }
            out.push(ch);
            char_count += 1;
            consumed += ch.len_utf8();
        }
        i += consumed;
        if incomplete_tail && consumed == valid_slice.len() {
            break;
        }
    }
    out.push('…');
    out
}

fn parse_hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() != 4 {
        return None;
    }
    let mut value = 0u16;
    for &b in bytes {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        value = (value << 4) | u16::from(digit);
    }
    Some(value)
}
