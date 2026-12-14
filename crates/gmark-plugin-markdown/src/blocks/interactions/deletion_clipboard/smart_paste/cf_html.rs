// @author kongweiguang

//! Bounded Windows CF_HTML ("HTML Format") header parsing and fragment slicing.
//!
//! The clipboard payload is untrusted bytes: every offset is validated against
//! the same byte snapshot before slicing, header scanning never reads past a
//! small fixed prefix, and UTF-8 boundaries are enforced so a malformed payload
//! falls back to the caller's plain-text snapshot instead of panicking.

const MAX_CF_HTML_HEADER_BYTES: usize = 16 * 1024;
const MAX_CF_HTML_HEADER_LINES: usize = 64;
const MAX_OFFSET_DIGITS: usize = 16;

/// Why a CF_HTML byte payload could not be safely reduced to its fragment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CfHtmlError {
    TooLarge,
    HeaderTooLarge,
    InvalidHeader,
    MissingKey,
    InvalidNumber,
    InvalidRange,
    NotUtf8,
}

#[derive(Default)]
struct HeaderOffsets {
    version_seen: bool,
    start_html: Option<usize>,
    end_html: Option<usize>,
    start_fragment: Option<usize>,
    end_fragment: Option<usize>,
}

/// Validates the CF_HTML header and returns the exact UTF-8 fragment slice.
///
/// A fixed header scan bound plus checked decimal arithmetic prevents a crafted
/// offset or an unterminated header from causing unbounded scans or stale
/// cross-snapshot reads. All four HTML/fragment offsets are required because
/// the Windows format uses them as a mutually consistent range declaration.
pub(super) fn extract_fragment(bytes: &[u8], max_input_bytes: usize) -> Result<&str, CfHtmlError> {
    if bytes.len() > max_input_bytes {
        return Err(CfHtmlError::TooLarge);
    }

    let header_end = find_header_end(bytes)?;
    let header_bytes = bytes.get(..header_end).ok_or(CfHtmlError::InvalidHeader)?;
    let header_text = std::str::from_utf8(header_bytes).map_err(|_| CfHtmlError::InvalidHeader)?;
    let offsets = parse_header_fields(header_text)?;

    let start_html = offsets.start_html.ok_or(CfHtmlError::MissingKey)?;
    let end_html = offsets.end_html.ok_or(CfHtmlError::MissingKey)?;
    let start_fragment = offsets.start_fragment.ok_or(CfHtmlError::MissingKey)?;
    let end_fragment = offsets.end_fragment.ok_or(CfHtmlError::MissingKey)?;

    if start_html < header_end
        || start_html > end_html
        || end_html > bytes.len()
        || start_fragment < start_html
        || end_fragment > end_html
        || start_fragment >= end_fragment
    {
        return Err(CfHtmlError::InvalidRange);
    }

    let fragment_bytes = bytes
        .get(start_fragment..end_fragment)
        .ok_or(CfHtmlError::InvalidRange)?;
    std::str::from_utf8(fragment_bytes).map_err(|_| CfHtmlError::NotUtf8)
}

/// Finds the end of the CF_HTML header without scanning the payload.
///
/// Windows payloads may place the HTML body directly after the last header
/// line instead of inserting a blank line, so the scan stops at the first blank
/// line, the first non-field line, or the declared `StartHTML` offset. The
/// search stays capped to a small header window so plain text beginning with
/// `Version:` cannot force a full-buffer scan before falling back.
fn find_header_end(bytes: &[u8]) -> Result<usize, CfHtmlError> {
    let search_limit = bytes.len().min(MAX_CF_HTML_HEADER_BYTES);
    let window = bytes
        .get(..search_limit)
        .ok_or(CfHtmlError::InvalidHeader)?;
    let mut line_start = 0usize;
    let mut line_count = 0usize;
    let mut start_html_hint: Option<usize> = None;

    while line_start < window.len() {
        if let Some(hint) = start_html_hint
            && line_start >= hint
        {
            return Ok(hint);
        }
        let relative_newline = window
            .get(line_start..)
            .and_then(|rest| rest.iter().position(|byte| *byte == b'\n'));
        let Some(relative_newline) = relative_newline else {
            if bytes.len() <= MAX_CF_HTML_HEADER_BYTES {
                return Ok(bytes.len());
            }
            return Err(CfHtmlError::HeaderTooLarge);
        };
        let newline = line_start.saturating_add(relative_newline);
        let mut line_end = newline;
        if line_end > line_start && window.get(line_end.saturating_sub(1)) == Some(&b'\r') {
            line_end = line_end.saturating_sub(1);
        }
        let line = window.get(line_start..line_end).unwrap_or(&[]);
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(newline.saturating_add(1));
        }
        let Some(colon) = line.iter().position(|byte| *byte == b':') else {
            return Ok(line_start);
        };
        let key = trim_ascii_bytes(line.get(..colon).unwrap_or(&[]));
        let looks_like_header_key = !key.is_empty()
            && key
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_'));
        if !looks_like_header_key {
            return Ok(line_start);
        }
        if key.eq_ignore_ascii_case(b"StartHTML")
            && let Some(value) = line.get(colon.saturating_add(1)..)
            && let Ok(text) = std::str::from_utf8(trim_ascii_bytes(value))
            && let Ok(offset) = parse_offset(text)
            && offset <= bytes.len()
        {
            start_html_hint = Some(offset);
        }
        line_count = line_count.saturating_add(1);
        if line_count > MAX_CF_HTML_HEADER_LINES {
            return Err(CfHtmlError::HeaderTooLarge);
        }
        line_start = newline.saturating_add(1);
    }

    if bytes.len() > MAX_CF_HTML_HEADER_BYTES {
        Err(CfHtmlError::HeaderTooLarge)
    } else {
        Ok(bytes.len())
    }
}

/// Trims ASCII whitespace from both ends of a bounded header byte slice.
fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Parses the fixed-width header fields with duplicate-key rejection.
///
/// Header fields are trimmed as ASCII text; unknown fields such as `SourceURL`
/// are ignored because only the explicitly validated fragment range is used.
fn parse_header_fields(header_text: &str) -> Result<HeaderOffsets, CfHtmlError> {
    let mut offsets = HeaderOffsets::default();
    let mut saw_any_line = false;

    for raw_line in header_text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            break;
        }
        saw_any_line = true;
        let (raw_key, raw_value) = line.split_once(':').ok_or(CfHtmlError::InvalidHeader)?;
        let key = raw_key.trim();
        let value = raw_value.trim();
        if key.is_empty() {
            return Err(CfHtmlError::InvalidHeader);
        }
        match key.to_ascii_lowercase().as_str() {
            "version" => {
                if offsets.version_seen || !is_supported_version(value) {
                    return Err(CfHtmlError::InvalidHeader);
                }
                offsets.version_seen = true;
            }
            "starthtml" => {
                set_unique_offset(&mut offsets.start_html, value)?;
            }
            "endhtml" => {
                set_unique_offset(&mut offsets.end_html, value)?;
            }
            "startfragment" => {
                set_unique_offset(&mut offsets.start_fragment, value)?;
            }
            "endfragment" => {
                set_unique_offset(&mut offsets.end_fragment, value)?;
            }
            _ => {}
        }
    }

    if !saw_any_line || !offsets.version_seen {
        return Err(CfHtmlError::InvalidHeader);
    }
    Ok(offsets)
}

/// Accepts a simple numeric dotted version so malformed headers fall back early.
fn is_supported_version(value: &str) -> bool {
    let Some((major, minor)) = value.split_once('.') else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && major.len().saturating_add(minor.len()) <= MAX_OFFSET_DIGITS
        && major.bytes().all(|byte| byte.is_ascii_digit())
        && minor.bytes().all(|byte| byte.is_ascii_digit())
}

/// Stores one required offset exactly once; duplicate keys are ambiguous.
fn set_unique_offset(slot: &mut Option<usize>, value: &str) -> Result<(), CfHtmlError> {
    if slot.is_some() {
        return Err(CfHtmlError::InvalidHeader);
    }
    *slot = Some(parse_offset(value)?);
    Ok(())
}

/// Parses an unsigned decimal offset with a length cap and checked arithmetic.
///
/// Negative values, signs, overflow, and overly long digit strings are rejected
/// instead of being truncated to a platform-sized integer.
fn parse_offset(value: &str) -> Result<usize, CfHtmlError> {
    if value.is_empty()
        || value.len() > MAX_OFFSET_DIGITS
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(CfHtmlError::InvalidNumber);
    }
    let mut parsed = 0usize;
    for byte in value.bytes() {
        let digit = usize::from(byte.saturating_sub(b'0'));
        parsed = parsed
            .checked_mul(10)
            .and_then(|current| current.checked_add(digit))
            .ok_or(CfHtmlError::InvalidNumber)?;
    }
    Ok(parsed)
}
