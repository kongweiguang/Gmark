// @author kongweiguang

//! A builder for pure data `[PreparedBlockNode]` in a complex list area (including empty lines, nested references/tables/code/formulas/HTML, and continuation lines).

use super::PreparedBlockNode;
use super::block_rules::*;
use super::fallback_quote::collect_quote_node_at;
use super::nodes::{
    apply_list_marker_metadata, collect_fenced_code_record, collect_indented_code_record,
    html_or_raw_record, math_or_raw_record, native_record, prepend_source_prefix_to_nodes,
    source_prefix_before_content, starts_with_standalone_image_child_paragraph,
};
use super::region_rules::*;
use super::scanner::{collect_list_item_region, collect_paragraph_region_end};
use crate::blocks::{BlockKind, BlockRecord};
use crate::markdown::image::parse_standalone_image;
use crate::markdown::inline::InlineTextTree;
use crate::markdown::table::{
    collect_root_table_candidate_region, is_root_table_candidate_line, parse_root_table_region,
};

/// Analyze complex lists based on the relative row offset of each region, ensuring that nested sub-blocks retain the exact source code line range.
pub(super) fn collect_list_nodes_at(
    lines: &[String],
    start: usize,
    base_line: usize,
) -> (Vec<PreparedBlockNode>, usize) {
    let mut roots = Vec::new();
    let mut index = start;

    while index < lines.len() {
        let Some(marker) = parse_list_item_marker(&lines[index]) else {
            break;
        };

        let item_end = collect_list_item_region(lines, index, &marker);
        let marker_is_heading = marker.kind.is_heading_list_item();
        let mut record = native_record(marker.kind.clone(), marker.text.clone());
        record.ordered_list_start = marker.ordered_start;
        apply_list_marker_metadata(&mut record, &marker);
        let mut node = PreparedBlockNode::leaf_at(record, base_line + index..base_line + item_end);
        let body_start = index + 1;
        // Dedent the whole item body once by the marker content indent; every
        // child branch reads from this shared slice instead of cloning the
        // remaining suffix on each line (quadratic on long loose items).
        let content_dedented = if item_end > body_start {
            dedent_lines(&lines[body_start..item_end], marker.content_indent_columns)
        } else {
            Vec::new()
        };
        let mut body_index = body_start;
        let mut pending_blank_lines = 0usize;
        let mut pending_blank_start = 0usize;
        let mut fallback_raw = false;
        let mut saw_child = false;
        let mut title_continuation_prefixes: Vec<String> = Vec::new();

        while body_index < item_end {
            let rel = body_index - body_start;
            let line = &lines[body_index];
            if line.trim().is_empty() {
                if pending_blank_lines == 0 {
                    pending_blank_start = body_index;
                }
                pending_blank_lines += 1;
                body_index += 1;
                continue;
            }

            let (line_indent_columns, _) = leading_indent_columns_and_bytes(line);
            let nested_marker = parse_list_item_marker(line);
            let indent_class =
                classify_list_item_indent(line_indent_columns, &marker, nested_marker.is_some());

            // Single unified nested-marker dispatch: relative indent >= 4 is
            // classified as indented code below, never as a nested heading item.
            if indent_class == ListItemIndentClass::NestedListMarker {
                flush_pending_source_blanks(
                    &mut node.children,
                    &mut pending_blank_lines,
                    pending_blank_start,
                    base_line,
                );
                let anchor_dedented =
                    dedent_lines(&lines[body_index..item_end], line_indent_columns);
                let stripped_prefix = source_prefix_before_content(line, &anchor_dedented[0]);
                let (mut children, consumed) =
                    collect_list_nodes_at(&anchor_dedented, 0, base_line + body_index);
                prepend_source_prefix_to_nodes(&mut children, &stripped_prefix);
                node.children.extend(children);
                body_index += consumed;
                saw_child = true;
                continue;
            }

            if line_indent_columns >= marker.content_indent_columns {
                let content_line = &content_dedented[rel];
                let (relative_columns, _) = leading_indent_columns_and_bytes(content_line);
                if relative_columns >= 4
                    && let Some((code_record, consumed)) =
                        collect_indented_code_record(&content_dedented[rel..], 0)
                {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let span = base_line + body_index..base_line + body_index + consumed;
                    node.children
                        .push(PreparedBlockNode::leaf_at(code_record, span));
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }

                let anchor_first =
                    strip_leading_columns(line, line_indent_columns).unwrap_or(line.as_str());

                if let Some(parsed) = BlockKind::parse_atx_heading_line_parts(anchor_first) {
                    // A body-line ATX heading inside a list item is a child
                    // heading block, not a continuation of the item's title.
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let mut child_record = native_record(
                        BlockKind::Heading {
                            level: parsed.level,
                        },
                        parsed.content,
                    );
                    let prefix = format!(
                        "{}{}",
                        source_prefix_before_content(line, anchor_first),
                        &anchor_first[..parsed.content_range.start]
                    );
                    child_record.set_source_first_line_prefix(prefix);
                    if parsed.content_range.end < anchor_first.len() {
                        child_record.set_source_first_line_suffix(
                            anchor_first[parsed.content_range.end..].to_string(),
                        );
                    }
                    node.children.push(PreparedBlockNode::leaf_at(
                        child_record,
                        base_line + body_index..base_line + body_index + 1,
                    ));
                    body_index += 1;
                    saw_child = true;
                    continue;
                }

                if is_quote_start(anchor_first) {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let consumed = collect_quote_raw_region(&content_dedented[rel..], 0);
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + consumed],
                        line_indent_columns,
                    );
                    let (quote, consumed) =
                        collect_quote_node_at(&anchor_span, 0, base_line + body_index);
                    if quote.record.kind == BlockKind::RawMarkdown {
                        fallback_raw = true;
                        break;
                    }
                    node.children.push(quote);
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }

                if parse_opening_fence(anchor_first).is_some()
                    && let Some((_, consumed)) =
                        collect_fenced_code_record(&content_dedented[rel..], 0)
                {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + consumed],
                        line_indent_columns,
                    );
                    if let Some((code_record, consumed)) =
                        collect_fenced_code_record(&anchor_span, 0)
                    {
                        let span = base_line + body_index..base_line + body_index + consumed;
                        node.children
                            .push(PreparedBlockNode::leaf_at(code_record, span));
                        body_index += consumed;
                        saw_child = true;
                        continue;
                    }
                }

                if is_root_table_candidate_line(anchor_first) {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let table_end =
                        collect_root_table_candidate_region(&content_dedented[rel..], 0);
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + table_end],
                        line_indent_columns,
                    );
                    let table_region = &anchor_span[..table_end];
                    let child_record = parse_root_table_region(table_region)
                        .map(BlockRecord::table)
                        .unwrap_or_else(|| BlockRecord::raw_markdown(table_region.join("\n")));
                    let span = base_line + body_index..base_line + body_index + table_end;
                    node.children
                        .push(PreparedBlockNode::leaf_at(child_record, span));
                    body_index += table_end;
                    saw_child = true;
                    continue;
                }

                if starts_with_standalone_image_child_paragraph(&content_dedented[rel..]) {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    node.children.push(PreparedBlockNode::leaf_at(
                        BlockRecord::paragraph(anchor_first.trim().to_string()),
                        base_line + body_index..base_line + body_index + 1,
                    ));
                    body_index += 1;
                    saw_child = true;
                    continue;
                }

                if is_reference_definition_start(anchor_first) {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let consumed = collect_reference_definition_region(&content_dedented[rel..], 0);
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + consumed],
                        line_indent_columns,
                    );
                    let span = base_line + body_index..base_line + body_index + consumed;
                    node.children.push(PreparedBlockNode::leaf_at(
                        BlockRecord::raw_markdown(anchor_span[..consumed].join("\n")),
                        span,
                    ));
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }

                if let Some(consumed) =
                    collect_closed_html_comment_region(&content_dedented[rel..], 0)
                {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + consumed],
                        line_indent_columns,
                    );
                    let span = base_line + body_index..base_line + body_index + consumed;
                    node.children.push(PreparedBlockNode::leaf_at(
                        BlockRecord::comment(anchor_span[..consumed].join("\n")),
                        span,
                    ));
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }

                if is_block_html_start(anchor_first) {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let consumed = collect_block_html_region(&content_dedented[rel..], 0);
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + consumed],
                        line_indent_columns,
                    );
                    let span = base_line + body_index..base_line + body_index + consumed;
                    node.children.push(PreparedBlockNode::leaf_at(
                        html_or_raw_record(anchor_span[..consumed].join("\n")),
                        span,
                    ));
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }

                if is_footnote_definition_start(anchor_first) {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let consumed = collect_footnote_definition_region(&content_dedented[rel..], 0);
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + consumed],
                        line_indent_columns,
                    );
                    let span = base_line + body_index..base_line + body_index + consumed;
                    node.children.push(PreparedBlockNode::leaf_at(
                        BlockRecord::raw_markdown(anchor_span[..consumed].join("\n")),
                        span,
                    ));
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }

                if is_display_math_start(anchor_first) {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let consumed = collect_display_math_region(&content_dedented[rel..], 0);
                    let anchor_span = dedent_lines(
                        &lines[body_index..body_index + consumed],
                        line_indent_columns,
                    );
                    let span = base_line + body_index..base_line + body_index + consumed;
                    node.children.push(PreparedBlockNode::leaf_at(
                        math_or_raw_record(anchor_span[..consumed].join("\n")),
                        span,
                    ));
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }

                let should_promote_plain_child = pending_blank_lines > 0
                    || saw_child
                    || marker_is_heading
                    || node.record.title.visible_text().is_empty()
                    || parse_standalone_image(&node.record.title_markdown()).is_some();
                if should_promote_plain_child {
                    flush_pending_source_blanks(
                        &mut node.children,
                        &mut pending_blank_lines,
                        pending_blank_start,
                        base_line,
                    );
                    let consumed = collect_paragraph_region_end(&content_dedented[rel..], 0);
                    let source_lines = &lines[body_index..body_index + consumed];
                    let content_lines = dedent_lines(source_lines, line_indent_columns);
                    let mut child_record =
                        native_record(BlockKind::Paragraph, content_lines.join("\n"));
                    if let Some(first) = source_lines.first().zip(content_lines.first()) {
                        child_record.set_source_first_line_prefix(source_prefix_before_content(
                            first.0, first.1,
                        ));
                    }
                    let prefixes = continuation_prefixes(source_lines, &content_lines);
                    if !prefixes.is_empty() {
                        child_record.set_source_continuation_prefixes(prefixes);
                    }
                    let span = base_line + body_index..base_line + body_index + consumed;
                    node.children
                        .push(PreparedBlockNode::leaf_at(child_record, span));
                    body_index += consumed;
                    saw_child = true;
                    continue;
                }
            }

            // Hard guarantee: a HeadingListItem's heading title must never
            // absorb a non-heading continuation line.
            if marker_is_heading {
                let trimmed = line.trim_start_matches([' ', '\t']);
                let prefix = leading_prefix(line, trimmed).to_string();
                if line_indent_columns <= marker.indent_columns
                    && let Some(last) = node.children.last_mut()
                    && last.record.kind == BlockKind::Paragraph
                {
                    let mut prefixes = last.record.source_continuation_prefixes().to_vec();
                    prefixes.push(prefix);
                    let mut title = last.record.title.clone();
                    title.append_tree(InlineTextTree::plain("\n".to_string()));
                    title.append_tree(InlineTextTree::from_markdown(trimmed));
                    last.record.set_title(title);
                    last.record.set_source_continuation_prefixes(prefixes);
                    if let Some(span) = last.source_lines.as_mut() {
                        span.end = base_line + body_index + 1;
                    }
                    pending_blank_lines = 0;
                    body_index += 1;
                    continue;
                }
                flush_pending_source_blanks(
                    &mut node.children,
                    &mut pending_blank_lines,
                    pending_blank_start,
                    base_line,
                );
                let span = base_line + body_index..base_line + body_index + 1;
                node.children.push(PreparedBlockNode::leaf_at(
                    native_record(BlockKind::Paragraph, trimmed.to_string()),
                    span,
                ));
                pending_blank_lines = 0;
                saw_child = true;
                body_index += 1;
                continue;
            }

            if pending_blank_lines > 0 {
                title_continuation_prefixes.push(String::new());
            }
            let trimmed = line.trim_start_matches([' ', '\t']);
            title_continuation_prefixes.push(leading_prefix(line, trimmed).to_string());
            let sep = if pending_blank_lines > 0 {
                "\n\n"
            } else {
                "\n"
            };
            let mut title = node.record.title.clone();
            title.append_tree(InlineTextTree::plain(sep.to_string()));
            title.append_tree(InlineTextTree::from_markdown(trimmed));
            node.record.set_title(title);
            // Title continuation edits rebuild the canonical title; restore
            // the original first-line spelling metadata after set_title clears it.
            apply_list_marker_metadata(&mut node.record, &marker);
            pending_blank_lines = 0;
            body_index += 1;
        }

        if !title_continuation_prefixes.is_empty() {
            node.record
                .set_source_continuation_prefixes(title_continuation_prefixes);
        }
        if fallback_raw {
            roots.push(PreparedBlockNode::leaf_at(
                BlockRecord::raw_markdown(lines[index..item_end].join("\n")),
                base_line + index..base_line + item_end,
            ));
        } else {
            roots.push(node);
        }
        index = item_end;
    }

    (roots, index)
}

fn leading_prefix<'a>(line: &'a str, trimmed: &str) -> &'a str {
    &line[..line.len().saturating_sub(trimmed.len())]
}

/// Derives actual continuation-line source prefixes for a child block built
/// from `content_lines` (usually dedented by the first line's indent). This
/// keeps lazy continuation lines at column zero mapped to their exact bytes
/// instead of canonical list indentation.
fn continuation_prefixes(source_lines: &[String], content_lines: &[String]) -> Vec<String> {
    (1..content_lines.len())
        .map(|index| {
            let source = source_lines
                .get(index)
                .map(String::as_str)
                .unwrap_or_default();
            let content = content_lines
                .get(index)
                .map(String::as_str)
                .unwrap_or_default();
            if let Some(prefix) = source.strip_suffix(content) {
                prefix.to_string()
            } else {
                let trimmed = source.trim_start_matches([' ', '\t']);
                leading_prefix(source, trimmed).to_string()
            }
        })
        .collect()
}

/// Materializes blank lines between list children as explicit `source_blank`
/// records so loose list spacing round-trips without resetting ordinals.
fn flush_pending_source_blanks(
    children: &mut Vec<PreparedBlockNode>,
    pending_blank_lines: &mut usize,
    pending_blank_start: usize,
    base_line: usize,
) {
    let count = std::mem::take(pending_blank_lines);
    for offset in 0..count {
        let line = base_line + pending_blank_start + offset;
        children.push(PreparedBlockNode::leaf_at(
            BlockRecord::source_blank(),
            line..line + 1,
        ));
    }
}
