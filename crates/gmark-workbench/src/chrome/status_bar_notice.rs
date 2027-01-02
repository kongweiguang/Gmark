// @author kongweiguang

//! Status bar notice rendering with accessible dismiss action (paired with `ToastHost` policy).

use gmark_ui::controls::ui_tooltip;
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::status_bar::{StatusBarActionCallback, StatusBarSurfaceStyle};
use crate::contracts::NoticeLevel;

const NOTICE_ICON: &str = "icon/ui/triangle-alert.svg";

/// Renders the bottom status bar notice segment with an optional focusable dismiss button.
pub(super) fn render_status_notice(
    level: NoticeLevel,
    message: SharedString,
    height: f32,
    text_size: f32,
    dismiss_label: SharedString,
    on_dismiss: Option<StatusBarActionCallback>,
    style: StatusBarSurfaceStyle,
) -> AnyElement {
    let icon_color = match level {
        NoticeLevel::Info => style.info,
        NoticeLevel::Warning => style.warning,
        NoticeLevel::Error => style.danger,
    };
    let tooltip = message.clone();
    let hover_bg = style.hover_bg;
    div()
        .id("wb-status-notice")
        .debug_selector(|| "wb-status-notice".to_owned())
        .h(px(height))
        .max_w(px(360.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .overflow_hidden()
        .text_size(px(text_size))
        .text_color(style.text_secondary)
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(
            svg()
                .path(NOTICE_ICON)
                .size(px(13.0))
                .flex_shrink_0()
                .text_color(icon_color),
        )
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .whitespace_nowrap()
                .child(message),
        )
        .when_some(on_dismiss, |el, cb| {
            let close_tip = dismiss_label.clone();
            el.child(
                div()
                    .id("wb-status-notice-dismiss")
                    .debug_selector(|| "wb-status-notice-dismiss".to_owned())
                    .role(Role::Button)
                    .aria_label(dismiss_label)
                    .tab_index(0)
                    .size(px(16.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(move |_window, cx| ui_tooltip(close_tip.clone(), cx))
                    .on_click(move |_, window, cx| cb(window, cx))
                    .child(
                        svg()
                            .path("icon/ui/close.svg")
                            .size(px(10.0))
                            .text_color(style.text_muted),
                    ),
            )
        })
        .into_any_element()
}
