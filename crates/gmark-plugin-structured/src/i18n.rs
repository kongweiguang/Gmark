// @author kongweiguang

//! Locale-aware UI strings for `gmark-plugin-structured`.
//!
//! Reuses `gmark_ui::i18n::I18nManager` / `I18nStrings` whenever a key exists,
//! and provides concise Simplified Chinese / English fallbacks for structured-view chrome.

mod json_graph;

use std::sync::Arc;

use gmark_document_core::FormatId;
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

use crate::view::{StructuredDomain, StructuredViewMode};

pub use json_graph::*;

/// Returns the current global `I18nStrings` snapshot, falling back to `en-US` in headless tests.
#[must_use]
pub fn current_strings(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// Returns `true` when `language_id` selects a Chinese locale (`zh`, `zh-CN`, `zh-Hans`, etc.).
#[must_use]
pub fn is_chinese_language_id(language_id: &str) -> bool {
    language_id.trim().to_ascii_lowercase().starts_with("zh")
}

/// Returns `true` when the active global `I18nManager` locale is Chinese.
#[must_use]
pub fn is_chinese(cx: &App) -> bool {
    cx.try_global::<I18nManager>().is_some_and(|manager| {
        is_chinese_language_id(manager.current_language_id())
            || manager.strings().menu_file == "文件"
    })
}

pub(crate) fn pick(cx: &App, zh: &'static str, en: &'static str) -> SharedString {
    SharedString::from(if is_chinese(cx) { zh } else { en })
}

/// Maps a structured `FormatId` to a human-readable badge/status-bar language label.
///
/// Guarantees `FormatId::JSON_LINES` renders as `"JSONL"` (never raw `"JSON_LINES"`), and
/// `FormatId::CSV` / `FormatId::TSV` render as `"CSV"` / `"TSV"` (never `"text"`).
#[must_use]
pub fn format_language_label(format_id: &FormatId) -> &'static str {
    if *format_id == FormatId::CSV {
        "CSV"
    } else if *format_id == FormatId::TSV {
        "TSV"
    } else if *format_id == FormatId::JSON_LINES {
        "JSONL"
    } else if *format_id == FormatId::JSON {
        "JSON"
    } else {
        "TEXT"
    }
}

/// Localized canonical label for Live presentation mode (`实时编辑` / `Live`).
#[must_use]
pub fn mode_live(cx: &App) -> SharedString {
    pick(cx, "实时编辑", "Live")
}

/// Localized canonical label for Source presentation mode (`源码` / `Source`).
#[must_use]
pub fn mode_source(cx: &App) -> SharedString {
    pick(cx, "源码", "Source")
}

/// Localized canonical label for Split presentation mode (`分屏` / `Split`).
#[must_use]
pub fn mode_split(cx: &App) -> SharedString {
    pick(cx, "分屏", "Split")
}

/// Localized canonical label for read-only Preview presentation mode (`预览` / `Preview`).
#[must_use]
pub fn mode_preview(cx: &App) -> SharedString {
    pick(cx, "预览", "Preview")
}

/// Localized status-bar mode label for `StructuredSurfaceView`.
#[must_use]
pub fn status_bar_mode_label(
    cx: &App,
    mode: StructuredViewMode,
    _domain: &StructuredDomain,
) -> SharedString {
    match mode {
        StructuredViewMode::Live => mode_live(cx),
        StructuredViewMode::Source => mode_source(cx),
        StructuredViewMode::Split => mode_split(cx),
        StructuredViewMode::Preview => mode_preview(cx),
    }
}

// ---- Tabular (CSV / TSV) ----

/// Localized placeholder for the CSV/TSV row filter input.
#[must_use]
pub fn tabular_filter_placeholder(cx: &App) -> SharedString {
    pick(cx, "筛选行…", "Filter rows…")
}

/// Localized first-row header toggle button label in the CSV/TSV toolbar.
#[must_use]
pub fn tabular_first_row_header(cx: &App) -> SharedString {
    pick(cx, "首行表头", "Header Row")
}

/// Localized previous-columns button label.
#[must_use]
pub fn tabular_prev_cols(cx: &App) -> SharedString {
    pick(cx, "◀ 列", "◀ Cols")
}

/// Localized next-columns button label.
#[must_use]
pub fn tabular_next_cols(cx: &App) -> SharedString {
    pick(cx, "列 ▶", "Cols ▶")
}

/// Localized column/row pager summary in the CSV/TSV toolbar.
#[must_use]
pub fn tabular_pager_summary(
    cx: &App,
    col_start_one_based: usize,
    col_end: usize,
    total_cols: usize,
    visible_rows: usize,
    total_rows: u64,
) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!(
            "列 {col_start_one_based}-{col_end} / {total_cols} · 行 {visible_rows}/{total_rows}"
        ))
    } else {
        SharedString::from(format!(
            "Cols {col_start_one_based}-{col_end} / {total_cols} · Rows {visible_rows}/{total_rows}"
        ))
    }
}

/// Localized fallback header name for an unnamed or synthetic column.
#[must_use]
pub fn tabular_column_fallback(cx: &App, one_based_col: usize) -> String {
    if is_chinese(cx) {
        format!("第 {one_based_col} 列")
    } else {
        format!("Column {one_based_col}")
    }
}

/// Localized read-only edit error for CSV/TSV tables.
#[must_use]
pub fn tabular_read_only_error(cx: &App) -> SharedString {
    pick(
        cx,
        "非 UTF-8 或只读表格无法编辑。",
        "Non-UTF-8 or read-only table cannot be edited.",
    )
}

/// Localized empty-state message for CSV/TSV tables.
#[must_use]
pub fn tabular_empty_state(cx: &App, has_filter: bool) -> SharedString {
    if has_filter {
        pick(cx, "没有匹配的表格行", "No matching rows")
    } else {
        pick(cx, "空表格文档", "Empty table document")
    }
}

/// Localized truncation hint when a very large CSV exceeds the bounded projection read cap.
#[must_use]
pub fn tabular_truncated_notice(cx: &App) -> SharedString {
    pick(
        cx,
        "文件过大，仅投影前 16 MiB 内容",
        "Large file: showing bounded 16 MiB prefix",
    )
}

/// Localized tooltip for the `Rows × Columns` status-bar segment.
#[must_use]
pub fn tabular_rows_cols_tooltip(cx: &App) -> SharedString {
    pick(cx, "行数 × 列数", "Rows × Columns")
}

/// Localized compact Freeze Col 1 toggle label in the CSV/TSV toolbar.
#[must_use]
pub fn tabular_freeze_col_one(cx: &App, pinned: bool) -> SharedString {
    if pinned {
        pick(cx, "首列已冻结", "Col 1 Frozen")
    } else {
        pick(cx, "冻结首列", "Freeze Col 1")
    }
}

/// Localized compact `+ Row` toolbar button label.
#[must_use]
pub fn tabular_add_row(cx: &App) -> SharedString {
    pick(cx, "新增行", "Row")
}

/// Localized context menu entry: insert an empty row above the clicked row.
#[must_use]
pub fn tabular_ctx_insert_row_above(cx: &App) -> SharedString {
    pick(cx, "在上方插入行", "Insert Row Above")
}

/// Localized context menu entry: insert an empty row below the clicked row.
#[must_use]
pub fn tabular_ctx_insert_row_below(cx: &App) -> SharedString {
    pick(cx, "在下方插入行", "Insert Row Below")
}

/// Localized context menu entry: delete the clicked row.
#[must_use]
pub fn tabular_ctx_delete_row(cx: &App) -> SharedString {
    pick(cx, "删除当前行", "Delete Row")
}

/// Localized context menu entry: insert an empty column to the left of the clicked column.
#[must_use]
pub fn tabular_ctx_insert_col_left(cx: &App) -> SharedString {
    pick(cx, "在左侧插入列", "Insert Column Left")
}

/// Localized context menu entry: insert an empty column to the right of the clicked column.
#[must_use]
pub fn tabular_ctx_insert_col_right(cx: &App) -> SharedString {
    pick(cx, "在右侧插入列", "Insert Column Right")
}

/// Localized context menu entry: delete the clicked column.
#[must_use]
pub fn tabular_ctx_delete_col(cx: &App) -> SharedString {
    pick(cx, "删除当前列", "Delete Column")
}

/// Localized context menu entry: auto-fit the clicked column's width from sampled content.
#[must_use]
pub fn tabular_ctx_autofit_col(cx: &App) -> SharedString {
    pick(cx, "自适应列宽", "Auto-fit Column Width")
}

/// Localized context menu entry: reset the clicked column's width to default.
#[must_use]
pub fn tabular_ctx_reset_col_width(cx: &App) -> SharedString {
    pick(cx, "重置列宽", "Reset Column Width")
}

/// Localized context menu entry: freeze or unfreeze column 1.
#[must_use]
pub fn tabular_ctx_pin_first_col(cx: &App, pinned: bool) -> SharedString {
    if pinned {
        pick(cx, "取消冻结首列", "Unfreeze First Column")
    } else {
        pick(cx, "冻结首列", "Freeze First Column")
    }
}

/// Localized error when column insert/delete is attempted on a truncated large CSV/TSV file.
#[must_use]
pub fn tabular_truncated_column_edit_error(cx: &App) -> SharedString {
    pick(
        cx,
        "文件过大（仅投影前 16 MiB），无法执行整表增删列。",
        "Cannot insert or delete columns on a truncated large file (> 16 MiB).",
    )
}

/// Localized error when attempting to delete the only remaining column of a table.
#[must_use]
pub fn tabular_last_column_delete_error(cx: &App) -> SharedString {
    pick(
        cx,
        "无法删除最后一列。",
        "Cannot delete the last remaining column.",
    )
}

// ---- JSON Lines (JSONL) ----

/// Localized placeholder for the JSONL record filter input.
#[must_use]
pub fn jsonl_filter_placeholder(cx: &App) -> SharedString {
    pick(cx, "筛选 JSONL 记录…", "Filter JSONL records…")
}

/// Localized placeholder for the JSONL single-line record editor.
#[must_use]
pub fn jsonl_edit_placeholder(cx: &App) -> SharedString {
    pick(
        cx,
        "输入合法的单行 JSON 值…",
        "Valid single-line JSON value…",
    )
}

/// Localized toolbar button label for appending a new JSONL record line.
#[must_use]
pub fn jsonl_add_record(cx: &App) -> SharedString {
    pick(cx, "添加记录", "Add Record")
}

/// Localized toolbar validation statistics for JSONL.
#[must_use]
pub fn jsonl_validation_summary(cx: &App, total: u64, valid: u64, invalid: u64) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("{total} 条记录 · {valid} 有效 · {invalid} 无效"))
    } else {
        SharedString::from(format!(
            "{total} records · {valid} valid · {invalid} invalid"
        ))
    }
}

/// Localized compact status-bar validation segment for JSONL.
#[must_use]
pub fn jsonl_status_summary(cx: &App, valid: u64, total: u64, invalid: u64) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("{valid}/{total} 有效 ({invalid} 异常)"))
    } else {
        SharedString::from(format!("{valid}/{total} ok ({invalid} err)"))
    }
}

/// Localized tooltip for the JSONL status-bar segment.
#[must_use]
pub fn jsonl_status_tooltip(cx: &App) -> SharedString {
    pick(
        cx,
        "JSONL 流式校验统计",
        "JSONL streaming validation summary",
    )
}

/// Localized empty-state message for JSONL views.
#[must_use]
pub fn jsonl_empty_state(cx: &App, has_filter: bool) -> SharedString {
    if has_filter {
        pick(cx, "没有匹配的 JSONL 记录", "No matching JSONL records")
    } else {
        pick(cx, "空 JSONL 文档", "Empty JSONL document")
    }
}

/// Localized error prefix shown on invalid JSONL rows.
#[must_use]
pub fn jsonl_row_error(cx: &App, err: &str) -> String {
    if is_chinese(cx) {
        format!("错误：{err}")
    } else {
        format!("Error: {err}")
    }
}

/// Localized read-only edit error for JSONL files.
#[must_use]
pub fn jsonl_read_only_error(cx: &App) -> SharedString {
    pick(
        cx,
        "非 UTF-8 或只读 JSONL 文件无法编辑。",
        "Non-UTF-8 or read-only JSONL file cannot be edited.",
    )
}

/// Localized syntax error when committing an invalid JSONL line edit.
#[must_use]
pub fn jsonl_invalid_line_error(cx: &App, err: &str) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("无效的 JSON 行：{err}"))
    } else {
        SharedString::from(format!("Invalid JSON line: {err}"))
    }
}

/// Localized stale-revision error when source changed while a JSONL record edit was open.
#[must_use]
pub fn jsonl_edit_stale_error(cx: &App) -> SharedString {
    pick(
        cx,
        "源文档在编辑打开后已变更，请重新打开该记录后再提交。",
        "Source changed since edit opened; reopen the record before committing.",
    )
}

/// Localized single-line enforcement error for JSONL edits.
#[must_use]
pub fn jsonl_multiline_error(cx: &App) -> SharedString {
    pick(
        cx,
        "JSONL 记录必须为单行合法 JSON。",
        "JSONL record must be a single-line valid JSON value.",
    )
}
