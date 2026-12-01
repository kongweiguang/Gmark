// @author kongweiguang

//! Stages native IME preedit on the owning input surface until the platform
//! reports a final result or cancellation.

use std::ops::Range;

use gmark_document::Revision;
use gmark_math_edit::MathSlot;
use gpui::{CompositionEnd, Context, Window};

use super::Block;
use crate::blocks::state::BlockEvent;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlockImeCompositionOwner {
    BlockText,
    CodeLanguage,
    MathSource,
    MathSlot(MathSlot),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockImeOriginalSelection {
    pub range: Range<usize>,
    pub reversed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockImeComposition {
    pub owner: BlockImeCompositionOwner,
    pub replacement_range: Range<usize>,
    pub baseline_fragment: String,
    pub committed_prefix: String,
    pub preedit: String,
    pub has_preedit_update: bool,
    pub has_confirmed_result: bool,
    pub selection_in_preedit: Range<usize>,
    pub original_selection: BlockImeOriginalSelection,
    pub base_revision: Revision,
    pub replace_cross_block: bool,
    pub result_committed: bool,
    /// Distinguishes successive candidate redraws that share one source selection snapshot.
    pub paint_generation: Option<u64>,
}

impl Block {
    /// Returns the original input target while a native composition is active.
    pub fn ime_composition_owner(&self) -> Option<BlockImeCompositionOwner> {
        self.ime_composition
            .as_ref()
            .map(|composition| composition.owner.clone())
    }

    /// Lets document hosts defer writes and navigation until staged preedit ends.
    pub fn has_ime_composition(&self) -> bool {
        self.ime_awaiting_end || self.ime_composition.is_some() || self.ime_reject_until_end
    }

    /// Drops staged Source preedit on a shared-range conflict while rejecting native results until their terminal event.
    pub fn reject_source_ime_conflict(&mut self, cx: &mut Context<Self>) {
        if !self.has_ime_composition() {
            return;
        }
        self.reject_stale_ime_composition();
        cx.notify();
    }

    /// Transfers only an uncommitted preedit to shared rebase; terminal-pending commits stay pinned.
    pub fn take_ime_composition(&mut self) -> Option<BlockImeComposition> {
        if self
            .ime_composition
            .as_ref()
            .is_some_and(|composition| composition.result_committed)
        {
            return None;
        }
        self.ime_composition.take()
    }

    /// Restores a rebased session only when its original text still matches.
    pub fn restore_ime_composition(
        &mut self,
        mut composition: BlockImeComposition,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(
            &composition.owner,
            BlockImeCompositionOwner::MathSource | BlockImeCompositionOwner::MathSlot(_)
        ) && composition.base_revision != self.document_revision
        {
            return false;
        }
        if !self.ime_baseline_matches(&composition) {
            return false;
        }
        composition.base_revision = self.document_revision;
        self.ime_reject_until_end = false;
        self.ime_awaiting_end = true;
        self.ime_composition = Some(composition);
        cx.notify();
        true
    }

    /// Captures the owner and replacement baseline at native START, including result-only IMEs.
    pub(super) fn begin_ime_composition(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.ime_reject_until_end || self.is_read_only() {
            return;
        }
        let Some(owner) = self.focused_ime_owner(window) else {
            return;
        };
        if let Some(active) = self.ime_composition.as_ref() {
            if active.owner == owner && self.ime_baseline_matches(active) {
                self.ime_awaiting_end = true;
                return;
            }
            self.reject_stale_ime_composition();
            cx.notify();
            return;
        }
        let Some(base_text) = self.ime_base_text_view(&owner) else {
            return;
        };
        let selection = self
            .ime_selection_snapshot_with_text_len(&owner, base_text.len())
            .unwrap_or(BlockImeOriginalSelection {
                range: 0..0,
                reversed: false,
            });
        let Some(composition) = Self::new_ime_composition(
            self,
            owner,
            base_text.as_ref(),
            selection.clone(),
            selection.range,
        ) else {
            return;
        };
        self.ime_composition = Some(composition);
        self.ime_awaiting_end = true;
        cx.emit(BlockEvent::ImeCompositionStarted);
        cx.notify();
    }

    /// Replaces the current virtual composition range without mutating the document model.
    pub(super) fn stage_ime_preedit(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        selected_range_utf16: Option<Range<usize>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime_reject_until_end || self.is_read_only() {
            return true;
        }
        let Some(owner) = self.current_ime_owner(window) else {
            return false;
        };
        let paint_started = crate::perf_bridge::start_input_to_gpui_paint();
        let preedit = Self::sanitize_ime_text(&owner, new_text);
        let selection_in_preedit = selected_range_utf16
            .as_ref()
            .map(|range| Self::utf16_range_to_utf8_in(&preedit, range))
            .unwrap_or_else(|| preedit.len()..preedit.len());
        if let Some(active) = self.ime_composition.as_ref() {
            let stale_revision = matches!(
                &active.owner,
                BlockImeCompositionOwner::MathSource | BlockImeCompositionOwner::MathSlot(_)
            ) && active.base_revision != self.document_revision;
            if active.owner != owner || stale_revision || !self.ime_baseline_matches(active) {
                self.reject_stale_ime_composition();
                return true;
            }
        } else {
            let Some(base_text) = self.ime_base_text_view(&owner) else {
                return true;
            };
            let selection = self
                .ime_selection_snapshot_with_text_len(&owner, base_text.len())
                .unwrap_or(BlockImeOriginalSelection {
                    range: 0..0,
                    reversed: false,
                });
            let replacement_range = range_utf16
                .as_ref()
                .map(|range| Self::utf16_range_to_utf8_in(base_text.as_ref(), range))
                .unwrap_or_else(|| selection.range.clone());
            let Some(composition) = Self::new_ime_composition(
                self,
                owner.clone(),
                base_text.as_ref(),
                selection,
                replacement_range,
            ) else {
                return true;
            };
            self.ime_composition = Some(composition);
            cx.emit(BlockEvent::ImeCompositionStarted);
        }

        let Some(composition) = self.ime_composition.as_mut() else {
            return true;
        };
        composition.preedit = preedit;
        composition.has_preedit_update = true;
        composition.selection_in_preedit =
            Self::clamp_ime_range_preserving_direction(&composition.preedit, selection_in_preedit);
        composition.result_committed = false;
        composition.paint_generation = crate::perf_bridge::next_input_paint_generation();

        self.ime_awaiting_end = true;
        let paint_surface = super::input_paint_surface_for_ime_owner(&owner);
        if let Some(surface) = paint_surface {
            self.finish_input_to_gpui_paint(
                paint_started,
                crate::perf_bridge::InputPaintKind::ImePreedit,
                surface,
                cx,
            );
        }
        cx.notify();
        true
    }

    /// Commits only the platform's final result and never substitutes staged phonetic preedit.
    pub(super) fn commit_ime_result(&mut self, result_text: &str, cx: &mut Context<Self>) -> bool {
        let Some(mut composition) = self.ime_composition.clone() else {
            return false;
        };
        if self.ime_reject_until_end || composition.result_committed {
            return true;
        }
        if !self.ime_baseline_matches(&composition) {
            self.reject_stale_ime_composition();
            return true;
        }
        if matches!(
            &composition.owner,
            BlockImeCompositionOwner::MathSource | BlockImeCompositionOwner::MathSlot(_)
        ) && composition.base_revision != self.document_revision
        {
            self.reject_stale_ime_composition();
            return true;
        }

        let paint_started = crate::perf_bridge::start_input_to_gpui_paint();
        composition
            .committed_prefix
            .push_str(&Self::sanitize_ime_text(&composition.owner, result_text));
        composition.has_confirmed_result = true;
        composition.preedit.clear();
        composition.selection_in_preedit = 0..0;
        composition.paint_generation = crate::perf_bridge::next_input_paint_generation();
        let paint_surface = super::input_paint_surface_for_ime_owner(&composition.owner);
        self.ime_composition = Some(composition);
        if let Some(surface) = paint_surface {
            self.finish_input_to_gpui_paint(
                paint_started,
                crate::perf_bridge::InputPaintKind::ImeCommit,
                surface,
                cx,
            );
        }
        cx.notify();
        true
    }

    /// Resolves queued offsets before publication, including a confirmed prefix whose remainder was cancelled.
    /// Native cancellation discards only pending preedit; it does not undo results already confirmed by the IME.
    pub(super) fn end_ime_composition(&mut self, end: CompositionEnd, cx: &mut Context<Self>) {
        let paint_started = crate::perf_bridge::start_input_to_gpui_paint();
        self.ime_interaction_rebase = None;
        let composition = self.ime_composition.take();
        if let Some(composition) = composition.as_ref()
            && let Some(surface) = super::input_paint_surface_for_ime_owner(&composition.owner)
        {
            crate::perf_bridge::invalidate_ime_input_to_gpui_paint(
                cx.entity().entity_id(),
                surface,
            );
        }
        let mut committed_surface = None;
        let mut committed = end == CompositionEnd::Committed && !self.ime_reject_until_end;
        if let Some(mut composition) = composition {
            if composition.has_confirmed_result && !composition.committed_prefix.is_empty() {
                if !self.ime_reject_until_end && self.ime_baseline_matches(&composition) {
                    let should_trace_commit = !composition.replace_cross_block
                        && composition.committed_prefix != composition.baseline_fragment
                        && !self.is_read_only();
                    let paint_surface =
                        super::input_paint_surface_for_ime_owner(&composition.owner);
                    composition.result_committed = true;
                    self.ime_composition = Some(composition.clone());
                    self.record_ime_interaction_rebase(&composition, true);
                    self.publish_ime_result(&composition, cx);
                    self.ime_composition = None;
                    if should_trace_commit {
                        committed_surface = paint_surface;
                    }
                } else {
                    self.reject_stale_ime_composition();
                    committed = false;
                }
            } else {
                self.restore_ime_selection(&composition);
                committed = false;
            }
        }
        self.clear_ime_marked_ranges();
        self.ime_reject_until_end = false;
        self.ime_awaiting_end = false;
        if let Some(surface) = committed_surface {
            self.finish_input_to_gpui_paint(
                paint_started,
                crate::perf_bridge::InputPaintKind::ImeCommit,
                surface,
                cx,
            );
        }
        cx.emit(BlockEvent::ImeCompositionEnded { committed });
        cx.notify();
    }

    /// Keeps a rejected native finish request retryable without committing its current preedit.
    pub(super) fn ime_composition_finish_failed(&mut self, cx: &mut Context<Self>) {
        if self.ime_composition.is_some() {
            cx.emit(BlockEvent::ImeCompositionFinishFailed);
        }
    }

    /// Checks the captured fragment before any final write or concurrent restore.
    pub(super) fn ime_baseline_matches(&self, composition: &BlockImeComposition) -> bool {
        self.ime_base_text_view(&composition.owner)
            .and_then(|text| {
                text.get(composition.replacement_range.clone())
                    .map(|fragment| fragment == composition.baseline_fragment.as_str())
            })
            .unwrap_or(false)
    }
}
