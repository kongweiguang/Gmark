// @author kongweiguang

//! Backend-agnostic CSV/TSV index, sliding row/column window, header toggle, and session layout.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;

use gmark_document_core::DEFAULT_DELIMITED_COLUMN_WINDOW;
use gmark_paged_document::{DelimitedIndex, DelimitedIndexOptions, SearchCancellation};
use serde::{Deserialize, Serialize};

pub use super::query::{PreparedTabularEdit, compare_cell_values, delimited_record_terminator};

/// Default visible column window width for wide CSV/TSV files.
pub const DEFAULT_COLUMN_WINDOW: usize = DEFAULT_DELIMITED_COLUMN_WINDOW;
/// Minimum allowed user-configured column width in pixels.
pub const MIN_COLUMN_WIDTH: f32 = 64.0;
/// Maximum allowed user-configured column width in pixels.
pub const MAX_COLUMN_WIDTH: f32 = 640.0;
/// Upper bound applied when auto-fitting a column from sampled cell content.
pub const AUTO_FIT_MAX_COLUMN_WIDTH: f32 = 480.0;
pub(super) const MAX_FILTER_RESULTS: usize = 50_000;
pub(super) const MAX_SORTABLE_ROWS: u64 = 20_000;

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

const fn default_has_headers() -> bool {
    true
}

/// Coordinates of one table cell (`record = None` targets the header row).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabularCellCoord {
    pub record: Option<u64>,
    pub column: usize,
}

/// Sort direction applied to a single column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// Active single-column sort descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnSort {
    pub column: usize,
    pub direction: SortDirection,
}

/// Serializable layout snapshot persisted inside `WorkspaceSessionPaneViewState::table_layout`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TabularLayoutSnapshot {
    pub column_window_start: usize,
    pub filter_column: Option<usize>,
    pub sort: Option<ColumnSort>,
    #[serde(default = "default_has_headers")]
    pub has_headers: bool,
    #[serde(default)]
    pub column_widths: BTreeMap<usize, f32>,
    #[serde(default)]
    pub pinned_columns: usize,
    #[serde(default)]
    pub horizontal_scroll_px: f32,
}

impl Default for TabularLayoutSnapshot {
    fn default() -> Self {
        Self {
            column_window_start: 0,
            filter_column: None,
            sort: None,
            has_headers: true,
            column_widths: BTreeMap::new(),
            pinned_columns: 0,
            horizontal_scroll_px: 0.0,
        }
    }
}

/// Core tabular index & edit offset tracker for CSV/TSV documents.
pub struct TabularModel {
    pub delimiter: u8,
    pub has_headers: bool,
    pub bom_offset: u64,
    pub index: Option<DelimitedIndex>,
    pub column_window_start: usize,
    pub column_window_size: usize,
    pub column_widths: BTreeMap<usize, f32>,
    pub pinned_columns: usize,
    pub horizontal_scroll_px: f32,
    pub last_viewport_width: f32,
    pub last_text_size: f32,
    pub filter_query: String,
    pub filter_column: Option<usize>,
    pub sort: Option<ColumnSort>,
    pub display_rows: Option<Vec<u64>>,
    pub search_matches: Vec<TabularCellCoord>,
    pub cell_overrides: HashMap<TabularCellCoord, String>,
    pub source_edits: Vec<(Range<u64>, i64)>,
}

impl TabularModel {
    /// Creates an empty tabular model for `delimiter` (`b','` or `b'\t'`).
    #[must_use]
    pub fn new(delimiter: u8) -> Self {
        Self {
            delimiter,
            has_headers: true,
            bom_offset: 0,
            index: None,
            column_window_start: 0,
            column_window_size: DEFAULT_COLUMN_WINDOW,
            column_widths: BTreeMap::new(),
            pinned_columns: 0,
            horizontal_scroll_px: 0.0,
            last_viewport_width: 0.0,
            last_text_size: 16.0,
            filter_query: String::new(),
            filter_column: None,
            sort: None,
            display_rows: None,
            search_matches: Vec::new(),
            cell_overrides: HashMap::new(),
            source_edits: Vec::new(),
        }
    }

    /// Rebuilds the delimited index directly from an immutable UTF-8 byte snapshot.
    ///
    /// Strips a leading UTF-8 BOM while recording [`Self::bom_offset`] so subsequent edits still
    /// write to exact document byte ranges without corrupting or duplicating the BOM.
    pub fn rebuild_from_bytes(&mut self, bytes: Arc<[u8]>) -> Result<(), String> {
        let cancel = SearchCancellation::default();
        let (index, bom_offset) =
            build_delimited_index_cancellable(self.delimiter, self.has_headers, bytes, &cancel)?;
        self.apply_rebuilt_index(index, bom_offset);
        Ok(())
    }

    /// Apply an already-built `DelimitedIndex` on the main thread (including ones pre-built on a background thread) and converge column window and sort state.
    pub(crate) fn apply_rebuilt_index(&mut self, index: DelimitedIndex, bom_offset: u64) {
        let col_count = index.column_count();
        self.bom_offset = bom_offset;
        self.index = Some(index);
        self.cell_overrides.clear();
        self.source_edits.clear();
        self.column_widths.retain(|&col, _| col < col_count);
        self.pinned_columns = self.pinned_columns.min(col_count.min(1));
        if self.column_window_start >= col_count {
            self.column_window_start = 0;
        }
        if self.filter_column.is_some_and(|col| col >= col_count) {
            self.filter_column = None;
        }
        if self.sort.is_some_and(|s| s.column >= col_count) {
            self.sort = None;
        }
        self.clamp_horizontal_scroll_to_last_viewport();
        self.recompute_display_rows();
    }

    /// Returns parsed column headers (applying any in-flight header cell overrides).
    #[must_use]
    pub fn headers(&self) -> Vec<String> {
        let Some(index) = &self.index else {
            return Vec::new();
        };
        index
            .headers()
            .iter()
            .enumerate()
            .map(|(col, header)| {
                self.cell_overrides
                    .get(&TabularCellCoord {
                        record: None,
                        column: col,
                    })
                    .cloned()
                    .unwrap_or_else(|| header.clone())
            })
            .collect()
    }

    /// Returns total logical column count.
    #[must_use]
    pub fn column_count(&self) -> usize {
        self.index.as_ref().map_or(0, DelimitedIndex::column_count)
    }

    /// Returns total underlying data record count (excluding header when `has_headers` is `true`).
    #[must_use]
    pub fn total_record_count(&self) -> u64 {
        self.index.as_ref().map_or(0, DelimitedIndex::record_count)
    }

    /// Returns active visible column slice `[start..end)`.
    #[must_use]
    pub fn visible_column_range(&self) -> Range<usize> {
        let total = self.column_count();
        let start = self.column_window_start.min(total);
        let end = start.saturating_add(self.column_window_size).min(total);
        start..end
    }

    /// Advances or rewinds the horizontal column sliding window by one page.
    pub fn shift_column_window(&mut self, forward: bool) {
        let total = self.column_count();
        if total <= self.column_window_size {
            self.column_window_start = 0;
            self.horizontal_scroll_px = 0.0;
            return;
        }
        if forward {
            let max_start = total.saturating_sub(self.column_window_size);
            self.column_window_start = self
                .column_window_start
                .saturating_add(self.column_window_size)
                .min(max_start);
        } else {
            self.column_window_start = self
                .column_window_start
                .saturating_sub(self.column_window_size);
        }
        let target_col = self
            .column_window_start
            .max(self.effective_pinned_columns());
        if let Some((start_x, _)) =
            self.column_x_span_in_scrollable(target_col, self.last_text_size)
        {
            self.horizontal_scroll_px = start_x;
            self.clamp_horizontal_scroll_to_last_viewport();
        }
    }

    /// Returns the number of visible data rows after active filtering.
    #[must_use]
    pub fn visible_row_count(&self) -> usize {
        match &self.display_rows {
            Some(rows) => rows.len(),
            None => self.total_record_count().min(usize::MAX as u64) as usize,
        }
    }

    /// Maps a visual row index in the virtualized list to its underlying CSV record index.
    #[must_use]
    pub fn record_at_display_row(&self, display_row: usize) -> Option<u64> {
        match &self.display_rows {
            Some(rows) => rows.get(display_row).copied(),
            None => {
                let rec = display_row as u64;
                (rec < self.total_record_count()).then_some(rec)
            }
        }
    }

    /// Maps an underlying CSV/TSV record index to its current visible row index under active
    /// filtering and sorting, returning `None` if the record is filtered out.
    #[must_use]
    pub fn display_row_for_record(&self, record_index: u64) -> Option<usize> {
        if record_index >= self.total_record_count() {
            return None;
        }
        match &self.display_rows {
            Some(rows) => rows.iter().position(|&rec| rec == record_index),
            None => usize::try_from(record_index).ok(),
        }
    }

    /// Reads the visible column slice for `record_index`, applying any pending overrides.
    #[must_use]
    pub fn read_visible_row_cells(&self, record_index: u64) -> Vec<String> {
        let Some(index) = &self.index else {
            return Vec::new();
        };
        let col_range = self.visible_column_range();
        let mut fields = index
            .read_records_columns(record_index, 1, col_range.clone())
            .ok()
            .and_then(|mut rows| rows.pop())
            .map(|row| row.fields)
            .unwrap_or_else(|| vec![String::new(); col_range.len()]);
        for (offset, col) in col_range.enumerate() {
            if let Some(override_val) = self.cell_overrides.get(&TabularCellCoord {
                record: Some(record_index),
                column: col,
            }) && let Some(slot) = fields.get_mut(offset)
            {
                *slot = override_val.clone();
            }
        }
        fields
    }

    /// Reads the full logical text of one cell (`record = None` for header).
    #[must_use]
    pub fn cell_value(&self, coord: TabularCellCoord) -> Option<String> {
        if let Some(override_val) = self.cell_overrides.get(&coord) {
            return Some(override_val.clone());
        }
        let index = self.index.as_ref()?;
        match coord.record {
            None => index.headers().get(coord.column).cloned(),
            Some(record) => index
                .read_records(record, 1)
                .ok()?
                .pop()?
                .fields
                .get(coord.column)
                .cloned()
                .or_else(|| Some(String::new())),
        }
    }

    /// Sets the column filter query and optional target column, refreshing visible rows & matches.
    pub fn set_filter(&mut self, query: String, column: Option<usize>) {
        self.filter_query = query;
        self.filter_column = column.filter(|&c| c < self.column_count());
        self.recompute_display_rows();
    }

    /// Explicitly sets single-column sort direction and refreshes displayed row ordering.
    pub fn set_sort(&mut self, column: usize, direction: SortDirection) {
        if column >= self.column_count() {
            return;
        }
        self.sort = Some(ColumnSort { column, direction });
        self.recompute_display_rows();
    }

    /// Restores a previously recorded sort state (used when double-clicking a header to edit).
    pub fn restore_sort(&mut self, sort: Option<ColumnSort>) {
        self.sort = sort;
        self.recompute_display_rows();
    }

    /// Cycles column sort state (`None -> Ascending -> Descending -> None`).
    pub fn toggle_sort(&mut self, column: usize) {
        if column >= self.column_count() {
            return;
        }
        self.sort = match self.sort {
            Some(ColumnSort {
                column: current,
                direction: SortDirection::Ascending,
            }) if current == column => Some(ColumnSort {
                column,
                direction: SortDirection::Descending,
            }),
            Some(ColumnSort {
                column: current,
                direction: SortDirection::Descending,
            }) if current == column => None,
            _ => Some(ColumnSort {
                column,
                direction: SortDirection::Ascending,
            }),
        };
        self.recompute_display_rows();
    }

    /// Serializes tabular column-window/width/pin/scroll/filter/sort/header layout for
    /// `WorkspaceSessionPaneViewState`.
    #[must_use]
    pub fn serialize_layout(&self) -> serde_json::Value {
        serde_json::to_value(TabularLayoutSnapshot {
            column_window_start: self.column_window_start,
            filter_column: self.filter_column,
            sort: self.sort,
            has_headers: self.has_headers,
            column_widths: self.column_widths.clone(),
            pinned_columns: self.effective_pinned_columns(),
            horizontal_scroll_px: if self.horizontal_scroll_px.is_finite() {
                self.horizontal_scroll_px.max(0.0)
            } else {
                0.0
            },
        })
        .unwrap_or(serde_json::Value::Null)
    }

    /// Restores tabular layout from a persisted session JSON value (backward-compatible with
    /// older snapshots lacking `column_widths`, `pinned_columns`, or `horizontal_scroll_px`).
    pub fn restore_layout(&mut self, value: &serde_json::Value) {
        let Ok(snapshot) = serde_json::from_value::<TabularLayoutSnapshot>(value.clone()) else {
            return;
        };
        let col_count = self.column_count();
        self.column_window_start = snapshot.column_window_start;
        self.filter_column = snapshot.filter_column;
        self.sort = snapshot.sort;
        self.has_headers = snapshot.has_headers;
        self.column_widths = snapshot
            .column_widths
            .into_iter()
            .filter(|&(col, w)| w.is_finite() && (col_count == 0 || col < col_count))
            .map(|(col, w)| (col, w.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH)))
            .collect();
        self.pinned_columns = if col_count == 0 {
            snapshot.pinned_columns.min(1)
        } else {
            snapshot.pinned_columns.min(col_count.min(1))
        };
        self.horizontal_scroll_px = if snapshot.horizontal_scroll_px.is_finite() {
            snapshot.horizontal_scroll_px.max(0.0)
        } else {
            0.0
        };
        self.clamp_horizontal_scroll_to_last_viewport();
        self.recompute_display_rows();
    }
}

/// `DelimitedIndex` builder callable from background threads, handling leading UTF-8 BOM and supporting cancellation tokens.
pub(crate) fn build_delimited_index_cancellable(
    delimiter: u8,
    has_headers: bool,
    bytes: Arc<[u8]>,
    cancel: &SearchCancellation,
) -> Result<(DelimitedIndex, u64), String> {
    let (index_bytes, bom_offset) = if bytes.starts_with(UTF8_BOM) {
        (
            Arc::<[u8]>::from(&bytes[UTF8_BOM.len()..]),
            UTF8_BOM.len() as u64,
        )
    } else {
        (bytes, 0)
    };
    let options = DelimitedIndexOptions {
        delimiter,
        has_headers,
        ..DelimitedIndexOptions::default()
    };
    let index = DelimitedIndex::build_snapshot_cancellable(index_bytes, options, cancel)
        .map_err(|err| err.to_string())?;
    Ok((index, bom_offset))
}
