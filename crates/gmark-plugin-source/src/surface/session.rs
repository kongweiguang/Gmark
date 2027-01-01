// @author kongweiguang

//! Workspace session serialization for logical selection and unwrapped/wrapped scroll state.

use gmark_config::{WorkspaceSessionPaneViewState, WorkspaceSessionSelection};
use gpui::{App, Context, point, px};

use crate::window::{FALLBACK_SOURCE_ROW_HEIGHT, SOURCE_LIST_WINDOW_ROWS};

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Builds strongly typed `WorkspaceSessionPaneViewState` for v10 session persistence.
    #[must_use]
    pub fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        let selection = WorkspaceSessionSelection::from_source_selection(self.document.selection());
        let scroll_y = if self.soft_wrap_enabled() {
            f32::from(self.wrapped_list_state.scroll_px_offset_for_scrollbar().y)
        } else {
            let handle = self.scroll_handle.0.borrow().base_handle.clone();
            f32::from(handle.offset().y)
        };
        let scroll_x = if self.source_window_start > 0 {
            self.source_window_start as f32
        } else {
            self.horizontal_scroll_px
        };
        WorkspaceSessionPaneViewState {
            selection: Some(selection),
            scroll_x: Some(scroll_x),
            scroll_y: Some(scroll_y),
            view_mode: Some("source".to_owned()),
            ..WorkspaceSessionPaneViewState::default()
        }
    }

    /// Restores selection, scroll offset, and horizontal window from a persisted session snapshot.
    pub fn restore_view_state(
        &mut self,
        state: &WorkspaceSessionPaneViewState,
        cx: &mut Context<Self>,
    ) {
        let doc_len = self.document.len();
        if let Some(sel) = &state.selection {
            let start = (sel.start as u64).min(doc_len) as usize;
            let end = (sel.end as u64).min(doc_len) as usize;
            let restored = sel.source_selection_for_range(start.min(end)..start.max(end));
            let _ = self.document.set_selection(restored);
            let anchor_pt = self.point_for_doc_offset(restored.anchor.byte_offset);
            let focus_pt = self.point_for_doc_offset(restored.head.byte_offset);
            self.active_line = focus_pt.line;
            self.selection_anchor_line = Some(anchor_pt.line);
            let text_range = super::selection::SourceTextRange::new(anchor_pt, focus_pt);
            self.selected_lines = Some(text_range.line_span());
            self.cross_line_selection = (!text_range.is_empty()).then_some(text_range);
        }
        if let Some(scroll_x) = state.scroll_x {
            let clamped = scroll_x.max(0.0);
            if self.is_paged() {
                self.source_window_start = clamped as u64;
            } else {
                self.horizontal_scroll_px = clamped;
            }
        }
        if let Some(scroll_y) = state.scroll_y {
            self.clear_pending_soft_wrap_scroll_intent();
            if self.soft_wrap_enabled() {
                self.pending_soft_wrap_anchor = None;
                if f32::from(self.wrapped_list_state.viewport_bounds().size.height) <= 1.0
                    || !self.is_wrapped_layout_ready()
                {
                    // Defer applying pixel scroll until the wrapped viewport has measured height
                    // and layout has converged for the real width.
                    self.scrollbars.pending_soft_wrap_scroll_px = Some(scroll_y);
                } else {
                    self.scrollbars.pending_soft_wrap_scroll_px = None;
                    self.wrapped_list_state
                        .set_offset_from_scrollbar(point(px(0.0), px(scroll_y)));
                }
            } else {
                self.scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.0), px(scroll_y)));
            }
        }
        self.invalidate_row_cache_keep_checkpoints();
        cx.notify();
    }

    /// Returns the maximum vertical scrolling distance (in pixels) possible in the current list mode, including the whitespace at the bottom of the list.
    #[must_use]
    pub fn max_scroll_y(&self) -> f32 {
        if self.soft_wrap_enabled() {
            return f32::from(self.wrapped_list_state.max_offset_for_scrollbar().y).max(0.0);
        }
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let list_len = visible_total
            .saturating_sub(self.source_list_origin)
            .clamp(1, SOURCE_LIST_WINDOW_ROWS);
        let viewport_h = f32::from(
            self.scroll_handle
                .0
                .borrow()
                .base_handle
                .bounds()
                .size
                .height,
        );
        let row_height = if self.source_row_height.is_finite() && self.source_row_height > 0.0 {
            self.source_row_height
        } else {
            FALLBACK_SOURCE_ROW_HEIGHT
        };
        (list_len as f32 * row_height + self.scrollbars.last_bottom_padding_px - viewport_h)
            .max(0.0)
    }

    /// Determine whether the source code has reached the bottom of the entire document (including a 50k sliding window and line wrap mode).
    #[must_use]
    pub fn is_scrolled_to_end(&self) -> bool {
        if self.soft_wrap_enabled() {
            if self.wrapped_list_state.is_scrolled_to_end() == Some(true) {
                return true;
            }
            let max_scroll = f32::from(self.wrapped_list_state.max_offset_for_scrollbar().y);
            let offset_y = -f32::from(self.wrapped_list_state.scroll_px_offset_for_scrollbar().y);
            return max_scroll > 0.5 && offset_y >= max_scroll - 2.0;
        }
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let list_len = visible_total
            .saturating_sub(self.source_list_origin)
            .clamp(1, SOURCE_LIST_WINDOW_ROWS);
        if self.source_list_origin.saturating_add(list_len) < visible_total {
            return false;
        }
        let max_scroll = self.max_scroll_y();
        if max_scroll <= 0.5 {
            return false;
        }
        let offset_y = -f32::from(self.scroll_handle.0.borrow().base_handle.offset().y);
        offset_y >= max_scroll - 2.0
    }

    /// Parse the row height of real-time themes to avoid using the old fallback value (22px) before the first frame of the source code is rendered, which could cause anchor drift across views.
    fn effective_row_height(&self, cx: &App) -> f32 {
        if let Some(theme) = cx.try_global::<gmark_ui::theme::ThemeManager>() {
            let current = theme.current_arc();
            let h = crate::window::source_row_height_px(
                current.typography.text_size,
                current.typography.text_line_height,
            );
            if h.is_finite() && h > 0.0 {
                return h;
            }
        }
        if self.source_row_height.is_finite() && self.source_row_height > 0.0 {
            self.source_row_height
        } else {
            FALLBACK_SOURCE_ROW_HEIGHT
        }
    }

    /// Returns the real top logical line and negative intra-item pixel offset in soft-wrap mode.
    ///
    /// Preserves negative `viewport_offset` semantics when scrolled inside a wrapped paragraph so
    /// Split sync callers can distinguish partial-paragraph scroll from a top-aligned line.
    #[must_use]
    pub fn wrapped_top_line_and_offset(&self) -> (usize, f32) {
        let logical_top = self.wrapped_list_state.logical_scroll_top();
        let real_line = self
            .fold_projection
            .real_line_for_visible(logical_top.item_ix);
        let offset = f32::from(logical_top.offset_in_item);
        let viewport_offset = if offset == 0.0 { 0.0 } else { -offset };
        (real_line, viewport_offset)
    }

    /// Returns the monotonic generation counter incremented only by explicit user scrolling.
    ///
    /// Programmatic sync calls (`sync_to_real_line`, `scroll_to_end`) intentionally leave this
    /// counter unchanged so Split hosts can separate user-driven scrolls from mirror echoes.
    #[must_use]
    pub fn user_scroll_generation(&self) -> u64 {
        self.scrollbars.user_scroll_generation
    }

    /// Returns the non-negative global vertical scroll offset in logical pixels across both modes.
    ///
    /// Unwrapped mode adds the 50k sliding-window origin to the local `uniform_list` offset, while
    /// soft-wrap mode negates `ListState::scroll_px_offset_for_scrollbar().y`.
    #[must_use]
    pub fn global_scroll_offset_y(&self) -> f64 {
        if self.soft_wrap_enabled() {
            return (-f32::from(self.wrapped_list_state.scroll_px_offset_for_scrollbar().y)).max(0.0)
                as f64;
        }
        let row_height = if self.source_row_height.is_finite() && self.source_row_height > 0.0 {
            self.source_row_height
        } else {
            FALLBACK_SOURCE_ROW_HEIGHT
        };
        let base_handle = self.scroll_handle.0.borrow().base_handle.clone();
        (self.source_list_origin as f64 * row_height as f64
            + (-f32::from(base_handle.offset().y)) as f64)
            .max(0.0)
    }

    /// Scroll to the bottom of the document (keep the full blank space at the bottom), and return to the actual vertical scroll offset after picking it up `scroll_y`.
    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) -> f32 {
        let row_height = self.effective_row_height(cx);
        self.source_row_height = row_height;
        let applied_y = if self.soft_wrap_enabled() {
            // Preserve EOF intent across width-changing resets until consumed or user scrolls.
            self.clear_pending_soft_wrap_scroll_intent();
            self.scrollbars.pending_soft_wrap_at_end = true;
            self.wrapped_list_state.scroll_to_end();
            -f32::from(self.wrapped_list_state.max_offset_for_scrollbar().y)
        } else {
            let visible_total = self.fold_projection.visible_line_count().max(1);
            let bottom_pad = self.scrollbars.last_bottom_padding_px;
            let total_content_h = visible_total as f64 * row_height as f64 + bottom_pad as f64;
            let viewport_h = f32::from(
                self.scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .bounds()
                    .size
                    .height,
            )
            .max(0.0);
            let max_global_px = (total_content_h - viewport_h as f64).max(0.0);
            self.scroll_unwrapped_to_global_px(
                max_global_px,
                visible_total,
                row_height,
                bottom_pad,
            );
            f32::from(self.scroll_handle.0.borrow().base_handle.offset().y)
        };
        self.invalidate_row_cache_keep_checkpoints();
        cx.notify();
        applied_y
    }

    /// For Split synchronization calls: Handle soft line wraps, sliding windows larger than 50k,
    /// and pixel clipping properly. Return a valid `scroll_y` to avoid the caller writing unclipped
    /// targets into the baseline, thereby misclassifying GPUI in-frame clipping as user scrolling.
    pub fn sync_to_real_line(
        &mut self,
        real_line: usize,
        viewport_offset: f32,
        horizontal: Option<f32>,
        cx: &mut Context<Self>,
    ) -> f32 {
        if let Some(h) = horizontal {
            let clamped_h = h.max(0.0);
            if self.is_paged() {
                self.source_window_start = clamped_h as u64;
            } else {
                self.horizontal_scroll_px = clamped_h;
            }
        }
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let visible_row = self
            .fold_projection
            .visible_line_for_real(real_line)
            .min(visible_total.saturating_sub(1));
        let row_height = self.effective_row_height(cx);
        self.source_row_height = row_height;
        self.clear_pending_soft_wrap_scroll_intent();
        self.pending_soft_wrap_anchor = None;
        let applied_y = if self.soft_wrap_enabled() {
            if f32::from(self.wrapped_list_state.viewport_bounds().size.height) <= 1.0 {
                // Preserve real-line intent across the initial pre-paint reset.
                self.pending_soft_wrap_anchor = Some(real_line);
            }
            // Positive `viewport_offset` places the target line BELOW `viewport.top()`, matching
            // unwrapped mode and `ReadingAnchor`. Non-positive values scroll into the item itself.
            if viewport_offset > 0.0 {
                self.wrapped_list_state.scroll_to(gpui::ListOffset {
                    item_ix: visible_row,
                    offset_in_item: px(0.0),
                });
                let item_top =
                    -f32::from(self.wrapped_list_state.scroll_px_offset_for_scrollbar().y);
                let target_top = (item_top - viewport_offset).max(0.0);
                self.wrapped_list_state
                    .set_offset_from_scrollbar(point(px(0.0), px(-target_top)));
            } else {
                self.wrapped_list_state.scroll_to(gpui::ListOffset {
                    item_ix: visible_row,
                    offset_in_item: px((-viewport_offset).max(0.0)),
                });
            }
            f32::from(self.wrapped_list_state.scroll_px_offset_for_scrollbar().y)
        } else {
            let target_global_px =
                (visible_row as f64 * row_height as f64 - viewport_offset as f64).max(0.0);
            self.scroll_unwrapped_to_global_px(
                target_global_px,
                visible_total,
                row_height,
                self.scrollbars.last_bottom_padding_px,
            );
            f32::from(self.scroll_handle.0.borrow().base_handle.offset().y)
        };
        self.invalidate_row_cache_keep_checkpoints();
        cx.notify();
        applied_y
    }
}
