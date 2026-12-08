// @author kongweiguang

//! Stable table-of-contents extraction from pure heading values.

use std::borrow::Cow;
use std::collections::BTreeMap;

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
        let mut used_ids = BTreeMap::<String, usize>::new();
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

/// 对链接路径片段或 `#锚点` 执行 UTF-8 安全的百分号解码；非法或非 UTF-8 的 `%` 转义原样保留，绝不 panic。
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

fn collect_entries(
    blocks: &[Block],
    entries: &mut Vec<TocEntry>,
    used_ids: &mut BTreeMap<String, usize>,
) {
    for block in blocks {
        if let BlockKind::Heading(heading) = &block.kind {
            let title = block.plain_text();
            let base_id = heading.id.clone().unwrap_or_else(|| slugify(&title));
            let occurrence = used_ids.entry(base_id.clone()).or_insert(0);
            let id = if *occurrence == 0 {
                base_id
            } else {
                format!("{base_id}-{occurrence}")
            };
            *occurrence += 1;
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
mod tests {
    use std::borrow::Cow;

    use super::{percent_decode_link_component, slugify};

    #[test]
    fn percent_decode_preserves_plain_strings_without_allocation() {
        assert!(matches!(
            percent_decode_link_component("plain-guide.md"),
            Cow::Borrowed("plain-guide.md")
        ));
        assert!(matches!(
            percent_decode_link_component("中文路径/文档.md"),
            Cow::Borrowed("中文路径/文档.md")
        ));
    }

    #[test]
    fn percent_decode_decodes_ascii_and_utf8_sequences() {
        assert_eq!(
            percent_decode_link_component("my%20guide%2Ffile.md"),
            "my guide/file.md"
        );
        assert_eq!(
            percent_decode_link_component("%E4%B8%AD%E6%96%87-%E6%A0%87%E9%A2%98"),
            "中文-标题"
        );
        assert_eq!(
            percent_decode_link_component("docs/%e4%b8%ad%e6%96%87%20file.md"),
            "docs/中文 file.md"
        );
    }

    #[test]
    fn percent_decode_keeps_invalid_escapes_and_non_utf8_bytes_verbatim() {
        assert_eq!(percent_decode_link_component("100%完成"), "100%完成");
        assert_eq!(percent_decode_link_component("a%2"), "a%2");
        assert_eq!(percent_decode_link_component("a%ZZb"), "a%ZZb");
        assert_eq!(percent_decode_link_component("a%FFb"), "a%FFb");
        assert_eq!(percent_decode_link_component("a%FF%20b"), "a%FF b");
        assert_eq!(percent_decode_link_component("a%E4%B8%20b"), "a%E4%B8 b");
        assert_eq!(percent_decode_link_component("%E4%B8"), "%E4%B8");
        assert_eq!(
            percent_decode_link_component("%E4%B8%AD%FF%E6%96%87"),
            "中%FF文"
        );
    }

    #[test]
    fn slugify_preserves_unicode_and_underscores() {
        assert_eq!(slugify("Hello World"), "hello-world");
        assert_eq!(slugify("API_Reference v2"), "api_reference-v2");
        assert_eq!(slugify("中文 标题"), "中文-标题");
        assert_eq!(slugify("!!!"), "section");
    }
}
