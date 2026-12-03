// @author kongweiguang

//! Bottom-center floating glass capsule toolbar for the native PDF reader.
//!
//! Surface fill, border, and shadow are resolved strictly through
//! `WorkbenchThemeTokens::material(SurfaceKind::Glass, visual_preferences)` so
//! reduced-transparency and high-contrast modes degrade cleanly without raw colors.

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    TextInput, text_input_host,
    theme::{MaterialStyle, SurfaceKind, Theme},
    ui_tooltip,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::PdfViewerView;
use super::layout::{FitMode, PdfLayout};
use crate::i18n::PdfStrings;

const COMPACT_TOOLBAR_THRESHOLD_W: f32 = 520.0;

/// Semantic actions emitted by the floating PDF capsule toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfToolbarAction {
    PrevPage,
    EditPageJump,
    NextPage,
    ZoomOut,
    ActualSize,
    ZoomIn,
    ToggleFitMode,
    ToggleFind,
}

/// Callback invoked when any floating PDF toolbar control is activated.
pub type PdfToolbarCallback = Arc<dyn Fn(PdfToolbarAction, &mut Window, &mut App) + Send + Sync>;

/// Resolved visual material for the floating PDF capsule toolbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfToolbarMaterialStyle {
    pub material: MaterialStyle,
    pub show_shadow: bool,
}

/// Resolves the floating toolbar's glass material via `WorkbenchThemeTokens::material`.
#[must_use]
pub fn resolve_toolbar_material(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> PdfToolbarMaterialStyle {
    let material = theme
        .colors
        .workbench
        .material(SurfaceKind::Glass, visual_preferences);
    PdfToolbarMaterialStyle {
        material,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// Parameters required to render the bottom-center floating PDF toolbar.
pub struct PdfToolbarProps<'a> {
    pub current_page: u32,
    pub page_count: u32,
    pub zoom: f32,
    pub fit_mode: FitMode,
    pub find_open: bool,
    pub page_jump_input: Option<&'a Entity<TextInput>>,
    pub compact: bool,
    pub focus_handles: &'a [FocusHandle; 8],
    pub theme: &'a Theme,
    pub on_action: PdfToolbarCallback,
}

/// Renders the floating PDF toolbar wired directly to a [`PdfViewerView`] weak entity.
pub fn render_pdf_toolbar_for_view(
    layout: &PdfLayout,
    find_open: bool,
    page_jump_input: Option<&Entity<TextInput>>,
    focus_handles: &[FocusHandle; 8],
    weak: WeakEntity<PdfViewerView>,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let vw = layout.viewport_size().0;
    let compact = vw > 1.0 && vw < COMPACT_TOOLBAR_THRESHOLD_W;
    render_pdf_toolbar(
        PdfToolbarProps {
            current_page: layout.current_page(),
            page_count: layout.page_count(),
            zoom: layout.zoom(),
            fit_mode: layout.fit_mode(),
            find_open,
            page_jump_input,
            compact,
            focus_handles,
            theme,
            on_action: Arc::new(move |act, w, cx| {
                let _ = weak.update(cx, |this, cx| match act {
                    PdfToolbarAction::PrevPage => this.prev_page(cx),
                    PdfToolbarAction::EditPageJump => this.open_page_jump(w, cx),
                    PdfToolbarAction::NextPage => this.next_page(cx),
                    PdfToolbarAction::ZoomOut => this.zoom_out(cx),
                    PdfToolbarAction::ActualSize => this.zoom_reset(cx),
                    PdfToolbarAction::ZoomIn => this.zoom_in(cx),
                    PdfToolbarAction::ToggleFitMode => {
                        let next = if this.layout().fit_mode() == FitMode::Width {
                            FitMode::Page
                        } else {
                            FitMode::Width
                        };
                        this.set_fit_mode(next, cx);
                    }
                    PdfToolbarAction::ToggleFind => {
                        if this.is_find_open() {
                            this.close_find(w, cx);
                        } else {
                            this.open_find(w, cx);
                        }
                    }
                });
            }),
        },
        cx,
    )
}

/// Renders the bottom-center floating glass capsule:
/// `[▲] [1 / N] [▼]  |  [-] [100%] [+]  |  [Fit] [Find]`.
///
/// Automatically tightens spacing when `compact` is set so narrow viewports (`680×620`
/// or split panes) never clip or overflow.
pub fn render_pdf_toolbar(props: PdfToolbarProps<'_>, cx: &App) -> AnyElement {
    let wb = &props.theme.colors.workbench;
    let visual_preferences = VisualPreferencesManager::resolved_in(cx);
    let style = resolve_toolbar_material(props.theme, visual_preferences);
    let strings = PdfStrings::for_app(cx);

    let can_prev = props.page_count > 0 && props.current_page > 0;
    let can_next = props.page_count > 0 && props.current_page + 1 < props.page_count;
    let display_page = if props.page_count == 0 {
        0
    } else {
        props.current_page.saturating_add(1).min(props.page_count)
    };
    let page_text = format!("{display_page} / {}", props.page_count);
    let zoom_text = format!("{}%", (props.zoom * 100.0).round() as i32);

    let (fit_tooltip, fit_short, fit_active) = match props.fit_mode {
        FitMode::Width => (strings.fit_page_label(), strings.fit_width_short(), true),
        FitMode::Page => (strings.fit_width_label(), strings.fit_page_short(), true),
        FitMode::Manual => (strings.fit_width_label(), strings.fit_width_short(), false),
    };

    let btn_size = if props.compact { px(26.0) } else { px(28.0) };
    let icon_size = px(14.0);
    let gap = if props.compact { px(1.0) } else { px(2.0) };
    let capsule_px = if props.compact { px(5.0) } else { px(7.0) };

    let prev_btn = toolbar_icon_button(
        ToolbarIconSpec {
            id: "pdf-toolbar-prev-page",
            icon: "icon/ui/chevron-up.svg",
            tooltip: strings.prev_page_label(),
            action: PdfToolbarAction::PrevPage,
            focus: props.focus_handles[0].clone(),
            disabled: !can_prev,
            active: false,
            btn_size,
            icon_size,
        },
        props.theme,
        Arc::clone(&props.on_action),
    );
    let next_btn = toolbar_icon_button(
        ToolbarIconSpec {
            id: "pdf-toolbar-next-page",
            icon: "icon/ui/chevron-down.svg",
            tooltip: strings.next_page_label(),
            action: PdfToolbarAction::NextPage,
            focus: props.focus_handles[1].clone(),
            disabled: !can_next,
            active: false,
            btn_size,
            icon_size,
        },
        props.theme,
        Arc::clone(&props.on_action),
    );
    let zoom_out_btn = toolbar_icon_button(
        ToolbarIconSpec {
            id: "pdf-toolbar-zoom-out",
            icon: "icon/ui/minus.svg",
            tooltip: strings.zoom_out_label(),
            action: PdfToolbarAction::ZoomOut,
            focus: props.focus_handles[2].clone(),
            disabled: false,
            active: false,
            btn_size,
            icon_size,
        },
        props.theme,
        Arc::clone(&props.on_action),
    );
    let actual_size_btn = toolbar_text_button(
        ToolbarTextSpec {
            id: "pdf-toolbar-actual-size",
            label: zoom_text.into(),
            tooltip: strings.actual_size_label(),
            action: PdfToolbarAction::ActualSize,
            focus: props.focus_handles[3].clone(),
            active: false,
            min_w: if props.compact { px(40.0) } else { px(44.0) },
            height: btn_size,
        },
        props.theme,
        Arc::clone(&props.on_action),
    );
    let zoom_in_btn = toolbar_icon_button(
        ToolbarIconSpec {
            id: "pdf-toolbar-zoom-in",
            icon: "icon/ui/plus.svg",
            tooltip: strings.zoom_in_label(),
            action: PdfToolbarAction::ZoomIn,
            focus: props.focus_handles[4].clone(),
            disabled: false,
            active: false,
            btn_size,
            icon_size,
        },
        props.theme,
        Arc::clone(&props.on_action),
    );
    let fit_btn = toolbar_fit_button(
        "pdf-toolbar-fit-toggle",
        fit_short,
        fit_tooltip,
        props.focus_handles[5].clone(),
        fit_active,
        props.compact,
        btn_size,
        props.theme,
        Arc::clone(&props.on_action),
    );
    let find_btn = toolbar_icon_button(
        ToolbarIconSpec {
            id: "pdf-toolbar-find",
            icon: "icon/ui/search.svg",
            tooltip: strings.find_label(),
            action: PdfToolbarAction::ToggleFind,
            focus: props.focus_handles[6].clone(),
            disabled: false,
            active: props.find_open,
            btn_size,
            icon_size,
        },
        props.theme,
        Arc::clone(&props.on_action),
    );

    let page_indicator: AnyElement = if let Some(input) = props.page_jump_input {
        div()
            .id("pdf-toolbar-page-jump-host")
            .debug_selector(|| "pdf-toolbar-page-jump-host".to_owned())
            .h(btn_size)
            .px(px(4.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(12.0))
            .text_color(wb.text_secondary)
            .child(
                div()
                    .w(px(44.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(text_input_host(input)),
            )
            .child(format!("/ {}", props.page_count))
            .into_any_element()
    } else {
        toolbar_text_button(
            ToolbarTextSpec {
                id: "pdf-toolbar-page-indicator",
                label: page_text.into(),
                tooltip: strings.go_to_page_tooltip(),
                action: PdfToolbarAction::EditPageJump,
                focus: props.focus_handles[7].clone(),
                active: false,
                min_w: if props.compact { px(38.0) } else { px(46.0) },
                height: btn_size,
            },
            props.theme,
            props.on_action,
        )
    };

    let pill = div()
        .id("pdf-floating-toolbar")
        .debug_selector(|| "pdf-floating-toolbar".to_owned())
        .h(px(36.0))
        .max_w_full()
        .px(capsule_px)
        .flex()
        .items_center()
        .gap(gap)
        .overflow_hidden()
        .rounded(px(11.0))
        .border(px(1.0))
        .border_color(style.material.border)
        .bg(style.material.background)
        .when(style.show_shadow, |this| this.shadow_md())
        .occlude()
        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
            cx.stop_propagation();
        })
        .child(prev_btn)
        .child(page_indicator)
        .child(next_btn)
        .child(toolbar_divider(wb.border_subtle))
        .child(zoom_out_btn)
        .child(actual_size_btn)
        .child(zoom_in_btn)
        .child(toolbar_divider(wb.border_subtle))
        .child(fit_btn)
        .child(find_btn);

    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(14.0))
        .px(px(12.0))
        .flex()
        .justify_center()
        .child(pill)
        .into_any_element()
}

fn toolbar_divider(color: Hsla) -> AnyElement {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .flex_shrink_0()
        .bg(color)
        .into_any_element()
}

struct ToolbarIconSpec {
    id: &'static str,
    icon: &'static str,
    tooltip: SharedString,
    action: PdfToolbarAction,
    focus: FocusHandle,
    disabled: bool,
    active: bool,
    btn_size: Pixels,
    icon_size: Pixels,
}

fn toolbar_icon_button(
    spec: ToolbarIconSpec,
    theme: &Theme,
    on_action: PdfToolbarCallback,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let id = spec.id;
    let tooltip = spec.tooltip;
    let pointer_focus = spec.focus.clone();
    let click_cb = Arc::clone(&on_action);
    let key_cb = on_action;
    let action = spec.action;
    let disabled = spec.disabled;

    let icon_color = if disabled {
        wb.text_tertiary
    } else if spec.active {
        wb.accent
    } else {
        wb.icon
    };
    let bg = if spec.active {
        wb.accent_soft
    } else {
        wb.control_surface.opacity(0.0)
    };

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
        .rounded(px(7.0))
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .bg(bg)
        .when(!disabled, |this| {
            this.cursor_pointer()
                .hover(|button| button.bg(wb.control_hover))
        })
        .focus(|button| button.border_color(wb.focus_ring))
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

struct ToolbarTextSpec {
    id: &'static str,
    label: SharedString,
    tooltip: SharedString,
    action: PdfToolbarAction,
    focus: FocusHandle,
    active: bool,
    min_w: Pixels,
    height: Pixels,
}

fn toolbar_text_button(
    spec: ToolbarTextSpec,
    theme: &Theme,
    on_action: PdfToolbarCallback,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let id = spec.id;
    let tooltip = spec.tooltip;
    let pointer_focus = spec.focus.clone();
    let click_cb = Arc::clone(&on_action);
    let key_cb = on_action;
    let action = spec.action;

    let bg = if spec.active {
        wb.accent_soft
    } else {
        wb.control_surface.opacity(0.0)
    };
    let fg = if spec.active {
        wb.accent
    } else {
        wb.text_primary
    };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(spec.height)
        .min_w(spec.min_w)
        .px(px(5.0))
        .flex_shrink_0()
        .tab_index(0)
        .track_focus(&spec.focus)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .bg(bg)
        .hover(|button| button.bg(wb.control_hover))
        .focus(|button| button.border_color(wb.focus_ring))
        .cursor_pointer()
        .text_size(px(12.0))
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

// reason: compact fit button takes explicit style tokens and callbacks; remove when: toolbar specs are unified.
#[allow(clippy::too_many_arguments)]
fn toolbar_fit_button(
    id: &'static str,
    label: SharedString,
    tooltip: SharedString,
    focus: FocusHandle,
    active: bool,
    compact: bool,
    height: Pixels,
    theme: &Theme,
    on_action: PdfToolbarCallback,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let pointer_focus = focus.clone();
    let click_cb = Arc::clone(&on_action);
    let key_cb = on_action;
    let fg = if active { wb.accent } else { wb.text_secondary };
    let bg = if active {
        wb.accent_soft
    } else {
        wb.control_surface.opacity(0.0)
    };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(height)
        .px(if compact { px(5.0) } else { px(7.0) })
        .flex_shrink_0()
        .tab_index(0)
        .track_focus(&focus)
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(7.0))
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .bg(bg)
        .hover(|button| button.bg(wb.control_hover))
        .focus(|button| button.border_color(wb.focus_ring))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(fg)
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(
            svg()
                .path("icon/ui/expand.svg")
                .size(px(13.0))
                .text_color(fg),
        )
        .when(!compact, |this| this.child(label))
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            pointer_focus.focus(window, cx);
            click_cb(PdfToolbarAction::ToggleFitMode, window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_cb(PdfToolbarAction::ToggleFitMode, window, cx);
                cx.stop_propagation();
            }
        })
        .into_any_element()
}
