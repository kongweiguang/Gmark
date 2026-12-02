// @author kongweiguang

//! Locale-aware UI strings for `gmark-plugin-structured`.
//!
//! Reuses `gmark_ui::i18n::I18nManager` / `I18nStrings` whenever a key exists,
//! and provides concise Simplified Chinese / English fallbacks for structured-view chrome.

use std::sync::Arc;

use gmark_document_core::FormatId;
use gmark_json_graph::JsonValueKind;
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

use crate::view::{StructuredDomain, StructuredViewMode};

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

fn pick(cx: &App, zh: &'static str, en: &'static str) -> SharedString {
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

/// Localized label for Source presentation mode.
#[must_use]
pub fn mode_source(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).status_bar_mode_source.clone())
}

/// Localized label for Split presentation mode.
#[must_use]
pub fn mode_split(cx: &App) -> SharedString {
    pick(cx, "分屏", "Split")
}

/// Localized label for read-only Preview presentation mode.
#[must_use]
pub fn mode_preview(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).status_bar_mode_preview.clone())
}

/// Localized label for the format-specific Live mode (`Table` / `JSONL` / `JSON Graph`).
#[must_use]
pub fn domain_structure_label(cx: &App, domain: &StructuredDomain) -> SharedString {
    match domain {
        StructuredDomain::JsonGraph(_) => pick(cx, "JSON 图谱", "JSON Graph"),
        StructuredDomain::Tabular(_) => pick(cx, "表格", "Table"),
        StructuredDomain::JsonLines(_) => SharedString::from("JSONL"),
    }
}

/// Localized status-bar mode label for `StructuredSurfaceView`.
#[must_use]
pub fn status_bar_mode_label(
    cx: &App,
    mode: StructuredViewMode,
    domain: &StructuredDomain,
) -> SharedString {
    match mode {
        StructuredViewMode::Source => mode_source(cx),
        StructuredViewMode::Live => domain_structure_label(cx, domain),
        StructuredViewMode::Split => SharedString::from(format!(
            "{} · {}",
            mode_split(cx),
            domain_structure_label(cx, domain)
        )),
        StructuredViewMode::Preview => mode_preview(cx),
    }
}

// ---- Tabular (CSV / TSV) ----

/// Localized placeholder for the CSV/TSV row filter input.
#[must_use]
pub fn tabular_filter_placeholder(cx: &App) -> SharedString {
    pick(cx, "筛选行…", "Filter rows…")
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

/// Localized fallback header name for an unnamed column.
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

/// Localized tooltip for the `Rows × Columns` status-bar segment.
#[must_use]
pub fn tabular_rows_cols_tooltip(cx: &App) -> SharedString {
    pick(cx, "行数 × 列数", "Rows × Columns")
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
    pick(cx, "输入合法的单行 JSON 值…", "Valid single-line JSON value…")
}

/// Localized toolbar validation statistics for JSONL.
#[must_use]
pub fn jsonl_validation_summary(cx: &App, total: u64, valid: u64, invalid: u64) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("{total} 条记录 · {valid} 有效 · {invalid} 无效"))
    } else {
        SharedString::from(format!("{total} records · {valid} valid · {invalid} invalid"))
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
    pick(cx, "JSONL 流式校验统计", "JSONL streaming validation summary")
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

// ---- JSON Graph ----

/// Localized placeholder for the JSON Graph filter input.
#[must_use]
pub fn json_graph_filter_placeholder(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).json_graph_search_placeholder.clone())
}

/// Localized placeholder for the JSON Graph value edit input.
#[must_use]
pub fn json_graph_edit_placeholder(cx: &App) -> SharedString {
    pick(cx, "输入合法的 JSON 值…", "Valid JSON value…")
}

/// Localized previous-match button label in JSON Graph toolbar.
#[must_use]
pub fn json_graph_prev_match(cx: &App) -> SharedString {
    pick(cx, "上一个", "Prev")
}

/// Localized next-match button label in JSON Graph toolbar.
#[must_use]
pub fn json_graph_next_match(cx: &App) -> SharedString {
    pick(cx, "下一个", "Next")
}

/// Localized Fit-to-viewport button label in JSON Graph toolbar.
#[must_use]
pub fn json_graph_fit(cx: &App) -> SharedString {
    pick(cx, "适配视图", "Fit")
}

/// Localized zero-matches label in JSON Graph toolbar.
#[must_use]
pub fn json_graph_zero_matches(cx: &App) -> SharedString {
    pick(cx, "0 个匹配", "0 matches")
}

/// Localized node count label in JSON Graph toolbar & status bar.
#[must_use]
pub fn json_graph_nodes_count(cx: &App, count: usize) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("{count} 个节点"))
    } else {
        SharedString::from(format!("{count} nodes"))
    }
}

/// Localized tooltip for the JSON Graph status-bar node-count segment.
#[must_use]
pub fn json_graph_nodes_tooltip(cx: &App) -> SharedString {
    pick(cx, "JSON 图谱投影节点数", "JSON Graph projected nodes")
}

/// Localized empty-document placeholder in JSON Graph canvas.
#[must_use]
pub fn json_graph_empty_doc(cx: &App) -> SharedString {
    pick(cx, "空 JSON 文档", "Empty JSON document")
}

/// Localized overflow row expansion label (`+N more…` / `再显示 N 项`).
#[must_use]
pub fn json_graph_more_rows(cx: &App, hidden_count: usize) -> String {
    current_strings(cx)
        .json_graph_show_more_template
        .replace("{count}", &hidden_count.to_string())
}

/// Localized empty-container fallback text inside a JSON Graph card.
#[must_use]
pub fn json_graph_empty_value(cx: &App) -> &'static str {
    if is_chinese(cx) { "空" } else { "empty" }
}

/// Localized context-menu "Edit Value" label.
#[must_use]
pub fn json_graph_menu_edit(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).json_graph_edit_value.clone())
}

/// Localized context-menu "Copy JSON" label.
#[must_use]
pub fn json_graph_menu_copy(cx: &App) -> SharedString {
    pick(cx, "复制 JSON", "Copy JSON")
}

/// Localized context-menu "Toggle Collapse" label.
#[must_use]
pub fn json_graph_menu_toggle_collapse(cx: &App, collapsed: bool) -> SharedString {
    let strings = current_strings(cx);
    if collapsed {
        SharedString::from(strings.json_graph_expand.clone())
    } else {
        SharedString::from(strings.json_graph_collapse.clone())
    }
}

/// Localized JSON value edit modal title.
#[must_use]
pub fn json_graph_edit_title(cx: &App, label: &str) -> SharedString {
    SharedString::from(format!(
        "{} · {label}",
        current_strings(cx).json_graph_edit_value
    ))
}

/// Localized Cancel button label.
#[must_use]
pub fn cancel_label(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).preferences_cancel.clone())
}

/// Localized Apply button label.
#[must_use]
pub fn apply_label(cx: &App) -> SharedString {
    pick(cx, "应用", "Apply")
}

/// Localized read-only error in JSON Graph edit modal.
#[must_use]
pub fn json_graph_edit_read_only_error(cx: &App) -> SharedString {
    pick(
        cx,
        "非 UTF-8 或只读文档无法编辑。",
        "Non-UTF-8 or read-only document cannot be edited.",
    )
}

/// Localized oversized-value error in JSON Graph edit modal.
#[must_use]
pub fn json_graph_edit_too_large_error(cx: &App, bytes: u64) -> SharedString {
    SharedString::from(
        current_strings(cx)
            .json_graph_edit_too_large_template
            .replace("{bytes}", &bytes.to_string()),
    )
}

/// Localized stale-revision error in JSON Graph edit modal.
#[must_use]
pub fn json_graph_edit_stale_error(cx: &App) -> SharedString {
    pick(
        cx,
        "源文档在编辑打开后已变更，请先重新加载当前值。",
        "Source changed since edit opened; reload value first.",
    )
}

/// Localized invalid-JSON error in JSON Graph edit modal.
#[must_use]
pub fn json_graph_edit_invalid_error(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).json_graph_edit_invalid.clone())
}

// ---- Structured Inspector ----

/// Localized Inspector panel title.
#[must_use]
pub fn inspector_title(cx: &App) -> SharedString {
    pick(cx, "结构检查器", "Inspector")
}

/// Localized Inspector empty-selection placeholder.
#[must_use]
pub fn inspector_empty(cx: &App) -> SharedString {
    pick(cx, "未选中任何项", "No item selected")
}

/// Localized field labels inside the structured inspector panel.
#[must_use]
pub fn inspector_field_label(cx: &App, key: &str) -> &'static str {
    let zh = is_chinese(cx);
    match key {
        "path" => if zh { "路径" } else { "Path" },
        "type" => if zh { "类型" } else { "Type" },
        "value" => if zh { "值" } else { "Value" },
        "column" => if zh { "列" } else { "Column" },
        "row" => if zh { "行" } else { "Row" },
        "line" => if zh { "行号" } else { "Line" },
        "status" => if zh { "状态" } else { "Status" },
        "keys" => if zh { "顶层键" } else { "Top Keys" },
        "children" => if zh { "子节点" } else { "Children" },
        "valid" => if zh { "有效" } else { "Valid" },
        "invalid" => if zh { "无效" } else { "Invalid" },
        _ => "",
    }
}

/// Localized "Locate in Source" button label in the Inspector.
#[must_use]
pub fn inspector_locate_source(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).json_graph_locate_source.clone())
}

/// Localized display label for a [`JsonValueKind`] inside the structured inspector.
#[must_use]
pub fn json_value_kind_label(cx: &App, kind: JsonValueKind) -> SharedString {
    match kind {
        JsonValueKind::Object => pick(cx, "对象", "Object"),
        JsonValueKind::Array => pick(cx, "数组", "Array"),
        JsonValueKind::String => pick(cx, "字符串", "String"),
        JsonValueKind::Number => pick(cx, "数字", "Number"),
        JsonValueKind::Boolean => pick(cx, "布尔值", "Boolean"),
        JsonValueKind::Null => pick(cx, "空值", "Null"),
    }
}
