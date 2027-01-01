// @author kongweiguang

//! Pure display and scrolling helpers for focus mode (`focus_mode`) and typewriter mode (`typewriter_mode`).
//!
//! Design constraints:
//! - Only change render opacity, viewport vertical padding, and scroll position; never rewrite the shared document body or trigger dirty state;
//! - Focus mode softly fades non-active blocks (headings keep slightly higher opacity than body text to maintain structural anchors), and the active block always stays at `1.0`;
//! - Typewriter mode computes centering vertical padding in the Live / Split render column and scrolls the current line to the comfortable 45% viewport zone on caret or active block switches.

use gpui::{App, Context, EntityId, Window, px};

use super::{MarkdownView, MarkdownViewMode};

/// Target vertical position of typewriter mode as a fraction of viewport height (consistent with the original `main` `focus_modes.rs`).
pub const TYPEWRITER_VIEWPORT_RATIO: f32 = 0.45;
/// Minimum top padding in typewriter mode, ensuring the first line can still rest in the comfortable visual zone.
pub const TYPEWRITER_MIN_TOP_PADDING: f32 = 120.0;
const FOCUS_HEADING_OPACITY: f32 = 0.68;
const FOCUS_BODY_OPACITY: f32 = 0.48;

/// Compute the opacity of a single line or grouped shell in focus mode.
#[must_use]
pub fn focus_row_opacity(focus_mode: bool, active: bool, heading: bool) -> f32 {
    if !focus_mode || active {
        1.0
    } else if heading {
        FOCUS_HEADING_OPACITY
    } else {
        FOCUS_BODY_OPACITY
    }
}

/// Compute the render column top padding: only enlarged in Live / Split with typewriter mode enabled to allow centering the first line.
#[must_use]
pub fn editor_top_padding(
    mode: MarkdownViewMode,
    typewriter_mode: bool,
    viewport_height: f32,
    default_padding: f32,
) -> f32 {
    if typewriter_mode && matches!(mode, MarkdownViewMode::Live | MarkdownViewMode::Split) {
        (viewport_height.max(0.0) * TYPEWRITER_VIEWPORT_RATIO).max(TYPEWRITER_MIN_TOP_PADDING)
    } else {
        default_padding
    }
}

/// Compute the render column bottom padding: when typewriter mode is enabled, add half a screen of bottom space so the last line can also scroll to the comfortable center zone.
#[must_use]
pub fn editor_bottom_padding(
    typewriter_mode: bool,
    viewport_height: f32,
    default_padding: f32,
) -> f32 {
    if typewriter_mode {
        default_padding + viewport_height.max(0.0) * 0.5
    } else {
        default_padding
    }
}

/// Compute the target caret vertical coordinate in typewriter mode (45% down from the viewport top edge).
#[must_use]
pub fn typewriter_target_y(viewport_top: f32, viewport_height: f32) -> f32 {
    viewport_top + viewport_height.max(0.0) * TYPEWRITER_VIEWPORT_RATIO
}

impl MarkdownView {
    /// Query the opacity a given block should render with under the current `focus_mode` and active block state.
    #[must_use]
    pub fn rendered_row_opacity_for_block(&self, entity_id: EntityId, cx: &App) -> f32 {
        let is_active = self.active_block_id == Some(entity_id);
        let is_heading = self
            .tree
            .block_entity_by_id(entity_id)
            .is_some_and(|block| block.read(cx).kind().heading_level().is_some());
        focus_row_opacity(self.focus_mode, is_active, is_heading)
    }

    /// Return the `(top_padding, bottom_padding)` pixel values for the current view mode and typewriter switch.
    #[must_use]
    pub fn rendered_vertical_padding_px(
        &self,
        viewport_height: f32,
        default_padding: f32,
    ) -> (f32, f32) {
        (
            editor_top_padding(
                self.view_mode,
                self.typewriter_mode,
                viewport_height,
                default_padding,
            ),
            editor_bottom_padding(self.typewriter_mode, viewport_height, default_padding),
        )
    }

    /// Mark that the next frame needs to center the active caret/active block into the typewriter comfort zone.
    pub(super) fn request_typewriter_scroll(&mut self) {
        if self.typewriter_mode {
            self.pending_typewriter_scroll = true;
        }
    }

    /// Resolve the virtual row number the entity should currently use; for very long code blocks, locate the `CodeSlice` corresponding to the hard line of the caret,
    /// and if editing just appended new lines so the old plan does not contain that line number yet, fall back to the block last slice instead of first slice 0,
    /// avoiding edit- or IME-triggered off-screen checks/reveals jumping back to slice 0.
    pub(super) fn cursor_aware_virtual_row_for_entity(
        &self,
        entity_id: EntityId,
        cx: &App,
    ) -> Option<usize> {
        let plan = self.rendered_virtual.plan();
        if let Some(block_entity) = self.tree.block_entity_by_id(entity_id) {
            let block = block_entity.read(cx);
            if block.kind().is_code_block() {
                let record_id = block.record.id.as_u128();
                let id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                    super::virtual_rows::RowBlockId::new(
                        record_id,
                        if self.tree.is_virtual() {
                            crate::tree::virtual_row_key(record_id)
                        } else {
                            entity_id.as_u64()
                        },
                    )
                });
                let cursor = block.cursor_offset();
                let line = block.code_line_for_byte_offset(cursor);
                if let Some(row) = plan.row_for_code_line(id, line) {
                    return Some(row);
                }
                // When newly appended hard lines have not yet rebuilt the row plan, prefer the last slice over the first slice, avoiding jumping back to the code top.
                if let Some(old_count) = plan.code_line_count(id)
                    && line >= old_count
                    && let Some(&last_row) = plan.row_indices_for_block(id).last()
                {
                    return Some(last_row);
                }
            }
        }
        self.rendered_row_index_for_entity(entity_id)
    }

    /// In typewriter mode, smoothly adjust the render column scroll offset based on the geometric bounds of the current focus/active block.
    /// If the target row is outside the current viewport, first scroll the list to that row and keep the pending-centering flag, avoiding delta computation from synthetic coordinates of off-screen focus keep-alive.
    pub(super) fn ensure_typewriter_caret_centered(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.typewriter_mode || !self.pending_typewriter_scroll {
            return false;
        }
        let target_block = self
            .tree
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).focus_handle.is_focused(window))
            .map(|visible| visible.entity.clone())
            .or_else(|| {
                self.active_block_id
                    .and_then(|id| self.tree.block_entity_by_id(id))
            });
        let Some(block) = target_block else {
            self.pending_typewriter_scroll = false;
            return false;
        };
        let viewport = self.rendered_virtual.viewport_bounds();
        let viewport_height = f32::from(viewport.size.height);
        if viewport_height <= 1.0 {
            return false;
        }
        let block_id = block.entity_id();
        if let Some(binding) = self.table_cells.get(&block_id).cloned() {
            let cell_visible = block.read(cx).last_bounds.is_some_and(|bounds| {
                bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()
            });
            if !cell_visible {
                self.arm_table_cell_reveal(&binding.table_block, block_id, binding.position);
                self.pending_typewriter_scroll = false;
                return true;
            }
        } else if let Some(row_index) = self.cursor_aware_virtual_row_for_entity(block_id, cx) {
            let row_bounds = self
                .rendered_virtual
                .list_state()
                .bounds_for_item(row_index);
            let row_visible = row_bounds.is_some_and(|bounds| {
                bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()
            });
            if !row_visible {
                let before_offset = self.rendered_virtual.scroll_offset_y();
                self.rendered_virtual.scroll_to_row(row_index);
                self.sync_rendered_scroll_after_programmatic_scroll(cx);
                let after_offset = self.rendered_virtual.scroll_offset_y();
                // Unmeasured rows must wait for real layout on the next frame before centering; stop retrying when already measured but unable to move further in an extremely short window, avoiding idle spinning.
                let keep_pending =
                    row_bounds.is_none() || (after_offset - before_offset).abs() > 0.5;
                self.pending_typewriter_scroll = keep_pending;
                if keep_pending {
                    cx.notify();
                }
                return true;
            }
        }
        let is_code_block = block.read(cx).kind().is_code_block();
        let is_focused = block.read(cx).focus_handle.is_focused(window);
        let is_read_only = block.read(cx).is_read_only();
        let active_bounds = block.read_with(cx, |blk, _| {
            if is_code_block && is_focused && !is_read_only {
                blk.active_range_or_cursor_bounds()
            } else {
                blk.active_range_or_cursor_bounds().or(blk.last_bounds)
            }
        });
        let Some(active_bounds) = active_bounds else {
            // Only keep the pending-centering flag for editable focused code slices temporarily missing caret geometry, avoiding idle repaints in read-only/unfocused states.
            if is_code_block && is_focused && !is_read_only {
                self.pending_typewriter_scroll = true;
                cx.notify();
            } else {
                self.pending_typewriter_scroll = false;
            }
            return false;
        };
        let target = px(typewriter_target_y(
            f32::from(viewport.top()),
            viewport_height,
        ));
        let delta = target - active_bounds.bottom();
        if f32::from(delta).abs() <= 0.5 {
            self.pending_typewriter_scroll = false;
            return false;
        }
        let current_offset = self.rendered_virtual.scroll_offset_y();
        let max_offset_y = self.rendered_virtual.max_scroll_offset_y().max(0.0);
        let next_offset = (current_offset + f32::from(delta))
            .min(0.0)
            .max(-max_offset_y);
        let moved = (current_offset - next_offset).abs() > 0.5;
        self.rendered_virtual
            .scroll_by_px(current_offset - next_offset);
        if is_code_block {
            // When the caret is still outside the viewport and this frame can indeed still scroll, keep pending and re-verify against real layout next frame;
            // stop retrying when already at 0 or max_scroll and unable to move further, avoiding idle spinning.
            let expected_bottom = active_bounds.bottom() + px(next_offset - current_offset);
            let expected_top = active_bounds.top() + px(next_offset - current_offset);
            let settles_in_viewport =
                expected_bottom > viewport.top() && expected_top < viewport.bottom();
            self.pending_typewriter_scroll = !settles_in_viewport && moved;
            if self.pending_typewriter_scroll {
                cx.notify();
            }
        } else {
            self.pending_typewriter_scroll = false;
        }
        true
    }
}
