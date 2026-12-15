// @author kongweiguang

//! 窗口底部状态栏 GPUI 渲染实现。

use gmark_ui::{
    controls::ui_tooltip, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::ChromeSnapshot;
use crate::chrome::status_bar::{
    StatusBarActionCallback, StatusBarCallbacks, StatusBarConfig, StatusBarCustomActionCallback,
    StatusBarSurfaceStyle, has_focused_document, resolve_status_bar_sidebar_active,
    status_bar_surface_style, summarize_status_bar_localized,
};
use crate::chrome::status_bar_overflow::partition_status_bar_overflow;
use crate::contracts::NoticeLevel;
use crate::i18n::{current_i18n, is_chinese_strings, localize_read_only_label};

const SIDEBAR_ICON: &str = "icon/ui/panel-left.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";
const DOCUMENT_SIDEBAR_ICON: &str = "icon/ui/panel-right.svg";
const SHARED_DOCUMENT_ICON: &str = "icon/ui/link.svg";
const NOTICE_ICON: &str = "icon/ui/triangle-alert.svg";
const OVERFLOW_ICON: &str = "icon/ui/more-horizontal.svg";
const MODE_LIVE_ICON: &str = "icon/ui/live.svg";
const MODE_SOURCE_ICON: &str = "icon/ui/source.svg";
const MODE_SPLIT_ICON: &str = "icon/ui/split.svg";
const MODE_PREVIEW_ICON: &str = "icon/ui/preview.svg";

/// 渲染窗口底部状态栏；若配置关闭则返回 `None`。
pub fn render_status_bar(
    snapshot: &ChromeSnapshot,
    config: &StatusBarConfig,
    callbacks: &StatusBarCallbacks,
    cx: &App,
) -> Option<AnyElement> {
    if !config.enabled {
        return None;
    }

    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);
    let style = status_bar_surface_style(&theme, visual_prefs);
    let d = &theme.dimensions;
    let summary = summarize_status_bar_localized(snapshot, &strings);
    let sidebar_active = resolve_status_bar_sidebar_active(snapshot, callbacks);

    let mut left_items: Vec<AnyElement> = Vec::new();
    if config.show_sidebar_toggle {
        left_items.push(render_icon_button(
            "wb-status-sidebar-toggle",
            SIDEBAR_ICON,
            SharedString::from(strings.menu_toggle_workspace.clone()),
            sidebar_active.workspace_sidebar,
            callbacks.on_toggle_workspace_sidebar.clone(),
            d.status_bar_height,
            style,
        ));
        if let Some(on_search) = callbacks.on_open_workspace_search.clone() {
            left_items.push(render_icon_button(
                "wb-status-workspace-search",
                SEARCH_ICON,
                SharedString::from(strings.workspace_tab_search.clone()),
                sidebar_active.workspace_search,
                Some(on_search),
                d.status_bar_height,
                style,
            ));
        }
    }

    if let (Some(label), Some(conflict)) = (
        summary.conflict_label.clone(),
        snapshot.focused_conflict.clone(),
    ) {
        let tooltip = label.clone();
        let on_open = callbacks.on_open_conflict.clone();
        let indicator = conflict.clone();
        left_items.push(
            div()
                .id("wb-status-conflict")
                .debug_selector(|| "wb-status-conflict".to_owned())
                .role(Role::Button)
                .aria_label(label.clone())
                .h(px(d.status_bar_height))
                .px(px(6.0))
                .flex()
                .min_w(px(0.0))
                .max_w(px(280.0))
                .items_center()
                .gap(px(5.0))
                .rounded(px(4.0))
                .overflow_hidden()
                .truncate()
                .cursor_pointer()
                .hover(move |s| s.bg(style.hover_bg))
                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                .on_click(move |_, window, cx| {
                    if let Some(callback) = &on_open {
                        callback(&indicator, window, cx);
                    }
                })
                .child(
                    svg()
                        .path("icon/ui/triangle-alert.svg")
                        .size(px(13.0))
                        .text_color(style.warning),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .whitespace_nowrap()
                        .text_size(px(d.status_bar_text_size))
                        .text_color(style.text_secondary)
                        .child(label),
                )
                .into_any_element(),
        );
    }

    if let Some(shared_label) = summary.shared_views_label.clone() {
        let tooltip = shared_label.clone();
        left_items.push(
            div()
                .id("wb-status-shared-document")
                .debug_selector(|| "wb-status-shared-document".to_owned())
                .h(px(d.status_bar_height))
                .px(px(6.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .rounded(px(4.0))
                .text_size(px(d.status_bar_text_size))
                .text_color(style.text_secondary)
                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                .child(
                    svg()
                        .path(SHARED_DOCUMENT_ICON)
                        .size(px(13.0))
                        .text_color(style.accent),
                )
                .child(shared_label)
                .into_any_element(),
        );
    }

    if let Some((level, message)) = summary.notice.clone() {
        let icon_color = match level {
            NoticeLevel::Info => style.info,
            NoticeLevel::Warning => style.warning,
            NoticeLevel::Error => style.danger,
        };
        let tooltip = message.clone();
        left_items.push(
            div()
                .id("wb-status-notice")
                .debug_selector(|| "wb-status-notice".to_owned())
                .h(px(d.status_bar_height))
                .max_w(px(360.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .overflow_hidden()
                .truncate()
                .text_size(px(d.status_bar_text_size))
                .text_color(style.text_secondary)
                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                .child(
                    svg()
                        .path(NOTICE_ICON)
                        .size(px(13.0))
                        .text_color(icon_color),
                )
                .child(message)
                .into_any_element(),
        );
    }

    let has_document = has_focused_document(snapshot);
    let overflow = partition_status_bar_overflow(snapshot, &summary, config, cx);
    let mut right_items: Vec<AnyElement> = Vec::new();
    if has_document && !overflow.fold_secondary {
        for (idx, segment) in snapshot.status_bar.custom_segments.iter().enumerate() {
            let tooltip = segment
                .tooltip
                .clone()
                .unwrap_or_else(|| segment.label.clone());
            let selector = format!("wb-status-segment-{}", segment.id);
            let is_typst_diag = segment.id.as_ref() == "typst-diagnostics";
            let text_color = if is_typst_diag {
                let label = segment.label.as_ref();
                if label.contains("error") || label.contains("错误") {
                    style.danger
                } else {
                    style.warning
                }
            } else {
                style.text_secondary
            };
            let on_custom = is_typst_diag
                .then(|| callbacks.on_custom_button.clone())
                .flatten();
            let hover_bg = style.hover_bg;
            right_items.push(
                div()
                    .id(("wb-status-segment", idx))
                    .debug_selector(move || selector.clone())
                    .h(px(d.status_bar_height))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .text_size(px(d.status_bar_text_size))
                    .text_color(text_color)
                    .when(on_custom.is_some(), |el| {
                        el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                    })
                    .when_some(on_custom, |el, cb| {
                        el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb("typst.toggle_diagnostics", window, cx);
                        })
                    })
                    .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                    .child(segment.label.clone())
                    .into_any_element(),
            );
        }
        if summary.read_only {
            right_items.push(render_static_label(
                "wb-status-readonly",
                localize_read_only_label(&strings),
                d.status_bar_height,
                d.status_bar_text_size,
                style.warning,
            ));
        }
        if let Some(encoding) = summary.encoding_label {
            right_items.push(render_static_label(
                "wb-status-encoding",
                encoding,
                d.status_bar_height,
                d.status_bar_text_size,
                style.text_secondary,
            ));
        }
        if let Some(language) = snapshot.status_bar.language_label.clone() {
            right_items.push(render_static_label(
                "wb-status-language",
                language,
                d.status_bar_height,
                d.status_bar_text_size,
                style.text_secondary,
            ));
        }
    }

    if has_document
        && !overflow.fold_metrics
        && config.show_cursor_position
        && let Some(cursor_text) = summary.cursor_text
    {
        right_items.push(render_static_label(
            "wb-status-cursor",
            cursor_text,
            d.status_bar_height,
            d.status_bar_text_size,
            style.text_secondary,
        ));
    }

    if has_document
        && !overflow.fold_metrics
        && config.show_word_count
        && let Some(word_count_text) = summary.word_count_text
    {
        right_items.push(render_static_label(
            "wb-status-word-count",
            word_count_text,
            d.status_bar_height,
            d.status_bar_text_size,
            style.text_secondary,
        ));
    }

    if has_document && !overflow.fold_secondary {
        for (idx, button) in config.custom_buttons.iter().enumerate() {
            right_items.push(render_custom_button(
                idx,
                button,
                callbacks.on_custom_button.clone(),
                d.status_bar_height,
                d.status_bar_text_size,
                style,
            ));
        }
    }

    if has_document && !overflow.overflow_entries.is_empty() {
        let entries = overflow.overflow_entries;
        let overflow_tooltip: SharedString = if is_chinese_strings(&strings) {
            "更多状态信息".into()
        } else {
            "More status info".into()
        };
        let on_overflow = callbacks.on_open_overflow_picker.clone().map(|cb| {
            std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                cb(entries.clone(), window, cx);
            }) as StatusBarActionCallback
        });
        right_items.push(render_icon_button(
            "wb-status-overflow-toggle",
            OVERFLOW_ICON,
            overflow_tooltip,
            false,
            on_overflow,
            d.status_bar_height,
            style,
        ));
    }

    if has_document
        && config.show_line_ending_picker
        && let Some(line_ending) = summary.line_ending_label
    {
        right_items.push(render_picker_button(
            "wb-status-line-ending",
            line_ending,
            summary.line_ending_picker_enabled,
            callbacks.on_open_line_ending_picker.clone(),
            d.status_bar_height,
            d.status_bar_text_size,
            style,
        ));
    }

    // 所有真实文档格式渲染右下角模式图标按钮；空态及 OpenFailure/Settings 等非文档工具页隐藏该按钮。
    if has_document
        && config.show_mode_switch
        && summary.mode_picker_enabled
        && !snapshot.available_modes.is_empty()
        && (summary.mode_label.is_some() || snapshot.active_mode.is_some())
    {
        let mode_icon = snapshot
            .active_mode
            .map(gmark_document_core::DocumentMode::default_icon_path)
            .unwrap_or_else(|| {
                let raw = snapshot
                    .status_bar
                    .mode_label
                    .as_deref()
                    .or(summary.mode_label.as_deref())
                    .unwrap_or("live");
                icon_for_mode_label(raw)
            });
        right_items.push(render_mode_icon_button(
            mode_icon,
            summary.mode_tooltip,
            callbacks.on_open_mode_picker.clone(),
            d.status_bar_height,
            style,
        ));
    }

    if config.show_document_sidebar_toggle {
        right_items.push(render_icon_button(
            "wb-status-document-sidebar-toggle",
            DOCUMENT_SIDEBAR_ICON,
            SharedString::from(strings.menu_toggle_document_sidebar.clone()),
            sidebar_active.document_sidebar,
            callbacks.on_toggle_document_sidebar.clone(),
            d.status_bar_height,
            style,
        ));
    }

    Some(
        div()
            .id("wb-status-bar")
            .debug_selector(|| "wb-status-bar".to_owned())
            .h(px(d.status_bar_height))
            .w_full()
            .px(px(d.status_bar_padding_x))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .bg(style.material.background)
            .border_t(px(1.0))
            .border_color(style.material.border)
            .text_color(style.text_secondary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(d.status_bar_item_gap))
                    .children(left_items),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(d.status_bar_item_gap))
                    .children(right_items),
            )
            .into_any_element(),
    )
}

/// 映射当前视图模式文案（含中英文与结构化别名）到对应的 15px 极简图标路径。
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

/// 渲染右下角极简 15px 图标正方形模式切换按钮；弹层打开时 `tooltip_label` 为 `None`。
fn render_mode_icon_button(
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

fn render_static_label(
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

fn render_icon_button(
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

fn render_picker_button(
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

fn render_custom_button(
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
