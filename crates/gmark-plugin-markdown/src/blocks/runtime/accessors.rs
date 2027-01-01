// @author kongweiguang

//! `[Block]` Basic status query, mode switching, host callback configuration, and coordinate conversion accessors.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Bounds, Context, FocusHandle, Pixels, SharedString};

use super::*;
use crate::markdown::footnote::FootnoteRegistry;
use crate::markdown::image::ImageReferenceDefinitions;
use crate::markdown::link::LinkReferenceDefinitions;
impl Block {
    pub fn kind(&self) -> BlockKind {
        self.record.kind.clone()
    }

    pub fn is_source_raw_mode(&self) -> bool {
        self.edit_mode == EditMode::SourceRaw
    }

    /// Determine whether the heading actually contains foldable content: The heading of a list item
    /// must contain actual sub-blocks. The heading of the list scope body must have subsequent
    /// siblings of the same parent level. The top-level ordinary heading retains its original fold
    /// entry.
    pub fn is_foldable_heading(&self) -> bool {
        match self.record.kind {
            BlockKind::Heading { .. } => {
                if self.list_heading_anchor.is_some() {
                    self.structural_sibling_index + 1 < self.structural_sibling_count
                } else {
                    true
                }
            }
            BlockKind::HeadingListItem { .. } => !self.children.is_empty(),
            _ => false,
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Switch the projection editability, and simultaneously clear any transient edit states that
    /// may remain across modes. In particular, the code language menu and independent link inputs
    /// cannot continue to be modified after the Live entity is converted to Preview.
    pub fn set_read_only(&mut self, read_only: bool) {
        if self.read_only == read_only {
            return;
        }
        self.read_only = read_only;
        self.is_selecting = false;
        if let Some(code) = self.code.as_mut() {
            code.language_is_selecting = false;
            code.language_menu_open = false;
            code.language_marked_range = None;
        }
        self.marked_range = None;
        if let Some(math) = self.math.as_mut() {
            math.marked_range = None;
        }
        if read_only {
            // During the read-only period, it's possible that some events might be missed. After unlocking, the old gestures will no longer be available.
            self.table_column_resize_session = None;
            self.selection_toolbar_link_input = None;
            self.selection_toolbar_link_focus = None;
            self.selection_toolbar_link_range = None;
            self.selection_toolbar_link_had_target = false;
            self.selection_toolbar_overflow_open = false;
            self.selection_toolbar_type_menu_open = false;
            if self.kind() == BlockKind::MermaidBlock {
                self.mermaid_state_mut().view_mode = MermaidViewMode::Preview;
            }
            self.clear_inline_projection();
            self.editor_selection_range = None;
            self.editor_selection_supports_inline_commands = false;
        }
    }

    pub fn take_quote_reparse_requested(&mut self) -> bool {
        let requested = self.quote_reparse_requested;
        self.quote_reparse_requested = false;
        requested
    }

    pub fn take_numbered_list_restart_requested(&mut self) -> bool {
        let requested = self.numbered_list_restart_requested;
        self.numbered_list_restart_requested = false;
        requested
    }

    pub fn set_runtime_context(
        &mut self,
        base_dir: Option<PathBuf>,
        image_reference_definitions: Arc<ImageReferenceDefinitions>,
        link_reference_definitions: Arc<LinkReferenceDefinitions>,
        footnote_registry: Arc<FootnoteRegistry>,
    ) {
        if self.image_base_dir != base_dir {
            self.image_base_dir = base_dir.clone();
        }
        if self.image_reference_definitions != image_reference_definitions {
            self.image_reference_definitions = image_reference_definitions;
        }
        self.sync_link_reference_definitions(link_reference_definitions);
        self.sync_footnote_registry(footnote_registry);
        self.sync_image_runtime();
        self.sync_resource_runtime_without_probe(base_dir);
    }

    pub fn set_document_revision(&mut self, revision: gmark_document::Revision) {
        self.document_revision = revision;
    }

    /// Updates the same context as the legacy/test-friendly setter and starts
    /// the asynchronous filesystem probe when a mounted editor block has a
    /// GPUI context available. Keeping the probe-specific argument out of the
    /// base setter preserves the narrow runtime API used by block tests and
    /// non-mounted callers.
    pub fn set_runtime_context_with_probe(
        &mut self,
        base_dir: Option<PathBuf>,
        image_reference_definitions: Arc<ImageReferenceDefinitions>,
        link_reference_definitions: Arc<LinkReferenceDefinitions>,
        footnote_registry: Arc<FootnoteRegistry>,
        cx: &mut Context<Self>,
    ) {
        self.set_runtime_context(
            base_dir.clone(),
            image_reference_definitions,
            link_reference_definitions,
            footnote_registry,
        );
        self.sync_resource_runtime(base_dir, cx);
    }

    pub fn uses_raw_text_editing(&self) -> bool {
        self.edit_mode.uses_raw_text_editing()
    }

    /// Returns the handle of the focus that is associated with the native text input of the current block.
    pub fn text_input_focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn sync_edit_mode_from_kind(&mut self) {
        if self.table_cell_position.is_some() {
            self.edit_mode = EditMode::RenderedRich;
            return;
        }
        if self.edit_mode != EditMode::SourceRaw {
            if self.kind().is_code_block() {
                self.clear_inline_projection();
            }
            self.edit_mode = EditMode::for_kind(&self.record.kind);
        }
    }

    pub fn display_text(&self) -> &str {
        self.current_cache().visible_text()
    }

    /// Return the source code byte offset that is closest to the window's vertical coordinate, used for Split scrolling anchors.
    pub fn text_offset_for_window_y(&self, window_y: Pixels) -> Option<usize> {
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let relative_y = (window_y - bounds.top()).max(px(0.0));
        let (line_index, _) =
            super::element::wrapped_line_for_y(lines, self.last_line_height, relative_y)?;
        super::element::hard_line_ranges(self.display_text())
            .get(line_index)
            .map(|range| range.start)
    }

    /// Returns the vertical coordinate of the hard line where the source code byte offset is located.
    pub fn window_y_for_text_offset(&self, offset: usize) -> Option<Pixels> {
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let ranges = super::element::hard_line_ranges(self.display_text());
        let (line_index, _) = super::element::line_index_for_offset(&ranges, offset);
        Some(
            bounds.top()
                + super::element::wrapped_line_top(lines, self.last_line_height, line_index),
        )
    }

    /// Cheap clone of the current display text as a `SharedString` (Arc bump)
    /// — avoids a fresh String allocation per render. The cached value is
    /// refreshed by [`Self::refresh_cached_display_text`] whenever the
    /// underlying text might have changed.
    pub fn shared_display_text(&self) -> SharedString {
        self.cached_display_text.clone()
    }

    /// The active line for large files still uses the standard Block input interface. However,
    /// window-level commands must be processed within the host document. Otherwise, after editing
    /// the focused line, functions such as Ctrl+F, Ctrl+G, saving, history management, and page
    /// navigation will lose their functionality.
    pub fn set_host_action_handler(
        &mut self,
        handler: impl Fn(BlockHostAction, &mut Window, &mut App) + 'static,
    ) {
        self.host_action_handler = Some(Rc::new(handler));
    }

    pub fn has_host_action_handler(&self) -> bool {
        self.host_action_handler.is_some()
    }

    pub fn host_action_handler(&self) -> Option<HostActionHandler> {
        self.host_action_handler.clone()
    }

    /// Re-cache the visible text and recalculate the layout content fingerprint when there are actual changes; the selection/caret itself does not change the fingerprint.
    pub(crate) fn refresh_cached_display_text(&mut self) {
        let current = self.current_cache().visible_text();
        if self.cached_display_text.as_ref() != current {
            let next_text = current.to_string();
            let mut hasher = DefaultHasher::new();
            next_text.hash(&mut hasher);
            self.cached_display_text = SharedString::from(next_text);
            self.layout_content_fingerprint = hasher.finish();
            self.cached_line_offsets = None;
        }
    }

    /// Return the layout content fingerprint; it remains stable when there are no changes to the text, allowing for O(1) reuse of the geometric cache key.
    pub(crate) fn layout_content_fingerprint(&self) -> u64 {
        self.layout_content_fingerprint
    }

    /// When reading an anchor, prioritize using the current visible boundary of the code slice, and
    /// then revert to the full entity boundary. This ensures that the giant code can remain
    /// persistent within its block after virtualization, without changing the entire layout where
    /// the caret lands.
    pub(crate) fn reading_bounds(&self) -> Option<Bounds<Pixels>> {
        if self.virtual_slice_active {
            return self.virtual_slice_bounds;
        }
        self.virtual_slice_bounds.or(self.last_bounds)
    }

    /// Read the global hard line and inline ratio corresponding to the vertical coordinate of the
    /// code block window. For slicing, visible slice geometry is used preferentially. When editing
    /// in expanded mode, the entire layout is restored.
    pub(crate) fn reading_code_position_at_y(&self, window_y: Pixels) -> Option<(usize, f32)> {
        if let Some(position) = self
            .virtual_visible_text_slices
            .iter()
            .find_map(|slice| slice.position_at_window_y(window_y))
        {
            return Some(position);
        }
        if self.virtual_slice_active {
            return self
                .virtual_text_slice
                .as_ref()?
                .position_at_window_y(window_y);
        }
        if let Some(slice) = self.virtual_text_slice.as_ref()
            && let Some(position) = slice.position_at_window_y(window_y)
        {
            return Some(position);
        }
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        if window_y < bounds.top() || window_y > bounds.bottom() {
            return None;
        }
        let relative_y = (window_y - bounds.top()).max(px(0.0));
        let (line_index, y_in_line) =
            super::element::wrapped_line_for_y(lines, self.last_line_height, relative_y)?;
        let line = lines.get(line_index)?;
        let height = f32::from(super::element::wrapped_line_height(
            line,
            self.last_line_height,
        ))
        .max(1.0);
        Some((line_index, (f32::from(y_in_line) / height).clamp(0.0, 1.0)))
    }

    /// Convert the hard line numbers into the current window's vertical coordinate, for easy reading and directed navigation.
    pub(crate) fn reading_code_line_y(&self, code_line: usize, progress: f32) -> Option<f32> {
        if let Some(y) = self
            .virtual_visible_text_slices
            .iter()
            .find_map(|slice| slice.window_y_for_code_line(code_line, progress))
        {
            return Some(y);
        }
        if self.virtual_slice_active {
            return self
                .virtual_text_slice
                .as_ref()?
                .window_y_for_code_line(code_line, progress);
        }
        if let Some(slice) = self.virtual_text_slice.as_ref()
            && let Some(y) = slice.window_y_for_code_line(code_line, progress)
        {
            return Some(y);
        }
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let line_index = code_line.min(lines.len().saturating_sub(1));
        let line = lines.get(line_index)?;
        let top = super::element::wrapped_line_top(lines, self.last_line_height, line_index);
        let height = super::element::wrapped_line_height(line, self.last_line_height);
        Some(f32::from(bounds.top() + top) + f32::from(height) * progress.clamp(0.0, 1.0))
    }

    /// Convert the complete text to 0-based code hard lines, based on the UTF-8 byte offsets. This
    /// is used to align the focus line with the actual caret position, while ensuring that the
    /// input/IME always uses global byte coordinates.
    pub(crate) fn code_line_for_byte_offset(&self, offset: usize) -> usize {
        let text = self.display_text();
        let mut clamped = offset.min(text.len());
        while clamped > 0 && !text.is_char_boundary(clamped) {
            clamped -= 1;
        }
        if let Some(offsets) = self.cached_line_offsets.as_ref() {
            return offsets
                .partition_point(|start| *start <= clamped)
                .saturating_sub(1);
        }
        text.as_bytes()[..clamped]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count()
    }

    /// Prefer using the IME to pre-edit the selection; otherwise, use the global byte position of the caret for the block selection.
    pub(crate) fn input_cursor_byte_offset(&self) -> usize {
        self.ime_render_selection(&crate::blocks::BlockImeCompositionOwner::BlockText)
            .map(|(range, reversed)| if reversed { range.start } else { range.end })
            .unwrap_or_else(|| self.cursor_offset())
    }

    /// Return the starting byte of each hard constraint in the code block. This is only performed once when slicing occurs for the first time after changes to the main text, to avoid repeating the same visible slice O(N) times.
    pub(crate) fn ensure_line_offsets(&mut self) -> Arc<Vec<usize>> {
        if let Some(cached) = &self.cached_line_offsets {
            return Arc::clone(cached);
        }
        let mut offsets = vec![0usize];
        for (index, ch) in self.display_text().char_indices() {
            if ch == '\n' {
                offsets.push(index + 1);
            }
        }
        let offsets = Arc::new(offsets);
        self.cached_line_offsets = Some(Arc::clone(&offsets));
        offsets
    }

    /// The row plan only determines whether to split the data into multiple pieces, without copying the actual content of the rows.
    pub(crate) fn code_line_count(&mut self) -> usize {
        self.ensure_line_offsets().len()
    }

    /// Return the source code byte range corresponding to the hard-line half-open interval. The line wrap at the end is not included in the sliced text, to avoid adding an extra blank line in the sliced text.
    pub(crate) fn code_line_byte_range(
        &mut self,
        lines: std::ops::Range<usize>,
    ) -> std::ops::Range<usize> {
        let offsets = self.ensure_line_offsets();
        let text = self.display_text();
        let start = offsets.get(lines.start).copied().unwrap_or(text.len());
        let mut end = if lines.end >= offsets.len() {
            text.len()
        } else {
            offsets[lines.end]
        };
        if end > start && text.as_bytes().get(end.saturating_sub(1)) == Some(&b'\n') {
            end -= 1;
        }
        start..end.max(start)
    }

    /// Record the entity ID of the view being used, ensuring that `QuoteGroupEdgeStore` is read in a pane-based manner.
    pub(crate) fn set_quote_edge_owner(&mut self, owner: EntityId) {
        self.quote_edge_owner = Some(owner);
    }

    /// Read-only access to the code block is available during sparse runtime (non-code block returns `None`).
    pub(crate) fn code_state(&self) -> Option<&CodeBlockState> {
        self.code.as_deref()
    }

    /// Initialize and return a variable reference of the code block in a sparse running state as needed.
    pub(crate) fn code_state_mut(&mut self) -> &mut CodeBlockState {
        self.code.get_or_insert_with(Box::default)
    }

    /// Read-only access formula operates in a sparse mode (normal text blocks are returned with `None`).
    pub(crate) fn math_state(&self) -> Option<&MathBlockState> {
        self.math.as_deref()
    }

    /// The read-only function returns information related to the current structured formula editing session (used for accessibility and integration testing purposes).
    pub fn math_edit_session(&self) -> Option<&crate::math_edit::MathEditSession> {
        self.math_state().and_then(|m| m.edit_session.as_ref())
    }

    /// The read-only function returns the editing range of the formula within the current line (for integration testing verification).
    pub fn math_edit_inline_range(&self) -> Option<&Range<usize>> {
        self.math_state().and_then(|m| m.edit_inline_range.as_ref())
    }

    /// Return the last layout boundary of the compact LaTeX source code input box in read-only mode.
    pub fn math_source_last_bounds(&self) -> Option<Bounds<Pixels>> {
        self.math_state().and_then(|m| m.source_last_bounds)
    }

    /// Returns the current selection range of the compact LaTeX source code input box, with the result being read-only.
    pub fn math_source_selected_range(&self) -> Range<usize> {
        self.math_state()
            .map_or(0..0, |m| m.source_selected_range.clone())
    }

    /// Read-only return the last layout boundary of the code block language input box.
    pub fn code_language_last_bounds(&self) -> Option<Bounds<Pixels>> {
        self.code_state().and_then(|c| c.language_last_bounds)
    }

    /// Returns the current selection range in the code block language input box, with the value being read-only.
    pub fn code_language_selected_range(&self) -> Range<usize> {
        self.code_state()
            .map_or(0..0, |c| c.language_selected_range.clone())
    }

    /// Initialize and return a variable reference of the formula in a sparse operating state as needed.
    pub(crate) fn math_state_mut(&mut self) -> &mut MathBlockState {
        self.math.get_or_insert_with(Box::default)
    }

    /// Determine whether the input field for the code block language has focus. If no handle is assigned, directly return `false`.
    pub(crate) fn is_code_language_focused(&self, window: &Window) -> bool {
        self.code_state()
            .and_then(|code| code.language_focus_handle.as_ref())
            .is_some_and(|handle| handle.is_focused(window))
    }

    /// Assign the focus of the code block input box to the appropriate handle, thereby avoiding additional allocation costs for regular paragraphs/list entities.
    pub(crate) fn ensure_code_language_focus_handle(
        &mut self,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.code_state_mut()
            .language_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Copy the code block with the focus of the handle, as needed.
    pub(crate) fn ensure_code_copy_focus_handle(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.code_state_mut()
            .copy_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Distribute the code block horizontally according to needs, while keeping the handle intact.
    pub(crate) fn ensure_code_horizontal_scroll_handle(&mut self) -> ScrollHandle {
        self.code_state_mut()
            .horizontal_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }

    /// Determine whether the two-dimensional formula structure surface has a focus; return `false` directly if no handle is assigned.
    pub fn is_math_structure_focused(&self, window: &Window) -> bool {
        self.math_state()
            .and_then(|math| math.structure_focus_handle.as_ref())
            .is_some_and(|handle| handle.is_focused(window))
    }

    /// Determine whether the compact LaTeX source code surface has a focus; return `false` directly if no handle is assigned.
    pub fn is_math_source_focused(&self, window: &Window) -> bool {
        self.math_state()
            .and_then(|math| math.source_focus_handle.as_ref())
            .is_some_and(|handle| handle.is_focused(window))
    }

    /// The handle of the allocated compact LaTeX source code focus is returned for integration testing to check the focus status.
    pub fn math_source_focus_handle(&self) -> Option<FocusHandle> {
        self.math_state()
            .and_then(|math| math.source_focus_handle.clone())
    }

    /// Assign the handle of the two-dimensional formula structure to the focus as needed, so that ordinary text blocks do not have to bear the overhead of GPUI handle assignment.
    pub(crate) fn ensure_math_structure_focus_handle(
        &mut self,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.math_state_mut()
            .structure_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Assign compact LaTeX source code to the focus as needed.
    pub(crate) fn ensure_math_source_focus_handle(
        &mut self,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.math_state_mut()
            .source_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Assign the handle for the two-dimensional formula stage scrolling as needed.
    pub(crate) fn ensure_math_visual_scroll_handle(&mut self) -> ScrollHandle {
        self.math_state_mut()
            .visual_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }

    /// Assign the handle for Mermaid preview scrolling as needed.
    pub(crate) fn ensure_mermaid_preview_scroll_handle(&mut self) -> ScrollHandle {
        self.mermaid_state_mut()
            .preview_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }

    /// Assign the focus to the heading fold button according to needs.
    pub(crate) fn ensure_fold_focus_handle(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.fold_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Assign resources as needed. Scroll the menu with the handle.
    pub(crate) fn ensure_slash_menu_scroll_handle(&mut self) -> ScrollHandle {
        self.slash_menu_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }
}
