// @author kongweiguang

//! GPUI [`EntityInputHandler`] and native IME terminal-gate implementation for [`SourceLine`].

use std::ops::Range;

use gpui::{
    Bounds, CompositionEnd, Context, EntityInputHandler, Pixels, Point, TextAlign, UTF16Selection,
    Window, point,
};

use super::ime::{
    ImeCommitOutcome, ImeCompositionOwner, ImeEndOutcome, ImeFinishRequest, ImeOriginalSelection,
    ImePreeditRequest, ImeStageOutcome, clamp_ime_range, utf8_range_to_utf16, utf8_to_utf16,
    utf16_range_to_utf8,
};
use super::shared_ops::restore_ime_selection;
use super::source_geometry::{
    aligned_line_left, hard_line_ranges, range_bounds, wrapped_line_for_y,
};
use super::source_line::{SourceLine, SourceLineEvent};

impl SourceLine {
    /// Requests native IME completion via [`Window::finish_ime_composition`].
    ///
    /// Preserves staged candidate text and emits [`SourceLineEvent::ImeCompositionFinishFailed`]
    /// if the platform rejects completion while a local session is active.
    pub fn finish_ime_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.ime.request_finish(window) {
            ImeFinishRequest::Queued => true,
            ImeFinishRequest::NotActive => false,
            ImeFinishRequest::Failed => {
                cx.emit(SourceLineEvent::ImeCompositionFinishFailed);
                cx.notify();
                false
            }
        }
    }

    fn ime_selection_snapshot(&self) -> ImeOriginalSelection {
        let (range, reversed) = if let Some(projected) = self.projected_selection.as_ref() {
            (projected.clone(), self.projected_selection_reversed)
        } else {
            (self.selected_range.clone(), self.selection_reversed)
        };
        ImeOriginalSelection { range, reversed }
    }
}

impl EntityInputHandler for SourceLine {
    /// Captures the replacement baseline on native composition start.
    fn composition_started(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || !self.is_input_focused(window) {
            return;
        }
        let selection = self.ime_selection_snapshot();
        if self.ime.begin(
            ImeCompositionOwner::SourceLine,
            self.text.as_ref(),
            selection,
        ) {
            // Composition owns a solid caret from its first frame, independent of blink phase.
            self.reset_cursor_blink();
            cx.notify();
        }
    }

    /// Returns the requested UTF-16 slice from virtual IME-visible source text.
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.ime.is_rejecting_until_end() {
            return None;
        }
        let visible = self.ime.visible_text(self.text.as_ref());
        let range = utf16_range_to_utf8(visible.as_ref(), &range_utf16);
        actual_range.replace(utf8_range_to_utf16(visible.as_ref(), &range));
        visible.get(range).map(ToOwned::to_owned)
    }

    /// Reports selection in virtual UTF-16 coordinates matching staged preedit.
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let fallback = self.ime_selection_snapshot();
        self.ime
            .selected_text_range_utf16(self.text.as_ref(), fallback.range, fallback.reversed)
    }

    /// Reports the active marked preedit span in UTF-16 coordinates.
    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime.marked_text_range_utf16(self.text.as_ref())
    }

    /// Clears compatibility marked state or cancels an implicit macOS marked-text session;
    /// explicit sessions terminate strictly via `composition_ended`.
    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(original) = self.ime.unmark_compat() {
            let (range, reversed) = restore_ime_selection(self.text.as_ref(), original);
            self.selected_range = range;
            self.selection_reversed = reversed;
            cx.emit(SourceLineEvent::ImeCompositionEnded { committed: false });
        }
        self.reset_cursor_blink();
        cx.notify();
    }

    /// Handles ordinary text typing when focused, buffers explicit sessions, or commits implicit macOS sessions immediately.
    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.is_rejecting_until_end() {
            return;
        }
        match self.ime.commit_result(self.text.as_ref(), new_text, false) {
            ImeCommitOutcome::Buffered | ImeCommitOutcome::Rejected => {
                self.reset_cursor_blink();
                cx.notify();
                return;
            }
            ImeCommitOutcome::CommitImmediately {
                replacement_range,
                text,
            } => {
                if !self.read_only {
                    self.replace_text_in_visible_range_with_origin(
                        replacement_range,
                        &text,
                        None,
                        true,
                        true,
                        cx,
                    );
                }
                self.reset_cursor_blink();
                cx.emit(SourceLineEvent::ImeCompositionEnded { committed: true });
                cx.notify();
                return;
            }
            ImeCommitOutcome::NotActive => {}
        }
        if self.read_only || !self.is_input_focused(window) {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range| utf16_range_to_utf8(self.text.as_ref(), range))
            .unwrap_or_else(|| self.ime_selection_snapshot().range);
        self.replace_text_in_visible_range(range, new_text, None, true, cx);
    }

    /// Stages unconfirmed IME preedit text virtually without mutating committed source text.
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.ime.is_rejecting_until_end() {
            return;
        }
        if !self.is_input_focused(window) && !self.ime.has_active_ime_composition() {
            return;
        }
        let selection = self.ime_selection_snapshot();
        let outcome = self.ime.stage_preedit(ImePreeditRequest {
            owner: ImeCompositionOwner::SourceLine,
            base_text: self.text.as_ref(),
            selection,
            range_utf16,
            new_text,
            selected_range_utf16: new_selected_range_utf16,
            sanitize_newlines: false,
        });
        match outcome {
            ImeStageOutcome::CancelledImplicit { restore_selection } => {
                if let Some(original) = restore_selection {
                    let (range, reversed) = restore_ime_selection(self.text.as_ref(), original);
                    self.selected_range = range;
                    self.selection_reversed = reversed;
                }
                self.reset_cursor_blink();
                cx.emit(SourceLineEvent::ImeCompositionEnded { committed: false });
                cx.notify();
            }
            ImeStageOutcome::Staged | ImeStageOutcome::RejectedStale => {
                // Preedit updates hold the caret solid; rejection still restores a visible phase.
                self.reset_cursor_blink();
                cx.notify();
            }
            ImeStageOutcome::Ignored => {}
        }
    }

    /// Commits confirmed OS results or restores original selection on cancellation.
    fn composition_ended(
        &mut self,
        end: CompositionEnd,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outcome = self.ime.end(end, self.text.as_ref());
        let committed = match outcome {
            ImeEndOutcome::Committed {
                replacement_range,
                text,
            } => {
                if !self.read_only {
                    self.replace_text_in_visible_range_with_origin(
                        replacement_range,
                        &text,
                        None,
                        true,
                        true,
                        cx,
                    );
                }
                end == CompositionEnd::Committed
            }
            ImeEndOutcome::Cancelled { restore_selection } => {
                if let Some(original) = restore_selection {
                    let (range, reversed) = restore_ime_selection(self.text.as_ref(), original);
                    self.selected_range = range;
                    self.selection_reversed = reversed;
                }
                false
            }
            ImeEndOutcome::Rejected => false,
        };
        // Both commit and cancellation begin a fresh visible phase after the composition ends.
        self.reset_cursor_blink();
        cx.emit(SourceLineEvent::ImeCompositionEnded { committed });
        cx.notify();
    }

    /// Preserves staged candidate text when native finish fails and notifies the host.
    fn composition_finish_failed(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.has_active_ime_composition() {
            cx.emit(SourceLineEvent::ImeCompositionFinishFailed);
            cx.notify();
        }
    }

    /// Computes candidate-window bounds aligned with the horizontally panned or wrapped layout.
    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.ime.is_rejecting_until_end() {
            return None;
        }
        let lines = self.last_layout.as_ref()?;
        let text = self.ime.visible_text(self.text.as_ref());
        let range = utf16_range_to_utf8(text.as_ref(), &range_utf16);
        let effective_bounds = self.last_bounds.unwrap_or(bounds);
        range_bounds(
            lines,
            effective_bounds,
            self.last_line_height,
            text.as_ref(),
            range,
            TextAlign::Left,
        )
    }

    /// Maps a screen coordinate onto the nearest UTF-16 offset in the visible source text.
    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.ime.is_rejecting_until_end() {
            return None;
        }
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let text = self.ime.visible_text(self.text.as_ref());
        let ranges = hard_line_ranges(text.as_ref());
        let (line_idx, y_in_line) =
            wrapped_line_for_y(lines, self.last_line_height, pt.y - bounds.top())?;
        let layout = &lines[line_idx];
        let origin_x = aligned_line_left(layout, bounds, TextAlign::Left);
        let offset_in_line = match layout
            .closest_index_for_position(point(pt.x - origin_x, y_in_line), self.last_line_height)
        {
            Ok(idx) | Err(idx) => idx,
        };
        let utf8_index = ranges.get(line_idx)?.start + offset_in_line;
        Some(utf8_to_utf16(text.as_ref(), utf8_index))
    }
}

impl SourceLine {
    pub(super) fn replace_text_in_visible_range_with_origin(
        &mut self,
        range: Range<usize>,
        text: &str,
        new_selection: Option<Range<usize>>,
        emit_change: bool,
        from_ime: bool,
        cx: &mut Context<Self>,
    ) {
        let range = clamp_ime_range(self.text.as_ref(), range);
        let mut updated = self.text.as_ref().to_owned();
        updated.replace_range(range.clone(), text);
        let next_selection = new_selection
            .map(|sel| clamp_ime_range(&updated, sel))
            .unwrap_or_else(|| {
                let caret = range.start.saturating_add(text.len());
                caret..caret
            });
        self.text = updated.clone().into();
        self.selected_range = next_selection.clone();
        self.selection_reversed = false;
        self.projected_selection = None;
        self.projected_selection_reversed = false;
        self.decoration_cache.clear();
        self.update_preferred_visual_x_from_layout();
        self.last_edit_from_ime = from_ime;
        self.reset_cursor_blink();
        if emit_change {
            cx.emit(SourceLineEvent::Edited {
                text: updated,
                selection: next_selection,
                reversed: self.selection_reversed,
            });
        }
        cx.notify();
    }
}
