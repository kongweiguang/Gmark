// @author kongweiguang

//! Visual-line navigation, vertical focus entry, line operations, and pointer hit-testing for [`SourceLine`].

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Render, Styled, Window, div, point, prelude::*, px,
};

use super::ime::clamp_ime_range;
use super::line_edit::{LineEdit, LineOperation, plan_line_operation};
use super::source_geometry::{
    hard_line_ranges, line_index_for_offset, position_for_offset, wrapped_line_for_y,
    wrapped_row_offsets,
};
use super::source_layout::source_monospace_font_family;
use super::source_line::SourceLine;
use super::source_line_element::SourceLineElement;
use crate::actions::CODE_READING_SOURCE_LINE_KEY_CONTEXT;
use crate::text_editing::{MultiClickDragState, SelectionGranularity};
use crate::theme::ThemeManager;

/// Cross-line, clipboard, or undo/redo actions delegated by [`SourceLine`] to its owning host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLineHostAction {
    /// Caret crossed the top visual row and requests focus on the preceding line.
    MoveUp { extend: bool, preferred_x: Pixels },
    /// Caret crossed the bottom visual row and requests focus on the following line.
    MoveDown { extend: bool, preferred_x: Pixels },
    /// Caret pressed Left at byte offset 0.
    MoveLeftBoundary { extend: bool },
    /// Caret pressed Right at the end of the line.
    MoveRightBoundary { extend: bool },
    /// PageUp delegated to host viewport scrolling.
    PageUp { extend: bool },
    /// PageDown delegated to host viewport scrolling.
    PageDown { extend: bool },
    /// Jump to document start delegated to host.
    MoveToDocumentStart { extend: bool },
    /// Jump to document end delegated to host.
    MoveToDocumentEnd { extend: bool },
    /// Enter pressed to split the line at the current selection.
    InsertNewline,
    /// Backspace pressed with collapsed caret at byte 0.
    BackspaceAtStart,
    /// Delete pressed with collapsed caret at end of line.
    DeleteAtEnd,
    /// Copy delegated to host (for multi-line projected selection support).
    Copy,
    /// Cut delegated to host.
    Cut,
    /// Paste delegated to host.
    Paste,
    /// Undo delegated to host document transaction log.
    Undo,
    /// Redo delegated to host document transaction log.
    Redo,
    /// SelectAll delegated to host document selection.
    SelectAll,
    /// Line-oriented operation delegated to host when multi-line coordination is required.
    LineOperation(LineOperation),
}

/// Events emitted by [`SourceLine`] when its buffer, selection, or IME state changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceLineEvent {
    /// Text buffer changed locally; host should commit the edit to the underlying document.
    Edited {
        text: String,
        selection: Range<usize>,
        reversed: bool,
    },
    /// Caret or selection range changed within this line.
    SelectionChanged { range: Range<usize>, reversed: bool },
    /// Native IME composition reached a terminal state.
    ImeCompositionEnded { committed: bool },
    /// Native IME rejected a finish request while keeping staged preedit intact.
    ImeCompositionFinishFailed,
}

/// Pointer-drag lifecycle notification forwarded by [`SourceLine`] to a multi-line host surface.
///
/// Delivered through a deferred callback instead of extending [`SourceLineEvent`] so existing
/// exhaustive subscribers remain source-compatible while `SourceSurfaceView` can track cross-line drags.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceLinePointerDrag {
    /// Mouse down started a selection drag on this line with its resolved unit and granularity.
    Start {
        position: Point<Pixels>,
        offset: usize,
        anchor_unit: Range<usize>,
        granularity: SelectionGranularity,
        shift: bool,
    },
    /// Pointer moved while dragging; carries window coordinates and active granularity.
    Move {
        position: Point<Pixels>,
        granularity: SelectionGranularity,
    },
    /// Pointer drag ended via `mouse_up`, `mouse_up_out`, or released button state.
    End,
}

impl SourceLine {
    /// Moves the caret vertically by `count` visual rows within this line (`direction < 0` moves up, `> 0` moves down).
    ///
    /// Returns `false` when the caret cannot move further inside this line (signaling the host to move to an adjacent line).
    pub fn move_cursor_by_visual_lines(
        &mut self,
        direction: i32,
        count: usize,
        extend: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if direction == 0 || count == 0 {
            return false;
        }
        let Some(lines) = self.last_layout.as_ref().filter(|l| !l.is_empty()) else {
            return false;
        };

        let ranges = hard_line_ranges(self.text.as_ref());
        let cursor = self.cursor_offset();
        let (hard_idx, local_offset) = line_index_for_offset(&ranges, cursor);
        let mut visual_rows: Vec<(usize, usize, usize)> = Vec::new();
        for (line_idx, line) in lines.iter().enumerate() {
            let offsets = wrapped_row_offsets(line);
            for window in offsets.windows(2) {
                visual_rows.push((line_idx, window[0], window[1]));
            }
        }
        if visual_rows.is_empty() {
            return false;
        }

        let current_row = visual_rows
            .iter()
            .position(|&(line_idx, start, end)| {
                line_idx == hard_idx && local_offset >= start && local_offset <= end
            })
            .unwrap_or(0);
        let target_row = if direction < 0 {
            if current_row < count {
                return false;
            }
            current_row - count
        } else {
            if current_row + count >= visual_rows.len() {
                return false;
            }
            current_row + count
        };

        let (target_line_idx, row_start, row_end) = visual_rows[target_row];
        let target_line = &lines[target_line_idx];
        let row_start_x = target_line.unwrapped_layout.x_for_index(row_start);
        let desired_x = self.preferred_visual_x;
        let local_target = target_line
            .unwrapped_layout
            .closest_index_for_x(row_start_x + desired_x)
            .clamp(row_start, row_end);
        let global_target = ranges
            .get(target_line_idx)
            .map_or(0, |r| r.start)
            .saturating_add(local_target);
        self.apply_cursor_move(global_target, extend, false, cx);
        true
    }

    /// Computes the entry UTF-8 byte offset when vertical navigation enters this line from above or below.
    #[must_use]
    pub fn entry_offset_for_vertical_focus(
        &self,
        from_bottom: bool,
        preferred_x: Option<Pixels>,
    ) -> usize {
        let Some(lines) = self.last_layout.as_ref().filter(|lines| !lines.is_empty()) else {
            return if from_bottom { self.text.len() } else { 0 };
        };
        let ranges = hard_line_ranges(self.text.as_ref());
        let line_idx = if from_bottom { lines.len() - 1 } else { 0 };
        let line = &lines[line_idx];
        let offsets = wrapped_row_offsets(line);
        let (row_start, row_end) = if offsets.len() >= 2 {
            if from_bottom {
                (offsets[offsets.len() - 2], offsets[offsets.len() - 1])
            } else {
                (offsets[0], offsets[1])
            }
        } else {
            (0, line.len())
        };
        let desired_x = preferred_x.unwrap_or(self.preferred_visual_x);
        let row_start_x = line.unwrapped_layout.x_for_index(row_start);
        let local = line
            .unwrapped_layout
            .closest_index_for_x(row_start_x + desired_x)
            .clamp(row_start, row_end);
        let base = ranges.get(line_idx).map_or(0, |r| r.start);
        clamp_ime_range(self.text.as_ref(), (base + local)..(base + local)).start
    }

    /// Moves the collapsed caret to `offset` while preserving or updating [`Self::preferred_visual_x`].
    pub fn move_to_with_preferred_x(
        &mut self,
        offset: usize,
        preferred_x: Option<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let clamped = clamp_ime_range(self.text.as_ref(), offset..offset).start;
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        if let Some(x) = preferred_x {
            self.preferred_visual_x = x;
        } else {
            self.update_preferred_visual_x_from_layout();
        }
        self.reset_cursor_blink();
        cx.emit(SourceLineEvent::SelectionChanged {
            range: self.selected_range.clone(),
            reversed: false,
        });
        cx.notify();
    }

    /// Sets the active local UTF-8 selection range (clamped to grapheme/UTF-8 boundaries)
    /// without collapsing it, updating `preferred_visual_x` and notifying subscribers.
    ///
    /// Used by host surfaces (e.g. snippet insertion) so placeholder selections remain natively
    /// replaceable via both IME/text input and Backspace/Delete key actions.
    pub fn set_selection(&mut self, range: Range<usize>, reversed: bool, cx: &mut Context<Self>) {
        let clamped = clamp_ime_range(self.text.as_ref(), range);
        self.selected_range = clamped;
        self.selection_reversed = reversed && !self.selected_range.is_empty();
        self.update_preferred_visual_x_from_layout();
        self.reset_cursor_blink();
        cx.emit(SourceLineEvent::SelectionChanged {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        });
        cx.notify();
    }

    /// Applies one atomic [`LineOperation`] directly on this line's text buffer and emits [`SourceLineEvent::Edited`].
    pub fn apply_line_operation(
        &mut self,
        operation: LineOperation,
        cx: &mut Context<Self>,
    ) -> Option<LineEdit> {
        if self.read_only || self.ime.has_active_ime_composition() {
            return None;
        }
        let edit = plan_line_operation(
            self.text.as_ref(),
            self.selected_range.clone(),
            self.selection_reversed,
            operation,
        )?;
        let mut updated = self.text.as_ref().to_owned();
        updated.replace_range(edit.range.clone(), &edit.replacement);
        self.text = updated.clone().into();
        self.selected_range = clamp_ime_range(&updated, edit.selection.clone());
        self.selection_reversed = edit.reversed && !self.selected_range.is_empty();
        self.decoration_cache.clear();
        self.reset_cursor_blink();
        cx.emit(SourceLineEvent::Edited {
            text: updated,
            selection: self.selected_range.clone(),
            reversed: self.selection_reversed,
        });
        cx.notify();
        Some(edit)
    }

    pub(super) fn update_preferred_visual_x_from_layout(&mut self) {
        let Some(lines) = self.last_layout.as_ref() else {
            return;
        };
        let ranges = hard_line_ranges(self.text.as_ref());
        let (line_idx, local) = line_index_for_offset(&ranges, self.cursor_offset());
        if let Some(line) = lines.get(line_idx)
            && let Some(pos) = position_for_offset(line, local, self.last_line_height, true)
        {
            self.preferred_visual_x = pos.x;
        }
    }

    /// Registers a deferred pointer-drag callback so multi-line hosts can extend selections across rows.
    ///
    /// Callbacks run via `window.defer` to avoid GPUI `Entity` re-entrancy panics when the host updates rows.
    pub fn set_pointer_drag_handler(
        &mut self,
        handler: impl Fn(SourceLinePointerDrag, &mut Window, &mut App) + 'static,
    ) {
        self.pointer_drag_handler = Some(Arc::new(handler));
    }

    /// Returns `true` while a pointer selection drag is active on this line.
    #[must_use]
    pub fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    /// Returns the active multi-click drag state (`Word` or `Line`), if any.
    #[must_use]
    pub fn multi_click_drag_state(&self) -> Option<&MultiClickDragState> {
        self.multi_click_drag.as_ref()
    }

    pub(super) fn dispatch_host_action(
        &self,
        action: SourceLineHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handler) = self.host_action_handler.clone() else {
            return false;
        };
        window.defer(cx, move |window, cx| {
            handler(action, window, cx);
        });
        true
    }

    pub(super) fn dispatch_pointer_drag(
        &self,
        event: SourceLinePointerDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handler) = self.pointer_drag_handler.clone() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            handler(event, window, cx);
        });
    }

    pub(super) fn index_for_point(&self, pt: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return self.text.len();
        };
        let Some(lines) = self.last_layout.as_ref().filter(|l| !l.is_empty()) else {
            return self.text.len();
        };
        let text = self.visible_shared_text();
        let ranges = hard_line_ranges(text.as_ref());
        let relative_y = pt.y - bounds.top();
        let Some((line_idx, y_in_line)) =
            wrapped_line_for_y(lines, self.last_line_height, relative_y)
        else {
            return self.text.len();
        };
        let layout = &lines[line_idx];
        let local = match layout.closest_index_for_position(
            point(pt.x - bounds.left(), y_in_line),
            self.last_line_height,
        ) {
            Ok(idx) | Err(idx) => idx,
        };
        let base = ranges.get(line_idx).map_or(0, |r| r.start);
        clamp_ime_range(self.text.as_ref(), (base + local)..(base + local)).start
    }
    /// Keeps focus and OS activation subscriptions aligned with the current effective focus handle.
    fn ensure_lifecycle_subscriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.effective_focus_handle().clone();
        let focus_subscriptions_current = self
            .blur_subscription
            .as_ref()
            .is_some_and(|(registered, _)| registered == &handle)
            && self
                .focus_subscription
                .as_ref()
                .is_some_and(|(registered, _)| registered == &handle);
        if focus_subscriptions_current && self.window_activation_subscription.is_some() {
            return;
        }

        // Rebuild both focus subscriptions together when a host bridge changes its handle.
        self.blur_subscription = None;
        self.focus_subscription = None;
        let on_focus = cx.on_focus(&handle, window, |this, window, cx| {
            this.reset_cursor_blink();
            let focused = this.is_input_focused(window);
            let window_active = window.is_window_active();
            this.sync_cursor_blink(focused, window_active, cx);
            cx.notify();
        });
        let on_blur = cx.on_blur(&handle, window, |this, window, cx| {
            // Stop synchronously; finishing IME or clearing a drag must not leave a timer behind.
            this.cursor_blink_focused = false;
            this.cursor_blink_task = None;
            this.reset_cursor_blink();
            if this.ime.has_active_ime_composition() {
                let _ = this.finish_ime_composition(window, cx);
            }
            this.clear_pointer_drag_state();
            cx.notify();
        });
        self.focus_subscription = Some((handle.clone(), on_focus));
        self.blur_subscription = Some((handle, on_blur));

        if self.window_activation_subscription.is_none() {
            self.window_activation_subscription =
                Some(cx.observe_window_activation(window, |this, window, cx| {
                    // Refresh the tracked focus as activation can arrive before the next render.
                    this.cursor_blink_focused = this.is_input_focused(window);
                    let active = window.is_window_active();
                    this.set_cursor_blink_window_active(active, cx);
                }));
        }
    }
}

impl Render for SourceLine {
    /// Renders the monospace source-line surface with keyboard actions, pointer selection, and host focus bridging.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_lifecycle_subscriptions(window, cx);
        let focused = self.is_input_focused(window);
        let window_active = window.is_window_active();
        self.sync_cursor_blink(focused, window_active, cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let mut root = div()
            .id(("gmark-source-line", cx.entity().entity_id()))
            // Keep legacy editing bindings while allowing the dedicated code-reading map to win here.
            .key_context(CODE_READING_SOURCE_LINE_KEY_CONTEXT)
            .flex()
            .min_w(px(0.0))
            .w_full()
            .overflow_hidden()
            .when(!self.inherit_host_font, |el| {
                el.font_family(source_monospace_font_family())
            })
            .text_color(theme.colors.code_text);

        if self.host_input_focus_handle.is_none() {
            root = root.track_focus(&self.focus_handle);
        }

        root.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.handle_mouse_down(event, window, cx);
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            this.handle_mouse_move(event, window, cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                this.handle_mouse_up(event, window, cx);
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                this.handle_mouse_up(event, window, cx);
            }),
        )
        .on_action(cx.listener(Self::on_move_left))
        .on_action(cx.listener(Self::on_move_right))
        .on_action(cx.listener(Self::on_word_move_left))
        .on_action(cx.listener(Self::on_word_move_right))
        .on_action(cx.listener(Self::on_home))
        .on_action(cx.listener(Self::on_end))
        .on_action(cx.listener(Self::on_focus_prev))
        .on_action(cx.listener(Self::on_focus_next))
        .on_action(cx.listener(Self::on_select_left))
        .on_action(cx.listener(Self::on_select_right))
        .on_action(cx.listener(Self::on_select_up))
        .on_action(cx.listener(Self::on_select_down))
        .on_action(cx.listener(Self::on_word_select_left))
        .on_action(cx.listener(Self::on_word_select_right))
        .on_action(cx.listener(Self::on_select_home))
        .on_action(cx.listener(Self::on_select_end))
        .on_action(cx.listener(Self::on_select_all))
        .on_action(cx.listener(Self::on_page_up))
        .on_action(cx.listener(Self::on_page_down))
        .on_action(cx.listener(Self::on_select_page_up))
        .on_action(cx.listener(Self::on_select_page_down))
        .on_action(cx.listener(Self::on_doc_start))
        .on_action(cx.listener(Self::on_doc_end))
        .on_action(cx.listener(Self::on_select_doc_start))
        .on_action(cx.listener(Self::on_select_doc_end))
        .on_action(cx.listener(Self::on_newline))
        .on_action(cx.listener(Self::on_delete_back))
        .on_action(cx.listener(Self::on_delete_forward))
        .on_action(cx.listener(Self::on_word_delete_back))
        .on_action(cx.listener(Self::on_word_delete_forward))
        .on_action(cx.listener(Self::on_copy))
        .on_action(cx.listener(Self::on_cut))
        .on_action(cx.listener(Self::on_paste))
        .on_action(cx.listener(Self::on_paste_plain))
        .on_action(cx.listener(Self::on_undo))
        .on_action(cx.listener(Self::on_redo))
        .on_action(cx.listener(Self::on_indent))
        .on_action(cx.listener(Self::on_outdent))
        .on_action(cx.listener(Self::on_duplicate_line))
        .on_action(cx.listener(Self::on_delete_line))
        .on_action(cx.listener(Self::on_move_line_up))
        .on_action(cx.listener(Self::on_move_line_down))
        .child(SourceLineElement::new(cx.entity()))
    }
}
