// @author kongweiguang

//! Inline heading properties inheritance, heading replacement transactions, and editing interfaces for visible range.

use std::ops::Range;

use gpui::Context;

use super::*;
use crate::blocks::state::{BlockEvent, BlockKind};
use crate::markdown::inline::{InlineFragment, InlineInsertionAttributes, InlineTextTree};

/// The block heading replacement process carries over the selection, IME pre-editing markers, and closure affinity options.
#[derive(Clone, Debug, Default)]
pub struct TitleEditOptions {
    pub marked_range_clean: Option<Range<usize>>,
    pub selected_range_clean: Option<Range<usize>>,
    pub selected_range_reversed: Option<bool>,
    pub caret_may_have_closed_span: bool,
    pub caret_before_existing_closer: bool,
    /// Does this edit actually insert text at the heading prefix (offset 0)? It is used only for
    /// quick conversion of heading lists, to avoid editing in irrelevant positions or
    /// reinterpreting existing literals.
    pub prefix_edit_at_start: bool,
}

impl Block {
    fn insertion_attributes_for_current_offset(
        &self,
        current_offset: usize,
    ) -> InlineInsertionAttributes {
        if self.uses_raw_text_editing() {
            return InlineInsertionAttributes::default();
        }

        if self.projection.is_none() {
            return self
                .record
                .title
                .attributes_for_insertion_at(current_offset);
        }

        for segment in self.projection_segments() {
            match segment.kind {
                ExpandedInlineSegmentKind::StyledText
                    if current_offset >= segment.display_range.start
                        && current_offset <= segment.display_range.end =>
                {
                    let fragment = &self.record.title.fragments[segment.fragment_index];
                    return InlineInsertionAttributes {
                        style: fragment.style,
                        html_style: fragment.html_style,
                        link: fragment.link.clone(),
                        footnote: fragment.footnote.clone(),
                        math: None,
                    };
                }
                ExpandedInlineSegmentKind::OpeningDelimiter(_)
                    if current_offset == segment.display_range.end =>
                {
                    let fragment = &self.record.title.fragments[segment.fragment_index];
                    return InlineInsertionAttributes {
                        style: fragment.style,
                        html_style: fragment.html_style,
                        link: fragment.link.clone(),
                        footnote: fragment.footnote.clone(),
                        math: None,
                    };
                }
                ExpandedInlineSegmentKind::ClosingDelimiter(_)
                    if current_offset == segment.display_range.start =>
                {
                    let fragment = &self.record.title.fragments[segment.fragment_index];
                    return InlineInsertionAttributes {
                        style: fragment.style,
                        html_style: fragment.html_style,
                        link: fragment.link.clone(),
                        footnote: fragment.footnote.clone(),
                        math: None,
                    };
                }
                // Caret just outside a span: after a closing delimiter or before
                // an opening one. Insert plain text so it isn't absorbed back into
                // the span, matching how code and strikethrough already behave.
                ExpandedInlineSegmentKind::ClosingDelimiter(_)
                    if current_offset == segment.display_range.end =>
                {
                    return InlineInsertionAttributes::default();
                }
                ExpandedInlineSegmentKind::OpeningDelimiter(_)
                    if current_offset == segment.display_range.start =>
                {
                    return InlineInsertionAttributes::default();
                }
                ExpandedInlineSegmentKind::LinkTargetText => {
                    if let Some(link_group) = segment.link_group
                        && let Some(link_run) = self
                            .projection
                            .as_ref()
                            .and_then(|projection| projection.link_runs.get(link_group))
                        && current_offset >= link_run.target_display_range.start
                        && current_offset <= link_run.target_display_range.end
                    {
                        return InlineInsertionAttributes::default();
                    }
                }
                _ => {}
            }
        }

        self.record
            .title
            .attributes_for_insertion_at(self.current_to_clean_offset(current_offset))
    }

    fn attributes_for_fragment(fragment: &InlineFragment) -> InlineInsertionAttributes {
        InlineInsertionAttributes {
            style: fragment.style,
            html_style: fragment.html_style,
            link: fragment.link.clone(),
            footnote: fragment.footnote.clone(),
            math: None,
        }
    }

    fn replacement_attributes_for_visible_range(
        &self,
        visible_range: &Range<usize>,
    ) -> InlineInsertionAttributes {
        if self.uses_raw_text_editing() {
            return InlineInsertionAttributes::default();
        }

        if visible_range.is_empty() {
            return self.insertion_attributes_for_current_offset(visible_range.start);
        }

        if self.projection.is_some() {
            return self
                .projected_replacement_attributes_for_visible_range(visible_range)
                .unwrap_or_default();
        }

        self.fragment_attributes_for_clean_range(self.current_to_clean_range(visible_range.clone()))
            .unwrap_or_default()
    }

    fn projected_replacement_attributes_for_visible_range(
        &self,
        visible_range: &Range<usize>,
    ) -> Option<InlineInsertionAttributes> {
        self.projection_segments().iter().find_map(|segment| {
            (segment.kind == ExpandedInlineSegmentKind::StyledText
                && segment.display_range.start <= visible_range.start
                && visible_range.end <= segment.display_range.end)
                .then(|| {
                    self.record
                        .title
                        .fragments
                        .get(segment.fragment_index)
                        .map(Self::attributes_for_fragment)
                })
                .flatten()
        })
    }

    fn fragment_attributes_for_clean_range(
        &self,
        clean_range: Range<usize>,
    ) -> Option<InlineInsertionAttributes> {
        if clean_range.is_empty() {
            return None;
        }

        let mut cursor = 0usize;
        for fragment in &self.record.title.fragments {
            let fragment_start = cursor;
            let fragment_end = fragment_start + fragment.text.len();
            if fragment_start <= clean_range.start && clean_range.end <= fragment_end {
                return Some(Self::attributes_for_fragment(fragment));
            }
            cursor = fragment_end;
        }

        None
    }

    pub fn collapsed_caret_inherits_inline_code_style(&self) -> bool {
        self.selected_range.is_empty()
            && !self.uses_raw_text_editing()
            && self
                .insertion_attributes_for_current_offset(self.cursor_offset())
                .style
                .code
    }

    /// Apply a new title to the block, perform shortcut detection, and update the render cache,
    /// caret, and selection state. Emits [`BlockEvent::Changed`] if the kind or title actually
    /// changes. Marked items need to be re-projected when parsing is completed, but they must
    /// remain within the style if the original stop symbol still appears to the right of the caret.
    /// Only read-only validation is performed before any actual changes to the title, to prevent
    /// the overlay from being submitted prematurely, which could lead to it being rejected by the
    /// upper layer.
    pub fn apply_title_edit(
        &mut self,
        next_title: InlineTextTree,
        cursor_clean: usize,
        options: TitleEditOptions,
        cx: &mut Context<Self>,
    ) {
        let TitleEditOptions {
            marked_range_clean,
            selected_range_clean,
            selected_range_reversed,
            caret_may_have_closed_span,
            caret_before_existing_closer,
            prefix_edit_at_start,
        } = options;
        if self.is_read_only() {
            return;
        }
        let old_kind = self.record.kind.clone();
        let old_title = self.record.title.clone();
        let old_title_was_empty = old_title.visible_text().is_empty();
        let mut collapsed_affinity = self.current_collapsed_caret_affinity();
        let keep_projection =
            self.projection.is_some() && self.edit_mode.supports_inline_projection();

        let (next_kind, normalized_title, adjusted_cursor, shortcut_removed_len) =
            self.normalize_after_title_edit(next_title, cursor_clean, prefix_edit_at_start);
        let should_restart_numbered_list = old_kind == BlockKind::Paragraph
            && old_title_was_empty
            && self.list_group_separator_candidate
            && next_kind == BlockKind::NumberedListItem;

        let next_marked_clean = marked_range_clean
            .as_ref()
            .map(|range| Self::adjust_range_for_shortcut(range, shortcut_removed_len));
        let next_selected_clean = selected_range_clean
            .as_ref()
            .map(|range| Self::adjust_range_for_shortcut(range, shortcut_removed_len))
            .unwrap_or_else(|| adjusted_cursor..adjusted_cursor);

        self.record.kind = next_kind;
        self.record.set_title(normalized_title);
        self.numbered_list_restart_requested = should_restart_numbered_list;
        self.sync_edit_mode_from_kind();
        self.sync_render_cache();
        // Rebuild when a projection already existed, or when this edit may have
        // closed a delimiter, creating a span whose markers now need projecting.
        if self.edit_mode.supports_inline_projection()
            && (keep_projection || caret_may_have_closed_span)
        {
            self.rebuild_inline_projection(next_selected_clean.clone(), next_marked_clean.clone());
        }

        // If the edit closed a span (its delimiters were absorbed), place the
        // caret after the new closing marker so typing continues as plain text.
        if caret_may_have_closed_span
            && !caret_before_existing_closer
            && next_selected_clean.is_empty()
            && self.projection.as_ref().is_some_and(|projection| {
                projection.caret_closes_span_at_clean(next_selected_clean.start)
            })
        {
            collapsed_affinity = CollapsedCaretAffinity::OuterEnd;
        }

        self.marked_range = next_marked_clean
            .clone()
            .map(|range| self.clean_to_current_range(range));
        if next_selected_clean.is_empty() {
            let offset = self.clean_to_current_cursor_offset_with_affinity(
                next_selected_clean.start,
                collapsed_affinity,
            );
            self.assign_collapsed_selection_offset(offset, collapsed_affinity, None);
        } else {
            self.selected_range = self.clean_to_current_range(next_selected_clean);
            self.selection_reversed = selected_range_reversed.unwrap_or(self.selection_reversed);
            self.collapsed_caret_affinity = CollapsedCaretAffinity::Default;
        }
        self.cursor_blink_epoch = Instant::now();
        self.clear_vertical_motion();

        if self.record.kind != old_kind || self.record.title != old_title {
            cx.emit(BlockEvent::Changed);
        }
        cx.notify();
    }

    /// Replace text in visible coordinates: splice `new_text` into the title
    /// at `visible_range`, re-parse inline markers, and update cursor state.
    /// When `mark_inserted_text` is true the inserted text becomes the IME
    /// marked range.
    ///
    /// When the block is in editing-expansion mode, the code spans show `` `
    /// `` delimiters), the `visible_range` is first mapped back to the original tree's offset
    /// space. By using normalized mapping, the existing markers absorbed on the right side of the
    /// caret can be identified, allowing for a distinction between the input text and the input
    /// closing symbol.
    pub fn replace_text_in_visible_range(
        &mut self,
        visible_range: Range<usize>,
        new_text: &str,
        selected_range_relative: Option<Range<usize>>,
        mark_inserted_text: bool,
        cx: &mut Context<Self>,
    ) {
        self.replace_text_in_visible_range_with_direction(
            visible_range,
            new_text,
            selected_range_relative,
            mark_inserted_text,
            None,
            cx,
        );
    }

    /// Applies a replacement with an optional anchor direction for operations that move whole raw rows.
    pub fn replace_text_in_visible_range_with_direction(
        &mut self,
        visible_range: Range<usize>,
        new_text: &str,
        selected_range_relative: Option<Range<usize>>,
        mark_inserted_text: bool,
        selected_range_reversed: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if self.kind().is_separator() && !self.uses_raw_text_editing() {
            return;
        }
        // Guard against stale or misaligned UTF-8 ranges (e.g. from IME or
        // multibyte footnote IDs) before any slice or `replace_range`.
        if self.display_text().get(visible_range.clone()).is_none() {
            return;
        }

        let inserted_attributes = self.replacement_attributes_for_visible_range(&visible_range);

        // Inline `[label](url)` links round-trip through their projected source,
        // so edit them via the link projection even when the block is otherwise
        // source-preserving (for example it also contains inline math). This keeps
        // a link's anchor text editable the same way in every block; reference and
        // autolink links stay on the markdown-space path below, which preserves
        // their original source spelling.
        if !self.uses_raw_text_editing()
            && let Some(link_run) = self
                .projected_link_run_fully_covering_range(&visible_range)
                .filter(|run| !run.link.is_source_preserving())
                .cloned()
        {
            self.apply_link_projection_edit(
                &link_run,
                visible_range,
                new_text,
                selected_range_relative,
                mark_inserted_text,
                cx,
            );
            return;
        }

        if self.should_use_markdown_space_link_edit() {
            self.apply_markdown_space_title_edit(
                visible_range,
                new_text,
                selected_range_relative,
                mark_inserted_text,
                cx,
            );
            return;
        }

        // Editing outside an inline link's run would otherwise re-derive the
        // inline tree from collapsed visible text, which no longer contains the
        // `[label](url)` markers and silently drops the link. Edit in markdown
        // space (as source-preserving links already do) so the link round-trips.
        if !self.uses_raw_text_editing() && self.record.title.has_inline_links() {
            self.apply_markdown_space_title_edit(
                visible_range,
                new_text,
                selected_range_relative,
                mark_inserted_text,
                cx,
            );
            return;
        }

        if self.kind() == BlockKind::Paragraph && !self.uses_raw_text_editing() {
            let mut literal = self.display_text().to_owned();
            if literal.get(visible_range.clone()).is_none() {
                return;
            }
            literal.replace_range(visible_range.clone(), new_text);
            if BlockKind::parse_code_fence_opening(&literal).is_some() {
                // Leading fences must not enter inline-code projection while typing the first language character; otherwise ```j
                // collapses into `j` and Enter can no longer recognize a code block. Keep literal text here
                // until on_newline atomically converts the prefix into a CodeBlock.
                let inserted = visible_range.start..visible_range.start + new_text.len();
                let selected_range = selected_range_relative.as_ref().map(|relative| {
                    visible_range.start + relative.start..visible_range.start + relative.end
                });
                let cursor = selected_range
                    .as_ref()
                    .map(|range| range.end)
                    .unwrap_or(inserted.end);
                let marked_range =
                    (mark_inserted_text && !new_text.is_empty()).then_some(inserted.clone());
                self.apply_title_edit(
                    InlineTextTree::plain(literal),
                    cursor,
                    TitleEditOptions {
                        marked_range_clean: marked_range,
                        selected_range_clean: selected_range,
                        selected_range_reversed: Some(false),
                        caret_may_have_closed_span: false,
                        caret_before_existing_closer: false,
                        prefix_edit_at_start: false,
                    },
                    cx,
                );
                return;
            }
        }

        let clean_range = self.current_to_clean_range(visible_range.clone());
        let mut base_title = self.record.title.clone();
        let overlaps_delimiters = self.projection.is_some() && !self.uses_raw_text_editing();
        if overlaps_delimiters {
            let touched_styles = self.projected_styles_touching_display_range(&visible_range);
            if !touched_styles.is_empty() {
                base_title.unwrap_styles_on_fragments(&touched_styles);
            }
        }

        let base_visible_len = base_title.visible_text().len();
        let Some(replaced_slice) = self.display_text().get(visible_range.clone()) else {
            return;
        };
        let replaced_text = replaced_slice.to_string();
        let result = if self.uses_raw_text_editing() {
            base_title.replace_visible_range_raw(
                clean_range.clone(),
                new_text,
                InlineInsertionAttributes::default(),
            )
        } else {
            base_title.replace_visible_range_with_link_references(
                clean_range.clone(),
                new_text,
                inserted_attributes,
                &self.link_reference_definitions,
            )
        };

        // A span was closed when re-parsing absorbed delimiters into a style,
        // leaving the clean text shorter than expected. Skip IME and deletions.
        let expected_visible_len =
            base_visible_len.saturating_sub(clean_range.len()) + new_text.len();
        let caret_may_have_closed_span = !self.uses_raw_text_editing()
            && !new_text.is_empty()
            && !mark_inserted_text
            && result.tree.visible_text().len() < expected_visible_len;
        let quote_structure_edit = !self.uses_raw_text_editing()
            && self.quote_depth > 0
            && (new_text.contains('\n')
                || replaced_text.contains('\n')
                || (self.kind() == BlockKind::Quote
                    && Self::multiline_quote_edit_requires_reparse(&result.tree.visible_text())));
        if quote_structure_edit {
            self.quote_reparse_requested = true;
        }
        let inserted_range = clean_range.start..clean_range.start + new_text.len();
        let marked_range = if mark_inserted_text && !new_text.is_empty() {
            Some(result.map_range(&inserted_range))
        } else {
            None
        };
        let selected_range = selected_range_relative.as_ref().map(|relative| {
            let absolute = clean_range.start + relative.start..clean_range.start + relative.end;
            result.map_range(&absolute)
        });
        let cursor = selected_range
            .as_ref()
            .map(|range| range.end)
            .unwrap_or_else(|| result.map_offset(clean_range.start + new_text.len()));

        let inserted_end = clean_range.start + new_text.len();
        let caret_before_existing_closer = caret_may_have_closed_span
            && base_title
                .visible_text()
                .get(clean_range.end..)
                .and_then(|tail| tail.chars().next())
                .is_some_and(|next| {
                    result.map_offset(inserted_end)
                        == result.map_offset(inserted_end + next.len_utf8())
                });

        self.apply_title_edit(
            result.tree,
            cursor,
            TitleEditOptions {
                marked_range_clean: marked_range,
                selected_range_clean: selected_range.clone(),
                selected_range_reversed: selected_range.as_ref().and_then(|range| {
                    (!range.is_empty()).then_some(selected_range_reversed.unwrap_or(false))
                }),
                caret_may_have_closed_span,
                caret_before_existing_closer,
                prefix_edit_at_start: clean_range.start == 0 && !new_text.is_empty(),
            },
            cx,
        );
    }
}
