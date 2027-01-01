// @author kongweiguang

//! Inline focus projection synchronization, caret affinity maintenance, and the mutual conversion between clean/current offsets.

use std::ops::Range;

use super::projection::{ExpandedInlineProjection, ExpandedInlineSegment};
use super::*;
use crate::markdown::inline::InlineRenderCache;

impl Block {
    pub fn current_cache(&self) -> &InlineRenderCache {
        self.projection
            .as_ref()
            .map(|projection| &projection.cache)
            .unwrap_or(&self.render_cache)
    }

    pub fn sync_inline_projection_for_focus(&mut self, focused: bool) {
        // During IME combined input, it is necessary to maintain the stability of the current projection anchor to avoid temporary blur or repeated disassembly and reassembly of boundary markers, which could lead to submission and discard.
        if self.has_ime_composition() {
            return;
        }
        let supports_projection =
            !self.is_read_only() && self.edit_mode.supports_inline_projection();
        if !focused || !supports_projection {
            self.clear_inline_projection();
            return;
        }

        let projected_link_selection = self.projection.as_ref().and_then(|projection| {
            projection
                .link_run_fully_covering_range(&self.selected_range)
                .map(|run| ProjectedLinkSelectionSnapshot {
                    clean_range: run.clean_range.clone(),
                    display_relative_range: self
                        .selected_range
                        .start
                        .saturating_sub(run.display_range.start)
                        ..self
                            .selected_range
                            .end
                            .saturating_sub(run.display_range.start),
                    selection_reversed: self.selection_reversed,
                })
        });
        let clean_selected = self.current_to_clean_range(self.selected_range.clone());
        let clean_marked = self
            .marked_range
            .clone()
            .map(|range| self.current_to_clean_range(range));
        if self.projection_cache_key.as_ref()
            == Some(&(
                supports_projection,
                clean_selected.clone(),
                clean_marked.clone(),
            ))
        {
            return;
        }
        let (clean_anchor, clean_focus) = self.clean_selection_anchor_focus();
        let (anchor_affinity, focus_affinity) = self.selection_endpoint_affinities();
        let collapsed_affinity = self.current_collapsed_caret_affinity();
        self.rebuild_inline_projection(clean_selected.clone(), clean_marked.clone());
        if let Some(snapshot) = projected_link_selection
            && let Some(run) = self
                .projection
                .as_ref()
                .and_then(|projection| projection.link_run_for_clean_range(&snapshot.clean_range))
        {
            let start = run.display_range.start
                + snapshot
                    .display_relative_range
                    .start
                    .min(run.display_range.len());
            let end = run.display_range.start
                + snapshot
                    .display_relative_range
                    .end
                    .min(run.display_range.len());
            self.selected_range = start..end;
            self.selection_reversed = snapshot.selection_reversed;
            self.collapsed_caret_affinity = CollapsedCaretAffinity::Default;
        } else if clean_selected.is_empty() {
            let offset = self.clean_to_current_cursor_offset_with_affinity(
                clean_selected.start,
                collapsed_affinity,
            );
            self.assign_collapsed_selection_offset(offset, collapsed_affinity, None);
        } else {
            self.set_selection_from_clean_anchor_focus(
                clean_anchor,
                clean_focus,
                anchor_affinity,
                focus_affinity,
            );
            self.collapsed_caret_affinity = CollapsedCaretAffinity::Default;
        }
        self.marked_range = clean_marked.map(|range| self.clean_to_current_range(range));
    }

    pub fn clear_inline_projection(&mut self) {
        if self.projection.is_none() {
            self.projection_cache_key = None;
            return;
        }

        let clean_marked = self
            .marked_range
            .clone()
            .map(|range| self.current_to_clean_range(range));
        let (clean_anchor, clean_focus) = self.clean_selection_anchor_focus();
        self.projection = None;
        self.projection_cache_key = None;
        self.set_selection_from_anchor_focus(clean_anchor, clean_focus);
        self.marked_range = clean_marked;
        self.collapsed_caret_affinity = CollapsedCaretAffinity::Default;
        self.refresh_cached_display_text();
    }

    pub(crate) fn rebuild_inline_projection(
        &mut self,
        clean_selected: Range<usize>,
        clean_marked: Option<Range<usize>>,
    ) {
        if self.is_read_only() {
            self.projection = None;
            self.projection_cache_key = None;
            self.refresh_cached_display_text();
            return;
        }
        self.projection_cache_key = Some((
            self.edit_mode.supports_inline_projection(),
            clean_selected.clone(),
            clean_marked.clone(),
        ));
        self.projection = ExpandedInlineProjection::build(
            &self.record.title.fragments,
            clean_selected,
            clean_marked,
        );
        self.refresh_cached_display_text();
    }

    /// Returns whether the current block is in the Obsidian-style inline delimiter expansion state.
    #[must_use]
    pub fn has_active_inline_projection(&self) -> bool {
        self.projection.is_some()
    }

    /// Return the display byte range of all Markdown syntax markers in the currently expanded projection (for gentle color shading rendering and regression validation).
    #[must_use]
    pub fn projected_delimiter_ranges(&self) -> Vec<Range<usize>> {
        self.projection_segments()
            .iter()
            .filter(|segment| {
                matches!(
                    segment.kind,
                    ExpandedInlineSegmentKind::OpeningDelimiter(_)
                        | ExpandedInlineSegmentKind::MiddleDelimiter(_)
                        | ExpandedInlineSegmentKind::ClosingDelimiter(_)
                )
            })
            .map(|segment| segment.display_range.clone())
            .collect()
    }

    /// Returns non-prose / syntax byte ranges in display-text coordinates that should be excluded from spellchecking:
    /// inline code, inline images, inline math, footnote refs, autolinks (bare URL / `<url>`),
    /// and in expanded mode all Markdown delimiters, link targets `(url)` / `[ref]`, and footnote IDs.
    /// Readable label text of ordinary `[text](url)` links remains spellcheckable.
    #[must_use]
    pub(crate) fn spellcheck_excluded_ranges(&self) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        for span in self.inline_spans() {
            if span.range.is_empty() {
                continue;
            }
            if span.style.code
                || span.image.is_some()
                || span.math.is_some()
                || span.footnote.is_some()
                || span.link.as_ref().is_some_and(|link| link.is_autolink)
            {
                ranges.push(span.range.clone());
            }
        }
        for segment in self.projection_segments() {
            if segment.display_range.is_empty() {
                continue;
            }
            if matches!(
                segment.kind,
                ExpandedInlineSegmentKind::OpeningDelimiter(_)
                    | ExpandedInlineSegmentKind::MiddleDelimiter(_)
                    | ExpandedInlineSegmentKind::ClosingDelimiter(_)
                    | ExpandedInlineSegmentKind::LinkTargetText
                    | ExpandedInlineSegmentKind::FootnoteIdText
            ) {
                ranges.push(segment.display_range.clone());
            }
        }
        // Footnotes without corresponding serial numbers will not generate `InlineSpan.footnote` in the collapsed state. It is necessary to add additional checks to avoid red highlighting.
        if self.projection.is_none() {
            let mut offset = 0usize;
            for fragment in &self.record.title.fragments {
                let len = fragment.text.len();
                if len > 0 && fragment.footnote.is_some() {
                    ranges.push(offset..offset + len);
                }
                offset += len;
            }
        }
        ranges
    }

    pub(crate) fn projection_segments(&self) -> &[ExpandedInlineSegment] {
        self.projection
            .as_ref()
            .map(|projection| projection.segments.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn projected_link_run_fully_covering_range(
        &self,
        range: &Range<usize>,
    ) -> Option<&ExpandedLinkRun> {
        self.projection
            .as_ref()
            .and_then(|projection| projection.link_run_fully_covering_range(range))
    }

    fn collapsed_caret_affinity_for_display_offset(&self, offset: usize) -> CollapsedCaretAffinity {
        self.projection
            .as_ref()
            .map(|projection| projection.collapsed_affinity_for_display_offset(offset))
            .unwrap_or(CollapsedCaretAffinity::Default)
    }

    /// Affinity of the current selection's anchor and focus, used to restore
    /// each endpoint accurately when the projection is rebuilt.
    pub(super) fn selection_endpoint_affinities(
        &self,
    ) -> (CollapsedCaretAffinity, CollapsedCaretAffinity) {
        let (anchor, focus) = self.selection_anchor_focus();
        (
            self.collapsed_caret_affinity_for_display_offset(anchor),
            self.collapsed_caret_affinity_for_display_offset(focus),
        )
    }

    pub(crate) fn current_collapsed_caret_affinity(&self) -> CollapsedCaretAffinity {
        if !self.selected_range.is_empty() {
            return CollapsedCaretAffinity::Default;
        }

        self.projection
            .as_ref()
            .map(|projection| {
                projection.collapsed_affinity_for_display_offset(self.cursor_offset())
            })
            .unwrap_or(self.collapsed_caret_affinity)
    }

    /// Recomputes projection-side caret affinity after restoring a cancelled IME selection.
    pub fn sync_collapsed_caret_affinity(&mut self) {
        self.collapsed_caret_affinity = if self.selected_range.is_empty() {
            self.projection
                .as_ref()
                .map(|projection| {
                    projection.collapsed_affinity_for_display_offset(self.cursor_offset())
                })
                .unwrap_or(CollapsedCaretAffinity::Default)
        } else {
            CollapsedCaretAffinity::Default
        };
    }

    pub fn assign_collapsed_selection_offset(
        &mut self,
        offset: usize,
        affinity: CollapsedCaretAffinity,
        preferred_x: Option<Pixels>,
    ) {
        let clamped_offset = offset.min(self.visible_len());
        self.selected_range = clamped_offset..clamped_offset;
        self.selection_reversed = false;
        self.vertical_motion_x = preferred_x;
        self.collapsed_caret_affinity = affinity;
        self.sync_collapsed_caret_affinity();
    }

    fn clean_to_current_cursor_offset(&self, clean: usize) -> usize {
        let Some(projection) = &self.projection else {
            return clean;
        };
        projection
            .clean_to_display_cursor
            .get(clean.min(projection.clean_to_display_cursor.len().saturating_sub(1)))
            .copied()
            .unwrap_or(clean)
    }

    pub(crate) fn clean_to_current_cursor_offset_with_affinity(
        &self,
        clean: usize,
        affinity: CollapsedCaretAffinity,
    ) -> usize {
        let Some(projection) = &self.projection else {
            return clean;
        };
        projection
            .display_offset_for_clean_cursor(clean, affinity)
            .unwrap_or_else(|| self.clean_to_current_cursor_offset(clean))
    }

    fn clean_to_current_range_start(&self, clean: usize) -> usize {
        self.clean_to_current_cursor_offset(clean)
    }

    fn clean_to_current_range_end(&self, clean: usize) -> usize {
        self.clean_to_current_cursor_offset(clean)
    }

    pub fn clean_to_current_range(&self, range: Range<usize>) -> Range<usize> {
        if range.is_empty() {
            let offset = self.clean_to_current_cursor_offset(range.start);
            offset..offset
        } else {
            self.clean_to_current_range_start(range.start)
                ..self.clean_to_current_range_end(range.end)
        }
    }

    pub fn current_to_clean_range(&self, range: Range<usize>) -> Range<usize> {
        self.current_to_clean_offset(range.start)..self.current_to_clean_offset(range.end)
    }

    pub fn current_to_clean_offset(&self, offset: usize) -> usize {
        self.unexpand_offset(offset)
    }

    pub fn pointer_target_offset(&self, offset: usize) -> usize {
        self.projection
            .as_ref()
            .map(|projection| projection.pointer_target_offset(offset))
            .unwrap_or(offset)
    }

    pub fn projected_move_left_target(
        &self,
        offset: usize,
    ) -> Option<(usize, CollapsedCaretAffinity)> {
        self.projection
            .as_ref()
            .and_then(|projection| projection.move_left_target(offset))
    }

    pub fn projected_move_right_target(
        &self,
        offset: usize,
    ) -> Option<(usize, CollapsedCaretAffinity)> {
        self.projection
            .as_ref()
            .and_then(|projection| projection.move_right_target(offset))
    }

    pub fn selection_clean_range(&self) -> Range<usize> {
        self.current_to_clean_range(self.selected_range.clone())
    }

    pub fn current_range_to_markdown_range(&self, range: Range<usize>) -> Range<usize> {
        if self.uses_raw_text_editing() || self.kind().is_code_block() {
            return range.start.min(self.visible_len())..range.end.min(self.visible_len());
        }

        if let Some(link_run) = self.projected_link_run_fully_covering_range(&range) {
            let map = self.record.title.markdown_offset_map();
            let label_markdown_start = map.visible_to_markdown_offset(link_run.clean_range.start);
            let run_markdown_start =
                label_markdown_start.saturating_sub(link_run.link.open_marker().len());
            let start = run_markdown_start
                + range
                    .start
                    .saturating_sub(link_run.display_range.start)
                    .min(link_run.display_range.len());
            let end = run_markdown_start
                + range
                    .end
                    .saturating_sub(link_run.display_range.start)
                    .min(link_run.display_range.len());
            return start..end;
        }

        if let Some(footnote_run) = self
            .projection
            .as_ref()
            .and_then(|projection| projection.footnote_run_fully_covering_range(&range))
        {
            let raw = footnote_run.footnote.raw_markdown();
            let raw_len = raw.len();
            let display_len = footnote_run.display_range.len();
            let local_start = range
                .start
                .saturating_sub(footnote_run.display_range.start)
                .min(display_len);
            let local_end = range
                .end
                .saturating_sub(footnote_run.display_range.start)
                .min(display_len);
            let floor_char = |s: &str, mut idx: usize| {
                idx = idx.min(s.len());
                while idx > 0 && !s.is_char_boundary(idx) {
                    idx -= 1;
                }
                idx
            };
            // Align with `markdown_offset_map` (BUG-003): map 1:1 on UTF-8 char boundaries when source matches display text,
            // and map atomically when resolved to a different length such as superscript (start/inside -> 0, end -> raw_len),
            // preventing linear interpolation from slicing multibyte footnote IDs (e.g. non-ASCII `[^note1]`) mid-char and panicking.
            let (mapped_start, mapped_end) = if raw_len == display_len {
                let s = floor_char(&raw, local_start);
                let e = floor_char(&raw, local_end).max(s);
                (s, e)
            } else {
                let map_atomic = |local: usize| {
                    if local == 0 {
                        0
                    } else if local >= display_len {
                        raw_len
                    } else {
                        0
                    }
                };
                let s = map_atomic(local_start);
                let e = map_atomic(local_end).max(s);
                (s, e)
            };
            let map = self.record.title.markdown_offset_map();
            let run_markdown_start = map.visible_to_markdown_offset(footnote_run.clean_range.start);
            return run_markdown_start + mapped_start..run_markdown_start + mapped_end;
        }

        let clean_range = self.current_to_clean_range(range);
        self.record
            .title
            .markdown_offset_map()
            .visible_to_markdown_range(clean_range)
    }
}
