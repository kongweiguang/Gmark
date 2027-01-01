// @author kongweiguang

//! Tabular filtering (override-aware), strict total-order sorting, byte-offset record lookup,
//! and prepared cell-edit serialization for CSV/TSV models.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Range;

use gmark_paged_document::{
    DelimitedFilterOptions, SearchCancellation, serialize_delimited_record,
};
use gmark_plugin_source::SharedSourceDocument;

use super::layout::HorizontalColumnSlice;
use super::model::{
    AUTO_FIT_MAX_COLUMN_WIDTH, MAX_FILTER_RESULTS, MAX_SORTABLE_ROWS, MIN_COLUMN_WIDTH,
    SortDirection, TabularCellCoord, TabularModel,
};

const AUTO_FIT_SAMPLE_ROWS: usize = 128;

/// Pre-validated CSV/TSV record edit ready to be written via `SourceSurfaceView::replace_document_range`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedTabularEdit {
    pub target: TabularCellCoord,
    pub value: String,
    pub baseline_range: Range<u64>,
    pub document_range: Range<u64>,
    pub replacement: String,
    pub delta: i64,
}

impl TabularModel {
    /// Translates a baseline index byte range through the optional UTF-8 BOM offset and
    /// accumulated inline edit deltas.
    #[must_use]
    pub fn current_record_range(&self, baseline: &Range<u64>) -> Range<u64> {
        let mut shift_before = i128::from(self.bom_offset);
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

    /// Maps a document byte offset to the enclosing CSV/TSV header (`Some(None)`) or data record
    /// (`Some(Some(record_index))`), handling multiline quoted cells, BOM, and `has_headers`.
    #[must_use]
    pub fn record_for_byte_offset(&self, offset: u64) -> Option<Option<u64>> {
        let index = self.index.as_ref()?;
        if self.has_headers
            && let Ok(Some(header)) = index.read_header()
        {
            let hdr_range = self.current_record_range(&header.byte_range);
            if offset < hdr_range.end {
                return Some(None);
            }
        }
        let total = index.record_count();
        if total == 0 {
            return None;
        }
        let mut lo = 0u64;
        let mut hi = total;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let rec = index.read_records(mid, 1).ok()?.pop()?;
            let range = self.current_record_range(&rec.byte_range);
            if offset < range.start {
                hi = mid;
            } else if offset >= range.end {
                lo = mid + 1;
            } else {
                return Some(Some(mid));
            }
        }
        Some(Some(lo.min(total.saturating_sub(1))))
    }

    /// Prepares an atomic CSV/TSV cell replacement without mutating `document` yet.
    ///
    /// Returns `Ok(None)` when the serialized record bytes are identical (no-op edit).
    pub fn prepare_cell_edit(
        &self,
        document: &SharedSourceDocument,
        target: TabularCellCoord,
        value: String,
    ) -> Result<Option<PreparedTabularEdit>, String> {
        let Some(index) = self.index.as_ref() else {
            return Err("tabular index is not ready".to_owned());
        };
        if target.record.is_none() && !self.has_headers {
            return Err("header row editing is disabled when first-row header is off".to_owned());
        }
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

        let document_range = self.current_record_range(&baseline_range);
        let current_bytes = document
            .read_range(document_range.clone())
            .map_err(|err| err.to_string())?;
        let terminator = delimited_record_terminator(&current_bytes);
        let replacement = serialize_delimited_record(&record.fields, index.delimiter(), terminator);
        if current_bytes == replacement.as_bytes() {
            return Ok(None);
        }
        let delta = replacement.len() as i64 - current_bytes.len() as i64;
        Ok(Some(PreparedTabularEdit {
            target,
            value,
            baseline_range,
            document_range,
            replacement,
            delta,
        }))
    }

    /// Records a committed edit's offset delta and cell override, then refreshes active filter/sort.
    pub fn record_committed_edit(&mut self, edit: &PreparedTabularEdit) {
        self.source_edits
            .push((edit.baseline_range.clone(), edit.delta));
        self.cell_overrides.insert(edit.target, edit.value.clone());
        if !self.filter_query.trim().is_empty() || self.sort.is_some() {
            self.recompute_display_rows();
        }
    }

    /// Commits a cell value edit directly into `document` as an atomic source `Transaction`.
    pub fn commit_cell_edit(
        &mut self,
        document: &SharedSourceDocument,
        target: TabularCellCoord,
        value: String,
    ) -> Result<bool, String> {
        let Some(prepared) = self.prepare_cell_edit(document, target, value)? else {
            return Ok(false);
        };
        document
            .replace_range(
                prepared.document_range.clone(),
                prepared.replacement.clone(),
            )
            .map_err(|err| err.to_string())?;
        self.record_committed_edit(&prepared);
        Ok(true)
    }

    /// Reads ONLY the pinned and visible scrollable cells for `record_index` in O(visible cols),
    /// applying any uncommitted inline `cell_overrides`.
    #[must_use]
    pub fn read_row_cells_for_slice(
        &self,
        record_index: u64,
        slice: &HorizontalColumnSlice,
    ) -> (Vec<String>, Vec<String>) {
        let Some(index) = &self.index else {
            return (Vec::new(), Vec::new());
        };
        let pinned_count = slice.pinned_count;
        let vis = slice.visible_scrollable.clone();
        let (mut pinned, mut scrollable) =
            if pinned_count > 0 && !vis.is_empty() && vis.start == pinned_count {
                let mut combined = index
                    .read_records_columns(record_index, 1, 0..vis.end)
                    .ok()
                    .and_then(|mut rows| rows.pop())
                    .map(|row| row.fields)
                    .unwrap_or_else(|| vec![String::new(); vis.end]);
                combined.resize(vis.end, String::new());
                let scroll_part = combined.split_off(pinned_count);
                (combined, scroll_part)
            } else {
                let p = if pinned_count > 0 {
                    let mut fields = index
                        .read_records_columns(record_index, 1, 0..pinned_count)
                        .ok()
                        .and_then(|mut rows| rows.pop())
                        .map(|row| row.fields)
                        .unwrap_or_else(|| vec![String::new(); pinned_count]);
                    fields.resize(pinned_count, String::new());
                    fields
                } else {
                    Vec::new()
                };
                let s = if !vis.is_empty() {
                    let len = vis.len();
                    let mut fields = index
                        .read_records_columns(record_index, 1, vis.clone())
                        .ok()
                        .and_then(|mut rows| rows.pop())
                        .map(|row| row.fields)
                        .unwrap_or_else(|| vec![String::new(); len]);
                    fields.resize(len, String::new());
                    fields
                } else {
                    Vec::new()
                };
                (p, s)
            };
        for (col, slot) in pinned.iter_mut().enumerate() {
            if let Some(override_val) = self.cell_overrides.get(&TabularCellCoord {
                record: Some(record_index),
                column: col,
            }) {
                *slot = override_val.clone();
            }
        }
        for (offset, col) in vis.enumerate() {
            if let Some(override_val) = self.cell_overrides.get(&TabularCellCoord {
                record: Some(record_index),
                column: col,
            }) && let Some(slot) = scrollable.get_mut(offset)
            {
                *slot = override_val.clone();
            }
        }
        (pinned, scrollable)
    }

    /// Auto-fits `column`'s width by sampling its header plus up to the first 128 visible rows,
    /// clamping the resulting width to `[MIN_COLUMN_WIDTH, AUTO_FIT_MAX_COLUMN_WIDTH]`.
    pub fn auto_fit_column_width(&mut self, column: usize, text_size: f32) -> Option<f32> {
        let index = self.index.as_ref()?;
        if column >= index.column_count() {
            return None;
        }
        let mut max_units = 0.0_f32;
        if self.has_headers
            && let Some(header) = self.cell_value(TabularCellCoord {
                record: None,
                column,
            })
        {
            // Reserve 2 extra units for optional sort indicator (" ▲"/" ▼").
            max_units = max_units.max(estimated_text_units(&header) + 2.0);
        }
        if let Some(rows) = &self.display_rows {
            for &rec in rows.iter().take(AUTO_FIT_SAMPLE_ROWS) {
                if let Some(val) = self.cell_value(TabularCellCoord {
                    record: Some(rec),
                    column,
                }) {
                    max_units = max_units.max(estimated_text_units(&val));
                }
            }
        } else {
            let sample_count = (index.record_count() as usize).min(AUTO_FIT_SAMPLE_ROWS);
            if let Ok(records) = index.read_records_columns(0, sample_count, column..column + 1) {
                for rec in records {
                    let text = self
                        .cell_overrides
                        .get(&TabularCellCoord {
                            record: Some(rec.record_index),
                            column,
                        })
                        .map(String::as_str)
                        .or_else(|| rec.fields.first().map(String::as_str))
                        .unwrap_or("");
                    max_units = max_units.max(estimated_text_units(text));
                }
            }
        }
        let cell_font = (text_size.clamp(10.0, 40.0) * 0.82).clamp(10.0, 40.0);
        let width = (max_units * cell_font * 0.62 + 28.0)
            .clamp(MIN_COLUMN_WIDTH, AUTO_FIT_MAX_COLUMN_WIDTH)
            .round();
        let _ = self.set_column_width(column, width);
        Some(width)
    }

    pub(super) fn effective_record_fields(&self, record_index: u64) -> Option<Vec<String>> {
        let index = self.index.as_ref()?;
        let mut fields = index.read_records(record_index, 1).ok()?.pop()?.fields;
        for (coord, override_val) in &self.cell_overrides {
            if coord.record == Some(record_index) {
                if fields.len() <= coord.column {
                    fields.resize(coord.column + 1, String::new());
                }
                fields[coord.column] = override_val.clone();
            }
        }
        Some(fields)
    }

    pub(super) fn recompute_display_rows(&mut self) {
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
            if let Ok(mut matched) = index.filter_record_indices(query, options, &cancel) {
                let lowered = query.to_lowercase();
                if !self.cell_overrides.is_empty() {
                    let overridden_records: BTreeSet<u64> = self
                        .cell_overrides
                        .keys()
                        .filter_map(|coord| coord.record)
                        .collect();
                    let mut matched_set: BTreeSet<u64> = matched.into_iter().collect();
                    for rec in overridden_records {
                        let hits = self.effective_record_fields(rec).is_some_and(|fields| {
                            fields.iter().enumerate().any(|(col, cell)| {
                                self.filter_column.is_none_or(|fc| fc == col)
                                    && cell.to_lowercase().contains(&lowered)
                            })
                        });
                        if hits {
                            matched_set.insert(rec);
                        } else {
                            matched_set.remove(&rec);
                        }
                    }
                    matched = matched_set.into_iter().take(MAX_FILTER_RESULTS).collect();
                }

                for &rec in matched.iter().take(512) {
                    if let Some(fields) = self.effective_record_fields(rec) {
                        for (col, cell) in fields.iter().enumerate() {
                            if self.filter_column.is_some_and(|fc| fc != col) {
                                continue;
                            }
                            if cell.to_lowercase().contains(&lowered) {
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
            let total_records = index.record_count();
            let column = sort.column;
            let candidate_rows = rows.unwrap_or_else(|| (0..total_records).collect());
            if candidate_rows.is_empty() {
                rows = Some(candidate_rows);
            } else {
                // 单次按列批量顺序读取并预构建 SortKey（Schwartzian 变换），
                // 将原有的 N 次随机 read_records + O(N log N) 次 to_lowercase/f64 解析
                // 收敛为 1 次顺序扫描 + 每行最多 1 次预处理。
                let mut col_values: Vec<String> = index
                    .read_records_columns(0, total_records as usize, column..column + 1)
                    .map(|records| {
                        records
                            .into_iter()
                            .map(|mut rec| rec.fields.pop().unwrap_or_default())
                            .collect()
                    })
                    .unwrap_or_default();
                let mut keyed: Vec<(u64, SortKey)> = candidate_rows
                    .into_iter()
                    .map(|rec| {
                        let raw = if let Some(override_val) =
                            self.cell_overrides.get(&TabularCellCoord {
                                record: Some(rec),
                                column,
                            }) {
                            override_val.clone()
                        } else {
                            col_values
                                .get_mut(rec as usize)
                                .map(std::mem::take)
                                .unwrap_or_default()
                        };
                        (rec, SortKey::from_cell(raw))
                    })
                    .collect();
                keyed.sort_by(|(_, a), (_, b)| {
                    let ord = a.cmp_key(b);
                    match sort.direction {
                        SortDirection::Ascending => ord,
                        SortDirection::Descending => ord.reverse(),
                    }
                });
                rows = Some(keyed.into_iter().map(|(rec, _)| rec).collect());
            }
        }

        self.display_rows = rows;
    }
}

/// 预计算的排序键（Schwartzian 变换），保证与 [`compare_cell_values`] 严格等价的全序语义。
enum SortKey {
    Number {
        value: f64,
        raw: String,
    },
    /// 仅当原始文本包含非 ASCII 或大写字母时才物化 `lowered`，避免纯小写 ASCII 额外分配。
    Text {
        lowered: Option<String>,
        raw: String,
    },
    Empty {
        raw: String,
    },
}

impl SortKey {
    fn from_cell(raw: String) -> Self {
        if let Some(value) = parse_finite_number(&raw) {
            return Self::Number { value, raw };
        }
        if raw.trim().is_empty() {
            return Self::Empty { raw };
        }
        let lowered = if raw.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
            None
        } else {
            Some(raw.to_lowercase())
        };
        Self::Text { lowered, raw }
    }

    fn cmp_key(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number { value: a, raw: ra }, Self::Number { value: b, raw: rb }) => {
                a.total_cmp(b).then_with(|| ra.cmp(rb))
            }
            (Self::Number { .. }, _) => Ordering::Less,
            (_, Self::Number { .. }) => Ordering::Greater,
            (
                Self::Text {
                    lowered: la,
                    raw: ra,
                },
                Self::Text {
                    lowered: lb,
                    raw: rb,
                },
            ) => {
                let a = la.as_deref().unwrap_or(ra.as_str());
                let b = lb.as_deref().unwrap_or(rb.as_str());
                a.cmp(b).then_with(|| ra.cmp(rb))
            }
            (Self::Text { .. }, Self::Empty { .. }) => Ordering::Less,
            (Self::Empty { .. }, Self::Text { .. }) => Ordering::Greater,
            (Self::Empty { raw: ra }, Self::Empty { raw: rb }) => ra.cmp(rb),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CellSortBucket {
    Number = 0,
    Text = 1,
    Empty = 2,
}

fn parse_finite_number(raw: &str) -> Option<f64> {
    let parsed = raw.trim().parse::<f64>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    Some(if parsed == 0.0 { 0.0 } else { parsed })
}

/// Strict total-order comparator for CSV/TSV cell values:
/// finite numbers (`f64::total_cmp`) < non-empty text (Unicode lowercase) < empty/blank cells.
#[must_use]
pub fn compare_cell_values(left: &str, right: &str) -> Ordering {
    let left_num = parse_finite_number(left);
    let right_num = parse_finite_number(right);
    let left_bucket = if left_num.is_some() {
        CellSortBucket::Number
    } else if left.trim().is_empty() {
        CellSortBucket::Empty
    } else {
        CellSortBucket::Text
    };
    let right_bucket = if right_num.is_some() {
        CellSortBucket::Number
    } else if right.trim().is_empty() {
        CellSortBucket::Empty
    } else {
        CellSortBucket::Text
    };
    match left_bucket.cmp(&right_bucket) {
        Ordering::Equal => match (left_num, right_num) {
            (Some(a), Some(b)) => a.total_cmp(&b).then_with(|| left.cmp(right)),
            _ => match left_bucket {
                CellSortBucket::Text => left
                    .to_lowercase()
                    .cmp(&right.to_lowercase())
                    .then_with(|| left.cmp(right)),
                CellSortBucket::Empty => left.cmp(right),
                CellSortBucket::Number => Ordering::Equal,
            },
        },
        other => other,
    }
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

fn estimated_text_units(text: &str) -> f32 {
    text.split(['\n', '\r'])
        .map(|line| {
            line.chars()
                .map(|ch| if ch.is_ascii() { 1.0_f32 } else { 1.85_f32 })
                .sum::<f32>()
        })
        .fold(0.0_f32, f32::max)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn sort_key_matches_compare_cell_values_total_order() {
        let samples = [
            "", "   ", "\t", "-10", "-0.0", "0", "0.0", "2", "10", "1e3", "NaN", "inf", "alpha",
            "Alpha", "beta", "BETA", "中文", "é", "É", "a1", "A1",
        ];
        let keys: Vec<SortKey> = samples
            .iter()
            .map(|s| SortKey::from_cell((*s).to_owned()))
            .collect();
        for (i, left) in samples.iter().enumerate() {
            for (j, right) in samples.iter().enumerate() {
                assert_eq!(
                    keys[i].cmp_key(&keys[j]),
                    compare_cell_values(left, right),
                    "mismatch for {left:?} vs {right:?}"
                );
            }
        }
    }

    #[test]
    fn batched_column_sort_preserves_headers_blanks_overrides_and_directions() {
        let csv = "name,val\nzebra,10\nalpha,2\nBlank,\nALPHA,2\nneg,-5\nzero,-0.0\n";
        let mut model = TabularModel::new(b',');
        model
            .rebuild_from_bytes(Arc::<[u8]>::from(csv.as_bytes()))
            .expect("rebuild");
        assert_eq!(model.headers(), vec!["name", "val"]);

        model.set_sort(1, SortDirection::Ascending);
        let asc_vals: Vec<String> = (0..model.visible_row_count())
            .filter_map(|r| {
                let rec = model.record_at_display_row(r)?;
                model.cell_value(TabularCellCoord {
                    record: Some(rec),
                    column: 1,
                })
            })
            .collect();
        assert_eq!(asc_vals, vec!["-5", "-0.0", "2", "2", "10", ""]);

        model.set_sort(0, SortDirection::Descending);
        let desc_names: Vec<String> = (0..model.visible_row_count())
            .filter_map(|r| {
                let rec = model.record_at_display_row(r)?;
                model.cell_value(TabularCellCoord {
                    record: Some(rec),
                    column: 0,
                })
            })
            .collect();
        assert_eq!(
            desc_names,
            vec!["zero", "zebra", "neg", "Blank", "alpha", "ALPHA"]
        );

        // Cell override must participate in batched Schwartzian sort immediately.
        model.cell_overrides.insert(
            TabularCellCoord {
                record: Some(4),
                column: 1,
            },
            "999".to_owned(),
        );
        model.set_sort(1, SortDirection::Ascending);
        let last_rec = model
            .record_at_display_row(model.visible_row_count() - 2)
            .expect("second to last row before blank");
        assert_eq!(last_rec, 4);
    }
}
