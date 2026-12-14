// @author kongweiguang

//! 复杂引用块与 Callout 区域的完整纯数据 [PreparedBlockNode] 构建器。
//!
//! 解决后台快路径（`prepare_simple_quote_node`）遇到多段引用（`>` 空行分隔）、嵌套引用（`>>`）
//! 或 Callout 内嵌列表/表格时返回 `None` 导致内容在投影层丢失的根因。

use super::PreparedBlockNode;
use super::block_rules::*;
use super::fallback_list::collect_list_nodes_at;
use super::nodes::{
    collect_fenced_code_record, collect_indented_code_record, html_or_raw_record,
    is_standalone_image_paragraph, math_or_raw_record, native_record, prepare_footnote_node_at,
    starts_with_standalone_image_child_paragraph,
};
use super::region_rules::*;
use crate::blocks::{BlockKind, BlockRecord, CalloutVariant};
use crate::markdown::inline::InlineTextTree;
use crate::markdown::table::{
    collect_table_candidate_region, is_table_candidate_line, parse_table_region,
};

/// 完整解析一个引用或 Callout 区域（含多段 `>` 空行、嵌套 `>>`、内嵌列表/表格/代码/公式/HTML）。
///
/// 与重构前权威 `collect_quote_block` 保持等价语义；仅当某行无法剥离引用前缀或子块回退为
/// `RawMarkdown` 时退回整块 `RawMarkdown`，绝不返回空结果丢弃正文。
/// 以文档绝对行偏移解析引用/Callout 区域，并为子块记录精确源码行范围。
pub(super) fn collect_quote_node_at(
    lines: &[String],
    start: usize,
    base_line: usize,
) -> (PreparedBlockNode, usize) {
    let end = collect_quote_raw_region(lines, start);
    let region = &lines[start..end];
    let region_start = base_line + start;
    let mut dequoted = Vec::with_capacity(region.len());
    for line in region {
        if line.trim().is_empty() {
            dequoted.push(String::new());
            continue;
        }
        let Some(content) = strip_one_quote_level(line) else {
            return (
                PreparedBlockNode::leaf_at(
                    BlockRecord::raw_markdown(region.join("\n")),
                    region_start..base_line + end,
                ),
                end,
            );
        };
        dequoted.push(content);
    }

    let node = build_native_quote_node_at(&dequoted, region_start).unwrap_or_else(|| {
        PreparedBlockNode::leaf_at(
            BlockRecord::raw_markdown(region.join("\n")),
            region_start..base_line + end,
        )
    });
    (node, end)
}

/// 将已剥离一层 `>` 的引用体构建为 `BlockKind::Quote` 或 `BlockKind::Callout` 节点树。
fn build_native_quote_node_at(lines: &[String], base_line: usize) -> Option<PreparedBlockNode> {
    if let Some(header_index) = lines.iter().position(|line| !line.trim().is_empty())
        && let Some((variant, title)) = CalloutVariant::parse_header_line(&lines[header_index])
    {
        let mut node = build_native_callout_node_at(
            &lines[header_index + 1..],
            variant,
            title,
            base_line + header_index + 1,
        )?;
        node.source_lines = Some(base_line..base_line + lines.len());
        return Some(node);
    }

    let mut title_markdown = String::new();
    let mut children = Vec::new();
    let mut index = 0usize;
    let mut pending_blank_lines = 0usize;
    let mut pending_blank_start = 0usize;
    let mut saw_child = false;

    while index < lines.len() {
        let line = &lines[index];
        if line.trim().is_empty() {
            if pending_blank_lines == 0 {
                pending_blank_start = index;
            }
            pending_blank_lines += 1;
            index += 1;
            continue;
        }

        if let Some((mut child_nodes, next_index)) =
            try_collect_quote_child_at(lines, index, base_line)?
        {
            if pending_blank_lines > 0 && (!title_markdown.is_empty() || !children.is_empty()) {
                append_source_blank_children(
                    &mut children,
                    pending_blank_lines,
                    base_line + pending_blank_start,
                );
            }
            children.append(&mut child_nodes);
            saw_child = true;
            pending_blank_lines = 0;
            index = next_index;
            continue;
        }

        let paragraph_start = index;
        let (paragraph_lines, next_index) = collect_quote_paragraph_lines(lines, index);
        index = next_index;
        let paragraph_span = base_line + paragraph_start..base_line + next_index;

        if is_standalone_image_paragraph(&paragraph_lines) {
            if pending_blank_lines > 0 && (!title_markdown.is_empty() || !children.is_empty()) {
                append_source_blank_children(
                    &mut children,
                    pending_blank_lines,
                    base_line + pending_blank_start,
                );
            }
            children.push(PreparedBlockNode::leaf_at(
                BlockRecord::paragraph(paragraph_lines.join("\n").trim().to_string()),
                paragraph_span,
            ));
            saw_child = true;
            pending_blank_lines = 0;
            continue;
        }

        if saw_child {
            if pending_blank_lines > 0 && (!title_markdown.is_empty() || !children.is_empty()) {
                append_source_blank_children(
                    &mut children,
                    pending_blank_lines,
                    base_line + pending_blank_start,
                );
            }
            children.push(PreparedBlockNode::leaf_at(
                native_record(BlockKind::Paragraph, paragraph_lines.join("\n")),
                paragraph_span,
            ));
            pending_blank_lines = 0;
            continue;
        }

        if !title_markdown.is_empty() {
            title_markdown.push_str(if pending_blank_lines > 0 {
                "\n\n"
            } else {
                "\n"
            });
        }
        title_markdown.push_str(&paragraph_lines.join("\n"));
        pending_blank_lines = 0;
    }

    if pending_blank_lines > 0 && (!title_markdown.is_empty() || !children.is_empty()) {
        append_source_blank_children(
            &mut children,
            pending_blank_lines,
            base_line + pending_blank_start,
        );
    }

    Some(PreparedBlockNode {
        record: native_record(BlockKind::Quote, title_markdown),
        children,
        source_lines: Some(base_line..base_line + lines.len()),
    })
}

/// 将 Callout 头行之后的内容构建为带子块的 `BlockKind::Callout` 节点树。
fn build_native_callout_node_at(
    lines: &[String],
    variant: CalloutVariant,
    title: String,
    base_line: usize,
) -> Option<PreparedBlockNode> {
    let mut children = Vec::new();
    let mut index = 0usize;
    let mut pending_blank_lines = 0usize;
    let mut pending_blank_start = 0usize;

    while index < lines.len() {
        let line = &lines[index];
        if line.trim().is_empty() {
            if pending_blank_lines == 0 {
                pending_blank_start = index;
            }
            pending_blank_lines += 1;
            index += 1;
            continue;
        }

        if pending_blank_lines > 0 {
            append_source_blank_children(
                &mut children,
                pending_blank_lines,
                base_line + pending_blank_start,
            );
            pending_blank_lines = 0;
        }

        if let Some((mut child_nodes, next_index)) =
            try_collect_quote_child_at(lines, index, base_line)?
        {
            children.append(&mut child_nodes);
            index = next_index;
            continue;
        }

        let paragraph_start = index;
        let (paragraph_lines, next_index) = collect_quote_paragraph_lines(lines, index);
        index = next_index;
        children.push(PreparedBlockNode::leaf_at(
            native_record(BlockKind::Paragraph, paragraph_lines.join("\n")),
            base_line + paragraph_start..base_line + next_index,
        ));
    }

    if pending_blank_lines > 0 {
        append_source_blank_children(
            &mut children,
            pending_blank_lines,
            base_line + pending_blank_start,
        );
    }

    Some(PreparedBlockNode {
        record: BlockRecord::new(
            BlockKind::Callout(variant),
            InlineTextTree::from_markdown(&title),
        ),
        children,
        source_lines: Some(base_line..base_line + lines.len()),
    })
}

/// 尝试在引用/Callout 体内匹配一个结构化子块；返回 `None` 表示需触发整块 `RawMarkdown` 回退，
/// 返回 `Some(None)` 表示当前行应按普通段落收集。
fn try_collect_quote_child_at(
    lines: &[String],
    index: usize,
    base_line: usize,
) -> Option<Option<(Vec<PreparedBlockNode>, usize)>> {
    let line = &lines[index];
    let start_line = base_line + index;

    if is_table_candidate_line(line) {
        let table_end = collect_table_candidate_region(lines, index);
        let table_region = &lines[index..table_end];
        let record = parse_table_region(table_region)
            .map(BlockRecord::table)
            .unwrap_or_else(|| BlockRecord::raw_markdown(table_region.join("\n")));
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                record,
                start_line..base_line + table_end,
            )],
            table_end,
        )));
    }

    if is_footnote_definition_start(line) {
        let footnote_end = collect_footnote_definition_region(lines, index);
        if let Some(footnote) = prepare_footnote_node_at(&lines[index..footnote_end], start_line) {
            return Some(Some((vec![footnote], footnote_end)));
        }
    }

    if let Some(comment_end) = collect_closed_html_comment_region(lines, index) {
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                BlockRecord::comment(lines[index..comment_end].join("\n")),
                start_line..base_line + comment_end,
            )],
            comment_end,
        )));
    }

    if is_block_html_start(line) {
        let html_end = collect_block_html_region(lines, index);
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                html_or_raw_record(lines[index..html_end].join("\n")),
                start_line..base_line + html_end,
            )],
            html_end,
        )));
    }

    if is_display_math_start(line) {
        let math_end = collect_display_math_region(lines, index);
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                math_or_raw_record(lines[index..math_end].join("\n")),
                start_line..base_line + math_end,
            )],
            math_end,
        )));
    }

    if let Some(unsupported_end) = collect_unsupported_quote_region(lines, index) {
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                BlockRecord::raw_markdown(lines[index..unsupported_end].join("\n")),
                start_line..base_line + unsupported_end,
            )],
            unsupported_end,
        )));
    }

    if is_quote_start(line) {
        let (quote, consumed) = collect_quote_node_at(lines, index, base_line);
        if quote.record.kind == BlockKind::RawMarkdown {
            return None;
        }
        return Some(Some((vec![quote], consumed)));
    }

    if parse_list_marker(line).is_some() {
        let (list_nodes, consumed) = collect_list_nodes_at(lines, index, base_line);
        if list_nodes
            .iter()
            .any(|node| node.record.kind == BlockKind::RawMarkdown)
        {
            return None;
        }
        return Some(Some((list_nodes, consumed)));
    }

    if parse_opening_fence(line).is_some()
        && let Some((code_record, consumed)) = collect_fenced_code_record(lines, index)
    {
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                code_record,
                start_line..base_line + index + consumed,
            )],
            consumed,
        )));
    }

    if starts_with_standalone_image_child_paragraph(&lines[index..]) {
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                BlockRecord::paragraph(line.trim().to_string()),
                start_line..start_line + 1,
            )],
            index + 1,
        )));
    }

    if strip_indented_code_prefix(line).is_some()
        && let Some((code_record, consumed)) = collect_indented_code_record(lines, index)
    {
        return Some(Some((
            vec![PreparedBlockNode::leaf_at(
                code_record,
                start_line..base_line + index + consumed,
            )],
            consumed,
        )));
    }

    Some(None)
}

fn collect_quote_paragraph_lines(lines: &[String], start: usize) -> (Vec<String>, usize) {
    let mut paragraph_lines = vec![lines[start].clone()];
    let mut index = start + 1;
    while index < lines.len() {
        let next = &lines[index];
        if next.trim().is_empty()
            || is_quote_start(next)
            || parse_list_marker(next).is_some()
            || parse_opening_fence(next).is_some()
            || strip_indented_code_prefix(next).is_some()
            || quote_content_starts_unsupported(lines, index)
        {
            break;
        }
        paragraph_lines.push(next.clone());
        index += 1;
    }
    (paragraph_lines, index)
}

fn append_source_blank_children(
    children: &mut Vec<PreparedBlockNode>,
    count: usize,
    start_line: usize,
) {
    for offset in 0..count {
        children.push(PreparedBlockNode::leaf_at(
            BlockRecord::source_blank(),
            start_line + offset..start_line + offset + 1,
        ));
    }
}
