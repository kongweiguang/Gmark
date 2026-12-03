// @author kongweiguang

//! Pure, atomic row and column mutation planners for CSV/TSV documents.
//!
//! Every planner returns a single [`PreparedTabularDocumentEdit`] byte-range replacement so callers
//! commit through `SourceSurfaceView::replace_document_range` — guaranteeing single-step `Ctrl+Z`
//! undo, recovery journaling, `DirtyChanged`, and Split/Source sibling synchronization.

use std::collections::BTreeMap;
use std::ops::Range;

use gmark_paged_document::serialize_delimited_record;
use gmark_plugin_source::SharedSourceDocument;

use super::model::{TabularCellCoord, TabularModel};
use super::query::delimited_record_terminator;

const BATCH_RECORDS: usize = 1024;
const EOL_PROBE_BYTES: u64 = 4096;

/// Pre-validated structural row/column mutation ready to commit via
/// `SourceSurfaceView::replace_document_range`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedTabularDocumentEdit {
    pub document_range: Range<u64>,
    pub replacement: String,
    pub focus_after: Option<TabularCellCoord>,
}

/// Detects the dominant line ending (`\r\n`, `\n`, or `\r`) of `doc` from the first physical
/// record or leading byte probe, defaulting to `\n`.
#[must_use]
pub fn detect_document_line_ending(
    model: &TabularModel,
    doc: &SharedSourceDocument,
) -> &'static str {
    if let Some(index) = model.index.as_ref() {
        let first_range = if model.has_headers {
            index.read_header().ok().flatten().map(|r| r.byte_range)
        } else {
            index
                .read_records(0, 1)
                .ok()
                .and_then(|mut rows| rows.pop())
                .map(|r| r.byte_range)
        };
        if let Some(base) = first_range {
            let range = model.current_record_range(&base);
            if let Ok(term) = read_range_terminator(doc, &range)
                && !term.is_empty()
            {
                return term;
            }
        }
    }
    let probe_end = doc
        .len()
        .min(model.bom_offset.saturating_add(EOL_PROBE_BYTES));
    if probe_end > model.bom_offset
        && let Ok(bytes) = doc.read_range(model.bom_offset..probe_end)
    {
        if bytes.windows(2).any(|w| w == b"\r\n") {
            return "\r\n";
        }
        if bytes.contains(&b'\n') {
            return "\n";
        }
        if bytes.contains(&b'\r') {
            return "\r";
        }
    }
    "\n"
}

/// Generates a non-colliding header name (`Column N`) for newly inserted columns.
#[must_use]
pub fn default_inserted_column_name(model: &TabularModel) -> String {
    let existing = model.headers();
    let mut n = model.column_count().saturating_add(1).max(1);
    loop {
        let candidate = format!("Column {n}");
        if !existing.iter().any(|h| h == &candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

/// Prepares an atomic insertion of one empty delimited row matching the file's line endings.
///
/// Handles empty tables, header-only tables, `has_headers == false`, leading UTF-8 BOM, and files
/// whose final record lacks a trailing newline (prepending a line terminator so rows never fuse).
pub fn prepare_insert_row(
    model: &TabularModel,
    doc: &SharedSourceDocument,
    target_record: Option<u64>,
    above: bool,
) -> Result<PreparedTabularDocumentEdit, String> {
    let Some(index) = model.index.as_ref() else {
        return Err("tabular index is not ready".to_owned());
    };
    let delimiter = model.delimiter;
    let eol = detect_document_line_ending(model, doc);
    let col_count = index.column_count();
    let total_records = index.record_count();

    if doc.len() <= model.bom_offset || (col_count == 0 && total_records == 0) {
        let replacement = if model.has_headers {
            let mut out = serialize_delimited_record(&["Column 1".to_owned()], delimiter, eol);
            out.push_str(&serialize_delimited_record(
                &[String::new()],
                delimiter,
                eol,
            ));
            out
        } else {
            serialize_delimited_record(&[String::new()], delimiter, eol)
        };
        return Ok(PreparedTabularDocumentEdit {
            document_range: model.bom_offset..model.bom_offset,
            replacement,
            focus_after: Some(TabularCellCoord {
                record: Some(0),
                column: 0,
            }),
        });
    }

    let empty_fields = vec![String::new(); col_count.max(1)];
    if total_records == 0 {
        // Header-only document: append the first data record directly beneath the header.
        let header = index
            .read_header()
            .map_err(|err| err.to_string())?
            .ok_or_else(|| "header row is missing".to_owned())?;
        let hdr_range = model.current_record_range(&header.byte_range);
        let hdr_term = read_range_terminator(doc, &hdr_range)?;
        let replacement = if hdr_term.is_empty() {
            format!(
                "{eol}{}",
                serialize_delimited_record(&empty_fields, delimiter, "")
            )
        } else {
            serialize_delimited_record(&empty_fields, delimiter, hdr_term)
        };
        return Ok(PreparedTabularDocumentEdit {
            document_range: hdr_range.end..hdr_range.end,
            replacement,
            focus_after: Some(TabularCellCoord {
                record: Some(0),
                column: 0,
            }),
        });
    }

    let (rec_idx, insert_above) = match target_record {
        Some(rec) => {
            if rec >= total_records {
                return Err("target row is out of range".to_owned());
            }
            (rec, above)
        }
        None if above => (0, true),
        None => (total_records - 1, false),
    };

    let target = index
        .read_records(rec_idx, 1)
        .map_err(|err| err.to_string())?
        .pop()
        .ok_or_else(|| "target row is out of range".to_owned())?;
    let range = model.current_record_range(&target.byte_range);

    if insert_above {
        let replacement = serialize_delimited_record(&empty_fields, delimiter, eol);
        Ok(PreparedTabularDocumentEdit {
            document_range: range.start..range.start,
            replacement,
            focus_after: Some(TabularCellCoord {
                record: Some(rec_idx),
                column: 0,
            }),
        })
    } else {
        let rec_term = read_range_terminator(doc, &range)?;
        let replacement = if rec_term.is_empty() {
            format!(
                "{eol}{}",
                serialize_delimited_record(&empty_fields, delimiter, "")
            )
        } else {
            serialize_delimited_record(&empty_fields, delimiter, rec_term)
        };
        Ok(PreparedTabularDocumentEdit {
            document_range: range.end..range.end,
            replacement,
            focus_after: Some(TabularCellCoord {
                record: Some(rec_idx + 1),
                column: 0,
            }),
        })
    }
}

/// Prepares an atomic deletion of `target_record` without fusing adjacent rows or leaving blank lines.
pub fn prepare_delete_row(
    model: &TabularModel,
    _doc: &SharedSourceDocument,
    target_record: u64,
) -> Result<PreparedTabularDocumentEdit, String> {
    let Some(index) = model.index.as_ref() else {
        return Err("tabular index is not ready".to_owned());
    };
    let total = index.record_count();
    if target_record >= total {
        return Err("target row is out of range".to_owned());
    }
    let target = index
        .read_records(target_record, 1)
        .map_err(|err| err.to_string())?
        .pop()
        .ok_or_else(|| "target row is out of range".to_owned())?;
    let range = model.current_record_range(&target.byte_range);
    let remaining = total.saturating_sub(1);
    let focus_after = if remaining > 0 {
        Some(TabularCellCoord {
            record: Some(target_record.min(remaining - 1)),
            column: 0,
        })
    } else if model.has_headers {
        Some(TabularCellCoord {
            record: None,
            column: 0,
        })
    } else {
        None
    };
    Ok(PreparedTabularDocumentEdit {
        document_range: range,
        replacement: String::new(),
        focus_after,
    })
}

/// Prepares ONE atomic full-body replacement inserting a column before or after `target_col`.
///
/// Refuses cleanly when `truncated == true` so partial 16 MiB projections never corrupt the tail of
/// a giant CSV/TSV file. Preserves leading UTF-8 BOM and per-record line endings.
pub fn prepare_insert_column(
    model: &TabularModel,
    doc: &SharedSourceDocument,
    target_col: usize,
    before: bool,
    header_name: &str,
    truncated: bool,
) -> Result<PreparedTabularDocumentEdit, String> {
    if truncated {
        return Err("Cannot modify columns on a truncated large file (> 16 MiB).".to_owned());
    }
    let Some(index) = model.index.as_ref() else {
        return Err("tabular index is not ready".to_owned());
    };
    let col_count = index.column_count();
    let total_records = index.record_count();
    let delimiter = model.delimiter;
    let eol = detect_document_line_ending(model, doc);
    let insert_at = if before {
        target_col.min(col_count)
    } else {
        target_col.saturating_add(1).min(col_count)
    };

    let header_rec = if model.has_headers {
        index.read_header().map_err(|err| err.to_string())?
    } else {
        None
    };

    if col_count == 0 && total_records == 0 && header_rec.is_none() {
        let initial = if model.has_headers {
            header_name.to_owned()
        } else {
            String::new()
        };
        let replacement = serialize_delimited_record(&[initial], delimiter, eol);
        return Ok(PreparedTabularDocumentEdit {
            document_range: model.bom_offset..doc.len(),
            replacement,
            focus_after: Some(TabularCellCoord {
                record: if model.has_headers { None } else { Some(0) },
                column: 0,
            }),
        });
    }

    let mut output =
        String::with_capacity((doc.len().saturating_sub(model.bom_offset)) as usize + 64);
    if let Some(hdr) = header_rec {
        let mut fields = hdr.fields;
        apply_overrides_for_row(model, None, col_count, &mut fields);
        fields.insert(insert_at.min(fields.len()), header_name.to_owned());
        let hdr_range = model.current_record_range(&hdr.byte_range);
        let term = read_range_terminator(doc, &hdr_range)?;
        output.push_str(&serialize_delimited_record(&fields, delimiter, term));
    }

    let mut cursor = 0u64;
    while cursor < total_records {
        let count = ((total_records - cursor) as usize).min(BATCH_RECORDS);
        let batch = index
            .read_records(cursor, count)
            .map_err(|err| err.to_string())?;
        if batch.is_empty() {
            break;
        }
        for rec in batch {
            let mut fields = rec.fields;
            apply_overrides_for_row(model, Some(rec.record_index), col_count, &mut fields);
            fields.insert(insert_at.min(fields.len()), String::new());
            let doc_range = model.current_record_range(&rec.byte_range);
            let term = read_range_terminator(doc, &doc_range)?;
            output.push_str(&serialize_delimited_record(&fields, delimiter, term));
        }
        cursor = cursor.saturating_add(count as u64);
    }

    let focus_record = if total_records > 0 {
        Some(0)
    } else if model.has_headers {
        None
    } else {
        Some(0)
    };
    Ok(PreparedTabularDocumentEdit {
        document_range: model.bom_offset..doc.len(),
        replacement: output,
        focus_after: Some(TabularCellCoord {
            record: focus_record,
            column: insert_at,
        }),
    })
}

/// Prepares ONE atomic full-body replacement deleting `target_col` from every record.
///
/// Refuses cleanly when `truncated == true` or `column_count <= 1`. Preserves leading UTF-8 BOM
/// and per-record line endings so a single `Ctrl+Z` restores the deleted column losslessly.
pub fn prepare_delete_column(
    model: &TabularModel,
    doc: &SharedSourceDocument,
    target_col: usize,
    truncated: bool,
) -> Result<PreparedTabularDocumentEdit, String> {
    if truncated {
        return Err("Cannot modify columns on a truncated large file (> 16 MiB).".to_owned());
    }
    let Some(index) = model.index.as_ref() else {
        return Err("tabular index is not ready".to_owned());
    };
    let col_count = index.column_count();
    if col_count <= 1 {
        return Err("Cannot delete the last remaining column.".to_owned());
    }
    if target_col >= col_count {
        return Err("target column is out of range".to_owned());
    }

    let total_records = index.record_count();
    let delimiter = model.delimiter;
    let mut output = String::with_capacity((doc.len().saturating_sub(model.bom_offset)) as usize);

    if model.has_headers
        && let Some(hdr) = index.read_header().map_err(|err| err.to_string())?
    {
        let mut fields = hdr.fields;
        apply_overrides_for_row(model, None, col_count, &mut fields);
        fields.remove(target_col);
        let hdr_range = model.current_record_range(&hdr.byte_range);
        let term = read_range_terminator(doc, &hdr_range)?;
        output.push_str(&serialize_delimited_record(&fields, delimiter, term));
    }

    let mut cursor = 0u64;
    while cursor < total_records {
        let count = ((total_records - cursor) as usize).min(BATCH_RECORDS);
        let batch = index
            .read_records(cursor, count)
            .map_err(|err| err.to_string())?;
        if batch.is_empty() {
            break;
        }
        for rec in batch {
            let mut fields = rec.fields;
            apply_overrides_for_row(model, Some(rec.record_index), col_count, &mut fields);
            fields.remove(target_col);
            let doc_range = model.current_record_range(&rec.byte_range);
            let term = read_range_terminator(doc, &doc_range)?;
            output.push_str(&serialize_delimited_record(&fields, delimiter, term));
        }
        cursor = cursor.saturating_add(count as u64);
    }

    let next_col = target_col.min(col_count.saturating_sub(2));
    let focus_record = (total_records > 0).then_some(0);
    Ok(PreparedTabularDocumentEdit {
        document_range: model.bom_offset..doc.len(),
        replacement: output,
        focus_after: Some(TabularCellCoord {
            record: focus_record,
            column: next_col,
        }),
    })
}

impl TabularModel {
    /// Shifts custom column widths, sort column, and filter column indices after inserting a
    /// column at `insert_at` so user layout preferences remain attached to their original columns.
    pub fn shift_metadata_for_column_insert(&mut self, insert_at: usize) {
        self.column_widths = self
            .column_widths
            .iter()
            .map(|(&col, &w)| (if col >= insert_at { col + 1 } else { col }, w))
            .collect::<BTreeMap<_, _>>();
        if let Some(fc) = self.filter_column
            && fc >= insert_at
        {
            self.filter_column = Some(fc + 1);
        }
        if let Some(sort) = &mut self.sort
            && sort.column >= insert_at
        {
            sort.column += 1;
        }
    }

    /// Shifts custom column widths, sort column, and filter column indices after deleting
    /// `removed_col`, dropping metadata bound specifically to the deleted column.
    pub fn shift_metadata_for_column_delete(&mut self, removed_col: usize) {
        self.column_widths = self
            .column_widths
            .iter()
            .filter_map(|(&col, &w)| {
                if col == removed_col {
                    None
                } else if col > removed_col {
                    Some((col - 1, w))
                } else {
                    Some((col, w))
                }
            })
            .collect::<BTreeMap<_, _>>();
        self.filter_column = match self.filter_column {
            Some(fc) if fc == removed_col => None,
            Some(fc) if fc > removed_col => Some(fc - 1),
            other => other,
        };
        self.sort = match self.sort {
            Some(s) if s.column == removed_col => None,
            Some(mut s) if s.column > removed_col => {
                s.column -= 1;
                Some(s)
            }
            other => other,
        };
    }
}

fn apply_overrides_for_row(
    model: &TabularModel,
    record: Option<u64>,
    col_count: usize,
    fields: &mut Vec<String>,
) {
    if fields.len() < col_count {
        fields.resize(col_count, String::new());
    }
    for (coord, value) in &model.cell_overrides {
        if coord.record == record {
            if fields.len() <= coord.column {
                fields.resize(coord.column + 1, String::new());
            }
            fields[coord.column] = value.clone();
        }
    }
}

fn read_range_terminator(
    doc: &SharedSourceDocument,
    range: &Range<u64>,
) -> Result<&'static str, String> {
    if range.end <= range.start {
        return Ok("");
    }
    let tail_start = range.end.saturating_sub(2).max(range.start);
    let tail = doc
        .read_range(tail_start..range.end)
        .map_err(|err| err.to_string())?;
    Ok(delimited_record_terminator(&tail))
}
