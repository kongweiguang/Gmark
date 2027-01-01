// @author kongweiguang

//! Dedicated single-line GPUI text input replacing `Entity<Block>` across shell and form surfaces.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, Context, Div, EventEmitter, FocusHandle, Focusable, Font, Hsla,
    Pixels, ShapedLine, SharedString, Styled, Subscription, Window, div, prelude::*, px,
};

use super::ime::{ImeCompositionState, clamp_ime_range, sanitize_single_line_text};
use crate::text_editing::MultiClickDragState;

const MAX_UNDO_HISTORY: usize = 128;

/// Construction and behavior options for [`TextInput`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextInputOptions {
    /// Muted placeholder shown when the value and staged IME preedit are empty.
    pub placeholder: SharedString,
    /// Disables user edits while still allowing focus, selection, and copy.
    pub read_only: bool,
    /// Uses the theme's monospace code font instead of the UI/body font.
    pub monospace: bool,
    /// Selects the entire value automatically whenever the input receives focus.
    pub select_all_on_focus: bool,
    /// Optional maximum Unicode scalar count enforced on edits and pastes.
    pub max_len: Option<usize>,
    /// Replaces CR/LF sequences with single spaces when inserting or pasting text.
    pub sanitize_newlines: bool,
}

impl Default for TextInputOptions {
    /// Defaults to an editable proportional single-line input with newline sanitization enabled.
    fn default() -> Self {
        Self {
            placeholder: SharedString::default(),
            read_only: false,
            monospace: false,
            select_all_on_focus: false,
            max_len: None,
            sanitize_newlines: true,
        }
    }
}

/// Factory closure used to build a custom prefix or suffix GPUI element for [`TextInput`].
pub type TextInputSlotFactory = Arc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Optional decorative or interactive slot rendered at the leading or trailing edge of [`TextInput`].
#[derive(Clone)]
pub enum TextInputSlot {
    /// Static text badge or unit label styled with muted workbench foreground tokens.
    Text(SharedString),
    /// Custom GPUI element factory invoked during render.
    Element(TextInputSlotFactory),
}

/// Host-forwarded navigation or focus-traversal actions originating from [`TextInput`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInputHostAction {
    /// Up-arrow key pressed inside the single-line input.
    FocusPrev,
    /// Down-arrow key pressed inside the single-line input.
    FocusNext,
    /// Tab key pressed inside the single-line input.
    Tab,
    /// Shift+Tab pressed inside the single-line input.
    BackTab,
}

/// Events emitted by [`TextInput`] to its owning view or form controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextInputEvent {
    /// Text value changed due to user input, undo/redo, or programmatic `set_text`.
    Changed(SharedString),
    /// User pressed Enter/Return to submit the current value.
    Submitted(SharedString),
    /// User pressed Escape to cancel editing.
    Cancelled,
    /// Focus moved away from the input.
    FocusLost,
    /// Single-line input forwarded a navigation key to its host.
    HostAction(TextInputHostAction),
    /// Native IME composition reached its terminal state (`Committed` or `Cancelled`).
    ImeCompositionEnded { committed: bool },
    /// Native IME refused `finish_ime_composition`; staged preedit remains intact.
    ImeCompositionFinishFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TextInputSnapshot {
    pub(super) text: String,
    pub(super) selected_range: Range<usize>,
    pub(super) selection_reversed: bool,
}

/// Cache the `shape_line` input key for the `TextInput` row to avoid repeated calls to DirectWrite/CoreText shaping for unchanged frames.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TextInputLayoutCacheKey {
    pub(super) text: String,
    pub(super) is_placeholder: bool,
    pub(super) font: Font,
    pub(super) font_size_bits: u32,
    pub(super) scale_bits: u32,
    pub(super) run_color: Hsla,
    pub(super) marked_range: Option<Range<usize>>,
    pub(super) preedit_accent: Hsla,
}

type SubmitCallback = Arc<dyn Fn(&str, &mut Window, &mut App)>;
type CancelCallback = Arc<dyn Fn(&mut Window, &mut App)>;

/// Minimal single-line GPUI text input with full IME terminal safety, undo/redo, and anti-collapse layout.
pub struct TextInput {
    pub(super) focus_handle: FocusHandle,
    pub(super) options: TextInputOptions,
    pub(super) text: String,
    pub(super) selected_range: Range<usize>,
    pub(super) selection_reversed: bool,
    pub(super) ime: ImeCompositionState,
    pub(super) undo_stack: Vec<TextInputSnapshot>,
    pub(super) redo_stack: Vec<TextInputSnapshot>,
    pub(super) prefix_slot: Option<TextInputSlot>,
    pub(super) suffix_slot: Option<TextInputSlot>,
    pub(super) on_submit_cb: Option<SubmitCallback>,
    pub(super) on_cancel_cb: Option<CancelCallback>,
    pub(super) last_layout: Option<ShapedLine>,
    pub(super) layout_cache_key: Option<TextInputLayoutCacheKey>,
    pub(super) layout_cache_hits: u64,
    pub(super) layout_cache_misses: u64,
    pub(super) last_bounds: Option<Bounds<Pixels>>,
    pub(super) horizontal_offset: Pixels,
    pub(super) is_selecting: bool,
    pub(super) drag_anchor: Option<usize>,
    pub(super) multi_click_drag: Option<MultiClickDragState>,
    pub(super) focus_subscriptions: Vec<Subscription>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    /// Returns the input's owned focus handle.
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    /// Creates an empty [`TextInput`] configured with `options`.
    #[must_use]
    pub fn new(cx: &mut Context<Self>, options: TextInputOptions) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            options,
            text: String::new(),
            selected_range: 0..0,
            selection_reversed: false,
            ime: ImeCompositionState::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            prefix_slot: None,
            suffix_slot: None,
            on_submit_cb: None,
            on_cancel_cb: None,
            last_layout: None,
            layout_cache_key: None,
            layout_cache_hits: 0,
            layout_cache_misses: 0,
            last_bounds: None,
            horizontal_offset: px(0.0),
            is_selecting: false,
            drag_anchor: None,
            multi_click_drag: None,
            focus_subscriptions: Vec::new(),
        }
    }

    /// Returns the committed text value (excluding unconfirmed IME preedit).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the active configuration options.
    #[must_use]
    pub fn options(&self) -> &TextInputOptions {
        &self.options
    }

    /// Returns `true` when editing is disabled.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.options.read_only
    }

    /// Replaces the text value, resets selection to the end, and emits [`TextInputEvent::Changed`].
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let normalized = self.normalize_value(text.into());
        if normalized == self.text && !self.ime.has_active_ime_composition() {
            return;
        }
        self.push_undo_snapshot();
        self.apply_programmatic_text(normalized);
        cx.emit(TextInputEvent::Changed(self.text.clone().into()));
        cx.notify();
    }

    /// Replaces the text value without emitting [`TextInputEvent::Changed`] (used when syncing from external state).
    pub fn set_text_silent(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let normalized = self.normalize_value(text.into());
        if normalized == self.text && !self.ime.has_active_ime_composition() {
            return;
        }
        self.apply_programmatic_text(normalized);
        cx.notify();
    }

    /// Updates the muted placeholder text.
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.options.placeholder = placeholder.into();
        cx.notify();
    }

    /// Toggles read-only mode at runtime.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.options.read_only == read_only {
            return;
        }
        self.options.read_only = read_only;
        if read_only && self.ime.has_active_ime_composition() {
            let _ = self.ime.reject_stale();
        }
        cx.notify();
    }

    /// Installs or clears the optional leading slot (for icons, search glyphs, or labels).
    pub fn set_prefix_slot(&mut self, slot: Option<TextInputSlot>, cx: &mut Context<Self>) {
        self.prefix_slot = slot;
        cx.notify();
    }

    /// Installs or clears the optional trailing slot (for units, clear buttons, or counters).
    pub fn set_suffix_slot(&mut self, slot: Option<TextInputSlot>, cx: &mut Context<Self>) {
        self.suffix_slot = slot;
        cx.notify();
    }

    /// Convenience helper to set a plain text prefix label.
    pub fn set_prefix_text(&mut self, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.set_prefix_slot(Some(TextInputSlot::Text(label.into())), cx);
    }

    /// Convenience helper to set a plain text suffix label.
    pub fn set_suffix_text(&mut self, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.set_suffix_slot(Some(TextInputSlot::Text(label.into())), cx);
    }

    /// Registers an optional submit callback invoked asynchronously via `window.defer` on Enter.
    pub fn on_submit(&mut self, callback: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_submit_cb = Some(Arc::new(callback));
    }

    /// Registers an optional cancel callback invoked asynchronously via `window.defer` on Escape.
    pub fn on_cancel(&mut self, callback: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_cancel_cb = Some(Arc::new(callback));
    }

    /// Returns the active UTF-8 selection range (`start <= end`).
    #[must_use]
    pub fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// Returns `true` when the active caret sits at `selected_range().start`.
    #[must_use]
    pub fn selection_reversed(&self) -> bool {
        self.selection_reversed
    }

    /// Returns the active caret byte offset inside [`Self::text`].
    #[must_use]
    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// Sets the selection clamped to valid grapheme boundaries.
    pub fn set_selection(&mut self, range: Range<usize>, reversed: bool, cx: &mut Context<Self>) {
        self.selected_range = clamp_ime_range(&self.text, range);
        self.selection_reversed = reversed && !self.selected_range.is_empty();
        cx.notify();
    }

    /// Selects the entire committed text.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.text.len();
        self.selection_reversed = false;
        cx.notify();
    }

    /// Returns `true` while an IME composition is staged, awaiting end, or draining rejection.
    #[must_use]
    pub fn has_ime_composition(&self) -> bool {
        self.ime.has_active_ime_composition()
    }

    /// Returns the last painted viewport bounds of the inner text element (for layout verification and hit testing).
    #[must_use]
    pub fn last_bounds(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    /// Returns the cumulative number of `TextInput` shaping cache hits during `prepaint`.
    #[must_use]
    pub fn layout_cache_hits(&self) -> u64 {
        self.layout_cache_hits
    }

    /// Returns the cumulative number of `TextInput` shaping cache misses (`shape_line` calls).
    #[must_use]
    pub fn layout_cache_misses(&self) -> u64 {
        self.layout_cache_misses
    }

    /// Returns the current horizontal scroll pan offset in pixels.
    #[must_use]
    pub fn horizontal_offset(&self) -> Pixels {
        self.horizontal_offset
    }

    /// Returns `true` while a pointer selection drag is active on this input.
    #[must_use]
    pub fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    /// Returns the active multi-click drag state (`Word` or `Line`), if any.
    #[must_use]
    pub fn multi_click_drag_state(&self) -> Option<&MultiClickDragState> {
        self.multi_click_drag.as_ref()
    }

    pub(super) fn normalize_value(&self, raw: String) -> String {
        let mut value = if self.options.sanitize_newlines {
            sanitize_single_line_text(&raw)
        } else {
            raw
        };
        if let Some(max_len) = self.options.max_len {
            let truncated_end = value
                .char_indices()
                .nth(max_len)
                .map_or(value.len(), |(index, _)| index);
            value.truncate(truncated_end);
        }
        value
    }

    pub(super) fn apply_programmatic_text(&mut self, value: String) {
        if self.ime.has_active_ime_composition() {
            let _ = self.ime.reject_stale();
        }
        let end = value.len();
        self.text = value;
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.horizontal_offset = px(0.0);
    }

    pub(super) fn push_undo_snapshot(&mut self) {
        let snapshot = TextInputSnapshot {
            text: self.text.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        };
        if self.undo_stack.last() == Some(&snapshot) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
    }
}

/// Wraps a [`TextInput`] entity in a horizontal-flex-safe container (`flex_1().min_w(px(0.0))`).
///
/// Prevents GPUI's `AnyView` wrapper from collapsing to `MinContent` (1px) inside horizontal `flex()` rows.
#[must_use]
pub fn text_input_host(input: &gpui::Entity<TextInput>) -> Div {
    div()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .w_full()
        .child(input.clone())
}
