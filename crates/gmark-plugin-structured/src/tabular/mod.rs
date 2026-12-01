// @author kongweiguang

//! Tabular CSV/TSV subdomain: virtualized sliding window, offset-tracked inline cell editing,
//! column filtering, and bounded sorting.

pub mod model;
pub mod render;
pub mod state;

pub use model::{
    ColumnSort, DEFAULT_COLUMN_WINDOW, SortDirection, TabularCellCoord, TabularModel,
    delimited_record_terminator,
};
pub use state::TabularState;
