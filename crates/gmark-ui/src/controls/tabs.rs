// @author kongweiguang

//! Windows Terminal-style continuous active tab strip primitives.
//!
//! For active Tabs, they directly follow the consistent `workbench.editor_surface` style as used in
//! the editor's main text. The top of the Tab retains a rounded corner, while the sides of the
//! lower edge form rounded edges that curve towards the bottom of the tab bar. For inactive Tabs,
//! they are styled using `tab_strip_background` along with the remaining bars. Only a short
//! vertical separator line is drawn between two adjacent inactive Tabs, as these Tabs do not
//! participate in the layout. Inactive Tabs must not have straight lines or edges that extend
//! downward towards the main text.

use gpui::*;

use crate::theme::{
    Theme,
    workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
};

/// Shared corner and concave-shoulder radius for both global and pane-local tab strips.
pub const TERMINAL_TAB_SHOULDER_RADIUS: f32 = 8.0;

/// Height of the non-layout vertical divider placed only between adjacent inactive tabs.
pub const TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT: f32 = 16.0;

/// Resolved surface and text tokens for a Windows Terminal-style tab strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabStripStyle {
    pub strip_background: Hsla,
    pub active_surface: Hsla,
    pub inactive_hover: Hsla,
    pub active_text: Hsla,
    pub inactive_text: Hsla,
    pub icon: Hsla,
    pub accent: Hsla,
    pub separator: Hsla,
    pub strip_material: MaterialStyle,
}

/// Resolves tab strip colors from `ThemeColors` and `WorkbenchThemeTokens::material`.
#[must_use]
pub fn tab_strip_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> TabStripStyle {
    let wb = &theme.colors.workbench;
    let strip_material = wb.material(SurfaceKind::Solid, visual_preferences);
    TabStripStyle {
        strip_background: theme.colors.tab_strip_background,
        active_surface: wb.editor_surface,
        inactive_hover: wb.control_hover,
        active_text: wb.text_primary,
        inactive_text: wb.text_secondary,
        icon: wb.icon,
        accent: wb.accent,
        separator: strip_material.border,
        strip_material,
    }
}

/// Returns `true` strictly when tab `index` and its immediate left neighbor are both inactive.
///
/// There are no straight line separators on either side of the tab during the activity. This prevents any disruption in the smooth transition from the concave edge to the bottom of the panel.
#[must_use]
pub const fn should_render_inactive_tab_separator(index: usize, active_index: usize) -> bool {
    index > 0 && index != active_index && index - 1 != active_index
}

/// Use a pure drawing outer expansion layer to create a concave rounded shoulder, replicating the outline of Windows Terminal without changing the Tab layout box, hit area, or moving the text downward.
pub fn terminal_tab_shoulder_cutout(
    active_surface: Hsla,
    strip_background: Hsla,
    left: bool,
    selector: String,
) -> Div {
    let circle = div()
        .absolute()
        .bottom_0()
        .size(px(TERMINAL_TAB_SHOULDER_RADIUS * 2.0))
        .rounded_full()
        .bg(strip_background);
    let mut cutout = div()
        .absolute()
        .bottom_0()
        .size(px(TERMINAL_TAB_SHOULDER_RADIUS))
        .overflow_hidden()
        .bg(active_surface)
        .debug_selector(move || selector.clone());
    if left {
        cutout = cutout
            .left(px(-TERMINAL_TAB_SHOULDER_RADIUS))
            .child(circle.right_0());
    } else {
        cutout = cutout
            .right(px(-TERMINAL_TAB_SHOULDER_RADIUS))
            .child(circle.left_0());
    }
    cutout
}

/// The short vertical separator line between adjacent inactive tabs. It is drawn using absolute positioning and does not participate in the calculation of layout width, height, or hit counts.
pub fn terminal_inactive_tab_separator(
    color: Hsla,
    left_offset: f32,
    tab_height: f32,
    selector: String,
) -> Div {
    div()
        .absolute()
        .left(px(left_offset))
        .top(px(
            (tab_height - TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT) * 0.5
        ))
        .w(px(1.0))
        .h(px(TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT))
        .bg(color)
        .debug_selector(move || selector.clone())
}
