// @author kongweiguang

//! GPUI [`EntityInputHandler`] implementation for Block.
//!
//! Bridges between GPUI's UTF-16-based IME subsystem and the block's
//! internal UTF-8 representation.  All range arguments from GPUI arrive
//! as UTF-16 offsets and are converted through `range_from_utf16` before
//! operating on the block's title.

use std::ops::Range;

use gmark_math_edit::{
    MathCursor2D, MathEditCommand, MathEditError, MathSelection, MathSlot, MathVisualProjection,
};
use gpui::*;

use super::Block;
use super::element;
use crate::blocks::state::{BlockEvent, UndoCaptureKind};
use crate::math_edit::MathEditSession;

/// Maps only owners with a dedicated text paint boundary so slot preedit is never attributed to block paint.
fn input_paint_surface_for_ime_owner(
    owner: &BlockImeCompositionOwner,
) -> Option<crate::perf_bridge::InputPaintSurface> {
    match owner {
        BlockImeCompositionOwner::BlockText => {
            Some(crate::perf_bridge::InputPaintSurface::BlockText)
        }
        BlockImeCompositionOwner::CodeLanguage => {
            Some(crate::perf_bridge::InputPaintSurface::CodeLanguage)
        }
        BlockImeCompositionOwner::MathSource => {
            Some(crate::perf_bridge::InputPaintSurface::MathSource)
        }
        BlockImeCompositionOwner::MathSlot(_) => None,
    }
}

pub mod compat;
mod composition;
mod composition_apply;
mod composition_owner;
mod composition_view;
mod replace;

pub use composition::{BlockImeComposition, BlockImeCompositionOwner, BlockImeOriginalSelection};

impl Block {
    /// Captures only the owner, revision, and visible selection needed to reject stale paint traces.
    pub fn input_paint_snapshot(
        &self,
        surface: crate::perf_bridge::InputPaintSurface,
    ) -> crate::perf_bridge::InputPaintSnapshot {
        let (selection, reversed, editor_selection) = match surface {
            crate::perf_bridge::InputPaintSurface::BlockText => (
                &self.selected_range,
                self.selection_reversed,
                self.editor_selection_range.as_ref(),
            ),
            crate::perf_bridge::InputPaintSurface::CodeLanguage => (
                self.code_state()
                    .map_or(&(0..0), |c| &c.language_selected_range),
                self.code_state()
                    .is_some_and(|c| c.language_selection_reversed),
                None,
            ),
            crate::perf_bridge::InputPaintSurface::MathSource => (
                self.math_state()
                    .map_or(&(0..0), |m| &m.source_selected_range),
                self.math_state()
                    .is_some_and(|m| m.source_selection_reversed),
                None,
            ),
        };
        let composition_generation = self
            .ime_composition
            .as_ref()
            .filter(|composition| {
                input_paint_surface_for_ime_owner(&composition.owner) == Some(surface)
            })
            .and_then(|composition| composition.paint_generation);

        crate::perf_bridge::InputPaintSnapshot {
            surface,
            revision: self.document_revision,
            selection_start: selection.start,
            selection_end: selection.end,
            selection_reversed: reversed,
            editor_selection: editor_selection.map(|range| (range.start, range.end)),
            composition_generation,
        }
    }

    /// Starts a drag trace only after its Block selection has reached the rendered state.
    pub fn begin_selection_input_trace(&self, cx: &mut Context<Self>) {
        crate::perf_bridge::begin_input_to_gpui_paint(
            crate::perf_bridge::InputPaintKind::SelectionDrag,
            cx.entity().entity_id(),
            self.input_paint_snapshot(crate::perf_bridge::InputPaintSurface::BlockText),
        );
    }

    /// Completes a timed input with the post-edit selection snapshot for its actual text surface.
    pub fn finish_input_to_gpui_paint(
        &self,
        started: Option<crate::perf_bridge::InputPaintStart>,
        kind: crate::perf_bridge::InputPaintKind,
        surface: crate::perf_bridge::InputPaintSurface,
        cx: &mut Context<Self>,
    ) {
        crate::perf_bridge::finish_input_to_gpui_paint(
            started,
            kind,
            cx.entity().entity_id(),
            self.input_paint_snapshot(surface),
        );
    }

    pub(super) fn math_source_range_from_utf16(
        &self,
        text: &str,
        range_utf16: &Range<usize>,
    ) -> Range<usize> {
        let range = Self::utf16_range_to_utf8_in(text, range_utf16);
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        start.min(end)..start.max(end)
    }

    /// Places the system candidate window against the same overlaid source text shown on screen.
    pub(super) fn math_source_bounds_for_range(
        &self,
        range_utf16: &Range<usize>,
        bounds: Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let text = self
            .ime_visible_text(&BlockImeCompositionOwner::MathSource)
            .unwrap_or_else(|| self.math_source_text());
        let range = Self::utf16_range_to_utf8_in(&text, range_utf16);
        let math = self.math_state()?;
        let line = math.source_last_layout.as_ref()?;
        let layout_bounds = math.source_last_bounds.unwrap_or(bounds);
        let left = layout_bounds.left() + line.x_for_index(range.start);
        let right = layout_bounds.left() + line.x_for_index(range.end);
        Some(Bounds::from_corners(
            point(left, layout_bounds.top()),
            point(right.max(left + px(1.0)), layout_bounds.bottom()),
        ))
    }

    /// Return the slot currently owned by the structured formula editor.
    ///
    /// The semantic editor keeps the cursor and selection in slot-local UTF-8
    /// coordinates.  EntityInputHandler must never fall back to the block's
    /// Markdown-visible projection while this focus target is active: that
    /// projection includes delimiters and can belong to a different inline
    /// fragment entirely.
    pub(super) fn math_input_context(&self) -> Option<(MathSlot, String)> {
        let session = self.math_state()?.edit_session.as_ref()?;
        let slot = session.editor().cursor().slot().clone();
        let text = Self::math_slot_text(session, &slot)?;
        Some((slot, text))
    }

    /// Resolve a slot's source without making the domain model expose its
    /// internal `slot_source` helper.  Probing with `usize::MAX` is safe: the
    /// domain cursor validates the offset and reports the slot length in the
    /// typed error.  This works for regular AST nodes and environment cells.
    pub(super) fn math_slot_text(session: &MathEditSession, slot: &MathSlot) -> Option<String> {
        let document = session.document();
        let len = match MathCursor2D::at(document, slot.clone(), usize::MAX) {
            Ok(cursor) => cursor.offset(),
            Err(MathEditError::InvalidCursorOffset { len, .. }) => len,
            Err(_) => return None,
        };
        let start = MathCursor2D::at(document, slot.clone(), 0).ok()?;
        let end = MathCursor2D::at(document, slot.clone(), len).ok()?;
        MathSelection::new(start, end).selected_text(document)
    }

    pub(super) fn math_selection_range(
        session: &MathEditSession,
        slot: &MathSlot,
        text_len: usize,
    ) -> (Range<usize>, bool) {
        let selection = session.editor().selection();
        if selection.is_structural() {
            return (0..text_len, false);
        }
        if selection.slot().is_some_and(|selected| selected == slot) {
            let range = selection.range().unwrap_or_else(|| {
                session.editor().cursor().offset()..session.editor().cursor().offset()
            });
            let start = range.start.min(text_len);
            let end = range.end.min(text_len);
            let reversed = selection.anchor().offset() > selection.focus().offset();
            return (start.min(end)..start.max(end), reversed);
        }
        let offset = session.editor().cursor().offset().min(text_len);
        (offset..offset, false)
    }

    pub(super) fn math_clamped_range(text: &str, range: Range<usize>) -> Range<usize> {
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        if start <= end { start..end } else { end..end }
    }

    pub(super) fn set_math_selection(&mut self, slot: MathSlot, range: Range<usize>) -> bool {
        let Some(session) = self.math_state_mut().edit_session.as_mut() else {
            return false;
        };
        let document = session.document().clone();
        let Ok(anchor) = MathCursor2D::at(&document, slot.clone(), range.start) else {
            return false;
        };
        let Ok(focus) = MathCursor2D::at(&document, slot, range.end) else {
            return false;
        };
        session
            .editor_mut()
            .set_selection(MathSelection::new(anchor, focus))
            .is_ok()
    }

    pub(super) fn math_input_text(new_text: &str) -> String {
        // A formula slot is single-line.  IMEs and clipboard providers may
        // still send CRLF or raw line breaks; preserving them would make the
        // domain cursor and the visual slot disagree about their source.
        new_text.replace("\r\n", " ").replace(['\r', '\n'], " ")
    }

    /// Maps native formula-slot ranges through the disposable composition preview when present.
    pub(super) fn math_bounds_for_range(
        &self,
        range_utf16: &Range<usize>,
        bounds: Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let (slot, base_text) = self.math_input_context()?;
        let owner = BlockImeCompositionOwner::MathSlot(slot.clone());
        let text = self.ime_visible_text(&owner).unwrap_or(base_text);
        let range =
            Self::math_clamped_range(&text, Self::utf16_range_to_utf8_in(&text, range_utf16));
        let preview = self.math_ime_preview_session();
        let session = preview
            .as_ref()
            .or_else(|| self.math_state().and_then(|m| m.edit_session.as_ref()))?;
        let document = session.document();
        let anchor = MathCursor2D::at(document, slot.clone(), range.start).ok()?;
        let focus = MathCursor2D::at(document, slot, range.end).ok()?;
        let selection = MathSelection::new(anchor, focus);
        let projection = MathVisualProjection::from_document(document);
        let rect = projection
            .selection_rect(&selection)
            .or_else(|| projection.caret_rect(selection.focus()))?;
        let formula = projection.geometry().bounds();
        let formula_width = formula.width().max(f64::EPSILON);
        let formula_height = formula.height().max(f64::EPSILON);
        let scale_x = f64::from(bounds.size.width).max(0.0) / formula_width;
        let scale_y = f64::from(bounds.size.height).max(0.0) / formula_height;
        let left = bounds.left() + px((rect.x * scale_x) as f32);
        let top = bounds.top() + px((rect.y * scale_y) as f32);
        let right = left + px((rect.w * scale_x).max(0.0) as f32);
        let bottom = top + px((rect.h * scale_y).max(1.0) as f32);
        Some(Bounds::from_corners(point(left, top), point(right, bottom)))
    }
}

impl EntityInputHandler for Block {
    /// Pins the selection before platforms that report only a committed result can replace it.
    fn composition_started(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_ime_composition(window, cx);
    }

    /// Exposes the virtual preedit view to the pinned OS target without publishing it.
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end {
            return None;
        }
        if let Some(owner) = self.ime_composition_owner()
            && let Some(text) = self.ime_visible_text(&owner)
        {
            let range = Self::utf16_range_to_utf8_in(&text, &range_utf16);
            actual_range.replace(Self::utf8_range_to_utf16_in(&text, &range));
            return text.get(range).map(ToOwned::to_owned);
        }

        if self.is_math_source_focused(_window) {
            let text = self.math_source_text();
            let range = self.math_source_range_from_utf16(&text, &range_utf16);
            actual_range.replace(Self::utf8_range_to_utf16_in(&text, &range));
            return text.get(range).map(ToOwned::to_owned);
        }

        if self.is_math_structure_focused(_window) && self.math_state_mut().edit_session.is_some() {
            let (_, text) = self.math_input_context()?;
            let range =
                Self::math_clamped_range(&text, Self::utf16_range_to_utf8_in(&text, &range_utf16));
            actual_range.replace(Self::utf8_range_to_utf16_in(&text, &range));
            return text.get(range).map(ToOwned::to_owned);
        }

        if self.is_code_language_focused(_window) {
            let range = self.code_language_range_from_utf16(&range_utf16);
            actual_range.replace(self.code_language_range_to_utf16(&range));
            return Some(self.code_language_text()[range].to_string());
        }

        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.display_text()[range].to_string())
    }

    /// Keeps native selection queries in the same coordinate space as staged preedit text.
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end {
            return None;
        }
        if let Some(owner) = self.ime_composition_owner() {
            return self.ime_selected_text_range(&owner);
        }

        if self.is_math_source_focused(_window) {
            let text = self.math_source_text();
            let (range, reversed) = self.math_source_selection();
            return Some(UTF16Selection {
                range: Self::utf8_range_to_utf16_in(&text, &range),
                reversed,
            });
        }

        if self.is_math_structure_focused(_window) && self.math_state_mut().edit_session.is_some() {
            let (_, text) = self.math_input_context()?;
            let session = self.math_state()?.edit_session.as_ref()?;
            let (range, reversed) = Self::math_selection_range(
                session,
                &session.editor().cursor().slot().clone(),
                text.len(),
            );
            return Some(UTF16Selection {
                range: Self::utf8_range_to_utf16_in(&text, &range),
                reversed,
            });
        }

        if self.is_code_language_focused(_window) {
            let (selected_range, reversed) = self.code_state().map_or((0..0, false), |c| {
                (
                    c.language_selected_range.clone(),
                    c.language_selection_reversed,
                )
            });
            return Some(UTF16Selection {
                range: self.code_language_range_to_utf16(&selected_range),
                reversed,
            });
        }

        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    /// Reports the virtual marked range while preserving the distinction from terminal state.
    fn marked_text_range(
        &self,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        if self.is_ime_reject_active() {
            return None;
        }
        if let Some(owner) = self.ime_composition_owner() {
            return self.ime_marked_text_range(&owner);
        }

        if self.is_math_source_focused(window) {
            let text = self.math_source_text();
            return self
                .math_state()
                .and_then(|m| m.source_marked_range.as_ref())
                .map(|range| {
                    let start = range.start.min(text.len());
                    let end = range.end.min(text.len());
                    Self::utf8_range_to_utf16_in(&text, &(start.min(end)..start.max(end)))
                });
        }

        if self.is_math_structure_focused(window)
            && self.math_state().is_some_and(|m| m.edit_session.is_some())
        {
            let (_, text) = self.math_input_context()?;
            return self
                .math_state()
                .and_then(|m| m.marked_range.as_ref())
                .map(|range| {
                    let range = Self::math_clamped_range(&text, range.clone());
                    Self::utf8_range_to_utf16_in(&text, &range)
                });
        }

        if self.is_code_language_focused(window) {
            return self
                .code_state()
                .and_then(|c| c.language_marked_range.as_ref())
                .map(|range| self.code_language_range_to_utf16(range));
        }

        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    /// Treats unmark as a visual hint for explicit sessions, and cancels implicit macOS marked-text sessions cleanly.
    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime_reject_until_end {
            // An explicit unmark_text with no staged composition indicates the OS
            // ended or switched the IME session; heal the lock immediately.
            if self.ime_composition.is_none() || self.heal_expired_ime_reject() {
                self.reset_ime_lock_fields();
                cx.notify();
            }
            return;
        }
        if self.ime_composition.is_some() {
            if !self.ime_explicit_session && !cfg!(target_os = "windows") {
                self.end_ime_composition(CompositionEnd::Cancelled, cx);
            }
            return;
        }

        if self.is_math_source_focused(window) {
            self.math_state_mut().source_marked_range = None;
            return;
        }

        if self.is_math_structure_focused(window) {
            self.math_state_mut().marked_range = None;
            if self.math_state_mut().edit_session.is_some() {
                return;
            }
        }

        if self.is_code_language_focused(window) {
            self.code_state_mut().language_marked_range = None;
            return;
        }

        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_replace_text_in_range(range_utf16, new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_replace_and_mark_text_in_range(
            range_utf16,
            new_text,
            new_selected_range_utf16,
            window,
            cx,
        );
    }

    fn composition_ended(
        &mut self,
        end: CompositionEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_composition_ended(end, window, cx);
    }

    fn composition_finish_failed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_composition_finish_failed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.handle_bounds_for_range(range_utf16, bounds, window, cx)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.handle_character_index_for_point(point, window, cx)
    }
}
