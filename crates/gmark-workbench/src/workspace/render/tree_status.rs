// @author kongweiguang

//! Conditional workspace-tree status rows kept outside the primary renderer.

use gmark_ui::{controls::ui_tooltip, theme::Theme};
use gpui::*;

use crate::i18n::{current_i18n, is_chinese_strings};

use super::super::view::WorkspaceSidebarView;

const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";

/// The compact warning banner only appears when the file tree is truly truncated (reaching the scanning limit).
///
/// `.gitignore` The ignored items are now always displayed in light colors as residents. There is
/// no need to switch between entries or change the text description anymore. Only the real
/// tree-scale overflow notifications are retained here.
pub(super) fn render_scan_truncation_notice(
    _view: &WorkspaceSidebarView,
    theme: &Theme,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let strings = current_i18n(cx);
    let zh = is_chinese_strings(&strings);
    let message: SharedString = if zh {
        "文件树过大，已截断显示".into()
    } else {
        "File tree too large, showing partial results".into()
    };
    let tooltip: SharedString = if zh {
        "当前展开目录包含过多条目或部分子项无法读取，仅显示前段结果".into()
    } else {
        "An expanded folder exceeded the entry limit or could not be fully read; showing partial results".into()
    };

    div()
        .id("wb-workspace-scan-truncated")
        .debug_selector(|| "wb-workspace-scan-truncated".to_owned())
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .w_full()
        .flex_shrink_0()
        .mb(px(6.0))
        .px(px(6.0))
        .py(px(5.0))
        .rounded(px(5.0))
        .bg(wb.control_surface)
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            svg()
                .path(WARNING_ICON)
                .size(px(12.0))
                .flex_shrink_0()
                .text_color(wb.warning),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(11.0))
                .text_color(wb.text_secondary)
                .child(message),
        )
        .into_any_element()
}
