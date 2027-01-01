// @author kongweiguang

//! Table selection geometry, TSV matrix parsing, and cell runtime binding.

use gpui::Entity;

use crate::blocks::Block;
use crate::markdown::table::TableCellPosition;

pub mod selection;

pub use selection::{TableCellRectangle, parse_tsv_matrix};

/// Runtime binding between a single table cell block and its owning table block.
#[derive(Clone)]
pub struct TableCellBinding {
    pub table_block: Entity<Block>,
    pub cell: Entity<Block>,
    pub position: TableCellPosition,
}
