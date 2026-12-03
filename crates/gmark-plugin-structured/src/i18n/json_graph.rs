// @author kongweiguang

//! Locale-aware UI strings for the JSON Graph subdomain and Structured Inspector.

use gmark_json_graph::JsonValueKind;
use gpui::{App, SharedString};

use super::{current_strings, is_chinese, pick};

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

/// Localized node count label in JSON Graph toolbar & status bar.
#[must_use]
pub fn json_graph_nodes_count(cx: &App, count: usize) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("{count} 个节点"))
    } else {
        SharedString::from(format!("{count} nodes"))
    }
}

/// Localized tooltip for the JSON structure status-bar node-count segment.
#[must_use]
pub fn json_graph_nodes_tooltip(cx: &App) -> SharedString {
    pick(cx, "JSON 结构视图节点数", "JSON structure projected nodes")
}

/// Localized empty-document placeholder in JSON Graph canvas.
#[must_use]
pub fn json_graph_empty_doc(cx: &App) -> SharedString {
    pick(cx, "空 JSON 文档", "Empty JSON document")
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
        SharedString::from(format!("第 {offset} 字节附近 JSON 语法错误：{localized}"))
    } else {
        SharedString::from(format!("Invalid JSON near byte {offset}: {message}"))
    }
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
        "path" => {
            if zh {
                "路径"
            } else {
                "Path"
            }
        }
        "type" => {
            if zh {
                "类型"
            } else {
                "Type"
            }
        }
        "value" => {
            if zh {
                "值"
            } else {
                "Value"
            }
        }
        "column" => {
            if zh {
                "列"
            } else {
                "Column"
            }
        }
        "row" => {
            if zh {
                "行"
            } else {
                "Row"
            }
        }
        "line" => {
            if zh {
                "行号"
            } else {
                "Line"
            }
        }
        "status" => {
            if zh {
                "状态"
            } else {
                "Status"
            }
        }
        "keys" => {
            if zh {
                "顶层键"
            } else {
                "Top Keys"
            }
        }
        "children" => {
            if zh {
                "子节点"
            } else {
                "Children"
            }
        }
        "valid" => {
            if zh {
                "有效"
            } else {
                "Valid"
            }
        }
        "invalid" => {
            if zh {
                "无效"
            } else {
                "Invalid"
            }
        }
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
