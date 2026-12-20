// @author kongweiguang

//! Workspace session serialization for logical selection and unwrapped/wrapped scroll state.

use gmark_config::{WorkspaceSessionPaneViewState, WorkspaceSessionSelection};
use gpui::{App, Context, point, px};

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
            if self.soft_wrap_enabled() {
                self.wrapped_list_state
                    .set_offset_from_scrollbar(point(px(0.0), px(scroll_y)));
            } else {
                self.scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.0), px(scroll_y)));
            }
        }
        self.invalidate_row_cache();
        cx.notify();
    }
}
