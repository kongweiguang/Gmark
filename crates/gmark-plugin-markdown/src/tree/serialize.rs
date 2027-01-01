// @author kongweiguang

//! Serializes the [DocumentTree] block tree into canonical Markdown lines; line indentation is decided by the shared [ListLayout].

use super::*;
use crate::blocks::ListLayout;
use crate::markdown::table::serialize_table_markdown_lines;

/// Root-level blank-line separator before the next non-empty block.
///
/// Consecutive list items keep only pending explicit blank roots; other root
/// boundaries reserve one blank line unless an explicit blank root already
/// accounts for it. Shared with source mapping so byte offsets stay exact.
pub(crate) fn root_blank_separator_count(
    previous_was_list_item: bool,
    current_is_list_item: bool,
    pending_empty_roots: usize,
) -> usize {
    if previous_was_list_item && current_is_list_item {
        pending_empty_roots
    } else {
        pending_empty_roots + 1
    }
}

/// Whether a list-item child needs a synthetic leading blank line so it does
/// not merge into the item's own title paragraph. Heading list items already
/// end their title as a heading block, so a following body paragraph parses
/// separately without an added blank line. Explicit `source_blank` children
/// already supply blank lines, so never double-emit them.
pub(crate) fn list_child_requires_leading_blank(
    child: &Block,
    previous_was_source_blank: bool,
    parent_kind: &BlockKind,
) -> bool {
    if previous_was_source_blank || parent_kind.is_heading_list_item() {
        return false;
    }
    if child.kind() != BlockKind::Paragraph || !child.children.is_empty() {
        return false;
    }
    let markdown = child.record.title_markdown();
    !markdown.is_empty() && parse_standalone_image(&markdown).is_none()
}

impl DocumentTree {
    pub(super) fn is_empty_root_paragraph(block: &Block) -> bool {
        block.kind() == BlockKind::Paragraph
            && block.record.title.visible_text().is_empty()
            && block.children.is_empty()
    }

    pub(crate) fn collect_root_markdown_lines(
        blocks: &[Entity<Block>],
        cx: &App,
        lines: &mut Vec<String>,
    ) {
        let mut pending_empty_roots = 0usize;
        let mut wrote_non_empty_root = false;
        let mut previous_was_list_item = false;

        for block in blocks {
            let block_ref = block.read(cx);
            if Self::is_empty_root_paragraph(block_ref) {
                pending_empty_roots += 1;
                continue;
            }

            let current_is_list_item = block_ref.kind().is_list_item();
            if wrote_non_empty_root {
                let separator_count = root_blank_separator_count(
                    previous_was_list_item,
                    current_is_list_item,
                    pending_empty_roots,
                );
                lines.extend(std::iter::repeat_n(String::new(), separator_count));
            } else if pending_empty_roots > 0 {
                lines.extend(std::iter::repeat_n(String::new(), pending_empty_roots));
            }

            Self::collect_single_block_markdown_lines(block_ref, ListLayout::root(), cx, lines);
            wrote_non_empty_root = true;
            pending_empty_roots = 0;
            previous_was_list_item = current_is_list_item;
        }

        if wrote_non_empty_root {
            if pending_empty_roots > 0 {
                lines.extend(std::iter::repeat_n(String::new(), pending_empty_roots + 1));
            }
        } else if pending_empty_roots > 1 {
            lines.extend(std::iter::repeat_n(String::new(), pending_empty_roots));
        }
    }

    pub(super) fn collect_single_block_markdown_lines(
        block_ref: &Block,
        layout: ListLayout,
        cx: &App,
        lines: &mut Vec<String>,
    ) {
        if block_ref.record.is_source_blank() {
            lines.push(String::new());
            return;
        }
        match block_ref.kind() {
            BlockKind::Table => {
                if let Some(table) = block_ref.record.table.as_ref() {
                    lines.extend(serialize_table_markdown_lines(table));
                }
            }
            BlockKind::CodeBlock { language } => {
                let indentation = layout.indentation();
                let lang_str = language.as_ref().map(|s| s.as_ref()).unwrap_or("");
                let content = block_ref.record.title.visible_text();
                let fence = crate::markdown::fence::safe_code_fence_with_info(
                    &content,
                    language.as_ref().map(|language| language.as_ref()),
                );
                lines.push(format!("{indentation}{fence}{lang_str}"));
                for code_line in content.split('\n') {
                    if indentation.is_empty() {
                        lines.push(code_line.to_string());
                    } else {
                        lines.push(format!("{indentation}{code_line}"));
                    }
                }
                lines.push(format!("{indentation}{fence}"));
            }
            BlockKind::Quote => {
                let title_markdown =
                    CalloutVariant::escape_plain_quote_header(&block_ref.record.title_markdown());
                let indentation = layout.indentation();
                if !title_markdown.is_empty() || block_ref.children.is_empty() {
                    for line in title_markdown.split('\n') {
                        lines.push(format!("{indentation}> {line}"));
                    }
                }

                if !block_ref.children.is_empty() {
                    let mut child_lines = Vec::new();
                    Self::collect_markdown_lines(
                        &block_ref.children,
                        layout,
                        cx,
                        &mut child_lines,
                        false,
                    );
                    lines.extend(
                        child_lines
                            .into_iter()
                            .map(|line| format!("{indentation}> {line}")),
                    );
                }
            }
            BlockKind::Callout(variant) => {
                let indentation = layout.indentation();
                lines.push(format!(
                    "{indentation}> {}",
                    variant.header_markdown(&block_ref.record.title_markdown())
                ));
                if !block_ref.children.is_empty() {
                    let mut child_lines = Vec::new();
                    Self::collect_markdown_lines(
                        &block_ref.children,
                        layout,
                        cx,
                        &mut child_lines,
                        false,
                    );
                    lines.extend(
                        child_lines
                            .into_iter()
                            .map(|line| format!("{indentation}> {line}")),
                    );
                }
            }
            BlockKind::FootnoteDefinition => {
                let indentation = layout.indentation();
                let id = block_ref.record.title.visible_text();
                let Some(first_child) = block_ref.children.first().cloned() else {
                    lines.push(format!("{indentation}[^{}]:", id));
                    return;
                };
                let first_is_paragraph = first_child.read(cx).kind() == BlockKind::Paragraph;
                let footnote_child_layout =
                    ListLayout::with_columns(layout.indent_columns().saturating_add(4));
                if first_is_paragraph {
                    let first_title = first_child.read(cx).record.title_markdown();
                    let mut first_lines = first_title.split('\n');
                    let first_line = first_lines.next().unwrap_or_default();
                    lines.push(format!("{indentation}[^{}]: {}", id, first_line));
                    for line in first_lines {
                        if line.is_empty() {
                            lines.push(String::new());
                        } else {
                            lines.push(format!("{indentation}    {line}"));
                        }
                    }

                    if block_ref.children.len() > 1 {
                        lines.push(String::new());
                        Self::collect_markdown_lines(
                            &block_ref.children[1..],
                            footnote_child_layout,
                            cx,
                            lines,
                            true,
                        );
                    }
                } else {
                    lines.push(format!("{indentation}[^{}]:", id));
                    Self::collect_markdown_lines(
                        &block_ref.children,
                        footnote_child_layout,
                        cx,
                        lines,
                        true,
                    );
                }
            }
            BlockKind::RawMarkdown
            | BlockKind::Comment
            | BlockKind::HtmlBlock
            | BlockKind::MathBlock
            | BlockKind::MermaidBlock => {
                let indentation = layout.indentation();
                let owned_markdown;
                let raw_markdown = match block_ref.record.raw_fallback.as_deref() {
                    Some(raw) => raw,
                    None => {
                        owned_markdown = block_ref.record.title_markdown();
                        owned_markdown.as_str()
                    }
                };
                for line in raw_markdown.split('\n') {
                    if indentation.is_empty() {
                        lines.push(line.to_string());
                    } else {
                        lines.push(format!("{indentation}{line}"));
                    }
                }
            }
            BlockKind::BulletedListItem
            | BlockKind::TaskListItem { .. }
            | BlockKind::NumberedListItem
            | BlockKind::HeadingListItem { .. } => {
                lines.push(
                    block_ref
                        .record
                        .markdown_line(layout, block_ref.list_ordinal),
                );
                let marker_width = block_ref.record.list_marker_width(block_ref.list_ordinal);
                let child_layout = layout.nested(marker_width);
                let mut previous_was_source_blank = false;
                for child in &block_ref.children {
                    let child_ref = child.read(cx);
                    if child_ref.record.is_source_blank() {
                        lines.push(String::new());
                        previous_was_source_blank = true;
                        continue;
                    }
                    if list_child_requires_leading_blank(
                        child_ref,
                        previous_was_source_blank,
                        &block_ref.kind(),
                    ) {
                        lines.push(String::new());
                    }
                    Self::collect_single_block_markdown_lines(child_ref, child_layout, cx, lines);
                    previous_was_source_blank = false;
                }
            }
            _ => {
                lines.push(
                    block_ref
                        .record
                        .markdown_line(layout, block_ref.list_ordinal),
                );
                Self::collect_markdown_lines(&block_ref.children, layout, cx, lines, false);
            }
        }
    }

    fn collect_markdown_lines(
        blocks: &[Entity<Block>],
        layout: ListLayout,
        cx: &App,
        lines: &mut Vec<String>,
        blank_line_between_siblings: bool,
    ) {
        let mut first = true;
        let mut previous_was_list_item = false;
        for block in blocks {
            let current_is_list_item = block.read(cx).kind().is_list_item();
            if !first
                && blank_line_between_siblings
                && !(previous_was_list_item && current_is_list_item)
            {
                lines.push(String::new());
            }
            first = false;

            let block_ref = block.read(cx);
            Self::collect_single_block_markdown_lines(block_ref, layout, cx, lines);
            previous_was_list_item = current_is_list_item;
        }
    }
}
