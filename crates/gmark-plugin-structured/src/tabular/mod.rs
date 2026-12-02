// @author kongweiguang

//! Tabular CSV/TSV subdomain: virtualized sliding window, offset-tracked inline cell editing,
//! column filtering, and bounded sorting.

pub mod layout;
pub mod model;
pub mod query;
pub mod render;
pub mod state;
mod toolbar;

pub use layout::{
    TABULAR_CELL_WIDTH, TABULAR_ROW_HEIGHT, TABULAR_ROW_NUMBER_WIDTH, tabular_cell_width_px,
    tabular_grid_width, tabular_grid_width_for_font, tabular_row_height_px,
    tabular_row_number_width_px, tabular_visible_column_capacity,
    tabular_visible_column_capacity_for_font,
};
pub use model::{
    ColumnSort, DEFAULT_COLUMN_WINDOW, PreparedTabularEdit, SortDirection, TabularCellCoord,
    TabularModel, compare_cell_values, delimited_record_terminator,
};
pub use state::{PreparedTabularOutcome, TabularState, truncate_bounded_delimited_bytes};
