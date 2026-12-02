// @author kongweiguang

use std::ops::RangeInclusive;

use gpui::*;

use crate::markdown::table::TableCellPosition;

const MAX_TSV_CELLS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableCellRectangle {
    pub table_block_id: EntityId,
    pub anchor: TableCellPosition,
    pub focus: TableCellPosition,
}

impl TableCellRectangle {
    pub fn rows(self) -> RangeInclusive<usize> {
        self.anchor.row.min(self.focus.row)..=self.anchor.row.max(self.focus.row)
    }

    pub fn columns(self) -> RangeInclusive<usize> {
        self.anchor.column.min(self.focus.column)..=self.anchor.column.max(self.focus.column)
    }

    pub fn contains(self, position: TableCellPosition) -> bool {
        self.rows().contains(&position.row) && self.columns().contains(&position.column)
    }
}

pub fn parse_tsv_matrix(text: &str) -> Option<Vec<Vec<String>>> {
    if !text.contains(['\t', '\n', '\r']) {
        return None;
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let normalized = normalized.strip_suffix('\n').unwrap_or(&normalized);
    let rows = normalized
        .split('\n')
        .map(|row| row.split('\t').map(str::to_owned).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if rows.is_empty()
        || width == 0
        || rows.iter().any(|row| row.len() != width)
        || rows.len().saturating_mul(width) > MAX_TSV_CELLS
    {
        return None;
    }
    Some(rows)
}
