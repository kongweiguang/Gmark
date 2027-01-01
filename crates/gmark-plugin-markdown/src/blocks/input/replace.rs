// @author kongweiguang

//! `[Block]` Native input replacement, pre-editing markers, combination termination, and caret-based geometric queries are implemented.

use std::ops::Range;

use gpui::{Bounds, CompositionEnd, Context, Pixels, Point, Window};

use super::*;

impl Block {
    /// For regular Source text, first check the actual focus of the Host; the results of the already saved IME are still handled by the original combination owner.
    pub(super) fn handle_replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end {
            return;
        }
        if self.ime_composition.is_some() && self.commit_ime_result(new_text, cx) {
            return;
        }
        if self.is_read_only() {
            return;
        }
        let paint_started = crate::perf_bridge::start_input_to_gpui_paint();
        if self.is_math_source_focused(_window) {
            let text = self.math_source_text();
            let visible_range = range_utf16
                .as_ref()
                .map(|range| self.math_source_range_from_utf16(&text, range))
                .or_else(|| self.math_state_mut().source_marked_range.clone())
                .unwrap_or_else(|| self.math_source_selection().0);
            let was_marked = self.math_state_mut().source_marked_range.is_some();
            let changed = self.replace_math_source_text_in_range(
                visible_range,
                new_text,
                None,
                false,
                if was_marked {
                    UndoCaptureKind::ImeCompositionCommit
                } else {
                    UndoCaptureKind::CoalescibleText
                },
                cx,
            );
            if changed || was_marked {
                self.math_state_mut().source_marked_range = None;
            }
            if changed {
                self.finish_input_to_gpui_paint(
                    paint_started,
                    crate::perf_bridge::InputPaintKind::Typing,
                    crate::perf_bridge::InputPaintSurface::MathSource,
                    cx,
                );
            }
            return;
        }

        if self.is_math_structure_focused(_window) && self.math_state_mut().edit_session.is_some() {
            let Some((slot, text)) = self.math_input_context() else {
                return;
            };
            let visible_range = range_utf16
                .as_ref()
                .map(|range| Self::utf16_range_to_utf8_in(&text, range))
                .or_else(|| self.math_state_mut().marked_range.clone())
                .or_else(|| {
                    self.math_state_mut()
                        .edit_session
                        .as_ref()
                        .map(|session| Self::math_selection_range(session, &slot, text.len()).0)
                })
                .unwrap_or(0..0);
            let visible_range = Self::math_clamped_range(&text, visible_range);
            let was_marked = self.math_state_mut().marked_range.is_some();
            let _ = self.set_math_selection(slot, visible_range);
            let sanitized = Self::math_input_text(new_text);
            let changed = self.execute_math_command_live(
                MathEditCommand::InsertText(sanitized),
                if was_marked {
                    UndoCaptureKind::ImeCompositionCommit
                } else {
                    UndoCaptureKind::CoalescibleText
                },
                cx,
            );
            if !changed && was_marked {
                // `execute_math_command_live` only captures after a changed
                // command.  A provider may still send an identical final
                // commit; emit the sealing category so the open composition
                // is not left coalescing with subsequent typing.
                self.prepare_undo_capture(UndoCaptureKind::ImeCompositionCommit, cx);
            }
            // A commit seals the composition even when the provider sends an
            // empty final update.  The live command owns document publication;
            // this field only tracks GPUI's marked-text slice.
            if changed || was_marked {
                self.math_state_mut().marked_range = None;
            }
            return;
        }

        let committing_composition = self.marked_range.is_some();
        if self.is_code_language_focused(_window) {
            let undo_kind = if self.code_state_mut().language_marked_range.is_some() {
                UndoCaptureKind::ImeCompositionCommit
            } else {
                UndoCaptureKind::CoalescibleText
            };
            let visible_range = range_utf16
                .as_ref()
                .map(|range| self.code_language_range_from_utf16(range))
                .or(self.code_state_mut().language_marked_range.clone())
                .unwrap_or(self.code_state_mut().language_selected_range.clone());
            let original_text = self.code_language_text().to_owned();
            let original_selection = self.code_state_mut().language_selected_range.clone();
            self.prepare_undo_capture(undo_kind, cx);
            self.replace_code_language_text_in_range(visible_range, new_text, None, false, cx);
            if self.code_language_text() != original_text
                || self.code_state_mut().language_selected_range != original_selection
            {
                self.finish_input_to_gpui_paint(
                    paint_started,
                    crate::perf_bridge::InputPaintKind::Typing,
                    crate::perf_bridge::InputPaintSurface::CodeLanguage,
                    cx,
                );
            }
            return;
        }

        if self.editor_selection_range.is_some() {
            cx.emit(BlockEvent::RequestReplaceCrossBlockSelection {
                text: new_text.to_string(),
                selected_range_relative: None,
                mark_inserted_text: false,
                undo_kind: if committing_composition {
                    UndoCaptureKind::ImeCompositionCommit
                } else {
                    UndoCaptureKind::CoalescibleText
                },
            });
            return;
        }

        let visible_range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let should_trace_input = !new_text.is_empty() || !visible_range.is_empty();
        if self.try_apply_auto_pair_input(visible_range.clone(), new_text, cx) {
            if should_trace_input {
                self.finish_input_to_gpui_paint(
                    paint_started,
                    crate::perf_bridge::InputPaintKind::Typing,
                    crate::perf_bridge::InputPaintSurface::BlockText,
                    cx,
                );
            }
            return;
        }
        self.prepare_undo_capture(
            if committing_composition {
                UndoCaptureKind::ImeCompositionCommit
            } else {
                UndoCaptureKind::CoalescibleText
            },
            cx,
        );
        self.replace_text_in_visible_range(visible_range, new_text, None, false, cx);
        if should_trace_input {
            self.finish_input_to_gpui_paint(
                paint_started,
                crate::perf_bridge::InputPaintKind::Typing,
                crate::perf_bridge::InputPaintSurface::BlockText,
                cx,
            );
        }
    }

    /// The new combination only starts from the host that is still in focus. The combinations that have already begun will continue to be received by the original owner for the candidate final state.
    pub(super) fn handle_replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end {
            return;
        }
        self.stage_ime_preedit(range_utf16, new_text, new_selected_range_utf16, window, cx);
    }

    /// Delivers the terminal result first, then replays queued unmanaged commands after Changed listeners run.
    pub(super) fn handle_composition_ended(
        &mut self,
        end: CompositionEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_ime_composition(end, cx);
        let focused = self.focus_handle.is_focused(window);
        self.sync_inline_projection_for_focus(focused);
        let block = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = block.update(cx, |block, cx| {
                block.replay_unmanaged_input_commands(window, cx);
            });
        });
    }

    /// Preserves the active preedit after IMM rejects a deferred completion request.
    pub(super) fn handle_composition_finish_failed(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_composition_finish_failed(cx);
    }

    /// Resolves candidate geometry from the text surface that owns the native composition.
    pub(super) fn handle_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end {
            return None;
        }
        let owner = self
            .ime_composition_owner()
            .or_else(|| self.focused_ime_owner(_window));
        let block_text_owner = matches!(
            owner.as_ref(),
            None | Some(BlockImeCompositionOwner::BlockText)
        );
        if let Some(owner) = owner {
            match owner {
                BlockImeCompositionOwner::MathSource => {
                    return self.math_source_bounds_for_range(&range_utf16, bounds);
                }
                BlockImeCompositionOwner::MathSlot(_) => {
                    return self.math_bounds_for_range(&range_utf16, bounds);
                }
                BlockImeCompositionOwner::CodeLanguage => {
                    let text = self.ime_visible_text(&BlockImeCompositionOwner::CodeLanguage)?;
                    let code = self.code_state()?;
                    let line = code.language_last_layout.as_ref()?;
                    let effective_bounds = code.language_last_bounds.unwrap_or(bounds);
                    let range = Self::utf16_range_to_utf8_in(&text, &range_utf16);
                    let start_x = effective_bounds.left() + line.x_for_index(range.start);
                    let end_x = effective_bounds.left() + line.x_for_index(range.end);
                    return Some(Bounds::from_corners(
                        point(start_x, effective_bounds.top()),
                        point(end_x.max(start_x + px(1.0)), effective_bounds.bottom()),
                    ));
                }
                BlockImeCompositionOwner::BlockText => {}
            }
        }

        if self.is_code_language_focused(_window) {
            let range = self.code_language_range_from_utf16(&range_utf16);
            let code = self.code_state()?;
            let line = code.language_last_layout.as_ref()?;
            let effective_bounds = code.language_last_bounds.unwrap_or(bounds);
            let start_x = effective_bounds.left() + line.x_for_index(range.start);
            let end_x = effective_bounds.left() + line.x_for_index(range.end);
            return Some(Bounds::from_corners(
                point(start_x, effective_bounds.top()),
                point(end_x.max(start_x + px(1.0)), effective_bounds.bottom()),
            ));
        }

        if block_text_owner && let Some(geometry) = self.input_slice_geometry.as_ref() {
            let full_text = self
                .ime_visible_text(&BlockImeCompositionOwner::BlockText)
                .unwrap_or_else(|| self.display_text().to_owned());
            let global_range = Self::utf16_range_to_utf8_in(&full_text, &range_utf16);
            let slice_start = geometry.byte_start;
            let slice_end = slice_start.saturating_add(geometry.text.len());
            let local_start = global_range
                .start
                .clamp(slice_start, slice_end)
                .saturating_sub(slice_start);
            let local_end = global_range
                .end
                .clamp(slice_start, slice_end)
                .saturating_sub(slice_start);
            let local_range = local_start.min(local_end)..local_start.max(local_end);
            return element::range_bounds(
                &geometry.lines,
                geometry.text_bounds,
                geometry.line_height,
                geometry.text.as_ref(),
                local_range,
                geometry.align,
            );
        }

        let lines = self.last_layout.as_ref()?;
        let effective_bounds = self.last_bounds.unwrap_or(bounds);
        let line_height = self.last_line_height;
        let text = self
            .ime_visible_text(&BlockImeCompositionOwner::BlockText)
            .unwrap_or_else(|| self.display_text().to_owned());
        let range = Self::utf16_range_to_utf8_in(&text, &range_utf16);
        element::range_bounds(
            lines,
            effective_bounds,
            line_height,
            &text,
            range,
            self.text_align(),
        )
    }

    /// Maps pointer hit tests against candidate text to UTF-16 coordinates in the pinned surface.
    pub(super) fn handle_character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end {
            return None;
        }
        let owner = self
            .ime_composition_owner()
            .or_else(|| self.focused_ime_owner(_window));
        let block_text_owner = matches!(
            owner.as_ref(),
            None | Some(BlockImeCompositionOwner::BlockText)
        );
        match owner {
            Some(BlockImeCompositionOwner::MathSource) => {
                let text = self.ime_visible_text(&BlockImeCompositionOwner::MathSource)?;
                let bounds = self.math_state_mut().source_last_bounds?;
                let line = self.math_state_mut().source_last_layout.as_ref()?;
                let index = line
                    .closest_index_for_x(pt.x - bounds.left())
                    .min(text.len());
                return Some(Self::utf8_to_utf16_in(&text, index));
            }
            Some(BlockImeCompositionOwner::CodeLanguage) => {
                let text = self.ime_visible_text(&BlockImeCompositionOwner::CodeLanguage)?;
                let bounds = self.code_state_mut().language_last_bounds?;
                let line = self.code_state_mut().language_last_layout.as_ref()?;
                let index = if pt.x <= bounds.left() {
                    0
                } else if pt.x >= bounds.right() {
                    text.len()
                } else {
                    line.closest_index_for_x(pt.x - bounds.left())
                        .min(text.len())
                };
                return Some(Self::utf8_to_utf16_in(&text, index));
            }
            Some(BlockImeCompositionOwner::MathSlot(slot)) => {
                let text = self.ime_visible_text(&BlockImeCompositionOwner::MathSlot(slot))?;
                let bounds = self.last_bounds?;
                let lines = self.last_layout.as_ref()?;
                let ranges = element::hard_line_ranges(&text);
                let relative = Point {
                    x: pt.x - bounds.left(),
                    y: pt.y - bounds.top(),
                };
                let (line_idx, y_in_line) =
                    element::wrapped_line_for_y(lines, self.last_line_height, relative.y)?;
                let layout = &lines[line_idx];
                let origin_x = element::aligned_line_left(layout, bounds, self.text_align());
                let offset = match layout.closest_index_for_position(
                    point(pt.x - origin_x, y_in_line),
                    self.last_line_height,
                ) {
                    Ok(index) | Err(index) => index,
                };
                return Some(Self::utf8_to_utf16_in(
                    &text,
                    ranges[line_idx].start + offset,
                ));
            }
            Some(BlockImeCompositionOwner::BlockText) | None => {}
        }

        if block_text_owner && let Some(geometry) = self.input_slice_geometry.as_ref() {
            let full_text = self
                .ime_visible_text(&BlockImeCompositionOwner::BlockText)
                .unwrap_or_else(|| self.display_text().to_owned());
            let text = geometry.text.as_ref();
            let relative = Point {
                x: pt.x - geometry.text_bounds.left(),
                y: pt.y - geometry.text_bounds.top(),
            };
            let (line_idx, y_in_line) =
                element::wrapped_line_for_y(&geometry.lines, geometry.line_height, relative.y)?;
            let layout = geometry.lines.get(line_idx)?;
            let ranges = element::hard_line_ranges(text);
            let origin_x = element::aligned_line_left(layout, geometry.text_bounds, geometry.align);
            let offset_in_line = match layout
                .closest_index_for_position(point(pt.x - origin_x, y_in_line), geometry.line_height)
            {
                Ok(index) | Err(index) => index,
            };
            let global_index = geometry
                .byte_start
                .saturating_add(ranges.get(line_idx)?.start)
                .saturating_add(offset_in_line)
                .min(full_text.len());
            return Some(Self::utf8_to_utf16_in(&full_text, global_index));
        }

        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let text = self
            .ime_visible_text(&BlockImeCompositionOwner::BlockText)
            .unwrap_or_else(|| self.display_text().to_owned());
        let ranges = element::hard_line_ranges(&text);
        let relative = Point {
            x: pt.x - bounds.left(),
            y: pt.y - bounds.top(),
        };
        let (line_idx, y_in_line) =
            element::wrapped_line_for_y(lines, self.last_line_height, relative.y)?;
        let layout = &lines[line_idx];
        let origin_x = element::aligned_line_left(layout, bounds, self.text_align());
        let utf8_offset_in_line = match layout
            .closest_index_for_position(point(pt.x - origin_x, y_in_line), self.last_line_height)
        {
            Ok(idx) | Err(idx) => idx,
        };
        let utf8_index = ranges[line_idx].start + utf8_offset_in_line;
        Some(Self::utf8_to_utf16_in(&text, utf8_index))
    }
}
