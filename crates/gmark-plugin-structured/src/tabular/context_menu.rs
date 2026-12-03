// @author kongweiguang

//! Right-click context menu entry builder and command codec for CSV/TSV tabular cells and headers.

use gmark_plugin_sdk::{DocumentCommand, OverlayMenuEntry};
use gpui::{App, SharedString};

use crate::i18n;

use super::model::{SortDirection, TabularCellCoord};

const TABULAR_EDIT_PREFIX: &str = "structured:tabular:edit_cell:";
const TABULAR_COPY_PREFIX: &str = "structured:tabular:copy_cell:";
const TABULAR_INSERT_ROW_ABOVE_PREFIX: &str = "structured:tabular:insert_row_above:";
const TABULAR_INSERT_ROW_BELOW_PREFIX: &str = "structured:tabular:insert_row_below:";
const TABULAR_DELETE_ROW_PREFIX: &str = "structured:tabular:delete_row:";
const TABULAR_INSERT_COL_LEFT_PREFIX: &str = "structured:tabular:insert_col_left:";
const TABULAR_INSERT_COL_RIGHT_PREFIX: &str = "structured:tabular:insert_col_right:";
const TABULAR_DELETE_COL_PREFIX: &str = "structured:tabular:delete_col:";
const TABULAR_AUTOFIT_COL_PREFIX: &str = "structured:tabular:autofit_col:";
const TABULAR_RESET_COL_WIDTH_PREFIX: &str = "structured:tabular:reset_col_width:";
const TABULAR_TOGGLE_PIN_CMD: &str = "structured:tabular:toggle_pin_first_col";
const TABULAR_SORT_ASC_PREFIX: &str = "structured:tabular:sort_asc:";
const TABULAR_SORT_DESC_PREFIX: &str = "structured:tabular:sort_desc:";
const TABULAR_JUMP_PREFIX: &str = "structured:tabular:jump_source:";

/// Context metadata needed to build accurate enabled/disabled states for the tabular context menu.
#[derive(Clone, Copy, Debug)]
pub struct TabularContextMenuInfo {
    pub read_only: bool,
    pub has_headers: bool,
    pub truncated: bool,
    pub column_count: usize,
    pub pinned_first_col: bool,
}

/// Decoded semantic action emitted by a tabular right-click context menu entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabularContextAction {
    EditCell(TabularCellCoord),
    CopyCell(TabularCellCoord),
    InsertRowAbove(Option<u64>),
    InsertRowBelow(Option<u64>),
    DeleteRow(u64),
    InsertColumnLeft(usize),
    InsertColumnRight(usize),
    DeleteColumn(usize),
    AutoFitColumn(usize),
    ResetColumnWidth(usize),
    TogglePinFirstColumn,
    SortColumn(usize, SortDirection),
    JumpToSource(Option<u64>),
}

/// Builds localized right-click context menu entries for a CSV/TSV cell or column header,
/// disabling all mutating entries in Preview / read-only mode or when structurally disallowed.
#[must_use]
pub fn build_tabular_menu_entries(
    coord: TabularCellCoord,
    info: TabularContextMenuInfo,
    cx: &App,
) -> Vec<OverlayMenuEntry> {
    let zh = i18n::is_chinese(cx);
    let edit_disabled = info.read_only || (coord.record.is_none() && !info.has_headers);
    let row_token = encode_tabular_row(coord.record);
    let col = coord.column;
    let is_header = coord.record.is_none();
    let edit_label = match (zh, is_header) {
        (true, true) => "编辑列名",
        (true, false) => "编辑单元格",
        (false, true) => "Edit Column Header",
        (false, false) => "Edit Cell",
    };
    let copy_label = match (zh, is_header) {
        (true, true) => "复制列名",
        (true, false) => "复制单元格",
        (false, true) => "Copy Column Header",
        (false, false) => "Copy Cell",
    };
    let has_cols = info.column_count > 0;
    let col_edit_disabled = info.read_only || info.truncated;

    vec![
        menu_entry(
            "tabular-ctx-edit",
            SharedString::from(edit_label),
            Some("Enter".into()),
            edit_disabled,
            false,
            format!("{TABULAR_EDIT_PREFIX}{row_token}:{col}"),
        ),
        menu_entry(
            "tabular-ctx-copy",
            SharedString::from(copy_label),
            None,
            false,
            false,
            format!("{TABULAR_COPY_PREFIX}{row_token}:{col}"),
        ),
        menu_entry(
            "tabular-ctx-insert-row-above",
            i18n::tabular_ctx_insert_row_above(cx),
            None,
            info.read_only || is_header,
            false,
            format!("{TABULAR_INSERT_ROW_ABOVE_PREFIX}{row_token}"),
        ),
        menu_entry(
            "tabular-ctx-insert-row-below",
            i18n::tabular_ctx_insert_row_below(cx),
            None,
            info.read_only,
            false,
            format!("{TABULAR_INSERT_ROW_BELOW_PREFIX}{row_token}"),
        ),
        menu_entry(
            "tabular-ctx-delete-row",
            i18n::tabular_ctx_delete_row(cx),
            None,
            info.read_only || is_header,
            true,
            format!("{TABULAR_DELETE_ROW_PREFIX}{row_token}"),
        ),
        menu_entry(
            "tabular-ctx-insert-col-left",
            i18n::tabular_ctx_insert_col_left(cx),
            None,
            col_edit_disabled,
            false,
            format!("{TABULAR_INSERT_COL_LEFT_PREFIX}{col}"),
        ),
        menu_entry(
            "tabular-ctx-insert-col-right",
            i18n::tabular_ctx_insert_col_right(cx),
            None,
            col_edit_disabled,
            false,
            format!("{TABULAR_INSERT_COL_RIGHT_PREFIX}{col}"),
        ),
        menu_entry(
            "tabular-ctx-delete-col",
            i18n::tabular_ctx_delete_col(cx),
            None,
            col_edit_disabled || info.column_count <= 1,
            true,
            format!("{TABULAR_DELETE_COL_PREFIX}{col}"),
        ),
        menu_entry(
            "tabular-ctx-autofit-col",
            i18n::tabular_ctx_autofit_col(cx),
            None,
            !has_cols,
            false,
            format!("{TABULAR_AUTOFIT_COL_PREFIX}{col}"),
        ),
        menu_entry(
            "tabular-ctx-reset-col-width",
            i18n::tabular_ctx_reset_col_width(cx),
            None,
            !has_cols,
            false,
            format!("{TABULAR_RESET_COL_WIDTH_PREFIX}{col}"),
        ),
        menu_entry(
            "tabular-ctx-toggle-pin",
            i18n::tabular_ctx_pin_first_col(cx, info.pinned_first_col),
            None,
            !has_cols,
            false,
            TABULAR_TOGGLE_PIN_CMD.to_owned(),
        ),
        menu_entry(
            "tabular-ctx-sort-asc",
            SharedString::from(if zh {
                "按此列升序排序"
            } else {
                "Sort Column Ascending"
            }),
            None,
            !has_cols,
            false,
            format!("{TABULAR_SORT_ASC_PREFIX}{col}"),
        ),
        menu_entry(
            "tabular-ctx-sort-desc",
            SharedString::from(if zh {
                "按此列降序排序"
            } else {
                "Sort Column Descending"
            }),
            None,
            !has_cols,
            false,
            format!("{TABULAR_SORT_DESC_PREFIX}{col}"),
        ),
        menu_entry(
            "tabular-ctx-jump-source",
            SharedString::from(if zh {
                "跳至对应源码行"
            } else {
                "Jump to Source Line"
            }),
            None,
            false,
            false,
            format!("{TABULAR_JUMP_PREFIX}{row_token}"),
        ),
    ]
}

/// Decodes a custom command string produced by [`build_tabular_menu_entries`].
#[must_use]
pub fn parse_tabular_context_action(raw: &str) -> Option<TabularContextAction> {
    if let Some(rest) = raw.strip_prefix(TABULAR_EDIT_PREFIX) {
        return parse_tabular_coord(rest).map(TabularContextAction::EditCell);
    }
    if let Some(rest) = raw.strip_prefix(TABULAR_COPY_PREFIX) {
        return parse_tabular_coord(rest).map(TabularContextAction::CopyCell);
    }
    if let Some(row_str) = raw.strip_prefix(TABULAR_INSERT_ROW_ABOVE_PREFIX) {
        return parse_tabular_row(row_str).map(TabularContextAction::InsertRowAbove);
    }
    if let Some(row_str) = raw.strip_prefix(TABULAR_INSERT_ROW_BELOW_PREFIX) {
        return parse_tabular_row(row_str).map(TabularContextAction::InsertRowBelow);
    }
    if let Some(row_str) = raw.strip_prefix(TABULAR_DELETE_ROW_PREFIX) {
        return row_str
            .parse::<u64>()
            .ok()
            .map(TabularContextAction::DeleteRow);
    }
    if let Some(col_str) = raw.strip_prefix(TABULAR_INSERT_COL_LEFT_PREFIX) {
        return col_str
            .parse::<usize>()
            .ok()
            .map(TabularContextAction::InsertColumnLeft);
    }
    if let Some(col_str) = raw.strip_prefix(TABULAR_INSERT_COL_RIGHT_PREFIX) {
        return col_str
            .parse::<usize>()
            .ok()
            .map(TabularContextAction::InsertColumnRight);
    }
    if let Some(col_str) = raw.strip_prefix(TABULAR_DELETE_COL_PREFIX) {
        return col_str
            .parse::<usize>()
            .ok()
            .map(TabularContextAction::DeleteColumn);
    }
    if let Some(col_str) = raw.strip_prefix(TABULAR_AUTOFIT_COL_PREFIX) {
        return col_str
            .parse::<usize>()
            .ok()
            .map(TabularContextAction::AutoFitColumn);
    }
    if let Some(col_str) = raw.strip_prefix(TABULAR_RESET_COL_WIDTH_PREFIX) {
        return col_str
            .parse::<usize>()
            .ok()
            .map(TabularContextAction::ResetColumnWidth);
    }
    if raw == TABULAR_TOGGLE_PIN_CMD {
        return Some(TabularContextAction::TogglePinFirstColumn);
    }
    if let Some(col_str) = raw.strip_prefix(TABULAR_SORT_ASC_PREFIX) {
        return col_str
            .parse::<usize>()
            .ok()
            .map(|c| TabularContextAction::SortColumn(c, SortDirection::Ascending));
    }
    if let Some(col_str) = raw.strip_prefix(TABULAR_SORT_DESC_PREFIX) {
        return col_str
            .parse::<usize>()
            .ok()
            .map(|c| TabularContextAction::SortColumn(c, SortDirection::Descending));
    }
    if let Some(row_str) = raw.strip_prefix(TABULAR_JUMP_PREFIX) {
        return parse_tabular_row(row_str).map(TabularContextAction::JumpToSource);
    }
    None
}

fn menu_entry(
    id: &'static str,
    label: SharedString,
    shortcut: Option<SharedString>,
    disabled: bool,
    danger: bool,
    command: String,
) -> OverlayMenuEntry {
    OverlayMenuEntry {
        id: id.into(),
        label,
        shortcut,
        disabled,
        danger,
        command: Some(DocumentCommand::Custom(command)),
    }
}

fn encode_tabular_row(record: Option<u64>) -> String {
    match record {
        Some(rec) => rec.to_string(),
        None => "header".to_owned(),
    }
}

fn parse_tabular_row(token: &str) -> Option<Option<u64>> {
    if token == "header" {
        Some(None)
    } else {
        token.parse::<u64>().ok().map(Some)
    }
}

fn parse_tabular_coord(raw: &str) -> Option<TabularCellCoord> {
    let (row_str, col_str) = raw.split_once(':')?;
    let record = parse_tabular_row(row_str)?;
    let column = col_str.parse::<usize>().ok()?;
    Some(TabularCellCoord { record, column })
}
