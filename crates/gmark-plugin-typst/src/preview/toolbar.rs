// @author kongweiguang

//! Subtle bottom-center floating pill toolbar for Typst paged preview.
//!
//! Layout: `[Prev] [Page N of M] [Next]  |  [-] [100%] [+]  |  [Fit Width] [Fit Page]`.
//! Surface fill, border, and shadow are resolved strictly through
//! `WorkbenchThemeTokens::material(SurfaceKind::Elevated, visual_preferences)` for crisp,
//! Apple-calm contrast without glass abuse. Every `svg()` explicitly sets `.text_color(...)`.

use std::sync::Arc;

use gmark_ui::{
    controls::ui_tooltip,
    theme::{SurfaceKind, Theme},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::TypstPreviewView;
use super::layout::{TypstFitMode, TypstPreviewLayout};
use crate::i18n::TypstStrings;

const COMPACT_TOOLBAR_THRESHOLD_W: f32 = 520.0;

/// Semantic actions emitted by the floating Typst preview pill toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypstToolbarAction {
    PrevPage,
    NextPage,
    ZoomOut,
    ActualSize,
    ZoomIn,
    FitWidth,
    FitPage,
}

/// Callback invoked when any floating toolbar control is activated.
pub type TypstToolbarCallback =
    Arc<dyn Fn(TypstToolbarAction, &mut Window, &mut App) + Send + Sync>;

/// Renders the bottom-center floating pill toolbar wired to a [`TypstPreviewView`] weak handle.
pub fn render_typst_toolbar(
    layout: &TypstPreviewLayout,
    bottom_offset_px: f32,
    focus_handles: &[FocusHandle; 7],
    weak: WeakEntity<TypstPreviewView>,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let material = wb.material(SurfaceKind::Elevated, visual_prefs);
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
    let strings = TypstStrings::for_app(cx);

    let vw = layout.viewport_size().0;
    let compact = vw > 1.0 && vw < COMPACT_TOOLBAR_THRESHOLD_W;

    let page_count = layout.page_count();
    let current_page = layout.current_page();
    let can_prev = page_count > 0 && current_page > 0;
    let can_next = page_count > 0 && current_page + 1 < page_count;
    let display_page = if page_count == 0 {
        0
    } else {
        current_page.saturating_add(1).min(page_count)
    };
    let page_label = if compact {
        strings.page_compact_label(display_page, page_count)
    } else {
        strings.page_of_label(display_page, page_count)
    };
    let zoom_label: SharedString = format!("{}%", (layout.zoom() * 100.0).round() as i32).into();
    let fit_mode = layout.fit_mode();

    let on_action: TypstToolbarCallback = Arc::new(move |action, _window, cx| {
        let _ = weak.update(cx, |this, cx| match action {
            TypstToolbarAction::PrevPage => this.prev_page(cx),
            TypstToolbarAction::NextPage => this.next_page(cx),
            TypstToolbarAction::ZoomOut => this.zoom_out(cx),
            TypstToolbarAction::ActualSize => this.zoom_reset(cx),
            TypstToolbarAction::ZoomIn => this.zoom_in(cx),
            TypstToolbarAction::FitWidth => this.set_fit_mode(TypstFitMode::Width, cx),
            TypstToolbarAction::FitPage => this.set_fit_mode(TypstFitMode::Page, cx),
        });
    });

    let btn_size = if compact { px(24.0) } else { px(26.0) };
    let icon_size = px(13.5);
    let gap = if compact { px(1.0) } else { px(2.0) };

    let prev_btn = icon_button(
        IconButtonSpec {
            id: "typst-toolbar-prev-page",
            icon: "icon/ui/chevron-up.svg",
            tooltip: strings.prev_page_label(),
            action: TypstToolbarAction::PrevPage,
            focus: focus_handles[0].clone(),
            disabled: !can_prev,
            btn_size,
            icon_size,
        },
        theme,
        Arc::clone(&on_action),
    );

    let next_btn = icon_button(
        IconButtonSpec {
            id: "typst-toolbar-next-page",
            icon: "icon/ui/chevron-down.svg",
            tooltip: strings.next_page_label(),
            action: TypstToolbarAction::NextPage,
            focus: focus_handles[1].clone(),
            disabled: !can_next,
            btn_size,
            icon_size,
        },
        theme,
        Arc::clone(&on_action),
    );

    let zoom_out_btn = icon_button(
        IconButtonSpec {
            id: "typst-toolbar-zoom-out",
            icon: "icon/ui/minus.svg",
            tooltip: strings.zoom_out_label(),
            action: TypstToolbarAction::ZoomOut,
            focus: focus_handles[2].clone(),
            disabled: false,
            btn_size,
            icon_size,
        },
        theme,
        Arc::clone(&on_action),
    );

    let zoom_pct_btn = text_button(
        TextButtonSpec {
            id: "typst-toolbar-zoom-reset",
            label: zoom_label,
            tooltip: strings.actual_size_label(),
            action: TypstToolbarAction::ActualSize,
            focus: focus_handles[3].clone(),
            active: false,
            min_w: if compact { px(38.0) } else { px(42.0) },
            height: btn_size,
        },
        theme,
        Arc::clone(&on_action),
    );

    let zoom_in_btn = icon_button(
        IconButtonSpec {
            id: "typst-toolbar-zoom-in",
            icon: "icon/ui/plus.svg",
            tooltip: strings.zoom_in_label(),
            action: TypstToolbarAction::ZoomIn,
            focus: focus_handles[4].clone(),
            disabled: false,
            btn_size,
            icon_size,
        },
        theme,
        Arc::clone(&on_action),
    );

    let fit_width_btn = text_button(
        TextButtonSpec {
            id: "typst-toolbar-fit-width",
            label: if compact {
                strings.fit_width_short()
            } else {
                strings.fit_width_label()
            },
            tooltip: strings.fit_width_label(),
            action: TypstToolbarAction::FitWidth,
            focus: focus_handles[5].clone(),
            active: fit_mode == TypstFitMode::Width,
            min_w: px(32.0),
            height: btn_size,
        },
        theme,
        Arc::clone(&on_action),
    );

    let fit_page_btn = text_button(
        TextButtonSpec {
            id: "typst-toolbar-fit-page",
            label: if compact {
                strings.fit_page_short()
            } else {
                strings.fit_page_label()
            },
            tooltip: strings.fit_page_label(),
            action: TypstToolbarAction::FitPage,
            focus: focus_handles[6].clone(),
            active: fit_mode == TypstFitMode::Page,
            min_w: px(32.0),
            height: btn_size,
        },
        theme,
        on_action,
    );

    let page_badge = div()
        .id("typst-toolbar-page-label")
        .debug_selector(|| "typst-toolbar-page-label".to_owned())
        .h(btn_size)
        .px(px(6.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(wb.text_secondary)
        .child(page_label);

    let pill = div()
        .id("typst-floating-toolbar")
        .debug_selector(|| "typst-floating-toolbar".to_owned())
        .h(px(34.0))
        .max_w_full()
        .px(if compact { px(5.0) } else { px(7.0) })
        .flex()
        .items_center()
        .gap(gap)
        .overflow_hidden()
        .rounded(px(999.0))
        .border(px(1.0))
        .border_color(material.border)
        .bg(material.background)
        .when(show_shadow, |el| el.shadow_md())
        .occlude()
        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
            cx.stop_propagation();
        })
        .child(prev_btn)
        .child(page_badge)
        .child(next_btn)
        .child(divider(wb.border_subtle))
        .child(zoom_out_btn)
        .child(zoom_pct_btn)
        .child(zoom_in_btn)
        .child(divider(wb.border_subtle))
        .child(fit_width_btn)
        .child(fit_page_btn);

    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(bottom_offset_px))
        .px(px(12.0))
        .flex()
        .justify_center()
        .child(pill)
        .into_any_element()
}

fn divider(color: Hsla) -> AnyElement {
    div()
        .w(px(1.0))
        .h(px(14.0))
        .mx(px(3.0))
        .flex_shrink_0()
        .bg(color)
        .into_any_element()
}

struct IconButtonSpec {
    id: &'static str,
    icon: &'static str,
    tooltip: SharedString,
    action: TypstToolbarAction,
    focus: FocusHandle,
    disabled: bool,
    btn_size: Pixels,
    icon_size: Pixels,
}

fn icon_button(
    spec: IconButtonSpec,
    theme: &Theme,
    on_action: TypstToolbarCallback,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let id = spec.id;
    let tooltip = spec.tooltip;
    let pointer_focus = spec.focus.clone();
    let click_cb = Arc::clone(&on_action);
    let key_cb = on_action;
    let action = spec.action;
    let disabled = spec.disabled;
    let icon_color = if disabled { wb.text_tertiary } else { wb.icon };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(spec.btn_size)
        .flex_shrink_0()
        .tab_index(0)
        .track_focus(&spec.focus)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(999.0))
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .when(!disabled, |el| {
            el.cursor_pointer().hover(|btn| btn.bg(wb.control_hover))
        })
        .focus(|btn| btn.border_color(wb.focus_ring))
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(
            svg()
                .path(spec.icon)
                .size(spec.icon_size)
                .text_color(icon_color),
        )
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            if disabled {
                return;
            }
            pointer_focus.focus(window, cx);
            click_cb(action, window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if !disabled && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_cb(action, window, cx);
                cx.stop_propagation();
            }
        })
        .into_any_element()
}

struct TextButtonSpec {
    id: &'static str,
    label: SharedString,
    tooltip: SharedString,
    action: TypstToolbarAction,
    focus: FocusHandle,
    active: bool,
    min_w: Pixels,
    height: Pixels,
}

fn text_button(
    spec: TextButtonSpec,
    theme: &Theme,
    on_action: TypstToolbarCallback,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let id = spec.id;
    let tooltip = spec.tooltip;
    let pointer_focus = spec.focus.clone();
    let click_cb = Arc::clone(&on_action);
    let key_cb = on_action;
    let action = spec.action;

    let (bg, fg) = if spec.active {
        (wb.accent_soft, wb.accent)
    } else {
        (wb.control_surface.opacity(0.0), wb.text_primary)
    };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(spec.height)
        .min_w(spec.min_w)
        .px(px(6.0))
        .flex_shrink_0()
        .tab_index(0)
        .track_focus(&spec.focus)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(999.0))
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .bg(bg)
        .hover(|btn| btn.bg(wb.control_hover))
        .focus(|btn| btn.border_color(wb.focus_ring))
        .cursor_pointer()
        .text_size(px(11.5))
        .text_color(fg)
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(spec.label)
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            pointer_focus.focus(window, cx);
            click_cb(action, window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_cb(action, window, cx);
                cx.stop_propagation();
            }
        })
        .into_any_element()
}
