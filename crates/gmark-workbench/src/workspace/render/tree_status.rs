// @author kongweiguang

//! Conditional workspace-tree status rows kept outside the primary renderer.

use gmark_ui::{controls::ui_tooltip, theme::Theme};
use gpui::*;

use crate::i18n::{current_i18n, is_chinese_strings};

use super::super::view::WorkspaceSidebarView;

const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";

/// 渲染仅在截断时出现的轻量提示，并提供就地切换 `.gitignore` 的入口。
pub(super) fn render_scan_truncation_notice(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let strings = current_i18n(cx);
    let zh = is_chinese_strings(&strings);
    let message = if zh {
        format!("文件树已截断 · 已忽略 {} 项", view.ignored_skipped)
    } else {
        format!("Tree truncated · {} ignored", view.ignored_skipped)
    };
    let tooltip: SharedString = if view.respect_gitignore {
        if zh {
            "已遵循 .gitignore（点击显示忽略项）"
        } else {
            "Respecting .gitignore (click to show ignored files)"
        }
    } else if zh {
        "正在显示忽略项（点击遵循 .gitignore）"
    } else {
        "Showing ignored files (click to respect .gitignore)"
    }
    .into();

    div()
        .id("wb-workspace-scan-truncated")
        .debug_selector(|| "wb-workspace-scan-truncated".to_owned())
        .w_full()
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
                .text_color(wb.text_tertiary)
                .child(message),
        )
        .child(
            div()
                .id("wb-workspace-gitignore-toggle")
                .debug_selector(|| "wb-workspace-gitignore-toggle".to_owned())
                .flex_shrink_0()
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(wb.text_secondary)
                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                .child(".gitignore")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_respect_gitignore(cx);
                    cx.stop_propagation();
                })),
        )
        .into_any_element()
}
