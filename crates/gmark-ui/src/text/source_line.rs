// @author kongweiguang

//! Shared GPUI source-line editing kernel decoupled from Markdown `Block`.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, Pixels, SharedString, Subscription,
    Window, WrappedLine, px,
};

use super::ime::{ImeCompositionState, clamp_ime_range};
use super::source_layout::{
    SourceLayoutCacheKey, SourceLayoutIdentity, SourceLayoutMeasurement, SourceLineDecorationCache,
};
pub use super::source_line_nav::{SourceLineEvent, SourceLineHostAction, SourceLinePointerDrag};
use crate::code_highlight::{CodeHighlightResult, SourceSyntaxContext};
use crate::text_editing::MultiClickDragState;

type HostActionHandler = Arc<dyn Fn(SourceLineHostAction, &mut Window, &mut App)>;
pub(super) type PointerDragHandler = Arc<dyn Fn(SourceLinePointerDrag, &mut Window, &mut App)>;

/// Reusable source-code line view with zero-reshape syntax recoloring, search highlight de-overlap, and IME safety.
pub struct SourceLine {
    pub(super) focus_handle: FocusHandle,
    pub(super) host_input_focus_handle: Option<FocusHandle>,
    pub(super) text: SharedString,
    pub(super) selected_range: Range<usize>,
    pub(super) selection_reversed: bool,
    pub(super) projected_selection: Option<Range<usize>>,
    pub(super) projected_selection_reversed: bool,
    pub(super) preferred_visual_x: Pixels,
    pub(super) read_only: bool,
    pub(super) soft_wrap: bool,
    pub(super) show_line_numbers: bool,
    pub(super) layout_identity: Option<SourceLayoutIdentity>,
    pub(super) syntax_language: Option<&'static str>,
    pub(super) syntax_context: Option<SourceSyntaxContext>,
    pub(super) syntax_highlight: Option<Arc<CodeHighlightResult>>,
    pub(super) syntax_generation: u64,
    pub(super) search_highlights: Vec<Range<usize>>,
    pub(super) active_search_highlight: Option<usize>,
    pub(super) bracket_highlights: Vec<Range<usize>>,
    pub(super) occurrence_highlights: Vec<Range<usize>>,
    pub(super) indent_guide_columns: Vec<usize>,
    pub(super) ime: ImeCompositionState,
    pub(super) host_action_handler: Option<HostActionHandler>,
    pub(super) pointer_drag_handler: Option<PointerDragHandler>,
    pub(super) last_layout: Option<Arc<Vec<WrappedLine>>>,
    pub(super) layout_cache_key: Option<SourceLayoutCacheKey>,
    pub(super) layout_cache_size: Option<gpui::Size<Pixels>>,
    pub(super) layout_measurements: Vec<SourceLayoutMeasurement>,
    pub(super) decoration_cache: SourceLineDecorationCache,
    pub(super) layout_cache_hits: u64,
    pub(super) layout_cache_misses: u64,
    pub(super) last_bounds: Option<Bounds<Pixels>>,
    pub(super) last_line_height: Pixels,
    pub(super) horizontal_offset: Pixels,
    pub(super) last_painted_selection_quads: usize,
    pub(super) last_painted_find_quads: usize,
    /// Painted `(indent guide, occurrence, bracket)` quad counts for diagnostics.
    pub(super) last_painted_code_reading_quads: (usize, usize, usize),
    pub(super) is_selecting: bool,
    pub(super) drag_anchor: Option<usize>,
    pub(super) multi_click_drag: Option<MultiClickDragState>,
    pub(super) blur_subscription: Option<(FocusHandle, Subscription)>,
    pub(super) last_edit_from_ime: bool,
}

impl EventEmitter<SourceLineEvent> for SourceLine {}

impl Focusable for SourceLine {
    /// Returns the effective focus handle (external host bridge when mounted, otherwise own handle).
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.effective_focus_handle().clone()
    }
}

impl SourceLine {
    /// Constructs a new editable [`SourceLine`] initialized with `text`.
    #[must_use]
    pub fn new(text: String, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            host_input_focus_handle: None,
            text: text.into(),
            selected_range: 0..0,
            selection_reversed: false,
            projected_selection: None,
            projected_selection_reversed: false,
            preferred_visual_x: px(0.0),
            read_only: false,
            soft_wrap: false,
            show_line_numbers: false,
            layout_identity: None,
            syntax_language: None,
            syntax_context: None,
            syntax_highlight: None,
            syntax_generation: 0,
            search_highlights: Vec::new(),
            active_search_highlight: None,
            bracket_highlights: Vec::new(),
            occurrence_highlights: Vec::new(),
            indent_guide_columns: Vec::new(),
            ime: ImeCompositionState::new(),
            host_action_handler: None,
            pointer_drag_handler: None,
            last_layout: None,
            layout_cache_key: None,
            layout_cache_size: None,
            layout_measurements: Vec::new(),
            decoration_cache: SourceLineDecorationCache::new(),
            layout_cache_hits: 0,
            layout_cache_misses: 0,
            last_bounds: None,
            last_line_height: px(20.0),
            horizontal_offset: px(0.0),
            last_painted_selection_quads: 0,
            last_painted_find_quads: 0,
            last_painted_code_reading_quads: (0, 0, 0),
            is_selecting: false,
            drag_anchor: None,
            multi_click_drag: None,
            blur_subscription: None,
            last_edit_from_ime: false,
        }
    }

    /// Returns whether the most recent [`SourceLineEvent::Edited`] originated from an IME commit.
    #[must_use]
    pub const fn last_edit_from_ime(&self) -> bool {
        self.last_edit_from_ime
    }

    /// Returns the committed line text (excluding unconfirmed IME preedit).
    #[must_use]
    pub fn text(&self) -> &str {
        self.text.as_ref()
    }

    /// Returns a cheap ref-counted handle to the committed line text.
    #[must_use]
    pub fn shared_text(&self) -> SharedString {
        self.text.clone()
    }

    /// Returns the document-side layout identity if bound to a paged or virtualized source row.
    #[must_use]
    pub fn layout_identity(&self) -> Option<&SourceLayoutIdentity> {
        self.layout_identity.as_ref()
    }

    /// Updates the document-side layout identity used to guard layout cache reuse.
    pub fn set_layout_identity(&mut self, identity: SourceLayoutIdentity) {
        self.layout_identity = Some(identity);
    }

    /// Returns `true` when editing mutations are blocked.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Enables or disables read-only mode on this source line.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
        if read_only && self.ime.has_active_ime_composition() {
            let _ = self.ime.reject_stale();
        }
    }

    /// Enables or disables soft wrapping (unwrapped lines pan horizontally around the caret).
    pub fn set_soft_wrap(&mut self, soft_wrap: bool, cx: &mut Context<Self>) {
        if self.soft_wrap == soft_wrap {
            return;
        }
        self.soft_wrap = soft_wrap;
        if soft_wrap {
            self.horizontal_offset = px(0.0);
        }
        cx.notify();
    }

    /// Returns `true` when soft wrapping is active.
    #[must_use]
    pub fn is_soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    /// Toggles the optional leading line-number gutter inside this line surface.
    pub fn set_show_line_numbers(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_line_numbers == show {
            return;
        }
        self.show_line_numbers = show;
        cx.notify();
    }

    /// Updates syntax highlighting metadata and spans without invalidating shaped text layout.
    ///
    /// Painting recolors the already-shaped [`WrappedLine`] via `with_decoration_runs`.
    pub fn set_syntax_highlight(
        &mut self,
        language: Option<&'static str>,
        context: Option<SourceSyntaxContext>,
        spans: Option<Arc<CodeHighlightResult>>,
        cx: &mut Context<Self>,
    ) {
        let same_spans = match (&self.syntax_highlight, &spans) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref(),
            (None, None) => true,
            _ => false,
        };
        let same_context = match (&self.syntax_context, &context) {
            (Some(a), Some(b)) => a.same_identity(b),
            (None, None) => true,
            _ => false,
        };
        if self.syntax_language == language && same_context && same_spans {
            return;
        }
        self.syntax_language = language;
        self.syntax_context = context;
        self.syntax_highlight = spans;
        self.syntax_generation = self.syntax_generation.saturating_add(1);
        if self.syntax_highlight.is_none() {
            self.decoration_cache.clear();
        }
        cx.notify();
    }

    /// Returns the active syntax language identifier, if any.
    #[must_use]
    pub fn syntax_language(&self) -> Option<&'static str> {
        self.syntax_language
    }

    /// Returns the active stateful syntax context carried from preceding lines, if any.
    #[must_use]
    pub fn syntax_context(&self) -> Option<&SourceSyntaxContext> {
        self.syntax_context.as_ref()
    }

    /// Returns the cached syntax highlight spans, if any.
    #[must_use]
    pub fn syntax_highlight(&self) -> Option<&Arc<CodeHighlightResult>> {
        self.syntax_highlight.as_ref()
    }

    /// Returns the monotonic syntax generation counter.
    #[must_use]
    pub fn syntax_generation(&self) -> u64 {
        self.syntax_generation
    }

    /// Replaces `range` in the line buffer and optionally emits [`SourceLineEvent::Edited`].
    pub fn replace_text_in_visible_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        new_selection: Option<Range<usize>>,
        emit_change: bool,
        cx: &mut Context<Self>,
    ) {
        self.replace_text_in_visible_range_with_origin(
            range,
            text,
            new_selection,
            emit_change,
            false,
            cx,
        );
    }

    /// Returns the host-projected cross-line selection overlay on this row, if set.
    #[must_use]
    pub fn projected_selection(&self) -> Option<Range<usize>> {
        self.projected_selection.clone()
    }

    /// Sets or clears the host-projected cross-line selection overlay (replacing `Block::editor_selection_range`).
    pub fn set_projected_selection(
        &mut self,
        range: Option<Range<usize>>,
        reversed: bool,
        cx: &mut Context<Self>,
    ) {
        let normalized = range.map(|r| clamp_ime_range(self.text.as_ref(), r));
        let normalized_reversed = reversed && normalized.as_ref().is_some_and(|r| !r.is_empty());
        if self.projected_selection == normalized
            && self.projected_selection_reversed == normalized_reversed
        {
            return;
        }
        self.projected_selection = normalized;
        self.projected_selection_reversed = normalized_reversed;
        cx.notify();
    }

    /// Returns the bridged external host focus handle, if mounted inside a host container.
    #[must_use]
    pub fn host_input_focus_handle(&self) -> Option<&FocusHandle> {
        self.host_input_focus_handle.as_ref()
    }

    /// Bridges native focus and IME registration to an external host's [`FocusHandle`].
    pub fn set_host_input_focus_handle(
        &mut self,
        handle: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) {
        self.host_input_focus_handle = handle;
        cx.notify();
    }

    /// Updates find-in-document highlight ranges and optional active match index.
    pub fn set_search_highlights(
        &mut self,
        ranges: Vec<Range<usize>>,
        active: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.search_highlights = ranges;
        self.active_search_highlight = active.filter(|idx| *idx < self.search_highlights.len());
        cx.notify();
    }

    /// Returns the configured search highlight ranges and active match index.
    #[must_use]
    pub fn search_highlights(&self) -> (&[Range<usize>], Option<usize>) {
        (&self.search_highlights, self.active_search_highlight)
    }

    /// Returns the active local UTF-8 selection range (`start <= end`).
    #[must_use]
    pub fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// Returns `true` when the active caret sits at `selected_range().start`.
    #[must_use]
    pub fn selection_reversed(&self) -> bool {
        self.selection_reversed
    }

    /// Returns the active caret UTF-8 byte offset inside [`Self::text`].
    #[must_use]
    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// Returns the preserved preferred horizontal pixel column used during vertical navigation.
    #[must_use]
    pub fn preferred_visual_x(&self) -> Pixels {
        self.preferred_visual_x
    }

    /// Returns `true` when the active selection matches the active search hit and blue selection should be suppressed.
    #[must_use]
    pub fn selection_suppressed_by_active_find(&self) -> bool {
        let active_sel = self.active_visible_selection().0;
        if active_sel.is_empty() {
            return false;
        }
        let Some(active_idx) = self.active_search_highlight else {
            return false;
        };
        let Some(range) = self.search_highlights.get(active_idx) else {
            return false;
        };
        self.ime_visible_range(range.clone()) == active_sel
    }

    /// Returns `true` while an IME composition is active, awaiting end, or draining a rejection.
    #[must_use]
    pub fn has_ime_composition(&self) -> bool {
        self.ime.has_active_ime_composition()
    }

    /// Maps a source UTF-8 byte range through staged IME preedit into visible text coordinates.
    #[must_use]
    pub fn ime_visible_range(&self, source_range: Range<usize>) -> Range<usize> {
        self.ime.visible_range(self.text.as_ref(), source_range)
    }

    /// Rejects staged IME preedit when an external shared-document conflict invalidates this row.
    pub fn reject_ime_conflict(&mut self, cx: &mut Context<Self>) {
        if !self.ime.has_active_ime_composition() {
            return;
        }
        if let Some(original) = self.ime.reject_stale() {
            self.selected_range = clamp_ime_range(self.text.as_ref(), original.range);
            self.selection_reversed = original.reversed && !self.selected_range.is_empty();
        }
        cx.notify();
    }

    /// Registers a host action callback that is always dispatched asynchronously via `window.defer`.
    ///
    /// Deferring host callbacks prevents GPUI `Entity` re-entrancy panics when the host updates this line.
    pub fn set_host_action_handler(
        &mut self,
        handler: impl Fn(SourceLineHostAction, &mut Window, &mut App) + 'static,
    ) {
        self.host_action_handler = Some(Arc::new(handler));
    }

    /// Returns the cumulative number of layout cache hits recorded during `request_layout`.
    #[must_use]
    pub fn layout_cache_hits(&self) -> u64 {
        self.layout_cache_hits
    }

    /// Returns the cumulative number of layout cache misses (full `shape_text` calls).
    #[must_use]
    pub fn layout_cache_misses(&self) -> u64 {
        self.layout_cache_misses
    }

    /// Returns the number of `WrappedLine::with_decoration_runs` recolor computations performed.
    #[must_use]
    pub fn decoration_recolor_count(&self) -> u64 {
        self.decoration_cache.recolor_count()
    }

    /// Returns the last painted selection quad count (0 when suppressed by an active find match).
    #[must_use]
    pub fn last_painted_selection_quads(&self) -> usize {
        self.last_painted_selection_quads
    }

    /// Returns the last painted search-highlight quad count.
    #[must_use]
    pub fn last_painted_find_quads(&self) -> usize {
        self.last_painted_find_quads
    }

    /// Returns the last painted text bounds in window coordinates.
    #[must_use]
    pub fn last_bounds(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    /// Returns the current horizontal pan offset in pixels for unwrapped long lines.
    #[must_use]
    pub fn horizontal_offset(&self) -> Pixels {
        self.horizontal_offset
    }

    pub(super) fn effective_focus_handle(&self) -> &FocusHandle {
        self.host_input_focus_handle
            .as_ref()
            .unwrap_or(&self.focus_handle)
    }

    pub(super) fn is_input_focused(&self, window: &gpui::Window) -> bool {
        self.effective_focus_handle().is_focused(window)
    }

    pub(super) fn visible_shared_text(&self) -> SharedString {
        if !self.ime.has_active_ime_composition() {
            return self.text.clone();
        }
        self.ime
            .visible_text(self.text.as_ref())
            .into_owned()
            .into()
    }

    pub(super) fn active_visible_selection(&self) -> (Range<usize>, bool) {
        if let Some(ime_sel) = self.ime.render_selection() {
            return ime_sel;
        }
        if let Some(projected) = self.projected_selection.as_ref().filter(|r| !r.is_empty()) {
            return (projected.clone(), self.projected_selection_reversed);
        }
        (self.selected_range.clone(), self.selection_reversed)
    }
}
