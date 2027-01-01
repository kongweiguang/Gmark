// @author kongweiguang

//! Source mapping generators for each semantic block kind (inline, raw, code blocks, footnotes, tables, quote wrapping).

use gpui::{App, Entity};

use super::SourceTargetMapping;
use super::diff::{
    build_code_block_content_mapping, build_prefixed_content_mapping,
    build_prefixed_content_mapping_with_source_affixes,
};
use crate::blocks::{Block, BlockKind, ListLayout};
use crate::markdown::table::serialize_table_cell_markdown;
/// Continuation-line mapping prefixes for inline blocks: the canonical output prefix, the original-text suffix of the first line, and per-line source prefixes are stored separately to keep offsets consistent.
pub(crate) struct InlineSourceContinuation<'a> {
    pub canonical_prefix: String,
    pub source_prefixes: &'a [String],
    pub first_line_suffix: &'a str,
}

pub fn push_inline_block_mapping(
    block: &Entity<Block>,
    content_markdown: String,
    first_prefix: String,
    continuation_prefix: String,
    quote_depth: usize,
    absolute_start: usize,
    mappings: &mut Vec<SourceTargetMapping>,
) -> usize {
    push_inline_block_mapping_with_continuation_prefixes(
        block,
        content_markdown,
        first_prefix,
        InlineSourceContinuation {
            canonical_prefix: continuation_prefix,
            source_prefixes: &[],
            first_line_suffix: "",
        },
        quote_depth,
        absolute_start,
        mappings,
    )
}

pub(crate) fn push_inline_block_mapping_with_continuation_prefixes(
    block: &Entity<Block>,
    content_markdown: String,
    first_prefix: String,
    continuation: InlineSourceContinuation<'_>,
    quote_depth: usize,
    absolute_start: usize,
    mappings: &mut Vec<SourceTargetMapping>,
) -> usize {
    let (full_text, content_to_source, source_to_content) =
        build_prefixed_content_mapping_with_source_affixes(
            &content_markdown,
            &first_prefix,
            continuation.first_line_suffix,
            &continuation.canonical_prefix,
            continuation.source_prefixes,
        );
    let (full_text, content_to_source, source_to_content) = wrap_source_mapping_with_quotes(
        full_text,
        content_to_source,
        source_to_content,
        quote_depth,
    );
    mappings.push(SourceTargetMapping {
        entity: block.clone(),
        full_source_range: absolute_start..absolute_start + full_text.len(),
        content_to_source,
        source_to_content,
    });
    full_text.len()
}

pub fn push_footnote_definition_head_mapping(
    block: &Entity<Block>,
    footnote_id: &str,
    include_trailing_space: bool,
    quote_depth: usize,
    absolute_start: usize,
    mappings: &mut Vec<SourceTargetMapping>,
) -> usize {
    let mut full_text = format!("[^{footnote_id}]:");
    if include_trailing_space {
        full_text.push(' ');
    }

    let mut content_to_source = vec![0; footnote_id.len() + 1];
    let mut source_to_content = vec![0; full_text.len() + 1];
    let id_start = 2usize;
    for (offset, slot) in content_to_source.iter_mut().enumerate() {
        *slot = id_start + offset;
    }
    for (source_offset, slot) in source_to_content.iter_mut().enumerate() {
        *slot = if source_offset <= id_start {
            0
        } else if source_offset >= id_start + footnote_id.len() {
            footnote_id.len()
        } else {
            source_offset - id_start
        };
    }

    let (full_text, content_to_source, source_to_content) = wrap_source_mapping_with_quotes(
        full_text,
        content_to_source,
        source_to_content,
        quote_depth,
    );
    mappings.push(SourceTargetMapping {
        entity: block.clone(),
        full_source_range: absolute_start..absolute_start + full_text.len(),
        content_to_source,
        source_to_content,
    });
    full_text.len()
}

pub fn push_raw_block_mapping(
    block: &Entity<Block>,
    layout: ListLayout,
    quote_depth: usize,
    absolute_start: usize,
    mappings: &mut Vec<SourceTargetMapping>,
    cx: &App,
) -> usize {
    let (content, indentation) = {
        let block_ref = block.read(cx);
        (block_ref.display_text().to_string(), layout.indentation())
    };
    let (full_text, content_to_source, source_to_content) =
        build_prefixed_content_mapping(&content, &indentation, &indentation);
    let (full_text, content_to_source, source_to_content) = wrap_source_mapping_with_quotes(
        full_text,
        content_to_source,
        source_to_content,
        quote_depth,
    );
    mappings.push(SourceTargetMapping {
        entity: block.clone(),
        full_source_range: absolute_start..absolute_start + full_text.len(),
        content_to_source,
        source_to_content,
    });
    full_text.len()
}

pub fn push_code_block_mapping(
    block: &Entity<Block>,
    layout: ListLayout,
    quote_depth: usize,
    absolute_start: usize,
    mappings: &mut Vec<SourceTargetMapping>,
    cx: &App,
) -> usize {
    let (language, indentation, content) = {
        let block_ref = block.read(cx);
        (
            match block_ref.kind() {
                BlockKind::CodeBlock { language } => language.clone(),
                _ => None,
            },
            layout.indentation(),
            block_ref.display_text().to_string(),
        )
    };

    let (full_text, content_to_source, source_to_content) =
        build_code_block_content_mapping(&content, &indentation, language.as_ref());
    let (full_text, content_to_source, source_to_content) = wrap_source_mapping_with_quotes(
        full_text,
        content_to_source,
        source_to_content,
        quote_depth,
    );
    mappings.push(SourceTargetMapping {
        entity: block.clone(),
        full_source_range: absolute_start..absolute_start + full_text.len(),
        content_to_source,
        source_to_content,
    });
    full_text.len()
}

pub fn wrap_source_mapping_with_quotes(
    mut full_text: String,
    mut content_to_source: Vec<usize>,
    mut source_to_content: Vec<usize>,
    quote_depth: usize,
) -> (String, Vec<usize>, Vec<usize>) {
    for _ in 0..quote_depth {
        let (wrapped_text, inner_to_wrapped, wrapped_to_inner) =
            build_prefixed_content_mapping(&full_text, "> ", "> ");
        let max_inner_to_wrapped = inner_to_wrapped.len().saturating_sub(1);
        let max_source_to_content = source_to_content.len().saturating_sub(1);

        let wrapped_content_to_source = content_to_source
            .iter()
            .map(|offset| inner_to_wrapped[(*offset).min(max_inner_to_wrapped)])
            .collect::<Vec<_>>();
        let wrapped_source_to_content = wrapped_to_inner
            .iter()
            .map(|offset| source_to_content[(*offset).min(max_source_to_content)])
            .collect::<Vec<_>>();

        full_text = wrapped_text;
        content_to_source = wrapped_content_to_source;
        source_to_content = wrapped_source_to_content;
    }

    (full_text, content_to_source, source_to_content)
}

pub fn push_table_mappings(
    block: &Entity<Block>,
    layout: ListLayout,
    quote_depth: usize,
    absolute_start: usize,
    mappings: &mut Vec<SourceTargetMapping>,
    cx: &App,
) -> usize {
    let Some(table) = block.read(cx).record.table.clone() else {
        return 0;
    };
    let Some(runtime) = block.read(cx).shared_table_runtime() else {
        return 0;
    };

    let lines = crate::markdown::table::serialize_table_markdown_lines(&table);
    let indentation = layout.indentation();
    let quote_prefix = "> ".repeat(quote_depth);
    let line_prefix_len = indentation.len() + quote_prefix.len();
    let mut line_start = absolute_start;

    if let Some(header_line) = lines.first() {
        let mut line_cursor = line_prefix_len + 2usize;
        for (column, cell) in runtime.header.iter().enumerate() {
            let Some(tree) = table.header.get(column) else {
                continue;
            };
            let cell_markdown = serialize_table_cell_markdown(tree);
            let start = line_start + line_cursor;
            let len = cell_markdown.len();
            mappings.push(SourceTargetMapping {
                entity: cell.clone(),
                full_source_range: start..start + len,
                content_to_source: (0..=len).collect(),
                source_to_content: (0..=len).collect(),
            });
            line_cursor += len + 3;
        }
        line_start += line_prefix_len + header_line.len() + 1;
    }

    if lines.len() > 1 {
        line_start += line_prefix_len + lines[1].len() + 1;
    }

    for (body_row_index, row) in runtime.rows.iter().enumerate() {
        let Some(row_line) = lines.get(body_row_index + 2) else {
            break;
        };
        let mut line_cursor = line_prefix_len + 2usize;
        for (column, cell) in row.iter().enumerate() {
            let Some(tree) = table
                .rows
                .get(body_row_index)
                .and_then(|table_row| table_row.get(column))
            else {
                continue;
            };
            let cell_markdown = serialize_table_cell_markdown(tree);
            let start = line_start + line_cursor;
            let len = cell_markdown.len();
            mappings.push(SourceTargetMapping {
                entity: cell.clone(),
                full_source_range: start..start + len,
                content_to_source: (0..=len).collect(),
                source_to_content: (0..=len).collect(),
            });
            line_cursor += len + 3;
        }
        line_start += line_prefix_len + row_line.len() + 1;
    }

    lines
        .iter()
        .map(|line| line_prefix_len + line.len())
        .sum::<usize>()
        + lines.len().saturating_sub(1)
}
