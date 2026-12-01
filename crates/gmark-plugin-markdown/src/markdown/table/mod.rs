// @author kongweiguang

//! Native Markdown table data model plus parse and serialize helpers.
//!
//! Tables are supported as native blocks at the root level and inside
//! quote-like containers in rendered mode. More complex nested contexts that
//! are still outside the runtime-safe subset continue to use raw-Markdown
//! fallback paths.

use gmark_markdown::{Table as MarkdownTable, TableCell as MarkdownTableCell};
use gpui::Entity;

use crate::blocks::Block;
use crate::markdown::inline::InlineTextTree;

/// Horizontal alignment declared by the table's delimiter row.
pub use gmark_markdown::TableAlignment as TableColumnAlignment;

/// Axis kinds addressable by rendered-mode native table maintenance UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAxisKind {
    /// Table row axis.
    Row,
    /// Table column axis.
    Column,
}

/// A row or column marker inside one native table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableAxisMarker {
    pub kind: TableAxisKind,
    pub index: usize,
}

/// Visual emphasis level used when previewing or selecting table axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TableAxisHighlight {
    /// No axis emphasis.
    #[default]
    None,
    /// Hover preview emphasis.
    Preview,
    /// Persistent selected-axis emphasis.
    Selected,
}

/// Persistent cell contents for a native table block.
#[derive(Debug, Clone)]
pub struct TableData {
    pub header: Vec<InlineTextTree>,
    pub rows: Vec<Vec<InlineTextTree>>,
    pub alignments: Vec<TableColumnAlignment>,
}

impl PartialEq for TableData {
    fn eq(&self, other: &Self) -> bool {
        self.header == other.header
            && self.rows == other.rows
            && self.alignments == other.alignments
    }
}

impl Eq for TableData {}

impl TableData {
    /// Projects a pure Markdown table into the editor-owned, interactive cell
    /// model. Editing state stays in this package; parsing and canonical
    /// Markdown spelling stay in `gmark-markdown`.
    pub fn from_markdown_value(value: &MarkdownTable) -> Self {
        let mut value = value.clone();
        value.normalize_shape();
        Self {
            header: value
                .header
                .iter()
                .map(table_cell_from_markdown_value)
                .collect(),
            rows: value
                .rows
                .iter()
                .map(|row| row.iter().map(table_cell_from_markdown_value).collect())
                .collect(),
            alignments: value.alignments,
        }
    }

    /// Exposes a rendering-neutral table snapshot for canonical Markdown
    /// serialization. This creates no GPUI entities and has no I/O effects.
    pub fn markdown_value(&self) -> MarkdownTable {
        let mut value = MarkdownTable {
            alignments: self.alignments.clone(),
            header: self
                .header
                .iter()
                .map(table_cell_to_markdown_value)
                .collect(),
            rows: self
                .rows
                .iter()
                .map(|row| row.iter().map(table_cell_to_markdown_value).collect())
                .collect(),
        };
        value.normalize_shape();
        value
    }

    /// Creates an empty table with one header row, `body_rows` body rows, and
    /// `columns` left-aligned columns.
    pub fn new_empty(body_rows: usize, columns: usize) -> Self {
        let columns = columns.max(1);
        let header = (0..columns)
            .map(|_| InlineTextTree::plain(String::new()))
            .collect::<Vec<_>>();
        let rows = (0..body_rows.max(1))
            .map(|_| {
                (0..columns)
                    .map(|_| InlineTextTree::plain(String::new()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let alignments = vec![TableColumnAlignment::Default; columns];
        Self {
            header,
            rows,
            alignments,
        }
    }

    pub fn column_count(&self) -> usize {
        self.header
            .len()
            .max(self.alignments.len())
            .max(self.rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1)
    }

    fn normalize_shape(&mut self) {
        let columns = self.column_count();
        while self.header.len() < columns {
            self.header.push(InlineTextTree::plain(String::new()));
        }
        while self.alignments.len() < columns {
            self.alignments.push(TableColumnAlignment::Default);
        }
        for row in &mut self.rows {
            while row.len() < columns {
                row.push(InlineTextTree::plain(String::new()));
            }
        }
    }

    /// Appends one empty body row while preserving the current column count.
    pub fn append_row(&mut self) {
        self.normalize_shape();
        let columns = self.column_count();
        self.rows.push(
            (0..columns)
                .map(|_| InlineTextTree::plain(String::new()))
                .collect(),
        );
    }

    /// Appends one empty column to the header and every body row.
    pub fn append_column(&mut self, alignment: TableColumnAlignment) {
        self.normalize_shape();
        self.header.push(InlineTextTree::plain(String::new()));
        self.alignments.push(alignment);
        for row in &mut self.rows {
            row.push(InlineTextTree::plain(String::new()));
        }
    }

    /// Inserts an empty row at a visual index (`0` is the header).
    pub fn insert_empty_visual_row(&mut self, visual_index: usize) -> bool {
        self.normalize_shape();
        if visual_index > self.rows.len() + 1 {
            return false;
        }
        let empty = (0..self.column_count())
            .map(|_| InlineTextTree::plain(String::new()))
            .collect::<Vec<_>>();
        if visual_index == 0 {
            let previous = std::mem::replace(&mut self.header, empty);
            self.rows.insert(0, previous);
        } else {
            self.rows.insert(visual_index - 1, empty);
        }
        true
    }

    /// Duplicates one visual row immediately after itself.
    pub fn duplicate_visual_row(&mut self, visual_index: usize) -> bool {
        self.normalize_shape();
        let row = if visual_index == 0 {
            self.header.clone()
        } else if let Some(row) = self.rows.get(visual_index - 1) {
            row.clone()
        } else {
            return false;
        };
        self.rows.insert(visual_index, row);
        true
    }

    pub fn insert_empty_column(&mut self, column: usize, alignment: TableColumnAlignment) -> bool {
        self.normalize_shape();
        if column > self.column_count() {
            return false;
        }
        self.header
            .insert(column, InlineTextTree::plain(String::new()));
        self.alignments.insert(column, alignment);
        for row in &mut self.rows {
            row.insert(column, InlineTextTree::plain(String::new()));
        }
        true
    }

    /// Duplicates one column immediately to its right, including alignment.
    pub fn duplicate_column(&mut self, column: usize) -> bool {
        self.normalize_shape();
        if column >= self.column_count() {
            return false;
        }
        self.header.insert(column + 1, self.header[column].clone());
        self.alignments.insert(column + 1, self.alignments[column]);
        for row in &mut self.rows {
            row.insert(column + 1, row[column].clone());
        }
        true
    }

    /// Clears a rectangular visual-cell selection without changing table shape.
    pub fn clear_cell_rectangle(
        &mut self,
        rows: std::ops::RangeInclusive<usize>,
        columns: std::ops::RangeInclusive<usize>,
    ) -> bool {
        self.normalize_shape();
        let (row_start, row_end) = (*rows.start(), *rows.end());
        let (column_start, column_end) = (*columns.start(), *columns.end());
        if row_start > row_end
            || column_start > column_end
            || row_end > self.rows.len()
            || column_end >= self.column_count()
        {
            return false;
        }
        let mut changed = false;
        for visual_row in row_start..=row_end {
            let row = if visual_row == 0 {
                &mut self.header
            } else {
                &mut self.rows[visual_row - 1]
            };
            for cell in &mut row[column_start..=column_end] {
                changed |= !cell.visible_text().is_empty();
                *cell = InlineTextTree::plain(String::new());
            }
        }
        changed
    }

    /// Sets the alignment of one column if it exists.
    pub fn set_column_alignment(&mut self, column: usize, alignment: TableColumnAlignment) {
        self.normalize_shape();
        if let Some(slot) = self.alignments.get_mut(column) {
            *slot = alignment;
        }
    }

    /// Swaps two rows addressed by their visual index, where row `0` is the
    /// header and rows `1..=rows.len()` are the body rows. Swapping the header
    /// with the first body row exchanges header and body content, mirroring how
    /// the row handles treat the header as just another movable row.
    pub fn swap_visual_rows(&mut self, row_a: usize, row_b: usize) {
        self.normalize_shape();
        let total = self.rows.len() + 1;
        if row_a >= total || row_b >= total || row_a == row_b {
            return;
        }
        match (row_a, row_b) {
            (0, other) | (other, 0) => {
                std::mem::swap(&mut self.header, &mut self.rows[other - 1]);
            }
            (a, b) => self.rows.swap(a - 1, b - 1),
        }
    }

    /// Swaps two columns across header, body, and alignment vectors.
    pub fn swap_columns(&mut self, col_a: usize, col_b: usize) {
        self.normalize_shape();
        let columns = self.column_count();
        if col_a >= columns || col_b >= columns || col_a == col_b {
            return;
        }

        self.header.swap(col_a, col_b);
        self.alignments.swap(col_a, col_b);
        for row in &mut self.rows {
            row.swap(col_a, col_b);
        }
    }

    /// Removes one body row while preserving at least one body row.
    pub fn remove_body_row(&mut self, row_index: usize) {
        self.normalize_shape();
        if row_index >= self.rows.len() {
            return;
        }
        // A table may be left header-only; the editor removes the whole block
        // when the header itself is then deleted.
        self.rows.remove(row_index);
    }

    /// Removes the header row by promoting the first body row into its place.
    /// Returns false (leaving the table unchanged) when there are no body rows,
    /// since a pipe table must keep a header row.
    pub fn remove_header_row(&mut self) -> bool {
        self.normalize_shape();
        if self.rows.is_empty() {
            return false;
        }
        self.header = self.rows.remove(0);
        true
    }

    /// Removes one column while preserving at least one column.
    pub fn remove_column(&mut self, col_index: usize) {
        self.normalize_shape();
        let columns = self.column_count();
        if columns <= 1 || col_index >= columns {
            return;
        }

        self.header.remove(col_index);
        self.alignments.remove(col_index);
        for row in &mut self.rows {
            row.remove(col_index);
        }
    }
}

fn table_cell_from_markdown_value(cell: &MarkdownTableCell) -> InlineTextTree {
    InlineTextTree::from_markdown_values(&cell.inlines)
}

fn table_cell_to_markdown_value(cell: &InlineTextTree) -> MarkdownTableCell {
    MarkdownTableCell {
        source: gmark_markdown::SourceRange::empty(0),
        inlines: cell.markdown_values(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableCellPosition {
    /// Zero-based visual row. Header is row `0`; first body row is `1`.
    pub row: usize,
    pub column: usize,
}

impl TableCellPosition {
    pub fn is_header(self) -> bool {
        self.row == 0
    }

    pub fn body_row_index(self) -> Option<usize> {
        self.row.checked_sub(1)
    }
}

/// Runtime cell editors attached to one native table block.
#[derive(Clone)]
pub struct TableRuntime {
    pub header: Vec<Entity<Block>>,
    pub rows: Vec<Vec<Entity<Block>>>,
}

impl TableRuntime {
    pub fn cell(&self, position: TableCellPosition) -> Option<Entity<Block>> {
        if position.is_header() {
            self.header.get(position.column).cloned()
        } else {
            self.rows
                .get(position.body_row_index()?)
                .and_then(|row| row.get(position.column))
                .cloned()
        }
    }
}

mod layout;
mod parsing;

pub use layout::TableColumnLayout;
pub use parsing::*;
