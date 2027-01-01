// @author kongweiguang

//! Status-bar character counting (Unicode grapheme clusters + caching by `document.revision()`), selection character counts, and Live cursor line/column mapping.
//!
//! Design constraints:
//! - Aligned with the original `main` `status_bar_parts/view.rs`: `count_characters` uses `UnicodeSegmentation::graphemes(true).count()`,
//!   preventing spaceless Chinese text from being miscounted as `1` by `split_whitespace()`;
//! - Steady-state frames cache the total character count atomically by `document.revision()` — zero text clones, zero heap allocation on cache hits;
//! - Selection character counts uniformly use grapheme clusters instead of UTF-8 byte differences;
//! - Live mode maps the document 1-based `(line, column)` and selection character count in real time from the active `Block`; read-only Preview mode hides line/column.

use std::sync::atomic::Ordering;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_plugin_sdk::PaneItemEvent;
use gpui::{App, Context, Entity, EntityId};
use unicode_segmentation::UnicodeSegmentation;

use crate::blocks::Block;

use super::{CrossBlockSelection, MarkdownView, MarkdownViewMode};

/// Count user-perceived characters (grapheme clusters): Chinese, CRLF, combining diacritics, and ZWJ emoji all count exactly as 1 character.
#[must_use]
pub fn count_characters(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Align any byte offset downward to a valid UTF-8 character boundary.
#[must_use]
pub(super) fn clamp_char_boundary(text: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

impl MarkdownView {
    /// Return the cached whole-document Unicode character count by `document.revision()`; on revision miss, the UI thread does not
    /// materialize the full text either — incremental/background tasks advance the cache after validating the revision, avoiding full-text reads across cross-revision edits.
    #[must_use]
    pub fn cached_character_count(&self) -> usize {
        let rev = self.document.revision();
        if self.cached_char_count_revision.load(Ordering::Acquire) == rev {
            return self.cached_char_count_value.load(Ordering::Relaxed);
        }
        self.cached_char_count_value.load(Ordering::Relaxed)
    }

    /// Return the cumulative character-count recomputation count (letting regression tests verify zero redundant clones on same-revision steady-state frames).
    #[must_use]
    pub fn char_count_recompute_count(&self) -> u64 {
        self.cached_char_count_recomputes.load(Ordering::Relaxed)
    }

    /// Sync the active `Block`'s (including table cells and cross-block selections) cursor line/column and selection character count into the status-bar cache and shared selection.
    pub(super) fn sync_live_cursor_and_selection(&mut self, cx: &App) {
        if self.view_mode == MarkdownViewMode::Source {
            self.live_cursor_position = None;
            self.live_selection_chars = None;
            return;
        }
        if self.view_mode == MarkdownViewMode::Preview {
            self.live_cursor_position = None;
            let single_block_chars = self.active_editable_block(cx).and_then(|block| {
                let blk = block.read(cx);
                if blk.selected_range.is_empty() {
                    return None;
                }
                let text = blk.selectable_display_text();
                let lo =
                    clamp_char_boundary(text, blk.selected_range.start.min(blk.selected_range.end));
                let hi =
                    clamp_char_boundary(text, blk.selected_range.start.max(blk.selected_range.end));
                (hi > lo).then(|| count_characters(&text[lo..hi]))
            });
            self.live_selection_chars = self
                .cross_block_selection_char_count(cx)
                .or(single_block_chars);
            return;
        }
        let Some(active_id) = self.active_block_id else {
            self.live_cursor_position = None;
            self.live_selection_chars = self.cross_block_selection_char_count(cx);
            return;
        };
        let (target_block, table_cell_row_offset, tree_entity_id) =
            if let Some(binding) = self.table_cells.get(&active_id) {
                let row_offset = if binding.position.row == 0 {
                    0
                } else {
                    binding.position.row + 1
                };
                (
                    binding.cell.clone(),
                    row_offset,
                    binding.table_block.entity_id(),
                )
            } else if let Some(block) = self.tree.block_entity_by_id(active_id) {
                (block, 0, active_id)
            } else {
                self.live_cursor_position = None;
                self.live_selection_chars = self.cross_block_selection_char_count(cx);
                return;
            };

        let base_line = self
            .block_start_line_zero_based(tree_entity_id, cx)
            .saturating_add(table_cell_row_offset);
        let blk = target_block.read(cx);
        let display = blk.display_text();
        let caret_byte = clamp_char_boundary(display, blk.cursor_offset());
        let prefix = &display[..caret_byte];
        let inner_newlines = prefix.bytes().filter(|&b| b == b'\n').count();
        let line_prefix = prefix.rsplit('\n').next().unwrap_or(prefix);
        let line_1based = base_line.saturating_add(inner_newlines).saturating_add(1);
        let col_1based = count_characters(line_prefix).saturating_add(1);
        self.live_cursor_position = Some((line_1based, col_1based));

        let cross_chars = self.cross_block_selection_char_count(cx);
        let selected_slice = if !blk.selected_range.is_empty() {
            let start = clamp_char_boundary(display, blk.selected_range.start);
            let end = clamp_char_boundary(display, blk.selected_range.end);
            let lo = start.min(end);
            let hi = start.max(end);
            (hi > lo).then_some(&display[lo..hi])
        } else {
            None
        };
        self.live_selection_chars = cross_chars.or_else(|| selected_slice.map(count_characters));

        if self.view_mode == MarkdownViewMode::Live {
            self.sync_document_selection_from_live_line(
                line_1based.saturating_sub(1),
                line_prefix.len(),
                selected_slice.map(str::len).unwrap_or(0),
                blk.selection_reversed,
            );
        }
    }

    /// Emits a `PaneItemEvent::CursorJumped` checkpoint for the authoritative live-mode
    /// cursor position, so the workbench navigation history can restore this spot on
    /// Mouse Back/Forward.
    ///
    /// `forced` is `true` for pointer-origin clicks (every click records a distinct
    /// navigation spot, matching Source mode) and `false` for keyboard typing/arrow
    /// motion (the workbench's 10-line coalescing keeps typing out of history).
    ///
    /// Block-event subscribe callbacks only receive `&mut Context<Self>` (no `Window`),
    /// so this defers through `App::defer` + `App::with_window` — the same mechanism
    /// GPUI's own `defer_in`/`subscribe_in` use — to reach the window safely after the
    /// current update cycle returns the window to the app.
    pub(super) fn emit_live_cursor_jumped(&mut self, forced: bool, cx: &mut Context<Self>) {
        if self.view_mode == MarkdownViewMode::Source {
            return;
        }
        let Some((line, column)) = self.live_cursor_position else {
            return;
        };
        let Some(sink) = self.event_sink.clone() else {
            return;
        };
        let item_id = self.item_id;
        let file_path = self.file_path.clone();
        let entity_id = cx.entity_id();
        // `live_cursor_position` is 1-based (status-bar convention); `NavigationSpot`
        // and the `CursorJumped` wire protocol are zero-based — convert here so the
        // workbench history stores the same convention as Source-mode panes.
        let line = line.saturating_sub(1);
        let column = column.saturating_sub(1);
        // Defer past the current effect cycle: subscribe callbacks fire while the
        // window is on the update stack, so `with_window` must run after it returns.
        cx.defer(move |cx: &mut App| {
            let _ = cx.with_window(entity_id, |window, cx| {
                sink(
                    PaneItemEvent::CursorJumped {
                        item_id,
                        file_path,
                        line,
                        column,
                        forced,
                    },
                    window,
                    cx,
                );
            });
        });
    }

    /// Emits a live-mode cursor checkpoint only when the authoritative `(line, column)`
    /// actually moved since `previous`. Pointer-origin selection (block `is_selecting`
    /// or an active `pointer_selection` session) is classified `forced: true`; keyboard
    /// motion stays `forced: false` so the workbench's 10-line coalescing applies.
    ///
    /// A `None` previous position means the cursor was reset by a programmatic jump
    /// (`jump_to_source_line` clears `live_cursor_position`); the resulting selection
    /// sync is replay feedback, not a user action, so it must not emit — otherwise the
    /// echo truncates the forward stack before Mouse Forward can restore it. The
    /// workbench's `suppress_navigation_record` gate alone cannot catch this because
    /// the deferred emission lands after the suppression release defer.
    pub(super) fn emit_live_cursor_jump_if_moved(
        &mut self,
        previous: Option<(usize, usize)>,
        block: &Entity<Block>,
        cx: &mut Context<Self>,
    ) {
        let current = self.live_cursor_position;
        if current.is_none() || previous.is_none() || current == previous {
            return;
        }
        let pointer_origin = {
            let blk = block.read(cx);
            blk.is_selecting || blk.pointer_selection.is_some()
        };
        self.emit_live_cursor_jumped(pointer_origin, cx);
    }

    /// Count Unicode grapheme clusters in the shared document's selection text (read by local range; never uses UTF-8 byte differences).
    #[must_use]
    pub(super) fn source_selection_character_count(&self) -> Option<usize> {
        let range = self.document.selection().range();
        if range.end <= range.start {
            return None;
        }
        if let Some(slice) = self.document.read_text_range(range.clone()) {
            return (!slice.is_empty()).then(|| count_characters(&slice));
        }
        let text = self.document.text();
        let start = clamp_char_boundary(&text, range.start as usize);
        let end = clamp_char_boundary(&text, range.end as usize);
        if end <= start {
            return None;
        }
        Some(count_characters(&text[start..end]))
    }

    /// Compute the 1-based `(line, grapheme_column)` at the head of the source/shared-document selection (reads only the current line, avoiding full-text clones).
    #[must_use]
    pub(super) fn source_cursor_line_and_column(&self) -> (usize, usize) {
        let head = self.document.selection().head.byte_offset;
        let line_u64 = self.document.line_for_offset(head).unwrap_or(0);
        let col_graphemes = self
            .document
            .line_range(line_u64)
            .and_then(|range| {
                let line_text = self.document.read_text_range(range.clone())?;
                let rel_head = head.saturating_sub(range.start) as usize;
                let clamped = clamp_char_boundary(&line_text, rel_head);
                Some(count_characters(&line_text[..clamped]))
            })
            .unwrap_or(0);
        (
            line_u64.saturating_add(1).min(usize::MAX as u64) as usize,
            col_graphemes.saturating_add(1),
        )
    }

    /// Return the plain-text snapshot of the current selection (single-block, cross-block, or source) for reuse by context menus and external tools.
    #[must_use]
    pub fn selected_text_snapshot(&self, cx: &App) -> Option<String> {
        if let Some(cross) = self.cross_block_selection.as_ref() {
            return self.extract_cross_block_selection_text(cross, cx);
        }
        if matches!(
            self.view_mode,
            MarkdownViewMode::Live | MarkdownViewMode::Preview | MarkdownViewMode::Split
        ) && (self.view_mode != MarkdownViewMode::Split || self.live_cursor_position.is_some())
            && let Some(block) = self.active_editable_block(cx)
        {
            let blk = block.read(cx);
            if !blk.selected_range.is_empty() {
                let display = blk.selectable_display_text();
                let start = clamp_char_boundary(display, blk.selected_range.start);
                let end = clamp_char_boundary(display, blk.selected_range.end);
                let lo = start.min(end);
                let hi = start.max(end);
                if hi > lo {
                    return Some(display[lo..hi].to_owned());
                }
            }
        }
        if self.view_mode == MarkdownViewMode::Source
            && let Some(selected) = self.source_surface.read(cx).selected_text_snapshot(cx)
        {
            return Some(selected);
        }
        if self.view_mode == MarkdownViewMode::Split
            && self.live_cursor_position.is_none()
            && let Some(selected) = self.source_surface.read(cx).selected_text_snapshot(cx)
        {
            return Some(selected);
        }
        let range = self.document.selection().range();
        if range.end > range.start {
            if let Some(slice) = self.document.read_text_range(range.clone())
                && !slice.is_empty()
            {
                return Some(slice);
            }
            let text = self.document.text();
            let start = clamp_char_boundary(&text, range.start as usize);
            let end = clamp_char_boundary(&text, range.end as usize);
            if end > start {
                return Some(text[start..end].to_owned());
            }
        }
        None
    }

    /// Return the currently active editable `Block` entity (table cells first, then the document block tree).
    #[must_use]
    pub(super) fn active_editable_block(&self, cx: &App) -> Option<Entity<Block>> {
        let _ = cx;
        let id = self.active_block_id?;
        self.table_cells
            .get(&id)
            .map(|binding| binding.cell.clone())
            .or_else(|| self.tree.block_entity_by_id(id))
    }

    fn cross_block_selection_char_count(&self, cx: &App) -> Option<usize> {
        let cross = self.cross_block_selection.as_ref()?;
        let text = self.extract_cross_block_selection_text(cross, cx)?;
        (!text.is_empty()).then(|| count_characters(&text))
    }

    fn extract_cross_block_selection_text(
        &self,
        selection: &CrossBlockSelection,
        cx: &App,
    ) -> Option<String> {
        if self.tree.is_virtual() {
            return self.extract_virtual_cross_block_selection_text(selection, cx);
        }
        let visible = self.visible_blocks_after_folds(cx);
        let anchor_idx = visible
            .iter()
            .position(|item| item.entity.entity_id() == selection.anchor_block)?;
        let head_idx = visible
            .iter()
            .position(|item| item.entity.entity_id() == selection.head_block)?;
        let (start_idx, start_off, end_idx, end_off) = if anchor_idx <= head_idx {
            (
                anchor_idx,
                selection.anchor_offset,
                head_idx,
                selection.head_offset,
            )
        } else {
            (
                head_idx,
                selection.head_offset,
                anchor_idx,
                selection.anchor_offset,
            )
        };
        if start_idx == end_idx {
            let text = visible[start_idx]
                .entity
                .read(cx)
                .selectable_clean_text()
                .to_owned();
            let lo = clamp_char_boundary(&text, start_off.min(end_off));
            let hi = clamp_char_boundary(&text, start_off.max(end_off));
            return (hi > lo).then(|| text[lo..hi].to_owned());
        }
        let mut out = String::new();
        for (idx, item) in visible.iter().enumerate().take(end_idx + 1).skip(start_idx) {
            if idx > start_idx {
                out.push('\n');
            }
            let text = item.entity.read(cx).selectable_clean_text();
            if idx == start_idx {
                let start = clamp_char_boundary(text, start_off);
                out.push_str(&text[start..]);
            } else if idx == end_idx {
                let end = clamp_char_boundary(text, end_off);
                out.push_str(&text[..end]);
            } else {
                out.push_str(text);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub(super) fn block_start_line_zero_based(&self, entity_id: EntityId, cx: &App) -> usize {
        let Some(root_idx) = self.tree.root_index_for_entity(entity_id) else {
            return 0;
        };
        let root_start_byte = self
            .tree
            .cached_root_source_start(root_idx, cx)
            .unwrap_or(0);
        let mut line = self
            .document
            .line_for_offset(root_start_byte as u64)
            .unwrap_or(0) as usize;
        let Some(root_entity) = (if self.tree.is_virtual() {
            self.tree.virtual_materialized_root(root_idx)
        } else {
            self.tree.root_blocks().get(root_idx).cloned()
        }) else {
            return line;
        };
        if root_entity.entity_id() == entity_id {
            return line;
        }
        let visible = self.tree.visible_blocks();
        let Some(root_vis_idx) = self
            .tree
            .visible_index_for_entity_id(root_entity.entity_id())
        else {
            return line;
        };
        let Some(target_vis_idx) = self.tree.visible_index_for_entity_id(entity_id) else {
            return line;
        };
        for item in visible.iter().take(target_vis_idx).skip(root_vis_idx) {
            let text = item.entity.read(cx).display_text();
            line = line.saturating_add(1 + text.bytes().filter(|&b| b == b'\n').count());
        }
        line
    }

    fn sync_document_selection_from_live_line(
        &self,
        zero_based_line: usize,
        col_bytes: usize,
        selection_bytes: usize,
        reversed: bool,
    ) {
        let Some(range) = self.document.line_range(zero_based_line as u64) else {
            return;
        };
        let line_text = self
            .document
            .read_text_range(range.clone())
            .unwrap_or_default();
        let usable_line = line_text.strip_suffix('\n').unwrap_or(&line_text);
        let rel_caret = clamp_char_boundary(usable_line, col_bytes);
        let caret = range.start.saturating_add(rel_caret as u64);
        let selection = if selection_bytes > 0 {
            let rel_other = if reversed {
                clamp_char_boundary(usable_line, rel_caret.saturating_add(selection_bytes))
            } else {
                clamp_char_boundary(usable_line, rel_caret.saturating_sub(selection_bytes))
            };
            let other = range.start.saturating_add(rel_other as u64);
            let lo = caret.min(other);
            let hi = caret.max(other);
            if hi > lo {
                SourceSelection::from_range(lo..hi, reversed)
            } else {
                SourceSelection::collapsed(caret, SourceAffinity::After)
            }
        } else {
            SourceSelection::collapsed(caret, SourceAffinity::After)
        };
        let _ = self.document.set_selection(selection);
    }
}
