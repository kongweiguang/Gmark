// @author kongweiguang

//! Kerminal-style shared layout primitives for the settings page.
//!
//! Strictly follows the minimal flat principle:
//! - `settings_page_header`: large title + restrained subtitle + optional right-side page-level actions;
//! - `settings_section_heading`: small group heading above the flat container + optional right-side actions;
//! - `settings_group`: single-layer rounded `1px` thin-bordered solid container; inner rows use `divider` for `1px` top separators,
//!   never cards nested inside cards;
//! - `settings_row`: optional left icon + title + description (`flex_1().min_w(px(0.0))` to prevent overflow) + right-aligned control;
//! - All colors resolve via `ThemeColors` and `WorkbenchThemeTokens::material`; all `svg()` calls set `.text_color(...)` explicitly.

use gmark_ui::{
    controls::Switch,
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

pub(crate) use crate::ui_controls::{
    PresetPill, SegmentedOption, StepperSpec, notice_banner, segmented_selector,
    stepper_with_presets,
};

/// Width of the full-height left navigation rail (accommodating multi-file-type group titles and the compact search box without clipping).
pub(crate) const SETTINGS_NAV_WIDTH: f32 = 224.0;
/// Maximum readable width of the right-side form content canvas, avoiding sparse stretched rows on ultra-wide displays.
pub(crate) const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.0;

/// Unified settings page header: large title with one restrained subtitle line on the left, optional page-level action buttons on the right.
pub(crate) fn settings_page_header(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    trailing_actions: Option<AnyElement>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .w_full()
        .min_w(px(0.0))
        .pb(px(4.0))
        .flex()
        .flex_wrap()
        .items_start()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(200.0))
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_primary)
                        .child(title.into()),
                )
                .when_some(description, |col, desc| {
                    col.child(div().text_xs().text_color(wb.text_secondary).child(desc))
                }),
        )
        .when_some(trailing_actions, |row, actions| {
            row.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(actions),
            )
        })
        .into_any_element()
}

/// Group section heading row (above the flat container or tile grid), clearly separating same-page responsibility blocks and avoiding double-layer cards.
pub(crate) fn settings_section_heading(
    title: impl Into<SharedString>,
    trailing: Option<AnyElement>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .w_full()
        .min_w(px(0.0))
        .px(px(2.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(wb.text_secondary)
                .child(title.into()),
        )
        .when_some(trailing, |row, actions| {
            row.child(div().flex_shrink_0().child(actions))
        })
        .into_any_element()
}

/// Single-layer rounded `1px` thin-bordered solid flat container; automatically draws `1px` top separators between adjacent rows; never cards-in-cards.
pub(crate) fn settings_group(
    rows: Vec<AnyElement>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut container = div()
        .w_full()
        .min_w(px(0.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(solid.border)
        .bg(solid.background)
        .flex()
        .flex_col();

    for (index, row) in rows.into_iter().enumerate() {
        container = container.child(
            div()
                .w_full()
                .min_w(px(0.0))
                .when(index > 0, |wrapper| {
                    wrapper.border_t_1().border_color(solid.border)
                })
                .child(row),
        );
    }

    container.into_any_element()
}

/// Standard group block: `settings_section_heading` + single-layer `settings_group` combination.
pub(crate) fn settings_block(
    title: impl Into<SharedString>,
    trailing: Option<AnyElement>,
    rows: Vec<AnyElement>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> AnyElement {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(settings_section_heading(title, trailing, theme))
        .child(settings_group(rows, theme, visual_prefs))
        .into_any_element()
}

/// Standard left-right settings row inside the single-layer flat container.
///
/// - `icon`: optional semantic icon, explicitly tinted with `wb.icon`;
/// - The left text column is fixed at `flex_1().min_w(px(0.0))` to prevent narrow-window overflow; right-side controls align compactly.
pub(crate) fn settings_row(
    id: impl Into<SharedString>,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    right_control: AnyElement,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let id_str: SharedString = id.into();
    let selector = id_str.to_string();

    div()
        .id(id_str)
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(14.0))
        .child(
            div()
                .flex_1()
                .min_w(px(180.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .when_some(icon, |row, path| {
                    row.child(
                        svg()
                            .path(path)
                            .size(px(15.0))
                            .flex_shrink_0()
                            .text_color(wb.icon),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(wb.text_primary)
                                .child(label.into()),
                        )
                        .when_some(description, |col, desc| {
                            col.child(div().text_xs().text_color(wb.text_secondary).child(desc))
                        }),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .max_w_full()
                .min_w(px(0.0))
                .child(right_control),
        )
        .into_any_element()
}

/// Renders a switch-type standard settings row (reusing `gmark-ui`'s `Switch`).
pub(crate) fn settings_switch_row(
    id: &'static str,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    checked: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let toggle = Switch::new(id)
        .debug_selector(id)
        .checked(checked)
        .on_click(on_toggle)
        .into_any_element();
    settings_row(
        format!("row-{id}"),
        icon,
        label,
        Some(description.into()),
        toggle,
        theme,
    )
}

pub(crate) struct ChildSwitchState {
    pub checked: bool,
    pub disabled: bool,
}

/// A disabled child switch keeps its original value, so users recover their previous configuration once the parent is re-enabled.
pub(crate) fn settings_child_switch_row(
    id: &'static str,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    state: ChildSwitchState,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let toggle = Switch::new(id)
        .debug_selector(id)
        .checked(state.checked)
        .disabled(state.disabled)
        .on_click(on_toggle)
        .into_any_element();
    let row = settings_row(
        format!("row-{id}"),
        icon,
        label,
        Some(description.into()),
        toggle,
        theme,
    );
    div()
        .when(state.disabled, |s| s.opacity(0.55))
        .child(row)
        .into_any_element()
}

/// Renders a restrained borderless light-background text-only read-only info capsule (for fixed-mode and read-only policy notes, avoiding the impression of a clickable button).
pub(crate) fn settings_readonly_badge(label: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(99.0))
        .bg(wb.control_hover.opacity(0.65))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(wb.text_secondary)
        .child(label.into())
        .into_any_element()
}
