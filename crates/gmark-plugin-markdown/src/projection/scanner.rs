// @author kongweiguang

use super::block_rules::*;
use super::region_rules::*;
use super::{ProjectionRegion, ProjectionRegionKind};
use crate::blocks::{BlockKind, CodeFenceOpening};
use crate::markdown::image::parse_standalone_image;
use crate::markdown::resource::ResourceRecord;
use crate::markdown::table::{
    collect_pipeless_table_region, collect_root_table_candidate_region,
    is_root_table_candidate_line, parse_root_table_region,
};

/// Returns the exclusive end line of one list item, honoring CommonMark lazy
/// continuation only while the preceding eligible leaf is a paragraph.
///
/// A heading list item cannot lazily absorb an unindented line, while an
/// indented line becomes its child block instead of extending the heading
/// title. A paragraph-interrupting block at column zero terminates the item
/// so the top-level scanner can reclassify it.
pub(crate) fn collect_list_item_region<T: AsRef<str>>(
    lines: &[T],
    start: usize,
    marker: &ListMarker,
) -> usize {
    let marker_indent_columns = marker.indent_columns;
    let marker_content_indent_columns = marker.content_indent_columns;
    let mut index = start + 1;
    let mut pending_blank_lines = 0usize;
    let mut open_fence: Option<CodeFenceOpening> = None;
    let mut paragraph_open = match marker.kind {
        BlockKind::HeadingListItem { .. } => false,
        BlockKind::TaskListItem { .. } => !marker.text.trim().is_empty(),
        _ => {
            let content = marker.text.trim_start();
            !content.is_empty() && !line_starts_non_paragraph_block(content)
        }
    };
    while index < lines.len() {
        let line = lines[index].as_ref();
        if let Some(fence) = open_fence.as_ref() {
            pending_blank_lines = 0;
            paragraph_open = false;
            if line.trim().is_empty() {
                // A blank line inside a fenced block remains part of the fence body.
                index += 1;
                continue;
            }
            let (indent_columns, _) = leading_indent_columns_and_bytes(line);
            if indent_columns < marker_content_indent_columns {
                // Resolve list container continuation before applying fence state:
                // an unterminated fence inside an item must end with the item when
                // the following line drops below its content indentation, otherwise
                // it swallows top-level blocks such as `# Outside`.
                return index;
            }
            let content = strip_leading_columns(line, marker_content_indent_columns)
                .unwrap_or_else(|| line.trim_start());
            if is_closing_fence(content, fence) {
                open_fence = None;
            }
            index += 1;
            continue;
        }
        if line.trim().is_empty() {
            pending_blank_lines += 1;
            paragraph_open = false;
            index += 1;
            continue;
        }

        let (indent_columns, _) = leading_indent_columns_and_bytes(line);

        if let Some(next_marker) = parse_list_item_marker(line) {
            if next_marker.indent_columns <= marker_indent_columns {
                return index.saturating_sub(pending_blank_lines);
            }
            if list_item_nested_marker_allowed(indent_columns, marker) {
                pending_blank_lines = 0;
                paragraph_open = false;
                index += 1;
                continue;
            }
            // Relative indent >= 4 is indented code, not a nested list marker.
        }

        if indent_columns >= marker_content_indent_columns {
            pending_blank_lines = 0;
            let content = strip_leading_columns(line, marker_content_indent_columns)
                .unwrap_or_else(|| line.trim_start());
            let (relative_columns, _) = leading_indent_columns_and_bytes(content);
            if relative_columns >= 4 {
                paragraph_open = false;
            } else if let Some(fence) = parse_opening_fence(content) {
                open_fence = Some(fence);
                paragraph_open = false;
            } else {
                paragraph_open = !line_starts_non_paragraph_block(content.trim_start());
            }
            index += 1;
            continue;
        }

        if indent_columns > marker_indent_columns {
            if pending_blank_lines == 0 && paragraph_open && !paragraph_interrupts_paragraph(line) {
                index += 1;
                continue;
            }
            return index.saturating_sub(pending_blank_lines);
        }

        if pending_blank_lines > 0 {
            return index.saturating_sub(pending_blank_lines);
        }
        if !paragraph_open || paragraph_interrupts_paragraph(line) {
            return index;
        }
        // Lazy paragraph continuation: the unindented line stays in this item.
        index += 1;
    }
    // 尾部空行属于根间分隔而非列表项内容，排除后根范围与空白分隔严格可逆。
    index.saturating_sub(pending_blank_lines)
}

/// CommonMark paragraph-interruption predicate used for lazy list continuation.
/// Block-level HTML, display math, footnote/reference definitions, tables and
/// other root block starts terminate lazy continuation so they are classified
/// as top-level blocks instead of being appended to list text.
fn paragraph_interrupts_paragraph(line: &str) -> bool {
    parse_opening_fence(line).is_some()
        || is_quote_start(line)
        || BlockKind::parse_atx_heading_line(line).is_some()
        || BlockKind::parse_separator_line(line)
        || parse_list_marker(line).is_some()
        || is_block_html_start(line)
        || is_display_math_start(line)
        || is_footnote_definition_start(line)
        || is_reference_definition_start(line)
        || is_root_table_candidate_line(line)
}

/// Classifies whether an item-content line starts a non-paragraph block.
fn line_starts_non_paragraph_block(content: &str) -> bool {
    paragraph_interrupts_paragraph(content)
        || is_block_html_start(content)
        || is_footnote_definition_start(content)
        || is_reference_definition_start(content)
        || is_display_math_start(content)
        || strip_indented_code_prefix(content).is_some()
}

pub fn looks_like_root_block_start(lines: &[String], index: usize) -> bool {
    let line = &lines[index];
    if line.trim().is_empty() {
        return true;
    }

    parse_opening_fence(line).is_some()
        || is_block_html_start(line)
        || is_footnote_definition_start(line)
        || is_reference_definition_start(line)
        || strip_indented_code_prefix(line).is_some()
        || parse_list_marker(line).is_some()
        || is_quote_start(line)
        || BlockKind::parse_atx_heading_line(line).is_some()
        || BlockKind::parse_separator_line(line)
        || lines
            .get(index + 1)
            .and_then(|next| BlockKind::parse_setext_underline(next))
            .is_some()
        || is_root_table_candidate_line(line)
        || is_display_math_start(line)
}

pub fn projection_region(
    kind: ProjectionRegionKind,
    lines: &[String],
    line_offsets: &[usize],
    start: usize,
    end: usize,
) -> ProjectionRegion {
    let byte_start = line_offsets[start];
    let byte_end = line_offsets[end - 1] + lines[end - 1].len();
    ProjectionRegion {
        kind,
        lines: start..end,
        bytes: byte_start..byte_end,
    }
}

pub fn collect_frontmatter_region(lines: &[String]) -> Option<usize> {
    let opening = lines.first()?.strip_prefix('\u{feff}').unwrap_or(&lines[0]);
    if opening.trim_end() != "---" {
        return None;
    }

    // YAML 文档结束标记必须从行首开始；缩进在标量内容里的 `---` 不能提前闭合。
    lines.iter().enumerate().skip(1).find_map(|(index, line)| {
        let fence = line.trim_end();
        matches!(fence, "---" | "...").then_some(index + 1)
    })
}

/// 将源码切分为顶层区域。该扫描不创建 Entity，可在后台线程执行。
pub fn scan_projection_regions(lines: &[String]) -> Vec<ProjectionRegion> {
    scan_projection_regions_from_offset(lines, true)
}

/// 扫描增量后缀时必须显式说明它是否仍位于文档起点，避免正文中的 `---`
/// 因切片后恰好落在首行而被误识别为 frontmatter。
pub fn scan_projection_regions_from_offset(
    lines: &[String],
    allow_frontmatter: bool,
) -> Vec<ProjectionRegion> {
    let mut line_offsets = Vec::with_capacity(lines.len());
    let mut byte_offset = 0usize;
    for line in lines {
        line_offsets.push(byte_offset);
        byte_offset += line.len() + 1;
    }

    let mut regions = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let start = index;
        let (kind, end) = scan_projection_region_at(lines, index, allow_frontmatter);
        index = end;
        regions.push(projection_region(kind, lines, &line_offsets, start, index));
    }
    regions
}

/// 从指定顶层行起点决定单个区域的类型与结束位置。
///
/// 与整篇扫描共享同一套分支顺序，保证增量窗口逐区域扫描与完整解析不会
/// 因为两处规则漂移而产生等价性缺口。
pub(crate) fn scan_projection_region_at(
    lines: &[String],
    start: usize,
    allow_frontmatter: bool,
) -> (ProjectionRegionKind, usize) {
    let mut index = start;
    let line = &lines[index];
    let kind;

    if allow_frontmatter
        && index == 0
        && let Some(end) = collect_frontmatter_region(lines)
    {
        index = end;
        kind = ProjectionRegionKind::Frontmatter;
    } else if line.trim().is_empty() {
        while index < lines.len() && lines[index].trim().is_empty() {
            index += 1;
        }
        kind = ProjectionRegionKind::Blank;
    } else if let Some(fence) = parse_opening_fence(line) {
        if let Some(closing) = find_matching_closing_fence(lines, index, &fence) {
            index = closing + 1;
            kind = ProjectionRegionKind::FencedCode;
        } else {
            index = collect_paragraph_region_end(lines, index);
            kind = ProjectionRegionKind::Paragraph;
        }
    } else if let Some(end) = collect_closed_html_comment_region(lines, index) {
        index = end;
        kind = ProjectionRegionKind::Comment;
    } else if is_block_html_start(line) {
        index = collect_block_html_region(lines, index);
        kind = ProjectionRegionKind::Html;
    } else if is_footnote_definition_start(line) {
        index = collect_footnote_definition_region(lines, index);
        kind = ProjectionRegionKind::FootnoteDefinition;
    } else if is_reference_definition_start(line) {
        index = collect_reference_definition_region(lines, index);
        kind = ProjectionRegionKind::ReferenceDefinition;
    } else if lines
        .get(index + 1)
        .and_then(|next| BlockKind::parse_setext_underline(next))
        .is_some()
    {
        index += 2;
        kind = ProjectionRegionKind::SetextHeading;
    } else if parse_standalone_image(line).is_some() {
        index += 1;
        kind = ProjectionRegionKind::StandaloneImage;
    } else if strip_indented_code_prefix(line).is_some() {
        index += 1;
        while index < lines.len()
            && (strip_indented_code_prefix(&lines[index]).is_some()
                || lines[index].trim().is_empty())
        {
            index += 1;
        }
        kind = ProjectionRegionKind::IndentedCode;
    } else if parse_list_marker(line).is_some() {
        while index < lines.len() {
            let Some(marker) = parse_list_item_marker(&lines[index]) else {
                break;
            };
            index = collect_list_item_region(lines, index, &marker);
        }
        kind = ProjectionRegionKind::List;
    } else if is_quote_start(line) {
        index = collect_quote_raw_region(lines, index);
        kind = ProjectionRegionKind::Quote;
    } else if ResourceRecord::parse(line, None).is_some() {
        index += 1;
        kind = ProjectionRegionKind::StandaloneResource;
    } else if BlockKind::parse_atx_heading_line(line).is_some() {
        index += 1;
        kind = ProjectionRegionKind::AtxHeading;
    } else if BlockKind::parse_separator_line(line) {
        index += 1;
        kind = ProjectionRegionKind::Separator;
    } else if is_root_table_candidate_line(line) {
        index = collect_root_table_candidate_region(lines, index);
        kind = ProjectionRegionKind::RootTableCandidate;
    } else if let Some(end) = collect_pipeless_table_region(lines, index)
        && parse_root_table_region(&lines[index..end]).is_some()
    {
        index = end;
        kind = ProjectionRegionKind::PipelessTable;
    } else if is_display_math_start(line) {
        index = collect_display_math_region(lines, index);
        kind = ProjectionRegionKind::DisplayMath;
    } else {
        index = collect_paragraph_region_end(lines, index);
        kind = ProjectionRegionKind::Paragraph;
    }

    (kind, index)
}

pub fn collect_paragraph_region_end(lines: &[String], start: usize) -> usize {
    let mut paragraph_lines = vec![lines[start].clone()];
    let mut index = start + 1;
    while index < lines.len() {
        if (lines[index].trim().is_empty() || looks_like_root_block_start(lines, index))
            && !paragraph_can_continue_through_boundary(&paragraph_lines, lines, index)
        {
            break;
        }
        paragraph_lines.push(lines[index].clone());
        index += 1;
    }
    index
}
