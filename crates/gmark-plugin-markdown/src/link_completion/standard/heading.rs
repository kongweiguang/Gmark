// @author kongweiguang

//! The Markdown heading index allows for bounded reading of explicit target documents.
//!
//! The anchor of the heading shares the same slug allocation rules as
//! `gmark_markdown::TableOfContents`; headings within containers (such as list items and lists
//! within references) use the full Markdown parser, avoiding heuristic rejection of deep list
//! markers based on individual lines. Explicit target reading only consumes prefixes that are
//! allowed.

use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use gmark_markdown::{allocate_unique_slug, parse_markdown, slugify};

use super::MAX_TARGET_HEADING_BYTES;

/// A single Markdown heading, along with a stable anchor that corresponds to the actual link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownHeading {
    pub level: u8,
    pub title: String,
    pub anchor: String,
}

/// Error occurred during the reading of the target heading; only I/O failures are reported, and excessive prefixes are not considered as errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadingReadError {
    Io(String),
}

impl fmt::Display for HeadingReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for HeadingReadError {}

/// Calculate the anchor points based on the ordered sequence of the extracted `(level, title)`
/// values. Use a shared unique slug allocator to ensure that when `a` and `a-1` conflict with the
/// heading `A-1`, `a` and `a-1` will be assigned.
#[must_use]
pub fn compute_heading_anchors(
    headings: impl IntoIterator<Item = (u8, String)>,
) -> Vec<MarkdownHeading> {
    let mut used = HashSet::<String>::new();
    let mut result = Vec::new();
    for (level, title) in headings {
        if !(1..=6).contains(&level) {
            continue;
        }
        let base = slugify(&title);
        let anchor = allocate_unique_slug(&base, &mut used);
        result.push(MarkdownHeading {
            level,
            title,
            anchor,
        });
    }
    result
}

/// Create an index for the restricted Markdown text; reuse the full container-aware parser, so that
/// both list items and reference internal headings will be indexed in the order they appear in the
/// document.
#[must_use]
pub fn index_markdown_headings(markdown: &str) -> Vec<MarkdownHeading> {
    parse_markdown(markdown)
        .toc()
        .entries
        .into_iter()
        .map(|entry| MarkdownHeading {
            level: entry.level,
            title: entry.title,
            anchor: entry.id,
        })
        .collect()
}

/// The heading of the specified target document can be read. A maximum of
/// `max_bytes.min(MAX_TARGET_HEADING_BYTES)` bytes can be read. The truncated half of the line will
/// not be treated as a heading.
pub fn read_target_headings_bounded(
    path: &Path,
    max_bytes: usize,
) -> Result<Vec<MarkdownHeading>, HeadingReadError> {
    let mut file = File::open(path).map_err(|error| {
        HeadingReadError::Io(format!(
            "failed to open '{}' for heading index: {error}",
            path.display()
        ))
    })?;
    read_target_headings_from_reader(&mut file, max_bytes)
}

/// Read restricted prefixes from any `Read` and generate a heading index; the independent interface facilitates testing to ensure that the number of read bytes does not exceed the limit.
pub fn read_target_headings_from_reader<R: Read>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<MarkdownHeading>, HeadingReadError> {
    let limit = max_bytes.min(MAX_TARGET_HEADING_BYTES);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut buffer = Vec::new();
    let mut limited = reader.take(u64::try_from(limit).unwrap_or(u64::MAX));
    limited
        .read_to_end(&mut buffer)
        .map_err(|error| HeadingReadError::Io(format!("failed to read heading source: {error}")))?;
    let truncated = buffer.len() == limit;
    let usable = if truncated && buffer.last() != Some(&b'\n') {
        match buffer.iter().rposition(|byte| *byte == b'\n') {
            Some(last_newline) => &buffer[..=last_newline],
            None => &[][..],
        }
    } else {
        &buffer[..]
    };
    let text = String::from_utf8_lossy(usable);
    Ok(index_markdown_headings(&text))
}
