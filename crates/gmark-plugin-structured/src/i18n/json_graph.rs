// @author kongweiguang

//! Locale-aware UI strings for the JSON Graph subdomain and Structured Inspector.

use crate::json_graph_model::JsonValueKind;
use gpui::{App, SharedString};

use super::{current_strings, is_chinese, pick, pick_str};

macro_rules! graph_pick_fns {
    ($( $(#[$meta:meta])* $name:ident => ($zh:literal, $en:literal) ),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[must_use]
            pub fn $name(cx: &App) -> SharedString {
                pick(cx, $zh, $en)
            }
        )+
    };
}

macro_rules! graph_base_fns {
    ($( $(#[$meta:meta])* $name:ident => $field:ident ),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[must_use]
            pub fn $name(cx: &App) -> SharedString {
                SharedString::from(current_strings(cx).$field.clone())
            }
        )+
    };
}

graph_base_fns! {
    /// Localized placeholder for the JSON Graph filter input.
    json_graph_filter_placeholder => json_graph_search_placeholder,
    /// Localized context-menu "Edit Value" label.
    json_graph_menu_edit => json_graph_edit_value,
    /// Localized Cancel button label.
    cancel_label => preferences_cancel,
    /// Localized invalid-JSON error in JSON Graph edit modal.
    json_graph_edit_invalid_error => json_graph_edit_invalid,
    /// Localized "Locate in Source" button label in the Inspector.
    inspector_locate_source => json_graph_locate_source,
}

graph_pick_fns! {
    /// Localized placeholder for the JSON Graph value edit input.
    json_graph_edit_placeholder => ("输入合法的 JSON 值…", "Valid JSON value…"),
    /// Localized previous-match button label in JSON Graph toolbar.
    json_graph_prev_match => ("上一个", "Prev"),
    /// Localized next-match button label in JSON Graph toolbar.
    json_graph_next_match => ("下一个", "Next"),
    /// Localized Fit-to-viewport button label in JSON Graph toolbar.
    json_graph_fit => ("适配视图", "Fit"),
    /// Localized tooltip for the JSON structure status-bar node-count segment.
    json_graph_nodes_tooltip => ("JSON 结构视图节点数", "JSON structure projected nodes"),
    /// Localized empty-document placeholder in JSON Graph canvas.
    json_graph_empty_doc => ("空 JSON 文档", "Empty JSON document"),
    /// Localized context-menu "Copy JSON" label.
    json_graph_menu_copy => ("复制 JSON", "Copy JSON"),
    /// Localized Apply button label.
    apply_label => ("应用", "Apply"),
    /// Localized read-only error in JSON Graph edit modal.
    json_graph_edit_read_only_error => (
        "非 UTF-8 或只读文档无法编辑。",
        "Non-UTF-8 or read-only document cannot be edited."
    ),
    /// Localized stale-revision error in JSON Graph edit modal.
    json_graph_edit_stale_error => (
        "源文档在编辑打开后已变更，请先重新加载当前值。",
        "Source changed since edit opened; reload value first."
    ),
    // ---- Structured Inspector ----
    /// Localized Inspector panel title.
    inspector_title => ("结构检查器", "Inspector"),
    /// Localized Inspector empty-selection placeholder.
    inspector_empty => ("未选中任何项", "No item selected"),
}

/// Localized node count label in JSON Graph toolbar & status bar.
#[must_use]
pub fn json_graph_nodes_count(cx: &App, count: usize) -> SharedString {
    if is_chinese(cx) {
        format!("{count} 个节点")
    } else {
        format!("{count} nodes")
    }
    .into()
}

/// Localized syntax error message displayed on the JSON structure canvas.
#[must_use]
pub fn json_graph_parse_error(cx: &App, offset: u64, message: &str) -> SharedString {
    if is_chinese(cx) {
        let localized = match message {
            "invalid JSON token" => "无效的 JSON 标记",
            "invalid JSON literal" => "无效的 JSON 字面量",
            "unterminated string" => "字符串未闭合",
            "unterminated unicode escape" => "Unicode 转义未完整闭合",
            "invalid unicode escape" => "无效的 Unicode 转义",
            "invalid string escape" => "无效的字符串转义",
            "control character in string" => "字符串中包含未转义控制字符",
            "invalid Unicode string escape" => "无效的 Unicode 字符串转义",
            "unexpected end of JSON" => "JSON 意外结束",
            "unexpected JSON token" => "意外的 JSON 标记",
            "trailing content after JSON" => "JSON 根值后存在多余内容",
            "expected a JSON value" => "期望合法的 JSON 值",
            "leading zero in number" => "数字不允许前导零",
            _ => message,
        };
        format!("第 {offset} 字节附近 JSON 语法错误：{localized}")
    } else {
        format!("Invalid JSON near byte {offset}: {message}")
    }
    .into()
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
    pick_str(cx, "空", "empty")
}

/// Localized context-menu "Toggle Collapse" label.
#[must_use]
pub fn json_graph_menu_toggle_collapse(cx: &App, collapsed: bool) -> SharedString {
    let strings = current_strings(cx);
    if collapsed {
        strings.json_graph_expand.clone()
    } else {
        strings.json_graph_collapse.clone()
    }
    .into()
}

/// Localized JSON value edit modal title.
#[must_use]
pub fn json_graph_edit_title(cx: &App, label: &str) -> SharedString {
    format!("{} · {label}", current_strings(cx).json_graph_edit_value).into()
}

/// Localized oversized-value error in JSON Graph edit modal.
#[must_use]
pub fn json_graph_edit_too_large_error(cx: &App, bytes: u64) -> SharedString {
    current_strings(cx)
        .json_graph_edit_too_large_template
        .replace("{bytes}", &bytes.to_string())
        .into()
}

/// Localized field labels inside the structured inspector panel.
#[must_use]
pub fn inspector_field_label(cx: &App, key: &str) -> &'static str {
    let (zh, en) = match key {
        "path" => ("路径", "Path"),
        "type" => ("类型", "Type"),
        "value" => ("值", "Value"),
        "column" => ("列", "Column"),
        "row" => ("行", "Row"),
        "line" => ("行号", "Line"),
        "status" => ("状态", "Status"),
        "keys" => ("顶层键", "Top Keys"),
        "children" => ("子节点", "Children"),
        "valid" => ("有效", "Valid"),
        "invalid" => ("无效", "Invalid"),
        _ => return "",
    };
    if is_chinese(cx) { zh } else { en }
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
