// @author kongweiguang

//! Implementation of GPUI render in the status bar at the bottom of the window.

use gmark_ui::{
    controls::ui_tooltip, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::status_bar::{
    StatusBarActionCallback, StatusBarCallbacks, StatusBarConfig, has_focused_document,
    resolve_status_bar_sidebar_active, status_bar_surface_style, summarize_status_bar_localized,
};
use crate::chrome::status_bar_buttons::{
    ControlButtonStyle, icon_for_mode_label, render_control_button, render_custom_button,
    render_icon_button, render_mode_icon_button, render_picker_button, render_static_label,
};
use crate::chrome::status_bar_controls::{
    read_only_control_tooltip, read_only_snapshot_label, soft_wrap_control_label,
    soft_wrap_control_tooltip,
};
use crate::chrome::status_bar_overflow::partition_status_bar_overflow;
use crate::chrome::{ChromeSnapshot, LanguageControl, effective_language_control};
use crate::contracts::NoticeLevel;
use crate::i18n::{current_i18n, is_chinese_strings};

const SIDEBAR_ICON: &str = "icon/ui/panel-left.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";
const DOCUMENT_SIDEBAR_ICON: &str = "icon/ui/panel-right.svg";
const SHARED_DOCUMENT_ICON: &str = "icon/ui/link.svg";
const NOTICE_ICON: &str = "icon/ui/triangle-alert.svg";
const OVERFLOW_ICON: &str = "icon/ui/more-horizontal.svg";

/// In the status bar at the bottom of the render window; if the configuration is disabled, `None` will be returned.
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
        if let Some(encoding) = summary.encoding_label {
            right_items.push(render_static_label(
                "wb-status-encoding",
                encoding,
                d.status_bar_height,
                d.status_bar_text_size,
                style.text_secondary,
            ));
        }
    }

    if has_document && !overflow.fold_secondary {
        if let Some(label) = read_only_snapshot_label(snapshot, &strings) {
            right_items.push(render_control_button(
                "wb-status-readonly",
                label,
                Some(read_only_control_tooltip(&snapshot.status_bar, &strings)),
                snapshot.status_bar.can_toggle_read_only,
                summary.read_only,
                callbacks.on_toggle_read_only.clone(),
                ControlButtonStyle {
                    active_color: style.warning,
                    height: d.status_bar_height,
                    text_size: d.status_bar_text_size,
                    style,
                },
            ));
        }
        let language_control = effective_language_control(snapshot);
        let can_pick_language = language_control != LanguageControl::Static;
        if can_pick_language || snapshot.status_bar.language_label.is_some() {
            let label = snapshot
                .status_bar
                .language_label
                .clone()
                .unwrap_or_else(|| {
                    if is_chinese_strings(&strings) {
                        "语言".into()
                    } else {
                        "Language".into()
                    }
                });
            let tooltip = match language_control {
                LanguageControl::UntitledDocument => {
                    if is_chinese_strings(&strings) {
                        "点击切换文档类型或源码语言".into()
                    } else {
                        "Click to switch document type or language".into()
                    }
                }
                LanguageControl::SourceLanguage => {
                    if is_chinese_strings(&strings) {
                        "点击选择源码语言".into()
                    } else {
                        "Click to choose source language".into()
                    }
                }
                LanguageControl::Static => label.clone(),
            };
            right_items.push(render_control_button(
                "wb-status-language",
                label,
                (!snapshot.language_picker_open).then_some(tooltip),
                can_pick_language,
                false,
                callbacks.on_open_language_picker.clone(),
                ControlButtonStyle {
                    active_color: style.accent,
                    height: d.status_bar_height,
                    text_size: d.status_bar_text_size,
                    style,
                },
            ));
        }
        if let Some(label) = soft_wrap_control_label(&snapshot.status_bar, &strings) {
            right_items.push(render_control_button(
                "wb-status-soft-wrap",
                label,
                Some(soft_wrap_control_tooltip(&strings)),
                snapshot.status_bar.can_toggle_soft_wrap,
                snapshot.status_bar.soft_wrap == Some(true),
                callbacks.on_toggle_soft_wrap.clone(),
                ControlButtonStyle {
                    active_color: style.accent,
                    height: d.status_bar_height,
                    text_size: d.status_bar_text_size,
                    style,
                },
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

    // The icon button for the render mode is displayed in the lower right corner for all real document formats. This button is hidden on non-document tool pages such as empty states and OpenFailure/Settings.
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
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .items_center()
                    .gap(px(d.status_bar_item_gap))
                    .children(left_items),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(d.status_bar_item_gap))
                    .children(right_items),
            )
            .into_any_element(),
    )
}
