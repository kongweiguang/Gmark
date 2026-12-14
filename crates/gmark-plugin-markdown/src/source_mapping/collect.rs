// @author kongweiguang

//! 遍历块树收集完整 [SourceTargetMapping] 与顶层块字节区间。

use std::collections::HashMap;
use std::ops::Range;

use gpui::{App, Entity, EntityId};

use super::SourceTargetMapping;
use super::diff::is_empty_root_paragraph;
use super::mapper::{
    push_code_block_mapping, push_footnote_definition_head_mapping, push_inline_block_mapping,
    push_raw_block_mapping, push_table_mappings, wrap_source_mapping_with_quotes,
};
use crate::blocks::{Block, BlockKind};
use crate::table::TableCellBinding;
use crate::tree::DocumentTree;
pub fn collect_single_block_source_mappings(
    block: &Entity<Block>,
    list_depth: usize,
    quote_depth: usize,
    absolute_start: usize,
    mappings: &mut Vec<SourceTargetMapping>,
    block_ranges: &mut HashMap<EntityId, Range<usize>>,
    cx: &App,
) -> usize {
    let (kind, list_ordinal, title, children) = {
        let block_ref = block.read(cx);
        let kind = block_ref.kind();
        let title = (!matches!(
            kind,
            BlockKind::Table
                | BlockKind::CodeBlock { .. }
                | BlockKind::Comment
                | BlockKind::HtmlBlock
                | BlockKind::MathBlock
                | BlockKind::MermaidBlock
                | BlockKind::RawMarkdown
                | BlockKind::Separator
        ))
        .then(|| block_ref.record.title.markdown_offset_map());
        (
            kind,
            block_ref.list_ordinal,
            title,
            block_ref.children.clone(),
        )
    };

    let own_len = match kind {
        BlockKind::Table => {
            push_table_mappings(block, list_depth, quote_depth, absolute_start, mappings, cx)
        }
        BlockKind::CodeBlock { .. } => {
            push_code_block_mapping(block, quote_depth, absolute_start, mappings, cx)
        }
        BlockKind::RawMarkdown
        | BlockKind::Comment
        | BlockKind::HtmlBlock
        | BlockKind::MathBlock
        | BlockKind::MermaidBlock => {
            push_raw_block_mapping(block, quote_depth, absolute_start, mappings, cx)
        }
        BlockKind::Separator => {
            let line = block
                .read(cx)
                .record
                .markdown_line(list_depth, list_ordinal);
            if quote_depth == 0 {
                line.len()
            } else {
                wrap_source_mapping_with_quotes(
                    line.clone(),
                    (0..=line.len()).collect(),
                    (0..=line.len()).collect(),
                    quote_depth,
                )
                .0
                .len()
            }
        }
        BlockKind::Heading { level } => push_inline_block_mapping(
            block,
            title.map(|t| t.markdown().to_string()).unwrap_or_default(),
            format!("{}{} ", "  ".repeat(list_depth), "#".repeat(level as usize)),
            String::new(),
            quote_depth,
            absolute_start,
            mappings,
        ),
        BlockKind::Paragraph => {
            let indentation = "  ".repeat(list_depth);
            push_inline_block_mapping(
                block,
                title.map(|t| t.markdown().to_string()).unwrap_or_default(),
                indentation.clone(),
                indentation,
                quote_depth,
                absolute_start,
                mappings,
            )
        }
        BlockKind::BulletedListItem => {
            let indentation = "  ".repeat(list_depth);
            push_inline_block_mapping(
                block,
                title.map(|t| t.markdown().to_string()).unwrap_or_default(),
                format!("{indentation}- "),
                format!("{indentation}  "),
                quote_depth,
                absolute_start,
                mappings,
            )
        }
        BlockKind::TaskListItem { checked } => {
            let indentation = "  ".repeat(list_depth);
            push_inline_block_mapping(
                block,
                title.map(|t| t.markdown().to_string()).unwrap_or_default(),
                format!("{indentation}- [{}] ", if checked { "x" } else { " " }),
                format!("{indentation}      "),
                quote_depth,
                absolute_start,
                mappings,
            )
        }
        BlockKind::NumberedListItem => {
            let indentation = "  ".repeat(list_depth);
            let ordinal = list_ordinal.unwrap_or(1);
            push_inline_block_mapping(
                block,
                title.map(|t| t.markdown().to_string()).unwrap_or_default(),
                format!("{indentation}{ordinal}. "),
                format!("{indentation}   "),
                quote_depth,
                absolute_start,
                mappings,
            )
        }
        BlockKind::Quote => {
            let title = title.map(|t| t.markdown().to_string()).unwrap_or_default();
            if title.is_empty() && !children.is_empty() {
                0
            } else {
                push_inline_block_mapping(
                    block,
                    title,
                    String::new(),
                    String::new(),
                    quote_depth + 1,
                    absolute_start,
                    mappings,
                )
            }
        }
        BlockKind::Callout(variant) => {
            let title_markdown = title.map(|t| t.markdown().to_string()).unwrap_or_default();
            if title_markdown.is_empty() {
                let full_text = wrap_source_mapping_with_quotes(
                    format!("[!{}]", variant.marker()),
                    vec![0],
                    vec![0; format!("[!{}]", variant.marker()).len() + 1],
                    quote_depth + 1,
                )
                .0;
                mappings.push(SourceTargetMapping {
                    entity: block.clone(),
                    full_source_range: absolute_start..absolute_start + full_text.len(),
                    content_to_source: vec![full_text.len()],
                    source_to_content: vec![0; full_text.len() + 1],
                });
                full_text.len()
            } else {
                push_inline_block_mapping(
                    block,
                    title_markdown,
                    format!("[!{}] ", variant.marker()),
                    String::new(),
                    quote_depth + 1,
                    absolute_start,
                    mappings,
                )
            }
        }
        BlockKind::FootnoteDefinition => {
            let footnote_id = title.map(|t| t.markdown().to_string()).unwrap_or_default();
            let first_child = children.first().cloned();
            let first_is_paragraph = first_child
                .as_ref()
                .is_some_and(|child| child.read(cx).kind() == BlockKind::Paragraph);
            push_footnote_definition_head_mapping(
                block,
                &footnote_id,
                first_is_paragraph,
                quote_depth,
                absolute_start,
                mappings,
            )
        }
    };

    if kind == BlockKind::FootnoteDefinition {
        let mut total_len = own_len;
        let mut child_index = 0usize;
        if let Some(first_child) = children.first()
            && first_child.read(cx).kind() == BlockKind::Paragraph
        {
            total_len = push_inline_block_mapping(
                first_child,
                first_child
                    .read(cx)
                    .record
                    .title
                    .markdown_offset_map()
                    .markdown()
                    .to_string(),
                block
                    .read(cx)
                    .footnote_definition_id()
                    .map(|id| format!("[^{id}]: "))
                    .unwrap_or_else(|| "[^]: ".to_string()),
                "    ".to_string(),
                quote_depth,
                absolute_start,
                mappings,
            );
            child_index = 1;
        }

        let mut previous_kind = if child_index > 0 {
            Some(BlockKind::Paragraph)
        } else {
            None
        };
        for child in children.iter().skip(child_index) {
            let current_kind = child.read(cx).kind();
            if total_len > 0 {
                total_len += if previous_kind.is_none()
                    || previous_kind.as_ref().is_some_and(|previous| {
                        previous.is_list_item() && current_kind.is_list_item()
                    }) {
                    1
                } else {
                    2
                };
            }
            total_len += collect_single_block_source_mappings(
                child,
                2,
                quote_depth,
                absolute_start + total_len,
                mappings,
                block_ranges,
                cx,
            );
            previous_kind = Some(current_kind);
        }
        block_ranges.insert(
            block.entity_id(),
            absolute_start..absolute_start + total_len,
        );
        return total_len;
    }

    let child_list_depth = list_depth + usize::from(kind.is_list_item());
    let child_quote_depth = quote_depth + usize::from(kind.is_quote_container());
    let mut total_len = own_len;
    for child in children {
        if total_len > 0 {
            total_len += 1;
        }
        total_len += collect_single_block_source_mappings(
            &child,
            child_list_depth,
            child_quote_depth,
            absolute_start + total_len,
            mappings,
            block_ranges,
            cx,
        );
    }

    block_ranges.insert(
        block.entity_id(),
        absolute_start..absolute_start + total_len,
    );
    total_len
}

pub fn build_source_target_mappings(tree: &DocumentTree, cx: &App) -> Vec<SourceTargetMapping> {
    build_source_target_mappings_with_block_ranges(tree, cx).0
}

/// 只构建目标所在根子树的映射。普通输入的光标快照因此不再扫描整份长文档。
pub fn build_source_target_mapping_for_entity(
    tree: &DocumentTree,
    table_cells: &HashMap<EntityId, TableCellBinding>,
    entity_id: EntityId,
    cx: &App,
) -> Option<SourceTargetMapping> {
    build_source_target_mapping_and_range_for_entity(tree, table_cells, entity_id, cx)?.0
}

/// 只扫描目标所属根子树；独立 table cell 先定位所属表格，避免把它误当作树外输入。
pub fn build_source_target_mapping_and_range_for_entity(
    tree: &DocumentTree,
    table_cells: &HashMap<EntityId, TableCellBinding>,
    entity_id: EntityId,
    cx: &App,
) -> Option<(Option<SourceTargetMapping>, Range<usize>)> {
    let _trace = crate::perf_bridge::span("source_target_mapping_sync");
    let root_index = tree.root_index_for_entity(entity_id).or_else(|| {
        let binding = table_cells.get(&entity_id)?;
        tree.root_index_for_entity(binding.table_block.entity_id())
    })?;
    let absolute_start = tree.cached_root_source_start(root_index, cx)?;
    let root = tree.root_blocks().get(root_index)?;
    let mut mappings = Vec::new();
    let mut block_ranges = HashMap::new();
    collect_single_block_source_mappings(
        root,
        0,
        0,
        absolute_start,
        &mut mappings,
        &mut block_ranges,
        cx,
    );
    let mapping = mappings
        .into_iter()
        .find(|mapping| mapping.entity.entity_id() == entity_id);
    // Text-only targets can lack structural range entries; atomic blocks rely on block_ranges.
    let block_range = block_ranges.get(&entity_id).cloned().or_else(|| {
        mapping
            .as_ref()
            .map(|mapping| mapping.full_source_range.clone())
    })?;
    Some((mapping, block_range))
}

/// Keeps callers that need only editable text maps on the same absolute region coordinate system.
pub fn build_source_target_mappings_for_roots(
    roots: &[Entity<Block>],
    absolute_start: usize,
    cx: &App,
) -> Vec<SourceTargetMapping> {
    build_source_target_mappings_with_block_ranges_for_roots(roots, absolute_start, cx).0
}

/// Builds mappings and atomic spans for one mounted region without visiting other document regions.
pub fn build_source_target_mappings_with_block_ranges_for_roots(
    roots: &[Entity<Block>],
    absolute_start: usize,
    cx: &App,
) -> (Vec<SourceTargetMapping>, HashMap<EntityId, Range<usize>>) {
    let mut mappings = Vec::new();
    let mut block_ranges = HashMap::new();
    let mut absolute = absolute_start;
    let mut pending_empty_roots = 0usize;
    let mut wrote_non_empty_root = false;
    let mut previous_was_list_item = false;
    for block in roots {
        let (is_empty, is_list_item) = block.read_with(cx, |block, _cx| {
            (is_empty_root_paragraph(block), block.kind().is_list_item())
        });
        if is_empty {
            block_ranges.insert(block.entity_id(), absolute..absolute);
            pending_empty_roots += 1;
            continue;
        }
        if wrote_non_empty_root {
            absolute += if previous_was_list_item && is_list_item {
                pending_empty_roots
            } else {
                pending_empty_roots + 1
            };
        } else {
            absolute += pending_empty_roots;
        }
        absolute += collect_single_block_source_mappings(
            block,
            0,
            0,
            absolute,
            &mut mappings,
            &mut block_ranges,
            cx,
        );
        wrote_non_empty_root = true;
        pending_empty_roots = 0;
        previous_was_list_item = is_list_item;
    }
    (mappings, block_ranges)
}

/// Like [`build_source_target_mappings`], but also returns the source
/// span of every block keyed by entity id. Atomic blocks (e.g. tables) have
/// no per-block text mapping, so this is the only way to recover their full
/// source extent for selection/deletion.
pub fn build_source_target_mappings_with_block_ranges(
    tree: &DocumentTree,
    cx: &App,
) -> (Vec<SourceTargetMapping>, HashMap<EntityId, Range<usize>>) {
    let mut mappings = Vec::new();
    let mut block_ranges = HashMap::new();
    let mut absolute = 0usize;
    let mut pending_empty_roots = 0usize;
    let mut wrote_non_empty_root = false;
    let mut previous_was_list_item = false;

    for block in tree.root_blocks() {
        let (is_empty_root, current_is_list_item) = {
            let block_ref = block.read(cx);
            (
                is_empty_root_paragraph(block_ref),
                block_ref.kind().is_list_item(),
            )
        };
        if is_empty_root {
            // Empty roots carry no text mapping, but they still need a source
            // span so a cross-block selection whose boundary lands on one can
            // be resolved (otherwise deletion of the selection aborts). A
            // zero-width anchor at the current cursor is the right position:
            // 0 for a leading empty root, source end for a trailing one.
            block_ranges.insert(block.entity_id(), absolute..absolute);
            pending_empty_roots += 1;
            continue;
        }

        if wrote_non_empty_root {
            let separator_count = if previous_was_list_item && current_is_list_item {
                if pending_empty_roots == 0 {
                    0
                } else {
                    pending_empty_roots + 1
                }
            } else {
                pending_empty_roots + 1
            };
            absolute += separator_count;
        } else if pending_empty_roots > 0 {
            absolute += pending_empty_roots;
        }

        absolute += collect_single_block_source_mappings(
            block,
            0,
            0,
            absolute,
            &mut mappings,
            &mut block_ranges,
            cx,
        );

        wrote_non_empty_root = true;
        pending_empty_roots = 0;
        previous_was_list_item = current_is_list_item;
        absolute += 1;
    }

    (mappings, block_ranges)
}
