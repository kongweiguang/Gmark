// @author kongweiguang

//! Interactive UI state for the CSV/TSV virtualized table subdomain.
//!
//! Uses `gmark_ui::text::TextInput` for the filter bar and inline cell editor (zero `Entity<Block>`),
//! preserves RFC 4180 multiline cell content losslessly (`sanitize_newlines: false`), bounds large
//! CSV reads with `MAX_PROJECTION_READ_BYTES`, and scrolls to active find matches.

use std::sync::{Arc, Mutex};

use gmark_document_core::DocumentSnapshot;
use gmark_paged_document::{DelimitedIndex, SearchCancellation};
use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::text::{TextInput, TextInputOptions, TextInputSlot};
use gmark_ui::theme::ThemeManager;
use gpui::{
    App, AppContext as _, Bounds, Entity, Focusable as _, Pixels, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, prelude::*, px, svg,
};

use crate::i18n;
use crate::projections::MAX_PROJECTION_READ_BYTES;

use super::model::{ColumnSort, PreparedTabularEdit, TabularCellCoord, TabularModel};

const ICON_SEARCH: &str = "icon/ui/search.svg";
const READ_CHUNK_BYTES: u64 = 64 * 1024;

/// Outcome of validating an active CSV/TSV inline cell edit before source writeback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreparedTabularOutcome {
    Apply(PreparedTabularEdit),
    Unchanged,
    Rejected,
}

/// Active column-width resize drag state captured by the window-level drag backdrop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColumnResizeDrag {
    pub column: usize,
    pub start_x: f32,
    pub start_width: f32,
}

/// Active horizontal scrollbar thumb drag state captured by the window-level drag backdrop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HorizontalScrollDrag {
    pub start_x: f32,
    pub start_scroll_x: f32,
    pub track_width: f32,
    pub thumb_width: f32,
    pub max_scroll_x: f32,
}

/// Interactive state container owned by `StructuredSurfaceView` for CSV/TSV documents.
pub struct TabularState {
    pub model: TabularModel,
    pub scroll_handle: UniformListScrollHandle,
    pub filter_input: Entity<TextInput>,
    pub cell_input: Entity<TextInput>,
    pub selected_cell: Option<TabularCellCoord>,
    pub editing_cell: Option<TabularCellCoord>,
    pub editing_original: Option<String>,
    pub last_header_click_prev_sort: Option<(usize, Option<ColumnSort>)>,
    pub column_resize_drag: Option<ColumnResizeDrag>,
    pub hscroll_drag: Option<HorizontalScrollDrag>,
    pub last_text_size: f32,
    pub active_match: usize,
    pub truncated: bool,
    pub error: Option<SharedString>,
    pub viewport_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
}

impl TabularState {
    /// Initializes a new [`TabularState`] for `delimiter` (`b','` or `b'\t'`).
    pub fn new(delimiter: u8, cx: &mut App) -> Self {
        let placeholder = i18n::tabular_filter_placeholder(cx);
        let filter_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder,
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_slot(
                Some(TextInputSlot::Element(Arc::new(|_window, cx| {
                    let icon_color = cx
                        .global::<ThemeManager>()
                        .current_arc()
                        .colors
                        .workbench
                        .icon;
                    svg()
                        .path(ICON_SEARCH)
                        .size(px(13.0))
                        .text_color(icon_color)
                        .into_any_element()
                }))),
                cx,
            );
            input
        });
        // Disable newline sanitization so RFC 4180 multiline cells are never silently corrupted
        // into spaces when opened for inline editing.
        let cell_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: "".into(),
                    monospace: true,
                    select_all_on_focus: true,
                    sanitize_newlines: false,
                    ..TextInputOptions::default()
                },
            )
        });
        Self {
            model: TabularModel::new(delimiter),
            scroll_handle: UniformListScrollHandle::new(),
            filter_input,
            cell_input,
            selected_cell: Some(TabularCellCoord {
                record: Some(0),
                column: 0,
            }),
            editing_cell: None,
            editing_original: None,
            last_header_click_prev_sort: None,
            column_resize_drag: None,
            hscroll_drag: None,
            last_text_size: 16.0,
            active_match: 0,
            truncated: false,
            error: None,
            viewport_bounds: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns the most recently measured panel width in pixels, or `0.0` before the first draw.
    #[must_use]
    pub fn measured_viewport_width(&self) -> f32 {
        self.viewport_bounds
            .lock()
            .ok()
            .and_then(|b| *b)
            .map_or(0.0, |b| f32::from(b.size.width))
    }

    /// Refreshes locale-sensitive placeholders when the global UI language changes.
    pub fn sync_localized_placeholders(&self, cx: &mut App) {
        let placeholder = i18n::tabular_filter_placeholder(cx);
        self.filter_input
            .update(cx, |input, cx| input.set_placeholder(placeholder, cx));
    }

    /// Synchronizes the visible column window width against the latest measured panel bounds.
    pub fn sync_viewport_column_window_for_font(&mut self, text_size: f32) -> bool {
        if text_size.is_finite() {
            self.last_text_size = text_size.clamp(10.0, 40.0);
        }
        let width = self.measured_viewport_width();
        if width > 1.0 {
            return self
                .model
                .sync_viewport_width_for_font(width, self.last_text_size);
        }
        false
    }

    /// Synchronizes the visible column window width against default typography.
    pub fn sync_viewport_column_window(&mut self) -> bool {
        self.sync_viewport_column_window_for_font(16.0)
    }

    /// Rebuilds the underlying `DelimitedIndex` from a bounded prefix (`MAX_PROJECTION_READ_BYTES`)
    /// of the shared document so multi-gigabyte Paged CSV files never OOM the UI thread.
    pub fn rebuild_from_document(&mut self, document: &SharedSourceDocument) {
        let len = document.len();
        let capped_len = len.min(MAX_PROJECTION_READ_BYTES);
        self.truncated = len > MAX_PROJECTION_READ_BYTES;

        let mut bytes = Vec::with_capacity(capped_len as usize);
        let mut cursor = 0u64;
        while cursor < capped_len {
            let next = cursor.saturating_add(READ_CHUNK_BYTES).min(capped_len);
            match document.read_range(cursor..next) {
                Ok(chunk) => bytes.extend_from_slice(&chunk),
                Err(err) => {
                    self.error = Some(err.to_string().into());
                    return;
                }
            }
            cursor = next;
        }
        if self.truncated {
            truncate_bounded_delimited_bytes(&mut bytes);
        }

        // Clear any open inline edit draft or active drag because the underlying index is replaced.
        self.editing_cell = None;
        self.editing_original = None;
        self.column_resize_drag = None;
        self.hscroll_drag = None;

        let arc: Arc<[u8]> = bytes.into();
        match self.model.rebuild_from_bytes(arc) {
            Ok(()) => {
                self.error = None;
                self.clamp_selection_to_bounds();
            }
            Err(err) => self.error = Some(err.into()),
        }
    }

    /// Apply a `DelimitedIndex` pre-built on a background thread and reset stale inline editing and drag sessions.
    pub(crate) fn apply_rebuilt_index(
        &mut self,
        index: DelimitedIndex,
        bom_offset: u64,
        truncated: bool,
    ) {
        self.truncated = truncated;
        self.editing_cell = None;
        self.editing_original = None;
        self.column_resize_drag = None;
        self.hscroll_drag = None;
        self.model.apply_rebuilt_index(index, bom_offset);
        self.error = None;
        self.clamp_selection_to_bounds();
    }

    /// Apply error information produced during synchronous or background table index rebuilds.
    pub(crate) fn apply_rebuild_error(&mut self, err: String) {
        self.error = Some(err.into());
    }

    fn clamp_selection_to_bounds(&mut self) {
        let cols = self.model.column_count();
        let rows = self.model.total_record_count();
        if cols == 0 {
            self.selected_cell = None;
            return;
        }
        if let Some(sel) = self.selected_cell {
            let col = sel.column.min(cols.saturating_sub(1));
            let record = match sel.record {
                None if self.model.has_headers => None,
                None => (rows > 0).then_some(0),
                Some(rec) if rec < rows => Some(rec),
                Some(_) if rows > 0 => Some(rows.saturating_sub(1)),
                Some(_) if self.model.has_headers => None,
                Some(_) => {
                    self.selected_cell = None;
                    return;
                }
            };
            self.selected_cell = Some(TabularCellCoord {
                record,
                column: col,
            });
        }
    }

    /// Starts inline editing on `target` cell if the document is writable.
    pub fn begin_cell_edit(
        &mut self,
        target: TabularCellCoord,
        read_only: bool,
        window: Option<&mut Window>,
        cx: &mut App,
    ) -> bool {
        if read_only {
            self.error = Some(i18n::tabular_read_only_error(cx));
            return false;
        }
        if target.record.is_none() && !self.model.has_headers {
            return false;
        }
        let initial = self.model.cell_value(target).unwrap_or_default();
        self.selected_cell = Some(target);
        self.editing_cell = Some(target);
        self.editing_original = Some(initial.clone());
        self.error = None;
        self.cell_input.update(cx, |input, cx| {
            input.set_text_silent(initial, cx);
        });
        if let Some(window) = window {
            let handle = self.cell_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        true
    }

    /// Validates and prepares the active inline cell edit for unified `SourceSurfaceView` writeback.
    ///
    /// Returns [`PreparedTabularOutcome::Unchanged`] when the cell was unchanged.
    pub fn prepare_cell_edit(
        &mut self,
        document: &SharedSourceDocument,
        read_only: bool,
        cx: &App,
    ) -> PreparedTabularOutcome {
        let Some(target) = self.editing_cell else {
            return PreparedTabularOutcome::Unchanged;
        };
        if read_only {
            self.error = Some(i18n::tabular_read_only_error(cx));
            self.editing_cell = None;
            self.editing_original = None;
            return PreparedTabularOutcome::Rejected;
        }
        let value = self.cell_input.read(cx).text().to_owned();
        if self.editing_original.as_deref() == Some(value.as_str()) {
            self.editing_cell = None;
            self.editing_original = None;
            self.error = None;
            return PreparedTabularOutcome::Unchanged;
        }
        match self.model.prepare_cell_edit(document, target, value) {
            Ok(Some(prepared)) => PreparedTabularOutcome::Apply(prepared),
            Ok(None) => {
                self.editing_cell = None;
                self.editing_original = None;
                self.error = None;
                PreparedTabularOutcome::Unchanged
            }
            Err(err) => {
                self.error = Some(err.into());
                PreparedTabularOutcome::Rejected
            }
        }
    }

    /// Marks a prepared edit as applied after `SourceSurfaceView::replace_document_range` succeeded.
    pub fn finish_committed_edit(&mut self, edit: &PreparedTabularEdit) {
        self.model.record_committed_edit(edit);
        self.editing_cell = None;
        self.editing_original = None;
        self.error = None;
    }

    /// Commits the currently active inline cell edit directly to `document` via source `Transaction`.
    pub fn commit_cell_edit(
        &mut self,
        document: &SharedSourceDocument,
        read_only: bool,
        cx: &App,
    ) -> bool {
        let PreparedTabularOutcome::Apply(prepared) =
            self.prepare_cell_edit(document, read_only, cx)
        else {
            return false;
        };
        match document.replace_range(
            prepared.document_range.clone(),
            prepared.replacement.clone(),
        ) {
            Ok(_) => {
                self.finish_committed_edit(&prepared);
                true
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
                false
            }
        }
    }

    /// Cancels inline cell editing without modifying the document.
    pub fn cancel_cell_edit(&mut self) {
        self.editing_cell = None;
        self.editing_original = None;
    }

    /// Applies a filter query, resets the active match index, and scrolls to the first match.
    pub fn set_filter_query(&mut self, query: String) {
        let col = self.model.filter_column;
        self.model.set_filter(query, col);
        self.active_match = 0;
        if let Some(first) = self.model.search_matches.first().copied() {
            self.reveal_cell(first);
        }
    }

    /// Advances to the next matching cell in the table and scrolls it into view.
    pub fn find_next(&mut self) {
        if self.model.search_matches.is_empty() {
            return;
        }
        self.active_match = (self.active_match + 1) % self.model.search_matches.len();
        if let Some(coord) = self.model.search_matches.get(self.active_match).copied() {
            self.reveal_cell(coord);
        }
    }

    /// Moves to the previous matching cell in the table and scrolls it into view.
    pub fn find_previous(&mut self) {
        if self.model.search_matches.is_empty() {
            return;
        }
        self.active_match = if self.active_match == 0 {
            self.model.search_matches.len().saturating_sub(1)
        } else {
            self.active_match - 1
        };
        if let Some(coord) = self.model.search_matches.get(self.active_match).copied() {
            self.reveal_cell(coord);
        }
    }

    /// Selects `coord`, scrolls its column smoothly into view, and scrolls vertically.
    pub fn reveal_cell(&mut self, coord: TabularCellCoord) {
        self.selected_cell = Some(coord);
        let viewport = self.measured_viewport_width();
        let text_size = self.last_text_size;
        if viewport > 1.0 {
            self.model
                .ensure_column_visible_in_viewport(coord.column, viewport, text_size);
        } else {
            self.model.ensure_column_visible(coord.column);
        }
        if let Some(rec) = coord.record
            && let Some(display_row) = self.model.display_row_for_record(rec)
        {
            self.scroll_handle
                .scroll_to_item(display_row, ScrollStrategy::Center);
        }
    }

    /// Computes the next or previous logical cell coordinate for `Tab` / `Shift+Tab` stepping.
    #[must_use]
    pub fn adjacent_cell(
        &self,
        current: TabularCellCoord,
        forward: bool,
    ) -> Option<TabularCellCoord> {
        self.model.adjacent_cell(current, forward)
    }

    /// Returns whether `coord` is highlighted by the current filter/find query (`Some(is_active)`).
    #[must_use]
    pub fn cell_match_highlight(&self, coord: TabularCellCoord) -> Option<bool> {
        let active = self.model.search_matches.get(self.active_match).copied();
        self.model
            .search_matches
            .contains(&coord)
            .then(|| active == Some(coord))
    }

    /// Returns `true` when either the filter input or inline cell input has an active IME session.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        self.filter_input.read(cx).has_ime_composition()
            || self.cell_input.read(cx).has_ime_composition()
    }
}

/// Aligns a truncated delimited-table prefix buffer to a safe record or UTF-8 character boundary.
///
/// Prefers the last `\n`, falls back to the last `\r` for CR-only files, and otherwise trims any
/// trailing incomplete UTF-8 multi-byte sequence so subsequent edits never slice inside a code point.
pub fn truncate_bounded_delimited_bytes(bytes: &mut Vec<u8>) {
    if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
        bytes.truncate(last_nl + 1);
        return;
    }
    if let Some(last_cr) = bytes.iter().rposition(|&b| b == b'\r') {
        bytes.truncate(last_cr + 1);
        return;
    }
    let mut start = bytes.len().saturating_sub(4);
    while start < bytes.len() && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start += 1;
    }
    if let Err(err) = std::str::from_utf8(&bytes[start..])
        && err.error_len().is_none()
    {
        bytes.truncate(start + err.valid_up_to());
    }
}

/// Read a bounded CSV/TSV byte prefix in chunks from an immutable document snapshot (safe on background threads, responsive to cancellation).
pub(crate) fn read_bounded_bytes_from_snapshot(
    snapshot: &dyn DocumentSnapshot,
    cancel: &SearchCancellation,
) -> Result<(Arc<[u8]>, bool), String> {
    let len = snapshot.len();
    let capped_len = len.min(MAX_PROJECTION_READ_BYTES);
    let truncated = len > MAX_PROJECTION_READ_BYTES;
    let mut bytes = Vec::with_capacity(capped_len as usize);
    let mut cursor = 0u64;
    while cursor < capped_len {
        if cancel.is_cancelled() {
            return Err("cancelled".to_owned());
        }
        let next = cursor.saturating_add(READ_CHUNK_BYTES).min(capped_len);
        let chunk = snapshot
            .read_range(cursor..next)
            .map_err(|err| err.to_string())?;
        bytes.extend_from_slice(&chunk);
        cursor = next;
    }
    if truncated {
        truncate_bounded_delimited_bytes(&mut bytes);
    }
    Ok((bytes.into(), truncated))
}
