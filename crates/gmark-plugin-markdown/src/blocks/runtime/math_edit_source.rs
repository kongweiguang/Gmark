// @author kongweiguang

use super::*;
use crate::blocks::state::UndoCaptureKind;
use gmark_ui::actions::*;
use gmark_ui::text_editing::{
    MultiClickDragState, SelectionGranularity, extend_unit_selection, word_range_at,
};

#[derive(Clone)]
pub struct MathPaletteDrag;

pub struct MathPaletteDragPreview;

impl Render for MathPaletteDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size(px(1.0))
    }
}

impl Block {
    /// The LaTeX body shown in the compact source control.
    ///
    /// Markdown delimiters and layout whitespace stay outside the editable range,
    /// so the field behaves like an ordinary input while document writes still
    /// preserve the original `$...$`, `\(...\)` or `$$...$$` spelling.
    pub fn math_source_text(&self) -> String {
        let raw = self.current_math_raw();
        raw.get(Self::math_source_editable_range_in(&raw))
            .unwrap_or(raw.as_str())
            .to_owned()
    }

    pub(super) fn math_source_global_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        let raw = self.current_math_raw();
        let editable = Self::math_source_editable_range_in(&raw);
        let editable_len = editable.end.saturating_sub(editable.start);
        let start = range.start.min(editable_len);
        let end = range.end.min(editable_len).max(start);
        let local = editable.start.saturating_add(start)..editable.start.saturating_add(end);
        if let Some(inline) = self.math_state().and_then(|m| m.edit_inline_range.as_ref()) {
            return Some(
                inline.start.saturating_add(local.start)..inline.start.saturating_add(local.end),
            );
        }
        Some(local)
    }

    pub(super) fn math_source_editable_range_in(raw: &str) -> Range<usize> {
        let Some(span) = crate::math_edit::MathSourceSpan::parse(raw) else {
            return 0..raw.len();
        };
        let Some(body) = span.body(raw) else {
            return 0..raw.len();
        };
        let trimmed = body.trim();
        if trimmed.is_empty() {
            // Keep a block formula's closing line break in place when the body is
            // empty. Typing into `$$\n\n$$` therefore produces `$$\n…\n$$`.
            let insertion = if body.ends_with("\r\n") {
                span.body_range.end.saturating_sub(2)
            } else if body.ends_with('\r') || body.ends_with('\n') {
                span.body_range.end.saturating_sub(1)
            } else {
                span.body_range.end
            };
            return insertion..insertion;
        }
        let leading = body.len().saturating_sub(body.trim_start().len());
        let start = span.body_range.start.saturating_add(leading);
        start..start.saturating_add(trimmed.len())
    }

    pub fn math_source_selection(&self) -> (Range<usize>, bool) {
        let text_len = self.math_source_text().len();
        let (range, reversed) = self.math_state().map_or((0..0, false), |m| {
            (m.source_selected_range.clone(), m.source_selection_reversed)
        });
        let start = range.start.min(text_len);
        let end = range.end.min(text_len);
        (start.min(end)..start.max(end), reversed)
    }

    pub fn set_math_source_selection(&mut self, range: Range<usize>, reversed: bool) {
        let len = self.math_source_text().len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        self.math_state_mut().source_selected_range = start.min(end)..start.max(end);
        self.math_state_mut().source_selection_reversed = reversed;
        self.math_state_mut().source_marked_range = None;
        self.cursor_blink_epoch = std::time::Instant::now();
    }

    pub fn replace_math_source_text_in_range(
        &mut self,
        range: Range<usize>,
        new_text: &str,
        selected_range_relative: Option<Range<usize>>,
        mark_inserted_text: bool,
        undo_kind: UndoCaptureKind,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        let current = self.math_source_text();
        let range = {
            let start = range.start.min(current.len());
            let end = range.end.min(current.len());
            start.min(end)..start.max(end)
        };
        let sanitized = new_text.replace("\r\n", " ").replace(['\r', '\n'], " ");
        let Some(global_range) = self.math_source_global_range(range.clone()) else {
            return false;
        };
        let inline_range_before = self.math_state_mut().edit_inline_range.clone();
        self.prepare_undo_capture(undo_kind, cx);
        self.replace_text_in_visible_range(
            global_range,
            &sanitized,
            selected_range_relative.clone(),
            mark_inserted_text && !sanitized.is_empty(),
            cx,
        );

        if inline_range_before.is_some()
            && let Some(active) = self.math_state_mut().edit_inline_range.as_mut()
        {
            let removed = range.end.saturating_sub(range.start);
            let inserted = sanitized.len();
            let next_len = active
                .end
                .saturating_sub(active.start)
                .saturating_sub(removed)
                .saturating_add(inserted);
            active.end = active.start.saturating_add(next_len);
        }

        let next = self.math_source_text();
        let selected = selected_range_relative
            .map(|relative| {
                let start = range
                    .start
                    .saturating_add(relative.start.min(sanitized.len()));
                let end = range
                    .start
                    .saturating_add(relative.end.min(sanitized.len()));
                start.min(end)..start.max(end)
            })
            .unwrap_or_else(|| {
                let offset = range.start.saturating_add(sanitized.len());
                offset..offset
            });
        self.math_state_mut().source_selected_range = {
            let len = next.len();
            selected.start.min(len)..selected.end.min(len)
        };
        self.math_state_mut().source_selection_reversed = false;
        self.math_state_mut().source_marked_range = mark_inserted_text
            .then_some(range.start..range.start.saturating_add(sanitized.len()))
            .filter(|range| !range.is_empty());
        // If the source code has been fixed and closed, the 2D structured session will be automatically restored. If it has not been closed yet, the 2D session will only be temporarily cleared without closing the panel.
        let updated_raw = self.current_math_raw();
        let revision = self.document_revision;
        if let Some(session) = self.math_state_mut().edit_session.as_mut() {
            if session
                .reload_authoritative(&updated_raw, revision)
                .is_err()
            {
                self.math_state_mut().edit_session = None;
            }
        } else {
            self.try_recover_math_edit_session();
        }
        true
    }

    /// When the mouse button is pressed on the LaTeX source code input box: Supports Shift-select, double-clicking to select items, and three-click selection (RC4).
    pub fn on_math_source_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_math_source_focus_handle(cx).focus(window, cx);
        let offset = self.math_source_index_for_point(event.position);
        if event.modifiers.shift {
            self.math_state_mut().source_drag_state = None;
            self.select_math_source_to(offset);
        } else if event.click_count >= 3 {
            let len = self.math_source_text().len();
            self.math_state_mut().source_drag_state = Some(MultiClickDragState {
                anchor_unit: 0..len,
                granularity: SelectionGranularity::Line,
            });
            self.set_math_source_selection(0..len, false);
        } else if event.click_count == 2 {
            let text = self.math_source_text();
            let word = word_range_at(&text, offset);
            self.math_state_mut().source_drag_state = Some(MultiClickDragState {
                anchor_unit: word.clone(),
                granularity: SelectionGranularity::Word,
            });
            self.set_math_source_selection(word, false);
        } else {
            self.math_state_mut().source_drag_state = None;
            self.set_math_source_selection(offset..offset, false);
        }
        self.math_state_mut().source_is_selecting = true;
        cx.stop_propagation();
        cx.notify();
    }

    pub fn on_math_source_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.math_state_mut().source_is_selecting = false;
        self.math_state_mut().source_drag_state = None;
        cx.stop_propagation();
    }

    pub fn on_math_source_mouse_up_out(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // GPUI dispatches mouse_up_out during capture. Leave propagation intact
        // so the control under the pointer can still synthesize its click.
        if self.math_state_mut().source_is_selecting
            || self.math_state_mut().source_drag_state.is_some()
        {
            self.math_state_mut().source_is_selecting = false;
            self.math_state_mut().source_drag_state = None;
            cx.notify();
        }
    }

    pub fn on_math_source_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.math_state_mut().source_is_selecting {
            return;
        }
        // A missed mouse-up must not leave later pointer movement extending the
        // selection. Only an active left-button drag changes the input range.
        if !event.dragging() {
            self.math_state_mut().source_is_selecting = false;
            self.math_state_mut().source_drag_state = None;
            cx.notify();
            return;
        }
        cx.stop_propagation();
        let offset = self.math_source_index_for_point(event.position);
        if let Some(drag) = self.math_state_mut().source_drag_state.clone() {
            let text = self.math_source_text();
            let (range, reversed) =
                extend_unit_selection(&text, drag.anchor_unit, offset, drag.granularity);
            self.set_math_source_selection(range, reversed);
        } else {
            self.select_math_source_to(offset);
        }
        cx.notify();
    }

    pub(super) fn select_math_source_to(&mut self, offset: usize) {
        let (selection, reversed) = self.math_source_selection();
        let anchor = if reversed {
            selection.end
        } else {
            selection.start
        };
        self.set_math_source_selection(anchor.min(offset)..anchor.max(offset), offset < anchor);
    }

    pub fn on_math_source_delete_back(
        &mut self,
        _action: &DeleteBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_math_source_focused(window) {
            return;
        }
        let text = self.math_source_text();
        let (selection, _) = self.math_source_selection();
        let range = if selection.is_empty() {
            let offset = selection.start;
            text[..offset]
                .char_indices()
                .next_back()
                .map(|(start, _)| start..offset)
                .unwrap_or(offset..offset)
        } else {
            selection
        };
        self.replace_math_source_text_in_range(
            range,
            "",
            None,
            false,
            UndoCaptureKind::CoalescibleText,
            cx,
        );
        cx.stop_propagation();
    }

    pub fn on_math_source_delete(
        &mut self,
        _action: &Delete,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_math_source_focused(window) {
            return;
        }
        let text = self.math_source_text();
        let (selection, _) = self.math_source_selection();
        let range = if selection.is_empty() {
            let offset = selection.start;
            let end = text[offset..]
                .chars()
                .next()
                .map(|ch| offset + ch.len_utf8())
                .unwrap_or(offset);
            offset..end
        } else {
            selection
        };
        self.replace_math_source_text_in_range(
            range,
            "",
            None,
            false,
            UndoCaptureKind::CoalescibleText,
            cx,
        );
        cx.stop_propagation();
    }

    pub fn on_math_source_move_left(
        &mut self,
        _action: &MoveLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_math_source_cursor(-1, false, window, cx);
    }

    pub fn on_math_source_move_right(
        &mut self,
        _action: &MoveRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_math_source_cursor(1, false, window, cx);
    }

    pub fn on_math_source_select_left(
        &mut self,
        _action: &SelectLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_math_source_cursor(-1, true, window, cx);
    }

    pub fn on_math_source_select_right(
        &mut self,
        _action: &SelectRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_math_source_cursor(1, true, window, cx);
    }

    pub(super) fn move_math_source_cursor(
        &mut self,
        direction: i32,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_math_source_focused(window) {
            return;
        }
        let text = self.math_source_text();
        let (selection, reversed) = self.math_source_selection();
        let anchor = if reversed {
            selection.end
        } else {
            selection.start
        };
        let offset = if !extend && !selection.is_empty() {
            if direction < 0 {
                selection.start
            } else {
                selection.end
            }
        } else {
            let caret = if reversed {
                selection.start
            } else {
                selection.end
            };
            if direction < 0 {
                text[..caret]
                    .char_indices()
                    .next_back()
                    .map(|(start, _)| start)
                    .unwrap_or(0)
            } else {
                text[caret..]
                    .chars()
                    .next()
                    .map(|ch| caret + ch.len_utf8())
                    .unwrap_or(text.len())
            }
        };
        if extend {
            self.set_math_source_selection(anchor.min(offset)..anchor.max(offset), offset < anchor);
        } else {
            self.set_math_source_selection(offset..offset, false);
        }
        cx.stop_propagation();
        cx.notify();
    }
}
