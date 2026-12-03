// @author kongweiguang

//! Tabular CSV/TSV subdomain: continuous horizontal scroll with O(visible cols) virtualization,
//! resizable and pinnable columns, offset-tracked inline cell editing, atomic row/column mutations,
//! column filtering, and bounded sorting.

mod cells;
pub mod context_menu;
mod horizontal;
pub mod layout;
pub mod model;
pub mod mutations;
pub mod query;
pub mod render;
mod scrollbar;
pub mod state;
mod toolbar;
mod view_actions;

pub use layout::{
    HorizontalColumnSlice, TABULAR_CELL_WIDTH, TABULAR_ROW_HEIGHT, TABULAR_ROW_NUMBER_WIDTH,
    compute_horizontal_slice, tabular_cell_width_px, tabular_grid_width,
    tabular_grid_width_for_font, tabular_row_height_px, tabular_row_number_width_px,
    tabular_visible_column_capacity, tabular_visible_column_capacity_for_font,
};
pub use model::{
    AUTO_FIT_MAX_COLUMN_WIDTH, ColumnSort, DEFAULT_COLUMN_WINDOW, MAX_COLUMN_WIDTH,
    MIN_COLUMN_WIDTH, PreparedTabularEdit, SortDirection, TabularCellCoord, TabularLayoutSnapshot,
    TabularModel, compare_cell_values, delimited_record_terminator,
};
pub use mutations::{
    PreparedTabularDocumentEdit, default_inserted_column_name, detect_document_line_ending,
    prepare_delete_column, prepare_delete_row, prepare_insert_column, prepare_insert_row,
};
pub use state::{
    ColumnResizeDrag, HorizontalScrollDrag, PreparedTabularOutcome, TabularState,
    truncate_bounded_delimited_bytes,
};
