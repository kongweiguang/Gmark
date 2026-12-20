// @author kongweiguang

//! Live soft-wrap state transitions and logical-line anchor restoration.
//!
//! GPUI `list` plus `SourceLine(soft_wrap = true)` is the only visual-row projection. This module
//! deliberately contains no parallel wrapping or byte-range model.

use gpui::{Context, ListOffset, px};

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Captures the current real logical line before a list reset invalidates pixel-based measurements.
    pub(super) fn capture_soft_wrap_anchor(&self) -> usize {
        self.pending_soft_wrap_anchor
            .unwrap_or_else(|| self.visible_top_line())
    }

    /// Restores a real logical line at the top of the variable-height list after remeasurement.
    pub(super) fn scroll_wrapped_to_real_anchor(&mut self, anchor: usize, list_len: usize) {
        let target = self
            .fold_projection
            .visible_line_for_real(anchor)
            .min(list_len.saturating_sub(1));
        self.wrapped_list_state.scroll_to(ListOffset {
            item_ix: target,
            offset_in_item: px(0.0),
        });
    }

    /// Updates effective soft-wrap state and all mounted lines without changing document bytes.
    ///
    /// Paged mode always remains unwrapped. The latest visible real line is carried across the
    /// list-mode switch and applied after the destination list resets, preserving the reading
    /// position while horizontal state and paint overlays are invalidated.
    pub fn set_soft_wrap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let effective = enabled && !self.is_paged();
        if self.soft_wrap == effective {
            return;
        }
        let anchor = self.capture_soft_wrap_anchor();
        self.pending_soft_wrap_anchor = Some(anchor);
        self.soft_wrap = effective;
        self.horizontal_scroll_px = 0.0;
        self.h_width_cache_key = None;
        self.reading_aids_key = None;
        if effective {
            self.max_content_width_px = 0.0;
        }
        for entity in self.row_lines.values() {
            entity.update(cx, |line, cx| line.set_soft_wrap(effective, cx));
        }
        cx.notify();
    }
}
