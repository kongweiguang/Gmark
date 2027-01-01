// @author kongweiguang

use super::*;
use crate::blocks::HeadingListMarker;

impl Block {
    pub fn markdown_range_to_current_range(&self, range: Range<usize>) -> Range<usize> {
        if self.uses_raw_text_editing() || self.kind().is_code_block() {
            let len = self.visible_len();
            return range.start.min(len)..range.end.min(len);
        }

        let clean_range = self
            .record
            .title
            .markdown_offset_map()
            .markdown_to_visible_range(range);
        self.clean_to_current_range(clean_range)
    }

    pub fn markdown_offset_to_current_offset(&self, offset: usize) -> usize {
        self.markdown_range_to_current_range(offset..offset).start
    }

    pub fn prepare_undo_capture(&self, kind: UndoCaptureKind, cx: &mut Context<Self>) {
        cx.emit(BlockEvent::PrepareUndo { kind });
    }

    pub fn utf16_to_utf8_in(text: &str, offset: usize) -> usize {
        gmark_ui::text::ime::utf16_to_utf8(text, offset)
    }

    pub fn utf8_to_utf16_in(text: &str, offset: usize) -> usize {
        gmark_ui::text::ime::utf8_to_utf16(text, offset)
    }

    pub fn utf16_range_to_utf8_in(text: &str, range_utf16: &Range<usize>) -> Range<usize> {
        gmark_ui::text::ime::utf16_range_to_utf8(text, range_utf16)
    }

    pub fn utf8_range_to_utf16_in(text: &str, range: &Range<usize>) -> Range<usize> {
        gmark_ui::text::ime::utf8_range_to_utf16(text, range)
    }

    /// Detect Markdown shortcut prefixes in the edited title and convert the
    /// block's kind accordingly (e.g. `"- " -> BulletedListItem`).
    ///
    /// Only triggers when the current kind is [`BlockKind::Paragraph`].
    /// Returns the potentially updated kind, the title with prefix stripped,
    /// the new cursor offset, and the number of prefix characters removed.
    pub(super) fn normalize_after_title_edit(
        &self,
        mut next_title: InlineTextTree,
        cursor: usize,
        prefix_edit_at_start: bool,
    ) -> (BlockKind, InlineTextTree, usize, usize) {
        if self.is_table_cell() {
            return (self.kind(), next_title, cursor, 0);
        }

        if !self.uses_raw_text_editing() && self.kind() == BlockKind::Paragraph {
            let visible_text = next_title.visible_text();
            if let Some((kind, prefix_len)) = BlockKind::detect_markdown_shortcut(&visible_text) {
                next_title.remove_visible_prefix(prefix_len);
                return (
                    kind,
                    next_title,
                    cursor.saturating_sub(prefix_len),
                    prefix_len,
                );
            }
        }

        if !self.uses_raw_text_editing()
            && matches!(
                self.kind(),
                BlockKind::BulletedListItem | BlockKind::NumberedListItem
            )
        {
            let visible_text = next_title.visible_text();
            if let Some((BlockKind::Heading { level }, prefix_len)) =
                BlockKind::detect_markdown_shortcut(&visible_text)
            {
                let marker = if self.kind().is_numbered_list_item() {
                    HeadingListMarker::Numbered
                } else {
                    HeadingListMarker::Bulleted
                };
                next_title.remove_visible_prefix(prefix_len);
                return (
                    BlockKind::HeadingListItem { level, marker },
                    next_title,
                    cursor.saturating_sub(prefix_len),
                    prefix_len,
                );
            }
        }

        // Reverse shortcut: Only recognizes the `1. ` / `- ` prefixes when text is actually
        // inserted at the beginning of a heading. This converts ordinary headings into list item
        // headings with their original level. Edits in unrelated positions do not reapply the
        // existing literals.
        if !self.uses_raw_text_editing()
            && prefix_edit_at_start
            && let BlockKind::Heading { level } = self.kind()
        {
            let visible_text = next_title.visible_text();
            if let Some((detected, prefix_len)) = BlockKind::detect_markdown_shortcut(&visible_text)
            {
                let marker = match detected {
                    BlockKind::BulletedListItem => Some(HeadingListMarker::Bulleted),
                    BlockKind::NumberedListItem => Some(HeadingListMarker::Numbered),
                    _ => None,
                };
                if let Some(marker) = marker {
                    next_title.remove_visible_prefix(prefix_len);
                    return (
                        BlockKind::HeadingListItem { level, marker },
                        next_title,
                        cursor.saturating_sub(prefix_len),
                        prefix_len,
                    );
                }
            }
        }

        if !self.uses_raw_text_editing() && self.kind() == BlockKind::BulletedListItem {
            let visible_text = next_title.visible_text();
            if let Some((checked, prefix_len)) =
                BlockKind::parse_task_list_item_prefix(&visible_text)
            {
                next_title.remove_visible_prefix(prefix_len);
                return (
                    BlockKind::TaskListItem { checked },
                    next_title,
                    cursor.saturating_sub(prefix_len),
                    prefix_len,
                );
            }
        }

        (self.kind(), next_title, cursor, 0)
    }

    pub(super) fn quote_line_starts_block_syntax(line: &str) -> bool {
        let trimmed_end = line.trim_end();
        if trimmed_end.is_empty() {
            return false;
        }

        let leading_spaces = trimmed_end.bytes().take_while(|b| *b == b' ').count();
        if leading_spaces >= 4 {
            return true;
        }

        BlockKind::detect_markdown_shortcut(&format!("{trimmed_end} "))
            .is_some_and(|(kind, _)| kind != BlockKind::Paragraph)
            || BlockKind::parse_code_fence_opening(trimmed_end).is_some()
            || BlockKind::parse_separator_line(trimmed_end)
            || BlockKind::parse_atx_heading_line(trimmed_end).is_some()
    }

    pub(crate) fn multiline_quote_edit_requires_reparse(text: &str) -> bool {
        text.split('\n')
            .skip(1)
            .any(Self::quote_line_starts_block_syntax)
    }

    pub(super) fn adjust_range_for_shortcut(
        range: &Range<usize>,
        removed_prefix_len: usize,
    ) -> Range<usize> {
        range.start.saturating_sub(removed_prefix_len)..range.end.saturating_sub(removed_prefix_len)
    }

    pub(super) fn projected_styles_touching_display_range(
        &self,
        display_range: &Range<usize>,
    ) -> Vec<(usize, StyleFlag)> {
        let mut targets = Vec::new();
        for segment in self.projection_segments() {
            let touches = display_range.start < segment.display_range.end
                && segment.display_range.start < display_range.end;
            if touches
                && matches!(
                    segment.kind,
                    ExpandedInlineSegmentKind::OpeningDelimiter(_)
                        | ExpandedInlineSegmentKind::ClosingDelimiter(_)
                )
            {
                let kind = match segment.kind {
                    ExpandedInlineSegmentKind::OpeningDelimiter(kind)
                    | ExpandedInlineSegmentKind::ClosingDelimiter(kind) => kind,
                    _ => continue,
                };
                if let Some(flag) = kind.style_flag() {
                    let target = (segment.fragment_index, flag);
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
            }
        }
        targets
    }

    pub(super) fn clean_offset_before_fragment_index(
        fragments: &[InlineFragment],
        index: usize,
    ) -> usize {
        fragments
            .iter()
            .take(index)
            .map(|fragment| fragment.text.len())
            .sum()
    }

    pub(super) fn replacement_is_pure_link_run(fragments: &[InlineFragment]) -> bool {
        let Some(first_link) = fragments
            .first()
            .and_then(|fragment| fragment.link.as_ref())
        else {
            return false;
        };

        fragments
            .iter()
            .all(|fragment| fragment.link.as_ref() == Some(first_link))
    }

    /// The link tag maintains the existing projection selection; the pure link fast path also needs to reject read-only operations first, to avoid bypassing the boundary by writing directly at the title.
    pub(super) fn apply_link_projection_edit(
        &mut self,
        link_run: &ExpandedLinkRun,
        visible_range: Range<usize>,
        new_text: &str,
        selected_range_relative: Option<Range<usize>>,
        mark_inserted_text: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        let local_visible_range = visible_range.start - link_run.display_range.start
            ..visible_range.end - link_run.display_range.start;
        let local_display_text = self.display_text()[link_run.display_range.clone()].to_string();
        let local_tree = InlineTextTree::plain(local_display_text);
        let local_result = local_tree.replace_visible_range_with_link_references(
            local_visible_range.clone(),
            new_text,
            InlineInsertionAttributes::default(),
            &self.link_reference_definitions,
        );
        let replacement_fragments = local_result.tree.fragments.clone();

        let replacement_start = link_run.start_fragment_index;
        let replacement_clean_start = Self::clean_offset_before_fragment_index(
            &self.record.title.fragments,
            replacement_start,
        );
        let mut next_title = self.record.title.clone();
        next_title.replace_fragment_range(
            link_run.start_fragment_index..link_run.end_fragment_index,
            replacement_fragments.clone(),
        );

        if Self::replacement_is_pure_link_run(&replacement_fragments) {
            let old_kind = self.record.kind.clone();
            let old_title = self.record.title.clone();
            self.record.set_title(next_title.clone());
            self.sync_edit_mode_from_kind();
            self.sync_render_cache();

            let replacement_visible_len = replacement_fragments
                .iter()
                .map(|fragment| fragment.text.len())
                .sum::<usize>();
            let selected_clean =
                replacement_clean_start..replacement_clean_start + replacement_visible_len;
            self.rebuild_inline_projection(selected_clean.clone(), None);

            let local_selected = selected_range_relative.clone().unwrap_or_else(|| {
                let cursor = local_visible_range.start + new_text.len();
                cursor..cursor
            });
            if let Some(projected_link_run) = self.projection.as_ref().and_then(|projection| {
                projection
                    .link_runs
                    .iter()
                    .find(|run| run.clean_range == selected_clean)
            }) {
                let start = projected_link_run.display_range.start
                    + local_selected
                        .start
                        .min(projected_link_run.display_range.len());
                let end = projected_link_run.display_range.start
                    + local_selected
                        .end
                        .min(projected_link_run.display_range.len());
                self.selected_range = start..end;
                self.selection_reversed = false;
                self.marked_range = if mark_inserted_text && !new_text.is_empty() {
                    Some(start..end)
                } else {
                    None
                };
                self.collapsed_caret_affinity = CollapsedCaretAffinity::Default;
                self.cursor_blink_epoch = Instant::now();
                self.clear_vertical_motion();
                if self.record.kind != old_kind || self.record.title != old_title {
                    cx.emit(BlockEvent::Changed);
                }
                cx.notify();
                return;
            }
        }

        let local_selected = selected_range_relative.as_ref().map(|relative| {
            let absolute = local_visible_range.start + relative.start
                ..local_visible_range.start + relative.end;
            local_result.map_range(&absolute)
        });
        let cursor = local_selected
            .as_ref()
            .map(|range| range.end)
            .unwrap_or_else(|| local_result.map_offset(local_visible_range.start + new_text.len()));
        let prefix = replacement_clean_start;
        let selected_clean = local_selected.map(|range| prefix + range.start..prefix + range.end);
        let marked_clean = if mark_inserted_text && !new_text.is_empty() {
            let inserted_range =
                local_visible_range.start..local_visible_range.start + new_text.len();
            let mapped = local_result.map_range(&inserted_range);
            Some(prefix + mapped.start..prefix + mapped.end)
        } else {
            None
        };
        self.apply_title_edit(
            next_title,
            prefix + cursor,
            TitleEditOptions {
                marked_range_clean: marked_clean,
                selected_range_clean: selected_clean.clone(),
                selected_range_reversed: selected_clean
                    .as_ref()
                    .and_then(|range| (!range.is_empty()).then_some(false)),
                caret_may_have_closed_span: false,
                caret_before_existing_closer: false,
                prefix_edit_at_start: false,
            },
            cx,
        );
    }
}
