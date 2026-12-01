// @author kongweiguang

//! Backend-agnostic CSV/TSV index, sliding row/column window, filtering, sorting, and
//! offset-tracked source transaction commits.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gmark_document_core::DEFAULT_DELIMITED_COLUMN_WINDOW;
use gmark_paged_document::{
    DelimitedFilterOptions, DelimitedIndex, DelimitedIndexOptions, SearchCancellation,
    serialize_delimited_record,
};
use gmark_plugin_source::SharedSourceDocument;
use serde::{Deserialize, Serialize};

/// Default visible column window width for wide CSV/TSV files.
pub const DEFAULT_COLUMN_WINDOW: usize = DEFAULT_DELIMITED_COLUMN_WINDOW;
const MAX_FILTER_RESULTS: usize = 50_000;
const MAX_SORTABLE_ROWS: u64 = 20_000;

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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabularLayoutSnapshot {
    pub column_window_start: usize,
    pub filter_column: Option<usize>,
    pub sort: Option<ColumnSort>,
}

/// Core tabular index & edit offset tracker for CSV/TSV documents.
pub struct TabularModel {
    pub delimiter: u8,
    pub index: Option<DelimitedIndex>,
    pub column_window_start: usize,
    pub column_window_size: usize,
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
            index: None,
            column_window_start: 0,
            column_window_size: DEFAULT_COLUMN_WINDOW,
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
    pub fn rebuild_from_bytes(&mut self, bytes: Arc<[u8]>) -> Result<(), String> {
        let options = DelimitedIndexOptions {
            delimiter: self.delimiter,
            ..DelimitedIndexOptions::default()
        };
        let cancel = SearchCancellation::default();
        let index = DelimitedIndex::build_snapshot_cancellable(bytes, options, &cancel)
            .map_err(|err| err.to_string())?;
        let col_count = index.column_count();
        self.index = Some(index);
        self.cell_overrides.clear();
        self.source_edits.clear();
        if self.column_window_start >= col_count {
            self.column_window_start = 0;
        }
        if self.filter_column.is_some_and(|col| col >= col_count) {
            self.filter_column = None;
        }
        if self.sort.is_some_and(|s| s.column >= col_count) {
            self.sort = None;
        }
        self.recompute_display_rows();
        Ok(())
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

    /// Returns total underlying data record count (excluding header).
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

    /// Translates a baseline index byte range through accumulated inline edit deltas.
    #[must_use]
    pub fn current_record_range(&self, baseline: &Range<u64>) -> Range<u64> {
        let mut shift_before = 0i128;
        let mut shift_inside = 0i128;
        for (edited, delta) in &self.source_edits {
            if edited.end <= baseline.start {
                shift_before += i128::from(*delta);
            } else if edited == baseline {
                shift_inside += i128::from(*delta);
            }
        }
        let shift = |value: u64, delta: i128| {
            if delta >= 0 {
                value.saturating_add(u64::try_from(delta).unwrap_or(u64::MAX))
            } else {
                value.saturating_sub(u64::try_from(-delta).unwrap_or(u64::MAX))
            }
        };
        shift(baseline.start, shift_before)
            ..shift(baseline.end, shift_before.saturating_add(shift_inside))
    }

    /// Commits a cell value edit directly into `document` as an atomic source `Transaction`.
    pub fn commit_cell_edit(
        &mut self,
        document: &SharedSourceDocument,
        target: TabularCellCoord,
        value: String,
    ) -> Result<bool, String> {
        let Some(index) = self.index.as_ref() else {
            return Err("tabular index is not ready".to_owned());
        };
        let record = match target.record {
            Some(rec) => index
                .read_records(rec, 1)
                .map_err(|err| err.to_string())?
                .pop(),
            None => index.read_header().map_err(|err| err.to_string())?,
        };
        let Some(mut record) = record else {
            return Err("target row is out of range".to_owned());
        };
        let baseline_range = record.byte_range.clone();
        for (edited, override_val) in &self.cell_overrides {
            if edited.record == target.record {
                record
                    .fields
                    .resize(index.column_count().max(edited.column + 1), String::new());
                record.fields[edited.column] = override_val.clone();
            }
        }
        record
            .fields
            .resize(index.column_count().max(target.column + 1), String::new());
        record.fields[target.column] = value.clone();

        let current_range = self.current_record_range(&baseline_range);
        let current_bytes = document
            .read_range(current_range.clone())
            .map_err(|err| err.to_string())?;
        let terminator = delimited_record_terminator(&current_bytes);
        let replacement = serialize_delimited_record(&record.fields, index.delimiter(), terminator);
        if current_bytes == replacement.as_bytes() {
            return Ok(false);
        }
        let delta = replacement.len() as i64 - current_bytes.len() as i64;
        document
            .replace_range(current_range, replacement)
            .map_err(|err| err.to_string())?;
        self.source_edits.push((baseline_range, delta));
        self.cell_overrides.insert(target, value);
        Ok(true)
    }

    /// Serializes tabular column-window/filter/sort layout for `WorkspaceSessionPaneViewState`.
    #[must_use]
    pub fn serialize_layout(&self) -> serde_json::Value {
        serde_json::to_value(TabularLayoutSnapshot {
            column_window_start: self.column_window_start,
            filter_column: self.filter_column,
            sort: self.sort,
        })
        .unwrap_or(serde_json::Value::Null)
    }

    /// Restores tabular column-window/filter/sort layout from a persisted session JSON value.
    pub fn restore_layout(&mut self, value: &serde_json::Value) {
        let Ok(snapshot) = serde_json::from_value::<TabularLayoutSnapshot>(value.clone()) else {
            return;
        };
        self.column_window_start = snapshot.column_window_start;
        self.filter_column = snapshot.filter_column;
        self.sort = snapshot.sort;
        self.recompute_display_rows();
    }

    fn recompute_display_rows(&mut self) {
        self.search_matches.clear();
        let Some(index) = &self.index else {
            self.display_rows = None;
            return;
        };
        let query = self.filter_query.trim();
        let mut rows: Option<Vec<u64>> = None;

        if !query.is_empty() {
            let options = DelimitedFilterOptions {
                column: self.filter_column,
                case_sensitive: false,
                result_limit: MAX_FILTER_RESULTS,
            };
            let cancel = SearchCancellation::default();
            if let Ok(matched) = index.filter_record_indices(query, options, &cancel) {
                let lowered = query.to_ascii_lowercase();
                for &rec in matched.iter().take(512) {
                    if let Ok(mut records) = index.read_records(rec, 1)
                        && let Some(row) = records.pop()
                    {
                        for (col, cell) in row.fields.iter().enumerate() {
                            if self.filter_column.is_some_and(|fc| fc != col) {
                                continue;
                            }
                            if cell.to_ascii_lowercase().contains(&lowered) {
                                self.search_matches.push(TabularCellCoord {
                                    record: Some(rec),
                                    column: col,
                                });
                            }
                        }
                    }
                }
                rows = Some(matched);
            }
        }

        if let Some(sort) = self.sort
            && index.record_count() <= MAX_SORTABLE_ROWS
        {
            let mut candidate_rows = rows.unwrap_or_else(|| (0..index.record_count()).collect());
            let mut keyed: Vec<(u64, String)> = candidate_rows
                .iter()
                .map(|&rec| {
                    let val = self
                        .cell_value(TabularCellCoord {
                            record: Some(rec),
                            column: sort.column,
                        })
                        .unwrap_or_default();
                    (rec, val)
                })
                .collect();
            keyed.sort_by(|(_, a), (_, b)| {
                let ord = compare_cell_values(a, b);
                match sort.direction {
                    SortDirection::Ascending => ord,
                    SortDirection::Descending => ord.reverse(),
                }
            });
            candidate_rows = keyed.into_iter().map(|(rec, _)| rec).collect();
            rows = Some(candidate_rows);
        }

        self.display_rows = rows;
    }
}

fn compare_cell_values(left: &str, right: &str) -> Ordering {
    if let (Ok(a), Ok(b)) = (left.trim().parse::<f64>(), right.trim().parse::<f64>())
        && let Some(ord) = a.partial_cmp(&b)
    {
        return ord;
    }
    left.to_ascii_lowercase().cmp(&right.to_ascii_lowercase())
}

/// Preserves the original trailing line ending of a CSV/TSV record slice.
#[must_use]
pub fn delimited_record_terminator(bytes: &[u8]) -> &'static str {
    if bytes.ends_with(b"\r\n") {
        "\r\n"
    } else if bytes.ends_with(b"\n") {
        "\n"
    } else if bytes.ends_with(b"\r") {
        "\r"
    } else {
        ""
    }
}
