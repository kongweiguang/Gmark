// @author kongweiguang

//! Block-level IME combines range restriction, selection restoration, and confirmed result publishing (reusing the gmark_ui::text::ime encoding/decoding and restriction mechanisms).

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::Context;

use super::{Block, BlockImeComposition, BlockImeCompositionOwner, BlockImeOriginalSelection};
use crate::blocks::state::{BlockEvent, UndoCaptureKind};
use gmark_math_edit::MathEditCommand;

/// In Windows IMM, when the input method is switched off or the session is terminated,
/// `composition_ended` may not be sent. If the lock is refused for too long, the system will
/// automatically recover to prevent permanent refusal of subsequent keyboard and IME inputs.
pub(super) const IME_REJECT_TIMEOUT: Duration = Duration::from_secs(2);

impl Block {
    pub(super) fn sanitize_ime_text(owner: &BlockImeCompositionOwner, text: &str) -> String {
        if matches!(
            owner,
            BlockImeCompositionOwner::CodeLanguage
                | BlockImeCompositionOwner::MathSource
                | BlockImeCompositionOwner::MathSlot(_)
        ) {
            gmark_ui::text::ime::sanitize_single_line_text(text)
        } else {
            text.to_owned()
        }
    }

    /// A cross-platform candidate pre-editing and reuse mechanism is used to share the pixel boundaries, preventing the loss of direction in reverse selection.
    pub(super) fn clamp_ime_range_preserving_direction(
        text: &str,
        range: Range<usize>,
    ) -> Range<usize> {
        gmark_ui::text::ime::clamp_ime_range_preserving_direction(text, range)
    }

    /// Reuse `gmark_ui::text::ime` to standardize the replacement interval provided by the platform within the valid character boundaries.
    pub(super) fn clamp_ime_range(text: &str, range: Range<usize>) -> Range<usize> {
        gmark_ui::text::ime::clamp_ime_range(text, range)
    }

    /// Builds the immutable baseline captured at START or the first marked-text update.
    pub(super) fn new_ime_composition(
        block: &Self,
        owner: BlockImeCompositionOwner,
        base_text: &str,
        original_selection: BlockImeOriginalSelection,
        replacement_range: Range<usize>,
    ) -> Option<BlockImeComposition> {
        let replacement_range = Self::clamp_ime_range(base_text, replacement_range);
        let baseline_fragment = base_text.get(replacement_range.clone())?.to_owned();
        Some(BlockImeComposition {
            replace_cross_block: owner == BlockImeCompositionOwner::BlockText
                && block.editor_selection_range.is_some(),
            owner,
            replacement_range,
            baseline_fragment,
            committed_prefix: String::new(),
            preedit: String::new(),
            has_preedit_update: false,
            has_confirmed_result: false,
            selection_in_preedit: 0..0,
            original_selection,
            base_revision: block.document_revision,
            result_committed: false,
            paint_generation: None,
        })
    }

    /// Clear the rejected locks and residual session markers to ensure that combinations discarded by the OS do not block input permanently.
    pub(super) fn reset_ime_lock_fields(&mut self) {
        self.ime_composition = None;
        self.ime_interaction_rebase = None;
        self.clear_ime_marked_ranges();
        self.ime_reject_until_end = false;
        self.ime_reject_since = None;
        self.ime_awaiting_end = false;
        self.ime_explicit_session = false;
    }

    /// Use the read-only judgment to determine whether the lock is still within the timeout window, for use by `has_ime_composition` and `marked_text_range`.
    pub(super) fn is_ime_reject_active(&self) -> bool {
        self.ime_reject_until_end
            && self
                .ime_reject_since
                .is_some_and(|since| since.elapsed() < IME_REJECT_TIMEOUT)
    }

    /// Check whether the current `ime_reject_until_end` has timed out or lacks a timestamp. If it has expired, automatically recover it and return `true`.
    pub(super) fn heal_expired_ime_reject(&mut self) -> bool {
        if !self.ime_reject_until_end {
            return false;
        }
        let expired = self
            .ime_reject_since
            .is_none_or(|since| since.elapsed() >= IME_REJECT_TIMEOUT);
        if expired {
            self.reset_ime_lock_fields();
            return true;
        }
        false
    }

    /// To clear outdated rejection locks when the external system explicitly exits the editing state, or when there is a blur or switch to IME, thereby preventing permanent blockage of the system.
    pub fn clear_stale_ime_lock(&mut self, cx: &mut Context<Self>) {
        if self.ime_reject_until_end || self.ime_awaiting_end || self.ime_composition.is_some() {
            if let Some(composition) = self.ime_composition.take() {
                self.restore_ime_selection(&composition);
            }
            self.reset_ime_lock_fields();
            cx.notify();
        }
    }

    /// Cancels stale staging locally; explicit sessions drop later results until `composition_ended`
    /// (with blur/timeout self-healing so dropped native sessions never permanently lock the block),
    /// whereas implicit sessions reset immediately so marked-text-only platforms never deadlock.
    pub(super) fn reject_stale_ime_composition(&mut self) {
        if let Some(composition) = self.ime_composition.take() {
            self.restore_ime_selection(&composition);
        }
        self.clear_ime_marked_ranges();
        if self.ime_explicit_session || cfg!(target_os = "windows") {
            self.ime_reject_until_end = true;
            self.ime_reject_since = Some(Instant::now());
            self.ime_awaiting_end = true;
        } else {
            self.ime_reject_until_end = false;
            self.ime_reject_since = None;
            self.ime_awaiting_end = false;
        }
    }

    /// Restores the directional selection for the original owner after cancellation.
    pub(super) fn restore_ime_selection(&mut self, composition: &BlockImeComposition) {
        let selection = &composition.original_selection;
        match &composition.owner {
            BlockImeCompositionOwner::BlockText => {
                let text = self.display_text().to_owned();
                let len = text.len();
                let range = Self::clamp_ime_range(&text, selection.range.clone());
                self.selected_range = range.start.min(len)..range.end.min(len);
                self.selection_reversed = selection.reversed;
                self.sync_collapsed_caret_affinity();
            }
            BlockImeCompositionOwner::CodeLanguage => {
                let text = self.code_language_text().to_owned();
                let len = text.len();
                let range = Self::clamp_ime_range(&text, selection.range.clone());
                self.code_state_mut().language_selected_range =
                    range.start.min(len)..range.end.min(len);
                self.code_state_mut().language_selection_reversed = selection.reversed;
            }
            BlockImeCompositionOwner::MathSource => {
                self.set_math_source_selection(selection.range.clone(), selection.reversed);
            }
            BlockImeCompositionOwner::MathSlot(slot) => {
                let _ = self.set_math_selection(slot.clone(), selection.range.clone());
            }
        }
    }

    /// Clears compatibility mark fields so legacy commands cannot mistake preedit for source text.
    pub(super) fn clear_ime_marked_ranges(&mut self) {
        self.marked_range = None;
        self.code_state_mut().language_marked_range = None;
        self.math_state_mut().source_marked_range = None;
        self.math_state_mut().marked_range = None;
    }

    /// Applies the final confirmed text through the ordinary transactional mutation for its owner.
    pub(super) fn publish_ime_result(
        &mut self,
        composition: &BlockImeComposition,
        cx: &mut Context<Self>,
    ) {
        let inserted = &composition.committed_prefix;
        if inserted == &composition.baseline_fragment {
            return;
        }
        if self.is_read_only() {
            return;
        }
        if composition.replace_cross_block {
            if !inserted.is_empty() || !composition.baseline_fragment.is_empty() {
                cx.emit(BlockEvent::RequestReplaceCrossBlockSelection {
                    text: inserted.clone(),
                    selected_range_relative: None,
                    mark_inserted_text: false,
                    undo_kind: UndoCaptureKind::ImeCompositionCommit,
                });
            }
            return;
        }
        match &composition.owner {
            BlockImeCompositionOwner::BlockText => {
                if self.try_apply_ime_auto_pair_input(
                    composition.replacement_range.clone(),
                    inserted,
                    cx,
                ) {
                    return;
                }
                self.prepare_undo_capture(UndoCaptureKind::ImeCompositionCommit, cx);
                self.replace_text_in_visible_range(
                    composition.replacement_range.clone(),
                    inserted,
                    None,
                    false,
                    cx,
                );
            }
            BlockImeCompositionOwner::CodeLanguage => {
                self.replace_code_language_text_in_range_with_undo(
                    composition.replacement_range.clone(),
                    inserted,
                    None,
                    false,
                    UndoCaptureKind::ImeCompositionCommit,
                    cx,
                );
            }
            BlockImeCompositionOwner::MathSource => {
                self.replace_math_source_text_in_range(
                    composition.replacement_range.clone(),
                    inserted,
                    None,
                    false,
                    UndoCaptureKind::ImeCompositionCommit,
                    cx,
                );
            }
            BlockImeCompositionOwner::MathSlot(slot) => {
                if !self.ime_baseline_matches(composition)
                    || !self.set_math_selection(slot.clone(), composition.replacement_range.clone())
                {
                    return;
                }
                self.execute_math_command_live(
                    MathEditCommand::InsertText(inserted.clone()),
                    UndoCaptureKind::ImeCompositionCommit,
                    cx,
                );
            }
        }
    }
}
