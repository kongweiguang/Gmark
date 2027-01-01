// @author kongweiguang

//! GPUI [`EntityInputHandler`] and native IME terminal-gate implementation for [`TextInput`].

use std::ops::Range;

use gpui::{
    Bounds, CompositionEnd, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window,
    point, px,
};

use super::ime::{
    ImeCommitOutcome, ImeCompositionOwner, ImeEndOutcome, ImeFinishRequest, ImeOriginalSelection,
    ImePreeditRequest, ImeStageOutcome, utf8_range_to_utf16, utf8_to_utf16, utf16_range_to_utf8,
};
use super::input::{TextInput, TextInputEvent};
use super::shared_ops::restore_ime_selection;

impl TextInput {
    /// Requests native IME completion via [`Window::finish_ime_composition`].
    ///
    /// Returns `true` when the OS queued completion and the caller should await
    /// [`TextInputEvent::ImeCompositionEnded`]. Returns `false` when no composition is active or
    /// when the OS rejected the finish request (emitting [`TextInputEvent::ImeCompositionFinishFailed`]
    /// while preserving the staged candidate text).
    pub fn finish_ime_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.ime.request_finish(window) {
            ImeFinishRequest::Queued => true,
            ImeFinishRequest::NotActive => false,
            ImeFinishRequest::Failed => {
                cx.emit(TextInputEvent::ImeCompositionFinishFailed);
                cx.notify();
                false
            }
        }
    }

    fn original_selection(&self) -> ImeOriginalSelection {
        ImeOriginalSelection {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        }
    }
}

impl EntityInputHandler for TextInput {
    /// Captures the original selection baseline at native composition start.
    ///
    /// Force validate `focus_handle.is_focused(window)`(`BUG-023`), to prevent late system IME callbacks after blur, which might accidentally modify non-focus input boxes.
    fn composition_started(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.read_only || !self.focus_handle.is_focused(window) {
            return;
        }
        let selection = self.original_selection();
        if self
            .ime
            .begin(ImeCompositionOwner::TextInput, &self.text, selection)
        {
            cx.notify();
        }
    }

    /// Exposes the virtual IME-projected text to the operating system in UTF-16 coordinates.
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
        let visible = self.ime.visible_text(&self.text);
        let range = utf16_range_to_utf8(visible.as_ref(), &range_utf16);
        actual_range.replace(utf8_range_to_utf16(visible.as_ref(), &range));
        visible.get(range).map(ToOwned::to_owned)
    }

    /// Reports the active selection in the same virtual UTF-16 coordinate space as staged preedit.
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.ime.selected_text_range_utf16(
            &self.text,
            self.selected_range.clone(),
            self.selection_reversed,
        )
    }

    /// Reports the staged preedit span in UTF-16 coordinates while active.
    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime.marked_text_range_utf16(&self.text)
    }

    /// Clears compatibility marked state or cancels an implicit macOS marked-text session;
    /// explicit sessions terminate strictly on `composition_ended`.
    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(original) = self.ime.unmark_compat() {
            let (range, reversed) = restore_ime_selection(&self.text, original);
            self.selected_range = range;
            self.selection_reversed = reversed;
            cx.emit(TextInputEvent::ImeCompositionEnded { committed: false });
        }
        cx.notify();
    }

    /// Handles ordinary text typing when focused, buffers explicit sessions, or commits implicit macOS IME sessions immediately.
    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.options.read_only || self.ime.is_rejecting_until_end() {
            return;
        }
        match self
            .ime
            .commit_result(&self.text, new_text, self.options.sanitize_newlines)
        {
            ImeCommitOutcome::Buffered | ImeCommitOutcome::Rejected => {
                cx.notify();
                return;
            }
            ImeCommitOutcome::CommitImmediately {
                replacement_range,
                text,
            } => {
                let _ = self.replace_text_in_utf8_range(replacement_range, &text, true, cx);
                cx.emit(TextInputEvent::ImeCompositionEnded { committed: true });
                cx.notify();
                return;
            }
            ImeCommitOutcome::NotActive => {}
        }
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range| utf16_range_to_utf8(&self.text, range))
            .unwrap_or_else(|| self.selected_range.clone());
        let _ = self.replace_text_in_utf8_range(range, new_text, true, cx);
    }

    /// Stages unconfirmed IME candidate preedit without mutating committed text until commit or cancellation.
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.options.read_only || self.ime.is_rejecting_until_end() {
            return;
        }
        if !self.focus_handle.is_focused(window) && !self.ime.has_active_ime_composition() {
            return;
        }
        let selection = self.original_selection();
        let outcome = self.ime.stage_preedit(ImePreeditRequest {
            owner: ImeCompositionOwner::TextInput,
            base_text: &self.text,
            selection,
            range_utf16,
            new_text,
            selected_range_utf16: new_selected_range_utf16,
            sanitize_newlines: self.options.sanitize_newlines,
        });
        match outcome {
            ImeStageOutcome::CancelledImplicit { restore_selection } => {
                if let Some(original) = restore_selection {
                    let (range, reversed) = restore_ime_selection(&self.text, original);
                    self.selected_range = range;
                    self.selection_reversed = reversed;
                }
                cx.emit(TextInputEvent::ImeCompositionEnded { committed: false });
                cx.notify();
            }
            ImeStageOutcome::Staged | ImeStageOutcome::RejectedStale => cx.notify(),
            ImeStageOutcome::Ignored => {}
        }
    }

    /// Commits confirmed OS results or rolls back cancelled preedit on native composition termination.
    fn composition_ended(
        &mut self,
        end: CompositionEnd,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outcome = self.ime.end(end, &self.text);
        let committed = match outcome {
            ImeEndOutcome::Committed {
                replacement_range,
                text,
            } => {
                if !self.options.read_only {
                    let _ = self.replace_text_in_utf8_range(replacement_range, &text, true, cx);
                }
                end == CompositionEnd::Committed
            }
            ImeEndOutcome::Cancelled { restore_selection } => {
                if let Some(original) = restore_selection {
                    let (range, reversed) = restore_ime_selection(&self.text, original);
                    self.selected_range = range;
                    self.selection_reversed = reversed;
                }
                false
            }
            ImeEndOutcome::Rejected => false,
        };
        cx.emit(TextInputEvent::ImeCompositionEnded { committed });
        cx.notify();
    }

    /// Keeps staged candidate intact when IMM rejects a finish request and notifies listeners.
    fn composition_finish_failed(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.has_active_ime_composition() {
            cx.emit(TextInputEvent::ImeCompositionFinishFailed);
            cx.notify();
        }
    }

    /// Returns screen-space candidate anchor bounds aligned with the horizontally panned text line.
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
        let visible = self.ime.visible_text(&self.text);
        let range = utf16_range_to_utf8(visible.as_ref(), &range_utf16);
        let layout = self.last_layout.as_ref()?;
        let effective_bounds = self.last_bounds.unwrap_or(bounds);
        let start_x =
            effective_bounds.left() - self.horizontal_offset + layout.x_for_index(range.start);
        let end_x =
            effective_bounds.left() - self.horizontal_offset + layout.x_for_index(range.end);
        Some(Bounds::from_corners(
            point(start_x, effective_bounds.top()),
            point(end_x.max(start_x + px(1.0)), effective_bounds.bottom()),
        ))
    }

    /// Maps a screen point to its nearest UTF-16 code-unit offset inside visible text.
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
        let layout = self.last_layout.as_ref()?;
        let visible = self.ime.visible_text(&self.text);
        let index = layout
            .closest_index_for_x(pt.x - bounds.left() + self.horizontal_offset)
            .min(visible.len());
        Some(utf8_to_utf16(visible.as_ref(), index))
    }
}
