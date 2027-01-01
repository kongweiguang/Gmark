// @author kongweiguang

//! Inline projection of caret affinity, pointer hit, and left-right step navigation calculations.

use std::ops::Range;

use super::CollapsedCaretAffinity;
use super::projection::*;
use crate::markdown::inline::{
    InlineFragment, InlineScript, InlineStyle, can_use_markdown_script_delimiters,
};

impl ExpandedInlineProjection {
    pub(super) fn pointer_target_offset(&self, offset: usize) -> usize {
        for segment in &self.segments {
            match segment.kind {
                ExpandedInlineSegmentKind::OpeningDelimiter(_)
                    if offset >= segment.display_range.start
                        && offset <= segment.display_range.end =>
                {
                    return segment.display_range.end;
                }
                ExpandedInlineSegmentKind::ClosingDelimiter(_)
                    if offset >= segment.display_range.start
                        && offset <= segment.display_range.end =>
                {
                    return segment.display_range.start;
                }
                ExpandedInlineSegmentKind::MiddleDelimiter(ExpandedInlineKind::Link)
                    if offset >= segment.display_range.start
                        && offset <= segment.display_range.end =>
                {
                    if let Some(link_group) = segment.link_group
                        && let Some(run) = self.link_runs.get(link_group)
                    {
                        return run.target_display_range.start;
                    }
                    return segment.display_range.end;
                }
                _ => {}
            }
        }
        offset
    }

    pub(super) fn collapsed_affinity_for_display_offset(
        &self,
        offset: usize,
    ) -> CollapsedCaretAffinity {
        for segment in &self.segments {
            match segment.kind {
                ExpandedInlineSegmentKind::OpeningDelimiter(_)
                    if offset == segment.display_range.start =>
                {
                    return CollapsedCaretAffinity::OuterStart;
                }
                ExpandedInlineSegmentKind::ClosingDelimiter(_)
                    if offset == segment.display_range.end =>
                {
                    return CollapsedCaretAffinity::OuterEnd;
                }
                _ => {}
            }
        }
        CollapsedCaretAffinity::Default
    }

    /// Whether `clean` sits at the start of a projected closing delimiter (the
    /// end boundary of a styled span). Used to place the caret after a
    /// just-typed closing marker.
    pub(super) fn caret_closes_span_at_clean(&self, clean: usize) -> bool {
        self.segments.iter().any(|segment| {
            matches!(segment.kind, ExpandedInlineSegmentKind::ClosingDelimiter(_))
                && segment.clean_range.start == clean
        })
    }

    pub(super) fn display_offset_for_clean_cursor(
        &self,
        clean: usize,
        affinity: CollapsedCaretAffinity,
    ) -> Option<usize> {
        match affinity {
            CollapsedCaretAffinity::Default => self
                .clean_to_display_cursor
                .get(clean.min(self.clean_to_display_cursor.len().saturating_sub(1)))
                .copied(),
            CollapsedCaretAffinity::OuterStart => self
                .segments
                .iter()
                .find_map(|segment| match segment.kind {
                    ExpandedInlineSegmentKind::OpeningDelimiter(_)
                        if segment.clean_range.start == clean =>
                    {
                        Some(segment.display_range.start)
                    }
                    _ => None,
                })
                .or_else(|| {
                    self.clean_to_display_cursor
                        .get(clean.min(self.clean_to_display_cursor.len().saturating_sub(1)))
                        .copied()
                }),
            CollapsedCaretAffinity::OuterEnd => self
                .segments
                .iter()
                .find_map(|segment| match segment.kind {
                    ExpandedInlineSegmentKind::ClosingDelimiter(_)
                        if segment.clean_range.start == clean =>
                    {
                        Some(segment.display_range.end)
                    }
                    _ => None,
                })
                .or_else(|| {
                    self.clean_to_display_cursor
                        .get(clean.min(self.clean_to_display_cursor.len().saturating_sub(1)))
                        .copied()
                }),
        }
    }

    pub(super) fn move_left_target(
        &self,
        offset: usize,
    ) -> Option<(usize, CollapsedCaretAffinity)> {
        for segment in &self.segments {
            match segment.kind {
                ExpandedInlineSegmentKind::OpeningDelimiter(_)
                    if offset == segment.display_range.end =>
                {
                    return Some((
                        segment.display_range.start,
                        CollapsedCaretAffinity::OuterStart,
                    ));
                }
                ExpandedInlineSegmentKind::ClosingDelimiter(_)
                    if offset == segment.display_range.end =>
                {
                    return Some((segment.display_range.start, CollapsedCaretAffinity::Default));
                }
                _ => {}
            }
        }
        None
    }

    pub(super) fn move_right_target(
        &self,
        offset: usize,
    ) -> Option<(usize, CollapsedCaretAffinity)> {
        for segment in &self.segments {
            match segment.kind {
                ExpandedInlineSegmentKind::OpeningDelimiter(_)
                    if offset == segment.display_range.start =>
                {
                    return Some((segment.display_range.end, CollapsedCaretAffinity::Default));
                }
                ExpandedInlineSegmentKind::ClosingDelimiter(_)
                    if offset == segment.display_range.start =>
                {
                    return Some((segment.display_range.end, CollapsedCaretAffinity::OuterEnd));
                }
                _ => {}
            }
        }
        None
    }

    pub(super) fn expanded_kinds_for_fragment(
        fragments: &[InlineFragment],
        fragment_index: usize,
        style: InlineStyle,
        fragment_range: Range<usize>,
        clean_selected: &Range<usize>,
        clean_marked: Option<&Range<usize>>,
    ) -> Vec<ExpandedInlineKind> {
        let mut kinds = Vec::new();
        let script_kind = Self::script_projection_kind(fragments, fragment_index);
        for kind in [
            Some(ExpandedInlineKind::BoldMarkdown),
            Some(ExpandedInlineKind::ItalicMarkdown),
            Some(ExpandedInlineKind::Strikethrough),
            Some(ExpandedInlineKind::Highlight),
            script_kind,
            Some(ExpandedInlineKind::Code),
        ]
        .into_iter()
        .flatten()
        {
            if kind.applies_to(style)
                && Self::fragment_is_touched(fragment_range.clone(), clean_selected, clean_marked)
            {
                kinds.push(kind);
            }
        }
        kinds.sort_by_key(|kind| kind.projection_rank());
        kinds
    }

    pub(super) fn script_projection_kind(
        fragments: &[InlineFragment],
        fragment_index: usize,
    ) -> Option<ExpandedInlineKind> {
        let fragment = fragments.get(fragment_index)?;
        match fragment.style.script {
            InlineScript::Normal => None,
            InlineScript::Superscript => {
                // Prefer compact Markdown markers only when serialization can
                // round-trip them safely; standalone script spans use HTML.
                if can_use_markdown_script_delimiters(
                    fragment_index
                        .checked_sub(1)
                        .and_then(|index| fragments.get(index)),
                    fragment,
                ) {
                    Some(ExpandedInlineKind::SuperscriptMarkdown)
                } else {
                    Some(ExpandedInlineKind::SuperscriptHtml)
                }
            }
            InlineScript::Subscript => {
                // A strikethrough subscript would serialize ambiguously around
                // `~`, so it also uses the HTML marker projection.
                if !fragment.style.strikethrough
                    && can_use_markdown_script_delimiters(
                        fragment_index
                            .checked_sub(1)
                            .and_then(|index| fragments.get(index)),
                        fragment,
                    )
                {
                    Some(ExpandedInlineKind::SubscriptMarkdown)
                } else {
                    Some(ExpandedInlineKind::SubscriptHtml)
                }
            }
        }
    }

    pub(super) fn fragment_is_touched(
        fragment_range: Range<usize>,
        clean_selected: &Range<usize>,
        clean_marked: Option<&Range<usize>>,
    ) -> bool {
        if let Some(marked_range) = clean_marked
            && !marked_range.is_empty()
            && Self::ranges_overlap(&fragment_range, marked_range)
        {
            return true;
        }

        if !clean_selected.is_empty() {
            return Self::ranges_overlap(&fragment_range, clean_selected);
        }

        let cursor = clean_selected.start;
        fragment_range.start <= cursor && cursor <= fragment_range.end
    }

    pub(super) fn ranges_overlap(left: &Range<usize>, right: &Range<usize>) -> bool {
        left.start < right.end && right.start < left.end
    }

    pub(super) fn link_run_fully_covering_range(
        &self,
        range: &Range<usize>,
    ) -> Option<&ExpandedLinkRun> {
        self.link_runs.iter().find(|run| {
            run.display_range.start <= range.start && range.end <= run.display_range.end
        })
    }

    pub(super) fn link_run_for_clean_range(
        &self,
        clean_range: &Range<usize>,
    ) -> Option<&ExpandedLinkRun> {
        self.link_runs
            .iter()
            .find(|run| run.clean_range == *clean_range)
    }

    pub(super) fn footnote_run_fully_covering_range(
        &self,
        range: &Range<usize>,
    ) -> Option<&ExpandedFootnoteRun> {
        self.footnote_runs.iter().find(|run| {
            run.display_range.start <= range.start && range.end <= run.display_range.end
        })
    }
}
