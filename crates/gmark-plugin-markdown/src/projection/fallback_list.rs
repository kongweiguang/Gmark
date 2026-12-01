// @author kongweiguang

//! 复杂列表区域（含空行、嵌套引用/表格/代码/公式/HTML 与续行）的纯数据 [PreparedBlockNode] 构建器。

use super::PreparedBlockNode;
use super::block_rules::*;
use super::fallback_quote::collect_quote_node;
use super::nodes::{
    collect_fenced_code_record, collect_indented_code_record, html_or_raw_record,
    math_or_raw_record, native_record, starts_with_standalone_image_child_paragraph,
};
use super::region_rules::*;
use super::scanner::{collect_list_item_region, collect_paragraph_region_end};
use crate::blocks::{BlockKind, BlockRecord};
use crate::markdown::image::parse_standalone_image;
use crate::markdown::inline::InlineTextTree;
use crate::markdown::table::{
    collect_root_table_candidate_region, is_root_table_candidate_line, parse_root_table_region,
};

/// 完整解析含嵌套子块、空行与续行的列表区域。
pub(super) fn collect_list_nodes(
    lines: &[String],
    start: usize,
) -> (Vec<PreparedBlockNode>, usize) {
    let mut roots = Vec::new();
    let mut index = start;

    while index < lines.len() {
        let Some(marker) = parse_list_marker(&lines[index]) else {
            break;
        };

        let item_end = collect_list_item_region(lines, index, marker.indent_columns);
        let mut record = native_record(marker.kind.clone(), marker.text);
        record.ordered_list_start = marker.ordered_start;
        let mut node = PreparedBlockNode::leaf(record);
        let mut body_index = index + 1;
        let mut pending_blank_lines = 0usize;
        let mut fallback_raw = false;
        let mut saw_child = false;

        while body_index < item_end {
            let line = &lines[body_index];
            if line.trim().is_empty() {
                pending_blank_lines += 1;
                body_index += 1;
                continue;
            }

            let (line_indent_columns, _) = leading_indent_columns_and_bytes(line);
            if line_indent_columns > marker.indent_columns {
                let anchor_dedented =
                    dedent_lines(&lines[body_index..item_end], line_indent_columns);

                if parse_list_marker(&anchor_dedented[0]).is_some() {
                    let (children, consumed) = collect_list_nodes(&anchor_dedented, 0);
                    node.children.extend(children);
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if is_quote_start(&anchor_dedented[0]) {
                    let (quote, consumed) = collect_quote_node(&anchor_dedented, 0);
                    if quote.record.kind == BlockKind::RawMarkdown {
                        fallback_raw = true;
                        break;
                    }
                    node.children.push(quote);
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if parse_opening_fence(&anchor_dedented[0]).is_some()
                    && let Some((code_record, consumed)) =
                        collect_fenced_code_record(&anchor_dedented, 0)
                {
                    node.children.push(PreparedBlockNode::leaf(code_record));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if is_root_table_candidate_line(&anchor_dedented[0]) {
                    let table_end = collect_root_table_candidate_region(&anchor_dedented, 0);
                    let table_region = &anchor_dedented[..table_end];
                    let child_record = parse_root_table_region(table_region)
                        .map(BlockRecord::table)
                        .unwrap_or_else(|| BlockRecord::raw_markdown(table_region.join("\n")));
                    node.children.push(PreparedBlockNode::leaf(child_record));
                    body_index += table_end;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if starts_with_standalone_image_child_paragraph(&anchor_dedented) {
                    node.children
                        .push(PreparedBlockNode::leaf(BlockRecord::paragraph(
                            anchor_dedented[0].trim().to_string(),
                        )));
                    body_index += 1;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if line_indent_columns >= marker.content_indent_columns {
                    let content_dedented =
                        dedent_lines(&lines[body_index..item_end], marker.content_indent_columns);
                    if strip_indented_code_prefix(&content_dedented[0]).is_some()
                        && let Some((code_record, consumed)) =
                            collect_indented_code_record(&content_dedented, 0)
                    {
                        node.children.push(PreparedBlockNode::leaf(code_record));
                        body_index += consumed;
                        pending_blank_lines = 0;
                        saw_child = true;
                        continue;
                    }
                }

                if is_reference_definition_start(&anchor_dedented[0]) {
                    let consumed = collect_reference_definition_region(&anchor_dedented, 0);
                    node.children
                        .push(PreparedBlockNode::leaf(BlockRecord::raw_markdown(
                            anchor_dedented[..consumed].join("\n"),
                        )));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if let Some(consumed) = collect_closed_html_comment_region(&anchor_dedented, 0) {
                    node.children
                        .push(PreparedBlockNode::leaf(BlockRecord::comment(
                            anchor_dedented[..consumed].join("\n"),
                        )));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if is_block_html_start(&anchor_dedented[0]) {
                    let consumed = collect_block_html_region(&anchor_dedented, 0);
                    node.children
                        .push(PreparedBlockNode::leaf(html_or_raw_record(
                            anchor_dedented[..consumed].join("\n"),
                        )));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if is_footnote_definition_start(&anchor_dedented[0]) {
                    let consumed = collect_footnote_definition_region(&anchor_dedented, 0);
                    node.children
                        .push(PreparedBlockNode::leaf(BlockRecord::raw_markdown(
                            anchor_dedented[..consumed].join("\n"),
                        )));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                if is_display_math_start(&anchor_dedented[0]) {
                    let consumed = collect_display_math_region(&anchor_dedented, 0);
                    node.children
                        .push(PreparedBlockNode::leaf(math_or_raw_record(
                            anchor_dedented[..consumed].join("\n"),
                        )));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }

                let should_promote_plain_child = pending_blank_lines > 0
                    || saw_child
                    || node.record.title.visible_text().is_empty()
                    || parse_standalone_image(&node.record.title_markdown()).is_some();
                if should_promote_plain_child {
                    let consumed = collect_paragraph_region_end(&anchor_dedented, 0);
                    node.children.push(PreparedBlockNode::leaf(native_record(
                        BlockKind::Paragraph,
                        anchor_dedented[..consumed].join("\n"),
                    )));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }
            }

            if line_indent_columns >= marker.content_indent_columns {
                let content_dedented =
                    dedent_lines(&lines[body_index..item_end], marker.content_indent_columns);
                if strip_indented_code_prefix(&content_dedented[0]).is_some()
                    && let Some((code_record, consumed)) =
                        collect_indented_code_record(&content_dedented, 0)
                {
                    node.children.push(PreparedBlockNode::leaf(code_record));
                    body_index += consumed;
                    pending_blank_lines = 0;
                    saw_child = true;
                    continue;
                }
            }

            let trimmed = line.trim_start_matches([' ', '\t']);
            let sep = if pending_blank_lines > 0 {
                "\n\n"
            } else {
                "\n"
            };
            let mut title = node.record.title.clone();
            title.append_tree(InlineTextTree::plain(sep.to_string()));
            title.append_tree(InlineTextTree::from_markdown(trimmed));
            node.record.set_title(title);
            pending_blank_lines = 0;
            body_index += 1;
        }

        if fallback_raw {
            roots.push(PreparedBlockNode::leaf(BlockRecord::raw_markdown(
                lines[index..item_end].join("\n"),
            )));
        } else {
            roots.push(node);
        }
        index = item_end;
    }

    (roots, index)
}
