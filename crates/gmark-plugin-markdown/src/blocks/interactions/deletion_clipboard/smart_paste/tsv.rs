// @author kongweiguang

//! Strict TSV recognition and GFM table serialization for smart paste.
//!
//! Only rectangular matrices with real tab separators and two or more rows are
//! converted. Anything ambiguous (ragged rows, a single row, blank header)
//! falls back to the original text, while the cell budget is enforced before a
//! matrix is allocated so hostile clipboard payloads stay bounded.

use std::borrow::Cow;

use super::MAX_TSV_CELLS;

/// Result of trying to interpret plain clipboard text as a TSV table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TsvOutcome {
    NotTsv,
    Ambiguous,
    TooManyCells,
    Table(String),
}

/// Converts a strictly rectangular TSV matrix into a GFM pipe table.
///
/// The header row is always the first row. The cell count is checked before
/// materializing rows, and ragged/blank layouts deliberately return `Ambiguous`
/// instead of guessing a table shape that could lose user data.
pub(super) fn convert_tsv(text: &str) -> TsvOutcome {
    if !text.contains('\t') {
        return TsvOutcome::NotTsv;
    }

    let normalized: Cow<'_, str> = if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    };
    let normalized = normalized.strip_suffix('\n').unwrap_or(&normalized);

    let mut tab_count = 0usize;
    let mut row_count = 1usize;
    for byte in normalized.bytes() {
        match byte {
            b'\t' => tab_count = tab_count.saturating_add(1),
            b'\n' => row_count = row_count.saturating_add(1),
            _ => {}
        }
        if tab_count
            .checked_add(row_count)
            .is_none_or(|cells| cells > MAX_TSV_CELLS)
        {
            return TsvOutcome::TooManyCells;
        }
    }

    if normalized
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n'))
    {
        return TsvOutcome::Ambiguous;
    }

    let mut rows: Vec<Vec<&str>> = Vec::new();
    let mut width = 0usize;
    for line in normalized.split('\n') {
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() < 2 {
            return TsvOutcome::Ambiguous;
        }
        if width == 0 {
            width = cells.len();
        } else if cells.len() != width {
            return TsvOutcome::Ambiguous;
        }
        rows.push(cells);
    }

    if rows.len() < 2 {
        return TsvOutcome::Ambiguous;
    }
    let Some(header) = rows.first() else {
        return TsvOutcome::Ambiguous;
    };
    if header.iter().all(|cell| cell.trim().is_empty()) {
        return TsvOutcome::Ambiguous;
    }

    let mut output = String::new();
    for (row_index, row) in rows.iter().enumerate() {
        output.push('|');
        for cell in row {
            output.push(' ');
            push_escaped_cell(&mut output, cell);
            output.push(' ');
            output.push('|');
        }
        if row_index == 0 {
            output.push('\n');
            for _ in 0..width {
                output.push_str("| --- ");
            }
            output.push('|');
        }
        if row_index + 1 < rows.len() {
            output.push('\n');
        }
    }
    TsvOutcome::Table(output)
}

/// Escapes table-cell syntax so a literal pipe or backslash cannot split cells.
fn push_escaped_cell(output: &mut String, cell: &str) {
    for ch in cell.chars() {
        match ch {
            '\\' => output.push_str("\\\\"),
            '|' => output.push_str("\\|"),
            _ => output.push(ch),
        }
    }
}
