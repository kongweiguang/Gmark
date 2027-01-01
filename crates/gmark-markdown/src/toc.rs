// @author kongweiguang

//! Stable table-of-contents extraction from pure heading values.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::block::{Block, BlockKind};
use crate::source::SourceRange;

/// A single heading entry suitable for a rendering or navigation adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TocEntry {
    /// Heading level from one through six.
    pub level: u8,
    /// Visible title without Markdown delimiters.
    pub title: String,
    /// Stable anchor ID, explicit when supplied by Markdown attributes.
    pub id: String,
    /// Exact heading range in the original source.
    pub source: SourceRange,
}

/// Pure table-of-contents value in depth-first document order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TableOfContents {
    /// Ordered heading entries.
    pub entries: Vec<TocEntry>,
}

impl TableOfContents {
    /// Collects all headings from blocks and nested structural children.
    pub fn from_blocks(blocks: &[Block]) -> Self {
        let mut entries = Vec::new();
        let mut used_ids = HashSet::<String>::new();
        collect_entries(blocks, &mut entries, &mut used_ids);
        Self { entries }
    }

    /// Looks up a TOC entry by its stable identifier.
    pub fn find(&self, id: &str) -> Option<&TocEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Returns whether no heading exists.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Allocates a unique anchor from `base`, reserving every emitted ID in
/// `used`. When `base` is taken, increments its trailing numeric suffix (or
/// starts at `-1`) until unused so `a`, `a`, `a-1` yields `a`, `a-1`, `a-2`
/// instead of duplicating `a-1`.
pub fn allocate_unique_slug(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let (stem, mut suffix) = split_trailing_numeric_suffix(base);
    loop {
        let candidate = format!("{stem}-{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn split_trailing_numeric_suffix(base: &str) -> (&str, usize) {
    if let Some((stem, digits)) = base.rsplit_once('-')
        && !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(value) = digits.parse::<usize>()
    {
        (stem, value.saturating_add(1))
    } else {
        (base, 1)
    }
}

/// Produces a predictable Unicode-preserving anchor slug.
pub fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for character in title.chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() || character == '_' {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character);
            pending_dash = false;
        } else if character.is_whitespace() || character == '-' {
            pending_dash = !slug.is_empty();
        }
    }
    if slug.is_empty() {
        "section".to_owned()
    } else {
        slug
    }
}

/// Percent-decode link path fragments or `#anchors` in a UTF-8-safe way; invalid or non-UTF-8 `%` escapes are preserved verbatim and never panic.
#[must_use]
pub fn percent_decode_link_component(input: &str) -> Cow<'_, str> {
    if !input.contains('%') {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut literal_start = 0usize;
    let mut index = 0usize;
    let mut decoded_any = false;
    let mut decoded_bytes = Vec::new();

    while index < bytes.len() {
        if bytes[index] != b'%' {
            index += 1;
            continue;
        }
        let Some(first_byte) = decode_percent_triple(bytes, index) else {
            index += 1;
            continue;
        };
        if literal_start < index {
            out.push_str(&input[literal_start..index]);
        }
        let run_start = index;
        decoded_bytes.clear();
        decoded_bytes.push(first_byte);
        index += 3;
        while let Some(next_byte) = decode_percent_triple(bytes, index) {
            decoded_bytes.push(next_byte);
            index += 3;
        }

        let mut pos = 0usize;
        while pos < decoded_bytes.len() {
            match std::str::from_utf8(&decoded_bytes[pos..]) {
                Ok(valid) => {
                    out.push_str(valid);
                    decoded_any = true;
                    break;
                }
                Err(error) => {
                    let valid_len = error.valid_up_to();
                    if valid_len > 0 {
                        if let Ok(valid) = std::str::from_utf8(&decoded_bytes[pos..pos + valid_len])
                        {
                            out.push_str(valid);
                            decoded_any = true;
                        }
                        pos += valid_len;
                    }
                    let invalid_len = error.error_len().unwrap_or(decoded_bytes.len() - pos);
                    let raw_start = run_start + pos * 3;
                    let raw_end = run_start + (pos + invalid_len) * 3;
                    out.push_str(&input[raw_start..raw_end]);
                    pos += invalid_len;
                }
            }
        }
        literal_start = index;
    }

    if !decoded_any {
        return Cow::Borrowed(input);
    }
    if literal_start < input.len() {
        out.push_str(&input[literal_start..]);
    }
    Cow::Owned(out)
}

fn decode_percent_triple(bytes: &[u8], index: usize) -> Option<u8> {
    if bytes.get(index) != Some(&b'%') {
        return None;
    }
    let hi = decode_hex_nibble(*bytes.get(index + 1)?)?;
    let lo = decode_hex_nibble(*bytes.get(index + 2)?)?;
    Some((hi << 4) | lo)
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn collect_entries(blocks: &[Block], entries: &mut Vec<TocEntry>, used_ids: &mut HashSet<String>) {
    for block in blocks {
        if let BlockKind::Heading(heading) = &block.kind {
            let title = block.plain_text();
            let base_id = heading.id.clone().unwrap_or_else(|| slugify(&title));
            let id = allocate_unique_slug(&base_id, used_ids);
            entries.push(TocEntry {
                level: heading.level,
                title,
                id,
                source: block.source,
            });
        }
        collect_entries(&block.children, entries, used_ids);
    }
}

#[cfg(test)]
#[path = "../tests/unit/toc.rs"]
mod tests;
