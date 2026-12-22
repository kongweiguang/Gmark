// @author kongweiguang

//! Conditional workspace-tree status rows kept outside the primary renderer.

use gmark_ui::{controls::ui_tooltip, theme::Theme};
use gpui::*;

use crate::i18n::{current_i18n, is_chinese_strings};

use super::super::view::WorkspaceSidebarView;

const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";

/// 渲染仅在文件树真正截断（达到扫描上限）时出现的紧凑警告横幅。
///
/// `.gitignore` 忽略项如今始终以浅色常驻展示，不再需要切换入口或计数文案；
/// 这里只保留真实的树规模溢出提示。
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
