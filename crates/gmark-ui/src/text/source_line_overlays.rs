// @author kongweiguang

//! Paint-only code-reading state and diagnostics for [`SourceLine`].
//!
//! These inherent methods deliberately live beside the line kernel's consumers rather than in
//! its editing implementation; none of the setters mutates shaped lines or layout cache keys.

use std::ops::Range;

use gpui::Context;

use super::source_layout::SourceLayoutCacheKey;
use super::source_line::SourceLine;

impl SourceLine {
    /// Replaces bracket-match ranges without changing shaped layout; identical input does not notify.
    pub fn set_bracket_highlights(&mut self, ranges: Vec<Range<usize>>, cx: &mut Context<Self>) {
        if self.bracket_highlights == ranges {
            return;
        }
        self.bracket_highlights = ranges;
        cx.notify();
    }

    /// Returns the bracket-match ranges in source UTF-8 coordinates.
    #[must_use]
    pub fn bracket_highlights(&self) -> &[Range<usize>] {
        &self.bracket_highlights
    }

    /// Replaces semantic-occurrence ranges without changing shaped layout; identical input does not notify.
    pub fn set_occurrence_highlights(&mut self, ranges: Vec<Range<usize>>, cx: &mut Context<Self>) {
        if self.occurrence_highlights == ranges {
            return;
        }
        self.occurrence_highlights = ranges;
        cx.notify();
    }

    /// Returns the semantic-occurrence ranges in source UTF-8 coordinates.
    #[must_use]
    pub fn occurrence_highlights(&self) -> &[Range<usize>] {
        &self.occurrence_highlights
    }

    /// Sets the paint-only symbol hover range without reshaping text or changing the layout key.
    ///
    /// Hosts use this for modifier-hover definition feedback; identical ranges do not schedule a
    /// frame, while clearing the range notifies so the final underline and pointing hand disappear.
    pub fn set_symbol_hover_range(&mut self, range: Option<Range<usize>>, cx: &mut Context<Self>) {
        if self.symbol_hover_range == range {
            return;
        }
        self.symbol_hover_range = range;
        cx.notify();
    }

    /// Returns the configured symbol hover range in source UTF-8 coordinates.
    #[must_use]
    pub fn symbol_hover_range(&self) -> Option<&Range<usize>> {
        self.symbol_hover_range.as_ref()
    }

    /// Replaces indent-guide columns without changing shaped layout; identical input does not notify.
    pub fn set_indent_guide_columns(&mut self, columns: Vec<usize>, cx: &mut Context<Self>) {
        if self.indent_guide_columns == columns {
            return;
        }
        self.indent_guide_columns = columns;
        cx.notify();
    }

    /// Returns the zero-based monospace columns at which indent guides are painted.
    #[must_use]
    pub fn indent_guide_columns(&self) -> &[usize] {
        &self.indent_guide_columns
    }

    /// Returns the current shaping key so callers can verify paint-only updates preserve it.
    #[must_use]
    pub fn layout_cache_key(&self) -> Option<&SourceLayoutCacheKey> {
        self.layout_cache_key.as_ref()
    }

    /// Returns painted `(indent guide, occurrence, bracket)` quad counts for the last frame.
    #[must_use]
    pub fn last_painted_code_reading_quads(&self) -> (usize, usize, usize) {
        self.last_painted_code_reading_quads
    }

    /// Returns the number of symbol hover underline segments painted in the last frame.
    #[must_use]
    pub fn last_painted_symbol_hover_quads(&self) -> usize {
        self.last_painted_symbol_hover_quads
    }
}
