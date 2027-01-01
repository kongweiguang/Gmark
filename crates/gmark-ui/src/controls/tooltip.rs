// @author kongweiguang

//! Shared visual treatment for icon-only control tooltips.

use gpui::{prelude::FluentBuilder, *};
use gpui_kit::base::Tooltip as BaseTooltip;

use crate::{
    theme::{
        Theme, ThemeManager,
        kit::ensure_gpui_kit_initialized,
        workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
    },
    visual_preferences::VisualPreferencesManager,
};

/// Resolved surface styling for a tooltip overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TooltipSurfaceStyle {
    pub material: MaterialStyle,
    pub text: Hsla,
    pub show_shadow: bool,
}

/// Resolves tooltip background, border, and shadow through `WorkbenchThemeTokens::material`.
#[must_use]
pub fn tooltip_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> TooltipSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::Elevated, visual_preferences);
    TooltipSurfaceStyle {
        material,
        text: wb.text_primary,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// GPUI tooltip view bound to `WorkbenchThemeTokens::material(SurfaceKind::Elevated, ...)`.
pub struct Tooltip {
    label: SharedString,
}

impl Tooltip {
    /// Creates a tooltip view displaying `label`.
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
        }
    }

    /// Builds a GPUI tooltip view ready to return from `.tooltip(...)`.
    pub fn build_view(label: impl Into<SharedString>, cx: &mut App) -> AnyView {
        let label = label.into();
        cx.new(|_| Self { label }).into()
    }
}

impl Render for Tooltip {
    /// Rendered uniformly through `WorkbenchThemeTokens::material` and `gpui_kit::base::Tooltip`,
    /// ensuring that Tooltips have standard `Role::Tooltip` accessibility and automatically respond
    /// to high contrast and reduced transparency.
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ensure_gpui_kit_initialized(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let style = tooltip_surface_style(&theme, visual_preferences);

        div()
            .id("ui-tooltip")
            .debug_selector(|| "ui-tooltip".to_owned())
            .child(
                BaseTooltip::new("ui-tooltip-popup")
                    .max_w(px(280.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .rounded(px(6.0))
                    .border(px(theme.dimensions.dialog_border_width))
                    .border_color(style.material.border)
                    .bg(style.material.background)
                    .text_size(px((theme.dimensions.menu_text_size - 1.0).max(10.0)))
                    .text_color(style.text)
                    .when(style.show_shadow, |this| this.shadow_md())
                    .child(self.label.clone()),
            )
    }
}

/// GPUI owns hover delay and viewport placement; the view only owns Gmark's
/// restrained visual treatment so every icon-only control is consistent.
pub fn ui_tooltip(label: impl Into<SharedString>, cx: &mut App) -> AnyView {
    Tooltip::build_view(label, cx)
}
