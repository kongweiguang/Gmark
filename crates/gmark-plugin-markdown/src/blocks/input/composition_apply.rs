// @author kongweiguang

//! 块级 IME 组合范围钳制、选区恢复与已确认结果发布（复用 gmark_ui::text::ime 编解码与钳制）。

use std::ops::Range;

use gpui::Context;

use super::{Block, BlockImeComposition, BlockImeCompositionOwner, BlockImeOriginalSelection};
use crate::blocks::state::{BlockEvent, UndoCaptureKind};
use gmark_math_edit::MathEditCommand;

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

    /// 跨平台候选预编辑复用共享的字素边界钳制，避免反向选区丢失方向。
    pub(super) fn clamp_ime_range_preserving_direction(
        text: &str,
        range: Range<usize>,
    ) -> Range<usize> {
        gmark_ui::text::ime::clamp_ime_range_preserving_direction(text, range)
    }

    /// 复用 `gmark_ui::text::ime` 将平台传入的替换区间规范到合法字素边界。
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

    /// Cancels stale staging locally; explicit sessions drop later results until `composition_ended`,
    /// whereas implicit sessions reset immediately so marked-text-only platforms never deadlock.
    pub(super) fn reject_stale_ime_composition(&mut self) {
        if let Some(composition) = self.ime_composition.take() {
            self.restore_ime_selection(&composition);
        }
        self.clear_ime_marked_ranges();
        if self.ime_explicit_session || cfg!(target_os = "windows") {
            self.ime_reject_until_end = true;
            self.ime_awaiting_end = true;
        } else {
            self.ime_reject_until_end = false;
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
                let len = self.code_language_text().len();
                self.code_language_selected_range =
                    selection.range.start.min(len)..selection.range.end.min(len);
                self.code_language_selection_reversed = selection.reversed;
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
        self.code_language_marked_range = None;
        self.math_source_marked_range = None;
        self.math_marked_range = None;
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
