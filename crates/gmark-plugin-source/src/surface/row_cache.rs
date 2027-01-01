// @author kongweiguang

//! Bounded logical-row decoding, O(1) LRU row cache, `SourceLine` mounting, and invalidation.

use std::collections::HashMap;
use std::sync::Arc;

use gmark_ui::text::{SourceLayoutIdentity, SourceLine, SourceLineEvent};
use gpui::{AppContext as _, Context, Entity};

use crate::highlight::highlight_language_key;
use crate::window::{BoundedLineWindow, MAX_SOURCE_CACHED_ROWS, read_bounded_line_window};

use super::SourceSurfaceView;

struct CacheSlot {
    key: usize,
    value: Arc<BoundedLineWindow>,
    prev: Option<usize>,
    next: Option<usize>,
}

/// A `O(1)` sized LRU row window cache based on an index-based doubly linked list.
///
/// In the old implementation, `BTreeMap::keys().next()` was used to eliminate the smallest line
/// number. When scrolling up, each insertion would remove the row above the just-read viewport,
/// causing jitter (BUG-041). In this new implementation, there are zero occurrences of `unsafe` and
/// zero heap allocations. Additionally, `&self` is kept as a read-only resource for use in snapshot
/// creation and other read-only operations.
pub(crate) struct RowWindowCache {
    capacity: usize,
    map: HashMap<usize, usize>,
    slots: Vec<CacheSlot>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl RowWindowCache {
    /// Create a cache with the specified capacity; when the capacity is 0, it safely degrades to no caching.
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            map: HashMap::with_capacity(capacity),
            slots: Vec::with_capacity(capacity),
            head: None,
            tail: None,
        }
    }

    /// Read-only query cache (does not change the LRU order), used by the `&self` caller.
    #[inline]
    pub(super) fn get(&self, line: &usize) -> Option<&Arc<BoundedLineWindow>> {
        let &index = self.map.get(line)?;
        self.slots.get(index).map(|slot| &slot.value)
    }

    /// Query the cache and elevate the hit nodes to the end of the MRU queue (`O(1)`).
    #[inline]
    pub(super) fn get_touch(&mut self, line: usize) -> Option<Arc<BoundedLineWindow>> {
        let &index = self.map.get(&line)?;
        self.move_to_tail(index);
        self.slots.get(index).map(|slot| Arc::clone(&slot.value))
    }

    /// Insert or update `line` and set it to MRU; reuse LRU slots when they are full, to avoid additional allocation and jitter caused by the smallest row number.
    pub(super) fn insert(&mut self, line: usize, value: Arc<BoundedLineWindow>) {
        if self.capacity == 0 {
            return;
        }
        if let Some(&index) = self.map.get(&line) {
            if let Some(slot) = self.slots.get_mut(index) {
                slot.value = value;
            }
            self.move_to_tail(index);
            return;
        }
        if self.slots.len() < self.capacity {
            let index = self.slots.len();
            let prev = self.tail;
            self.slots.push(CacheSlot {
                key: line,
                value,
                prev,
                next: None,
            });
            if let Some(tail_idx) = prev
                && let Some(tail_slot) = self.slots.get_mut(tail_idx)
            {
                tail_slot.next = Some(index);
            } else {
                self.head = Some(index);
            }
            self.tail = Some(index);
            self.map.insert(line, index);
            return;
        }
        let Some(evict_idx) = self.head else {
            return;
        };
        let old_key = match self.slots.get_mut(evict_idx) {
            Some(slot) => {
                let prev_key = slot.key;
                slot.key = line;
                slot.value = value;
                prev_key
            }
            None => return,
        };
        self.map.remove(&old_key);
        self.map.insert(line, evict_idx);
        self.move_to_tail(evict_idx);
    }

    /// Clear all cache slots and indexes, while retaining the underlying capacity to reduce subsequent reallocation efforts.
    pub(super) fn clear(&mut self) {
        self.map.clear();
        self.slots.clear();
        self.head = None;
        self.tail = None;
    }

    /// Returns the number of current cache entries.
    #[inline]
    pub(super) fn len(&self) -> usize {
        self.map.len()
    }

    /// Returns the minimum and maximum line numbers in the current cache (used for caching the width of horizontal scrolling).
    pub(super) fn key_bounds(&self) -> (Option<usize>, Option<usize>) {
        let mut min_key: Option<usize> = None;
        let mut max_key: Option<usize> = None;
        for slot in &self.slots {
            min_key = Some(min_key.map_or(slot.key, |current| current.min(slot.key)));
            max_key = Some(max_key.map_or(slot.key, |current| current.max(slot.key)));
        }
        (min_key, max_key)
    }

    /// Iterate through all the row window values in the current cache.
    #[inline]
    pub(super) fn values(&self) -> impl Iterator<Item = &Arc<BoundedLineWindow>> {
        self.slots.iter().map(|slot| &slot.value)
    }

    /// Remove an existing slot and attach it to the end of the MRU queue; return directly if it is already at the end of the queue.
    fn move_to_tail(&mut self, index: usize) {
        if self.tail == Some(index) {
            return;
        }
        let (prev, next) = match self.slots.get(index) {
            Some(slot) => (slot.prev, slot.next),
            None => return,
        };
        match prev {
            Some(prev_idx) => {
                if let Some(prev_slot) = self.slots.get_mut(prev_idx) {
                    prev_slot.next = next;
                }
            }
            None => self.head = next,
        }
        if let Some(next_idx) = next
            && let Some(next_slot) = self.slots.get_mut(next_idx)
        {
            next_slot.prev = prev;
        }
        let old_tail = self.tail;
        if let Some(tail_idx) = old_tail
            && let Some(tail_slot) = self.slots.get_mut(tail_idx)
        {
            tail_slot.next = Some(index);
        } else {
            self.head = Some(index);
        }
        if let Some(slot) = self.slots.get_mut(index) {
            slot.prev = old_tail;
            slot.next = None;
        }
        self.tail = Some(index);
    }
}

impl SourceSurfaceView {
    /// Decodes (or fetches cached) bounded window for logical `line`.
    pub fn ensure_row_window(&mut self, line: usize) -> Option<Arc<BoundedLineWindow>> {
        if let Some(existing) = self.row_cache.get_touch(line) {
            return Some(existing);
        }
        let window =
            read_bounded_line_window(&self.document, line as u64, self.source_window_start)
                .ok()
                .flatten()?;
        let arc = Arc::new(window);
        self.row_cache.insert(line, Arc::clone(&arc));
        Some(arc)
    }

    /// Mounts or refreshes the `Entity<SourceLine>` backing logical `line`.
    ///
    /// Existing IME compositions win over stale text sync; layout identity and revision checks
    /// prevent a late row event from writing an old snapshot into a newer shared document.
    pub(super) fn ensure_row_line(
        &mut self,
        line: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SourceLine>> {
        let window_row = self.ensure_row_window(line)?;
        let identity = SourceLayoutIdentity {
            document_epoch: self.document_epoch,
            document_revision: self.document.revision(),
            source_range: window_row.content_range.clone(),
            column_window_start: self.source_window_start,
            show_line_endings: self.show_line_endings,
        };
        let lang_key = highlight_language_key(self.source_language);
        let (syntax_ctx, syntax_spans) = self.highlight.line_highlight(line);
        let read_only = self.is_read_only();
        let soft_wrap = self.soft_wrap_enabled();

        if let Some(existing) = self.row_lines.get(&line).cloned() {
            let had_ime_conflict = {
                let source_line = existing.read(cx);
                source_line.text() != window_row.text.as_ref() && source_line.has_ime_composition()
            };
            let window_text = window_row.text.clone();
            self.suppress_line_edit_sync = true;
            existing.update(cx, |source_line, cx| {
                if had_ime_conflict {
                    source_line.reject_ime_conflict(cx);
                }
                source_line.set_layout_identity(identity);
                source_line.set_read_only(read_only);
                source_line.set_soft_wrap(soft_wrap, cx);
                source_line.set_syntax_highlight(lang_key, syntax_ctx, syntax_spans, cx);
                let needs_text_sync = source_line.text() != window_text.as_ref()
                    && (had_ime_conflict || !source_line.has_ime_composition());
                if needs_text_sync {
                    let old_len = source_line.text().len();
                    let cur = source_line.selected_range();
                    source_line.replace_text_in_visible_range(
                        0..old_len,
                        window_text.as_ref(),
                        Some(cur),
                        false,
                        cx,
                    );
                }
            });
            self.suppress_line_edit_sync = false;
            return Some(existing);
        }

        let initial_text = window_row.text.to_string();
        let entity = cx.new(|cx| {
            let mut source_line = SourceLine::new(initial_text, cx);
            source_line.set_inherit_host_font(true);
            source_line.set_layout_identity(identity);
            source_line.set_read_only(read_only);
            source_line.set_soft_wrap(soft_wrap, cx);
            source_line.set_syntax_highlight(lang_key, syntax_ctx, syntax_spans, cx);
            source_line
        });

        let weak_self = cx.weak_entity();
        let weak_self_drag = cx.weak_entity();
        entity.update(cx, |source_line, _| {
            source_line.set_host_action_handler(move |action, window, cx| {
                let _ = weak_self.update(cx, |view, cx| {
                    view.handle_line_host_action(line, action, window, cx);
                });
            });
            source_line.set_pointer_drag_handler(move |event, window, cx| {
                let _ = weak_self_drag.update(cx, |view, cx| {
                    view.handle_line_pointer_drag(line, event, window, cx);
                });
            });
        });

        let sub = cx.subscribe(&entity, move |this, _, event: &SourceLineEvent, cx| {
            this.handle_line_event(line, event, cx);
        });
        self.row_lines.insert(line, entity.clone());
        self.row_subscriptions.insert(line, sub);
        Some(entity)
    }

    /// Completely clear the row cache and all derived caches that depend on revision/language/syntactic states.
    pub(super) fn invalidate_row_cache(&mut self) {
        self.row_cache.clear();
        self.h_width_cache_key = None;
        self.reading_aids_key = None;
        self.highlight.invalidate();
        self.invalidate_symbols();
    }

    /// Only the lexical checkpoints after `dirty_line` are disabled, to avoid full prefix scanning for large files.
    pub(super) fn invalidate_row_cache_from_line(&mut self, dirty_line: usize) {
        self.row_cache.clear();
        self.h_width_cache_key = None;
        self.reading_aids_key = None;
        self.highlight.invalidate_from_line(dirty_line);
        self.invalidate_symbols();
    }

    /// Refresh the row window and symbol cache, but retain the lexical checkpoints for scrolling/language-specific saving purposes. This ensures that the text remains unchanged during path reuse.
    pub(super) fn invalidate_row_cache_keep_checkpoints(&mut self) {
        self.row_cache.clear();
        self.h_width_cache_key = None;
        self.reading_aids_key = None;
        self.highlight.invalidate_window();
        self.invalidate_symbols();
    }
}

/// Construct the default capacity of `RowWindowCache`, to avoid repeated reference to the constant at the call site.
pub(super) fn new_row_window_cache() -> RowWindowCache {
    RowWindowCache::new(MAX_SOURCE_CACHED_ROWS)
}

#[cfg(test)]
#[path = "../../tests/unit/surface_row_cache.rs"]
mod tests;
