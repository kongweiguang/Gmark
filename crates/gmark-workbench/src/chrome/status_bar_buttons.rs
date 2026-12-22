// @author kongweiguang

//! Bottom-status-bar button and label primitives using semantic Workbench tokens.

use gmark_ui::controls::ui_tooltip;
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::status_bar::{
    StatusBarActionCallback, StatusBarCustomActionCallback, StatusBarSurfaceStyle,
};

const MODE_LIVE_ICON: &str = "icon/ui/live.svg";
const MODE_SOURCE_ICON: &str = "icon/ui/source.svg";
const MODE_SPLIT_ICON: &str = "icon/ui/split.svg";
const MODE_PREVIEW_ICON: &str = "icon/ui/preview.svg";

/// Maps localized and structured mode labels to the existing 15px mode icons.
pub(crate) fn icon_for_mode_label(label: &str) -> &'static str {
    let trimmed = label.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("split") || trimmed.contains("分屏") || trimmed.contains("源码与预览")
    {
        MODE_SPLIT_ICON
    } else if lower.contains("source") || trimmed.contains("源码") {
        MODE_SOURCE_ICON
    } else if lower.contains("preview")
        || lower.contains("image")
        || trimmed.contains("预览")
        || trimmed.contains("图片")
    {
        MODE_PREVIEW_ICON
    } else {
        MODE_LIVE_ICON
    }
}

/// Renders the bottom-right mode icon button; `None` suppresses its hover tooltip.
pub(super) fn render_mode_icon_button(
    icon_path: &'static str,
    tooltip_label: Option<SharedString>,
    on_click: Option<StatusBarActionCallback>,
    height: f32,
    style: StatusBarSurfaceStyle,
) -> AnyElement {
    div()
        .id("wb-status-mode-switch")
        .debug_selector(|| "wb-status-mode-switch".to_owned())
        .size(px(height))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |this| this.bg(style.hover_bg))
        .when_some(tooltip_label, |this, label| {
            this.tooltip(move |_window, cx| ui_tooltip(label.clone(), cx))
        })
        .when_some(on_click, |this, handler| {
            this.on_click(move |_, window, cx| handler(window, cx))
        })
        .child(svg().path(icon_path).size(px(15.0)).text_color(style.icon))
        .into_any_element()
}

pub(super) fn render_static_label(
    id: &'static str,
    label: SharedString,
    height: f32,
    text_size: f32,
    color: Hsla,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(height))
        .px(px(6.0))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_size(px(text_size))
        .text_color(color)
        .child(label)
        .into_any_element()
}

pub(super) fn render_icon_button(
    id: &'static str,
    icon_path: &'static str,
    tooltip_label: SharedString,
    active: bool,
    on_click: Option<StatusBarActionCallback>,
    height: f32,
    style: StatusBarSurfaceStyle,
) -> AnyElement {
    let transparent = style.material.background.opacity(0.0);
    let icon_color = if active { style.accent } else { style.icon };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(height))
        .min_w(px(26.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(if active { style.active_bg } else { transparent })
        .cursor_pointer()
        .hover(move |this| this.bg(style.hover_bg))
        .tooltip(move |_window, cx| ui_tooltip(tooltip_label.clone(), cx))
        .child(svg().path(icon_path).size(px(14.0)).text_color(icon_color))
        .when_some(on_click, |this, handler| {
            this.on_click(move |_, window, cx| handler(window, cx))
        })
        .into_any_element()
}

pub(super) fn render_picker_button(
    id: &'static str,
    label: SharedString,
    enabled: bool,
    on_click: Option<StatusBarActionCallback>,
    height: f32,
    text_size: f32,
    style: StatusBarSurfaceStyle,
) -> AnyElement {
    let fg = if enabled {
        style.text_primary
    } else {
        style.text_muted
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(height))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(4.0))
        .whitespace_nowrap()
        .text_size(px(text_size))
        .text_color(fg)
        .child(label)
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(move |s| s.bg(style.hover_bg))
                .when_some(on_click, |this, handler| {
                    this.on_click(move |_, window, cx| handler(window, cx))
                })
        })
        .into_any_element()
}

/// Layout and semantic colors shared by compact text controls.
#[derive(Clone, Copy)]
pub(super) struct ControlButtonStyle {
    pub(super) active_color: Hsla,
    pub(super) height: f32,
    pub(super) text_size: f32,
    pub(super) style: StatusBarSurfaceStyle,
}

/// Renders a text control with semantic active/disabled colors and an optional tooltip.
pub(super) fn render_control_button(
    id: &'static str,
    label: SharedString,
    tooltip: Option<SharedString>,
    enabled: bool,
    active: bool,
    on_click: Option<StatusBarActionCallback>,
    options: ControlButtonStyle,
) -> AnyElement {
    let ControlButtonStyle {
        active_color,
        height,
        text_size,
        style,
    } = options;
    let foreground = if !enabled {
        style.text_muted
    } else if active {
        active_color
    } else {
        style.text_secondary
    };
    let transparent = style.material.background.opacity(0.0);
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(height))
        .px(px(6.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(if active { style.active_bg } else { transparent })
        .whitespace_nowrap()
        .text_size(px(text_size))
        .text_color(foreground)
        .when_some(tooltip, |this, tip| {
            this.tooltip(move |_window, cx| ui_tooltip(tip.clone(), cx))
        })
        .child(label)
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(move |s| s.bg(style.hover_bg))
                .when_some(on_click, |this, handler| {
                    this.on_click(move |_, window, cx| handler(window, cx))
                })
        })
        .into_any_element()
}

pub(super) fn render_custom_button(
    index: usize,
    button: &gmark_config::StatusBarButton,
    on_click: Option<StatusBarCustomActionCallback>,
    height: f32,
    text_size: f32,
    style: StatusBarSurfaceStyle,
) -> AnyElement {
    let selector = format!("wb-status-custom-button-{}", button.id);
    let label: SharedString = if button.label.trim().is_empty() {
        button.action_id.clone().into()
    } else {
        button.label.clone().into()
    };
    let action_id = button.action_id.clone();
    div()
        .id(("wb-status-custom-btn", index))
        .debug_selector(move || selector.clone())
        .h(px(height))
        .px(px(6.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(style.hover_bg))
        .text_size(px(text_size))
        .text_color(style.text_secondary)
        .child(label)
        .when_some(on_click, |this, handler| {
            this.on_click(move |_, window, cx| handler(&action_id, window, cx))
        })
        .into_any_element()
}
