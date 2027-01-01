// @author kongweiguang

//! Minimal contiguous replacement edit computation for projections, plus block-level prefix and code-block source mapping construction.

use gmark_document::TextEdit;
use gpui::SharedString;

use crate::blocks::{Block, BlockKind};
/// Compresses the old and new projections into a single UTF-8-safe minimal contiguous replacement range.
pub fn minimal_projection_edit(previous: &str, current: &str) -> Option<TextEdit> {
    if previous == current {
        return None;
    }

    let prefix = previous
        .chars()
        .zip(current.chars())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();

    let previous_tail = &previous[prefix..];
    let current_tail = &current[prefix..];
    let suffix = previous_tail
        .chars()
        .rev()
        .zip(current_tail.chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();

    Some(TextEdit::new(
        prefix..previous.len() - suffix,
        current[prefix..current.len() - suffix].to_owned(),
    ))
}

pub fn is_empty_paragraph_separator(block: &Block) -> bool {
    block.kind() == BlockKind::Paragraph
        && block.record.title.visible_text().is_empty()
        && block.children.is_empty()
}

pub fn is_empty_root_paragraph(block: &Block) -> bool {
    is_empty_paragraph_separator(block)
}

pub fn build_prefixed_content_mapping(
    content: &str,
    first_prefix: &str,
    continuation_prefix: &str,
) -> (String, Vec<usize>, Vec<usize>) {
    build_prefixed_content_mapping_with_continuation_prefixes(
        content,
        first_prefix,
        continuation_prefix,
        &[],
    )
}

/// Builds the canonical mapping while allowing specific continuation lines to
/// use their actual source prefix (for example lazy list continuations that
/// start at column zero instead of canonical list content indentation).
pub(crate) fn build_prefixed_content_mapping_with_continuation_prefixes(
    content: &str,
    first_prefix: &str,
    continuation_prefix: &str,
    continuation_prefixes: &[String],
) -> (String, Vec<usize>, Vec<usize>) {
    build_prefixed_content_mapping_with_source_affixes(
        content,
        first_prefix,
        "",
        continuation_prefix,
        continuation_prefixes,
    )
}

/// Builds the mapping with an optional raw suffix on the first source line
/// (for example stripped ATX closing hashes) so projected snapshots map back to
/// exact source bytes instead of the shorter canonical spelling.
pub(crate) fn build_prefixed_content_mapping_with_source_affixes(
    content: &str,
    first_prefix: &str,
    first_line_suffix: &str,
    continuation_prefix: &str,
    continuation_prefixes: &[String],
) -> (String, Vec<usize>, Vec<usize>) {
    let mut full = String::new();
    let mut content_to_source = vec![0; content.len() + 1];
    let mut source_to_content = vec![0];

    full.push_str(first_prefix);
    source_to_content.resize(full.len() + 1, 0);

    let mut content_offset = 0usize;
    let mut continuation_index = 0usize;
    let mut suffix_inserted = first_line_suffix.is_empty();
    while content_offset < content.len() {
        let Some(ch) = content[content_offset..].chars().next() else {
            break;
        };
        if !suffix_inserted && ch == '\n' {
            push_source_affix(
                &mut full,
                &mut source_to_content,
                first_line_suffix,
                content_offset,
            );
            suffix_inserted = true;
        }
        content_to_source[content_offset] = full.len();
        let start = full.len();
        full.push(ch);
        source_to_content.resize(full.len() + 1, content_offset);
        source_to_content[start..=full.len()].fill(content_offset);
        content_offset += ch.len_utf8();
        if ch == '\n' {
            let prefix = continuation_prefixes
                .get(continuation_index)
                .map(String::as_str)
                .unwrap_or(continuation_prefix);
            continuation_index += 1;
            let prefix_start = full.len();
            full.push_str(prefix);
            source_to_content.resize(full.len() + 1, content_offset);
            source_to_content[prefix_start..=full.len()].fill(content_offset);
        }
    }
    if !suffix_inserted {
        push_source_affix(
            &mut full,
            &mut source_to_content,
            first_line_suffix,
            content.len(),
        );
    }
    content_to_source[content.len()] = full.len();
    source_to_content[full.len()] = content.len();

    (full, content_to_source, source_to_content)
}

/// Appends raw source bytes that belong to the current content boundary; all
/// bytes inside the affix map to that boundary in `source_to_content`.
fn push_source_affix(
    full: &mut String,
    source_to_content: &mut Vec<usize>,
    affix: &str,
    content_offset: usize,
) {
    if affix.is_empty() {
        return;
    }
    let start = full.len();
    full.push_str(affix);
    source_to_content.resize(full.len() + 1, content_offset);
    source_to_content[start..=full.len()].fill(content_offset);
}

pub fn build_code_block_content_mapping(
    content: &str,
    indentation: &str,
    language: Option<&SharedString>,
) -> (String, Vec<usize>, Vec<usize>) {
    let fence = crate::markdown::fence::safe_code_fence_with_info(
        content,
        language.map(|language| language.as_ref()),
    );
    let mut full = String::new();
    let mut content_to_source = vec![0; content.len() + 1];
    let mut source_to_content = vec![0];

    full.push_str(&fence);
    if let Some(language) = language {
        full.push_str(language);
    }
    full.push('\n');
    source_to_content.resize(full.len() + 1, 0);

    let prefix_start = full.len();
    full.push_str(indentation);
    source_to_content.resize(full.len() + 1, 0);
    source_to_content[prefix_start..=full.len()].fill(0);

    let mut content_offset = 0usize;
    while content_offset < content.len() {
        content_to_source[content_offset] = full.len();
        let Some(ch) = content[content_offset..].chars().next() else {
            break;
        };
        let start = full.len();
        full.push(ch);
        source_to_content.resize(full.len() + 1, content_offset);
        source_to_content[start..=full.len()].fill(content_offset);
        content_offset += ch.len_utf8();
        if ch == '\n' {
            let line_prefix_start = full.len();
            full.push_str(indentation);
            source_to_content.resize(full.len() + 1, content_offset);
            source_to_content[line_prefix_start..=full.len()].fill(content_offset);
        }
    }
    content_to_source[content.len()] = full.len();
    source_to_content[full.len()] = content.len();

    full.push('\n');
    source_to_content.resize(full.len() + 1, content.len());
    full.push_str(&fence);
    source_to_content.resize(full.len() + 1, content.len());
    source_to_content[full.len()] = content.len();

    (full, content_to_source, source_to_content)
}
