// @author kongweiguang

//! 表格选区几何、TSV 矩阵解析与单元格运行时绑定。

use gpui::Entity;

use crate::blocks::Block;
use crate::markdown::table::TableCellPosition;

pub mod selection;

pub use selection::{TableCellRectangle, parse_tsv_matrix};

/// 单个表格单元格块与其所属表格块之间的运行时绑定。
#[derive(Clone)]
pub struct TableCellBinding {
    pub table_block: Entity<Block>,
    pub cell: Entity<Block>,
    pub position: TableCellPosition,
}
