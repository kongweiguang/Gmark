// @author kongweiguang

//! Stages native IME preedit on the owning input surface until the platform
//! reports a final result or cancellation.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;

use gmark_document::Revision;
use gmark_math_edit::MathSlot;
use gpui::{CompositionEnd, Context, EntityId, Window, WindowId};

use super::Block;
use crate::blocks::state::BlockEvent;

thread_local! {
    /// `(window, entity, slot)`: slot 0 = base/math handles, slot 1 = lazy code language handle.
    static BLOCK_IME_BLUR_REGISTERED: RefCell<HashSet<(WindowId, EntityId, u8)>> =
        RefCell::new(HashSet::new());
}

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
        let rejecting = self.ime_reject_until_end
            && self.ime_reject_since.is_some_and(|since| {
                since.elapsed() < super::composition_apply::IME_REJECT_TIMEOUT
            });
        self.ime_awaiting_end
            || self.ime_composition.is_some()
            || rejecting
            || self.marked_range.is_some()
            || self
                .code_state()
                .is_some_and(|c| c.language_marked_range.is_some())
            || self
                .math_state()
                .is_some_and(|m| m.marked_range.is_some() || m.source_marked_range.is_some())
    }

    /// Register a blur convergence for all editable focus handles within a block, to avoid leaving the block or the OS with uncompleted native IME combinations after exiting.
    pub(super) fn ensure_ime_blur_subscriptions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let window_id = window.window_handle().window_id();
        let entity_id = cx.entity().entity_id();
        let mut handles = Vec::new();
        let mut base_registered = false;
        BLOCK_IME_BLUR_REGISTERED.with(|set| {
            let mut set = set.borrow_mut();
            if set.insert((window_id, entity_id, 0)) {
                base_registered = true;
                handles.push(self.focus_handle.clone());
                handles.push(self.ensure_math_source_focus_handle(cx));
                handles.push(self.ensure_math_structure_focus_handle(cx));
            }
            if let Some(code_lang_handle) = self
                .code_state()
                .and_then(|c| c.language_focus_handle.as_ref())
                && set.insert((window_id, entity_id, 1))
            {
                handles.push(code_lang_handle.clone());
            }
        });
        if handles.is_empty() {
            return;
        }
        for handle in handles {
            cx.on_blur(&handle, window, |this, window, cx| {
                if this.has_ime_composition() || this.ime_reject_until_end {
                    let finish_ok = window.finish_ime_composition().is_ok();
                    if this.ime_reject_until_end || !finish_ok {
                        this.clear_stale_ime_lock(cx);
                    }
                }
            })
            .detach();
        }
        if base_registered {
            cx.on_release(move |_, _| {
                BLOCK_IME_BLUR_REGISTERED.with(|set| {
                    set.borrow_mut().retain(|(_, id, _)| *id != entity_id);
                });
            })
            .detach();
        }
    }

    /// Captures the owner and replacement baseline at native START, including result-only IMEs.
    pub(super) fn begin_ime_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_ime_blur_subscriptions(window, cx);
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end && self.ime_composition.is_none() {
            // A brand-new native composition_started while no staging is active
            // means the OS already ended/dropped the previous session without
            // firing composition_ended; self-heal instead of locking the block.
            self.reset_ime_lock_fields();
        }
        if self.ime_reject_until_end || self.is_read_only() {
            return;
        }
        let Some(owner) = self.focused_ime_owner(window) else {
            return;
        };
        if let Some(active) = self.ime_composition.as_ref() {
            if active.owner == owner && self.ime_baseline_matches(active) {
                self.ime_explicit_session = true;
                self.ime_awaiting_end = true;
                return;
            }
            self.ime_explicit_session = true;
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
        self.ime_explicit_session = true;
        self.ime_awaiting_end = true;
        cx.emit(BlockEvent::ImeCompositionStarted);
        cx.notify();
    }

    /// Save the unconfirmed IME pre-edits in a virtual view without writing them into the main text or contaminating the undo stack:
    /// - Explicit session (Windows IMM / `composition_started`) waits for the final state of `composition_ended`;
    /// - Implicit sessions (macOS `NSTextInputClient`) immediately roll back and restore the selection when the pre-editing is completed.
    pub(super) fn stage_ime_preedit(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_ime_blur_subscriptions(window, cx);
        self.heal_expired_ime_reject();
        if self.ime_reject_until_end || self.is_read_only() {
            return true;
        }
        let Some(owner) = self.current_ime_owner(window) else {
            return false;
        };
        let paint_started = crate::perf_bridge::start_input_to_gpui_paint();
        let preedit = Self::sanitize_ime_text(&owner, new_text);
        if !self.ime_explicit_session && !cfg!(target_os = "windows") && preedit.is_empty() {
            if self.ime_composition.is_some() {
                self.end_ime_composition(CompositionEnd::Cancelled, cx);
            }
            return true;
        }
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
            if cfg!(target_os = "windows") {
                self.ime_explicit_session = true;
            }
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
        if !self.ime_explicit_session && !cfg!(target_os = "windows") {
            self.end_ime_composition(CompositionEnd::Committed, cx);
            return true;
        }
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
        self.ime_reject_since = None;
        self.ime_awaiting_end = false;
        self.ime_explicit_session = false;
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

    /// Keeps a rejected native finish request retryable without committing its current preedit;
    /// if the block was already rejecting a stale session, release the lock so input recovers.
    pub(super) fn ime_composition_finish_failed(&mut self, cx: &mut Context<Self>) {
        if self.ime_reject_until_end {
            self.reset_ime_lock_fields();
            cx.notify();
            return;
        }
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
