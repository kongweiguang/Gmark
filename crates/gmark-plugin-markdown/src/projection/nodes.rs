// @author kongweiguang

//! It enables secure processing of Markdown data in background threads, and converts it into `[PreparedBlockNode]` parsers.

use rayon::prelude::*;
use std::sync::Arc;

use gpui::SharedString;

use super::block_rules::*;
use super::region_rules::*;
use super::scanner::*;
use super::{PreparedBlockNode, ProjectionRegion, ProjectionRegionKind};
use crate::blocks::{BlockKind, BlockRecord, CalloutVariant};
use crate::markdown::footnote::parse_footnote_definition_head;
use crate::markdown::html::{HtmlSafetyClass, parse_html_document};
use crate::markdown::image::parse_standalone_image;
use crate::markdown::inline::InlineTextTree;
use crate::markdown::resource::ResourceRecord;
use crate::markdown::table::is_root_table_candidate_line;
use crate::render::latex::parse_display_math_source;
use crate::render::mermaid::is_mermaid_info_string;
pub fn prepare_projection_nodes(
    lines: &[String],
    regions: &[ProjectionRegion],
) -> Vec<Option<Arc<[PreparedBlockNode]>>> {
    prepare_projection_nodes_internal(lines, regions, true)
}

pub fn prepare_projection_nodes_internal(
    lines: &[String],
    regions: &[ProjectionRegion],
    allow_root_footnote_definitions: bool,
) -> Vec<Option<Arc<[PreparedBlockNode]>>> {
    if regions.len() >= 1024 {
        regions
            .par_iter()
            .map(|region| prepare_projection_region(lines, region, allow_root_footnote_definitions))
            .collect()
    } else {
        regions
            .iter()
            .map(|region| prepare_projection_region(lines, region, allow_root_footnote_definitions))
            .collect()
    }
}

pub fn prepare_projection_region(
    lines: &[String],
    region: &ProjectionRegion,
    allow_root_footnote_definitions: bool,
) -> Option<Arc<[PreparedBlockNode]>> {
    let region_lines = lines.get(region.lines.clone())?;
    let region_range = 0..region_lines.len();
    let markdown = || region_lines.join("\n");
    let records = match region.kind {
        ProjectionRegionKind::Blank => return None,
        ProjectionRegionKind::Frontmatter => vec![BlockRecord::raw_markdown(markdown())],
        ProjectionRegionKind::FootnoteDefinition => {
            if allow_root_footnote_definitions
                && let Some(node) = prepare_footnote_node_at(region_lines, 0)
            {
                return Some(Arc::from(vec![node].into_boxed_slice()));
            }
            return Some(Arc::from(
                vec![PreparedBlockNode::leaf_at(
                    BlockRecord::raw_markdown(markdown()),
                    region_range,
                )]
                .into_boxed_slice(),
            ));
        }
        ProjectionRegionKind::List => {
            let nodes = prepare_simple_list_nodes_at(region_lines, 0).unwrap_or_else(|| {
                super::fallback_list::collect_list_nodes_at(region_lines, 0, 0).0
            });
            return Some(Arc::from(nodes.into_boxed_slice()));
        }
        ProjectionRegionKind::Quote => {
            let node = prepare_simple_quote_node_at(region_lines, 0).unwrap_or_else(|| {
                super::fallback_quote::collect_quote_node_at(region_lines, 0, 0).0
            });
            return Some(Arc::from(vec![node].into_boxed_slice()));
        }
        ProjectionRegionKind::FencedCode => {
            vec![
                collect_fenced_code_record(region_lines, 0)
                    .map(|(record, _)| record)
                    .unwrap_or_else(|| native_record(BlockKind::Paragraph, markdown())),
            ]
        }
        ProjectionRegionKind::Comment => vec![BlockRecord::comment(markdown())],
        ProjectionRegionKind::Html => vec![html_or_raw_record(markdown())],
        ProjectionRegionKind::ReferenceDefinition => {
            vec![BlockRecord::raw_markdown(markdown())]
        }
        ProjectionRegionKind::SetextHeading => {
            let level = region_lines
                .get(1)
                .and_then(|line| BlockKind::parse_setext_underline(line));
            if let (Some(level), Some(title)) = (level, region_lines.first()) {
                vec![native_record(
                    BlockKind::Heading { level },
                    title.trim_end().to_string(),
                )]
            } else {
                vec![native_record(BlockKind::Paragraph, markdown())]
            }
        }
        ProjectionRegionKind::StandaloneImage => {
            vec![BlockRecord::paragraph(markdown().trim().to_string())]
        }
        ProjectionRegionKind::StandaloneResource => {
            vec![
                record_from_markdown_value(markdown().trim())
                    .unwrap_or_else(|| native_record(BlockKind::Paragraph, markdown())),
            ]
        }
        ProjectionRegionKind::IndentedCode => {
            vec![
                collect_indented_code_record(region_lines, 0)
                    .map(|(record, _)| record)
                    .unwrap_or_else(|| native_record(BlockKind::Paragraph, markdown())),
            ]
        }
        ProjectionRegionKind::AtxHeading => {
            if let Some(line) = region_lines.first()
                && let Some(parsed) = BlockKind::parse_atx_heading_line_parts(line)
            {
                let mut record = native_record(
                    BlockKind::Heading {
                        level: parsed.level,
                    },
                    parsed.content,
                );
                record.set_source_first_line_prefix(line[..parsed.content_range.start].to_string());
                if parsed.content_range.end < line.len() {
                    record
                        .set_source_first_line_suffix(line[parsed.content_range.end..].to_string());
                }
                vec![record]
            } else {
                vec![native_record(BlockKind::Paragraph, markdown())]
            }
        }
        ProjectionRegionKind::Separator => vec![BlockRecord::new(
            BlockKind::Separator,
            InlineTextTree::plain(String::new()),
        )],
        ProjectionRegionKind::RootTableCandidate => {
            if let Some(record) = record_from_markdown_value(&markdown())
                .filter(|record| record.kind == BlockKind::Table)
            {
                vec![record]
            } else {
                region_lines
                    .iter()
                    .cloned()
                    .map(BlockRecord::paragraph)
                    .collect()
            }
        }
        ProjectionRegionKind::PipelessTable => {
            vec![
                record_from_markdown_value(&markdown())
                    .unwrap_or_else(|| native_record(BlockKind::Paragraph, markdown())),
            ]
        }
        ProjectionRegionKind::DisplayMath => vec![math_or_raw_record(markdown())],
        ProjectionRegionKind::Paragraph => {
            vec![native_record(BlockKind::Paragraph, markdown())]
        }
    };
    let split_lines = region.kind == ProjectionRegionKind::RootTableCandidate
        && records.len() > 1
        && records.len() == region_lines.len();
    Some(Arc::from(
        records
            .into_iter()
            .enumerate()
            .map(|(index, record)| {
                let lines = if split_lines {
                    index..index + 1
                } else {
                    region_range.clone()
                };
                PreparedBlockNode::leaf_at(record, lines)
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    ))
}

fn record_from_markdown_value(markdown: &str) -> Option<BlockRecord> {
    let document = parse_markdown_value(markdown);
    let [block] = document.blocks.as_slice() else {
        return None;
    };
    BlockRecord::from_markdown_value(block)
}

/// The rapid projection in the background also carries the source code number, ensuring semantic consistency between simple lists and complex importers.
pub fn prepare_simple_list_nodes(lines: &[String]) -> Option<Vec<PreparedBlockNode>> {
    prepare_simple_list_nodes_at(lines, 0)
}

/// Parses simple lists based on relative row numbers within each region. The row numbers are measured relative to the starting point of the top-level region, allowing for smooth translation between different regions.
pub(crate) fn prepare_simple_list_nodes_at(
    lines: &[String],
    base_line: usize,
) -> Option<Vec<PreparedBlockNode>> {
    let mut nodes = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let marker = parse_list_item_marker(&lines[index])?;
        let item_end = collect_list_item_region(lines, index, &marker);
        let mut record = native_record(marker.kind.clone(), marker.text.clone());
        record.ordered_list_start = marker.ordered_start;
        apply_list_marker_metadata(&mut record, &marker);
        let mut node = PreparedBlockNode::leaf_at(record, base_line + index..base_line + item_end);
        if item_end > index + 1 {
            let body = &lines[index + 1..item_end];
            if body.iter().any(|line| line.trim().is_empty()) {
                return None;
            }
            let (indent, _) = leading_indent_columns_and_bytes(body.first()?);
            let nested_marker = parse_list_item_marker(body.first()?);
            if classify_list_item_indent(indent, &marker, nested_marker.is_some())
                != ListItemIndentClass::NestedListMarker
            {
                return None;
            }
            let nested = dedent_lines(body, indent);
            parse_list_item_marker(nested.first()?)?;
            let mut children = prepare_simple_list_nodes_at(&nested, base_line + index + 1)?;
            let stripped_prefix = source_prefix_before_content(&body[0], &nested[0]);
            prepend_source_prefix_to_nodes(&mut children, &stripped_prefix);
            node.children = children;
        }
        nodes.push(node);
        index = item_end;
    }
    (!nodes.is_empty()).then_some(nodes)
}

/// Copies exact marker/heading spelling metadata from a parsed list marker
/// onto the projected record until a canonical edit invalidates it.
pub(crate) fn apply_list_marker_metadata(record: &mut BlockRecord, marker: &ListMarker) {
    if let Some(prefix) = marker.source_first_line_prefix.as_ref() {
        record.set_source_first_line_prefix(prefix.clone());
    }
    if let Some(suffix) = marker.source_first_line_suffix.as_ref() {
        record.set_source_first_line_suffix(suffix.clone());
    }
}

/// Computes the exact source prefix removed from a line to obtain its parsed
/// content, falling back to leading whitespace when content was normalized.
pub(crate) fn source_prefix_before_content(source_line: &str, content_line: &str) -> String {
    if let Some(prefix) = source_line.strip_suffix(content_line) {
        prefix.to_string()
    } else {
        let trimmed = source_line.trim_start_matches([' ', '\t']);
        source_line[..source_line.len().saturating_sub(trimmed.len())].to_string()
    }
}

/// Prepends a dedented parent prefix to nested nodes' stored spelling metadata
/// so source mapping still resolves full document line prefixes after recursion.
pub(crate) fn prepend_source_prefix_to_nodes(nodes: &mut [PreparedBlockNode], prefix: &str) {
    if prefix.is_empty() {
        return;
    }
    for node in nodes {
        if let Some(existing) = node.record.source_first_line_prefix() {
            node.record
                .set_source_first_line_prefix(format!("{prefix}{existing}"));
        }
        let continuation = node.record.source_continuation_prefixes().to_vec();
        if !continuation.is_empty() {
            let continuation = continuation
                .into_iter()
                .map(|existing| format!("{prefix}{existing}"))
                .collect();
            node.record.set_source_continuation_prefixes(continuation);
        }
        prepend_source_prefix_to_nodes(&mut node.children, prefix);
    }
}

pub fn prepare_simple_quote_node(lines: &[String]) -> Option<PreparedBlockNode> {
    prepare_simple_quote_node_at(lines, 0)
}

/// Parse simple references/callouts using absolute line offsets; keep the `>` intact, and the sub-paragraphs start from the second line.
pub(crate) fn prepare_simple_quote_node_at(
    lines: &[String],
    base_line: usize,
) -> Option<PreparedBlockNode> {
    let mut dequoted = Vec::with_capacity(lines.len());
    for line in lines {
        let content = strip_one_quote_level(line)?;
        if content.trim().is_empty() {
            return None;
        }
        dequoted.push(content);
    }

    let is_nested = |index: usize| {
        let line = &dequoted[index];
        parse_list_marker(line).is_some()
            || is_quote_start(line)
            || parse_opening_fence(line).is_some()
            || strip_indented_code_prefix(line).is_some()
            || quote_content_starts_unsupported(&dequoted, index)
            || parse_standalone_image(line).is_some()
    };
    if (0..dequoted.len()).any(is_nested) {
        return None;
    }

    if let Some((variant, title)) = dequoted
        .first()
        .and_then(|line| CalloutVariant::parse_header_line(line))
    {
        let children = if dequoted.len() > 1 {
            vec![PreparedBlockNode::leaf_at(
                native_record(BlockKind::Paragraph, dequoted[1..].join("\n")),
                base_line + 1..base_line + dequoted.len(),
            )]
        } else {
            Vec::new()
        };
        return Some(PreparedBlockNode {
            record: native_record(BlockKind::Callout(variant), title),
            children,
            source_lines: Some(base_line..base_line + lines.len()),
        });
    }

    Some(PreparedBlockNode::leaf_at(
        native_record(BlockKind::Quote, dequoted.join("\n")),
        base_line..base_line + lines.len(),
    ))
}

pub fn prepare_footnote_node(lines: &[String]) -> Option<PreparedBlockNode> {
    prepare_footnote_node_at(lines, 0)
}

/// Parse the footnote definition based on the absolute row offset; when there is no text in the first row, the line numbers of the sub-block start from the next row for mapping.
pub(crate) fn prepare_footnote_node_at(
    lines: &[String],
    base_line: usize,
) -> Option<PreparedBlockNode> {
    let (id, first_line) = parse_footnote_definition_head(lines.first()?)?;
    let mut body_lines = Vec::new();
    let body_line_offset = if first_line.is_empty() {
        base_line + 1
    } else {
        base_line
    };
    if !first_line.is_empty() {
        body_lines.push(first_line);
    }
    for line in lines.iter().skip(1) {
        if line.trim().is_empty() {
            body_lines.push(String::new());
        } else {
            body_lines.push(
                strip_leading_columns(line, 4)
                    .unwrap_or(line.as_str())
                    .to_string(),
            );
        }
    }

    let children = prepare_complete_nodes_at(&body_lines, false, body_line_offset)?;
    Some(PreparedBlockNode {
        record: BlockRecord::new(BlockKind::FootnoteDefinition, InlineTextTree::plain(id)),
        children,
        source_lines: Some(base_line..base_line + lines.len()),
    })
}

pub fn prepare_complete_nodes(
    lines: &[String],
    allow_root_footnote_definitions: bool,
) -> Option<Vec<PreparedBlockNode>> {
    prepare_complete_nodes_at(lines, allow_root_footnote_definitions, 0)
}

/// Complete analysis of the local row segment and restore the row number offset of the corresponding area, so that nested containers such as footnotes can maintain the precise range of sub-blocks.
pub(crate) fn prepare_complete_nodes_at(
    lines: &[String],
    allow_root_footnote_definitions: bool,
    line_offset: usize,
) -> Option<Vec<PreparedBlockNode>> {
    let regions = scan_projection_regions(lines);
    let prepared =
        prepare_projection_nodes_internal(lines, &regions, allow_root_footnote_definitions);
    let mut roots: Vec<PreparedBlockNode> = Vec::new();
    for (index, (region, nodes)) in regions.iter().zip(prepared).enumerate() {
        if region.kind == ProjectionRegionKind::Blank {
            let previous_is_list = roots
                .last()
                .is_some_and(|node| node.record.kind.is_list_item());
            let next_is_list = regions
                .get(index + 1)
                .is_some_and(|next| next.kind == ProjectionRegionKind::List);
            let blank_count = region.lines.len();
            let preserved = if roots.is_empty() || (previous_is_list && next_is_list) {
                blank_count
            } else {
                blank_count.saturating_sub(1)
            };
            let blank_start = line_offset + region.lines.start;
            roots.extend((0..preserved).map(|offset| {
                PreparedBlockNode::leaf_at(
                    BlockRecord::source_blank(),
                    blank_start + offset..blank_start + offset + 1,
                )
            }));
        } else {
            let shift = line_offset + region.lines.start;
            for node in nodes?.iter() {
                let mut node = node.clone();
                shift_node_source_lines(&mut node, shift);
                roots.push(node);
            }
        }
    }
    Some(roots)
}

/// Shifts every nested node's region-relative source line range by `shift`.
fn shift_node_source_lines(node: &mut PreparedBlockNode, shift: usize) {
    if shift == 0 {
        return;
    }
    if let Some(lines) = node.source_lines.as_mut() {
        lines.start = lines.start.saturating_add(shift);
        lines.end = lines.end.saturating_add(shift);
    }
    for child in &mut node.children {
        shift_node_source_lines(child, shift);
    }
}

pub fn code_block_record(language: Option<SharedString>, content: String) -> BlockRecord {
    BlockRecord::new(
        BlockKind::CodeBlock { language },
        InlineTextTree::plain(content),
    )
}

pub fn collect_fenced_code_record(lines: &[String], start: usize) -> Option<(BlockRecord, usize)> {
    let fence = parse_opening_fence(&lines[start])?;
    let closing_index = find_matching_closing_fence(lines, start, &fence)?;
    if is_mermaid_info_string(fence.language.as_ref().map(|language| language.as_ref())) {
        return Some((
            BlockRecord::mermaid(lines[start..=closing_index].join("\n")),
            closing_index + 1,
        ));
    }

    let content = lines[start + 1..closing_index].join("\n");
    Some((
        code_block_record(fence.language.clone(), content),
        closing_index + 1,
    ))
}

pub fn collect_indented_code_record(
    lines: &[String],
    start: usize,
) -> Option<(BlockRecord, usize)> {
    let stripped = strip_indented_code_prefix(&lines[start])?;
    let mut code_lines = vec![stripped.to_string()];
    let mut code_index = start + 1;
    while code_index < lines.len() {
        if let Some(stripped) = strip_indented_code_prefix(&lines[code_index]) {
            code_lines.push(stripped.to_string());
            code_index += 1;
        } else if lines[code_index].trim().is_empty() {
            code_lines.push(String::new());
            code_index += 1;
        } else {
            break;
        }
    }
    Some((code_block_record(None, code_lines.join("\n")), code_index))
}

pub fn html_or_raw_record(markdown: String) -> BlockRecord {
    let document = parse_html_document(&markdown);
    if document.safety == HtmlSafetyClass::Semantic
        && !should_keep_unclosed_html_projection_raw(&markdown)
    {
        // Reuse the already categorized HtmlDocument, avoiding the need to parse BlockRecord::html again.
        let mut record = BlockRecord::with_plain_text(BlockKind::HtmlBlock, markdown.clone());
        record.html = Some(document);
        record.raw_fallback = Some(markdown);
        record
    } else {
        BlockRecord::raw_markdown(markdown)
    }
}

/// Retain the editor's semantic fallback for unclosed block HTML source.
///
/// The domain layer still utilizes HTML5's automatic repair capabilities from html5ever. Only
/// Markdown projection is restricted here, to prevent an unclosed line-end tag from absorbing
/// subsequent text and then reverting back to the original editing boundary in visual HTML format.
/// Fully closed segments and domain tests are not affected by this limitation.
fn should_keep_unclosed_html_projection_raw(markdown: &str) -> bool {
    let first_line = markdown.lines().next().unwrap_or_default();
    let Some(HtmlBlockStart::Tag {
        name,
        self_closing,
        closes_same_line,
    }) = parse_html_block_start(first_line)
    else {
        return false;
    };
    if self_closing || closes_same_line {
        return false;
    }

    let lower = markdown.to_ascii_lowercase();
    !lower.contains(&format!("</{}", name.to_ascii_lowercase()))
}

pub fn math_or_raw_record(markdown: String) -> BlockRecord {
    if parse_display_math_source(&markdown).is_some() {
        BlockRecord::math(markdown)
    } else {
        BlockRecord::raw_markdown(markdown)
    }
}

pub fn native_record(kind: BlockKind, markdown: String) -> BlockRecord {
    if kind == BlockKind::Paragraph
        && let Some(resource) = ResourceRecord::parse(&markdown, None)
    {
        return BlockRecord::resource(resource);
    }
    BlockRecord::new(kind, InlineTextTree::from_markdown(&markdown))
}

pub fn is_standalone_image_paragraph(lines: &[String]) -> bool {
    lines.len() == 1 && parse_standalone_image(&lines[0]).is_some()
}

pub fn starts_with_standalone_image_child_paragraph(lines: &[String]) -> bool {
    if lines.is_empty() || !is_standalone_image_paragraph(&lines[..1]) {
        return false;
    }

    lines.get(1).is_none_or(|next| {
        next.trim().is_empty()
            || parse_list_marker(next).is_some()
            || is_quote_start(next)
            || parse_opening_fence(next).is_some()
            || strip_indented_code_prefix(next).is_some()
            || is_block_html_start(next)
            || is_footnote_definition_start(next)
            || is_reference_definition_start(next)
            || is_root_table_candidate_line(next)
            || is_display_math_start(next)
    })
}
