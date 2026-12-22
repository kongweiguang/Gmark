// @author kongweiguang

//! Live soft-wrap state transitions and logical-line anchor restoration.
//!
//! GPUI `list` plus `SourceLine(soft_wrap = true)` is the only visual-row projection. This module
//! deliberately contains no parallel wrapping or byte-range model.

use gpui::{Context, ListOffset, px};

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Clears pending soft-wrap EOF stickiness and deferred intra-paragraph reflow state.
    ///
    /// Explicit navigation, user vertical scrolling, session restores, and mode toggles funnel
    /// through this helper so stale EOF flags cannot snap a subsequent resize back to the tail.
    pub(super) fn clear_pending_soft_wrap_scroll_intent(&mut self) {
        self.scrollbars.pending_soft_wrap_at_end = false;
        self.scrollbars.pending_soft_wrap_intra_fraction = None;
        self.scrollbars.pending_soft_wrap_reflow_apply = None;
    }

    /// Captures the current real logical line plus soft-wrap EOF and intra-paragraph fraction
    /// before a list reset invalidates pixel-based measurements.
    pub(super) fn capture_soft_wrap_anchor(&mut self) -> usize {
        if self.soft_wrap_enabled() {
            let at_end = self.scrollbars.pending_soft_wrap_at_end || self.is_scrolled_to_end();
            self.scrollbars.pending_soft_wrap_at_end = at_end;
            self.scrollbars.pending_soft_wrap_intra_fraction = if at_end {
                None
            } else {
                let logical_top = self.wrapped_list_state.logical_scroll_top();
                let offset_in_item = f32::from(logical_top.offset_in_item);
                self.wrapped_list_state
                    .bounds_for_item(logical_top.item_ix)
                    .and_then(|bounds| {
                        let height = f32::from(bounds.size.height);
                        (height.is_finite() && height > 0.0 && offset_in_item > 0.0)
                            .then(|| (offset_in_item / height).clamp(0.0, 0.999))
                    })
            };
        }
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

    /// Applies any deferred proportional intra-paragraph offset after a width-changing reset
    /// has measured the target item's new height.
    pub(super) fn apply_pending_soft_wrap_reflow(&mut self, cx: &mut Context<Self>) {
        let Some((anchor, frac)) = self.scrollbars.pending_soft_wrap_reflow_apply.take() else {
            return;
        };
        if !self.soft_wrap_enabled() || self.wrapped_list_len == 0 {
            return;
        }
        let vis_row = self
            .fold_projection
            .visible_line_for_real(anchor)
            .min(self.wrapped_list_len.saturating_sub(1));
        if let Some(bounds) = self.wrapped_list_state.bounds_for_item(vis_row) {
            let measured_h = f32::from(bounds.size.height);
            if measured_h.is_finite() && measured_h > 0.0 {
                let offset_px = (frac.clamp(0.0, 0.999) * measured_h).max(0.0);
                self.wrapped_list_state.scroll_to(ListOffset {
                    item_ix: vis_row,
                    offset_in_item: px(offset_px),
                });
                cx.notify();
            }
        }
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
        self.clear_pending_soft_wrap_scroll_intent();
        self.soft_wrap = effective;
        self.horizontal_scroll_px = 0.0;
        self.h_width_cache_key = None;
        self.reading_aids_key = None;
        if effective {
            self.max_content_width_px = 0.0;
            self.sticky_overlay_height_px = 0.0;
        }
        for entity in self.row_lines.values() {
            entity.update(cx, |line, cx| line.set_soft_wrap(effective, cx));
        }
        cx.notify();
    }
}
