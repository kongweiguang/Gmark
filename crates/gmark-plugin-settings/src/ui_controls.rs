// @author kongweiguang

//! Compact control primitives reused across the settings page (segmented radio, four-mode/SVG three-mode selectors, steppers, and status notice bars).
//!
//! Split out of `ui.rs` to keep each file under 500 lines; all colors resolve via `ThemeColors`,
//! and all `svg()` calls set `.text_color(...)` explicitly.

use std::rc::Rc;

use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

/// Segmented radio button entry.
pub(crate) struct SegmentedOption<T: Copy + PartialEq + 'static> {
    pub(crate) value: T,
    pub(crate) label: SharedString,
    pub(crate) slug: &'static str,
}

/// Type alias for the segmented radio change callback.
pub(crate) type SegmentedSelectHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// Renders a compact segmented radio control (supporting 2-4 discrete options, e.g. light/dark mode, four view modes, media display modes).
pub(crate) fn segmented_selector<T: Copy + PartialEq + 'static>(
    id_prefix: &'static str,
    options: Vec<SegmentedOption<T>>,
    selected: T,
    on_select: SegmentedSelectHandler<T>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut group = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(solid.border)
        .bg(wb.app_background);

    for opt in options {
        let is_selected = opt.value == selected;
        let on_select = Rc::clone(&on_select);
        let value = opt.value;
        let elem_id = format!("{id_prefix}-{}", opt.slug);
        let selector = elem_id.clone();
        group = group.child(
            div()
                .id(SharedString::from(elem_id))
                .debug_selector(move || selector.clone())
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .text_xs()
                .font_weight(if is_selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .bg(if is_selected {
                    wb.accent
                } else {
                    wb.app_background.opacity(0.0)
                })
                .text_color(if is_selected {
                    wb.text_inverse
                } else {
                    wb.text_secondary
                })
                .cursor_pointer()
                .when(!is_selected, |this| {
                    this.hover(move |style| style.bg(wb.control_hover).text_color(wb.text_primary))
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_select(value, window, cx);
                    cx.stop_propagation();
                })
                .child(opt.label),
        );
    }

    group.into_any_element()
}

/// Stepper value and bounds configuration.
pub(crate) struct StepperSpec {
    pub(crate) id_prefix: &'static str,
    pub(crate) value_text: SharedString,
    pub(crate) can_decrease: bool,
    pub(crate) can_increase: bool,
}

/// Type alias for the quick preset capsule click callback.
pub(crate) type PresetSelectHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Quick preset capsule entry displayed below the stepper.
pub(crate) struct PresetPill {
    pub(crate) label: SharedString,
    pub(crate) slug: &'static str,
    pub(crate) active: bool,
    pub(crate) on_select: PresetSelectHandler,
}

/// Renders the composite "stepper + quick preset capsules" control (supporting single-step / Shift x5 coarse stepping and one-click preset switching).
pub(crate) fn stepper_with_presets(
    spec: StepperSpec,
    presets: Vec<PresetPill>,
    on_decrease: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_increase: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let prefix = spec.id_prefix;
    let stepper = stepper_control(spec, on_decrease, on_increase, theme, visual_prefs);

    let mut pills = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(4.0));
    for pill in presets {
        let elem_id = format!("{prefix}-preset-{}", pill.slug);
        let selector = elem_id.clone();
        let on_select = pill.on_select;
        let active = pill.active;
        pills = pills.child(
            div()
                .id(SharedString::from(elem_id))
                .debug_selector(move || selector.clone())
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(if active { wb.accent } else { solid.border })
                .bg(if active {
                    wb.accent_soft
                } else {
                    wb.control_surface
                })
                .text_xs()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { wb.accent } else { wb.text_secondary })
                .cursor_pointer()
                .when(!active, |this| {
                    this.hover(move |s| s.bg(wb.control_hover).text_color(wb.text_primary))
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_select(window, cx);
                    cx.stop_propagation();
                })
                .child(pill.label),
        );
    }

    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.0))
        .child(stepper)
        .child(pills)
        .into_any_element()
}

/// Renders a compact stepper with `-` / value display / `+` (used for font size, line height, page width).
pub(crate) fn stepper_control(
    spec: StepperSpec,
    on_decrease: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_increase: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let dec_id = format!("{}-dec", spec.id_prefix);
    let inc_id = format!("{}-inc", spec.id_prefix);

    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            Button::new(SharedString::from(dec_id))
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/minus.svg")
                .disabled(!spec.can_decrease)
                .on_click(on_decrease),
        )
        .child(
            div()
                .min_w(px(64.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(solid.border)
                .bg(wb.input_surface)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(wb.text_primary)
                .flex()
                .items_center()
                .justify_center()
                .child(spec.value_text),
        )
        .child(
            Button::new(SharedString::from(inc_id))
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/plus.svg")
                .disabled(!spec.can_increase)
                .on_click(on_increase),
        )
        .into_any_element()
}

/// Renders the settings page top status/error notice bar (restrained semantic colors, with a close button).
pub(crate) fn notice_banner(
    id: &'static str,
    level: NoticeLevel,
    message: SharedString,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let (accent, icon_path) = match level {
        NoticeLevel::Info => (wb.info, "icon/ui/info.svg"),
        NoticeLevel::Warning => (wb.warning, "icon/ui/triangle-alert.svg"),
        NoticeLevel::Error => (wb.danger, "icon/ui/shield-alert.svg"),
    };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(accent.opacity(0.45))
        .bg(accent.opacity(0.10))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    svg()
                        .path(icon_path)
                        .size(px(14.0))
                        .flex_shrink_0()
                        .text_color(accent),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(wb.text_primary)
                        .child(message),
                ),
        )
        .child(
            Button::new(format!("{id}-close"))
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .icon("icon/ui/close.svg")
                .on_click(on_dismiss),
        )
        .into_any_element()
}
