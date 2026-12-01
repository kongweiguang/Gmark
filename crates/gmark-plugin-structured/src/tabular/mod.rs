// @author kongweiguang

//! Tabular CSV/TSV subdomain: virtualized sliding window, offset-tracked inline cell editing,
//! column filtering, and bounded sorting.

pub mod layout;
pub mod model;
pub mod render;
pub mod state;

pub use layout::{
    TABULAR_CELL_WIDTH, TABULAR_ROW_HEIGHT, TABULAR_ROW_NUMBER_WIDTH, tabular_grid_width,
    tabular_visible_column_capacity,
};
pub use model::{
    ColumnSort, DEFAULT_COLUMN_WINDOW, SortDirection, TabularCellCoord, TabularModel,
    delimited_record_terminator,
};
pub use state::TabularState;
